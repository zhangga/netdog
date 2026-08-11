#![allow(unsafe_code)]

use std::mem::size_of;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6};
use std::ptr;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED,
    GetLastError, HANDLE, NO_ERROR, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetBestInterfaceEx, GetExtendedUdpTable, GetIfEntry2, MIB_IF_ROW2, MIB_UDP6ROW_OWNER_PID,
    MIB_UDPROW_OWNER_PID, UDP_TABLE_OWNER_PID,
};
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, IN_ADDR, IN_ADDR_0, IN6_ADDR, IN6_ADDR_0, SOCKADDR, SOCKADDR_IN,
    SOCKADDR_IN6, SOCKADDR_IN6_0,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

use super::{PlatformError, PlatformResult, RouteInterfaceSnapshot};

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: `OwnedHandle` is constructed only from a successful `OpenProcess` call and
        // owns that handle exactly once.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

pub(super) fn is_process_alive(pid: u32) -> PlatformResult<bool> {
    if pid == 0 {
        return Ok(false);
    }

    // SAFETY: No pointer arguments are involved. The returned handle is checked for null and
    // immediately placed in an RAII owner.
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        // SAFETY: `GetLastError` has no preconditions and is called immediately after failure.
        let code = unsafe { GetLastError() };
        return if code == ERROR_INVALID_PARAMETER {
            Ok(false)
        } else {
            Err(PlatformError::Os {
                operation: "OpenProcess",
                code,
            })
        };
    }

    let handle = OwnedHandle(handle);
    // SAFETY: The handle is valid and remains owned for the duration of this non-blocking wait.
    let wait_result = unsafe { WaitForSingleObject(handle.0, 0) };
    match wait_result {
        WAIT_TIMEOUT => Ok(true),
        WAIT_OBJECT_0 => Ok(false),
        WAIT_FAILED => {
            // SAFETY: Called immediately after `WaitForSingleObject` reported failure.
            let code = unsafe { GetLastError() };
            Err(PlatformError::Os {
                operation: "WaitForSingleObject",
                code,
            })
        }
        _ => Err(PlatformError::InvalidData("WaitForSingleObject")),
    }
}

pub(super) fn local_udp_endpoints(pid: u32) -> PlatformResult<Vec<SocketAddr>> {
    let mut endpoints = ipv4_udp_endpoints(pid)?;
    endpoints.extend(ipv6_udp_endpoints(pid)?);
    endpoints.sort_unstable();
    endpoints.dedup();
    Ok(endpoints)
}

pub(super) fn route_interface_snapshot(
    destination: SocketAddr,
) -> PlatformResult<RouteInterfaceSnapshot> {
    let index = best_interface_index(destination)?;
    let mut row = MIB_IF_ROW2 {
        InterfaceIndex: index,
        ..MIB_IF_ROW2::default()
    };
    // SAFETY: `row` points to writable memory, has its interface index initialized as required,
    // and remains valid for the duration of the call.
    let status = unsafe { GetIfEntry2(&mut row) };
    if status != NO_ERROR {
        return Err(PlatformError::Os {
            operation: "GetIfEntry2",
            code: status,
        });
    }

    let mut name = utf16_field(&row.Alias);
    if name.is_empty() {
        name = utf16_field(&row.Description);
    }

    Ok(RouteInterfaceSnapshot {
        name,
        index: row.InterfaceIndex,
        is_up: row.OperStatus == IfOperStatusUp,
        rx_bytes: row.InOctets,
        tx_bytes: row.OutOctets,
        rx_errors: row.InErrors,
        tx_errors: row.OutErrors,
        rx_discards: row.InDiscards,
        tx_discards: row.OutDiscards,
        rx_link_speed_bps: row.ReceiveLinkSpeed,
        tx_link_speed_bps: row.TransmitLinkSpeed,
    })
}

fn best_interface_index(destination: SocketAddr) -> PlatformResult<u32> {
    let mut index = 0u32;
    let status = match destination {
        SocketAddr::V4(destination) => {
            let address = destination.ip();
            let socket_address = SOCKADDR_IN {
                sin_family: AF_INET,
                sin_port: 0,
                sin_addr: IN_ADDR {
                    S_un: IN_ADDR_0 {
                        S_addr: u32::from_ne_bytes(address.octets()),
                    },
                },
                sin_zero: [0; 8],
            };
            // SAFETY: The cast preserves the documented sockaddr prefix layout, and both pointers
            // remain valid for the duration of the call.
            unsafe {
                GetBestInterfaceEx(
                    (&socket_address as *const SOCKADDR_IN).cast::<SOCKADDR>(),
                    &mut index,
                )
            }
        }
        SocketAddr::V6(destination) => {
            let address = destination.ip();
            let socket_address = SOCKADDR_IN6 {
                sin6_family: AF_INET6,
                sin6_port: 0,
                sin6_flowinfo: 0,
                sin6_addr: IN6_ADDR {
                    u: IN6_ADDR_0 {
                        Byte: address.octets(),
                    },
                },
                Anonymous: SOCKADDR_IN6_0 {
                    sin6_scope_id: destination.scope_id(),
                },
            };
            // SAFETY: The cast preserves the documented sockaddr prefix layout, and both pointers
            // remain valid for the duration of the call.
            unsafe {
                GetBestInterfaceEx(
                    (&socket_address as *const SOCKADDR_IN6).cast::<SOCKADDR>(),
                    &mut index,
                )
            }
        }
    };

    if status == NO_ERROR {
        Ok(index)
    } else {
        Err(PlatformError::Os {
            operation: "GetBestInterfaceEx",
            code: status,
        })
    }
}

