use std::{
    fs,
    net::UdpSocket,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

static NEXT_OUTPUT: AtomicU64 = AtomicU64::new(1);

use netdog::{
    cookie::CookieKey,
    network::UdpProbeServer,
    protocol::{Packet, PacketKind},
    recorder::{
        RecordConfig, record_icmp_session_until_with_progress, record_session,
        record_session_until, record_session_until_with_progress,
    },
    service::ProbeService,
    storage::SessionReader,
};

#[test]
fn timed_recording_produces_a_completed_ndog_session() {
    let mut server = UdpProbeServer::bind(
        "127.0.0.1:0".parse().unwrap(),
        CookieKey::from_bytes([0xA5; 32]),
    )
    .unwrap();
    server
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let target = server.local_addr().unwrap();
    let stop_server = Arc::new(AtomicBool::new(false));
    let server_stop = Arc::clone(&stop_server);
    let server_thread = thread::spawn(move || {
        while !server_stop.load(Ordering::Relaxed) {
            server.serve_one().unwrap();
        }
    });
    let output = output_path("timed");

    let result = record_session(RecordConfig {
        target,
        game_endpoint: Some("118.196.39.82:20015".parse().unwrap()),
        output: output.clone(),
        parent_pid: None,
        duration: Some(Duration::from_secs(1)),
        interval: Duration::from_millis(100),
        timeout: Duration::from_millis(500),
        high_latency_threshold: Duration::from_millis(150),
    })
    .unwrap();
    stop_server.store(true, Ordering::Relaxed);
    server_thread.join().unwrap();

    let reader = SessionReader::open(&output).unwrap();
    let summary = reader.summary().unwrap();
    assert_eq!(summary.session_id, result.session_id);
    assert_eq!(summary.status, "completed");
    assert!(summary.sample_count >= 5, "summary={summary:?}");
    assert!(summary.reply_count >= 5, "summary={summary:?}");
    assert_eq!(summary.ended_at_utc_ms, result.ended_at_utc_ms.into());
    let started_event = reader
        .events()
        .unwrap()
        .into_iter()
        .find(|event| event.kind == "session_started")
        .unwrap();
    assert!(started_event.details_json.contains("\"interval_ms\":100"));
    assert!(started_event.details_json.contains("\"timeout_ms\":500"));
    assert!(started_event.details_json.contains("\"tool_version\""));
    let game_endpoint_event = reader
        .events()
        .unwrap()
        .into_iter()
        .find(|event| event.kind == "game_endpoint_detected")
        .unwrap();
    assert_eq!(
        game_endpoint_event.details_json,
        r#"{"endpoint":"118.196.39.82:20015"}"#
    );

    drop(reader);
    fs::remove_file(output).unwrap();
}

#[test]
fn recording_reports_each_persisted_probe_to_a_progress_callback() {
    let mut server = UdpProbeServer::bind(
        "127.0.0.1:0".parse().unwrap(),
        CookieKey::from_bytes([0xA5; 32]),
    )
    .unwrap();
    server
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let target = server.local_addr().unwrap();
    let stop_server = Arc::new(AtomicBool::new(false));
    let server_stop = Arc::clone(&stop_server);
    let server_thread = thread::spawn(move || {
        while !server_stop.load(Ordering::Relaxed) {
            server.serve_one().unwrap();
        }
    });
    let output = output_path("progress");
    let mut progress = Vec::new();

    record_session_until_with_progress(
        RecordConfig {
            target,
            game_endpoint: None,
            output: output.clone(),
            parent_pid: None,
            duration: Some(Duration::from_millis(450)),
            interval: Duration::from_millis(50),
            timeout: Duration::from_millis(200),
            high_latency_threshold: Duration::from_millis(150),
        },
        |observation| progress.push(observation),
        || false,
    )
    .unwrap();
    stop_server.store(true, Ordering::Relaxed);
    server_thread.join().unwrap();

    let summary = SessionReader::open(&output).unwrap().summary().unwrap();
    assert!(progress.len() >= 5, "progress={progress:?}");
    assert_eq!(
        progress
            .iter()
            .filter(|observation| !matches!(
                observation.outcome,
                netdog::network::ProbeOutcome::Incomplete
            ))
            .count() as u64,
        summary.sample_count
    );

    fs::remove_file(output).unwrap();
}

#[cfg(windows)]
#[test]
fn client_only_icmp_recording_needs_no_udp_service_on_the_ds() {
    let output = output_path("icmp-client-only");
    let mut progress = Vec::new();

    record_icmp_session_until_with_progress(
        RecordConfig {
            target: "127.0.0.1:0".parse().unwrap(),
            game_endpoint: Some("127.0.0.1:20015".parse().unwrap()),
            output: output.clone(),
            parent_pid: None,
            duration: Some(Duration::from_millis(250)),
            interval: Duration::from_millis(50),
            timeout: Duration::from_millis(200),
            high_latency_threshold: Duration::from_millis(150),
        },
        |observation| progress.push(observation),
        || false,
    )
    .unwrap();

    let reader = SessionReader::open(&output).unwrap();
    let summary = reader.summary().unwrap();
    assert!(summary.reply_count >= 3, "summary={summary:?}");
    assert!(progress.len() >= 3, "progress={progress:?}");
    let settings = reader
        .events()
        .unwrap()
        .into_iter()
        .find(|event| event.kind == "session_started")
        .unwrap();
    assert!(
        settings
            .details_json
            .contains(r#""measurement_kind":"icmp_echo""#)
    );

    drop(reader);
    fs::remove_file(output).unwrap();
}

#[test]
fn recording_emits_outage_and_recovery_events() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let target = socket.local_addr().unwrap();
    let stop_server = Arc::new(AtomicBool::new(false));
    let server_stop = Arc::clone(&stop_server);
    let server_thread = thread::spawn(move || {
        let mut service = ProbeService::new(CookieKey::from_bytes([0xA5; 32]));
        let mut buffer = [0_u8; 2_048];
        let mut probe_count = 0;
        while !server_stop.load(Ordering::Relaxed) {
            let Ok((length, source)) = socket.recv_from(&mut buffer) else {
                continue;
            };
            let kind = Packet::decode(&buffer[..length]).unwrap().kind;
            let response = service.handle(&buffer[..length], source, 300);
            if kind == PacketKind::Probe {
                probe_count += 1;
            }
            if (kind != PacketKind::Probe || probe_count > 3)
                && let Some(response) = response
            {
                socket.send_to(&response, source).unwrap();
            }
        }
    });
    let output = output_path("outage");

    record_session(RecordConfig {
        target,
        game_endpoint: None,
        output: output.clone(),
        parent_pid: None,
        duration: Some(Duration::from_secs(1)),
        interval: Duration::from_millis(70),
        timeout: Duration::from_millis(50),
        high_latency_threshold: Duration::from_millis(150),
    })
    .unwrap();
    stop_server.store(true, Ordering::Relaxed);
    server_thread.join().unwrap();

    let reader = SessionReader::open(&output).unwrap();
    let events = reader.events().unwrap();
    assert!(events.iter().any(|event| event.kind == "outage_started"));
    assert!(events.iter().any(|event| event.kind == "outage_recovered"));

    drop(reader);
    fs::remove_file(output).unwrap();
}

#[test]
fn recording_preserves_in_flight_probes_without_calling_them_loss() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let target = socket.local_addr().unwrap();
    let stop_server = Arc::new(AtomicBool::new(false));
    let server_stop = Arc::clone(&stop_server);
    let server_thread = thread::spawn(move || {
        let mut service = ProbeService::new(CookieKey::from_bytes([0xA5; 32]));
        let mut buffer = [0_u8; 2_048];
        while !server_stop.load(Ordering::Relaxed) {
            let Ok((length, source)) = socket.recv_from(&mut buffer) else {
                continue;
            };
            let packet = Packet::decode(&buffer[..length]).unwrap();
            if packet.kind == PacketKind::Hello
                && let Some(challenge) = service.handle(&buffer[..length], source, 300)
            {
                socket.send_to(&challenge, source).unwrap();
            }
        }
    });
    let output = output_path("incomplete");

    record_session(RecordConfig {
        target,
        game_endpoint: None,
        output: output.clone(),
        parent_pid: None,
        duration: Some(Duration::from_millis(600)),
        interval: Duration::from_millis(100),
        timeout: Duration::from_secs(3),
        high_latency_threshold: Duration::from_millis(150),
    })
    .unwrap();
    stop_server.store(true, Ordering::Relaxed);
    server_thread.join().unwrap();

    let reader = SessionReader::open(&output).unwrap();
    let summary = reader.summary().unwrap();
    assert_eq!(summary.sample_count, 0);
    assert_eq!(summary.timeout_count, 0);
    assert!(summary.incomplete_count >= 2, "summary={summary:?}");

    drop(reader);
    fs::remove_file(output).unwrap();
}

