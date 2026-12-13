//! Winsock 1.1 namespace registration and property queries. Reference ABI:
//! Wine 12.0-rc2 include/nspapi.h (Stefan Leichter, 2001) and
//! dlls/wsock32/service.c (Andrew Hughes, 2002), LGPL-2.1-or-later.
//! The in-process registry and the packed Win64 results implement the
//! SetService/GetService contracts from the Windows SDK nspapi.h reference.

use super::catalog::{self, Action, Address, ClassValue, Instance, ServiceClass, NS_TCPIP_LOCAL};
use super::storage::{self, read, readable, string, writable, Packed};
use super::*;
use std::mem::{offset_of, size_of};

const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_SERVICE_DOES_NOT_EXIST: u32 = 1060;
const ERROR_ALREADY_REGISTERED: u32 = 1242;
const ERROR_SERVICE_NOT_FOUND: u32 = 1243;
const SERVICE_FLUSH: u32 = 3;
const SERVICE_FLAG_DEFER: u32 = 1;
const SERVICE_FLAG_HARD: u32 = 2;
const PROP_COMMENT: u32 = 1;
const PROP_LOCALE: u32 = 2;
const PROP_DISPLAY_HINT: u32 = 4;
const PROP_VERSION: u32 = 8;
const PROP_START_TIME: u32 = 0x10;
const PROP_MACHINE: u32 = 0x20;
const PROP_ADDRESSES: u32 = 0x100;
const PROP_SD: u32 = 0x200;
const PROP_ALL: u32 = 0x8000_0000;

#[repr(C)]
#[derive(Clone, Copy)]
struct TypeValue {
    namespace: u32,
    kind: u32,
    size: u32,
    name: *const u8,
    value: *const u8,
}

#[repr(C)]
struct TypeInfo {
    name: *const u8,
    count: u32,
    values: [TypeValue; 1],
}

const _: () = {
    assert!(size_of::<TypeValue>() == 32 && offset_of!(TypeInfo, values) == 16);
    assert!(size_of::<ServiceInfoA>() == 80 && size_of::<ServiceInfoW>() == 80);
    assert!(size_of::<NsServiceInfoA>() == 88 && size_of::<NsServiceInfoW>() == 88);
    assert!(offset_of!(ServiceAddresses, addresses) == 8 && size_of::<ServiceAddress>() == 32);
};

pub(super) unsafe fn finish(result: Result<i32, u32>) -> i32 {
    match result {
        Ok(value) => value,
        Err(code) => {
            WSASetLastError(code as i32);
            SOCKET_ERROR
        }
    }
}

pub(super) unsafe fn get_type(name: *const u8, id: *mut Guid, wide: bool) -> Result<i32, u32> {
    if name.is_null() {
        return Err(WSAEFAULT as u32);
    }
    writable(id, 1)?;
    let value = lookup_service_type(&string(name, wide)?).ok_or(ERROR_SERVICE_DOES_NOT_EXIST)?;
    id.write_unaligned(value);
    Ok(0)
}

pub(super) unsafe fn get_name(
    id: *const Guid,
    name: *mut u8,
    len: u32,
    wide: bool,
) -> Result<i32, u32> {
    if name.is_null() {
        return Err(WSAEFAULT as u32);
    }
    let value = lookup_service_name(&read(id)?).ok_or(WSATYPE_NOT_FOUND as u32)?;
    let bytes = if wide {
        (value.encode_utf16().count() + 1) * 2
    } else {
        value.len() + 1
    };
    if (len as usize) < bytes {
        return Err(ERROR_INSUFFICIENT_BUFFER as u32);
    }
    writable(name, bytes)?;
    if wide {
        write_wide_z(name.cast(), bytes / 2, &value);
    } else {
        write_ansi_z(name, bytes, &value);
    }
    Ok(0)
}

unsafe fn install(id: Guid, blob: Blob, wide: bool) -> Result<(), u32> {
    if (blob.cb_size as usize) < offset_of!(TypeInfo, values) {
        return Err(WSAEINVAL as u32);
    }
    let data = blob.p_blob_data;
    readable(data, blob.cb_size)?;
    let name = string(data.cast::<*const u8>().read_unaligned(), wide)?;
    let count = data
        .add(offset_of!(TypeInfo, count))
        .cast::<u32>()
        .read_unaligned();
    let available = blob.cb_size as usize - offset_of!(TypeInfo, values);
    if name.is_empty() || count as usize > available / size_of::<TypeValue>() {
        return Err(WSAEINVAL as u32);
    }
    if lookup_service_type(&name).is_some() || lookup_service_name(&id).is_some() {
        return Err(ERROR_ALREADY_REGISTERED);
    }
    let values_ptr = data.add(offset_of!(TypeInfo, values)).cast::<TypeValue>();
    let mut values = Vec::new();
    for i in 0..count {
        let value = values_ptr.add(i as usize).read_unaligned();
        if !matches!(value.namespace, 0 | NS_TCPIP_LOCAL) {
            continue;
        }
        let key = string(value.name, wide)?;
        if key.is_empty() {
            return Err(WSAEINVAL as u32);
        }
        values.push(ClassValue {
            name: key,
            namespace: value.namespace,
            kind: value.kind,
            data: storage::bytes(value.value, value.size)?,
        });
    }
    if count > 0 && values.is_empty() {
        return Err(ERROR_SERVICE_NOT_FOUND);
    }
    catalog::install(ServiceClass { id, name, values }).map_err(|_| ERROR_ALREADY_REGISTERED)
}

