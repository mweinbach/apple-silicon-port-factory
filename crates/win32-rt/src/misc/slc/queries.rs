//! Read-only queries for the runtime's existing Windows desktop profile.
//! The ID relations and LocalAlloc ownership follow the Windows SDK
//! slpublic.h (SLGetSLIDList and SLGet*Information). There is no local
//! license database, activation service or product key inventory.

use super::{
    PolicyValue, LMEM_ZEROINIT, SL_DATA_BINARY, SL_DATA_DWORD, SL_DATA_MULTI_SZ, SL_DATA_SZ,
    SL_E_VALUE_NOT_FOUND, WINDOWS_DESKTOP_SKU_ID,
};
use crate::kernel32::memory::{inaccessible, LocalAlloc};
use crate::strings::{read_wide_units_z, to_wide_z};
use crate::types::*;
use std::mem::size_of;
use std::ptr::null_mut;

const SL_ID_APPLICATION: u32 = 0;
const SL_ID_PRODUCT_SKU: u32 = 1;
const SL_ID_LAST: u32 = 8;
pub(super) const SL_E_NOT_SUPPORTED: HRESULT = 0xc004_f016u32 as i32;

// Windows platform application ID shared by desktop product SKUs.
pub(super) const WINDOWS_APPLICATION_ID: GUID = GUID {
    data1: 0x55c9_2734,
    data2: 0xd682,
    data3: 0x4d71,
    data4: [0x98, 0x3e, 0xd6, 0xec, 0x3f, 0x16, 0x05, 0x9f],
};

pub(super) type Id = (u32, u16, u16, [u8; 8]);
pub(super) const fn key(id: GUID) -> Id {
    (id.data1, id.data2, id.data3, id.data4)
}

pub(super) unsafe fn read_id(ptr: *const GUID) -> Option<Id> {
    if ptr.is_null() || inaccessible(ptr as usize, size_of::<GUID>(), false).is_some() {
        return None;
    }
    Some(key(ptr.read_unaligned()))
}

pub(super) unsafe fn name(ptr: LPCWSTR) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // A WCHAR can straddle a guard page. Only the accessible prefix
    // through the terminator is required.
    let start = ptr as usize;
    const CAP: usize = 32_768;
    let limit =
        inaccessible(start, CAP * 2, false).map_or(CAP, |stop| stop.saturating_sub(start) / 2);
    let units = read_wide_units_z(ptr, limit);
    if units.len() == limit {
        return None;
    }
    String::from_utf16(&units).ok()
}

pub(super) fn outputs(fields: &[(usize, usize)]) -> bool {
    fields.iter().enumerate().all(|(i, &(at, size))| {
        at != 0
            && inaccessible(at, size, true).is_none()
            && fields[..i]
                .iter()
                .all(|&(other, len)| other + len <= at || at + size <= other)
    })
}

pub(in crate::misc) fn valid(session: HANDLE) -> bool {
    !session.is_null()
        && super::slc_handles()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&(session as usize))
}

#[derive(Clone, Copy)]
pub(super) struct Output {
    pub(super) kind: *mut u32,
    pub(super) bytes: *mut u32,
    pub(super) value: *mut *mut u8,
}

impl Output {
    pub(super) fn valid(self) -> bool {
        let fields = [
            (self.bytes as usize, 4),
            (self.value as usize, size_of::<*mut u8>()),
            (self.kind as usize, 4),
        ];
        outputs(&fields[..if self.kind.is_null() { 2 } else { 3 }])
    }

