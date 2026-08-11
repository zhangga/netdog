use std::{
    cell::{Cell, RefCell},
    fmt::Write as _,
    fs, io,
    net::{SocketAddr, SocketAddr as Endpoint},
    path::PathBuf,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crate::{
    health::{HealthConfig, HealthEvent, HealthSample, HealthStateMachine},
    icmp::{IcmpSessionConfig, run_icmp_session},
    network::{ProbeConfig, ProbeObservation, ProbeOutcome, run_probe_session},
    platform,
    storage::{
        EventRecord, InterfaceSampleRecord, ProbeSample, SampleOutcome, SessionMetadata,
        SessionStore,
    },
};

#[derive(Clone, Debug)]
pub struct RecordConfig {
    pub target: Endpoint,
    pub game_endpoint: Option<Endpoint>,
    pub output: PathBuf,
    pub parent_pid: Option<u32>,
    pub duration: Option<Duration>,
    pub interval: Duration,
    pub timeout: Duration,
    pub high_latency_threshold: Duration,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecordResult {
    pub session_id: String,
    pub output: PathBuf,
    pub ended_at_utc_ms: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MeasurementKind {
    UdpProbe,
    IcmpEcho,
}

impl MeasurementKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::UdpProbe => "udp_probe",
            Self::IcmpEcho => "icmp_echo",
        }
    }
}

#[derive(Debug)]
pub enum RecordError {
    InvalidConfig(&'static str),
    OutputExists(PathBuf),
    ParentNotRunning(u32),
    Io(io::Error),
    Storage(rusqlite::Error),
    Platform(platform::PlatformError),
    Recording(String),
}

impl std::fmt::Display for RecordError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidConfig(message) => {
                write!(formatter, "invalid record configuration: {message}")
            }
            Self::OutputExists(path) => {
                write!(formatter, "output already exists: {}", path.display())
            }
            Self::ParentNotRunning(pid) => {
                write!(formatter, "parent process is not running: {pid}")
            }
            Self::Io(error) => write!(formatter, "recording I/O failed: {error}"),
            Self::Storage(error) => write!(formatter, "recording database failed: {error}"),
            Self::Platform(error) => write!(formatter, "operating-system probe failed: {error}"),
            Self::Recording(error) => write!(
                formatter,
                "recording stopped after an internal error: {error}"
            ),
        }
    }
}

impl std::error::Error for RecordError {}

impl From<io::Error> for RecordError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<rusqlite::Error> for RecordError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Storage(error)
    }
}

impl From<platform::PlatformError> for RecordError {
    fn from(error: platform::PlatformError) -> Self {
        Self::Platform(error)
    }
}

pub fn record_session(config: RecordConfig) -> Result<RecordResult, RecordError> {
    record_session_until(config, || false)
}

pub fn record_session_until<Cancel>(
    config: RecordConfig,
    should_cancel: Cancel,
) -> Result<RecordResult, RecordError>
where
    Cancel: FnMut() -> bool,
{
    record_session_until_with_progress(config, |_| {}, should_cancel)
}

pub fn record_session_until_with_progress<Progress, Cancel>(
    config: RecordConfig,
    report_progress: Progress,
    should_cancel: Cancel,
) -> Result<RecordResult, RecordError>
where
    Progress: FnMut(ProbeObservation),
    Cancel: FnMut() -> bool,
{
    record_session_impl(
        config,
        MeasurementKind::UdpProbe,
        report_progress,
        should_cancel,
    )
}

pub fn record_icmp_session_until_with_progress<Progress, Cancel>(
    config: RecordConfig,
    report_progress: Progress,
    should_cancel: Cancel,
) -> Result<RecordResult, RecordError>
where
    Progress: FnMut(ProbeObservation),
    Cancel: FnMut() -> bool,
{
    record_session_impl(
        config,
        MeasurementKind::IcmpEcho,
        report_progress,
        should_cancel,
    )
}

