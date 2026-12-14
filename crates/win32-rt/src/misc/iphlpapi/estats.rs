//! TCP EStats v0, using the same local TCP rows as GetTcp(6)Table.
//! Win64 layouts from tcpestats.h. Microsoft Learn GetPerTcpConnectionEStats
//! specifies that disabled collections have undefined static/dynamic bytes.
//! Leave those buffers alone. ObsRec uses measured peer receive windows.
//! Darwin TCP_CONNECTION_INFO cannot supply the original MSS options,
//! sequence numbers or complete per-packet histories.

use super::*;
use crate::misc::mswsock::storage::{read, readable, writable};
use crate::misc::ws2_32::tcp_stats;

const ERROR_INVALID_USER_BUFFER: u32 = 1784;
const MIB_TCP_STATE_DELETE_TCB: u32 = 12;
const SYN_OPTS: u32 = 0;
const OBS_REC: u32 = 6;

// TCP_ESTATS_TYPE order, from TcpConnectionEstatsSynOpts to FineRtt.
// Sizes of TCP_ESTATS_*_{RW, ROS, ROD}_v0. Bandwidth uses two 32-bit
// TCP_BOOLEAN_OPTIONAL enums instead of a single BOOLEAN.
const SIZES: [[u32; 3]; 9] = [
    [0, 12, 0],
    [1, 0, 96],
    [1, 4, 88],
    [1, 0, 160],
    [1, 0, 32],
    [1, 0, 72],
    [1, 0, 16],
    [8, 0, 40],
    [1, 0, 16],
];

type Buffer = (*mut u8, u32, u32);

