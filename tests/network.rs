use std::{
    net::{SocketAddr, UdpSocket},
    thread,
    time::{Duration, Instant},
};

use netdog::{
    cookie::CookieKey,
    network::{ProbeConfig, ProbeOutcome, UdpProbeServer, run_probe, run_probe_session},
    protocol::{Packet, PacketKind},
    service::ProbeService,
};

#[test]
fn client_measures_replies_from_a_real_udp_server() {
    let mut server = UdpProbeServer::bind(
        "127.0.0.1:0".parse().unwrap(),
        CookieKey::from_bytes([0xA5; 32]),
    )
    .unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let endpoint: SocketAddr = server.local_addr().unwrap();
    let server_thread = thread::spawn(move || {
        for _ in 0..4 {
            server.serve_one().unwrap();
        }
    });

    let snapshot = run_probe(
        endpoint,
        ProbeConfig {
            count: 3,
            interval: Duration::from_millis(1),
            timeout: Duration::from_millis(200),
            cookie_refresh_interval: Duration::from_secs(20),
        },
    )
    .unwrap();
    server_thread.join().unwrap();

    assert_eq!(snapshot.sent, 3);
    assert_eq!(snapshot.received, 3);
    assert_eq!(snapshot.lost, 0);
    assert_eq!(snapshot.loss_ratio, Some(0.0));
    assert!(snapshot.mean_rtt.is_some());
}

#[test]
fn session_observer_receives_one_measurement_for_each_probe_reply() {
    let mut server = UdpProbeServer::bind(
        "127.0.0.1:0".parse().unwrap(),
        CookieKey::from_bytes([0xA5; 32]),
    )
    .unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let endpoint = server.local_addr().unwrap();
    let server_thread = thread::spawn(move || {
        for _ in 0..3 {
            server.serve_one().unwrap();
        }
    });
    let mut observations = Vec::new();

    let snapshot = run_probe_session(
        endpoint,
        ProbeConfig {
            count: 2,
            interval: Duration::from_millis(10),
            timeout: Duration::from_millis(200),
            cookie_refresh_interval: Duration::from_secs(20),
        },
        |observation| observations.push(observation),
        || false,
    )
    .unwrap();
    server_thread.join().unwrap();

    assert_eq!(snapshot.received, 2);
    assert_eq!(observations.len(), 2);
    assert_eq!(observations[0].sequence, 1);
    assert!(matches!(
        observations[0].outcome,
        ProbeOutcome::Reply { .. }
    ));
    assert_eq!(observations[1].sequence, 2);
}

#[test]
fn session_observer_receives_timeout_measurements() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let endpoint = socket.local_addr().unwrap();
    let server_thread = thread::spawn(move || {
        let mut service = ProbeService::new(CookieKey::from_bytes([0xA5; 32]));
        let mut buffer = [0_u8; 72];
        let (length, source) = socket.recv_from(&mut buffer).unwrap();
        let challenge = service.handle(&buffer[..length], source, 300).unwrap();
        socket.send_to(&challenge, source).unwrap();
        socket.recv_from(&mut buffer).unwrap();
        socket.recv_from(&mut buffer).unwrap();
    });
    let mut observations = Vec::new();

    let snapshot = run_probe_session(
        endpoint,
        ProbeConfig {
            count: 2,
            interval: Duration::from_millis(10),
            timeout: Duration::from_millis(50),
            cookie_refresh_interval: Duration::from_secs(20),
        },
        |observation| observations.push(observation),
        || false,
    )
    .unwrap();
    server_thread.join().unwrap();

    assert_eq!(snapshot.lost, 2);
    assert_eq!(observations.len(), 2);
    assert!(
        observations
            .iter()
            .all(|item| item.outcome == ProbeOutcome::Timeout)
    );
}

#[test]
fn probe_send_cadence_is_not_delayed_by_missing_replies() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let endpoint = socket.local_addr().unwrap();
    let server_thread = thread::spawn(move || {
        let mut service = ProbeService::new(CookieKey::from_bytes([0xA5; 32]));
        let mut buffer = [0_u8; 72];
        let (length, source) = socket.recv_from(&mut buffer).unwrap();
        let challenge = service.handle(&buffer[..length], source, 300).unwrap();
        socket.send_to(&challenge, source).unwrap();

        let mut arrivals = Vec::new();
        for _ in 0..3 {
            socket.recv_from(&mut buffer).unwrap();
            arrivals.push(Instant::now());
        }
        arrivals
    });

    let snapshot = run_probe(
        endpoint,
        ProbeConfig {
            count: 3,
            interval: Duration::from_millis(40),
            timeout: Duration::from_millis(200),
            cookie_refresh_interval: Duration::from_secs(20),
        },
    )
    .unwrap();
    let arrivals = server_thread.join().unwrap();

    assert_eq!(snapshot.lost, 3);
    assert!(arrivals[2].duration_since(arrivals[0]) < Duration::from_millis(140));
}

