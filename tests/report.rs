use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use netdog::{
    report::write_html_report,
    storage::{
        EventRecord, InterfaceSampleRecord, ProbeSample, SampleOutcome, SessionMetadata,
        SessionStore,
    },
};

static NEXT_FILE: AtomicU64 = AtomicU64::new(1);

#[test]
fn ndog_session_generates_a_self_contained_html_report() {
    let database = temp_path("ndog");
    let html = temp_path("html");
    let mut store = SessionStore::create(
        &database,
        SessionMetadata {
            session_id: "report-session".to_owned(),
            started_at_utc_ms: 1_700_000_000_000,
            probe_target: "203.0.113.10:39090".to_owned(),
            parent_pid: None,
        },
    )
    .unwrap();
    store
        .record_probe(sample(1, SampleOutcome::Reply, Some(25_000)))
        .unwrap();
    store
        .record_probe(sample(2, SampleOutcome::Timeout, None))
        .unwrap();
    store
        .record_interface(InterfaceSampleRecord {
            elapsed_ms: 1_000,
            observed_at_utc_ms: 1_700_000_001_000,
            name: "Ethernet".to_owned(),
            index: 7,
            is_up: true,
            rx_bytes: 1_000,
            tx_bytes: 2_000,
            rx_errors: 0,
            tx_errors: 0,
            rx_discards: 0,
            tx_discards: 0,
            rx_link_speed_bps: 1_000_000_000,
            tx_link_speed_bps: 1_000_000_000,
        })
        .unwrap();
    store
        .record_event(EventRecord {
            elapsed_ms: 2_000,
            observed_at_utc_ms: 1_700_000_002_000,
            kind: "outage_started".to_owned(),
            details_json: "{}".to_owned(),
        })
        .unwrap();
    store
        .record_event(EventRecord {
            elapsed_ms: 0,
            observed_at_utc_ms: 1_700_000_000_000,
            kind: "session_started".to_owned(),
            details_json: "{\"interval_ms\":1000,\"timeout_ms\":3000}".to_owned(),
        })
        .unwrap();
    store.finish(1_700_000_003_000).unwrap();
    drop(store);

    write_html_report(&database, &html).unwrap();
    let rendered = fs::read_to_string(&html).unwrap();

    assert!(rendered.contains("NetDog Network Report"));
    assert!(rendered.contains("203.0.113.10:39090"));
    assert!(rendered.contains("50.0%"));
    assert!(rendered.contains("outage_started"));
    assert!(rendered.contains("<svg"));
    assert!(rendered.contains("Route interface"));
    assert!(rendered.contains("Ethernet"));
    assert!(rendered.contains("all processes"));
    assert!(rendered.contains("Capture settings"));
    assert!(rendered.contains("&quot;timeout_ms&quot;:3000"));

    fs::remove_file(database).unwrap();
    fs::remove_file(html).unwrap();
}

#[test]
fn report_does_not_call_an_unmeasured_session_zero_loss() {
    let database = temp_path("ndog");
    let html = temp_path("html");
    let mut store = SessionStore::create(
        &database,
        SessionMetadata {
            session_id: "unreachable-session".to_owned(),
            started_at_utc_ms: 1_700_000_000_000,
            probe_target: "203.0.113.10:39090".to_owned(),
            parent_pid: None,
        },
    )
    .unwrap();
    store
        .record_event(EventRecord {
            elapsed_ms: 500,
            observed_at_utc_ms: 1_700_000_000_500,
            kind: "probe_transport_error".to_owned(),
            details_json: "{}".to_owned(),
        })
        .unwrap();
    store.finish(1_700_000_001_000).unwrap();
    drop(store);

    write_html_report(&database, &html).unwrap();
    let rendered = fs::read_to_string(&html).unwrap();

    assert!(rendered.contains("<div class=\"value\">N/A</div>"));
    assert!(!rendered.contains("<div class=\"value\">0.0%</div>"));

    fs::remove_file(database).unwrap();
    fs::remove_file(html).unwrap();
}

#[test]
fn report_refuses_to_overwrite_its_ndog_input() {
    let database = temp_path("ndog");
    let mut store = SessionStore::create(
        &database,
        SessionMetadata {
            session_id: "preserved-session".to_owned(),
            started_at_utc_ms: 1_700_000_000_000,
            probe_target: "203.0.113.10:39090".to_owned(),
            parent_pid: None,
        },
    )
    .unwrap();
    store.finish(1_700_000_001_000).unwrap();
    drop(store);
    let before = fs::read(&database).unwrap();

    let error = write_html_report(&database, &database).unwrap_err();

    assert!(error.to_string().contains("same path"));
    assert_eq!(fs::read(&database).unwrap(), before);
    fs::remove_file(database).unwrap();
}

#[test]
fn report_handles_replies_that_arrive_out_of_sequence_order() {
    let database = temp_path("ndog");
    let html = temp_path("html");
    let mut store = SessionStore::create(
        &database,
        SessionMetadata {
            session_id: "reordered-session".to_owned(),
            started_at_utc_ms: 1_700_000_000_000,
            probe_target: "203.0.113.10:39090".to_owned(),
            parent_pid: None,
        },
    )
    .unwrap();
    store
        .record_probe(ProbeSample {
            sequence: 1,
            elapsed_ms: 100,
            observed_at_utc_ms: 1_700_000_000_100,
            outcome: SampleOutcome::Reply,
            rtt_micros: Some(90_000),
        })
        .unwrap();
    store
        .record_probe(ProbeSample {
            sequence: 3,
            elapsed_ms: 200,
            observed_at_utc_ms: 1_700_000_000_200,
            outcome: SampleOutcome::Late,
            rtt_micros: Some(200_000),
        })
        .unwrap();
    store
        .record_probe(ProbeSample {
            sequence: 2,
            elapsed_ms: 30,
            observed_at_utc_ms: 1_700_000_000_030,
            outcome: SampleOutcome::Reply,
            rtt_micros: Some(10_000),
        })
        .unwrap();
    store.finish(1_700_000_001_000).unwrap();
    drop(store);

    write_html_report(&database, &html).unwrap();
    let rendered = fs::read_to_string(&html).unwrap();

    assert!(rendered.contains("<svg"));
    assert!(rendered.contains("max 90.0 ms"));

    fs::remove_file(database).unwrap();
    fs::remove_file(html).unwrap();
}

fn sample(sequence: u64, outcome: SampleOutcome, rtt_micros: Option<u64>) -> ProbeSample {
    ProbeSample {
        sequence,
        elapsed_ms: sequence * 1_000,
        observed_at_utc_ms: 1_700_000_000_000 + (sequence as i64 * 1_000),
        outcome,
        rtt_micros,
    }
}

fn temp_path(extension: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "netdog-report-test-{}-{}.{}",
        std::process::id(),
        NEXT_FILE.fetch_add(1, Ordering::Relaxed),
        extension
    ))
}
