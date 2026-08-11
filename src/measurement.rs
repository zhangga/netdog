use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::Duration,
};

#[derive(Clone, Debug, PartialEq)]
pub struct ProbeSnapshot {
    pub sent: u64,
    pub received: u64,
    pub lost: u64,
    pub late: u64,
    pub loss_ratio: Option<f64>,
    pub rtt_sample_count: u64,
    pub latest_rtt: Option<Duration>,
    pub mean_rtt: Option<Duration>,
    pub p50_rtt: Option<Duration>,
    pub p95_rtt: Option<Duration>,
    pub rtt_variation: Option<Duration>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplyDisposition {
    OnTime,
    Late,
    Unknown,
    InvalidTime,
}

#[derive(Debug)]
pub struct ProbeTracker {
    sent: u64,
    received: u64,
    lost: u64,
    late: u64,
    outstanding: HashMap<u64, Duration>,
    expired_recent: HashSet<u64>,
    expired_order: VecDeque<u64>,
    rtts: VecDeque<Duration>,
    rtt_capacity: usize,
    last_rtt_sample: Option<(u64, Duration)>,
    rtt_variation_nanos: Option<u128>,
}

impl ProbeTracker {
    pub fn new(rtt_capacity: usize) -> Self {
        Self {
            sent: 0,
            received: 0,
            lost: 0,
            late: 0,
            outstanding: HashMap::new(),
            expired_recent: HashSet::new(),
            expired_order: VecDeque::new(),
            rtts: VecDeque::with_capacity(rtt_capacity),
            rtt_capacity,
            last_rtt_sample: None,
            rtt_variation_nanos: None,
        }
    }

    pub fn record_sent(&mut self, sequence: u64, at: Duration) {
        self.sent += 1;
        self.outstanding.insert(sequence, at);
    }

    pub fn record_reply(&mut self, sequence: u64, at: Duration) -> bool {
        self.record_reply_with_deadline(sequence, at, Duration::MAX) == ReplyDisposition::OnTime
    }

    pub fn record_reply_with_deadline(
        &mut self,
        sequence: u64,
        at: Duration,
        timeout: Duration,
    ) -> ReplyDisposition {
        let Some(&sent_at) = self.outstanding.get(&sequence) else {
            if self.expired_recent.remove(&sequence) {
                self.late += 1;
                return ReplyDisposition::Late;
            }
            return ReplyDisposition::Unknown;
        };
        let Some(rtt) = at.checked_sub(sent_at) else {
            return ReplyDisposition::InvalidTime;
        };
        self.outstanding.remove(&sequence);
        if rtt >= timeout {
            self.lost += 1;
            self.late += 1;
            return ReplyDisposition::Late;
        }

        self.received += 1;
        if let Some((previous_sequence, previous_rtt)) = self.last_rtt_sample
            && sequence == previous_sequence.wrapping_add(1)
        {
            let delta = rtt.abs_diff(previous_rtt).as_nanos();
            let previous_variation = self.rtt_variation_nanos.unwrap_or(0);
            let variation = if delta >= previous_variation {
                previous_variation + (delta - previous_variation) / 16
            } else {
                previous_variation - (previous_variation - delta) / 16
            };
            self.rtt_variation_nanos = Some(variation);
        }
        self.last_rtt_sample = Some((sequence, rtt));
        if self.rtt_capacity > 0 {
            if self.rtts.len() == self.rtt_capacity {
                self.rtts.pop_front();
            }
            self.rtts.push_back(rtt);
        }
        ReplyDisposition::OnTime
    }

    pub fn snapshot(&mut self, now: Duration, timeout: Duration) -> ProbeSnapshot {
        let expired: Vec<u64> = self
            .outstanding
            .iter()
            .filter_map(|(&sequence, &sent_at)| {
                (now.saturating_sub(sent_at) >= timeout).then_some(sequence)
            })
            .collect();
        self.lost += expired.len() as u64;
        for sequence in expired {
            self.outstanding.remove(&sequence);
            if self.expired_recent.insert(sequence) {
                self.expired_order.push_back(sequence);
            }
            if self.expired_order.len() > 4_096
                && let Some(oldest) = self.expired_order.pop_front()
            {
                self.expired_recent.remove(&oldest);
            }
        }

        let sorted_rtts = sorted(&self.rtts);
        ProbeSnapshot {
            sent: self.sent,
            received: self.received,
            lost: self.lost,
            late: self.late,
            loss_ratio: if self.received + self.lost == 0 {
                None
            } else {
                Some(self.lost as f64 / (self.received + self.lost) as f64)
            },
            rtt_sample_count: self.rtts.len() as u64,
            latest_rtt: self.rtts.back().copied(),
            mean_rtt: mean(&self.rtts),
            p50_rtt: percentile(&sorted_rtts, 50),
            p95_rtt: percentile(&sorted_rtts, 95),
            rtt_variation: self.rtt_variation_nanos.map(duration_from_nanos),
        }
    }
}

fn mean(samples: &VecDeque<Duration>) -> Option<Duration> {
    if samples.is_empty() {
        return None;
    }
    let total: u128 = samples.iter().map(Duration::as_nanos).sum();
    Some(duration_from_nanos(total / samples.len() as u128))
}

fn sorted(samples: &VecDeque<Duration>) -> Vec<Duration> {
    let mut values: Vec<Duration> = samples.iter().copied().collect();
    values.sort_unstable();
    values
}

fn percentile(sorted_samples: &[Duration], percentile: usize) -> Option<Duration> {
    if sorted_samples.is_empty() {
        return None;
    }
    let rank = (percentile * sorted_samples.len()).div_ceil(100);
    sorted_samples.get(rank.saturating_sub(1)).copied()
}

fn duration_from_nanos(nanos: u128) -> Duration {
    Duration::from_nanos(nanos.min(u64::MAX as u128) as u64)
}
