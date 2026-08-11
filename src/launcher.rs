use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};

use crate::network::ProbeOutcome;

const INITIAL_LOG_SCAN_BYTES: u64 = 4 * 1024 * 1024;

pub const DEFAULT_PROBE_TARGET: &str = "127.0.0.1:39090";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GameProcess {
    pub pid: u32,
    pub executable: String,
    pub has_visible_window: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NetworkWarning {
    SavedMoveLimit,
}

impl NetworkWarning {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SavedMoveLimit => "saved_move_limit",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GameLogEvent {
    Connected(GameSessionInfo),
    LocalMapLoaded,
    Ping { rtt_ms: u32 },
    NetworkWarning(NetworkWarning),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GameSessionInfo {
    pub endpoint: SocketAddr,
    pub player_id: Option<String>,
    pub match_id: Option<String>,
    pub level_id: Option<String>,
    pub map_name: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LiveProbeStatus {
    Waiting,
    Reply { rtt: Duration },
    Timeout,
    Late { rtt: Duration },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LiveProbeSnapshot {
    pub current: LiveProbeStatus,
    pub completed_count: usize,
    pub lost_count: usize,
}

impl LiveProbeSnapshot {
    pub fn loss_ratio(self) -> Option<f64> {
        (self.completed_count != 0).then(|| self.lost_count as f64 / self.completed_count as f64)
    }
}

#[derive(Debug)]
pub struct LiveProbeMetrics {
    capacity: usize,
    current: LiveProbeStatus,
    losses: VecDeque<bool>,
    lost_count: usize,
}

impl LiveProbeMetrics {
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0, "live Probe window must not be empty");
        Self {
            capacity,
            current: LiveProbeStatus::Waiting,
            losses: VecDeque::with_capacity(capacity),
            lost_count: 0,
        }
    }

    pub fn observe(&mut self, outcome: ProbeOutcome) {
        let lost = match outcome {
            ProbeOutcome::Reply { rtt } => {
                self.current = LiveProbeStatus::Reply { rtt };
                false
            }
            ProbeOutcome::Timeout => {
                self.current = LiveProbeStatus::Timeout;
                true
            }
            ProbeOutcome::Late { rtt } => {
                self.current = LiveProbeStatus::Late { rtt };
                true
            }
            ProbeOutcome::Incomplete => return,
        };
        self.losses.push_back(lost);
        self.lost_count += usize::from(lost);
        if self.losses.len() > self.capacity
            && let Some(expired) = self.losses.pop_front()
        {
            self.lost_count -= usize::from(expired);
        }
    }

    pub fn snapshot(&self) -> LiveProbeSnapshot {
        LiveProbeSnapshot {
            current: self.current,
            completed_count: self.losses.len(),
            lost_count: self.lost_count,
        }
    }
}

pub fn format_live_probe_metrics(snapshot: LiveProbeSnapshot) -> String {
    let current = match snapshot.current {
        LiveProbeStatus::Waiting => "--".to_owned(),
        LiveProbeStatus::Reply { rtt } => format!("{:.1} ms", rtt.as_secs_f64() * 1_000.0),
        LiveProbeStatus::Timeout => "无响应".to_owned(),
        LiveProbeStatus::Late { rtt } => {
            format!("迟到 {:.1} ms", rtt.as_secs_f64() * 1_000.0)
        }
    };
    let loss = snapshot.loss_ratio().map_or_else(
        || "--".to_owned(),
        |ratio| format!("{:.1}%（{} 次）", ratio * 100.0, snapshot.completed_count),
    );
    format!("当前 ICMP RTT：{current}    近 60 次 ICMP 丢包：{loss}")
}

pub fn format_game_reported_ping(rtt_ms: Option<u32>) -> String {
    rtt_ms.map_or_else(
        || "游戏日志 Ping：--（等待游戏输出）".to_owned(),
        |rtt_ms| format!("游戏日志 Ping：{rtt_ms} ms（约每分钟更新）"),
    )
}

#[derive(Debug)]
pub struct GameLogTail {
    path: PathBuf,
    offset: u64,
    pending_line: String,
    initialized: bool,
}

impl GameLogTail {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            offset: 0,
            pending_line: String::new(),
            initialized: false,
        }
    }

    pub fn read_new_events(&mut self) -> io::Result<Vec<GameLogEvent>> {
        let initial_read = !self.initialized;
        let mut file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let length = file.metadata()?.len();
        let skip_partial_first_line = if !self.initialized {
            self.initialized = true;
            self.offset = length.saturating_sub(INITIAL_LOG_SCAN_BYTES);
            self.offset > 0
        } else if length < self.offset {
            self.offset = 0;
            self.pending_line.clear();
            false
        } else {
            false
        };

        file.seek(SeekFrom::Start(self.offset))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        self.offset = file.stream_position()?;
        if bytes.is_empty() {
            return Ok(Vec::new());
        }

        let mut text = std::mem::take(&mut self.pending_line);
        text.push_str(&String::from_utf8_lossy(&bytes));
        if skip_partial_first_line && let Some(newline) = text.find('\n') {
            text.drain(..=newline);
        }
        let complete_length = text.rfind('\n').map_or(0, |index| index + 1);
        self.pending_line = text.split_off(complete_length);

        let events: Vec<GameLogEvent> = text.lines().filter_map(parse_game_log_line).collect();
        Ok(if initial_read {
            latest_log_state(events)
        } else {
            events
        })
    }
}

fn latest_log_state(events: Vec<GameLogEvent>) -> Vec<GameLogEvent> {
    let state_index = events.iter().rposition(|event| {
        matches!(
            event,
            GameLogEvent::Connected(_) | GameLogEvent::LocalMapLoaded
        )
    });
    let Some(state_index) = state_index else {
        return events
            .into_iter()
            .rev()
            .find(|event| matches!(event, GameLogEvent::Ping { .. }))
            .into_iter()
            .collect();
    };

    let state = events[state_index].clone();
    let connected = matches!(state, GameLogEvent::Connected(_));
    let mut relevant = vec![state];
    if connected {
        let latest_ping_index = events[state_index + 1..]
            .iter()
            .rposition(|event| matches!(event, GameLogEvent::Ping { .. }))
            .map(|index| state_index + 1 + index);
        for (index, event) in events.iter().enumerate().skip(state_index + 1) {
            if matches!(event, GameLogEvent::NetworkWarning(_)) || Some(index) == latest_ping_index
            {
                relevant.push(event.clone());
            }
        }
    }
    relevant
}

pub fn parse_game_log_line(line: &str) -> Option<GameLogEvent> {
    if line.contains("LogNetPlayerMovement: Warning:")
        && line.contains("CreateSavedMove: Hit limit of")
    {
        return Some(GameLogEvent::NetworkWarning(NetworkWarning::SavedMoveLimit));
    }
    if let Some((_, value)) = line.split_once("TS.Default: ping value:") {
        let rtt_ms = value.trim().parse::<u32>().ok()?;
        return (rtt_ms <= 60_000).then_some(GameLogEvent::Ping { rtt_ms });
    }
    let (_, destination) = line.split_once("LogLoad: LoadMap:")?;
    let destination = destination.trim_start();
    if destination.starts_with("/Game/") || destination.starts_with("/Engine/") {
        return Some(GameLogEvent::LocalMapLoaded);
    }
    let endpoint = destination
        .split(['/', ' ', '\t'])
        .next()?
        .parse::<SocketAddr>()
        .ok()?;
    let map_name = destination
        .split_once('?')
        .map_or(destination, |(path, _)| path)
        .rsplit('/')
        .next()
        .filter(|name| {
            !name.is_empty()
                && name.len() <= 128
                && name.chars().all(|character| {
                    character.is_ascii_alphanumeric() || "_- .".contains(character)
                })
        })
        .map(str::to_owned);
    Some(GameLogEvent::Connected(GameSessionInfo {
        endpoint,
        player_id: numeric_query_value(destination, "roleId"),
        match_id: numeric_query_value(destination, "matchId"),
        level_id: numeric_query_value(destination, "levelId"),
        map_name,
    }))
}

fn numeric_query_value(destination: &str, expected_name: &str) -> Option<String> {
    destination.split('?').find_map(|field| {
        let (name, value) = field.split_once('=')?;
        (name == expected_name
            && !value.is_empty()
            && value.len() <= 32
            && value.chars().all(|character| character.is_ascii_digit()))
        .then(|| value.to_owned())
    })
}

pub fn game_log_path(local_app_data: &Path, executable: &str) -> Option<PathBuf> {
    const SUFFIX: &str = "-win64-shipping.exe";
    if !executable.to_ascii_lowercase().ends_with(SUFFIX) {
        return None;
    }
    let game_name = &executable[..executable.len().checked_sub(SUFFIX.len())?];
    if game_name.is_empty() {
        return None;
    }
    Some(
        local_app_data
            .join(game_name)
            .join("Saved")
            .join("Logs")
            .join(format!("{game_name}.log")),
    )
}

pub fn find_game_process(
    processes: &[GameProcess],
    excluded_pid: Option<u32>,
) -> Option<GameProcess> {
    processes
        .iter()
        .filter(|process| Some(process.pid) != excluded_pid)
        .filter(|process| process.has_visible_window)
        .filter(|process| !is_known_non_game_process(&process.executable))
        .filter(|process| {
            process
                .executable
                .to_ascii_lowercase()
                .ends_with("-win64-shipping.exe")
        })
        .max_by_key(|process| process.pid)
        .cloned()
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LauncherPaths {
    pub sessions: PathBuf,
    pub ndog: PathBuf,
    pub report: PathBuf,
}

impl LauncherPaths {
    pub fn new(base: PathBuf, timestamp_ms: u128) -> Self {
        let sessions = base.join("sessions");
        let stem = format!("netdog-{timestamp_ms}");
        Self {
            ndog: sessions.join(format!("{stem}.ndog")),
            report: sessions.join(format!("{stem}.html")),
            sessions,
        }
    }
}

fn is_known_non_game_process(executable: &str) -> bool {
    [
        "EOSOverlayRenderer-Win64-Shipping.exe",
        "CrashReportClient.exe",
        "CrashReportClientEditor.exe",
        "UnrealCEFSubProcess.exe",
    ]
    .iter()
    .any(|helper| executable.eq_ignore_ascii_case(helper))
}
