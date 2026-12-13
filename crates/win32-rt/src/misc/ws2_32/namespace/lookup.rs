//! Process-local service registration and snapshot enumeration. Query state
//! owns references to immutable catalog entries. No caller pointer is retained.

use super::*;
use crate::handles::HandleTable;
use crate::misc::mswsock::catalog::{Action, Address, Instance};
use crate::misc::mswsock::{self, Blob, CsAddrInfo, SocketAddress};
use crate::misc::ws2_32::addrinfo::NS_NLA;
use std::sync::Arc;

mod location;
mod notify;
pub(in crate::misc) use notify::changed;
pub use notify::WSANSPIoctl;

const WSA_INVALID_HANDLE: u32 = 6;
const WSASERVICE_NOT_FOUND: u32 = 10108;
const WSA_E_NO_MORE: u32 = 10110;

const SERVICE_MULTIPLE: u32 = 1;
const LUP_CONTAINERS: u32 = 2;
const LUP_NOCONTAINERS: u32 = 4;
const LUP_RETURN_NAME: u32 = 0x10;
const LUP_RETURN_TYPE: u32 = 0x20;
const LUP_RETURN_VERSION: u32 = 0x40;
const LUP_RETURN_COMMENT: u32 = 0x80;
const LUP_RETURN_ADDR: u32 = 0x100;
const LUP_RETURN_BLOB: u32 = 0x200;
const LUP_RETURN_ALL: u32 = 0xff0;
const LUP_FLUSHPREVIOUS: u32 = 0x2000;

#[derive(Clone, Copy)]
#[repr(C)]
struct Query {
    size: u32,
    name: *const u8,
    id: *const Guid,
    version: *const [u32; 2],
    comment: *const u8,
    namespace: u32,
    provider: *const Guid,
    context: *const u8,
    protocol_count: u32,
    protocols: *const [i32; 2],
    query: *const u8,
    count: u32,
    addresses: *const CsAddrInfo,
    flags: u32,
    blob: *const Blob,
}

const _: () = {
    assert!(size_of::<Query>() == 120);
    assert!(offset_of!(Query, namespace) == 40);
    assert!(offset_of!(Query, protocols) == 72);
    assert!(offset_of!(Query, addresses) == 96);
    assert!(offset_of!(Query, blob) == 112);
};

unsafe fn input(p: *const u8) -> Result<Query, u32> {
    if read(p.cast::<u32>())? != size_of::<Query>() as u32 {
        return Err(WSAEINVAL);
    }
    let q = read(p.cast::<Query>())?;
    if !q.provider.is_null() && !matches!(read(q.provider)?.to_bytes(), TCPIP | NLA) {
        return Err(WSAEINVAL);
    }
    Ok(q)
}

unsafe fn sockaddr(addr: SocketAddress) -> Result<Vec<u8>, u32> {
    if addr.i_sockaddr_length == 0 {
        return Ok(Vec::new());
    }
    if !(2..=128).contains(&addr.i_sockaddr_length) {
        return Err(WSAEINVAL);
    }
    let family = read(addr.lp_sockaddr.cast::<u16>())?;
    let min = match family {
        2 => 16,
        23 => 28,
        _ => return Err(super::super::WSAEAFNOSUPPORT),
    };
    if addr.i_sockaddr_length < min {
        return Err(WSAEINVAL);
    }
    storage::bytes(addr.lp_sockaddr, addr.i_sockaddr_length as u32)
}

unsafe fn addresses(q: &Query) -> Result<Vec<Address>, u32> {
    readable(q.addresses, q.count)?;
    let mut result = Vec::new();
    for i in 0..q.count {
        let pair = q.addresses.add(i as usize).read_unaligned();
        let local = sockaddr(pair.local_addr)?;
        let remote = sockaddr(pair.remote_addr)?;
        if local.is_empty() && remote.is_empty() {
            return Err(WSAEINVAL);
        }
        if !local.is_empty() && !remote.is_empty() && local[..2] != remote[..2] {
            return Err(WSAEINVAL);
        }
        let family = if remote.is_empty() { &local } else { &remote };
        let kind = u16::from_le_bytes([family[0], family[1]]) as u32;
        let address = Address {
            local,
            remote,
            kind,
            protocol: pair.i_protocol,
            socket_type: pair.i_socket_type,
            ..Address::default()
        };
        if !result.contains(&address) {
            result.push(address);
        }
    }
    Ok(result)
}

