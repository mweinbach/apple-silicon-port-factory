//! Winsock service classes and instance queries for the runtime's local
//! namespace. Class registration is process-local. The public entry points
//! never install a host provider or publish external DNS records.
//!
//! Win64 layouts and error tests from Wine 12.0-rc2 include/winsock2.h,
//! dlls/ws2_32/{protocol.c,tests/protocol.c}. Copyright (C) 1993-1997 John
//! Brezak, Erik Bos, Alex Korobka, 1999 Ove Kaaven, 2001 Francois Gouget,
//! Stefan Leichter, 2004 Hans Leidekker, 2005 Marcus Meissner, 2006-2008
//! Kai Blin. LGPL-2.1-or-later.
//! Service behavior follows the Windows Sockets 2 service-class and
//! registration contracts in winsock2.h and the Microsoft Win32 reference.

use super::addrinfo::{NLA, NS_DNS, TCPIP};
use super::{
    err, SOCKET_ERROR, STARTUPS, WSAEALREADY, WSAEFAULT, WSAEINVAL, WSAEOPNOTSUPP,
    WSANOTINITIALISED, WSANO_DATA, WSATYPE_NOT_FOUND,
};
use crate::com::Guid;
use crate::misc::mswsock::catalog::{self, ClassValue, ServiceClass, NS_TCPIP_LOCAL};
use crate::misc::mswsock::storage::{self, read, readable, string, writable, Packed};
use crate::strings::{write_ansi_z, write_wide_z};
use crate::types::{err::ERROR_INVALID_PARAMETER, HANDLE};
use std::mem::{offset_of, size_of};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

mod lookup;

pub(in crate::misc) use lookup::changed;
pub(super) use lookup::cleanup;
pub use lookup::{
    WSALookupServiceBeginA, WSALookupServiceBeginW, WSALookupServiceEnd, WSALookupServiceNextA,
    WSALookupServiceNextW, WSANSPIoctl, WSASetServiceA, WSASetServiceW,
};

