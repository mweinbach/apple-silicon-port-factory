//! Additional guest-local `sppc.dll` licensing metadata and product-key
//! inventory query helpers (`SLGetGenuineInformation`,
//! `SLSetGenuineInformation`, `SLGetInstalledProductKeyIds`).
//!
//! ABI evidence (all verified statically from local Windows SDK metadata,
//! MinGW headers, Windows SDK import libraries, and Wine 12 specs):
//! - `windows-sys` (`Windows.Win32.Security.Authentication.Identity`):
//!   - `SLGetGenuineInformation(*const GUID, PCWSTR, *mut SLDATATYPE, *mut u32, *mut *mut u8) -> HRESULT`
//!   - `SLSetGenuineInformation(*const GUID, PCWSTR, SLDATATYPE, u32, *const u8) -> HRESULT`
//!   - `SLGetInstalledProductKeyIds(HSLC, *const GUID, *mut u32, *mut *mut GUID) -> HRESULT`
//! - MinGW `slpublic.h`: matching 5-parameter `SLGetGenuineInformation` and
//!   `SLSetGenuineInformation` prototypes and `SLDATATYPE` enum values.
//! - Windows SDK `libwinapi_slc.a` stdcall arities:
//!   `_SLGetGenuineInformation@20`, `_SLSetGenuineInformation@20`,
//!   `_SLGetInstalledProductKeyIds@16`.
//! - Wine 12 `dlls/sppc/sppc.spec`: all three are declared on `sppc.dll` only
//!   (absent from `dlls/slc/slc.spec`).
//!
//! Scope and limits:
//! - `SLSetGenuineInformation` / `SLGetGenuineInformation` maintain a bounded,
//!   process-local, application-keyed (`SLID` + case-insensitive property name)
//!   typed metadata store (`SL_DATA_DWORD`, `SL_DATA_SZ`, `SL_DATA_BINARY`,
//!   `SL_DATA_MULTI_SZ`, and deletion via `SL_DATA_NONE` with `0, NULL`).
//! - Nothing is persisted to host storage, no genuine or activation status is
//!   pre-populated or invented, writes to protected `SL_PROP_*` genuine /
//!   activation-state keys and `Security-SPP-*` keys are rejected with
//!   `SL_E_OPERATION_NOT_ALLOWED`, and stored entries never influence
//!   `SLIsWindowsGenuineLocal`, `SLGetLicensingStatusInformation`,
//!   `SLGetPolicyInformation`, or `SLGetWindowsInformation`.
//! - `SLGetInstalledProductKeyIds` validates live `HSLC` session handles and
//!   returns `S_OK` with `0` keys / `NULL` for the runtime's read-only desktop
//!   SKU (no fabricated product keys) and `SL_E_PRODUCT_SKU_NOT_INSTALLED` for
//!   unknown SKUs.
//! - Undocumented `SLp*` exports, activation/rearm/product-key/license/right
//!   mutators, genuine-state checks (`SLIsGenuineLocalEx`), failure-only
//!   queries over empty license/key stores, and `SLRegisterWindowsEvent` /
//!   `SLUnregisterWindowsEvent` (no local header or retail `slc.dll` parameter
//!   ABI evidence) remain withheld.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::BTreeMap;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex};

use crate::kernel32::memory::{inaccessible, LocalAlloc};
use crate::misc::slc::{
    queries::valid as valid_hslc, SL_DATA_BINARY, SL_DATA_DWORD, SL_DATA_MULTI_SZ, SL_DATA_NONE,
    SL_DATA_SZ, SL_E_VALUE_NOT_FOUND, WINDOWS_DESKTOP_SKU_ID,
};
use crate::strings::read_wide_units_z;
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, GUID, HANDLE, HRESULT, LPCWSTR, S_OK};

// Documented SL error HRESULTs (slerror.h / Windows Win32 Metadata).
pub const SL_E_PRODUCT_SKU_NOT_INSTALLED: HRESULT = 0xC004_F015u32 as i32;
pub const SL_E_OPERATION_NOT_ALLOWED: HRESULT = 0xC004_F06Au32 as i32;