#[test]
fn client_classifies_a_reply_that_arrives_after_timeout_as_late() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let endpoint = socket.local_addr().unwrap();
    let server_thread = thread::spawn(move || {
        let mut service = ProbeService::new(CookieKey::from_bytes([0xA5; 32]));
        let mut buffer = [0_u8; 72];

        let (length, source) = socket.recv_from(&mut buffer).unwrap();
        let challenge = service.handle(&buffer[..length], source, 300).unwrap();
        socket.send_to(&challenge, source).unwrap();

        let (length, source) = socket.recv_from(&mut buffer).unwrap();
        let late_reply = service.handle(&buffer[..length], source, 300).unwrap();
        thread::sleep(Duration::from_millis(70));

        let (length, source) = socket.recv_from(&mut buffer).unwrap();
        let on_time_reply = service.handle(&buffer[..length], source, 300).unwrap();
        socket.send_to(&late_reply, source).unwrap();
        socket.send_to(&on_time_reply, source).unwrap();
    });

    let snapshot = run_probe(
        endpoint,
        ProbeConfig {
            count: 2,
            interval: Duration::from_millis(60),
            timeout: Duration::from_millis(50),
            cookie_refresh_interval: Duration::from_secs(20),
        },
    )
    .unwrap();
    server_thread.join().unwrap();

    assert_eq!(snapshot.received, 1);
    assert_eq!(snapshot.lost, 1);
    assert_eq!(snapshot.late, 1);
}

#[test]
fn client_refreshes_its_cookie_during_a_long_probe_run() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let endpoint = socket.local_addr().unwrap();
    let server_thread = thread::spawn(move || {
        let mut service = ProbeService::new(CookieKey::from_bytes([0xA5; 32]));
        let mut buffer = [0_u8; 72];
        let mut hellos = 0;
        let mut probes = 0;
        while hellos < 2 || probes < 4 {
            let (length, source) = socket.recv_from(&mut buffer).unwrap();
            match Packet::decode(&buffer[..length]).unwrap().kind {
                PacketKind::Hello => hellos += 1,
                PacketKind::Probe => probes += 1,
                _ => {}
            }
            if let Some(response) = service.handle(&buffer[..length], source, 300) {
                socket.send_to(&response, source).unwrap();
            }
        }
        hellos
    });

    let snapshot = run_probe(
        endpoint,
        ProbeConfig {
            count: 4,
            interval: Duration::from_millis(40),
            timeout: Duration::from_millis(100),
            cookie_refresh_interval: Duration::from_millis(50),
        },
    )
    .unwrap();
    let hellos = server_thread.join().unwrap();

    assert_eq!(snapshot.received, 4);
    assert!(hellos >= 2);
}

#[test]
fn initial_cookie_handshake_recovers_when_the_first_hello_is_lost() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let endpoint = socket.local_addr().unwrap();
    let server_thread = thread::spawn(move || {
        let mut service = ProbeService::new(CookieKey::from_bytes([0xA5; 32]));
        let mut buffer = [0_u8; 72];

        socket.recv_from(&mut buffer).unwrap();
        let (length, source) = socket.recv_from(&mut buffer).unwrap();
        let challenge = service.handle(&buffer[..length], source, 300).unwrap();
        socket.send_to(&challenge, source).unwrap();

        let (length, source) = socket.recv_from(&mut buffer).unwrap();
        let reply = service.handle(&buffer[..length], source, 300).unwrap();
        socket.send_to(&reply, source).unwrap();
    });

    let snapshot = run_probe(
        endpoint,
        ProbeConfig {
            count: 1,
            interval: Duration::from_secs(1),
            timeout: Duration::from_millis(600),
            cookie_refresh_interval: Duration::from_secs(20),
        },
    )
    .unwrap();
    server_thread.join().unwrap();

    assert_eq!(snapshot.received, 1);
}

