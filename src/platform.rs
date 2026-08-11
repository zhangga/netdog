//! Small, read-only operating-system probes used by the NetDog agent.

use std::fmt;
use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};

use crate::launcher::GameProcess;

/// An error returned while reading operating-system state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlatformError {
    /// The current operating system has no implementation for this probe.
    Unsupported(&'static str),
    /// A Windows API call failed with a Win32 error code.
    Os { operation: &'static str, code: u32 },
    /// The operating system returned a malformed or inconsistent result.
    InvalidData(&'static str),
}

impl fmt::Display for PlatformError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(operation) => {
                write!(formatter, "{operation} is unsupported on this platform")
            }
            Self::Os { operation, code } => {
                write!(
                    formatter,
                    "{operation} failed with operating-system error {code}"
                )
            }
            Self::InvalidData(operation) => {
                write!(formatter, "{operation} returned invalid data")
            }
        }
    }
}

impl std::error::Error for PlatformError {}

pub type PlatformResult<T> = Result<T, PlatformError>;

/// A point-in-time snapshot of the interface selected by Windows routing.
///
/// Byte, error, and discard counters cover the whole interface, not only the game process or its
/// UDP socket.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RouteInterfaceSnapshot {
    pub name: String,
    pub index: u32,
    pub is_up: bool,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub rx_errors: u64,
    pub tx_errors: u64,
    pub rx_discards: u64,
    pub tx_discards: u64,
    pub rx_link_speed_bps: u64,
    pub tx_link_speed_bps: u64,
}

#[cfg(windows)]
#[path = "platform_windows.rs"]
mod implementation;

#[cfg(not(windows))]
#[path = "platform_fallback.rs"]
mod implementation;

/// Returns whether `pid` currently identifies a running process.
pub fn is_process_alive(pid: u32) -> PlatformResult<bool> {
    implementation::is_process_alive(pid)
}

/// Enumerates local UDP addresses currently bound by `pid`.
///
/// Windows exposes only the local side of a UDP binding through this API. The returned values
/// therefore do not identify a remote game server and contain no traffic counters.
pub fn local_udp_endpoints(pid: u32) -> PlatformResult<Vec<SocketAddr>> {
    implementation::local_udp_endpoints(pid)
}

/// Returns the process IDs and executable names visible to the current user.
pub fn running_processes() -> PlatformResult<Vec<GameProcess>> {
    implementation::running_processes()
}

/// Returns a snapshot of the interface selected by the routing table for `destination`.
///
/// The full socket address is retained so a scoped IPv6 destination can select the correct
/// interface.
pub fn route_interface_snapshot(destination: SocketAddr) -> PlatformResult<RouteInterfaceSnapshot> {
    implementation::route_interface_snapshot(destination)
}

/// Sends one operating-system ICMP echo request without using a raw socket.
///
/// `Ok(None)` means the destination did not return a successful echo response before the
/// deadline. This can mean packet loss or ICMP filtering and must not be presented as game-UDP
/// packet loss.
pub fn icmp_echo(destination: IpAddr, timeout: Duration) -> PlatformResult<Option<Duration>> {
    implementation::icmp_echo(destination, timeout)
}
