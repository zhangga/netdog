use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use netdog::{
    launcher::{
        GameLogEvent, GameProcess, GameSessionInfo, LauncherPaths, LiveProbeMetrics,
        LiveProbeStatus, NetworkWarning, find_game_process, format_game_reported_ping,
        format_live_probe_metrics, game_log_path, parse_game_log_line,
    },
    network::ProbeOutcome,
};

static NEXT_FILE: AtomicU64 = AtomicU64::new(1);

#[test]
fn load_map_log_extracts_safe_battle_metadata_without_the_token() {
    let line = concat!(
        "[2026.08.10-14.31.42:114][321]LogLoad: LoadMap: ",
        "118.196.39.82:20015/Game/Project/Maps/Map_2/Whitewoods_Day?",
        "roleId=6246530864000000000?token=secret-must-not-leak?",
        "levelId=115?matchId=11322"
    );

    let event = parse_game_log_line(line);

    assert!(!format!("{event:?}").contains("secret-must-not-leak"));

    assert_eq!(
        event,
        Some(GameLogEvent::Connected(GameSessionInfo {
            endpoint: "118.196.39.82:20015".parse().unwrap(),
            player_id: Some("6246530864000000000".to_owned()),
            match_id: Some("11322".to_owned()),
            level_id: Some("115".to_owned()),
            map_name: Some("Whitewoods_Day".to_owned()),
        }))
    );
}

#[test]
fn local_load_map_log_marks_the_ds_session_as_left() {
    let line = concat!(
        "[2026.08.10-15.02.12:001][123]LogLoad: LoadMap: ",
        "/Game/Project/Maps/Login/LoginMap"
    );

    assert_eq!(
        parse_game_log_line(line),
        Some(GameLogEvent::LocalMapLoaded)
    );
}

#[test]
fn game_log_ping_line_exposes_the_game_reported_latency() {
    let line = "[2026.08.11-06.08.10:639][264]TS.Default: ping value: 30";

    assert_eq!(
        parse_game_log_line(line),
        Some(GameLogEvent::Ping { rtt_ms: 30 })
    );
}

#[test]
fn game_log_exposes_a_saved_move_limit_as_a_network_warning() {
    let line = concat!(
        "[2026.08.11-06.08.12:231][433]LogNetPlayerMovement: Warning: ",
        "CreateSavedMove: Hit limit of 96 saved moves (timing out or very bad ping?)"
    );

    assert_eq!(
        parse_game_log_line(line),
        Some(GameLogEvent::NetworkWarning(NetworkWarning::SavedMoveLimit))
    );
}

#[test]
fn game_log_path_is_derived_from_the_shipping_executable() {
    let local_app_data = PathBuf::from(r"C:\Users\Player\AppData\Local");

    let path = game_log_path(&local_app_data, "MistfallHunter-Win64-Shipping.exe").unwrap();

    assert_eq!(
        path,
        local_app_data.join("MistfallHunter/Saved/Logs/MistfallHunter.log")
    );
}

#[test]
fn log_tail_reports_each_load_map_event_once() {
    let path = temp_file_path().with_extension("log");
    fs::write(
        &path,
        concat!(
            "LogInit: ready\n",
            "LogLoad: LoadMap: 118.196.39.82:20015/Game/Project/Maps/Battle\n",
            "TS.Default: ping value: 28\n"
        ),
    )
    .unwrap();
    let mut tail = netdog::launcher::GameLogTail::new(path.clone());

    assert_eq!(
        tail.read_new_events().unwrap(),
        vec![
            GameLogEvent::Connected(GameSessionInfo {
                endpoint: "118.196.39.82:20015".parse().unwrap(),
                player_id: None,
                match_id: None,
                level_id: None,
                map_name: Some("Battle".to_owned()),
            }),
            GameLogEvent::Ping { rtt_ms: 28 },
        ]
    );
    assert!(tail.read_new_events().unwrap().is_empty());

    writeln!(
        OpenOptions::new().append(true).open(&path).unwrap(),
        "LogLoad: LoadMap: /Game/Project/Maps/Login"
    )
    .unwrap();
    assert_eq!(
        tail.read_new_events().unwrap(),
        vec![GameLogEvent::LocalMapLoaded]
    );
    fs::remove_file(path).unwrap();
}

#[test]
fn initial_log_scan_restores_only_the_latest_battle_and_ping() {
    let path = temp_file_path().with_extension("log");
    fs::write(
        &path,
        concat!(
            "LogLoad: LoadMap: 203.0.113.1:20001/Game/Maps/OldBattle\n",
            "TS.Default: ping value: 80\n",
            "LogLoad: LoadMap: /Game/Maps/Lobby\n",
            "TS.Default: ping value: 30\n",
            "LogLoad: LoadMap: 118.196.51.97:20002/Game/Maps/CurrentBattle\n",
            "LogNetPlayerMovement: Warning: CreateSavedMove: Hit limit of 96 saved moves\n",
            "TS.Default: ping value: 28\n"
        ),
    )
    .unwrap();
    let mut tail = netdog::launcher::GameLogTail::new(path.clone());

    assert_eq!(
        tail.read_new_events().unwrap(),
        vec![
            GameLogEvent::Connected(GameSessionInfo {
                endpoint: "118.196.51.97:20002".parse().unwrap(),
                player_id: None,
                match_id: None,
                level_id: None,
                map_name: Some("CurrentBattle".to_owned()),
            }),
            GameLogEvent::NetworkWarning(NetworkWarning::SavedMoveLimit),
            GameLogEvent::Ping { rtt_ms: 28 },
        ]
    );

    fs::remove_file(path).unwrap();
}