unsafe fn addresses(id: Guid, p: *const ServiceAddresses) -> Result<Vec<Address>, u32> {
    let mut result = Vec::new();
    if p.is_null() {
        return Ok(result);
    }
    let count = read(p.cast::<u32>())?;
    if count == 0 {
        return Ok(result);
    }
    let ptr = p
        .cast::<u8>()
        .wrapping_add(offset_of!(ServiceAddresses, addresses))
        .cast::<ServiceAddress>();
    readable(ptr, count)?;
    let transports = resolver::transports(id);
    for i in 0..count {
        let addr = ptr.add(i as usize).read_unaligned();
        // The principal fields are reserved, even for RPC transports.
        if addr.dw_principal_length != 0
            || !addr.lp_principal.is_null()
            || addr.dw_address_flags & !7 != 0
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let (minimum, local) = match addr.dw_address_type {
            2 => (16, IpAddr::V4(Ipv4Addr::UNSPECIFIED)),
            23 => (28, IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED)),
            _ => return Err(WSAEAFNOSUPPORT as u32),
        };
        if !(minimum..=128).contains(&addr.dw_address_length) {
            return Err(WSAEINVAL as u32);
        }
        let remote = storage::bytes(addr.lp_address, addr.dw_address_length)?;
        if u16::from_le_bytes([remote[0], remote[1]]) as u32 != addr.dw_address_type {
            return Err(WSAEINVAL as u32);
        }
        let local = encode_win_sockaddr(local, 0);
        let port = u16::from_be_bytes([remote[2], remote[3]]);
        // A legacy address carries a family, not a transport. Use class
        // attributes when unambiguous. Leave an unknown protocol unspecified.
        let (socket_type, protocol) = match transports.as_slice() {
            [(_, ty, proto)] => (*ty, *proto),
            _ => transports
                .iter()
                .find(|(p, _, _)| *p == port)
                .map_or((0, 0), |(_, ty, proto)| (*ty, *proto)),
        };
        result.push(Address {
            local,
            remote,
            socket_type,
            protocol,
            kind: addr.dw_address_type,
            flags: addr.dw_address_flags,
        });
    }
    Ok(result)
}

pub(super) unsafe fn set(
    namespace: u32,
    operation: u32,
    flags: u32,
    p: *const ServiceInfoA,
    reserved: LPVOID,
    status: *mut u32,
    wide: bool,
) -> Result<i32, u32> {
    if !reserved.is_null()
        || flags & !(SERVICE_FLAG_DEFER | SERVICE_FLAG_HARD) != 0
        || (flags != 0 && !matches!(operation, SERVICE_REGISTER | SERVICE_DEREGISTER))
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !matches!(namespace, 0 | NS_TCPIP_LOCAL) {
        return Err(ERROR_SERVICE_NOT_FOUND);
    }
    if !status.is_null() {
        writable(status, 1)?;
    }
    if operation == SERVICE_FLUSH {
        catalog::flush(namespace)?;
    } else {
        let info = read(p)?;
        if info.lp_service_type.is_null() {
            return Err(WSAEINVAL as u32);
        }
        let id = read(info.lp_service_type)?;
        if id == Guid::ZERO {
            return Err(WSAEINVAL as u32);
        }
        match operation {
            SERVICE_ADD_TYPE => install(id, info.service_specific_info, wide)?,
            SERVICE_DELETE_TYPE => {
                catalog::remove(id).map_err(|code| {
                    if code == WSATYPE_NOT_FOUND as u32 {
                        ERROR_SERVICE_DOES_NOT_EXIST
                    } else {
                        code
                    }
                })?;
            }
            SERVICE_REGISTER | SERVICE_DEREGISTER => {
                let name = string(info.lp_service_name, wide)?;
                if name.is_empty() {
                    return Err(WSAEINVAL as u32);
                }
                let mut entry = Instance {
                    name,
                    id,
                    namespace: NS_TCPIP_LOCAL,
                    ..Instance::default()
                };
                let action = if operation == SERVICE_REGISTER {
                    entry.comment = string(info.lp_comment, wide)?;
                    entry.locale = string(info.lp_locale, wide)?;
                    entry.machine = string(info.lp_machine_name, wide)?;
                    entry.display = info.dw_display_hint;
                    entry.version = Some(info.dw_version);
                    entry.time = info.dw_time;
                    entry.addresses = addresses(id, info.lp_service_address)?;
                    let blob = info.service_specific_info;
                    if blob.cb_size != 0 {
                        entry.blob = Some(storage::bytes(blob.p_blob_data, blob.cb_size)?);
                    }
                    Action::Register
                } else {
                    // The local provider has no persistent backing store.
                    Action::Delete
                };
                catalog::legacy_update(entry, action, flags & SERVICE_FLAG_DEFER != 0)?;
            }
            _ => return Err(ERROR_INVALID_PARAMETER),
        }
    }
    if !status.is_null() {
        // There is one participating provider, so there is no partial success.
        status.write_unaligned(0);
    }
    Ok(0)
}

