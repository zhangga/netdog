use std::{fs, process::Command, thread, time::Duration};

use netdog::{
    cookie::CookieKey,
    network::UdpProbeServer,
    storage::{ProbeSample, SampleOutcome, SessionMetadata, SessionReader, SessionStore},
};

#[test]
fn probe_command_prints_machine_readable_measurements() {
    let mut server = UdpProbeServer::bind(
        "127.0.0.1:0".parse().unwrap(),
        CookieKey::from_bytes([0xA5; 32]),
    )
    .unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let endpoint = server.local_addr().unwrap();
    let server_thread = thread::spawn(move || {
        for _ in 0..4 {
            server.serve_one().unwrap();
        }
    });

    let output = Command::new(env!("CARGO_BIN_EXE_netdog"))
        .args([
            "probe",
            "--target",
            &endpoint.to_string(),
            "--count",
            "3",
            "--interval-ms",
            "1",
            "--timeout-ms",
            "200",
            "--json",
        ])
        .output()
        .unwrap();
    server_thread.join().unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("\"sent\":3"));
    assert!(stdout.contains("\"received\":3"));
    assert!(stdout.contains("\"probe_loss_ratio\":0.000000"));
}

#[test]
fn record_command_creates_a_testable_ndog_file() {
    let mut server = UdpProbeServer::bind(
        "127.0.0.1:0".parse().unwrap(),
        CookieKey::from_bytes([0xA5; 32]),
    )
    .unwrap();
    server
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let endpoint = server.local_addr().unwrap();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let server_stop = std::sync::Arc::clone(&stop);
    let server_thread = thread::spawn(move || {
        while !server_stop.load(std::sync::atomic::Ordering::Relaxed) {
            server.serve_one().unwrap();
        }
    });
    let database =
        std::env::temp_dir().join(format!("netdog-cli-record-{}.ndog", std::process::id()));

    let output = Command::new(env!("CARGO_BIN_EXE_netdog"))
        .args([
            "record",
            "--target",
            &endpoint.to_string(),
            "--output",
            database.to_str().unwrap(),
            "--duration-secs",
            "1",
            "--interval-ms",
            "100",
            "--timeout-ms",
            "200",
        ])
        .output()
        .unwrap();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    server_thread.join().unwrap();

    assert!(
        output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let reader = SessionReader::open(&database).unwrap();
    let summary = reader.summary().unwrap();
    assert_eq!(summary.status, "completed");
    assert!(summary.sample_count >= 5, "summary={summary:?}");

    drop(reader);
    fs::remove_file(database).unwrap();
}

#[test]
fn report_command_creates_an_html_file_from_an_ndog_session() {
    let root = std::env::temp_dir().join(format!("netdog-cli-report-{}", std::process::id()));
    let database = root.with_extension("ndog");
    let html = root.with_extension("html");
    let mut store = SessionStore::create(
        &database,
        SessionMetadata {
            session_id: "cli-report".to_owned(),
            started_at_utc_ms: 1_700_000_000_000,
            probe_target: "127.0.0.1:39090".to_owned(),
            parent_pid: None,
        },
    )
    .unwrap();
    store
        .record_probe(ProbeSample {
            sequence: 1,
            elapsed_ms: 1_000,
            observed_at_utc_ms: 1_700_000_001_000,
            outcome: SampleOutcome::Reply,
            rtt_micros: Some(1_000),
        })
        .unwrap();
    store.finish(1_700_000_002_000).unwrap();
    drop(store);

    let output = Command::new(env!("CARGO_BIN_EXE_netdog"))
        .args([
            "report",
            "--input",
            database.to_str().unwrap(),
            "--output",
            html.to_str().unwrap(),
        ])
        .output()
        .unwrap();

    assert!(output.status.success());
    assert!(
        fs::read_to_string(&html)
            .unwrap()
            .contains("NetDog Network Report")
    );
    fs::remove_file(database).unwrap();
    fs::remove_file(html).unwrap();
}

#[test]
fn inspect_command_prints_a_machine_readable_session_summary() {
    let database =
        std::env::temp_dir().join(format!("netdog-cli-inspect-{}.ndog", std::process::id()));
    let mut store = SessionStore::create(
        &database,
        SessionMetadata {
            session_id: "inspect-session".to_owned(),
            started_at_utc_ms: 1_700_000_000_000,
            probe_target: "127.0.0.1:39090".to_owned(),
            parent_pid: None,
        },
    )
    .unwrap();
    store
        .record_probe(ProbeSample {
            sequence: 1,
            elapsed_ms: 1_000,
            observed_at_utc_ms: 1_700_000_001_000,
            outcome: SampleOutcome::Timeout,
            rtt_micros: None,
        })
        .unwrap();
    store.finish(1_700_000_002_000).unwrap();
    drop(store);

    let output = Command::new(env!("CARGO_BIN_EXE_netdog"))
        .args(["inspect", "--input", database.to_str().unwrap(), "--json"])
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("\"session_id\":\"inspect-session\""));
    assert!(stdout.contains("\"sample_count\":1"));
    assert!(stdout.contains("\"probe_loss_ratio\":1.000000"));
    fs::remove_file(database).unwrap();
}
