#[path = "../src/health.rs"]
mod health;

use health::{HealthConfig, HealthEvent, HealthSample, HealthStateMachine};

fn sample(
    elapsed_ms: u64,
    probe_succeeded: bool,
    rtt_ms: Option<u64>,
    interface_up: bool,
) -> HealthSample {
    HealthSample {
        elapsed_ms,
        probe_succeeded,
        rtt_ms,
        interface_up,
    }
}

#[test]
fn a_single_failed_probe_does_not_report_an_outage() {
    let mut health = HealthStateMachine::new(HealthConfig {
        high_latency_threshold_ms: 150,
    });

    assert_eq!(health.observe(sample(0, false, None, true)), None);
    assert_eq!(health.observe(sample(1_000, true, Some(40), true)), None);
}

#[test]
fn three_consecutive_failed_periods_report_one_outage() {
    let mut health = HealthStateMachine::new(HealthConfig {
        high_latency_threshold_ms: 150,
    });

    assert_eq!(health.observe(sample(0, false, None, true)), None);
    assert_eq!(health.observe(sample(1_000, false, None, true)), None);
    assert_eq!(
        health.observe(sample(2_000, false, None, true)),
        Some(HealthEvent::OutageStarted {
            started_at_ms: 0,
            detected_at_ms: 2_000,
        })
    );
    assert_eq!(health.observe(sample(3_000, false, None, true)), None);
}

#[test]
fn first_success_after_an_outage_reports_recovery_with_duration() {
    let mut health = HealthStateMachine::new(HealthConfig {
        high_latency_threshold_ms: 150,
    });

    health.observe(sample(1_000, false, None, true));
    health.observe(sample(2_000, false, None, true));
    health.observe(sample(3_000, false, None, true));
    assert_eq!(health.observe(sample(4_000, false, None, true)), None);
    assert_eq!(
        health.observe(sample(5_500, true, Some(45), true)),
        Some(HealthEvent::OutageRecovered {
            started_at_ms: 1_000,
            recovered_at_ms: 5_500,
            duration_ms: 4_500,
        })
    );
    assert_eq!(health.observe(sample(6_500, true, Some(45), true)), None);
}

#[test]
fn three_high_rtt_samples_report_high_latency_once() {
    let mut health = HealthStateMachine::new(HealthConfig {
        high_latency_threshold_ms: 150,
    });

    assert_eq!(health.observe(sample(0, true, Some(150), true)), None);
    assert_eq!(health.observe(sample(1_000, true, Some(151), true)), None);
    assert_eq!(health.observe(sample(2_000, true, Some(180), true)), None);
    assert_eq!(
        health.observe(sample(3_000, true, Some(200), true)),
        Some(HealthEvent::HighLatencyStarted {
            started_at_ms: 1_000,
            detected_at_ms: 3_000,
            threshold_ms: 150,
        })
    );
    assert_eq!(health.observe(sample(4_000, true, Some(220), true)), None);
}

#[test]
fn high_latency_recovers_after_three_consecutive_normal_samples() {
    let mut health = HealthStateMachine::new(HealthConfig {
        high_latency_threshold_ms: 150,
    });

    health.observe(sample(0, true, Some(200), true));
    health.observe(sample(1_000, true, Some(210), true));
    health.observe(sample(2_000, true, Some(220), true));
    assert_eq!(health.observe(sample(3_000, true, Some(230), true)), None);

    assert_eq!(health.observe(sample(4_000, true, Some(80), true)), None);
    assert_eq!(health.observe(sample(4_500, true, Some(180), true)), None);
    assert_eq!(health.observe(sample(5_000, true, Some(90), true)), None);
    assert_eq!(health.observe(sample(6_000, true, Some(100), true)), None);
    assert_eq!(
        health.observe(sample(7_000, true, Some(150), true)),
        Some(HealthEvent::HighLatencyRecovered {
            started_at_ms: 0,
            recovered_at_ms: 7_000,
            duration_ms: 7_000,
        })
    );
    assert_eq!(health.observe(sample(8_000, true, Some(80), true)), None);
}