fn pack_addresses(buffer: &mut Packed, slot: usize, values: &[Address]) -> Result<(), u32> {
    if values.is_empty() {
        return Ok(());
    }
    let header = offset_of!(ServiceAddresses, addresses);
    let list = buffer.reserve(header + values.len() * size_of::<ServiceAddress>(), 8)?;
    buffer.point(slot, list);
    buffer.dword(list, values.len() as u32);
    for (i, addr) in values.iter().enumerate() {
        let at = list + header + i * size_of::<ServiceAddress>();
        let data = if addr.remote.is_empty() {
            &addr.local
        } else {
            &addr.remote
        };
        buffer.dword(at + offset_of!(ServiceAddress, dw_address_type), addr.kind);
        buffer.dword(
            at + offset_of!(ServiceAddress, dw_address_flags),
            addr.flags,
        );
        buffer.dword(
            at + offset_of!(ServiceAddress, dw_address_length),
            data.len() as u32,
        );
        buffer.payload(at + offset_of!(ServiceAddress, lp_address), data, 4)?;
    }
    Ok(())
}

fn pack(
    buffer: &mut Packed,
    record: usize,
    entry: &Instance,
    fields: u32,
    wide: bool,
) -> Result<(), u32> {
    buffer.dword(record, entry.namespace);
    let base = record + offset_of!(NsServiceInfoA, service_info);
    buffer.payload(
        base + offset_of!(ServiceInfoA, lp_service_type),
        &entry.id.to_bytes(),
        4,
    )?;
    buffer.text(
        base + offset_of!(ServiceInfoA, lp_service_name),
        &entry.name,
        wide,
    )?;
    for (flag, offset, text) in [
        (
            PROP_COMMENT,
            offset_of!(ServiceInfoA, lp_comment),
            &entry.comment,
        ),
        (
            PROP_LOCALE,
            offset_of!(ServiceInfoA, lp_locale),
            &entry.locale,
        ),
        (
            PROP_MACHINE,
            offset_of!(ServiceInfoA, lp_machine_name),
            &entry.machine,
        ),
    ] {
        if fields & flag != 0 && !text.is_empty() {
            buffer.text(base + offset, text, wide)?;
        }
    }
    for (flag, offset, number) in [
        (
            PROP_DISPLAY_HINT,
            offset_of!(ServiceInfoA, dw_display_hint),
            entry.display,
        ),
        (
            PROP_VERSION,
            offset_of!(ServiceInfoA, dw_version),
            entry.version.unwrap_or(0),
        ),
        (
            PROP_START_TIME,
            offset_of!(ServiceInfoA, dw_time),
            entry.time,
        ),
    ] {
        if fields & flag != 0 {
            buffer.dword(base + offset, number);
        }
    }
    if fields & PROP_ADDRESSES != 0 {
        pack_addresses(
            buffer,
            base + offset_of!(ServiceInfoA, lp_service_address),
            &entry.addresses,
        )?;
    }
    if fields & PROP_SD != 0 {
        if let Some(blob) = &entry.blob {
            let at = base + offset_of!(ServiceInfoA, service_specific_info);
            buffer.dword(at + offset_of!(Blob, cb_size), blob.len() as u32);
            buffer.payload(at + offset_of!(Blob, p_blob_data), blob, 8)?;
        }
    }
    Ok(())
}

pub(super) unsafe fn get(
    namespace: u32,
    id: *const Guid,
    name: *const u8,
    properties: u32,
    out: *mut u8,
    len: *mut u32,
    reserved: LPVOID,
    wide: bool,
) -> Result<i32, u32> {
    if !reserved.is_null() || properties & !(PROP_ALL | 0x33f) != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    writable(len, 1)?;
    let id = read(id)?;
    let entries = catalog::snapshot(namespace, Some(id), &string(name, wide)?, "");
    if entries.is_empty() {
        WSASetLastError(ERROR_SERVICE_NOT_FOUND as i32);
        return Ok(0);
    }
    // Keep returning the full record for the established zero-mask callers.
    let fields = if properties == 0 || properties & PROP_ALL != 0 {
        u32::MAX
    } else {
        properties
    };
    let mut buffer = Packed::default();
    let stride = size_of::<NsServiceInfoA>();
    buffer.reserve(entries.len() * stride, 8)?;
    for (i, entry) in entries.iter().enumerate() {
        pack(&mut buffer, i * stride, entry, fields, wide)?;
    }
    buffer.publish(out, len, ERROR_INSUFFICIENT_BUFFER as u32)?;
    Ok(entries.len() as i32)
}

#[cfg(test)]
mod tests;
