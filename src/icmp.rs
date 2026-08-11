//! Client-only ICMP sampling for DS hosts that do not run a NetDog service.

use std::{net::IpAddr, thread, time::Duration, time::Instant};

use crate::{
    network::{ProbeObservation, ProbeOutcome},
    platform::{self, PlatformError, PlatformResult},
};

const STOP_POLL_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug)]
pub struct IcmpSessionConfig {
    pub interval: Duration,
    pub timeout: Duration,
}

pub fn run_icmp_session<Observe, Stop>(
    destination: IpAddr,
    config: IcmpSessionConfig,
    mut observe: Observe,
    mut should_stop: Stop,
) -> PlatformResult<()>
where
    Observe: FnMut(ProbeObservation),
    Stop: FnMut() -> bool,
{
    if config.interval.is_zero() || config.timeout.is_zero() {
        return Err(PlatformError::InvalidData("ICMP session configuration"));
    }

    let started = Instant::now();
    let mut sequence = 1_u64;
    loop {
        if should_stop() {
            break;
        }
        let tick_started = Instant::now();
        let outcome = match platform::icmp_echo(destination, config.timeout)? {
            Some(rtt) => ProbeOutcome::Reply { rtt },
            None => ProbeOutcome::Timeout,
        };
        observe(ProbeObservation {
            sequence,
            elapsed: started.elapsed(),
            outcome,
        });
        sequence = sequence.saturating_add(1);

        let next_tick = tick_started + config.interval;
        while !should_stop() {
            let remaining = next_tick.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            thread::sleep(remaining.min(STOP_POLL_INTERVAL));
        }
    }
    Ok(())
}
