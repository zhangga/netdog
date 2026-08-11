use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use netdog::storage::{
    EventRecord, InterfaceSampleRecord, ProbeSample, SampleOutcome, SessionMetadata, SessionReader,
    SessionStore, append_session_events,
};
use rusqlite::Connection;

static NEXT_FILE: AtomicU64 = AtomicU64::new(1);

#[test]
fn recorded_session_can_be_reopened_and_summarized() {
    let path = temp_ndog_path();
    let metadata = SessionMetadata {
        session_id: "test-session".to_owned(),
        started_at_utc_ms: 1_700_000_000_000,
        probe_target: "127.0.0.1:39090".to_owned(),
        parent_pid: Some(1234),
    };
    let mut store = SessionStore::create(&path, metadata).unwrap();
    store
        .record_probe(ProbeSample {
            sequence: 1,
            elapsed_ms: 1_000,
            observed_at_utc_ms: 1_700_000_001_000,
            outcome: SampleOutcome::Reply,
            rtt_micros: Some(25_000),
        })
        .unwrap();
    store
        .record_event(EventRecord {
            elapsed_ms: 1_100,
            observed_at_utc_ms: 1_700_000_001_100,
            kind: "marker".to_owned(),
            details_json: "{\"note\":\"lag\"}".to_owned(),
        })
        .unwrap();
    store.finish(1_700_000_002_000).unwrap();
    drop(store);

    let reader = SessionReader::open(&path).unwrap();
    let summary = reader.summary().unwrap();
    assert_eq!(summary.session_id, "test-session");
    assert_eq!(summary.sample_count, 1);
    assert_eq!(summary.reply_count, 1);
    assert_eq!(summary.event_count, 1);
    assert_eq!(summary.mean_rtt_micros, Some(25_000));
    assert_eq!(summary.ended_at_utc_ms, Some(1_700_000_002_000));

    drop(reader);
    fs::remove_file(path).unwrap();
}

#[test]
fn route_interface_samples_are_preserved_in_the_session() {
    let path = temp_ndog_path();
    let mut store = SessionStore::create(
        &path,
        SessionMetadata {
            session_id: "interface-session".to_owned(),
            started_at_utc_ms: 1_700_000_000_000,
            probe_target: "127.0.0.1:39090".to_owned(),
            parent_pid: None,
        },
    )
    .unwrap();
    store
        .record_interface(InterfaceSampleRecord {
            elapsed_ms: 1_000,
            observed_at_utc_ms: 1_700_000_001_000,
            name: "Ethernet".to_owned(),
            index: 7,
            is_up: true,
            rx_bytes: 100,
            tx_bytes: 200,
            rx_errors: 1,
            tx_errors: 2,
            rx_discards: 3,
            tx_discards: 4,
            rx_link_speed_bps: 1_000_000_000,
            tx_link_speed_bps: 1_000_000_000,
        })
        .unwrap();
    store.finish(1_700_000_002_000).unwrap();
    drop(store);

    let reader = SessionReader::open(&path).unwrap();
    let samples = reader.interface_samples().unwrap();
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].name, "Ethernet");
    assert_eq!(samples[0].rx_bytes, 100);
    assert_eq!(samples[0].tx_discards, 4);

    drop(reader);
    fs::remove_file(path).unwrap();
}

#[test]
fn completed_session_accepts_buffered_game_log_telemetry_before_reporting() {
    let path = temp_ndog_path();
    let mut store = SessionStore::create(
        &path,
        SessionMetadata {
            session_id: "game-log-session".to_owned(),
            started_at_utc_ms: 1_700_000_000_000,
            probe_target: "118.196.51.97".to_owned(),
            parent_pid: None,
        },
    )
    .unwrap();
    store.finish(1_700_000_002_000).unwrap();
    drop(store);

    append_session_events(
        &path,
        &[EventRecord {
            elapsed_ms: 1_000,
            observed_at_utc_ms: 1_700_000_001_000,
            kind: "game_reported_ping".to_owned(),
            details_json: r#"{"rtt_ms":28}"#.to_owned(),
        }],
    )
    .unwrap();

    let reader = SessionReader::open(&path).unwrap();
    assert!(reader.events().unwrap().iter().any(|event| {
        event.kind == "game_reported_ping" && event.details_json == r#"{"rtt_ms":28}"#
    }));

    drop(reader);
    fs::remove_file(path).unwrap();
}

#[test]
fn unfinished_session_remains_readable_after_the_writer_is_dropped() {
    let path = temp_ndog_path();
    let mut store = SessionStore::create(
        &path,
        SessionMetadata {
            session_id: "interrupted-session".to_owned(),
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
    drop(store);

    let reader = SessionReader::open(&path).unwrap();
    let summary = reader.summary().unwrap();
    assert_eq!(summary.status, "recording");
    assert_eq!(summary.ended_at_utc_ms, None);
    assert_eq!(summary.sample_count, 1);

    drop(reader);
    fs::remove_file(path).unwrap();
}

#[test]
fn finished_session_switches_back_to_single_file_journaling() {
    let path = temp_ndog_path();
    let mut store = SessionStore::create(
        &path,
        SessionMetadata {
            session_id: "single-file-session".to_owned(),
            started_at_utc_ms: 1_700_000_000_000,
            probe_target: "127.0.0.1:39090".to_owned(),
            parent_pid: None,
        },
    )
    .unwrap();

    store.finish(1_700_000_001_000).unwrap();
    drop(store);

    let connection = Connection::open(&path).unwrap();
    let mode: String = connection
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode.to_ascii_lowercase(), "delete");
    drop(connection);
    assert!(!std::path::PathBuf::from(format!("{}-wal", path.display())).exists());
    assert!(!std::path::PathBuf::from(format!("{}-shm", path.display())).exists());
    fs::remove_file(path).unwrap();
}

#[test]
fn finish_reports_a_busy_reader_instead_of_claiming_single_file_success() {
    let path = temp_ndog_path();
    let mut store = SessionStore::create(
        &path,
        SessionMetadata {
            session_id: "busy-reader-session".to_owned(),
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
            rtt_micros: Some(10_000),
        })
        .unwrap();
    let reader = Connection::open(&path).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    let _: i64 = reader
        .query_row("SELECT COUNT(*) FROM probe_samples", [], |row| row.get(0))
        .unwrap();

    let error = store.finish(1_700_000_002_000).unwrap_err();

    assert!(matches!(
        error,
        rusqlite::Error::SqliteFailure(ref inner, _)
            if inner.code == rusqlite::ErrorCode::DatabaseBusy
    ));
    reader.execute_batch("COMMIT").unwrap();
    drop(reader);
    store.finish(1_700_000_002_000).unwrap();
    drop(store);
    fs::remove_file(path).unwrap();
}

fn temp_ndog_path() -> PathBuf {
    std::env::temp_dir().join(format!(
        "netdog-storage-test-{}-{}.ndog",
        std::process::id(),
        NEXT_FILE.fetch_add(1, Ordering::Relaxed)
    ))
}
