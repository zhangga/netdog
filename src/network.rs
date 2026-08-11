use std::{
    collections::{HashMap, VecDeque},
    io,
    net::{SocketAddr, UdpSocket},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crate::{
    cookie::CookieKey,
    measurement::{ProbeSnapshot, ProbeTracker, ReplyDisposition},
    protocol::{PACKET_LEN, Packet, PacketKind},
    service::ProbeService,
};

const STOP_POLL_INTERVAL: Duration = Duration::from_millis(250);
const STREAM_RTT_SAMPLE_CAPACITY: usize = 60;
const MAX_ONE_SHOT_PROBES: u64 = 100_000;
const WSA_MESSAGE_TOO_LONG: i32 = 10_040;

#[derive(Clone, Copy, Debug)]
pub struct ProbeConfig {
    pub count: u64,
    pub interval: Duration,
    pub timeout: Duration,
    pub cookie_refresh_interval: Duration,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProbeOutcome {
    Reply { rtt: Duration },
    Timeout,
    Late { rtt: Duration },
    Incomplete,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProbeObservation {
    pub sequence: u64,
    pub elapsed: Duration,
    pub outcome: ProbeOutcome,
}

#[derive(Clone, Copy)]
struct CookieState {
    epoch: u32,
    value: [u8; 16],
}

#[derive(Clone, Copy)]
struct PendingChallenge {
    nonce: [u8; 16],
    deadline: Instant,
}

pub struct UdpProbeServer {
    socket: UdpSocket,
    service: ProbeService,
}

impl UdpProbeServer {
    pub fn bind(address: SocketAddr, cookie_key: CookieKey) -> io::Result<Self> {
        Ok(Self {
            socket: UdpSocket::bind(address)?,
            service: ProbeService::new(cookie_key),
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.socket.set_read_timeout(timeout)
    }

    pub fn serve_one(&mut self) -> io::Result<bool> {
        // One byte beyond the fixed protocol size lets platforms that truncate oversized UDP
        // datagrams expose an invalid length without clearing a 64 KiB buffer on every receive.
        let mut buffer = [0_u8; PACKET_LEN + 1];
        let (length, source) = match self.socket.recv_from(&mut buffer) {
            Ok(received) => received,
            Err(error) if is_ignorable_server_receive_error(&error) => return Ok(false),
            Err(error) => return Err(error),
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let Some(response) = self.service.handle(&buffer[..length], source, now) else {
            return Ok(false);
        };
        match self.socket.send_to(&response, source) {
            Ok(_) => Ok(true),
            Err(error) if is_transient_udp_error(&error) => Ok(false),
            Err(error) => Err(error),
        }
    }
}

pub fn run_probe(endpoint: SocketAddr, config: ProbeConfig) -> io::Result<ProbeSnapshot> {
    if config.count > MAX_ONE_SHOT_PROBES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("one-shot probe count cannot exceed {MAX_ONE_SHOT_PROBES}"),
        ));
    }
    run_probe_session_with_capacity(endpoint, config, |_| {}, || false, config.count as usize)
}

pub fn run_probe_session<Observe, Stop>(
    endpoint: SocketAddr,
    config: ProbeConfig,
    observe: Observe,
    should_stop: Stop,
) -> io::Result<ProbeSnapshot>
where
    Observe: FnMut(ProbeObservation),
    Stop: FnMut() -> bool,
{
    run_probe_session_with_capacity(
        endpoint,
        config,
        observe,
        should_stop,
        STREAM_RTT_SAMPLE_CAPACITY,
    )
}

fn run_probe_session_with_capacity<Observe, Stop>(
    endpoint: SocketAddr,
    config: ProbeConfig,
    mut observe: Observe,
    mut should_stop: Stop,
    rtt_sample_capacity: usize,
) -> io::Result<ProbeSnapshot>
where
    Observe: FnMut(ProbeObservation),
    Stop: FnMut() -> bool,
{
    if config.count == 0
        || config.interval.is_zero()
        || config.timeout.is_zero()
        || config.cookie_refresh_interval.is_zero()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "probe count, interval, timeout, and cookie refresh interval must be greater than zero",
        ));
    }

    let bind_address = if endpoint.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    };
    let socket = UdpSocket::bind(bind_address)?;
    socket.connect(endpoint)?;

    let started = Instant::now();
    let mut tracker = ProbeTracker::new(rtt_sample_capacity);
    let session_id = random_bytes()?;
    let Some(mut cookie) = request_cookie(&socket, session_id, config.timeout, &mut should_stop)?
    else {
        return Ok(tracker.snapshot(started.elapsed(), config.timeout));
    };

    let mut buffer = [0_u8; 2_048];
    let mut sent_nonces = HashMap::new();
    let mut sent_at_by_sequence = HashMap::new();
    let mut nonce_order = VecDeque::new();
    let mut outstanding = HashMap::new();
    let mut next_sequence = 1_u64;
    let mut next_send = Instant::now();
    let mut next_refresh = Instant::now() + config.cookie_refresh_interval;
    let mut pending_challenge: Option<PendingChallenge> = None;
    let mut consecutive_timeouts = 0_u32;

    loop {
        if should_stop() {
            let elapsed = started.elapsed();
            let mut incomplete_sequences: Vec<u64> = outstanding.keys().copied().collect();
            incomplete_sequences.sort_unstable();
            for sequence in incomplete_sequences {
                observe(ProbeObservation {
                    sequence,
                    elapsed,
                    outcome: ProbeOutcome::Incomplete,
                });
            }
            break;
        }
        let now = Instant::now();
        let elapsed = started.elapsed();
        let expired_sequences: Vec<u64> = outstanding
            .iter()
            .filter_map(|(&sequence, &deadline)| (deadline <= now).then_some(sequence))
            .collect();
        let expired_count = expired_sequences.len() as u32;
        tracker.snapshot(elapsed, config.timeout);
        for sequence in expired_sequences {
            observe(ProbeObservation {
                sequence,
                elapsed,
                outcome: ProbeOutcome::Timeout,
            });
        }
        outstanding.retain(|_, deadline| *deadline > now);
        consecutive_timeouts = consecutive_timeouts.saturating_add(expired_count);
        if consecutive_timeouts >= 3 && pending_challenge.is_none() {
            next_refresh = now;
            consecutive_timeouts = 0;
        }

        if pending_challenge.is_some_and(|pending| pending.deadline <= now) {
            pending_challenge = None;
            next_refresh = now + config.cookie_refresh_interval.min(Duration::from_secs(1));
        }
        if pending_challenge.is_none() && now >= next_refresh {
            let nonce = send_hello(&socket, session_id)?;
            pending_challenge = Some(PendingChallenge {
                nonce,
                deadline: now + config.timeout,
            });
        }

        if next_sequence <= config.count && Instant::now() >= next_send {
            let sequence = next_sequence;
            let nonce = random_bytes()?;
            sent_nonces.insert(sequence, nonce);
            nonce_order.push_back(sequence);
            if nonce_order.len() > 4_096
                && let Some(oldest) = nonce_order.pop_front()
            {
                sent_nonces.remove(&oldest);
                sent_at_by_sequence.remove(&oldest);
            }
            let probe = Packet {
                kind: PacketKind::Probe,
                session_id,
                sequence,
                nonce,
                cookie_epoch: cookie.epoch,
                cookie: cookie.value,
            };
            let sent_instant = Instant::now();
            socket.send(&probe.encode())?;
            let sent_at = started.elapsed();
            tracker.record_sent(sequence, sent_at);
            sent_at_by_sequence.insert(sequence, sent_at);
            outstanding.insert(sequence, sent_instant + config.timeout);
            next_sequence += 1;
            next_send = sent_instant + config.interval;
        }

        if next_sequence > config.count && outstanding.is_empty() {
            break;
        }

        let now = Instant::now();
        let mut wake_at = if next_sequence <= config.count {
            next_send
        } else {
            now + config.timeout
        };
        if let Some(deadline) = outstanding.values().min() {
            wake_at = wake_at.min(*deadline);
        }
        wake_at = wake_at.min(pending_challenge.map_or(next_refresh, |pending| pending.deadline));
        wake_at = wake_at.min(now + STOP_POLL_INTERVAL);
        let wait = wake_at
            .saturating_duration_since(now)
            .max(Duration::from_millis(1));
        socket.set_read_timeout(Some(wait))?;

        match socket.recv(&mut buffer) {
            Ok(length) => {
                let Ok(packet) = Packet::decode(&buffer[..length]) else {
                    continue;
                };
                match packet.kind {
                    PacketKind::Challenge
                        if packet.session_id == session_id
                            && packet.sequence == 0
                            && packet.cookie != [0; 16]
                            && pending_challenge
                                .is_some_and(|pending| pending.nonce == packet.nonce) =>
                    {
                        cookie = CookieState {
                            epoch: packet.cookie_epoch,
                            value: packet.cookie,
                        };
                        pending_challenge = None;
                        next_refresh = Instant::now() + config.cookie_refresh_interval;
                    }
                    PacketKind::Reply if packet.session_id == session_id => {
                        let nonce_matches = sent_nonces
                            .get(&packet.sequence)
                            .is_some_and(|expected| *expected == packet.nonce);
                        if nonce_matches {
                            sent_nonces.remove(&packet.sequence);
                            outstanding.remove(&packet.sequence);
                            let received_at = started.elapsed();
                            let disposition = tracker.record_reply_with_deadline(
                                packet.sequence,
                                received_at,
                                config.timeout,
                            );
                            if let Some(sent_at) = sent_at_by_sequence.remove(&packet.sequence) {
                                let rtt = received_at.saturating_sub(sent_at);
                                let outcome = match disposition {
                                    ReplyDisposition::OnTime => {
                                        consecutive_timeouts = 0;
                                        Some(ProbeOutcome::Reply { rtt })
                                    }
                                    ReplyDisposition::Late => Some(ProbeOutcome::Late { rtt }),
                                    ReplyDisposition::Unknown | ReplyDisposition::InvalidTime => {
                                        None
                                    }
                                };
                                if let Some(outcome) = outcome {
                                    observe(ProbeObservation {
                                        sequence: packet.sequence,
                                        elapsed: received_at,
                                        outcome,
                                    });
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            Err(error) if is_transient_udp_error(&error) => {}
            Err(error) => return Err(error),
        }
    }

    Ok(tracker.snapshot(started.elapsed(), config.timeout))
}

fn request_cookie<Stop>(
    socket: &UdpSocket,
    session_id: [u8; 16],
    timeout: Duration,
    mut should_stop: Stop,
) -> io::Result<Option<CookieState>>
where
    Stop: FnMut() -> bool,
{
    if should_stop() {
        return Ok(None);
    }
    let nonce = random_bytes()?;
    send_hello_with_nonce(socket, session_id, nonce)?;
    let deadline = Instant::now() + timeout;
    let retry_interval = Duration::from_millis(250).min(timeout);
    let mut next_retry = Instant::now() + retry_interval;
    let mut buffer = [0_u8; 2_048];
    loop {
        if should_stop() {
            return Ok(None);
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "probe endpoint did not return a cookie challenge",
            ));
        }
        if now >= next_retry {
            send_hello_with_nonce(socket, session_id, nonce)?;
            next_retry = now + retry_interval;
        }
        let stop_poll = now + STOP_POLL_INTERVAL;
        let wake_at = deadline.min(next_retry).min(stop_poll);
        socket.set_read_timeout(Some(
            wake_at
                .saturating_duration_since(now)
                .max(Duration::from_millis(1)),
        ))?;
        match socket.recv(&mut buffer) {
            Ok(length) => {
                let Ok(challenge) = Packet::decode(&buffer[..length]) else {
                    continue;
                };
                if challenge.kind == PacketKind::Challenge
                    && challenge.session_id == session_id
                    && challenge.sequence == 0
                    && challenge.nonce == nonce
                    && challenge.cookie != [0; 16]
                {
                    return Ok(Some(CookieState {
                        epoch: challenge.cookie_epoch,
                        value: challenge.cookie,
                    }));
                }
            }
            Err(error) if is_transient_udp_error(&error) => {}
            Err(error) => return Err(error),
        }
    }
}

fn send_hello(socket: &UdpSocket, session_id: [u8; 16]) -> io::Result<[u8; 16]> {
    let nonce = random_bytes()?;
    send_hello_with_nonce(socket, session_id, nonce)?;
    Ok(nonce)
}

fn send_hello_with_nonce(
    socket: &UdpSocket,
    session_id: [u8; 16],
    nonce: [u8; 16],
) -> io::Result<()> {
    let hello = Packet {
        kind: PacketKind::Hello,
        session_id,
        sequence: 0,
        nonce,
        cookie_epoch: 0,
        cookie: [0; 16],
    };
    socket.send(&hello.encode())?;
    Ok(())
}

fn is_transient_udp_error(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock
            | io::ErrorKind::TimedOut
            | io::ErrorKind::Interrupted
            | io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionReset
    )
}

fn is_ignorable_server_receive_error(error: &io::Error) -> bool {
    is_transient_udp_error(error) || error.raw_os_error() == Some(WSA_MESSAGE_TOO_LONG)
}

fn random_bytes<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0_u8; N];
    getrandom::fill(&mut bytes).map_err(|error| {
        io::Error::other(format!("operating-system randomness failed: {error}"))
    })?;
    Ok(bytes)
}
