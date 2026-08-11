use std::time::Duration;

use netdog::measurement::ProbeTracker;
use netdog::measurement::ReplyDisposition;

#[test]
fn a_reply_produces_an_end_to_end_rtt_sample() {
    let mut tracker = ProbeTracker::new(60);
    tracker.record_sent(11, Duration::from_millis(100));
    tracker.record_reply(11, Duration::from_millis(137));

    let snapshot = tracker.snapshot(Duration::from_millis(137), Duration::from_secs(1));

    assert_eq!(snapshot.sent, 1);
    assert_eq!(snapshot.received, 1);
    assert_eq!(snapshot.lost, 0);
    assert_eq!(snapshot.latest_rtt, Some(Duration::from_millis(37)));
}

#[test]
fn an_unanswered_probe_counts_as_lost_only_after_its_deadline() {
    let mut tracker = ProbeTracker::new(60);
    tracker.record_sent(1, Duration::from_millis(0));
    tracker.record_sent(2, Duration::from_millis(100));
    tracker.record_reply(2, Duration::from_millis(120));

    let before_deadline = tracker.snapshot(Duration::from_millis(900), Duration::from_secs(1));
    assert_eq!(before_deadline.lost, 0);

    let after_deadline = tracker.snapshot(Duration::from_secs(1), Duration::from_secs(1));
    assert_eq!(after_deadline.sent, 2);
    assert_eq!(after_deadline.received, 1);
    assert_eq!(after_deadline.lost, 1);
    assert_eq!(after_deadline.loss_ratio, Some(0.5));
}

#[test]
fn pending_probes_are_excluded_from_the_loss_denominator() {
    let mut tracker = ProbeTracker::new(60);
    tracker.record_sent(1, Duration::ZERO);

    let snapshot = tracker.snapshot(Duration::from_millis(999), Duration::from_secs(1));

    assert_eq!(snapshot.loss_ratio, None);
}

#[test]
fn a_reply_after_its_deadline_is_reported_as_late_not_successful() {
    let mut tracker = ProbeTracker::new(60);
    tracker.record_sent(1, Duration::ZERO);
    tracker.snapshot(Duration::from_secs(1), Duration::from_secs(1));
    tracker.record_reply(1, Duration::from_millis(1_100));

    let snapshot = tracker.snapshot(Duration::from_millis(1_100), Duration::from_secs(1));

    assert_eq!(snapshot.received, 0);
    assert_eq!(snapshot.lost, 1);
    assert_eq!(snapshot.late, 1);
    assert_eq!(snapshot.loss_ratio, Some(1.0));
}

#[test]
fn reply_is_atomically_classified_against_its_deadline() {
    let mut tracker = ProbeTracker::new(60);
    tracker.record_sent(1, Duration::ZERO);

    let disposition =
        tracker.record_reply_with_deadline(1, Duration::from_millis(1_001), Duration::from_secs(1));
    let snapshot = tracker.snapshot(Duration::from_millis(1_001), Duration::from_secs(1));

    assert_eq!(disposition, ReplyDisposition::Late);
    assert_eq!(snapshot.received, 0);
    assert_eq!(snapshot.lost, 1);
    assert_eq!(snapshot.late, 1);
}

#[test]
fn snapshot_summarizes_recent_rtt_samples_and_jitter() {
    let mut tracker = ProbeTracker::new(60);
    for (sequence, rtt_ms) in [(1, 10), (2, 20), (3, 30)] {
        let sent_at = Duration::from_secs(sequence);
        tracker.record_sent(sequence, sent_at);
        tracker.record_reply(sequence, sent_at + Duration::from_millis(rtt_ms));
    }

    let snapshot = tracker.snapshot(Duration::from_secs(4), Duration::from_secs(1));

    assert_eq!(snapshot.mean_rtt, Some(Duration::from_millis(20)));
    assert_eq!(snapshot.p50_rtt, Some(Duration::from_millis(20)));
    assert_eq!(snapshot.p95_rtt, Some(Duration::from_millis(30)));
    assert_eq!(
        snapshot.rtt_variation,
        Some(Duration::from_nanos(1_210_937))
    );
}