const LMEM_ZEROINIT: u32 = 0x0040;
const MAX_NAME_UNITS: usize = 1024;
const MAX_VALUE_BYTES: usize = 64 * 1024;
const MAX_METADATA_ENTRIES: usize = 256;

type Id = (u32, u16, u16, [u8; 8]);

const fn guid_key(id: GUID) -> Id {
    (id.data1, id.data2, id.data3, id.data4)
}

#[derive(Clone)]
struct MetadataEntry {
    kind: u32,
    data: Arc<[u8]>,
}

static GENUINE_METADATA: Mutex<BTreeMap<(Id, String), MetadataEntry>> = Mutex::new(BTreeMap::new());

fn outputs(fields: &[(usize, usize)]) -> bool {
    fields.iter().enumerate().all(|(i, &(at, size))| {
        let Some(end) = at.checked_add(size) else {
            return false;
        };
        at != 0
            && inaccessible(at, size, true).is_none()
            && fields[..i].iter().all(|&(other, len)| {
                let Some(other_end) = other.checked_add(len) else {
                    return false;
                };
                other_end <= at || end <= other
            })
    })
}

unsafe fn read_guid(ptr: *const GUID) -> Option<Id> {
    if ptr.is_null() || inaccessible(ptr as usize, size_of::<GUID>(), false).is_some() {
        return None;
    }
    let mut raw = [0u8; size_of::<GUID>()];
    if !crate::crash::safe_read(ptr as u64, &mut raw) {
        return None;
    }
    let id = raw.as_ptr().cast::<GUID>().read_unaligned();
    Some(guid_key(id))
}

unsafe fn read_name(ptr: LPCWSTR) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let start = ptr as usize;
    let limit = inaccessible(start, MAX_NAME_UNITS * 2, false)
        .map_or(MAX_NAME_UNITS, |stop| stop.saturating_sub(start) / 2);
    if limit == 0 {
        return None;
    }
    let units = read_wide_units_z(ptr, limit);
    if units.len() == limit {
        return None;
    }
    let s = String::from_utf16(&units).ok()?;
    if s.is_empty() {
        return None;
    }
    Some(s)
}

unsafe fn read_bytes(ptr: *const u8, len: usize) -> Option<Vec<u8>> {
    if ptr.is_null()
        || len == 0
        || len > MAX_VALUE_BYTES
        || inaccessible(ptr as usize, len, false).is_some()
    {
        return None;
    }
    let mut buf = vec![0u8; len];
    if !crate::crash::safe_read(ptr as u64, &mut buf) {
        return None;
    }
    Some(buf)
}

fn is_protected_status_key(lower: &str) -> bool {
    lower.starts_with("security-spp-")
        || matches!(
            lower,
            "sl_genuine_result"
                | "sl_get_genuine_authz"
                | "sl_get_genuine_server_authz"
                | "sl_nongenuine_grace_flag"
                | "sl_activation_validation_in_progress"
                | "sl_brt_commit"
                | "sl_brt_data"
                | "sl_last_act_attempt_hresult"
                | "sl_last_act_attempt_server_flags"
                | "sl_last_act_attempt_time"
        )
}

