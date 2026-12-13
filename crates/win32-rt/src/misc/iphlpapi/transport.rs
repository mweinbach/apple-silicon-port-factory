//! TCP and UDP views of guest sockets from NSI.
//! Layouts, filters and packing adapted from Wine 12.0-rc2
//! dlls/iphlpapi/iphlpapi_main.c and include/{tcpmib,udpmib,iprtrmib}.h.
//! Copyright (C) 2003, 2006 Juan Lang and 2021 Huw Davies. LGPL-2.1-or-later.

use super::*;
use crate::misc::nsi::*;
use std::cmp::Ordering;

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Basic,
    OwnerPid,
    OwnerModule,
    TcpTable2,
}

#[derive(Clone, Copy)]
struct Layout {
    tcp: bool,
    family: u16,
    view: View,
}

#[derive(Default)]
struct Endpoint {
    local: [u8; 28],
    remote: [u8; 28],
    state: u32,
    pid: u32,
    created: u64,
    flags: u32,
    module: u64,
}

impl Layout {
    fn basic_size(self) -> usize {
        match (self.tcp, self.family) {
            (true, WIN_AF_INET) => MIB_TCPROW_SIZE,
            (true, _) => 52,
            (false, WIN_AF_INET) => MIB_UDPROW_SIZE,
            (false, _) => 24,
        }
    }

    fn row_size(self) -> usize {
        let basic = self.basic_size();
        match self.view {
            View::Basic => basic,
            View::OwnerPid => basic + 4,
            View::TcpTable2 => basic + 8,
            View::OwnerModule => {
                // pid, aligned LARGE_INTEGER timestamp, optional UDP flags
                // and TCPIP_OWNING_MODULE_SIZE (16) aligned ULONGLONGs.
                align_up(basic + 4, 8) + 8 + if self.tcp { 0 } else { 8 } + 16 * 8
            }
        }
    }

    fn address_cmp(self, a: &[u8; 28], b: &[u8; 28]) -> Ordering {
        // The port bytes are already big-endian. Scope IDs are host order.
        let addr = if self.family == WIN_AF_INET {
            a[4..8].cmp(&b[4..8])
        } else {
            let scope = |s: &[u8; 28]| u32::from_ne_bytes(s[24..28].try_into().unwrap());
            a[8..24]
                .cmp(&b[8..24])
                .then_with(|| scope(a).cmp(&scope(b)))
        };
        addr.then_with(|| a[2..4].cmp(&b[2..4]))
    }

    fn write_address(self, dest: &mut [u8], addr: &[u8; 28]) -> usize {
        let len = if self.family == WIN_AF_INET {
            dest[..4].copy_from_slice(&addr[4..8]);
            4
        } else {
            dest[..20].copy_from_slice(&addr[8..28]);
            20
        };
        // Network-order USHORT in the low half of a zero-filled DWORD.
        dest[len..len + 2].copy_from_slice(&addr[2..4]);
        len + 4
    }

    fn write_row(self, dest: &mut [u8], row: &Endpoint) {
        // Only the basic TCP6 view puts State *before* the two addresses.
        let state_first = self.family == WIN_AF_INET || self.view == View::Basic;
        let mut pos = 0;
        if self.tcp && state_first {
            dest[..4].copy_from_slice(&row.state.to_ne_bytes());
            pos = 4;
        }
        pos += self.write_address(&mut dest[pos..], &row.local);
        if self.tcp {
            pos += self.write_address(&mut dest[pos..], &row.remote);
            if !state_first {
                dest[pos..pos + 4].copy_from_slice(&row.state.to_ne_bytes());
                pos += 4;
            }
        }
        if self.view == View::Basic {
            return;
        }
        dest[pos..pos + 4].copy_from_slice(&row.pid.to_ne_bytes());
        // TcpConnectionOffloadStateInHost = 0 for the local socket provider.
        if self.view != View::OwnerModule {
            return;
        }
        pos = align_up(pos + 4, 8);
        dest[pos..pos + 8].copy_from_slice(&row.created.to_ne_bytes());
        pos += 8;
        if !self.tcp {
            dest[pos..pos + 4].copy_from_slice(&row.flags.to_ne_bytes());
            pos += 8;
        }
        dest[pos..pos + 8].copy_from_slice(&row.module.to_ne_bytes());
    }