#[test]
fn automatic_discovery_selects_the_visible_shipping_game_process() {
    let processes = vec![
        GameProcess {
            pid: 100,
            executable: "explorer.exe".to_owned(),
            has_visible_window: true,
        },
        GameProcess {
            pid: 200,
            executable: "MistfallHunter.exe".to_owned(),
            has_visible_window: false,
        },
        GameProcess {
            pid: 300,
            executable: "MistfallHunter-Win64-Shipping.exe".to_owned(),
            has_visible_window: false,
        },
        GameProcess {
            pid: 250,
            executable: "MistfallHunter-Win64-Shipping.exe".to_owned(),
            has_visible_window: true,
        },
        GameProcess {
            pid: 400,
            executable: "EOSOverlayRenderer-Win64-Shipping.exe".to_owned(),
            has_visible_window: true,
        },
    ];

    let selected = find_game_process(&processes, None).unwrap();

    assert_eq!(selected.pid, 250);
    assert_eq!(selected.executable, "MistfallHunter-Win64-Shipping.exe");
}

#[test]
fn launcher_paths_keep_generated_sessions_together() {
    let base = PathBuf::from(r"C:\Users\Player\AppData\Local\NetDog");

    let paths = LauncherPaths::new(base.clone(), 1_723_456_789_012);

    assert_eq!(paths.sessions, base.join("sessions"));
    assert_eq!(paths.ndog, base.join("sessions/netdog-1723456789012.ndog"));
    assert_eq!(
        paths.report,
        base.join("sessions/netdog-1723456789012.html")
    );
}

#[test]
fn live_metrics_distinguish_waiting_reply_timeout_and_incomplete() {
    let mut metrics = LiveProbeMetrics::new(60);

    let waiting = metrics.snapshot();
    assert_eq!(waiting.current, LiveProbeStatus::Waiting);
    assert_eq!(waiting.loss_ratio(), None);

    metrics.observe(ProbeOutcome::Reply {
        rtt: Duration::from_micros(42_500),
    });
    let reply = metrics.snapshot();
    assert_eq!(
        reply.current,
        LiveProbeStatus::Reply {
            rtt: Duration::from_micros(42_500)
        }
    );
    assert_eq!(reply.completed_count, 1);
    assert_eq!(reply.loss_ratio(), Some(0.0));

    metrics.observe(ProbeOutcome::Timeout);
    let timeout = metrics.snapshot();
    assert_eq!(timeout.current, LiveProbeStatus::Timeout);
    assert_eq!(timeout.completed_count, 2);
    assert_eq!(timeout.loss_ratio(), Some(0.5));

    metrics.observe(ProbeOutcome::Incomplete);
    assert_eq!(metrics.snapshot(), timeout);
}

#[test]
fn live_loss_uses_only_the_most_recent_sixty_completed_probes() {
    let mut metrics = LiveProbeMetrics::new(60);
    metrics.observe(ProbeOutcome::Timeout);
    for _ in 0..60 {
        metrics.observe(ProbeOutcome::Reply {
            rtt: Duration::from_millis(20),
        });
    }

    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.completed_count, 60);
    assert_eq!(snapshot.loss_ratio(), Some(0.0));
}

#[test]
fn live_metrics_have_an_unambiguous_player_facing_display() {
    let mut metrics = LiveProbeMetrics::new(60);
    assert_eq!(
        format_live_probe_metrics(metrics.snapshot()),
        "当前 ICMP RTT：--    近 60 次 ICMP 丢包：--"
    );

    metrics.observe(ProbeOutcome::Reply {
        rtt: Duration::from_micros(42_500),
    });
    assert_eq!(
        format_live_probe_metrics(metrics.snapshot()),
        "当前 ICMP RTT：42.5 ms    近 60 次 ICMP 丢包：0.0%（1 次）"
    );

    metrics.observe(ProbeOutcome::Timeout);
    assert_eq!(
        format_live_probe_metrics(metrics.snapshot()),
        "当前 ICMP RTT：无响应    近 60 次 ICMP 丢包：50.0%（2 次）"
    );
}

#[test]
fn game_reported_ping_display_names_its_log_source() {
    assert_eq!(
        format_game_reported_ping(Some(28)),
        "游戏日志 Ping：28 ms（约每分钟更新）"
    );
    assert_eq!(
        format_game_reported_ping(None),
        "游戏日志 Ping：--（等待游戏输出）"
    );
}

fn temp_file_path() -> PathBuf {
    std::env::temp_dir().join(format!(
        "netdog-launcher-test-{}-{}.conf",
        std::process::id(),
        NEXT_FILE.fetch_add(1, Ordering::Relaxed),
    ))
}
