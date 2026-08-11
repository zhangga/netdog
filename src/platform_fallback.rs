use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};

use super::{PlatformError, PlatformResult, RouteInterfaceSnapshot};
use crate::launcher::GameProcess;

pub(super) fn is_process_alive(_pid: u32) -> PlatformResult<bool> {
    Err(PlatformError::Unsupported("process liveness"))
}

pub(super) fn local_udp_endpoints(_pid: u32) -> PlatformResult<Vec<SocketAddr>> {
    Err(PlatformError::Unsupported("UDP endpoint enumeration"))
}

pub(super) fn running_processes() -> PlatformResult<Vec<GameProcess>> {
    Err(PlatformError::Unsupported("process enumeration"))
}

pub(super) fn route_interface_snapshot(
    _destination: SocketAddr,
) -> PlatformResult<RouteInterfaceSnapshot> {
    Err(PlatformError::Unsupported("route interface snapshot"))
}

pub(super) fn icmp_echo(
    _destination: IpAddr,
    _timeout: Duration,
) -> PlatformResult<Option<Duration>> {
    Err(PlatformError::Unsupported("ICMP echo"))
}
