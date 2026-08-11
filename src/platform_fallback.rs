use std::net::SocketAddr;

use super::{PlatformError, PlatformResult, RouteInterfaceSnapshot};

pub(super) fn is_process_alive(_pid: u32) -> PlatformResult<bool> {
    Err(PlatformError::Unsupported("process liveness"))
}

pub(super) fn local_udp_endpoints(_pid: u32) -> PlatformResult<Vec<SocketAddr>> {
    Err(PlatformError::Unsupported("UDP endpoint enumeration"))
}

pub(super) fn route_interface_snapshot(
    _destination: SocketAddr,
) -> PlatformResult<RouteInterfaceSnapshot> {
    Err(PlatformError::Unsupported("route interface snapshot"))
}