    unsafe fn publish(
        self,
        table: *mut u8,
        size: *mut u32,
        order: BOOL,
        mut rows: Vec<Endpoint>,
    ) -> u32 {
        rows.retain(|row| row.local[..2] == self.family.to_ne_bytes());
        let header = if self.view == View::OwnerModule { 8 } else { 4 };
        let stride = self.row_size();
        let Some(required) = rows
            .len()
            .checked_mul(stride)
            .and_then(|bytes| bytes.checked_add(header))
            .and_then(|bytes| u32::try_from(bytes).ok())
        else {
            return err::ERROR_NOT_ENOUGH_MEMORY;
        };
        if table.is_null() || size.read_unaligned() < required {
            size.write_unaligned(required);
            return ERROR_INSUFFICIENT_BUFFER;
        }
        if order != FALSE {
            rows.sort_by(|a, b| {
                self.address_cmp(&a.local, &b.local)
                    .then_with(|| self.address_cmp(&a.remote, &b.remote))
            });
        }
        size.write_unaligned(required);
        table.write_bytes(0, required as usize);
        table.cast::<u32>().write_unaligned(rows.len() as u32);
        for (i, row) in rows.iter().enumerate() {
            let dst = std::slice::from_raw_parts_mut(table.add(header + i * stride), stride);
            self.write_row(dst, row);
        }
        ERROR_SUCCESS
    }
}

pub(super) unsafe fn tcp(
    table: *mut u8,
    size: *mut u32,
    order: BOOL,
    family: u32,
    class: Option<u32>,
) -> u32 {
    if size.is_null() || (family != WIN_AF_INET as u32 && family != WIN_AF_INET6 as u32) {
        return ERROR_INVALID_PARAMETER;
    }
    // None is the private GetTcp(6)Table2 view. It is never accepted as
    // a public class value by GetExtendedTcpTable.
    let view = match class {
        Some(0..=2) => View::Basic,
        Some(3..=5) => View::OwnerPid,
        Some(6..=8) => View::OwnerModule,
        None => View::TcpTable2,
        _ => return ERROR_INVALID_PARAMETER,
    };
    let id = match class.unwrap_or(2) % 3 {
        0 => NSI_TCP_LISTEN_TABLE,
        1 => NSI_TCP_ESTAB_TABLE,
        _ => NSI_TCP_ALL_TABLE,
    };
    let rows = match tcp_rows(id) {
        Ok(rows) => rows,
        Err(error) => return error,
    };
    Layout {
        tcp: true,
        family: family as u16,
        view,
    }
    .publish(table, size, order, rows)
}

unsafe fn tcp_rows(id: u32) -> Result<Vec<Endpoint>, u32> {
    let mut rows = Vec::new();
    netio::snapshot(
        &NPI_MS_TCP_MODULEID,
        id,
        &mut rows,
        |key: NsiTcpConnKey, _: (), dynamic: NsiTcpConnDynamic, fixed: NsiTcpConnStatic| Endpoint {
            local: key.local,
            remote: key.remote,
            state: dynamic.state,
            pid: fixed.pid,
            created: fixed.create_time,
            module: fixed.mod_info,
            flags: 0,
        },
    )?;
    Ok(rows)
}