fn validate_output((ptr, version, supplied): Buffer, needed: u32) -> Result<(), u32> {
    if version != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    if supplied == 0 && ptr.is_null() {
        return Ok(());
    }
    if ptr.is_null() {
        return Err(ERROR_INVALID_USER_BUFFER);
    }
    if supplied < needed {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    if needed != 0 {
        writable(ptr, needed as usize).map_err(|_| ERROR_INVALID_USER_BUFFER)?;
    }
    Ok(())
}

unsafe fn get(row: *const u8, family: u16, kind: u32, buffers: [Buffer; 3]) -> u32 {
    if row.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(&sizes) = SIZES.get(kind as usize) else {
        return ERROR_INVALID_PARAMETER;
    };
    for (buffer, needed) in buffers.into_iter().zip(sizes) {
        if let Err(error) = validate_output(buffer, needed) {
            return error;
        }
    }
    let key = match transport::find_connection(row, family) {
        Ok(key) => key,
        Err(code) => return code,
    };
    if kind == SYN_OPTS {
        // ROS is optional. A probe with no requested data still validates
        // the row above. tcpi_maxseg is the current effective send MSS,
        // not either original SYN option required by the ROS record.
        if !buffers[0].0.is_null() || !buffers[2].0.is_null() {
            return ERROR_INVALID_PARAMETER;
        }
        return if buffers[1].0.is_null() {
            ERROR_SUCCESS
        } else {
            err::ERROR_NOT_SUPPORTED
        };
    }
    let rw = buffers[0].0;
    if kind == OBS_REC {
        match tcp_stats::observed_window(&key, None) {
            Ok(Some(window)) => {
                if !rw.is_null() {
                    rw.write(1);
                }
                if !buffers[2].0.is_null() {
                    buffers[2]
                        .0
                        .cast::<[u8; 16]>()
                        .write_unaligned(window.encode());
                }
                return ERROR_SUCCESS;
            }
            Ok(None) => {}
            Err(code) => return code,
        }
    }
    if rw.is_null() {
        // A disabled collection cannot provide a standalone statistics sample.
        if !buffers[1].0.is_null() || !buffers[2].0.is_null() {
            return err::ERROR_NOT_SUPPORTED;
        }
    } else if sizes[0] == 8 {
        rw.cast::<[i32; 2]>().write_unaligned([0, 0]); // TcpBoolOptDisabled
    } else {
        rw.write(0); // EnableCollection = FALSE
    }
    ERROR_SUCCESS
}

unsafe fn set(
    row: *const u8,
    family: u16,
    kind: u32,
    rw: *const u8,
    version: u32,
    size: u32,
    offset: u32,
) -> u32 {
    if row.is_null() || kind == 0 || kind >= SIZES.len() as u32 {
        return ERROR_INVALID_PARAMETER;
    }
    if version != 0 || offset != 0 {
        return err::ERROR_NOT_SUPPORTED;
    }
    if size == 0 {
        // Documented no-change case for SetPerTcp(6)ConnectionEStats.
        return ERROR_SUCCESS;
    }
    let needed = SIZES[kind as usize][0];
    if rw.is_null() || size < needed || readable(rw, needed).is_err() {
        return ERROR_INVALID_USER_BUFFER;
    }
    let enable = if needed == 8 {
        let options = rw.cast::<[i32; 2]>().read_unaligned();
        if options.iter().any(|v| !(-1..=1).contains(v)) {
            return ERROR_INVALID_PARAMETER;
        }
        options.contains(&1)
    } else {
        rw.read() != 0
    };
    if !admin::can_write() {
        return err::ERROR_ACCESS_DENIED;
    }
    let key = match transport::find_connection(row, family) {
        Ok(key) => key,
        Err(code) => return code,
    };
    match kind {
        OBS_REC => tcp_stats::observed_window(&key, Some(enable))
            .err()
            .unwrap_or(ERROR_SUCCESS),
        // The provider does not advertise collection of sequences,
        // congestion transitions, application queue peaks, bandwidth
        // estimates, or per-ACK fine RTT. Disabled remains disabled.
        _ if enable => err::ERROR_NOT_SUPPORTED,
        _ => ERROR_SUCCESS,
    }
}

// RodVersion and RodSize are adjacent DWORDs in slots ten and eleven.
// Consume the full Win64 slot so Darwin cannot pack them into one.
pub unsafe extern "win64" fn GetPerTcpConnectionEStats(
    row: *const u8,
    kind: u32,
    rw: *mut u8,
    rw_version: u32,
    rw_size: u32,
    ros: *mut u8,
    ros_version: u32,
    ros_size: u32,
    rod: *mut u8,
    rod_version_slot: u64,
    rod_size: u32,
) -> u32 {
    get(
        row,
        WIN_AF_INET,
        kind,
        [
            (rw, rw_version, rw_size),
            (ros, ros_version, ros_size),
            (rod, rod_version_slot as u32, rod_size),
        ],
    )
}

pub unsafe extern "win64" fn GetPerTcp6ConnectionEStats(
    row: *const u8,
    kind: u32,
    rw: *mut u8,
    rw_version: u32,
    rw_size: u32,
    ros: *mut u8,
    ros_version: u32,
    ros_size: u32,
    rod: *mut u8,
    rod_version_slot: u64,
    rod_size: u32,
) -> u32 {
    get(
        row,
        WIN_AF_INET6,
        kind,
        [
            (rw, rw_version, rw_size),
            (ros, ros_version, ros_size),
            (rod, rod_version_slot as u32, rod_size),
        ],
    )
}

pub unsafe extern "win64" fn SetPerTcpConnectionEStats(
    row: *const u8,
    kind: u32,
    rw: *const u8,
    version: u32,
    size: u32,
    offset: u32,
) -> u32 {
    set(row, WIN_AF_INET, kind, rw, version, size, offset)
}

pub unsafe extern "win64" fn SetPerTcp6ConnectionEStats(
    row: *const u8,
    kind: u32,
    rw: *const u8,
    version: u32,
    size: u32,
    offset: u32,
) -> u32 {
    set(row, WIN_AF_INET6, kind, rw, version, size, offset)
}

pub unsafe extern "win64" fn SetTcpEntry(row: *const u8) -> u32 {
    let Ok(fields) = read(row.cast::<[u32; 5]>()) else {
        return ERROR_INVALID_PARAMETER;
    };
    if fields[0] != MIB_TCP_STATE_DELETE_TCB {
        return ERROR_INVALID_PARAMETER;
    }
    if !admin::can_write() {
        return err::ERROR_ACCESS_DENIED;
    }
    match transport::find_connection(row, WIN_AF_INET) {
        Ok(key) => tcp_stats::abort_loopback(&key)
            .err()
            .unwrap_or(ERROR_SUCCESS),
        Err(code) => code,
    }
}

// lib32/iphlpapi.def (@4): single PMIB_TCPROW internal entry point.
pub unsafe extern "win64" fn InternalSetTcpEntry(row: *const u8) -> u32 {
    SetTcpEntry(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn row_and_version_checks_precede_writes_and_no_change_needs_no_counter() {
        unsafe {
            let row = [0u8; 52];
            let mut output = [0x5au8; 18];
            let p = output.as_mut_ptr().add(1);
            for query in [GetPerTcpConnectionEStats, GetPerTcp6ConnectionEStats] {
                assert_eq!(
                    query(null(), 1, p, 0, 1, null_mut(), 0, 0, null_mut(), 0, 0),
                    ERROR_INVALID_PARAMETER
                );
                assert_eq!(
                    query(row.as_ptr(), 1, p, 0, 1, null_mut(), 1, 0, null_mut(), 0, 0),
                    err::ERROR_NOT_SUPPORTED
                );
                assert_eq!(
                    query(row.as_ptr(), 7, p, 0, 7, null_mut(), 0, 0, null_mut(), 0, 0),
                    ERROR_INSUFFICIENT_BUFFER
                );
                assert_eq!(
                    query(row.as_ptr(), 8, p, 0, 1, null_mut(), 0, 0, p, 0, 15),
                    ERROR_INSUFFICIENT_BUFFER
                );
                assert_eq!(
                    query(
                        row.as_ptr(),
                        1,
                        p,
                        0,
                        1,
                        null_mut(),
                        0,
                        0,
                        null_mut(),
                        0,
                        96
                    ),
                    ERROR_INVALID_USER_BUFFER
                );
                assert_eq!(
                    query(row.as_ptr(), 1, p, 0, 1, null_mut(), 0, 0, null_mut(), 0, 0),
                    err::ERROR_NOT_FOUND
                );
            }
            for configure in [SetPerTcpConnectionEStats, SetPerTcp6ConnectionEStats] {
                assert_eq!(configure(row.as_ptr(), 1, null(), 0, 0, 0), ERROR_SUCCESS);
                assert_eq!(
                    configure(row.as_ptr(), 1, null(), 0, 1, 0),
                    ERROR_INVALID_USER_BUFFER
                );
                assert_eq!(
                    configure(row.as_ptr(), 1, p, 0, 1, 1),
                    err::ERROR_NOT_SUPPORTED
                );
                assert_eq!(
                    configure(row.as_ptr(), 7, p, 0, 8, 0),
                    ERROR_INVALID_PARAMETER
                );
            }
            assert_eq!(SetTcpEntry(row.as_ptr()), ERROR_INVALID_PARAMETER);
            assert_eq!(output, [0x5a; 18]);
        }
    }

    #[test]
    fn live_guest_row_observes_peer_windows_and_excludes_non_guest_peers() {
        use crate::misc::ws2_32 as ws;
        use std::net::TcpListener;

        struct Socket(usize);
        impl Drop for Socket {
            fn drop(&mut self) {
                unsafe {
                    ws::closesocket(self.0);
                    ws::WSACleanup();
                }
            }
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let mut destination = [0u8; 16];
        destination[0] = 2;
        destination[2..4].copy_from_slice(&listener.local_addr().unwrap().port().to_be_bytes());
        destination[4..8].copy_from_slice(&[127, 0, 0, 1]);
        unsafe {
            let mut data = [0u8; 408];
            assert_eq!(ws::WSAStartup(0x0202, data.as_mut_ptr()), 0);
            let client = Socket(ws::socket(2, libc::SOCK_STREAM, 0));
            assert_ne!(client.0, usize::MAX);
            assert_eq!(ws::connect(client.0, destination.as_ptr(), 16), 0);
            let (_peer, _) = listener.accept().unwrap();
            let mut source = [0u8; 16];
            assert_eq!(ws::getsockname(client.0, source.as_mut_ptr(), &mut 16), 0);
            let mut row = [0xaau8; 20];
            row[..4].copy_from_slice(&5u32.to_ne_bytes());
            row[4..8].copy_from_slice(&source[4..8]);
            row[8..10].copy_from_slice(&source[2..4]);
            row[12..16].copy_from_slice(&destination[4..8]);
            row[16..18].copy_from_slice(&destination[2..4]);
            let mut config = [0xa5; 10];
            let p = config.as_mut_ptr().add(1);
            let mut counters = [0xa5; 40];
            assert_eq!(
                GetPerTcpConnectionEStats(
                    row.as_ptr(),
                    7,
                    p,
                    0,
                    8,
                    null_mut(),
                    0,
                    0,
                    counters.as_mut_ptr(),
                    0,
                    40
                ),
                ERROR_SUCCESS
            );
            assert_eq!(config, [0xa5, 0, 0, 0, 0, 0, 0, 0, 0, 0xa5]);
            assert_eq!(counters, [0xa5; 40]);
            let key = transport::find_connection(row.as_ptr(), WIN_AF_INET).unwrap();
            // The host listener is deliberately not a guest socket.
            assert_eq!(
                tcp_stats::abort_loopback(&key),
                Err(err::ERROR_NOT_SUPPORTED)
            );
            let query = |kind, rw, ros, ros_len, rod, rod_len| {
                GetPerTcpConnectionEStats(
                    row.as_ptr(),
                    kind,
                    rw,
                    0,
                    u32::from(!rw.is_null()),
                    ros,
                    0,
                    ros_len,
                    rod,
                    0,
                    rod_len,
                )
            };
            assert_eq!(query(SYN_OPTS, null_mut(), null_mut(), 0, null_mut(), 0), 0);
            let out = counters.as_mut_ptr().add(1);
            assert_eq!(
                query(SYN_OPTS, null_mut(), out, 12, null_mut(), 0),
                err::ERROR_NOT_SUPPORTED
            );
            assert_eq!(counters, [0xa5; 40]);
            assert_eq!(query(OBS_REC, p, null_mut(), 0, out, 16), 0);
            assert_eq!(p.read(), 0);
            assert_eq!(counters, [0xa5; 40]);
            let permitted = admin::can_write();
            let enabled = SetPerTcpConnectionEStats(row.as_ptr(), OBS_REC, &1, 0, 1, 0);
            assert_eq!(
                enabled,
                if permitted {
                    0
                } else {
                    err::ERROR_ACCESS_DENIED
                }
            );
            // Exercise the provider independently of the guest ACL.
            let initial = tcp_stats::observed_window(&key, Some(true))
                .unwrap()
                .unwrap();
            assert_ne!(initial.encode(), [0xa5; 16]);
            assert_eq!(ws::send(client.0, b"x".as_ptr(), 1, 0), 1);
            assert_eq!(query(OBS_REC, p, null_mut(), 0, out, 16), 0);
            assert_eq!(p.read(), 1);
            let current = out.cast::<u32>().read_unaligned();
            assert!(out.add(4).cast::<u32>().read_unaligned() >= current);
            assert!(out.add(8).cast::<u32>().read_unaligned() <= current);
            assert!(matches!(out.add(12).read(), 0..=14 | 255));
            assert_eq!(counters[0], 0xa5);
            assert_eq!(counters[17], 0xa5);
            assert_eq!(tcp_stats::observed_window(&key, Some(false)).unwrap(), None);
            counters.fill(0xa5);
            assert_eq!(query(OBS_REC, p, null_mut(), 0, out, 16), 0);
            assert_eq!(p.read(), 0);
            assert_eq!(counters, [0xa5; 40]);
            row[16..18].fill(0);
            config.fill(0xa5);
            assert_eq!(
                GetPerTcpConnectionEStats(
                    row.as_ptr(),
                    7,
                    p,
                    0,
                    8,
                    null_mut(),
                    0,
                    0,
                    null_mut(),
                    0,
                    0
                ),
                err::ERROR_NOT_FOUND
            );
            assert_eq!(config, [0xa5; 10]);
            assert_eq!(InternalSetTcpEntry(null()), ERROR_INVALID_PARAMETER);
            assert_eq!(InternalSetTcpEntry(row.as_ptr()), ERROR_INVALID_PARAMETER);
            let mut tcp_row = [0x5au8; 22];
            tcp_row[1..5].copy_from_slice(&MIB_TCP_STATE_DELETE_TCB.to_le_bytes());
            let before_tcp = tcp_row;
            let rc = InternalSetTcpEntry(tcp_row.as_ptr().add(1));
            assert_eq!(
                rc,
                if permitted {
                    err::ERROR_NOT_FOUND
                } else {
                    err::ERROR_ACCESS_DENIED
                }
            );
            assert_eq!(tcp_row, before_tcp);
        }
    }
}
