#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HealthConfig {
    pub high_latency_threshold_ms: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HealthSample {
    pub elapsed_ms: u64,
    pub probe_succeeded: bool,
    pub rtt_ms: Option<u64>,
    pub interface_up: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HealthEvent {
    OutageStarted {
        started_at_ms: u64,
        detected_at_ms: u64,
    },
    OutageRecovered {
        started_at_ms: u64,
        recovered_at_ms: u64,
        duration_ms: u64,
    },
    HighLatencyStarted {
        started_at_ms: u64,
        detected_at_ms: u64,
        threshold_ms: u64,
    },
    HighLatencyRecovered {
        started_at_ms: u64,
        recovered_at_ms: u64,
        duration_ms: u64,
    },
}

const CONSECUTIVE_SAMPLES: u8 = 3;

#[derive(Debug)]
pub struct HealthStateMachine {
    config: HealthConfig,
    outage_failure_count: u8,
    outage_started_at_ms: Option<u64>,
    outage_active: bool,
    high_latency_count: u8,
    high_latency_started_at_ms: Option<u64>,
    high_latency_active: bool,
    high_latency_recovery_count: u8,
}

impl HealthStateMachine {
    pub fn new(config: HealthConfig) -> Self {
        Self {
            config,
            outage_failure_count: 0,
            outage_started_at_ms: None,
            outage_active: false,
            high_latency_count: 0,
            high_latency_started_at_ms: None,
            high_latency_active: false,
            high_latency_recovery_count: 0,
        }
    }

    pub fn observe(&mut self, sample: HealthSample) -> Option<HealthEvent> {
        let outage_event = self.observe_outage(sample);
        let latency_event = self.observe_high_latency(sample);
        outage_event.or(latency_event)
    }

    fn observe_outage(&mut self, sample: HealthSample) -> Option<HealthEvent> {
        let failed = !sample.interface_up || !sample.probe_succeeded;
        if !failed {
            let recovery = self.outage_active.then(|| {
                let started_at_ms = self.outage_started_at_ms.unwrap_or(sample.elapsed_ms);
                HealthEvent::OutageRecovered {
                    started_at_ms,
                    recovered_at_ms: sample.elapsed_ms,
                    duration_ms: sample.elapsed_ms.saturating_sub(started_at_ms),
                }
            });
            self.outage_failure_count = 0;
            self.outage_started_at_ms = None;
            self.outage_active = false;
            return recovery;
        }
        if self.outage_active {
            return None;
        }

        if self.outage_failure_count == 0 {
            self.outage_started_at_ms = Some(sample.elapsed_ms);
        }
        self.outage_failure_count = self.outage_failure_count.saturating_add(1);
        if self.outage_failure_count < CONSECUTIVE_SAMPLES {
            return None;
        }

        self.outage_active = true;
        Some(HealthEvent::OutageStarted {
            started_at_ms: self.outage_started_at_ms.unwrap_or(sample.elapsed_ms),
            detected_at_ms: sample.elapsed_ms,
        })
    }

    fn observe_high_latency(&mut self, sample: HealthSample) -> Option<HealthEvent> {
        let Some(rtt_ms) = sample
            .interface_up
            .then_some(sample.rtt_ms)
            .flatten()
            .filter(|_| sample.probe_succeeded)
        else {
            if !self.high_latency_active {
                self.high_latency_count = 0;
                self.high_latency_started_at_ms = None;
            } else {
                self.high_latency_recovery_count = 0;
            }
            return None;
        };

        if self.high_latency_active {
            if rtt_ms > self.config.high_latency_threshold_ms {
                self.high_latency_recovery_count = 0;
                return None;
            }

            self.high_latency_recovery_count = self.high_latency_recovery_count.saturating_add(1);
            if self.high_latency_recovery_count < CONSECUTIVE_SAMPLES {
                return None;
            }

            let started_at_ms = self.high_latency_started_at_ms.unwrap_or(sample.elapsed_ms);
            self.high_latency_active = false;
            self.high_latency_count = 0;
            self.high_latency_started_at_ms = None;
            self.high_latency_recovery_count = 0;
            return Some(HealthEvent::HighLatencyRecovered {
                started_at_ms,
                recovered_at_ms: sample.elapsed_ms,
                duration_ms: sample.elapsed_ms.saturating_sub(started_at_ms),
            });
        }
        if rtt_ms <= self.config.high_latency_threshold_ms {
            self.high_latency_count = 0;
            self.high_latency_started_at_ms = None;
            return None;
        }

        if self.high_latency_count == 0 {
            self.high_latency_started_at_ms = Some(sample.elapsed_ms);
        }
        self.high_latency_count = self.high_latency_count.saturating_add(1);
        if self.high_latency_count < CONSECUTIVE_SAMPLES {
            return None;
        }

        self.high_latency_active = true;
        self.high_latency_recovery_count = 0;
        Some(HealthEvent::HighLatencyStarted {
            started_at_ms: self.high_latency_started_at_ms.unwrap_or(sample.elapsed_ms),
            detected_at_ms: sample.elapsed_ms,
            threshold_ms: self.config.high_latency_threshold_ms,
        })
    }
}