#[test]
fn stop_request_interrupts_an_unreachable_initial_handshake() {
    let unused_socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let unreachable = unused_socket.local_addr().unwrap();
    drop(unused_socket);
    let started = Instant::now();

    let snapshot = run_probe_session(
        unreachable,
        ProbeConfig {
            count: u64::MAX,
            interval: Duration::from_secs(1),
            timeout: Duration::from_secs(3),
            cookie_refresh_interval: Duration::from_secs(20),
        },
        |_| {},
        || started.elapsed() >= Duration::from_millis(100),
    )
    .unwrap();

    assert!(started.elapsed() < Duration::from_millis(750));
    assert_eq!(snapshot.sent, 0);
}

#[test]
fn stop_request_interrupts_the_wait_between_probe_ticks() {
    let mut server = UdpProbeServer::bind(
        "127.0.0.1:0".parse().unwrap(),
        CookieKey::from_bytes([0xA5; 32]),
    )
    .unwrap();
    server
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let endpoint = server.local_addr().unwrap();
    let stop_server = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let server_stop = std::sync::Arc::clone(&stop_server);
    let server_thread = thread::spawn(move || {
        while !server_stop.load(std::sync::atomic::Ordering::Relaxed) {
            server.serve_one().unwrap();
        }
    });
    let started = Instant::now();

    let snapshot = run_probe_session(
        endpoint,
        ProbeConfig {
            count: 2,
            interval: Duration::from_secs(1),
            timeout: Duration::from_secs(3),
            cookie_refresh_interval: Duration::from_secs(20),
        },
        |_| {},
        || started.elapsed() >= Duration::from_millis(100),
    )
    .unwrap();
    stop_server.store(true, std::sync::atomic::Ordering::Relaxed);
    server_thread.join().unwrap();

    assert!(started.elapsed() < Duration::from_millis(750));
    assert_eq!(snapshot.received, 1);
}

#[test]
fn oversized_garbage_datagram_does_not_stop_the_probe_server() {
    let mut server = UdpProbeServer::bind(
        "127.0.0.1:0".parse().unwrap(),
        CookieKey::from_bytes([0xA5; 32]),
    )
    .unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let endpoint = server.local_addr().unwrap();
    let client = UdpSocket::bind("127.0.0.1:0").unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();

    client.send_to(&vec![0xFF; 4_096], endpoint).unwrap();
    assert!(!server.serve_one().unwrap());

    let hello = Packet {
        kind: PacketKind::Hello,
        session_id: [1; 16],
        sequence: 0,
        nonce: [2; 16],
        cookie_epoch: 0,
        cookie: [0; 16],
    };
    client.send_to(&hello.encode(), endpoint).unwrap();
    assert!(server.serve_one().unwrap());
    let mut response = [0_u8; 72];
    let (length, _) = client.recv_from(&mut response).unwrap();
    assert_eq!(
        Packet::decode(&response[..length]).unwrap().kind,
        PacketKind::Challenge
    );
}

#[test]
fn probes_still_waiting_when_stopped_are_reported_as_incomplete() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let endpoint = socket.local_addr().unwrap();
    let server_thread = thread::spawn(move || {
        let mut service = ProbeService::new(CookieKey::from_bytes([0xA5; 32]));
        let mut buffer = [0_u8; 72];
        let (length, source) = socket.recv_from(&mut buffer).unwrap();
        let challenge = service.handle(&buffer[..length], source, 300).unwrap();
        socket.send_to(&challenge, source).unwrap();
        socket.recv_from(&mut buffer).unwrap();
    });
    let started = Instant::now();
    let mut observations = Vec::new();

    let snapshot = run_probe_session(
        endpoint,
        ProbeConfig {
            count: 1,
            interval: Duration::from_secs(1),
            timeout: Duration::from_secs(3),
            cookie_refresh_interval: Duration::from_secs(20),
        },
        |observation| observations.push(observation),
        || started.elapsed() >= Duration::from_millis(100),
    )
    .unwrap();
    server_thread.join().unwrap();

    assert_eq!(snapshot.sent, 1);
    assert_eq!(snapshot.lost, 0);
    assert_eq!(observations.len(), 1);
    assert_eq!(observations[0].sequence, 1);
    assert_eq!(observations[0].outcome, ProbeOutcome::Incomplete);
}

