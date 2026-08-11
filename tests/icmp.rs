use std::{
    cell::Cell,
    time::{Duration, Instant},
};

use netdog::{
    icmp::{IcmpSessionConfig, run_icmp_session},
    network::ProbeOutcome,
};

#[cfg(windows)]
#[test]
fn client_only_icmp_session_streams_rtt_samples_without_a_ds_agent() {
    let observed = Cell::new(0_u64);
    let started = Instant::now();

    run_icmp_session(
        "127.0.0.1".parse().unwrap(),
        IcmpSessionConfig {
            interval: Duration::from_millis(20),
            timeout: Duration::from_millis(200),
        },
        |observation| {
            assert!(matches!(observation.outcome, ProbeOutcome::Reply { .. }));
            observed.set(observed.get() + 1);
        },
        || observed.get() >= 3,
    )
    .unwrap();

    assert_eq!(observed.get(), 3);
    assert!(started.elapsed() < Duration::from_secs(1));
}
