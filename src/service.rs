use std::{
    collections::{HashMap, HashSet, VecDeque},
    net::{IpAddr, SocketAddr},
};

use crate::{
    cookie::CookieKey,
    protocol::{PACKET_LEN, Packet, PacketKind},
};

pub const COOKIE_EPOCH_SECS: u64 = 30;
const DEFAULT_REPLAY_CAPACITY: usize = 4_096;

#[derive(Clone, Copy, Debug)]
pub struct RateLimitConfig {
    pub global_datagrams_per_second: u32,
    pub global_responses_per_second: u32,
    pub per_ip_responses_per_second: u32,
    pub tracked_ip_capacity: usize,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            global_datagrams_per_second: 200_000,
            global_responses_per_second: 100_000,
            per_ip_responses_per_second: 128,
            tracked_ip_capacity: 4_096,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct WindowCounter {
    second: u64,
    count: u32,
}

struct RateLimiter {
    config: RateLimitConfig,
    ingress: WindowCounter,
    global: WindowCounter,
    by_ip: HashMap<IpAddr, WindowCounter>,
}

impl RateLimiter {
    fn new(config: RateLimitConfig) -> Self {
        Self {
            config,
            ingress: WindowCounter::default(),
            global: WindowCounter::default(),
            by_ip: HashMap::new(),
        }
    }

    fn allow_datagram(&mut self, second: u64) -> bool {
        if self.ingress.second != second {
            self.ingress = WindowCounter { second, count: 0 };
        }
        if self.ingress.count >= self.config.global_datagrams_per_second {
            return false;
        }
        self.ingress.count += 1;
        true
    }

    fn allow(&mut self, ip: IpAddr, second: u64) -> bool {
        if self.global.second != second {
            self.global = WindowCounter { second, count: 0 };
        }
        if self.global.count >= self.config.global_responses_per_second {
            return false;
        }

        if self.config.tracked_ip_capacity == 0 {
            self.global.count += 1;
            return true;
        }
        if !self.by_ip.contains_key(&ip)
            && self.by_ip.len() >= self.config.tracked_ip_capacity
            && let Some(evicted) = self.by_ip.keys().next().copied()
        {
            self.by_ip.remove(&evicted);
        }
        let counter = self.by_ip.entry(ip).or_default();
        if counter.second != second {
            *counter = WindowCounter { second, count: 0 };
        }
        if counter.count >= self.config.per_ip_responses_per_second {
            return false;
        }

        self.global.count += 1;
        counter.count += 1;
        true
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct ReplayKey {
    source: SocketAddr,
    session_id: [u8; 16],
    sequence: u64,
    nonce: [u8; 16],
}

pub struct ProbeService {
    cookie_key: CookieKey,
    replay_seen: HashSet<ReplayKey>,
    replay_order: VecDeque<ReplayKey>,
    replay_capacity: usize,
    rate_limiter: RateLimiter,
}

impl ProbeService {
    pub fn new(cookie_key: CookieKey) -> Self {
        Self::with_rate_limits(cookie_key, RateLimitConfig::default())
    }

    pub fn with_rate_limits(cookie_key: CookieKey, rate_limits: RateLimitConfig) -> Self {
        Self {
            cookie_key,
            replay_seen: HashSet::with_capacity(DEFAULT_REPLAY_CAPACITY),
            replay_order: VecDeque::with_capacity(DEFAULT_REPLAY_CAPACITY),
            replay_capacity: DEFAULT_REPLAY_CAPACITY,
            rate_limiter: RateLimiter::new(rate_limits),
        }
    }

    pub fn handle(
        &mut self,
        datagram: &[u8],
        source: SocketAddr,
        unix_time_secs: u64,
    ) -> Option<[u8; PACKET_LEN]> {
        if !self.rate_limiter.allow_datagram(unix_time_secs) {
            return None;
        }
        let mut packet = Packet::decode(datagram).ok()?;
        let current_epoch = (unix_time_secs / COOKIE_EPOCH_SECS) as u32;

        match packet.kind {
            PacketKind::Hello if packet.cookie_epoch == 0 && packet.cookie == [0; 16] => {
                if !self.rate_limiter.allow(source.ip(), unix_time_secs) {
                    return None;
                }
                packet.kind = PacketKind::Challenge;
                packet.cookie_epoch = current_epoch;
                packet.cookie = self
                    .cookie_key
                    .issue(source, &packet.session_id, current_epoch);
                Some(packet.encode())
            }
            PacketKind::Probe
                if self.cookie_key.verify(
                    source,
                    &packet.session_id,
                    packet.cookie_epoch,
                    current_epoch,
                    &packet.cookie,
                ) =>
            {
                let replay_key = ReplayKey {
                    source,
                    session_id: packet.session_id,
                    sequence: packet.sequence,
                    nonce: packet.nonce,
                };
                if self.replay_seen.contains(&replay_key) {
                    return None;
                }
                if !self.rate_limiter.allow(source.ip(), unix_time_secs) {
                    return None;
                }
                if self.replay_order.len() == self.replay_capacity
                    && let Some(oldest) = self.replay_order.pop_front()
                {
                    self.replay_seen.remove(&oldest);
                }
                self.replay_seen.insert(replay_key.clone());
                self.replay_order.push_back(replay_key);
                packet.kind = PacketKind::Reply;
                Some(packet.encode())
            }
            _ => None,
        }
    }
}