pub unsafe extern "win64" fn SLSetGenuineInformation(
    pAppId: *const GUID,
    pwszValueName: LPCWSTR,
    eDataType: u32,
    cbValue: u32,
    pbValue: *const u8,
) -> HRESULT {
    let Some(app_id) = read_guid(pAppId) else {
        return E_INVALIDARG;
    };
    let Some(raw_name) = read_name(pwszValueName) else {
        return E_INVALIDARG;
    };
    let key_name = raw_name.to_ascii_lowercase();

    if eDataType == SL_DATA_NONE {
        if cbValue != 0 || !pbValue.is_null() {
            return E_INVALIDARG;
        }
        if is_protected_status_key(&key_name) {
            return SL_E_OPERATION_NOT_ALLOWED;
        }
        let mut map = GENUINE_METADATA.lock().unwrap_or_else(|e| e.into_inner());
        return if map.remove(&(app_id, key_name)).is_some() {
            S_OK
        } else {
            SL_E_VALUE_NOT_FOUND
        };
    }

    let len = cbValue as usize;
    let bytes = match eDataType {
        SL_DATA_DWORD => {
            if len != size_of::<u32>() {
                return E_INVALIDARG;
            }
            let Some(b) = read_bytes(pbValue, len) else {
                return E_INVALIDARG;
            };
            b
        }
        SL_DATA_SZ => {
            if len < 2 || len % 2 != 0 {
                return E_INVALIDARG;
            }
            let Some(b) = read_bytes(pbValue, len) else {
                return E_INVALIDARG;
            };
            let units_count = len / 2;
            let last = u16::from_le_bytes([b[len - 2], b[len - 1]]);
            if last != 0 {
                return E_INVALIDARG;
            }
            // Reject embedded NUL code units in single-string SL_DATA_SZ payloads.
            for idx in 0..units_count - 1 {
                if u16::from_le_bytes([b[idx * 2], b[idx * 2 + 1]]) == 0 {
                    return E_INVALIDARG;
                }
            }
            b
        }
        SL_DATA_MULTI_SZ => {
            if len < 4 || len % 2 != 0 {
                return E_INVALIDARG;
            }
            let Some(b) = read_bytes(pbValue, len) else {
                return E_INVALIDARG;
            };
            if b[len - 4..len] != [0, 0, 0, 0] {
                return E_INVALIDARG;
            }
            b
        }
        SL_DATA_BINARY => {
            let Some(b) = read_bytes(pbValue, len) else {
                return E_INVALIDARG;
            };
            b
        }
        _ => return E_INVALIDARG,
    };

    if is_protected_status_key(&key_name) {
        return SL_E_OPERATION_NOT_ALLOWED;
    }

    let mut map = GENUINE_METADATA.lock().unwrap_or_else(|e| e.into_inner());
    let key = (app_id, key_name);
    if !map.contains_key(&key) && map.len() >= MAX_METADATA_ENTRIES {
        return E_OUTOFMEMORY;
    }
    map.insert(
        key,
        MetadataEntry {
            kind: eDataType,
            data: Arc::from(bytes),
        },
    );
    S_OK
}

pub unsafe extern "win64" fn SLGetGenuineInformation(
    pAppId: *const GUID,
    pwszValueName: LPCWSTR,
    peDataType: *mut u32,
    pcbValue: *mut u32,
    ppbValue: *mut *mut u8,
) -> HRESULT {
    let out_fields = [
        (pcbValue as usize, size_of::<u32>()),
        (ppbValue as usize, size_of::<*mut u8>()),
        (peDataType as usize, size_of::<u32>()),
    ];
    let check_len = if peDataType.is_null() { 2 } else { 3 };
    if !outputs(&out_fields[..check_len]) {
        return E_INVALIDARG;
    }
    let Some(app_id) = read_guid(pAppId) else {
        return E_INVALIDARG;
    };
    let Some(raw_name) = read_name(pwszValueName) else {
        return E_INVALIDARG;
    };
    let key_name = raw_name.to_ascii_lowercase();

    let entry = GENUINE_METADATA
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(app_id, key_name))
        .cloned();
    let Some(entry) = entry else {
        return SL_E_VALUE_NOT_FOUND;
    };

    let mem = LocalAlloc(LMEM_ZEROINIT, entry.data.len()).cast::<u8>();
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(entry.data.as_ptr(), mem, entry.data.len());
    if !peDataType.is_null() {
        peDataType.write_unaligned(entry.kind);
    }
    pcbValue.write_unaligned(entry.data.len() as u32);
    ppbValue.write_unaligned(mem);
    S_OK
}