#[cfg(windows)]
#[test]
fn unreachable_probe_endpoint_still_records_the_local_route_state() {
    let unused_socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let target = unused_socket.local_addr().unwrap();
    drop(unused_socket);
    let output = output_path("unreachable");

    record_session(RecordConfig {
        target,
        game_endpoint: None,
        output: output.clone(),
        parent_pid: None,
        duration: Some(Duration::from_millis(100)),
        interval: Duration::from_millis(50),
        timeout: Duration::from_secs(3),
        high_latency_threshold: Duration::from_millis(150),
    })
    .unwrap();

    let reader = SessionReader::open(&output).unwrap();
    assert!(!reader.interface_samples().unwrap().is_empty());
    assert_eq!(reader.summary().unwrap().sample_count, 0);

    drop(reader);
    fs::remove_file(output).unwrap();
}

#[test]
fn cancellation_finishes_and_checkpoints_the_session() {
    let mut server = UdpProbeServer::bind(
        "127.0.0.1:0".parse().unwrap(),
        CookieKey::from_bytes([0xA5; 32]),
    )
    .unwrap();
    server
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let target = server.local_addr().unwrap();
    let stop_server = Arc::new(AtomicBool::new(false));
    let server_stop = Arc::clone(&stop_server);
    let server_thread = thread::spawn(move || {
        while !server_stop.load(Ordering::Relaxed) {
            server.serve_one().unwrap();
        }
    });
    let output = output_path("cancel");
    let started = Instant::now();

    record_session_until(
        RecordConfig {
            target,
            game_endpoint: None,
            output: output.clone(),
            parent_pid: None,
            duration: Some(Duration::from_secs(5)),
            interval: Duration::from_millis(50),
            timeout: Duration::from_millis(200),
            high_latency_threshold: Duration::from_millis(150),
        },
        || started.elapsed() >= Duration::from_millis(200),
    )
    .unwrap();
    stop_server.store(true, Ordering::Relaxed);
    server_thread.join().unwrap();

    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(!std::path::PathBuf::from(format!("{}-wal", output.display())).exists());
    assert!(!std::path::PathBuf::from(format!("{}-shm", output.display())).exists());
    let reader = SessionReader::open(&output).unwrap();
    assert_eq!(reader.summary().unwrap().status, "completed");
    assert!(
        reader
            .events()
            .unwrap()
            .iter()
            .any(|event| event.kind == "session_cancelled")
    );
    drop(reader);
    fs::remove_file(output).unwrap();
}

