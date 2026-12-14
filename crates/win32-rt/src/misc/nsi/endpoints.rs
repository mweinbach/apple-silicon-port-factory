//! Guest-owned endpoint snapshots for NSI and IP Helper.
//! Adapted from Wine 12.0-rc2 server/sock.c and dlls/nsiproxy.sys/{tcp,udp}.c.
//! Copyright (C) 1999 Marcus Meissner, Ove Kåven, 2003, 2006, 2011 Juan Lang,
//! 2007 TransGaming Technologies Inc. and 2021 Huw Davies. LGPL-2.1-or-later.

use super::*;
use crate::misc::ws2_32::snapshot_guest_sockets;
use crate::types::{err, errno_to_win32, last_errno};
use std::os::fd::{AsRawFd, OwnedFd};

const WIN_AF_INET: u16 = 2;
const WIN_AF_INET6: u16 = 23;
const MIB_TCP_STATE_CLOSED: u32 = 1;
const MIB_TCP_STATE_LISTEN: u32 = 2;
const MIB_TCP_STATE_ESTAB: u32 = 5;
const MIB_TCP_STATE_CLOSE_WAIT: u32 = 8;

// Raw NSI columns must have no uninitialized alignment bytes.
const _: () = {
    assert!(size_of::<NsiTcpConnKey>() == 56);
    assert!(size_of::<NsiTcpConnDynamic>() == 24);
    assert!(size_of::<NsiTcpConnStatic>() == 32);
    assert!(size_of::<NsiUdpEndpointKey>() == 28);
    assert!(size_of::<NsiUdpEndpointStatic>() == 32);
};

// Darwin netinet/tcp_fsm.h uses a different order for the states after
// ESTABLISHED than Win32 tcpmib.h. Never assume ESTABLISHED on query failure.
fn mib_state(state: u8) -> Result<u32, u32> {
    match state {
        0 => Ok(MIB_TCP_STATE_CLOSED),
        1 => Ok(MIB_TCP_STATE_LISTEN),
        2 => Ok(3), // SYN_SENT
        3 => Ok(4), // SYN_RECEIVED
        4 => Ok(MIB_TCP_STATE_ESTAB),
        5 => Ok(MIB_TCP_STATE_CLOSE_WAIT),
        6 => Ok(6),   // FIN_WAIT_1
        7 => Ok(9),   // CLOSING
        8 => Ok(10),  // LAST_ACK
        9 => Ok(7),   // FIN_WAIT_2
        10 => Ok(11), // TIME_WAIT
        _ => Err(err::ERROR_INVALID_DATA),
    }
}

fn tcp_state(fd: &OwnedFd) -> Result<u32, u32> {
    let mut info = unsafe { std::mem::zeroed::<libc::tcp_connection_info>() };
    let mut size = size_of::<libc::tcp_connection_info>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            fd.as_raw_fd(),
            libc::IPPROTO_TCP,
            libc::TCP_CONNECTION_INFO,
            (&mut info as *mut libc::tcp_connection_info).cast(),
            &mut size,
        )
    };
    if rc != 0 {
        return Err(errno_to_win32(last_errno()));
    }
    if size == 0 {
        return Err(err::ERROR_INVALID_DATA);
    }
    mib_state(info.tcpi_state)
}

// Preserve the network-order port and address. Do not copy Darwin's
// sin_len, family, padding or IPv6 flow label into the NSI key.
fn address(fd: &impl AsRawFd, family: i32, peer: bool) -> Result<[u8; 28], u32> {
    let mut storage = [0u8; size_of::<libc::sockaddr_storage>()];
    let mut len = storage.len() as libc::socklen_t;
    let mut out = [0u8; 28];
    let win_family = if family == libc::AF_INET {
        WIN_AF_INET
    } else {
        WIN_AF_INET6
    };
    out[..2].copy_from_slice(&win_family.to_ne_bytes());
    let rc = unsafe {
        if peer {
            libc::getpeername(fd.as_raw_fd(), storage.as_mut_ptr().cast(), &mut len)
        } else {
            libc::getsockname(fd.as_raw_fd(), storage.as_mut_ptr().cast(), &mut len)
        }
    };
    if rc != 0 {
        let error = last_errno();
        if peer && error == libc::ENOTCONN {
            return Ok(out);
        }
        return Err(errno_to_win32(error));
    }
    if storage[1] as i32 != family || len < if family == libc::AF_INET { 16 } else { 28 } {
        return Err(err::ERROR_INVALID_DATA);
    }
    out[2..4].copy_from_slice(&storage[2..4]);
    if family == libc::AF_INET {
        out[4..8].copy_from_slice(&storage[4..8]);
    } else {
        out[8..28].copy_from_slice(&storage[8..28]);
    }
    Ok(out)
}

pub(in crate::misc) fn tcp_key(fd: &impl AsRawFd, family: i32) -> Result<NsiTcpConnKey, u32> {
    Ok(NsiTcpConnKey {
        local: address(fd, family, false)?,
        remote: address(fd, family, true)?,
    })
}

