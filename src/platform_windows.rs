#![allow(unsafe_code)]

use std::collections::HashSet;
use std::mem::size_of;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6};
use std::ptr;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES,
    ERROR_NOT_SUPPORTED, GetLastError, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, NO_ERROR,
    WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetBestInterfaceEx, GetExtendedUdpTable, GetIfEntry2, ICMP_ECHO_REPLY, IP_SUCCESS,
    IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho, MIB_IF_ROW2, MIB_UDP6ROW_OWNER_PID,
    MIB_UDPROW_OWNER_PID, UDP_TABLE_OWNER_PID,
};
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, IN_ADDR, IN_ADDR_0, IN6_ADDR, IN6_ADDR_0, SOCKADDR, SOCKADDR_IN,
    SOCKADDR_IN6, SOCKADDR_IN6_0,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible,
};

use super::{PlatformError, PlatformResult, RouteInterfaceSnapshot};
use crate::launcher::GameProcess;

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: `OwnedHandle` is constructed only from a valid Win32 handle and owns it once.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

struct OwnedIcmpHandle(HANDLE);

impl Drop for OwnedIcmpHandle {
    fn drop(&mut self) {
        // SAFETY: This value owns a valid handle returned by `IcmpCreateFile` exactly once.
        unsafe {
            IcmpCloseHandle(self.0);
        }
    }
}

#[repr(align(8))]
struct IcmpReplyBuffer([u8; 128]);

pub(super) fn icmp_echo(
    destination: IpAddr,
    timeout: Duration,
) -> PlatformResult<Option<Duration>> {
    let IpAddr::V4(destination) = destination else {
        return Err(PlatformError::Unsupported("IPv6 ICMP echo"));
    };
    // SAFETY: The API has no pointer arguments and the returned handle is validated immediately.
    let handle = unsafe { IcmpCreateFile() };
    if handle == INVALID_HANDLE_VALUE {
        // SAFETY: Called immediately after the ICMP handle API reported failure.
        let code = unsafe { GetLastError() };
        return Err(PlatformError::Os {
            operation: "IcmpCreateFile",
            code,
        });
    }
    let handle = OwnedIcmpHandle(handle);
    let request = [0x4e_u8; 32];
    let mut reply_buffer = IcmpReplyBuffer([0; 128]);
    let timeout_ms = timeout.as_millis().clamp(1, u32::MAX as u128) as u32;
    // SAFETY: The handle is valid; request and reply buffers remain live for the synchronous call;
    // their declared lengths match the provided sizes, and the reply buffer is suitably aligned.
    let reply_count = unsafe {
        IcmpSendEcho(
            handle.0,
            u32::from_ne_bytes(destination.octets()),
            request.as_ptr().cast(),
            request.len() as u16,
            ptr::null(),
            reply_buffer.0.as_mut_ptr().cast(),
            reply_buffer.0.len() as u32,
            timeout_ms,
        )
    };
    if reply_count == 0 {
        // IP Helper uses the 11000-range IP status values for normal no-reply/unreachable results.
        // Other codes represent an API failure rather than a network measurement.
        // SAFETY: Called immediately after `IcmpSendEcho` returned zero.
        let code = unsafe { GetLastError() };
        return if (11_000..=11_050).contains(&code) {
            Ok(None)
        } else {
            Err(PlatformError::Os {
                operation: "IcmpSendEcho",
                code,
            })
        };
    }

    // SAFETY: A nonzero reply count guarantees a complete ICMP_ECHO_REPLY at the start of the
    // aligned reply buffer. Reading a copy avoids retaining Windows-owned interior pointers.
    let reply = unsafe { (reply_buffer.0.as_ptr().cast::<ICMP_ECHO_REPLY>()).read() };
    if reply.Status == IP_SUCCESS {
        Ok(Some(Duration::from_millis(reply.RoundTripTime.into())))
    } else {
        Ok(None)
    }
}

pub(super) fn running_processes() -> PlatformResult<Vec<GameProcess>> {
    let visible_processes = visible_process_ids()?;
    // SAFETY: No pointer arguments are involved. The returned handle is validated before use.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        // SAFETY: Called immediately after the snapshot API reported failure.
        let code = unsafe { GetLastError() };
        return Err(PlatformError::Os {
            operation: "CreateToolhelp32Snapshot",
            code,
        });
    }
    let snapshot = OwnedHandle(snapshot);
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..PROCESSENTRY32W::default()
    };
    // SAFETY: `entry` is writable, correctly sized, and the snapshot handle remains valid.
    if unsafe { Process32FirstW(snapshot.0, &mut entry) } == 0 {
        // SAFETY: Called immediately after process enumeration reported failure.
        let code = unsafe { GetLastError() };
        return if code == ERROR_NO_MORE_FILES {
            Ok(Vec::new())
        } else {
            Err(PlatformError::Os {
                operation: "Process32FirstW",
                code,
            })
        };
    }

    let mut processes = Vec::new();
    loop {
        processes.push(GameProcess {
            pid: entry.th32ProcessID,
            executable: utf16_field(&entry.szExeFile),
            has_visible_window: visible_processes.contains(&entry.th32ProcessID),
        });
        // SAFETY: `entry` remains writable and the snapshot handle remains valid.
        if unsafe { Process32NextW(snapshot.0, &mut entry) } != 0 {
            continue;
        }
        // SAFETY: Called immediately after process enumeration reported failure/end-of-list.
        let code = unsafe { GetLastError() };
        if code == ERROR_NO_MORE_FILES {
            break;
        }
        return Err(PlatformError::Os {
            operation: "Process32NextW",
            code,
        });
    }
    processes.sort_unstable_by_key(|process| process.pid);
    Ok(processes)
}

fn visible_process_ids() -> PlatformResult<HashSet<u32>> {
    let mut process_ids = HashSet::new();
    // SAFETY: The callback runs synchronously. `process_ids` remains alive and exclusively borrowed
    // for the full call, and the callback always continues enumeration.
    if unsafe {
        EnumWindows(
            Some(collect_visible_window_process),
            &mut process_ids as *mut HashSet<u32> as LPARAM,
        )
    } == 0
    {
        // SAFETY: Called immediately after `EnumWindows` reported failure.
        let code = unsafe { GetLastError() };
        return Err(PlatformError::Os {
            operation: "EnumWindows",
            code,
        });
    }
    Ok(process_ids)
}

unsafe extern "system" fn collect_visible_window_process(hwnd: HWND, context: LPARAM) -> i32 {
    // SAFETY: `context` is the live HashSet pointer supplied by `visible_process_ids`; Win32 owns
    // `hwnd` for the duration of this synchronous callback.
    unsafe {
        if IsWindowVisible(hwnd) != 0 && GetWindow(hwnd, GW_OWNER).is_null() {
            let mut process_id = 0_u32;
            GetWindowThreadProcessId(hwnd, &mut process_id);
            if process_id != 0 {
                (*(context as *mut HashSet<u32>)).insert(process_id);
            }
        }
    }
    1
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