    // All outputs are validated together before allocating or writing.
    pub(super) unsafe fn write(self, data: PolicyValue) -> HRESULT {
        let (kind, bytes): (u32, Vec<u8>) = match data {
            PolicyValue::Dword(v) => (SL_DATA_DWORD, v.to_le_bytes().to_vec()),
            PolicyValue::Sz(s) => (
                SL_DATA_SZ,
                to_wide_z(s)
                    .into_iter()
                    .flat_map(u16::to_le_bytes)
                    .collect(),
            ),
            PolicyValue::Binary(b) => (SL_DATA_BINARY, b.to_vec()),
            PolicyValue::EmptyMultiSz => (SL_DATA_MULTI_SZ, vec![0; 4]),
        };
        let mem = LocalAlloc(LMEM_ZEROINIT, bytes.len()).cast::<u8>();
        if mem.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), mem, bytes.len());
        if !self.kind.is_null() {
            self.kind.write_unaligned(kind);
        }
        self.bytes.write_unaligned(bytes.len() as u32);
        self.value.write_unaligned(mem);
        S_OK
    }
}

pub unsafe extern "win64" fn SLGetSLIDList(
    session: HANDLE,
    query: u32,
    id: *const GUID,
    requested: u32,
    count: *mut u32,
    ids: *mut *mut GUID,
) -> HRESULT {
    if !valid(session)
        || query >= SL_ID_LAST
        || requested >= SL_ID_LAST
        || !outputs(&[(count as usize, 4), (ids as usize, size_of::<*mut GUID>())])
    {
        return E_INVALIDARG;
    }
    let input = if id.is_null() {
        None
    } else {
        let Some(id) = read_id(id) else {
            return E_INVALIDARG;
        };
        Some(id)
    };
    let app = WINDOWS_APPLICATION_ID;
    let sku = WINDOWS_DESKTOP_SKU_ID;
    let item = match (query, input, requested) {
        (SL_ID_APPLICATION, None, SL_ID_APPLICATION) => Some(app),
        (SL_ID_PRODUCT_SKU, None, SL_ID_PRODUCT_SKU) => Some(sku),
        (SL_ID_APPLICATION, Some(id), SL_ID_PRODUCT_SKU) => (id == key(app)).then_some(sku),
        (SL_ID_PRODUCT_SKU, Some(id), SL_ID_APPLICATION) => (id == key(sku)).then_some(app),
        _ => return SL_E_NOT_SUPPORTED,
    };
    let Some(item) = item else {
        // The SDK explicitly specifies a zero count for a missing relation.
        count.write_unaligned(0);
        ids.write_unaligned(null_mut());
        return SL_E_VALUE_NOT_FOUND;
    };
    let value = LocalAlloc(LMEM_ZEROINIT, size_of::<GUID>()).cast::<GUID>();
    if value.is_null() {
        return E_OUTOFMEMORY;
    }
    value.write_unaligned(item);
    count.write_unaligned(1);
    ids.write_unaligned(value);
    S_OK
}

enum Scope {
    Application(*const GUID),
    Product(*const GUID),
    Service,
}

unsafe fn information(session: HANDLE, scope: Scope, property: LPCWSTR, output: Output) -> HRESULT {
    if !valid(session) || !output.valid() {
        return E_INVALIDARG;
    }
    let Some(property) = name(property) else {
        return E_INVALIDARG;
    };
    let property = property.to_ascii_lowercase();
    let value = match scope {
        Scope::Application(id) => {
            let Some(id) = read_id(id) else {
                return E_INVALIDARG;
            };
            // This process-local provider does not host a KMS server.
            if id != key(WINDOWS_APPLICATION_ID) || property != "iskeymanagementservice" {
                return SL_E_VALUE_NOT_FOUND;
            }
            PolicyValue::Dword(0)
        }
        Scope::Product(id) => {
            let Some(id) = read_id(id) else {
                return E_INVALIDARG;
            };
            if id != key(WINDOWS_DESKTOP_SKU_ID) {
                return SL_E_VALUE_NOT_FOUND;
            }
            match property.as_str() {
                "name" => PolicyValue::Sz("Windows(R), Professional edition"),
                "author" => PolicyValue::Sz("Microsoft Corporation"),
                // Description includes a channel on Windows. This profile
                // has no distribution channel, so it cannot supply one.
                _ => return SL_E_VALUE_NOT_FOUND,
            }
        }
        Scope::Service => {
            if property != "activeplugins" {
                return SL_E_VALUE_NOT_FOUND;
            }
            // No SPP plug-ins are loaded by this provider. An empty list
            // still requires the double WCHAR terminator.
            PolicyValue::EmptyMultiSz
        }
    };
    output.write(value)
}