fn tcp_row(fd: &OwnedFd, family: i32, table: u32) -> Result<Option<TableRow>, u32> {
    let state = tcp_state(fd)?;
    if (table == NSI_TCP_ESTAB_TABLE && state != MIB_TCP_STATE_ESTAB)
        || (table == NSI_TCP_LISTEN_TABLE && state != MIB_TCP_STATE_LISTEN)
    {
        return Ok(None);
    }
    // After an abort, Darwin retains the descriptor but getpeername can
    // return EINVAL. Preserve CLOSED rows and their local address without
    // probing a nonexistent peer. Also handle reset during the snapshot.
    let key = if state == MIB_TCP_STATE_CLOSED {
        let local = address(fd, family, false)?;
        let mut remote = [0; 28];
        remote[..2].copy_from_slice(&local[..2]);
        NsiTcpConnKey { local, remote }
    } else {
        match tcp_key(fd, family) {
            Err(err::ERROR_INVALID_PARAMETER) if tcp_state(fd)? == MIB_TCP_STATE_CLOSED => {
                return Ok(None);
            }
            result => result?,
        }
    };
    let dynamic = NsiTcpConnDynamic {
        state,
        ..Default::default()
    };
    // Win32's current process uses the Darwin PID. As in Wine 12, the
    // provider has no socket creation timestamp or per-service module tag.
    let fixed = NsiTcpConnStatic {
        pid: std::process::id(),
        ..Default::default()
    };
    Ok(Some(TableRow {
        key: struct_to_bytes(&key),
        rw: Vec::new(),
        dynamic: struct_to_bytes(&dynamic),
        static_data: struct_to_bytes(&fixed),
    }))
}

fn udp_row(fd: &OwnedFd, family: i32) -> Result<TableRow, u32> {
    let key = NsiUdpEndpointKey {
        local: address(fd, family, false)?,
    };
    let fixed = NsiUdpEndpointStatic {
        pid: std::process::id(),
        ..Default::default()
    };
    Ok(TableRow {
        key: struct_to_bytes(&key),
        rw: Vec::new(),
        dynamic: Vec::new(),
        static_data: struct_to_bytes(&fixed),
    })
}

// MIB-II's current TCP count includes CLOSE-WAIT. Count only guest-owned
// descriptors and keep separate IPv4 and IPv6 counts even on dual-stack hosts.
pub(super) fn counts(tcp: bool) -> Result<[u32; 2], u32> {
    let mut counts = [0u32; 2];
    for (fd, family, kind, protocol) in snapshot_guest_sockets()? {
        let slot = match family {
            libc::AF_INET => 0,
            libc::AF_INET6 => 1,
            _ => continue,
        };
        let included = if tcp {
            kind == libc::SOCK_STREAM
                && matches!(protocol, 0 | libc::IPPROTO_TCP)
                && matches!(
                    tcp_state(&fd)?,
                    MIB_TCP_STATE_ESTAB | MIB_TCP_STATE_CLOSE_WAIT
                )
        } else {
            kind == libc::SOCK_DGRAM && matches!(protocol, 0 | libc::IPPROTO_UDP)
        };
        if included {
            counts[slot] += 1;
        }
    }
    Ok(counts)
}

pub(super) fn tcp(table: u32) -> Result<Vec<TableRow>, u32> {
    let mut rows = Vec::new();
    for (fd, family, kind, protocol) in snapshot_guest_sockets()? {
        if matches!(family, libc::AF_INET | libc::AF_INET6)
            && kind == libc::SOCK_STREAM
            && matches!(protocol, 0 | libc::IPPROTO_TCP)
        {
            if let Some(row) = tcp_row(&fd, family, table)? {
                rows.push(row);
            }
        }
    }
    Ok(rows)
}

pub(super) fn udp() -> Result<Vec<TableRow>, u32> {
    let mut rows = Vec::new();
    for (fd, family, kind, protocol) in snapshot_guest_sockets()? {
        if matches!(family, libc::AF_INET | libc::AF_INET6)
            && kind == libc::SOCK_DGRAM
            && matches!(protocol, 0 | libc::IPPROTO_UDP)
        {
            rows.push(udp_row(&fd, family)?);
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::FromRawFd;

    #[test]
    fn unbound_darwin_sockets_expose_real_state_and_family_without_network_io() {
        for (family, win) in [(libc::AF_INET, WIN_AF_INET), (libc::AF_INET6, WIN_AF_INET6)] {
            for kind in [libc::SOCK_STREAM, libc::SOCK_DGRAM] {
                let raw = unsafe { libc::socket(family, kind, 0) };
                assert!(raw >= 0);
                let fd = unsafe { OwnedFd::from_raw_fd(raw) };
                let tcp = kind == libc::SOCK_STREAM;
                let row = if tcp {
                    assert!(tcp_row(&fd, family, NSI_TCP_ESTAB_TABLE).unwrap().is_none());
                    assert!(tcp_row(&fd, family, NSI_TCP_LISTEN_TABLE)
                        .unwrap()
                        .is_none());
                    let row = tcp_row(&fd, family, NSI_TCP_ALL_TABLE).unwrap().unwrap();
                    assert_eq!(&row.dynamic[..4], &1u32.to_ne_bytes());
                    assert_eq!(&row.key[28..30], &win.to_ne_bytes());
                    row
                } else {
                    udp_row(&fd, family).unwrap()
                };
                assert_eq!(&row.key[..2], &win.to_ne_bytes());
                assert_eq!(&row.key[2..4], &[0, 0]);
                let offset = if tcp { 12 } else { 0 };
                assert_eq!(
                    &row.static_data[offset..offset + 4],
                    &std::process::id().to_ne_bytes()
                );
            }
        }
    }

    #[test]
    fn tcp_fsm_translation_covers_darwin_states_and_rejects_unknowns() {
        for (darwin, windows) in [1, 2, 3, 4, 5, 8, 6, 9, 10, 7, 11].into_iter().enumerate() {
            assert_eq!(mib_state(darwin as u8), Ok(windows));
        }
        assert_eq!(mib_state(255), Err(err::ERROR_INVALID_DATA));
    }
}
