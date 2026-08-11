use std::net::SocketAddr;

use netdog::cookie::CookieKey;

#[test]
fn cookie_is_bound_to_the_client_endpoint_and_session() {
    let key = CookieKey::from_bytes([0xA5; 32]);
    let endpoint: SocketAddr = "192.0.2.10:45000".parse().unwrap();
    let session = [0x11; 16];
    let cookie = key.issue(endpoint, &session, 10);

    assert!(key.verify(endpoint, &session, 10, 10, &cookie));
    assert!(!key.verify(
        "192.0.2.10:45001".parse().unwrap(),
        &session,
        10,
        10,
        &cookie
    ));
    assert!(!key.verify(endpoint, &[0x12; 16], 10, 10, &cookie));
}