#[test]
fn invalid_one_shot_probe_sizes_and_interval_are_rejected_without_network_io() {
    let endpoint = "127.0.0.1:9".parse().unwrap();
    for config in [
        ProbeConfig {
            count: 0,
            interval: Duration::from_millis(1),
            timeout: Duration::from_secs(1),
            cookie_refresh_interval: Duration::from_secs(20),
        },
        ProbeConfig {
            count: 1,
            interval: Duration::ZERO,
            timeout: Duration::from_secs(1),
            cookie_refresh_interval: Duration::from_secs(20),
        },
        ProbeConfig {
            count: 100_001,
            interval: Duration::from_millis(1),
            timeout: Duration::from_secs(1),
            cookie_refresh_interval: Duration::from_secs(20),
        },
    ] {
        let error = run_probe(endpoint, config).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    }
}

#[test]
fn delayed_observer_does_not_cause_missed_ticks_to_burst() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let endpoint = socket.local_addr().unwrap();
    let server_thread = thread::spawn(move || {
        let mut service = ProbeService::new(CookieKey::from_bytes([0xA5; 32]));
        let mut buffer = [0_u8; 72];
        let mut arrivals = Vec::new();
        while arrivals.len() < 4 {
            let (length, source) = socket.recv_from(&mut buffer).unwrap();
            let packet = Packet::decode(&buffer[..length]).unwrap();
            if packet.kind == PacketKind::Probe {
                arrivals.push(Instant::now());
            }
            if let Some(response) = service.handle(&buffer[..length], source, 300) {
                socket.send_to(&response, source).unwrap();
            }
        }
        arrivals
    });
    let mut replies = 0_u32;

    let snapshot = run_probe_session(
        endpoint,
        ProbeConfig {
            count: 4,
            interval: Duration::from_millis(50),
            timeout: Duration::from_millis(500),
            cookie_refresh_interval: Duration::from_secs(20),
        },
        |observation| {
            if matches!(observation.outcome, ProbeOutcome::Reply { .. }) {
                replies += 1;
                if replies == 1 {
                    thread::sleep(Duration::from_millis(200));
                }
            }
        },
        || false,
    )
    .unwrap();
    let arrivals = server_thread.join().unwrap();

    assert_eq!(snapshot.received, 4);
    assert!(arrivals[3].duration_since(arrivals[1]) >= Duration::from_millis(70));
}

#[test]
fn three_timeouts_trigger_early_cookie_recovery_after_server_restart() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let endpoint = socket.local_addr().unwrap();
    let server_thread = thread::spawn(move || {
        let mut old_service = ProbeService::new(CookieKey::from_bytes([0xA5; 32]));
        let mut restarted_service = ProbeService::new(CookieKey::from_bytes([0x5A; 32]));
        let mut buffer = [0_u8; 72];
        let mut restarted = false;
        let mut hello_count = 0_u32;
        loop {
            let Ok((length, source)) = socket.recv_from(&mut buffer) else {
                return (hello_count, false);
            };
            let packet = Packet::decode(&buffer[..length]).unwrap();
            if packet.kind == PacketKind::Hello {
                hello_count += 1;
            }
            let response = if restarted {
                restarted_service.handle(&buffer[..length], source, 300)
            } else {
                old_service.handle(&buffer[..length], source, 300)
            };
            if let Some(response) = response {
                socket.send_to(&response, source).unwrap();
                if restarted && packet.kind == PacketKind::Probe {
                    return (hello_count, true);
                }
            }
            if !restarted && packet.kind == PacketKind::Probe {
                restarted = true;
            }
        }
    });

    let snapshot = run_probe(
        endpoint,
        ProbeConfig {
            count: 12,
            interval: Duration::from_millis(20),
            timeout: Duration::from_millis(35),
            cookie_refresh_interval: Duration::from_secs(20),
        },
    )
    .unwrap();
    let (hello_count, recovered) = server_thread.join().unwrap();

    assert!(recovered);
    assert!(hello_count >= 2);
    assert!(snapshot.received >= 2);
}

#[test]
fn one_shot_probe_statistics_include_more_than_sixty_samples() {
    let mut server = UdpProbeServer::bind(
        "127.0.0.1:0".parse().unwrap(),
        CookieKey::from_bytes([0xA5; 32]),
    )
    .unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let endpoint = server.local_addr().unwrap();
    let server_thread = thread::spawn(move || {
        for _ in 0..66 {
            server.serve_one().unwrap();
        }
    });

    let snapshot = run_probe(
        endpoint,
        ProbeConfig {
            count: 65,
            interval: Duration::from_millis(1),
            timeout: Duration::from_millis(200),
            cookie_refresh_interval: Duration::from_secs(20),
        },
    )
    .unwrap();
    server_thread.join().unwrap();

    assert_eq!(snapshot.received, 65);
    assert_eq!(snapshot.rtt_sample_count, 65);
}