/// Match an IP Helper row against the same guest-only snapshot as
/// GetTcp(6)Table. A TCP state transition does not change its identity.
pub(super) unsafe fn find_connection(row: *const u8, family: u16) -> Result<NsiTcpConnKey, u32> {
    let layout = Layout {
        tcp: true,
        family,
        view: View::Basic,
    };
    let size = layout.basic_size();
    crate::misc::mswsock::storage::readable(row, size as u32)
        .map_err(|_| ERROR_INVALID_PARAMETER)?;
    let mut wanted = [0u8; 52];
    std::ptr::copy_nonoverlapping(row, wanted.as_mut_ptr(), size);
    // The high words of the port fields are unspecified on Windows.
    wanted[size - 2..size].fill(0);
    let first = 4 + (size - 4) / 2;
    wanted[first - 2..first].fill(0);
    for endpoint in tcp_rows(NSI_TCP_ALL_TABLE)? {
        if endpoint.local[..2] != family.to_ne_bytes() || matches!(endpoint.state, 1 | 2) {
            continue;
        }
        let mut encoded = [0u8; 52];
        layout.write_row(&mut encoded[..size], &endpoint);
        if encoded[4..size] == wanted[4..size] {
            return Ok(NsiTcpConnKey { local: endpoint.local, remote: endpoint.remote });
        }
    }
    Err(err::ERROR_NOT_FOUND)
}

pub(super) unsafe fn udp(
    table: *mut u8,
    size: *mut u32,
    order: BOOL,
    family: u32,
    class: u32,
) -> u32 {
    if size.is_null() || (family != WIN_AF_INET as u32 && family != WIN_AF_INET6 as u32) {
        return ERROR_INVALID_PARAMETER;
    }
    let view = match class {
        0 => View::Basic,
        1 => View::OwnerPid,
        2 => View::OwnerModule,
        _ => return ERROR_INVALID_PARAMETER,
    };
    let mut rows = Vec::new();
    let result = netio::snapshot(
        &NPI_MS_UDP_MODULEID,
        NSI_UDP_ENDPOINT_TABLE,
        &mut rows,
        |key: NsiUdpEndpointKey, _: (), _: (), fixed: NsiUdpEndpointStatic| Endpoint {
            local: key.local,
            pid: fixed.pid,
            created: fixed.create_time,
            module: fixed.mod_info,
            flags: fixed.flags,
            ..Default::default()
        },
    );
    if let Err(error) = result {
        return error;
    }
    Layout {
        tcp: false,
        family: family as u16,
        view,
    }
    .publish(table, size, order, rows)
}

pub(super) unsafe extern "win64" fn tcp_owner_pid(
    table: *mut u8,
    size: *mut u32,
    order: BOOL,
) -> u32 {
    tcp(table, size, order, WIN_AF_INET.into(), Some(5))
}

pub(super) unsafe fn owner_module(
    entry: *const u8,
    family: u16,
    class: u32,
    info: *mut u8,
    size: *mut u32,
) -> u32 {
    if entry.is_null() || size.is_null() || class != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let layout = Layout {
        tcp: true,
        family,
        view: View::OwnerModule,
    };
    let pid = entry
        .add(layout.basic_size())
        .cast::<u32>()
        .read_unaligned();
    if pid == 0 {
        return err::ERROR_NOT_FOUND;
    }
    // Only guest sockets are published. Never open arbitrary host processes
    // or substitute the host executable for an absent guest module.
    if pid != std::process::id() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(path) = crate::try_loader().and_then(|loader| loader.module_path(None)) else {
        return err::ERROR_NOT_FOUND;
    };
    write_owner_info(info, size, &path)
}