fn record_session_impl<Progress, Cancel>(
    config: RecordConfig,
    measurement_kind: MeasurementKind,
    mut report_progress: Progress,
    mut should_cancel: Cancel,
) -> Result<RecordResult, RecordError>
where
    Progress: FnMut(ProbeObservation),
    Cancel: FnMut() -> bool,
{
    validate(&config)?;
    if config.output.exists() {
        return Err(RecordError::OutputExists(config.output));
    }
    if let Some(parent) = config
        .output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    if let Some(pid) = config.parent_pid
        && !platform::is_process_alive(pid)?
    {
        return Err(RecordError::ParentNotRunning(pid));
    }

    let session_id = random_session_id()?;
    let started_at_utc_ms = utc_now_ms();
    let started = Instant::now();
    let mut store = SessionStore::create(
        &config.output,
        SessionMetadata {
            session_id: session_id.clone(),
            started_at_utc_ms,
            probe_target: match measurement_kind {
                MeasurementKind::UdpProbe => config.target.to_string(),
                MeasurementKind::IcmpEcho => config.target.ip().to_string(),
            },
            parent_pid: config.parent_pid,
        },
    )?;
    store.record_event(EventRecord {
        elapsed_ms: 0,
        observed_at_utc_ms: started_at_utc_ms,
        kind: "session_started".to_owned(),
        details_json: format!(
            concat!(
                "{{\"tool_version\":\"{}\",\"measurement_kind\":\"{}\",",
                "\"interval_ms\":{},",
                "\"timeout_ms\":{},\"high_latency_threshold_ms\":{}}}"
            ),
            env!("CARGO_PKG_VERSION"),
            measurement_kind.as_str(),
            duration_millis(config.interval),
            duration_millis(config.timeout),
            duration_millis(config.high_latency_threshold),
        ),
    })?;
    if let Some(game_endpoint) = config.game_endpoint {
        store.record_event(EventRecord {
            elapsed_ms: 0,
            observed_at_utc_ms: started_at_utc_ms,
            kind: "game_endpoint_detected".to_owned(),
            details_json: format!(
                "{{\"endpoint\":\"{}\"}}",
                escape_json(&game_endpoint.to_string())
            ),
        })?;
    }

    let deadline = config.duration.map(|duration| started + duration);
    let parent_exited = Cell::new(false);
    let cancelled = Cell::new(false);
    let storage_error = RefCell::new(None::<String>);
    let mut health = HealthStateMachine::new(HealthConfig {
        high_latency_threshold_ms: duration_millis(config.high_latency_threshold),
    });
    let mut last_udp_endpoints: Option<Vec<SocketAddr>> = None;
    let mut sequence_base = 0_u64;
    let mut platform_error_recorded = false;
    record_platform_state(
        &mut store,
        &mut last_udp_endpoints,
        &mut platform_error_recorded,
        &config,
        0,
        started_at_utc_ms,
    )?;

    loop {
        if stop_requested(
            deadline,
            config.parent_pid,
            &parent_exited,
            &cancelled,
            &mut should_cancel,
        ) {
            break;
        }

        let base = sequence_base;
        let observed_max_sequence = Cell::new(0_u64);
        let run_result = run_measurement_session(
            measurement_kind,
            &config,
            u64::MAX - base,
            |observation| {
                observed_max_sequence.set(observed_max_sequence.get().max(observation.sequence));
                if storage_error.borrow().is_some() {
                    return;
                }
                if let Err(error) = record_observation(
                    &mut store,
                    &mut health,
                    &mut last_udp_endpoints,
                    &mut platform_error_recorded,
                    &config,
                    started,
                    started_at_utc_ms,
                    base,
                    observation,
                ) {
                    *storage_error.borrow_mut() = Some(error.to_string());
                } else {
                    report_progress(observation);
                }
            },
            || {
                storage_error.borrow().is_some()
                    || stop_requested(
                        deadline,
                        config.parent_pid,
                        &parent_exited,
                        &cancelled,
                        &mut should_cancel,
                    )
            },
        );
        sequence_base = sequence_base.saturating_add(observed_max_sequence.get());

        if storage_error.borrow().is_some() {
            break;
        }
        match run_result {
            Ok(_) => break,
            Err(error) => {
                let elapsed_ms = duration_millis(started.elapsed());
                let event = EventRecord {
                    elapsed_ms,
                    observed_at_utc_ms: started_at_utc_ms.saturating_add(elapsed_ms as i64),
                    kind: "probe_transport_error".to_owned(),
                    details_json: format!(
                        "{{\"message\":\"{}\"}}",
                        escape_json(&error.to_string())
                    ),
                };
                store.record_event(event)?;
                let interface_up = record_platform_state(
                    &mut store,
                    &mut last_udp_endpoints,
                    &mut platform_error_recorded,
                    &config,
                    elapsed_ms,
                    started_at_utc_ms.saturating_add(elapsed_ms as i64),
                )?;
                if let Some(event) = health.observe(HealthSample {
                    elapsed_ms,
                    probe_succeeded: false,
                    rtt_ms: None,
                    interface_up,
                }) {
                    store.record_event(health_event_record(event, started_at_utc_ms))?;
                }
                if stop_requested(
                    deadline,
                    config.parent_pid,
                    &parent_exited,
                    &cancelled,
                    &mut should_cancel,
                ) {
                    break;
                }
                sleep_until_retry(deadline, Duration::from_secs(1));
            }
        }
    }

    if let Some(error) = storage_error.into_inner() {
        return Err(RecordError::Recording(error));
    }
    let ended_at_utc_ms = utc_now_ms();
    let elapsed_ms = duration_millis(started.elapsed());
    store.record_event(EventRecord {
        elapsed_ms,
        observed_at_utc_ms: ended_at_utc_ms,
        kind: if parent_exited.get() {
            "parent_exited".to_owned()
        } else if cancelled.get() {
            "session_cancelled".to_owned()
        } else {
            "session_stopped".to_owned()
        },
        details_json: "{}".to_owned(),
    })?;
    store.finish(ended_at_utc_ms)?;

    Ok(RecordResult {
        session_id,
        output: config.output,
        ended_at_utc_ms,
    })
}

