use netdog::platform;

#[cfg(windows)]
#[test]
fn current_process_is_alive() {
    let alive = platform::is_process_alive(std::process::id())
        .expect("the platform should inspect the current process");

    assert!(alive);
}

#[cfg(not(windows))]
#[test]
fn unsupported_platform_reports_the_limitation() {
    assert!(matches!(
        platform::is_process_alive(std::process::id()),
        Err(platform::PlatformError::Unsupported(_))
    ));
}

#[cfg(windows)]
#[test]
fn exited_process_is_not_alive() {
    let mut child = std::process::Command::new("cmd.exe")
        .args(["/C", "exit", "0"])
        .spawn()
        .expect("start a short-lived child process");
    let pid = child.id();
    child.wait().expect("wait for the child process");

    let alive = platform::is_process_alive(pid).expect("inspect the exited child process");

    assert!(!alive);
}

#[cfg(windows)]
#[test]
fn bound_udp_socket_is_reported_for_current_process() {
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind a test UDP socket");
    let expected = socket.local_addr().expect("read the test socket address");

    let endpoints = platform::local_udp_endpoints(std::process::id())
        .expect("enumerate UDP endpoints for the current process");

    assert!(
        endpoints.contains(&expected),
        "expected {expected} in {endpoints:?}"
    );
}

#[cfg(windows)]
#[test]
fn route_snapshot_identifies_the_interface_for_a_destination() {
    let snapshot = platform::route_interface_snapshot("127.0.0.1:9".parse().unwrap())
        .expect("inspect the route to localhost");

    assert!(snapshot.index > 0);
    assert!(!snapshot.name.is_empty());
    assert!(snapshot.is_up);
}