unsafe fn write_owner_info(info: *mut u8, size: *mut u32, path: &str) -> u32 {
    let Some((_, name)) = path.rsplit_once('\\') else {
        return err::ERROR_PATH_NOT_FOUND;
    };
    let name_len = name.encode_utf16().count() + 1;
    let path_len = path.encode_utf16().count() + 1;
    let Some(needed) = name_len
        .checked_add(path_len)
        .and_then(|units| units.checked_mul(2))
        .and_then(|bytes| bytes.checked_add(16))
        .and_then(|bytes| u32::try_from(bytes).ok())
    else {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    };
    if info.is_null() || size.read_unaligned() < needed {
        size.write_unaligned(needed);
        return ERROR_INSUFFICIENT_BUFFER;
    }
    let name_ptr = info.add(16).cast::<u16>();
    let path_ptr = name_ptr.add(name_len);
    info.cast::<*mut u16>().write_unaligned(name_ptr);
    info.add(8).cast::<*mut u16>().write_unaligned(path_ptr);
    write_wide_z(name_ptr, name_len, name);
    write_wide_z(path_ptr, path_len, path);
    ERROR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::read_wide_z;
    use std::ptr::{null, null_mut};

    fn fixture(family: u16, port: u16) -> Endpoint {
        let addr = |host: u8, service: u16| {
            let mut value = [0; 28];
            value[..2].copy_from_slice(&family.to_ne_bytes());
            value[2..4].copy_from_slice(&service.to_be_bytes());
            if family == WIN_AF_INET {
                value[4..8].copy_from_slice(&[192, 0, 2, host]);
            } else {
                value[8..10].copy_from_slice(&[0xfe, 0x80]);
                value[23] = host;
                value[24..].copy_from_slice(&31u32.to_ne_bytes());
            }
            value
        };
        Endpoint {
            local: addr(10, port),
            remote: addr(11, 443),
            state: 5,
            pid: 0x11223344,
            created: 0xabcdef0123456789,
            flags: 1,
            module: 0x0102030498765432,
        }
    }

    #[test]
    fn all_transport_layouts_filter_family_and_sort_network_order_ports() {
        unsafe {
            for (tcp, family, cases) in [
                (true, WIN_AF_INET, [20, 24, 160, 28]),
                (true, WIN_AF_INET6, [52, 56, 192, 60]),
                (false, WIN_AF_INET, [8, 12, 160, 0]),
                (false, WIN_AF_INET6, [24, 28, 176, 0]),
            ] {
                let other = if family == WIN_AF_INET {
                    WIN_AF_INET6
                } else {
                    WIN_AF_INET
                };
                for (view, stride) in [
                    View::Basic,
                    View::OwnerPid,
                    View::OwnerModule,
                    View::TcpTable2,
                ]
                .into_iter()
                .zip(cases)
                {
                    if stride == 0 {
                        continue;
                    }
                    let layout = Layout { tcp, family, view };
                    assert_eq!(layout.row_size(), stride);
                    let header = if view == View::OwnerModule { 8 } else { 4 };
                    let needed = header + stride * 2;
                    let mut bytes = vec![0xa5; needed + 2];
                    let table = bytes.as_mut_ptr().add(1);
                    let mut storage = [0xa5u8; 6];
                    let size = storage.as_mut_ptr().add(1).cast::<u32>();
                    let data = || {
                        vec![
                            fixture(family, 256),
                            fixture(other, 1),
                            fixture(family, 255),
                        ]
                    };
                    size.write_unaligned(needed as u32 - 1);
                    assert_eq!(
                        layout.publish(table, size, TRUE, data()),
                        ERROR_INSUFFICIENT_BUFFER
                    );
                    assert!(bytes.iter().all(|b| *b == 0xa5));
                    assert_eq!(size.read_unaligned() as usize, needed);
                    assert_eq!(layout.publish(table, size, TRUE, data()), ERROR_SUCCESS);
                    assert_eq!(table.cast::<u32>().read_unaligned(), 2);
                    for (i, port) in [255u16, 256].into_iter().enumerate() {
                        let row = table.add(header + i * stride);
                        let word = |pos: usize| row.add(pos).cast::<u32>().read_unaligned();
                        let long = |pos: usize| row.add(pos).cast::<u64>().read_unaligned();
                        let v6 = family == WIN_AF_INET6;
                        let state_first = tcp && (!v6 || view == View::Basic);
                        let start = if state_first { 4 } else { 0 };
                        if v6 {
                            assert_eq!(*row.add(start + 15), 10);
                            assert_eq!(word(start + 16), 31);
                        } else {
                            assert_eq!(word(start).to_ne_bytes(), [192, 0, 2, 10]);
                        }
                        let service = start + if v6 { 20 } else { 4 };
                        assert_eq!(word(service), port.to_be() as u32);
                        if tcp {
                            assert_eq!(word(if state_first { 0 } else { 48 }), 5);
                            assert_eq!(
                                word(service + if v6 { 24 } else { 8 }),
                                443u16.to_be() as u32
                            );
                        }
                        let pid_offset = cases[0];
                        if view != View::Basic {
                            assert_eq!(word(pid_offset), 0x11223344);
                        }
                        if view == View::TcpTable2 {
                            assert_eq!(word(pid_offset + 4), 0);
                        }
                        if view == View::OwnerModule {
                            let stamp = if tcp {
                                if v6 {
                                    56
                                } else {
                                    24
                                }
                            } else if v6 {
                                32
                            } else {
                                16
                            };
                            assert_eq!(long(stamp), 0xabcdef0123456789);
                            if !tcp {
                                assert_eq!(word(stamp + 8), 1);
                            }
                            assert_eq!(long(stride - 128), 0x0102030498765432);
                            assert_eq!(long(stride - 8), 0);
                        }
                    }
                    assert_eq!(
                        (bytes[0], bytes[needed + 1], storage[0], storage[5]),
                        (0xa5, 0xa5, 0xa5, 0xa5)
                    );
                }
            }
        }
    }

    #[test]
    fn transport_queries_validate_class_family_and_output_then_return_count() {
        unsafe {
            let mut size = 0xfeedface;
            type Extended = unsafe extern "win64" fn(*mut u8, *mut u32, BOOL, u32, u32, u32) -> u32;
            for (query, class_count) in [
                (GetExtendedTcpTable as Extended, 9),
                (GetExtendedUdpTable as Extended, 3),
            ] {
                assert_eq!(
                    query(null_mut(), null_mut(), TRUE, 2, 0, 0),
                    ERROR_INVALID_PARAMETER
                );
                for (family, class, reserved) in [
                    (0, 0, 0),
                    (65538, 0, 0),
                    (2, class_count, 0),
                    (2, u32::MAX, 0),
                    (23, 0, 1),
                ] {
                    assert_eq!(
                        query(null_mut(), &mut size, TRUE, family, class, reserved),
                        ERROR_INVALID_PARAMETER
                    );
                    assert_eq!(size, 0xfeedface);
                }
            }
            for (query, stride) in [
                (GetTcpTable as LegacyTableFn, 20),
                (GetTcp6Table as LegacyTableFn, 52),
                (GetTcpTable2 as LegacyTableFn, 28),
                (GetTcp6Table2 as LegacyTableFn, 60),
                (GetUdpTable as LegacyTableFn, 8),
                (GetUdp6Table as LegacyTableFn, 24),
            ] {
                assert_eq!(
                    query(null_mut(), &mut size, FALSE),
                    ERROR_INSUFFICIENT_BUFFER
                );
                assert!(size >= 4);
                let mut bytes = vec![0xa5; size as usize + 2];
                let table = bytes.as_mut_ptr().add(1);
                assert_eq!(query(table, &mut size, TRUE), ERROR_SUCCESS);
                assert_eq!(size, 4 + stride * table.cast::<u32>().read_unaligned());
                assert_eq!((bytes[0], bytes[size as usize + 1]), (0xa5, 0xa5));
            }
        }
    }

    #[test]
    fn guest_winsock_rows_have_the_guest_pid_without_binding_or_sending() {
        use crate::misc::ws2_32;
        type Extended = unsafe extern "win64" fn(*mut u8, *mut u32, BOOL, u32, u32, u32) -> u32;

        struct Session;
        impl Drop for Session {
            fn drop(&mut self) {
                unsafe {
                    ws2_32::WSACleanup();
                }
            }
        }
        struct Socket(usize);
        impl Drop for Socket {
            fn drop(&mut self) {
                unsafe {
                    ws2_32::closesocket(self.0);
                }
            }
        }
        unsafe {
            let mut startup = [0u8; 408];
            assert_eq!(ws2_32::WSAStartup(0x0202, startup.as_mut_ptr()), 0);
            let _session = Session;
            for (family, tcp_stride, udp_stride) in [(2, 160, 12), (23, 192, 28)] {
                for tcp in [true, false] {
                    let kind = if tcp {
                        libc::SOCK_STREAM
                    } else {
                        libc::SOCK_DGRAM
                    };
                    let s = ws2_32::socket(family, kind, 0);
                    assert_ne!(s, usize::MAX);
                    let _socket = Socket(s);
                    let (query, class, header, stride) = if tcp {
                        (GetExtendedTcpTable as Extended, 8, 8, tcp_stride)
                    } else {
                        (GetExtendedUdpTable as Extended, 1, 4, udp_stride)
                    };
                    let mut size = 0;
                    assert_eq!(
                        query(null_mut(), &mut size, TRUE, family as u32, class, 0),
                        ERROR_INSUFFICIENT_BUFFER
                    );
                    let mut buf = vec![0xa5; size as usize + 2];
                    let table = buf.as_mut_ptr().add(1);
                    assert_eq!(
                        query(table, &mut size, TRUE, family as u32, class, 0),
                        ERROR_SUCCESS
                    );
                    let count = table.cast::<u32>().read_unaligned() as usize;
                    assert!(count >= 1);
                    assert_eq!(size as usize, header + stride * count);
                    assert!((0..count).any(|i| {
                        let row = table.add(header + i * stride);
                        let off = if tcp { stride - 140 } else { stride - 4 };
                        row.add(off).cast::<u32>().read_unaligned() == std::process::id()
                            && (!tcp
                                || row
                                    .add(if family == 2 { 0 } else { 48 })
                                    .cast::<u32>()
                                    .read_unaligned()
                                    == 1)
                    }));
                    assert_eq!((buf[0], buf[size as usize + 1]), (0xa5, 0xa5));
                }
            }
        }
    }

    #[test]
    fn tcp_owner_handles_only_guest_pid_and_writes_two_utf16_strings() {
        unsafe {
            let mut size = 0;
            type Owner = unsafe extern "win64" fn(*const u8, u32, *mut u8, *mut u32) -> u32;
            for (query, pid_offset) in [
                (GetOwnerModuleFromTcpEntry as Owner, 20),
                (GetOwnerModuleFromTcp6Entry as Owner, 52),
            ] {
                let mut bytes = [0u8; 194];
                let row = bytes.as_mut_ptr().add(1);
                assert_eq!(
                    query(null(), 0, null_mut(), &mut size),
                    ERROR_INVALID_PARAMETER
                );
                assert_eq!(
                    query(row, 1, null_mut(), &mut size),
                    ERROR_INVALID_PARAMETER
                );
                assert_eq!(query(row, 0, null_mut(), &mut size), err::ERROR_NOT_FOUND);
                row.add(pid_offset).cast::<u32>().write_unaligned(u32::MAX);
                assert_eq!(
                    query(row, 0, null_mut(), &mut size),
                    ERROR_INVALID_PARAMETER
                );
                assert_eq!(size, 0);
            }
            let path = r"C:\Tools\Módulo.exe";
            let name = "Módulo.exe";
            assert_eq!(
                write_owner_info(null_mut(), &mut size, path),
                ERROR_INSUFFICIENT_BUFFER
            );
            let needed = 16 + 2 * (path.encode_utf16().count() + name.encode_utf16().count() + 2);
            assert_eq!(size as usize, needed);
            let mut bytes = vec![0xa5; needed + 2];
            let info = bytes.as_mut_ptr().add(1);
            assert_eq!(write_owner_info(info, &mut size, path), ERROR_SUCCESS);
            let module = info.cast::<*const u16>().read_unaligned();
            let full = info.add(8).cast::<*const u16>().read_unaligned();
            assert_eq!(module, info.add(16).cast::<u16>().cast_const());
            assert_eq!(full, module.add(name.encode_utf16().count() + 1));
            assert_eq!(read_wide_z(module, name.len() + 1), name);
            assert_eq!(read_wide_z(full, path.len() + 1), path);
            assert_eq!((bytes[0], bytes[needed + 1]), (0xa5, 0xa5));
        }
    }
}