fn run_measurement_session<Observe, Stop>(
    measurement_kind: MeasurementKind,
    config: &RecordConfig,
    count: u64,
    observe: Observe,
    should_stop: Stop,
) -> Result<(), RecordError>
where
    Observe: FnMut(ProbeObservation),
    Stop: FnMut() -> bool,
{
    match measurement_kind {
        MeasurementKind::UdpProbe => {
            run_probe_session(
                config.target,
                ProbeConfig {
                    count,
                    interval: config.interval,
                    timeout: config.timeout,
                    cookie_refresh_interval: Duration::from_secs(20),
                },
                observe,
                should_stop,
            )?;
        }
        MeasurementKind::IcmpEcho => run_icmp_session(
            config.target.ip(),
            IcmpSessionConfig {
                interval: config.interval,
                timeout: config.timeout,
            },
            observe,
            should_stop,
        )?,
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn record_observation(
    store: &mut SessionStore,
    health: &mut HealthStateMachine,
    last_udp_endpoints: &mut Option<Vec<SocketAddr>>,
    platform_error_recorded: &mut bool,
    config: &RecordConfig,
    started: Instant,
    started_at_utc_ms: i64,
    sequence_base: u64,
    observation: ProbeObservation,
) -> Result<(), RecordError> {
    let elapsed_ms = duration_millis(started.elapsed());
    let observed_at_utc_ms = started_at_utc_ms.saturating_add(elapsed_ms as i64);
    let sequence = sequence_base.saturating_add(observation.sequence);
    let (outcome, rtt_micros) = match observation.outcome {
        ProbeOutcome::Reply { rtt } => (SampleOutcome::Reply, Some(duration_micros(rtt))),
        ProbeOutcome::Timeout => (SampleOutcome::Timeout, None),
        ProbeOutcome::Late { rtt } => (SampleOutcome::Late, Some(duration_micros(rtt))),
        ProbeOutcome::Incomplete => (SampleOutcome::Incomplete, None),
    };
    store.record_probe(ProbeSample {
        sequence,
        elapsed_ms,
        observed_at_utc_ms,
        outcome,
        rtt_micros,
    })?;

    if matches!(
        observation.outcome,
        ProbeOutcome::Late { .. } | ProbeOutcome::Incomplete
    ) {
        return Ok(());
    }

    let interface_up = record_platform_state(
        store,
        last_udp_endpoints,
        platform_error_recorded,
        config,
        elapsed_ms,
        observed_at_utc_ms,
    )?;

    let (probe_succeeded, rtt_ms) = match observation.outcome {
        ProbeOutcome::Reply { rtt } => (true, Some(duration_millis(rtt))),
        ProbeOutcome::Timeout | ProbeOutcome::Late { .. } | ProbeOutcome::Incomplete => {
            (false, None)
        }
    };
    if let Some(event) = health.observe(HealthSample {
        elapsed_ms,
        probe_succeeded,
        rtt_ms,
        interface_up,
    }) {
        store.record_event(health_event_record(event, started_at_utc_ms))?;
    }
    Ok(())
}

fn record_platform_state(
    store: &mut SessionStore,
    last_udp_endpoints: &mut Option<Vec<SocketAddr>>,
    platform_error_recorded: &mut bool,
    config: &RecordConfig,
    elapsed_ms: u64,
    observed_at_utc_ms: i64,
) -> Result<bool, RecordError> {
    let mut interface_up = true;
    match platform::route_interface_snapshot(config.target) {
        Ok(snapshot) => {
            interface_up = snapshot.is_up;
            store.record_interface(InterfaceSampleRecord {
                elapsed_ms,
                observed_at_utc_ms,
                name: snapshot.name,
                index: snapshot.index,
                is_up: snapshot.is_up,
                rx_bytes: snapshot.rx_bytes,
                tx_bytes: snapshot.tx_bytes,
                rx_errors: snapshot.rx_errors,
                tx_errors: snapshot.tx_errors,
                rx_discards: snapshot.rx_discards,
                tx_discards: snapshot.tx_discards,
                rx_link_speed_bps: snapshot.rx_link_speed_bps,
                tx_link_speed_bps: snapshot.tx_link_speed_bps,
            })?;
        }
        Err(error) if !*platform_error_recorded => {
            *platform_error_recorded = true;
            store.record_event(EventRecord {
                elapsed_ms,
                observed_at_utc_ms,
                kind: "platform_probe_error".to_owned(),
                details_json: format!("{{\"message\":\"{}\"}}", escape_json(&error.to_string())),
            })?;
        }
        Err(_) => {}
    }

    if let Some(pid) = config.parent_pid {
        match platform::local_udp_endpoints(pid) {
            Ok(endpoints) if last_udp_endpoints.as_ref() != Some(&endpoints) => {
                store.record_event(EventRecord {
                    elapsed_ms,
                    observed_at_utc_ms,
                    kind: "udp_endpoints_changed".to_owned(),
                    details_json: endpoints_json(&endpoints),
                })?;
                *last_udp_endpoints = Some(endpoints);
            }
            Ok(_) | Err(_) => {}
        }
    }
    Ok(interface_up)
}

fn validate(config: &RecordConfig) -> Result<(), RecordError> {
    if config.duration.is_none() && config.parent_pid.is_none() {
        return Err(RecordError::InvalidConfig(
            "either duration or parent_pid is required",
        ));
    }
    if config.interval.is_zero() || config.timeout.is_zero() {
        return Err(RecordError::InvalidConfig(
            "interval and timeout must be greater than zero",
        ));
    }
    Ok(())
}

fn stop_requested<Cancel>(
    deadline: Option<Instant>,
    parent_pid: Option<u32>,
    parent_exited: &Cell<bool>,
    cancelled: &Cell<bool>,
    should_cancel: &mut Cancel,
) -> bool
where
    Cancel: FnMut() -> bool,
{
    if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
        return true;
    }
    if should_cancel() {
        cancelled.set(true);
        return true;
    }
    if let Some(pid) = parent_pid
        && matches!(platform::is_process_alive(pid), Ok(false))
    {
        parent_exited.set(true);
        return true;
    }
    false
}

fn sleep_until_retry(deadline: Option<Instant>, retry: Duration) {
    let duration = deadline.map_or(retry, |deadline| {
        deadline
            .saturating_duration_since(Instant::now())
            .min(retry)
    });
    if !duration.is_zero() {
        std::thread::sleep(duration);
    }
}

fn health_event_record(event: HealthEvent, started_at_utc_ms: i64) -> EventRecord {
    let (elapsed_ms, kind, details_json) = match event {
        HealthEvent::OutageStarted {
            started_at_ms,
            detected_at_ms,
        } => (
            detected_at_ms,
            "outage_started",
            format!("{{\"started_at_ms\":{started_at_ms}}}"),
        ),
        HealthEvent::OutageRecovered {
            started_at_ms,
            recovered_at_ms,
            duration_ms,
        } => (
            recovered_at_ms,
            "outage_recovered",
            format!("{{\"started_at_ms\":{started_at_ms},\"duration_ms\":{duration_ms}}}"),
        ),
        HealthEvent::HighLatencyStarted {
            started_at_ms,
            detected_at_ms,
            threshold_ms,
        } => (
            detected_at_ms,
            "high_latency_started",
            format!("{{\"started_at_ms\":{started_at_ms},\"threshold_ms\":{threshold_ms}}}"),
        ),
        HealthEvent::HighLatencyRecovered {
            started_at_ms,
            recovered_at_ms,
            duration_ms,
        } => (
            recovered_at_ms,
            "high_latency_recovered",
            format!("{{\"started_at_ms\":{started_at_ms},\"duration_ms\":{duration_ms}}}"),
        ),
    };
    EventRecord {
        elapsed_ms,
        observed_at_utc_ms: started_at_utc_ms.saturating_add(elapsed_ms as i64),
        kind: kind.to_owned(),
        details_json,
    }
}

fn endpoints_json(endpoints: &[SocketAddr]) -> String {
    let mut value = String::from("{\"endpoints\":[");
    for (index, endpoint) in endpoints.iter().enumerate() {
        if index > 0 {
            value.push(',');
        }
        write!(value, "\"{}\"", escape_json(&endpoint.to_string()))
            .expect("writing to String cannot fail");
    }
    value.push_str("]}");
    value
}

fn escape_json(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn random_session_id() -> Result<String, RecordError> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| {
        io::Error::other(format!("operating-system randomness failed: {error}"))
    })?;
    let mut value = String::with_capacity(32);
    for byte in bytes {
        write!(value, "{byte:02x}").expect("writing to String cannot fail");
    }
    Ok(value)
}

fn utc_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

fn duration_millis(duration: Duration) -> u64 {
    duration.as_millis().min(u64::MAX as u128) as u64
}

fn duration_micros(duration: Duration) -> u64 {
    duration.as_micros().min(u64::MAX as u128) as u64
}