fn utf16_field(field: &[u16]) -> String {
    let length = field
        .iter()
        .position(|value| *value == 0)
        .unwrap_or(field.len());
    String::from_utf16_lossy(&field[..length])
}

struct UdpTableBuffer {
    storage: Vec<usize>,
    byte_len: usize,
}

fn query_udp_table(family: u32, operation: &'static str) -> PlatformResult<Option<UdpTableBuffer>> {
    let mut required_bytes = 0u32;
    // SAFETY: A null output pointer is the documented size-query form. `required_bytes` points to
    // writable memory for the duration of the call.
    let initial_status = unsafe {
        GetExtendedUdpTable(
            ptr::null_mut(),
            &mut required_bytes,
            1,
            family,
            UDP_TABLE_OWNER_PID,
            0,
        )
    };
    if initial_status == ERROR_NOT_SUPPORTED {
        return Ok(None);
    }
    if initial_status != ERROR_INSUFFICIENT_BUFFER {
        return Err(PlatformError::Os {
            operation,
            code: initial_status,
        });
    }

    for _ in 0..4 {
        if required_bytes < size_of::<u32>() as u32 {
            return Err(PlatformError::InvalidData(operation));
        }

        let word_count = (required_bytes as usize).div_ceil(size_of::<usize>());
        let mut storage = vec![0usize; word_count];
        let mut returned_bytes = required_bytes;
        // SAFETY: `storage` is initialized, suitably aligned, and at least `returned_bytes` bytes
        // long. Windows writes only within that buffer and updates `returned_bytes`.
        let status = unsafe {
            GetExtendedUdpTable(
                storage.as_mut_ptr().cast(),
                &mut returned_bytes,
                1,
                family,
                UDP_TABLE_OWNER_PID,
                0,
            )
        };
        match status {
            NO_ERROR => {
                if returned_bytes as usize > storage.len() * size_of::<usize>() {
                    return Err(PlatformError::InvalidData(operation));
                }
                return Ok(Some(UdpTableBuffer {
                    storage,
                    byte_len: returned_bytes as usize,
                }));
            }
            ERROR_INSUFFICIENT_BUFFER => required_bytes = returned_bytes,
            ERROR_NOT_SUPPORTED => return Ok(None),
            code => return Err(PlatformError::Os { operation, code }),
        }
    }

    Err(PlatformError::InvalidData(operation))
}

/// Copies rows out of a variable-length IP Helper table.
///
/// # Safety
///
/// `T` must be the exact C row type for the table and every bit pattern Windows can return for
/// that row type must be a valid `T` value.
unsafe fn rows_from_udp_table<T: Copy>(
    table: &UdpTableBuffer,
    operation: &'static str,
) -> PlatformResult<Vec<T>> {
    if table.byte_len < size_of::<u32>() {
        return Err(PlatformError::InvalidData(operation));
    }

    let bytes = table.storage.as_ptr().cast::<u8>();
    // SAFETY: The buffer contains at least four initialized bytes. `read_unaligned` avoids making
    // assumptions about the alignment imposed by the variable-length Windows table.
    let row_count = unsafe { bytes.cast::<u32>().read_unaligned() as usize };
    let rows_bytes = row_count
        .checked_mul(size_of::<T>())
        .and_then(|size| size.checked_add(size_of::<u32>()))
        .ok_or(PlatformError::InvalidData(operation))?;
    if rows_bytes > table.byte_len {
        return Err(PlatformError::InvalidData(operation));
    }

    let mut rows = Vec::with_capacity(row_count);
    for index in 0..row_count {
        // SAFETY: The checked length above proves the complete row is inside initialized storage;
        // rows are plain C data returned by Windows and copied with an unaligned read.
        let row = unsafe {
            bytes
                .add(size_of::<u32>() + index * size_of::<T>())
                .cast::<T>()
                .read_unaligned()
        };
        rows.push(row);
    }
    Ok(rows)
}

fn ipv4_udp_endpoints(pid: u32) -> PlatformResult<Vec<SocketAddr>> {
    let operation = "GetExtendedUdpTable(AF_INET)";
    let Some(table) = query_udp_table(AF_INET as u32, operation)? else {
        return Ok(Vec::new());
    };
    // SAFETY: This is the documented row type for an IPv4 OWNER_PID UDP table and consists only
    // of integer fields, for which all bit patterns are valid.
    let rows = unsafe { rows_from_udp_table::<MIB_UDPROW_OWNER_PID>(&table, operation) }?;

    Ok(rows
        .into_iter()
        .filter(|row| row.dwOwningPid == pid)
        .map(|row| {
            let address = Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes());
            let port = u16::from_be(row.dwLocalPort as u16);
            SocketAddr::new(IpAddr::V4(address), port)
        })
        .collect())
}

fn ipv6_udp_endpoints(pid: u32) -> PlatformResult<Vec<SocketAddr>> {
    let operation = "GetExtendedUdpTable(AF_INET6)";
    let Some(table) = query_udp_table(AF_INET6 as u32, operation)? else {
        return Ok(Vec::new());
    };
    // SAFETY: This is the documented row type for an IPv6 OWNER_PID UDP table and consists only
    // of integer fields and a byte array, for which all bit patterns are valid.
    let rows = unsafe { rows_from_udp_table::<MIB_UDP6ROW_OWNER_PID>(&table, operation) }?;

    Ok(rows
        .into_iter()
        .filter(|row| row.dwOwningPid == pid)
        .map(|row| {
            SocketAddr::V6(SocketAddrV6::new(
                Ipv6Addr::from(row.ucLocalAddr),
                u16::from_be(row.dwLocalPort as u16),
                0,
                row.dwLocalScopeId,
            ))
        })
        .collect())
}