unsafe fn set(p: *const u8, operation: i32, flags: u32, wide: bool) -> Result<(), u32> {
    let action = match operation {
        0 => Action::Register,
        1 => Action::Deregister,
        2 => Action::Delete,
        _ => return Err(WSAEINVAL),
    };
    if flags & !SERVICE_MULTIPLE != 0 {
        return Err(WSAEINVAL);
    }
    let q = input(p)?;
    // For WSASetService a provider GUID takes precedence over dwNameSpace.
    if (q.provider.is_null() && !matches!(q.namespace, 0 | NS_TCPIP_LOCAL))
        || (!q.provider.is_null() && read(q.provider)?.to_bytes() == NLA)
    {
        // Local catalog registration must never imply publication to DNS.
        return Err(WSAEOPNOTSUPP);
    }
    let multiple = flags & SERVICE_MULTIPLE != 0;
    if q.id.is_null() || (multiple && q.count == 0) {
        return Err(WSAEINVAL);
    }
    let id = read(q.id)?;
    if id == location::CLASS {
        return Err(WSAEOPNOTSUPP);
    }
    let name = string(q.name, wide)?;
    if id == Guid::ZERO || name.is_empty() {
        return Err(WSAEINVAL);
    }
    let mut entry = Instance {
        namespace: NS_TCPIP_LOCAL,
        id,
        name,
        context: string(q.context, wide)?,
        ..Instance::default()
    };
    if action == Action::Register || multiple {
        entry.addresses = addresses(&q)?;
    }
    if action == Action::Register {
        entry.comment = string(q.comment, wide)?;
        if !q.version.is_null() {
            entry.version = Some(read(q.version)?[0]);
        }
        if !q.blob.is_null() {
            let blob = read(q.blob)?;
            entry.blob = Some(storage::bytes(blob.p_blob_data, blob.cb_size)?);
        }
    }
    catalog::update(entry, action, multiple)
}

pub unsafe extern "win64" fn WSASetServiceA(p: *const u8, operation: i32, flags: u32) -> i32 {
    invoke(|| set(p, operation, flags, false))
}

pub unsafe extern "win64" fn WSASetServiceW(p: *const u8, operation: i32, flags: u32) -> i32 {
    invoke(|| set(p, operation, flags, true))
}

type Row = (Arc<Instance>, u32);

struct Cursor {
    changes: notify::Changes,
    entries: Vec<Row>,
    delimited: bool,
    index: usize,
    flags: u32,
    short: bool,
}

static QUERIES: HandleTable<Cursor> = HandleTable::new(0x4e53_0001, 4);

pub(in crate::misc::ws2_32) fn cleanup() {
    for handle in QUERIES.keys() {
        if let Some(cursor) = QUERIES.remove(handle) {
            cursor.changes.cancel(false);
        }
    }
}