#[cfg(windows)]
#[test]
fn recording_stops_automatically_when_the_parent_process_exits() {
    let mut server = UdpProbeServer::bind(
        "127.0.0.1:0".parse().unwrap(),
        CookieKey::from_bytes([0xA5; 32]),
    )
    .unwrap();
    server
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let target = server.local_addr().unwrap();
    let stop_server = Arc::new(AtomicBool::new(false));
    let server_stop = Arc::clone(&stop_server);
    let server_thread = thread::spawn(move || {
        while !server_stop.load(Ordering::Relaxed) {
            server.serve_one().unwrap();
        }
    });
    let mut parent = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", "Start-Sleep -Milliseconds 350"])
        .spawn()
        .unwrap();
    let output = output_path("parent");
    let started = std::time::Instant::now();

    record_session(RecordConfig {
        target,
        game_endpoint: None,
        output: output.clone(),
        parent_pid: Some(parent.id()),
        duration: Some(Duration::from_secs(5)),
        interval: Duration::from_millis(50),
        timeout: Duration::from_millis(100),
        high_latency_threshold: Duration::from_millis(150),
    })
    .unwrap();
    parent.wait().unwrap();
    stop_server.store(true, Ordering::Relaxed);
    server_thread.join().unwrap();

    assert!(started.elapsed() < Duration::from_secs(2));
    let reader = SessionReader::open(&output).unwrap();
    assert!(
        reader
            .events()
            .unwrap()
            .iter()
            .any(|event| event.kind == "parent_exited")
    );

    drop(reader);
    fs::remove_file(output).unwrap();
}

fn output_path(label: &str) -> std::path::PathBuf {
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "netdog-recorder-{label}-{}-{timestamp}-{}.ndog",
        std::process::id(),
        NEXT_OUTPUT.fetch_add(1, Ordering::Relaxed),
    ))
}
