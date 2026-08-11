use std::net::SocketAddr;

use netdog::{
    cookie::CookieKey,
    protocol::{PACKET_LEN, Packet, PacketKind},
    service::ProbeService,
};

#[test]
fn client_completes_cookie_handshake_then_receives_probe_reply() {
    let mut service = ProbeService::new(CookieKey::from_bytes([0xA5; 32]));
    let source: SocketAddr = "198.51.100.7:45000".parse().unwrap();
    let hello = Packet {
        kind: PacketKind::Hello,
        session_id: [0x11; 16],
        sequence: 0,
        nonce: [0x22; 16],
        cookie_epoch: 0,
        cookie: [0; 16],
    };

    let challenge_bytes = service
        .handle(&hello.encode(), source, 300)
        .expect("hello receives a cookie challenge");
    let challenge = Packet::decode(&challenge_bytes).unwrap();
    assert_eq!(challenge.kind, PacketKind::Challenge);
    assert_eq!(challenge.session_id, hello.session_id);
    assert_eq!(challenge.nonce, hello.nonce);
    assert_eq!(challenge.cookie_epoch, 10);

    let probe = Packet {
        kind: PacketKind::Probe,
        sequence: 1,
        nonce: [0x33; 16],
        ..challenge
    };
    let reply_bytes = service
        .handle(&probe.encode(), source, 301)
        .expect("valid cookie receives a reply");
    let reply = Packet::decode(&reply_bytes).unwrap();

    assert_eq!(reply_bytes.len(), PACKET_LEN);
    assert_eq!(reply.kind, PacketKind::Reply);
    assert_eq!(reply.session_id, probe.session_id);
    assert_eq!(reply.sequence, probe.sequence);
    assert_eq!(reply.nonce, probe.nonce);
}

#[test]
fn a_valid_probe_datagram_is_replied_to_at_most_once() {
    let mut service = ProbeService::new(CookieKey::from_bytes([0xA5; 32]));
    let source: SocketAddr = "198.51.100.7:45000".parse().unwrap();
    let hello = Packet {
        kind: PacketKind::Hello,
        session_id: [0x11; 16],
        sequence: 0,
        nonce: [0x22; 16],
        cookie_epoch: 0,
        cookie: [0; 16],
    };
    let mut probe = Packet::decode(&service.handle(&hello.encode(), source, 300).unwrap()).unwrap();
    probe.kind = PacketKind::Probe;
    probe.sequence = 1;
    probe.nonce = [0x33; 16];

    assert!(service.handle(&probe.encode(), source, 301).is_some());
    assert!(service.handle(&probe.encode(), source, 301).is_none());
}

#[test]
fn hello_responses_are_rate_limited_per_source_ip() {
    use netdog::service::RateLimitConfig;

    let mut service = ProbeService::with_rate_limits(
        CookieKey::from_bytes([0xA5; 32]),
        RateLimitConfig {
            global_datagrams_per_second: 1_000,
            global_responses_per_second: 100,
            per_ip_responses_per_second: 1,
            tracked_ip_capacity: 16,
        },
    );
    let source: SocketAddr = "198.51.100.7:45000".parse().unwrap();
    let hello = Packet {
        kind: PacketKind::Hello,
        session_id: [0x11; 16],
        sequence: 0,
        nonce: [0x22; 16],
        cookie_epoch: 0,
        cookie: [0; 16],
    };

    assert!(service.handle(&hello.encode(), source, 300).is_some());
    assert!(service.handle(&hello.encode(), source, 300).is_none());
    assert!(service.handle(&hello.encode(), source, 301).is_some());
}

#[test]
fn global_ingress_budget_is_applied_before_generating_responses() {
    use netdog::service::RateLimitConfig;

    let mut service = ProbeService::with_rate_limits(
        CookieKey::from_bytes([0xA5; 32]),
        RateLimitConfig {
            global_datagrams_per_second: 1,
            global_responses_per_second: 100,
            per_ip_responses_per_second: 100,
            tracked_ip_capacity: 16,
        },
    );
    let hello = Packet {
        kind: PacketKind::Hello,
        session_id: [0x11; 16],
        sequence: 0,
        nonce: [0x22; 16],
        cookie_epoch: 0,
        cookie: [0; 16],
    };

    assert!(
        service
            .handle(&hello.encode(), "198.51.100.7:45000".parse().unwrap(), 300)
            .is_some()
    );
    assert!(
        service
            .handle(&hello.encode(), "203.0.113.9:45000".parse().unwrap(), 300)
            .is_none()
    );
}
