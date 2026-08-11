use netdog::platform;

#[cfg(windows)]
#[test]
fn icmp_echo_measures_localhost_without_administrator_setup() {
    let rtt = platform::icmp_echo(
        "127.0.0.1".parse().unwrap(),
        std::time::Duration::from_secs(1),
    )
    .expect("send an ICMP echo through the Windows IP Helper API")
    .expect("localhost should reply to ICMP");

    assert!(rtt < std::time::Duration::from_secs(1));
}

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

#[cfg(windows)]
#[test]
fn running_processes_include_the_current_test_process() {
    let processes = platform::running_processes().expect("enumerate running processes");
    let current = processes
        .iter()
        .find(|process| process.pid == std::process::id())
        .expect("current process should be visible");

    assert!(!current.executable.is_empty());
}

#[cfg(windows)]
#[test]
fn process_enumeration_marks_a_visible_application_window() {
    let test_home =
        std::env::temp_dir().join(format!("netdog-visible-window-test-{}", std::process::id()));
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_netdog"))
        .env("NETDOG_HOME", &test_home)
        .env("NETDOG_GAME_LOG", test_home.join("missing-game.log"))
        .spawn()
        .expect("open the NetDog launcher window");
    let pid = child.id();

    let marked_visible = (0..100).any(|_| {
        let marked = platform::running_processes()
            .expect("enumerate processes with window state")
            .iter()
            .any(|process| process.pid == pid && process.has_visible_window);
        if !marked {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        marked
    });

    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(test_home);
    assert!(
        marked_visible,
        "the launched window should be marked visible"
    );
}