fn invoke(f: impl FnOnce() -> Result<(), u32>) -> i32 {
    if STARTUPS.load(Ordering::Acquire) <= 0 {
        return err(WSANOTINITIALISED, SOCKET_ERROR);
    }
    match f() {
        Ok(()) => 0,
        Err(code) => err(code, SOCKET_ERROR),
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ClassInfo {
    id: *const Guid,
    name: *const u8,
    count: u32,
    values: *const NamespaceValue,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NamespaceValue {
    name: *const u8,
    namespace: u32,
    kind: u32,
    size: u32,
    data: *const u8,
}

const _: () = assert!(size_of::<ClassInfo>() == 32 && offset_of!(ClassInfo, values) == 24);
const _: () = assert!(size_of::<NamespaceValue>() == 32 && offset_of!(NamespaceValue, data) == 24);

unsafe fn install(info: *const u8, wide: bool) -> Result<(), u32> {
    if info.is_null() {
        return Err(WSAEINVAL);
    }
    let info = read(info.cast::<ClassInfo>())?;
    if info.id.is_null() || info.name.is_null() || (info.count > 0 && info.values.is_null()) {
        return Err(WSAEINVAL);
    }
    let id = read(info.id)?;
    let name = string(info.name, wide)?;
    if id == Guid::ZERO || name.is_empty() {
        return Err(WSAEINVAL);
    }
    if crate::misc::mswsock::lookup_service_name(&id).is_some()
        || crate::misc::mswsock::lookup_service_type(&name).is_some()
    {
        return Err(WSAEALREADY);
    }
    readable(info.values, info.count)?;
    let mut values = Vec::new();
    for i in 0..info.count {
        let value = info.values.add(i as usize).read_unaligned();
        if !matches!(value.namespace, 0 | NS_TCPIP_LOCAL | NS_DNS) {
            // A namespace provider retains only the attributes that apply to it.
            continue;
        }
        let key = string(value.name, wide)?;
        if key.is_empty() {
            return Err(WSAEINVAL);
        }
        values.push(ClassValue {
            name: key,
            namespace: value.namespace,
            kind: value.kind,
            data: storage::bytes(value.data, value.size)?,
        });
    }
    if info.count != 0 && values.is_empty() {
        return Err(WSAEOPNOTSUPP);
    }
    catalog::install(ServiceClass { id, name, values })
}

pub unsafe extern "win64" fn WSAInstallServiceClassA(info: *const u8) -> i32 {
    invoke(|| install(info, false))
}

pub unsafe extern "win64" fn WSAInstallServiceClassW(info: *const u8) -> i32 {
    invoke(|| install(info, true))
}

pub unsafe extern "win64" fn WSARemoveServiceClass(id: *const Guid) -> i32 {
    invoke(|| {
        if id.is_null() {
            return Err(WSAEINVAL);
        }
        let id = read(id)?;
        if id == Guid::ZERO {
            return Err(WSAEINVAL);
        }
        catalog::remove(id)
    })
}

unsafe fn class_name(
    id: *const Guid,
    out: *mut u8,
    length: *mut u32,
    wide: bool,
) -> Result<(), u32> {
    if id.is_null() || length.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let name = crate::misc::mswsock::lookup_service_name(&read(id)?).ok_or(WSANO_DATA)?;
    let cap = read(length)? as usize;
    writable(length, 1)?;
    let len = if wide {
        name.encode_utf16().count()
    } else {
        name.len()
    };
    if out.is_null() || cap <= len {
        length.write_unaligned((len + 1) as u32);
        return Err(WSAEFAULT);
    }
    if wide {
        writable(out.cast::<u16>(), len + 1)?;
        write_wide_z(out.cast(), cap, &name);
    } else {
        writable(out, len + 1)?;
        write_ansi_z(out, cap, &name);
    }
    length.write_unaligned(len as u32);
    Ok(())
}

pub unsafe extern "win64" fn WSAGetServiceClassNameByClassIdA(
    id: *const Guid,
    name: *mut u8,
    length: *mut u32,
) -> i32 {
    invoke(|| class_name(id, name, length, false))
}

pub unsafe extern "win64" fn WSAGetServiceClassNameByClassIdW(
    id: *const Guid,
    name: *mut u16,
    length: *mut u32,
) -> i32 {
    invoke(|| class_name(id, name.cast(), length, true))
}

unsafe fn class_info(
    provider: *const Guid,
    id: *const Guid,
    length: *mut u32,
    out: *mut u8,
    wide: bool,
) -> Result<(), u32> {
    if provider.is_null() || id.is_null() || length.is_null() || out.is_null() {
        return Err(WSAEINVAL);
    }
    if read(provider)?.to_bytes() != TCPIP {
        return Err(WSAEINVAL);
    }
    let id = read(id)?;
    let class = catalog::class(id).ok_or(WSATYPE_NOT_FOUND)?;
    let mut buffer = Packed::default();
    buffer.reserve(size_of::<ClassInfo>(), 8)?;
    buffer.payload(offset_of!(ClassInfo, id), &id.to_bytes(), 4)?;
    buffer.text(offset_of!(ClassInfo, name), &class.name, wide)?;
    buffer.dword(offset_of!(ClassInfo, count), class.values.len() as u32);
    if !class.values.is_empty() {
        let start = buffer.reserve(class.values.len() * size_of::<NamespaceValue>(), 8)?;
        buffer.point(offset_of!(ClassInfo, values), start);
        for (i, value) in class.values.iter().enumerate() {
            let at = start + i * size_of::<NamespaceValue>();
            buffer.text(at + offset_of!(NamespaceValue, name), &value.name, wide)?;
            buffer.dword(at + offset_of!(NamespaceValue, namespace), value.namespace);
            buffer.dword(at + offset_of!(NamespaceValue, kind), value.kind);
            buffer.dword(
                at + offset_of!(NamespaceValue, size),
                value.data.len() as u32,
            );
            buffer.payload(at + offset_of!(NamespaceValue, data), &value.data, 8)?;
        }
    }
    buffer.publish(out, length, WSAEFAULT)
}

pub unsafe extern "win64" fn WSAGetServiceClassInfoA(
    provider: *const Guid,
    id: *const Guid,
    length: *mut u32,
    out: *mut u8,
) -> i32 {
    invoke(|| class_info(provider, id, length, out, false))
}

pub unsafe extern "win64" fn WSAGetServiceClassInfoW(
    provider: *const Guid,
    id: *const Guid,
    length: *mut u32,
    out: *mut u8,
) -> i32 {
    invoke(|| class_info(provider, id, length, out, true))
}

// The two installed providers have exactly two legal permutations. A
// lookup snapshots their priority on Begin. Changing it affects subsequent
// enumerations and lookups, never an active cursor.
static NLA_FIRST: AtomicBool = AtomicBool::new(false);

pub(super) fn nla_first() -> bool {
    NLA_FIRST.load(Ordering::Acquire)
}

fn publish_priority(first: bool) {
    super::notification::publish(|| NLA_FIRST.swap(first, Ordering::AcqRel) != first);
}

/// SDK sporder.h and Microsoft Learn WSCWriteNameSpaceOrder. Wine 12
/// has only a stub declaration. Return errors directly and follow the same
/// guest token and process-local storage model as WSCWriteProviderOrder.
pub unsafe extern "win64" fn WSCWriteNameSpaceOrder(ids: *const Guid, count: u32) -> i32 {
    static WRITER: Mutex<()> = Mutex::new(());
    if count != 2 {
        return WSAEINVAL as i32;
    }
    let Ok(pair) = read(ids.cast::<[Guid; 2]>()) else {
        return WSAEFAULT as i32;
    };
    let first = match pair.map(|id| id.to_bytes()) {
        [TCPIP, NLA] => false,
        [NLA, TCPIP] => true,
        _ => return WSAEINVAL as i32,
    };
    if !super::catalog::can_write() {
        return super::WSANO_RECOVERY as i32;
    }
    let Ok(_writer) = WRITER.try_lock() else {
        return super::WSATRY_AGAIN as i32;
    };
    publish_priority(first);
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::ws2_32::{WSACleanup, WSAStartup, WSANO_RECOVERY};
    use std::ptr::null;

    #[test]
    fn namespace_order_requires_a_permutation_and_preserves_prior_enumerations() {
        struct Restore(bool);
        impl Drop for Restore {
            fn drop(&mut self) {
                publish_priority(self.0);
                unsafe { assert_eq!(WSACleanup(), 0) };
            }
        }
        unsafe {
            let mut data = [0; 408];
            assert_eq!(WSAStartup(0x202, data.as_mut_ptr()), 0);
            let initial = nla_first();
            let _restore = Restore(initial);
            let f: unsafe extern "win64" fn(*const Guid, u32) -> i32 = WSCWriteNameSpaceOrder;
            assert_eq!(
                crate::lookup("ws2_32.dll", "WSCWriteNameSpaceOrder"),
                Some(f as *const ())
            );
            assert_eq!(crate::lookup("wsock32.dll", "WSCWriteNameSpaceOrder"), None);
            assert_eq!(f(null(), 1), WSAEINVAL as i32);
            assert_eq!(f(null(), 2), WSAEFAULT as i32);
            let mut ids = [0u8; 34];
            let p = ids.as_mut_ptr().add(1).cast::<Guid>();
            let tcp = Guid::from_bytes(TCPIP);
            let nla = Guid::from_bytes(NLA);
            p.write_unaligned(tcp);
            p.add(1).write_unaligned(tcp);
            assert_eq!(f(p, 2), WSAEINVAL as i32);
            p.add(1).write_unaligned(Guid::ZERO);
            assert_eq!(f(p, 2), WSAEINVAL as i32);
            assert_eq!(nla_first(), initial);
            let mut old = [0u8; 192];
            let mut len = old.len() as u32;
            assert_eq!(
                super::super::addrinfo::providers(&mut len, old.as_mut_ptr(), false, false),
                2
            );
            let previous = old.as_ptr().cast::<Guid>().read_unaligned();
            assert_eq!(previous, if initial { nla } else { tcp });
            p.write_unaligned(if initial { tcp } else { nla });
            p.add(1).write_unaligned(previous);
            if super::super::catalog::can_write() {
                assert_eq!(f(p, 2), 0);
            } else {
                assert_eq!(f(p, 2), WSANO_RECOVERY as i32);
                assert_eq!(nla_first(), initial);
                // Exercise publication separately from the denied guest call.
                publish_priority(!initial);
            }
            let mut new = [0u8; 192];
            len = new.len() as u32;
            assert_eq!(
                super::super::addrinfo::providers(&mut len, new.as_mut_ptr(), false, false),
                2
            );
            assert_eq!(
                new.as_ptr().cast::<Guid>().read_unaligned(),
                p.read_unaligned()
            );
            assert_eq!(old.as_ptr().cast::<Guid>().read_unaligned(), previous);
        }
    }
}