unsafe fn restrictions(q: &Query, wide: bool) -> Result<Vec<Arc<Instance>>, u32> {
    if !matches!(q.namespace, 0 | NS_TCPIP_LOCAL | NS_DNS) {
        return Err(WSASERVICE_NOT_FOUND);
    }
    if !q.query.is_null() && !string(q.query, wide)?.is_empty() {
        return Err(WSAEOPNOTSUPP);
    }
    let id = if q.id.is_null() {
        None
    } else {
        Some(read(q.id)?)
    };
    let name = string(q.name, wide)?;
    let context = string(q.context, wide)?;
    let mut entries = catalog::snapshot(q.namespace, id, &name, &context);
    if entries.is_empty() && context.is_empty() && !name.is_empty() {
        if let Some(record) = mswsock::numeric_service(q.namespace, id, &name) {
            entries.push(Arc::new(record));
        }
    }
    if entries.is_empty() && (!name.is_empty() || id.is_some() || !context.is_empty()) {
        return Err(WSASERVICE_NOT_FOUND);
    }
    let found = !entries.is_empty();
    if !q.version.is_null() {
        let [wanted, comparison] = read(q.version)?;
        if comparison > 1 {
            return Err(WSAEINVAL);
        }
        entries.retain(|s| {
            s.version
                .is_some_and(|v| v == wanted || (comparison == 1 && v > wanted))
        });
    }
    if q.protocol_count != 0 {
        readable(q.protocols, q.protocol_count)?;
        let protocols: Vec<_> = (0..q.protocol_count)
            .map(|i| q.protocols.add(i as usize).read_unaligned())
            .collect();
        entries.retain_mut(|s| {
            Arc::make_mut(s).addresses.retain(|a| {
                protocols.iter().any(|&[family, protocol]| {
                    (family == 0 || family == a.kind as i32)
                        && (protocol == 0 || protocol == a.protocol)
                })
            });
            !s.addresses.is_empty()
        });
    }
    if found && entries.is_empty() {
        return Err(WSANO_DATA);
    }
    Ok(entries)
}

unsafe fn begin(p: *const u8, flags: u32, out: *mut HANDLE, wide: bool) -> Result<(), u32> {
    writable(out, 1)?;
    let q = input(p)?;
    if flags & !0x3fff != 0 {
        return Err(WSAEOPNOTSUPP);
    }
    if flags & LUP_CONTAINERS != 0 {
        return Err(if flags & LUP_NOCONTAINERS != 0 {
            WSAEINVAL
        } else {
            WSANO_DATA
        });
    }
    // LUP_NEAREST orders by distance. All records in this process-local
    // namespace have equal distance, so preserve their registration order.
    // Capture the revision first so a racing update cannot be missed.
    let locations = location::Locations::begin(&q, wide)?;
    let changes = notify::Changes::begin(q.namespace, locations);
    let mut entries = Vec::new();
    if !changes.locations.as_ref().is_some_and(|nla| nla.exclusive) {
        match restrictions(&q, wide) {
            Ok(records) => entries.extend(records.into_iter().map(|s| (s, 0))),
            Err(WSANO_DATA) if changes.locations.is_some() => (),
            Err(code) => return Err(code),
        }
    }
    if let Some(nla) = &changes.locations {
        let local_count = entries.len();
        entries.extend(nla.entries());
        if nla_first() {
            entries.rotate_left(local_count);
        }
    }
    let handle = QUERIES.insert(Cursor {
        changes,
        entries,
        delimited: false,
        index: 0,
        flags,
        short: false,
    });
    if STARTUPS.load(Ordering::Acquire) <= 0 {
        QUERIES.remove(handle);
        return Err(WSANOTINITIALISED);
    }
    out.write_unaligned(handle as HANDLE);
    Ok(())
}

pub unsafe extern "win64" fn WSALookupServiceBeginA(
    p: *const u8,
    flags: u32,
    out: *mut HANDLE,
) -> i32 {
    invoke(|| begin(p, flags, out, false))
}

pub unsafe extern "win64" fn WSALookupServiceBeginW(
    p: *const u8,
    flags: u32,
    out: *mut HANDLE,
) -> i32 {
    invoke(|| begin(p, flags, out, true))
}