pub unsafe extern "win64" fn SLGetInstalledProductKeyIds(
    hSLC: HANDLE,
    pProductSkuId: *const GUID,
    pnProductKeyIds: *mut u32,
    ppProductKeyIds: *mut *mut GUID,
) -> HRESULT {
    if !valid_hslc(hSLC)
        || !outputs(&[
            (pnProductKeyIds as usize, size_of::<u32>()),
            (ppProductKeyIds as usize, size_of::<*mut GUID>()),
        ])
    {
        return E_INVALIDARG;
    }
    let Some(sku) = read_guid(pProductSkuId) else {
        return E_INVALIDARG;
    };
    if sku != guid_key(WINDOWS_DESKTOP_SKU_ID) {
        return SL_E_PRODUCT_SKU_NOT_INSTALLED;
    }
    // This process-local runtime has no product key store and never invents
    // product key IDs.
    pnProductKeyIds.write_unaligned(0);
    ppProductKeyIds.write_unaligned(null_mut());
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::LocalFree;
    use crate::misc::{slc, sppc};
    use crate::strings::to_wide_z;
    use std::ptr::null;

    const TEST_APP_A: GUID = GUID {
        data1: 0x5801_a001,
        data2: 0x1122,
        data3: 0x3344,
        data4: [0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc],
    };
    const TEST_APP_B: GUID = GUID {
        data1: 0x5801_b002,
        ..TEST_APP_A
    };
    const UNKNOWN_SKU: GUID = GUID {
        data1: 0x5801_f999,
        ..TEST_APP_A
    };

    struct MetadataGuard;
    impl Drop for MetadataGuard {
        fn drop(&mut self) {
            let mut map = GENUINE_METADATA.lock().unwrap_or_else(|e| e.into_inner());
            map.retain(|(id, _), _| *id != guid_key(TEST_APP_A) && *id != guid_key(TEST_APP_B));
        }
    }

    #[test]
    fn sppc_export_table_boundary_matches_wine12_specs() {
        for sym in [
            "SLGetGenuineInformation",
            "SLSetGenuineInformation",
            "SLGetInstalledProductKeyIds",
        ] {
            assert!(
                crate::lookup("sppc.dll", sym).is_some(),
                "missing sppc.dll!{sym}"
            );
            assert!(
                crate::lookup("slc.dll", sym).is_none(),
                "unexpected slc.dll!{sym}"
            );
        }
    }

    #[test]
    fn genuine_metadata_roundtrips_types_isolation_deletion_and_rejects_status_writes() {
        let _guard = MetadataGuard;
        unsafe {
            let mut raw = [0x5cu8; 40];
            let app_a = raw.as_mut_ptr().add(1).cast::<GUID>();
            app_a.write_unaligned(TEST_APP_A);
            let out_kind = raw.as_mut_ptr().add(19).cast::<u32>();
            let out_cb = raw.as_mut_ptr().add(23).cast::<u32>();
            let out_ptr = raw.as_mut_ptr().add(27).cast::<*mut u8>();

            let tag_key = to_wide_z("Vendor-Metadata-Tag");
            let tag_lower = to_wide_z("vendor-metadata-tag");
            let label_key = to_wide_z("Vendor-Label");
            let list_key = to_wide_z("Vendor-List");
            let blob_key = to_wide_z("Vendor-Blob");

            // Unset keys never invent status and preserve caller outputs.
            let before = raw;
            assert_eq!(
                SLGetGenuineInformation(app_a, tag_key.as_ptr(), out_kind, out_cb, out_ptr),
                SL_E_VALUE_NOT_FOUND
            );
            assert_eq!(
                SLGetGenuineInformation(
                    app_a,
                    to_wide_z("SL_GENUINE_RESULT").as_ptr(),
                    out_kind,
                    out_cb,
                    out_ptr
                ),
                SL_E_VALUE_NOT_FOUND
            );
            assert_eq!(raw, before);

            // Protected genuine/activation status keys cannot be written or deleted.
            let zero_dw = 0u32.to_le_bytes();
            for protected in [
                "SL_GENUINE_RESULT",
                "sl_get_genuine_authz",
                "SL_NONGENUINE_GRACE_FLAG",
                "SL_LAST_ACT_ATTEMPT_HRESULT",
                "Security-SPP-GenuineLocalStatus",
            ] {
                let w = to_wide_z(protected);
                assert_eq!(
                    SLSetGenuineInformation(
                        app_a,
                        w.as_ptr(),
                        SL_DATA_DWORD,
                        4,
                        zero_dw.as_ptr()
                    ),
                    SL_E_OPERATION_NOT_ALLOWED
                );
                assert_eq!(
                    SLSetGenuineInformation(app_a, w.as_ptr(), SL_DATA_NONE, 0, null()),
                    SL_E_OPERATION_NOT_ALLOWED
                );
                assert_eq!(
                    SLGetGenuineInformation(app_a, w.as_ptr(), out_kind, out_cb, out_ptr),
                    SL_E_VALUE_NOT_FOUND
                );
            }

            // DWORD set/get (case-insensitive name, odd-aligned outputs, independent copies).
            let dw_val = 0x1234_5678u32.to_le_bytes();
            assert_eq!(
                SLSetGenuineInformation(app_a, tag_key.as_ptr(), SL_DATA_DWORD, 4, dw_val.as_ptr()),
                S_OK
            );
            assert_eq!(
                SLGetGenuineInformation(app_a, tag_lower.as_ptr(), out_kind, out_cb, out_ptr),
                S_OK
            );
            assert_eq!((out_kind.read_unaligned(), out_cb.read_unaligned()), (SL_DATA_DWORD, 4));
            let p1 = out_ptr.read_unaligned();
            assert_eq!(p1.cast::<u32>().read_unaligned(), 0x1234_5678);

            // Second read returns an independent allocation; other app GUID is isolated.
            assert_eq!(
                SLGetGenuineInformation(app_a, tag_key.as_ptr(), null_mut(), out_cb, out_ptr),
                S_OK
            );
            let p2 = out_ptr.read_unaligned();
            assert_ne!(p1, p2);
            assert_eq!(p2.cast::<u32>().read_unaligned(), 0x1234_5678);
            assert!(LocalFree(p1.cast()).is_null());
            assert!(LocalFree(p2.cast()).is_null());
            assert_eq!(
                SLGetGenuineInformation(&TEST_APP_B, tag_key.as_ptr(), out_kind, out_cb, out_ptr),
                SL_E_VALUE_NOT_FOUND
            );

            // SZ, MULTI_SZ, and BINARY roundtrips.
            let sz_bytes: Vec<u8> = to_wide_z("alpha-meta")
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect();
            assert_eq!(
                SLSetGenuineInformation(
                    app_a,
                    label_key.as_ptr(),
                    SL_DATA_SZ,
                    sz_bytes.len() as u32,
                    sz_bytes.as_ptr()
                ),
                S_OK
            );
            assert_eq!(
                SLGetGenuineInformation(app_a, label_key.as_ptr(), out_kind, out_cb, out_ptr),
                S_OK
            );
            assert_eq!(
                (out_kind.read_unaligned(), out_cb.read_unaligned() as usize),
                (SL_DATA_SZ, sz_bytes.len())
            );
            let p_sz = out_ptr.read_unaligned();
            assert_eq!(std::slice::from_raw_parts(p_sz, sz_bytes.len()), sz_bytes);
            assert!(LocalFree(p_sz.cast()).is_null());

            let multi_units: Vec<u16> = "one\0two\0\0".encode_utf16().collect();
            let multi_bytes: Vec<u8> = multi_units.into_iter().flat_map(u16::to_le_bytes).collect();
            assert_eq!(
                SLSetGenuineInformation(
                    app_a,
                    list_key.as_ptr(),
                    SL_DATA_MULTI_SZ,
                    multi_bytes.len() as u32,
                    multi_bytes.as_ptr()
                ),
                S_OK
            );
            assert_eq!(
                SLGetGenuineInformation(app_a, list_key.as_ptr(), out_kind, out_cb, out_ptr),
                S_OK
            );
            assert_eq!(
                (out_kind.read_unaligned(), out_cb.read_unaligned() as usize),
                (SL_DATA_MULTI_SZ, multi_bytes.len())
            );
            let p_msz = out_ptr.read_unaligned();
            assert_eq!(std::slice::from_raw_parts(p_msz, multi_bytes.len()), multi_bytes);
            assert!(LocalFree(p_msz.cast()).is_null());

            let blob = [0xdeu8, 0xad, 0xbe, 0xef, 0x58];
            assert_eq!(
                SLSetGenuineInformation(
                    app_a,
                    blob_key.as_ptr(),
                    SL_DATA_BINARY,
                    blob.len() as u32,
                    blob.as_ptr()
                ),
                S_OK
            );
            assert_eq!(
                SLGetGenuineInformation(app_a, blob_key.as_ptr(), out_kind, out_cb, out_ptr),
                S_OK
            );
            assert_eq!(
                (out_kind.read_unaligned(), out_cb.read_unaligned() as usize),
                (SL_DATA_BINARY, blob.len())
            );
            let p_bin = out_ptr.read_unaligned();
            assert_eq!(std::slice::from_raw_parts(p_bin, blob.len()), &blob);
            assert!(LocalFree(p_bin.cast()).is_null());

            // Sentinel guard bytes around unaligned buffer stayed intact.
            assert_eq!((raw[0], raw[17], raw[18], raw[35]), (0x5c, 0x5c, 0x5c, 0x5c));
            let saved = raw;

            // Validation errors leave existing entries and caller outputs untouched.
            assert_eq!(
                SLSetGenuineInformation(null(), tag_key.as_ptr(), SL_DATA_DWORD, 4, dw_val.as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                SLSetGenuineInformation(app_a, null(), SL_DATA_DWORD, 4, dw_val.as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                SLSetGenuineInformation(
                    app_a,
                    to_wide_z("").as_ptr(),
                    SL_DATA_DWORD,
                    4,
                    dw_val.as_ptr()
                ),
                E_INVALIDARG
            );
            assert_eq!(
                SLSetGenuineInformation(app_a, tag_key.as_ptr(), SL_DATA_DWORD, 2, dw_val.as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                SLSetGenuineInformation(app_a, tag_key.as_ptr(), SL_DATA_SZ, 4, b"a\0b\0".as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                SLSetGenuineInformation(app_a, tag_key.as_ptr(), SL_DATA_SZ, 3, b"a\0\0".as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                SLSetGenuineInformation(app_a, tag_key.as_ptr(), SL_DATA_SZ, 6, b"a\0\0\0\0\0".as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                SLSetGenuineInformation(app_a, tag_key.as_ptr(), SL_DATA_MULTI_SZ, 4, b"a\0\0\0".as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                SLSetGenuineInformation(app_a, tag_key.as_ptr(), SL_DATA_BINARY, 0, blob.as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                SLSetGenuineInformation(app_a, tag_key.as_ptr(), 100, 4, dw_val.as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                SLSetGenuineInformation(app_a, tag_key.as_ptr(), SL_DATA_NONE, 4, null()),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetGenuineInformation(app_a, tag_key.as_ptr(), out_cb, out_cb, out_ptr),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetGenuineInformation(app_a, [0xd800u16, 0].as_ptr(), out_kind, out_cb, out_ptr),
                E_INVALIDARG
            );
            assert_eq!(raw, saved);

            // Original DWORD value survived failed writes, then deletes cleanly via SL_DATA_NONE.
            assert_eq!(
                SLGetGenuineInformation(app_a, tag_key.as_ptr(), out_kind, out_cb, out_ptr),
                S_OK
            );
            let p_still = out_ptr.read_unaligned();
            assert_eq!(p_still.cast::<u32>().read_unaligned(), 0x1234_5678);
            assert!(LocalFree(p_still.cast()).is_null());

            assert_eq!(
                SLSetGenuineInformation(app_a, tag_lower.as_ptr(), SL_DATA_NONE, 0, null()),
                S_OK
            );
            assert_eq!(
                SLSetGenuineInformation(app_a, tag_key.as_ptr(), SL_DATA_NONE, 0, null()),
                SL_E_VALUE_NOT_FOUND
            );
            assert_eq!(
                SLGetGenuineInformation(app_a, tag_key.as_ptr(), out_kind, out_cb, out_ptr),
                SL_E_VALUE_NOT_FOUND
            );
        }
    }

    #[test]
    fn installed_product_key_ids_honestly_reports_empty_desktop_sku_and_isolates_handles() {
        unsafe {
            let mut session = null_mut();
            assert_eq!(sppc::SLOpen(&mut session), S_OK);

            // Cross-check desktop SKU against SLGetSLIDList.
            let mut sku_count = 0u32;
            let mut sku_ptr: *mut GUID = null_mut();
            assert_eq!(
                slc::SLGetSLIDList(session, 1, null(), 1, &mut sku_count, &mut sku_ptr),
                S_OK
            );
            assert_eq!(sku_count, 1);
            let desktop_sku = sku_ptr.read_unaligned();
            assert_eq!(guid_key(desktop_sku), guid_key(WINDOWS_DESKTOP_SKU_ID));
            assert!(LocalFree(sku_ptr.cast()).is_null());

            let mut buf = [0x6du8; 40];
            let odd_sku = buf.as_mut_ptr().add(1).cast::<GUID>();
            odd_sku.write_unaligned(desktop_sku);
            let out_count = buf.as_mut_ptr().add(19).cast::<u32>();
            let out_ids = buf.as_mut_ptr().add(25).cast::<*mut GUID>();
            out_count.write_unaligned(0xdead_beef);
            out_ids.write_unaligned(0x1234usize as *mut GUID);

            assert_eq!(
                SLGetInstalledProductKeyIds(session, odd_sku, out_count, out_ids),
                S_OK
            );
            assert_eq!(out_count.read_unaligned(), 0);
            assert!(out_ids.read_unaligned().is_null());
            assert_eq!((buf[0], buf[17], buf[18], buf[23], buf[33]), (0x6d, 0x6d, 0x6d, 0x6d, 0x6d));

            // Negative checks preserve caller buffers.
            out_count.write_unaligned(77);
            out_ids.write_unaligned(0x5555usize as *mut GUID);
            let saved = buf;
            assert_eq!(
                SLGetInstalledProductKeyIds(null_mut(), odd_sku, out_count, out_ids),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetInstalledProductKeyIds(session, null(), out_count, out_ids),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetInstalledProductKeyIds(session, 1usize as *const GUID, out_count, out_ids),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetInstalledProductKeyIds(session, odd_sku, null_mut(), out_ids),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetInstalledProductKeyIds(session, odd_sku, out_count, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetInstalledProductKeyIds(session, odd_sku, out_count, out_count.cast()),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetInstalledProductKeyIds(session, &UNKNOWN_SKU, out_count, out_ids),
                SL_E_PRODUCT_SKU_NOT_INSTALLED
            );
            assert_eq!(buf, saved);

            // Policy context handle (HSLP) must not be accepted as HSLC.
            let mut app_count = 0u32;
            let mut app_ptr: *mut GUID = null_mut();
            assert_eq!(
                slc::SLGetSLIDList(session, 0, null(), 0, &mut app_count, &mut app_ptr),
                S_OK
            );
            assert_eq!(sppc::SLPersistApplicationPolicies(app_ptr, null(), 0), S_OK);
            let mut hslp = null_mut();
            assert_eq!(
                sppc::SLLoadApplicationPolicies(app_ptr, null(), 0, &mut hslp),
                S_OK
            );
            assert_eq!(
                SLGetInstalledProductKeyIds(hslp, odd_sku, out_count, out_ids),
                E_INVALIDARG
            );
            assert_eq!(buf, saved);
            assert_eq!(sppc::SLUnloadApplicationPolicies(hslp, 0), S_OK);
            assert!(LocalFree(app_ptr.cast()).is_null());

            // Closed HSLC handle is rejected cleanly.
            assert_eq!(sppc::SLClose(session), S_OK);
            assert_eq!(
                SLGetInstalledProductKeyIds(session, odd_sku, out_count, out_ids),
                E_INVALIDARG
            );
            assert_eq!(buf, saved);
        }
    }
}