pub unsafe extern "win64" fn SLGetServiceInformation(
    session: HANDLE,
    property: LPCWSTR,
    kind: *mut u32,
    bytes: *mut u32,
    value: *mut *mut u8,
) -> HRESULT {
    information(
        session,
        Scope::Service,
        property,
        Output { kind, bytes, value },
    )
}

pub unsafe extern "win64" fn SLGetApplicationInformation(
    session: HANDLE,
    app: *const GUID,
    property: LPCWSTR,
    kind: *mut u32,
    bytes: *mut u32,
    value: *mut *mut u8,
) -> HRESULT {
    information(
        session,
        Scope::Application(app),
        property,
        Output { kind, bytes, value },
    )
}

pub unsafe extern "win64" fn SLGetProductSkuInformation(
    session: HANDLE,
    sku: *const GUID,
    property: LPCWSTR,
    kind: *mut u32,
    bytes: *mut u32,
    value: *mut *mut u8,
) -> HRESULT {
    information(
        session,
        Scope::Product(sku),
        property,
        Output { kind, bytes, value },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::LocalFree;
    use crate::misc::{slc, sppc};
    use std::ptr::null;

    #[test]
    fn identity_enumeration_roundtrips_across_dll_sessions_and_odd_buffers() {
        unsafe {
            let mut session = null_mut();
            assert_eq!(slc::SLOpen(&mut session), S_OK);
            let mut raw = [0xabu8; 32];
            let count = raw.as_mut_ptr().add(1).cast::<u32>();
            let ids = raw.as_mut_ptr().add(7).cast::<*mut GUID>();
            let odd = raw.as_mut_ptr().add(15).cast::<GUID>();
            for (query, input, output, expected) in [
                (0, None, 0, WINDOWS_APPLICATION_ID),
                (1, None, 1, WINDOWS_DESKTOP_SKU_ID),
                (0, Some(WINDOWS_APPLICATION_ID), 1, WINDOWS_DESKTOP_SKU_ID),
                (1, Some(WINDOWS_DESKTOP_SKU_ID), 0, WINDOWS_APPLICATION_ID),
            ] {
                let ptr = if let Some(input) = input {
                    odd.write_unaligned(input);
                    odd.cast_const()
                } else {
                    null()
                };
                assert_eq!(
                    sppc::SLGetSLIDList(session, query, ptr, output, count, ids),
                    S_OK
                );
                assert_eq!(count.read_unaligned(), 1);
                let item = ids.read_unaligned();
                assert_eq!(read_id(item), Some(key(expected)));
                assert!(LocalFree(item.cast()).is_null());
            }
            assert_eq!((raw[0], raw[5], raw[31]), (0xab, 0xab, 0xab));
            let saved = raw;
            assert_eq!(
                SLGetSLIDList(session, 0, null(), 1, count, ids),
                SL_E_NOT_SUPPORTED
            );
            assert_eq!(
                SLGetSLIDList(session, 8, null(), 1, count, ids),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetSLIDList(session, 0, null(), 0, count, count.cast()),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetSLIDList(session, 0, null(), 0, null_mut(), ids),
                E_INVALIDARG
            );
            assert_eq!(raw, saved);
            assert_eq!(
                SLGetSLIDList(session, 0, &WINDOWS_DESKTOP_SKU_ID, 1, count, ids),
                SL_E_VALUE_NOT_FOUND
            );
            assert_eq!(count.read_unaligned(), 0);
            assert!(ids.read_unaligned().is_null());
            assert_eq!(sppc::SLClose(session), S_OK);
            assert_eq!(
                SLGetSLIDList(session, 1, null(), 1, count, ids),
                E_INVALIDARG
            );
        }
    }

    #[test]
    fn properties_are_typed_owned_local_memory_and_reject_unsupported_data() {
        unsafe {
            let mut session = null_mut();
            assert_eq!(sppc::SLOpen(&mut session), S_OK);
            let mut out = [0x77u8; 22];
            let kind = out.as_mut_ptr().add(1).cast::<u32>();
            let bytes = out.as_mut_ptr().add(5).cast::<u32>();
            let value = out.as_mut_ptr().add(9).cast::<*mut u8>();
            let sku = &WINDOWS_DESKTOP_SKU_ID;
            let app = &WINDOWS_APPLICATION_ID;
            for (property, expected) in [
                ("Name", "Windows(R), Professional edition"),
                ("Author", "Microsoft Corporation"),
            ] {
                assert_eq!(
                    SLGetProductSkuInformation(
                        session,
                        sku,
                        to_wide_z(property).as_ptr(),
                        kind,
                        bytes,
                        value
                    ),
                    S_OK
                );
                assert_eq!(kind.read_unaligned(), SL_DATA_SZ);
                let actual = value.read_unaligned();
                assert_eq!(name(actual.cast()).as_deref(), Some(expected));
                assert_eq!(bytes.read_unaligned(), 2 * to_wide_z(expected).len() as u32);
                assert!(LocalFree(actual.cast()).is_null());
            }
            assert_eq!(
                SLGetApplicationInformation(
                    session,
                    app,
                    to_wide_z("IsKeyManagementService").as_ptr(),
                    kind,
                    bytes,
                    value
                ),
                S_OK
            );
            assert_eq!(
                (kind.read_unaligned(), bytes.read_unaligned()),
                (SL_DATA_DWORD, 4)
            );
            assert_eq!(value.read_unaligned().cast::<u32>().read_unaligned(), 0);
            assert!(LocalFree(value.read_unaligned().cast()).is_null());
            let plugins = to_wide_z("ActivePlugins");
            for t in [kind, null_mut()] {
                assert_eq!(
                    SLGetServiceInformation(session, plugins.as_ptr(), t, bytes, value),
                    S_OK
                );
                assert_eq!(
                    (kind.read_unaligned(), bytes.read_unaligned()),
                    (SL_DATA_MULTI_SZ, 4)
                );
                assert_eq!(value.read_unaligned().cast::<u32>().read_unaligned(), 0);
                assert!(LocalFree(value.read_unaligned().cast()).is_null());
            }
            assert_eq!((out[0], out[17]), (0x77, 0x77));
            let before = out;
            assert_eq!(
                SLGetProductSkuInformation(
                    session,
                    app,
                    to_wide_z("Name").as_ptr(),
                    kind,
                    bytes,
                    value
                ),
                SL_E_VALUE_NOT_FOUND
            );
            assert_eq!(
                SLGetProductSkuInformation(
                    session,
                    sku,
                    to_wide_z("Channel").as_ptr(),
                    kind,
                    bytes,
                    value
                ),
                SL_E_VALUE_NOT_FOUND
            );
            assert_eq!(
                SLGetServiceInformation(session, plugins.as_ptr(), bytes, bytes, value),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetServiceInformation(session, 1usize as LPCWSTR, kind, bytes, value),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetServiceInformation(session, [0xd800, 0].as_ptr(), kind, bytes, value),
                E_INVALIDARG
            );
            assert_eq!(slc::SLClose(session), S_OK);
            assert_eq!(
                SLGetServiceInformation(session, plugins.as_ptr(), kind, bytes, value),
                E_INVALIDARG
            );
            assert_eq!(out, before);
        }
    }
}
