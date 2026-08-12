use std::{fs, time::SystemTime};

use netdog::local_data::{CleanupSummary, delete_monitoring_data, monitoring_data_exists};

fn temporary_directory(test_name: &str) -> std::path::PathBuf {
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("netdog-{test_name}-{}-{nonce}", std::process::id()))
}

#[test]
fn cleanup_removes_only_netdog_monitoring_files() {
    let directory = temporary_directory("cleanup");
    fs::create_dir_all(directory.join("keep-directory")).unwrap();
    fs::write(directory.join("netdog-100.ndog"), b"session").unwrap();
    fs::write(directory.join("netdog-100.html"), b"report").unwrap();
    fs::write(directory.join("netdog-101.ndog-wal"), b"wal").unwrap();
    fs::write(directory.join("notes.txt"), b"keep").unwrap();

    assert!(monitoring_data_exists(&directory).unwrap());
    let result = delete_monitoring_data(&directory).unwrap();

    assert_eq!(
        result,
        CleanupSummary {
            files_removed: 3,
            bytes_removed: 16,
        }
    );
    assert!(directory.join("notes.txt").exists());
    assert!(directory.join("keep-directory").exists());
    assert!(!directory.join("netdog-100.ndog").exists());
    assert!(!directory.join("netdog-100.html").exists());
    assert!(!directory.join("netdog-101.ndog-wal").exists());
    assert!(!monitoring_data_exists(&directory).unwrap());

    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn cleanup_accepts_a_missing_sessions_directory() {
    let directory = temporary_directory("missing");

    let result = delete_monitoring_data(&directory).unwrap();

    assert_eq!(result, CleanupSummary::default());
    assert!(!monitoring_data_exists(&directory).unwrap());
}