fn result(s: &Instance, output_flags: u32, flags: u32, wide: bool) -> Result<Packed, u32> {
    let mut buffer = Packed::default();
    buffer.reserve(size_of::<Query>(), 8)?;
    buffer.dword(offset_of!(Query, size), size_of::<Query>() as u32);
    buffer.dword(offset_of!(Query, namespace), s.namespace);
    buffer.dword(offset_of!(Query, flags), output_flags);
    let provider = if s.namespace == NS_NLA { &NLA } else { &TCPIP };
    buffer.payload(offset_of!(Query, provider), provider, 4)?;
    if !s.context.is_empty() {
        buffer.text(offset_of!(Query, context), &s.context, wide)?;
    }
    if flags & LUP_RETURN_NAME != 0 {
        buffer.text(offset_of!(Query, name), &s.name, wide)?;
    }
    if flags & LUP_RETURN_TYPE != 0 {
        buffer.payload(offset_of!(Query, id), &s.id.to_bytes(), 4)?;
    }
    if flags & LUP_RETURN_VERSION != 0 {
        if let Some(version) = s.version {
            let at = buffer.reserve(8, 4)?;
            buffer.point(offset_of!(Query, version), at);
            buffer.dword(at, version);
        }
    }
    if flags & LUP_RETURN_COMMENT != 0 && !s.comment.is_empty() {
        buffer.text(offset_of!(Query, comment), &s.comment, wide)?;
    }
    if flags & LUP_RETURN_ADDR != 0 && !s.addresses.is_empty() {
        buffer.dword(offset_of!(Query, count), s.addresses.len() as u32);
        let at = mswsock::pack_addresses(&mut buffer, &s.addresses)?;
        buffer.point(offset_of!(Query, addresses), at);
    }
    if flags & LUP_RETURN_BLOB != 0 {
        if let Some(blob) = &s.blob {
            let at = buffer.reserve(size_of::<Blob>(), 8)?;
            buffer.point(offset_of!(Query, blob), at);
            buffer.dword(at + offset_of!(Blob, cb_size), blob.len() as u32);
            buffer.payload(at + offset_of!(Blob, p_blob_data), blob, 8)?;
        }
    }
    Ok(buffer)
}

unsafe fn next(
    handle: HANDLE,
    flags: u32,
    len: *mut u32,
    out: *mut u8,
    wide: bool,
) -> Result<(), u32> {
    QUERIES
        .with_mut(handle as usize, |cursor| {
            if flags & !0x3fff != 0 {
                return Err(WSAEOPNOTSUPP);
            }
            if flags & LUP_CONTAINERS != 0 {
                return Err(WSANO_DATA);
            }
            if cursor.short && flags & LUP_FLUSHPREVIOUS != 0 {
                cursor.index += 1;
                cursor.short = false;
            }
            if cursor.index == cursor.entries.len() {
                // NLA reuses the cursor after an end-of-set result.
                if !cursor.delimited {
                    cursor.delimited = true;
                    return Err(WSA_E_NO_MORE);
                }
                let batch = cursor.changes.next_locations()?;
                if batch.is_empty() {
                    return Err(WSA_E_NO_MORE);
                }
                cursor.entries = batch;
                cursor.index = 0;
                cursor.delimited = false;
            }
            let (entry, output_flags) = cursor.entries.get(cursor.index).ok_or(WSA_E_NO_MORE)?;
            let mask = if flags & LUP_RETURN_ALL == 0 {
                cursor.flags
            } else {
                cursor.flags & flags
            };
            let buffer = result(entry, *output_flags, mask, wide)?;
            let available = read(len)? as usize;
            writable(len, 1)?;
            cursor.short = out.is_null() || available < buffer.len();
            buffer.publish(out, len, WSAEFAULT)?;
            cursor.index += 1;
            cursor.short = false;
            Ok(())
        })
        .ok_or(WSA_INVALID_HANDLE)?
}

pub unsafe extern "win64" fn WSALookupServiceNextA(
    handle: HANDLE,
    flags: u32,
    len: *mut u32,
    out: *mut u8,
) -> i32 {
    invoke(|| next(handle, flags, len, out, false))
}

pub unsafe extern "win64" fn WSALookupServiceNextW(
    handle: HANDLE,
    flags: u32,
    len: *mut u32,
    out: *mut u8,
) -> i32 {
    invoke(|| next(handle, flags, len, out, true))
}

pub unsafe extern "win64" fn WSALookupServiceEnd(handle: HANDLE) -> i32 {
    invoke(|| {
        QUERIES
            .remove(handle as usize)
            .map(|cursor| cursor.changes.cancel(true))
            .ok_or(WSA_INVALID_HANDLE)
    })
}

#[cfg(test)]
mod tests;
