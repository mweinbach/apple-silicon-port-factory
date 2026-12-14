//! Guest-local Software Licensing policy queries and fast application policy
//! context management following the Windows SDK `slpublic.h` contracts:
//! `SLGetPolicyInformation`, `SLGetPolicyInformationDWORD`,
//! `SLPersistApplicationPolicies`, `SLLoadApplicationPolicies`,
//! `SLGetApplicationPolicy`, and `SLUnloadApplicationPolicies`.
//!
//! Only the runtime's existing read-only Windows desktop policy profile is
//! exposed. Nothing is persisted to host storage, no rights are forged, and
//! no product keys, licenses, or activations are bypassed.

use super::queries::{
    key, name, outputs, read_id, valid, Output, SL_E_NOT_SUPPORTED, WINDOWS_APPLICATION_ID,
};
use super::{
    lookup_windows_policy, PolicyValue, SL_E_DATATYPE_MISMATCHED, SL_E_RIGHT_NOT_GRANTED,
    SL_E_VALUE_NOT_FOUND, WINDOWS_DESKTOP_SKU_ID,
};
use crate::types::*;
use std::collections::HashSet;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

// SL error HRESULTs documented for application policy context APIs (slerror.h / slpublic.h).
pub const SL_E_APPLICATION_POLICIES_MISSING: HRESULT = 0xC004_F072u32 as i32;
pub const SL_E_APPLICATION_POLICIES_NOT_LOADED: HRESULT = 0xC004_F073u32 as i32;

// Disjoint handle namespace from `NEXT_HSLC` (low bits 0b10 vs 0b01).
static NEXT_HSLP: AtomicUsize = AtomicUsize::new(0x5350_0002);
// The only available application has a single, immutable desktop SKU.
// Persisting all SKUs and persisting this SKU publish the same guest profile.
static DESKTOP_PERSISTED: AtomicBool = AtomicBool::new(false);

fn desktop_policy(name: &str) -> Option<PolicyValue> {
    if name.to_ascii_lowercase().starts_with("security-spp-") {
        return None;
    }
    lookup_windows_policy(name)
}

fn policy_contexts() -> &'static Mutex<HashSet<usize>> {
    static CONTEXTS: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();
    CONTEXTS.get_or_init(|| Mutex::new(HashSet::new()))
}

pub unsafe extern "win64" fn SLGetPolicyInformation(
    hSLC: HANDLE,
    pwszValueName: LPCWSTR,
    peDataType: *mut u32,
    pcbValue: *mut u32,
    ppbValue: *mut *mut u8,
) -> HRESULT {
    let output = Output {
        kind: peDataType,
        bytes: pcbValue,
        value: ppbValue,
    };
    if !valid(hSLC) || !output.valid() {
        return E_INVALIDARG;
    }
    let Some(policy_name) = name(pwszValueName) else {
        return E_INVALIDARG;
    };
    if policy_name.is_empty() {
        return SL_E_RIGHT_NOT_GRANTED;
    }
    let Some(val) = desktop_policy(&policy_name) else {
        return SL_E_VALUE_NOT_FOUND;
    };
    output.write(val)
}

pub unsafe extern "win64" fn SLGetPolicyInformationDWORD(
    hSLC: HANDLE,
    pwszValueName: LPCWSTR,
    pdwValue: *mut u32,
) -> HRESULT {
    if !valid(hSLC) || !outputs(&[(pdwValue as usize, size_of::<u32>())]) {
        return E_INVALIDARG;
    }
    let Some(policy_name) = name(pwszValueName) else {
        return E_INVALIDARG;
    };
    if policy_name.is_empty() {
        return SL_E_RIGHT_NOT_GRANTED;
    }
    match desktop_policy(&policy_name) {
        None => SL_E_VALUE_NOT_FOUND,
        Some(PolicyValue::Dword(v)) => {
            pdwValue.write_unaligned(v);
            S_OK
        }
        Some(_) => SL_E_DATATYPE_MISMATCHED,
    }
}

pub unsafe extern "win64" fn SLPersistApplicationPolicies(
    pApplicationId: *const GUID,
    pProductSkuId: *const GUID,
    dwFlags: u32,
) -> HRESULT {
    if dwFlags != 0 {
        return E_INVALIDARG;
    }
    let Some(app) = read_id(pApplicationId) else {
        return E_INVALIDARG;
    };
    if !pProductSkuId.is_null() {
        let Some(sku) = read_id(pProductSkuId) else {
            return E_INVALIDARG;
        };
        if sku != key(WINDOWS_DESKTOP_SKU_ID) {
            return SL_E_NOT_SUPPORTED;
        }
    }
    if app != key(WINDOWS_APPLICATION_ID) {
        return SL_E_NOT_SUPPORTED;
    }
    DESKTOP_PERSISTED.store(true, Ordering::Release);
    S_OK
}

pub unsafe extern "win64" fn SLLoadApplicationPolicies(
    pApplicationId: *const GUID,
    pProductSkuId: *const GUID,
    dwFlags: u32,
    phPolicyContext: *mut HANDLE,
) -> HRESULT {
    if dwFlags != 0 || !outputs(&[(phPolicyContext as usize, size_of::<HANDLE>())]) {
        return E_INVALIDARG;
    }
    let Some(app_id) = read_id(pApplicationId) else {
        return E_INVALIDARG;
    };
    let sku_id = if pProductSkuId.is_null() {
        None
    } else {
        let Some(sku) = read_id(pProductSkuId) else {
            return E_INVALIDARG;
        };
        Some(sku)
    };
    if app_id != key(WINDOWS_APPLICATION_ID)
        || matches!(sku_id, Some(sku) if sku != key(WINDOWS_DESKTOP_SKU_ID))
        || !DESKTOP_PERSISTED.load(Ordering::Acquire)
    {
        return SL_E_APPLICATION_POLICIES_MISSING;
    }
    let mut id = NEXT_HSLP.fetch_add(4, Ordering::Relaxed);
    if id == 0 {
        id = NEXT_HSLP.fetch_add(4, Ordering::Relaxed);
    }
    let mut contexts = policy_contexts().lock().unwrap_or_else(|e| e.into_inner());
    if contexts.try_reserve(1).is_err() {
        return E_OUTOFMEMORY;
    }
    contexts.insert(id);
    drop(contexts);
    phPolicyContext.write_unaligned(id as HANDLE);
    S_OK
}

pub unsafe extern "win64" fn SLGetApplicationPolicy(
    hPolicyContext: HANDLE,
    pwszValueName: LPCWSTR,
    peDataType: *mut u32,
    pcbValue: *mut u32,
    ppbValue: *mut *mut u8,
) -> HRESULT {
    let output = Output {
        kind: peDataType,
        bytes: pcbValue,
        value: ppbValue,
    };
    if hPolicyContext.is_null() || !output.valid() {
        return E_INVALIDARG;
    }
    let Some(policy_name) = name(pwszValueName) else {
        return E_INVALIDARG;
    };
    let loaded = policy_contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&(hPolicyContext as usize));
    if !loaded {
        return SL_E_APPLICATION_POLICIES_NOT_LOADED;
    }
    if policy_name.is_empty() {
        return SL_E_RIGHT_NOT_GRANTED;
    }
    if policy_name == "*" {
        // The wire encoding for bulk wildcard ("*") enumeration is not
        // specified in public SDK headers; refuse rather than guess an ABI.
        return SL_E_NOT_SUPPORTED;
    }
    let Some(val) = desktop_policy(&policy_name) else {
        return SL_E_VALUE_NOT_FOUND;
    };
    output.write(val)
}

pub unsafe extern "win64" fn SLUnloadApplicationPolicies(
    hPolicyContext: HANDLE,
    dwFlags: u32,
) -> HRESULT {
    if hPolicyContext.is_null() || dwFlags != 0 {
        return E_INVALIDARG;
    }
    if policy_contexts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(hPolicyContext as usize))
    {
        S_OK
    } else {
        SL_E_APPLICATION_POLICIES_NOT_LOADED
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::LocalFree;
    use crate::misc::{slc, sppc};
    use crate::strings::to_wide_z;
    use std::ptr::{null, null_mut};

    const OTHER_APP: GUID = GUID {
        data1: 0x1122_3344,
        data2: 0x5566,
        data3: 0x7788,
        data4: [0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x01],
    };
    const OTHER_SKU: GUID = GUID {
        data1: 0x1122_3345,
        ..OTHER_APP
    };

    #[test]
    fn policy_exports_respect_slc_and_sppc_table_boundaries() {
        for sym in ["SLGetPolicyInformation", "SLGetPolicyInformationDWORD"] {
            assert!(
                crate::lookup("slc.dll", sym).is_some(),
                "missing slc.dll!{sym}"
            );
            assert!(
                crate::lookup("sppc.dll", sym).is_some(),
                "missing sppc.dll!{sym}"
            );
        }
        for sym in [
            "SLLoadApplicationPolicies",
            "SLGetApplicationPolicy",
            "SLUnloadApplicationPolicies",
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
    fn session_policy_queries_roundtrip_types_and_preserve_outputs_on_error() {
        unsafe {
            let mut session = null_mut();
            assert_eq!(slc::SLOpen(&mut session), S_OK);

            let mut raw = [0x6bu8; 26];
            let kind = raw.as_mut_ptr().add(1).cast::<u32>();
            let bytes = raw.as_mut_ptr().add(5).cast::<u32>();
            let value = raw.as_mut_ptr().add(9).cast::<*mut u8>();
            let dword_out = raw.as_mut_ptr().add(19).cast::<u32>();

            // DWORD via SLGetPolicyInformationDWORD and generic SLGetPolicyInformation (cross-DLL)
            let prod = to_wide_z("KERNEL-PRODUCTINFO");
            assert_eq!(
                sppc::SLGetPolicyInformationDWORD(session, prod.as_ptr(), dword_out),
                S_OK
            );
            assert_eq!(dword_out.read_unaligned(), 48);

            assert_eq!(
                slc::SLGetPolicyInformation(session, prod.as_ptr(), kind, bytes, value),
                S_OK
            );
            assert_eq!((kind.read_unaligned(), bytes.read_unaligned()), (super::super::SL_DATA_DWORD, 4));
            let ptr = value.read_unaligned();
            assert_eq!(ptr.cast::<u32>().read_unaligned(), 48);
            assert!(LocalFree(ptr.cast()).is_null());

            // SZ with optional peDataType == NULL
            let sku_lang = to_wide_z("Kernel-MUI-Language-SKU");
            assert_eq!(
                sppc::SLGetPolicyInformation(session, sku_lang.as_ptr(), null_mut(), bytes, value),
                S_OK
            );
            assert_eq!(bytes.read_unaligned(), 12);
            let ptr = value.read_unaligned();
            assert_eq!(name(ptr.cast()).as_deref(), Some("en-US"));
            assert!(LocalFree(ptr.cast()).is_null());

            // BINARY policy value
            let exp = to_wide_z("Kernel-ExpirationDate");
            assert_eq!(
                slc::SLGetPolicyInformation(session, exp.as_ptr(), kind, bytes, value),
                S_OK
            );
            assert_eq!(
                (kind.read_unaligned(), bytes.read_unaligned()),
                (super::super::SL_DATA_BINARY, 8)
            );
            let ptr = value.read_unaligned();
            assert_eq!(std::slice::from_raw_parts(ptr, 8), &[0u8; 8]);
            assert!(LocalFree(ptr.cast()).is_null());

            assert_eq!((raw[0], raw[17], raw[18], raw[23]), (0x6b, 0x6b, 0x6b, 0x6b));
            let saved = raw;

            // Negative cases: datatype mismatch, empty name, missing name, invalid pointers/handles
            assert_eq!(
                SLGetPolicyInformationDWORD(session, sku_lang.as_ptr(), dword_out),
                SL_E_DATATYPE_MISMATCHED
            );
            assert_eq!(
                SLGetPolicyInformationDWORD(session, exp.as_ptr(), dword_out),
                SL_E_DATATYPE_MISMATCHED
            );
            let empty = to_wide_z("");
            assert_eq!(
                SLGetPolicyInformationDWORD(session, empty.as_ptr(), dword_out),
                SL_E_RIGHT_NOT_GRANTED
            );
            assert_eq!(
                SLGetPolicyInformation(session, empty.as_ptr(), kind, bytes, value),
                SL_E_RIGHT_NOT_GRANTED
            );
            let missing = to_wide_z("Nonexistent-Policy-Value");
            assert_eq!(
                SLGetPolicyInformationDWORD(session, missing.as_ptr(), dword_out),
                SL_E_VALUE_NOT_FOUND
            );
            assert_eq!(
                SLGetPolicyInformation(session, missing.as_ptr(), kind, bytes, value),
                SL_E_VALUE_NOT_FOUND
            );
            assert_eq!(
                SLGetPolicyInformation(null_mut(), prod.as_ptr(), kind, bytes, value),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetPolicyInformationDWORD(null_mut(), prod.as_ptr(), dword_out),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetPolicyInformation(session, null(), kind, bytes, value),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetPolicyInformation(session, 1usize as LPCWSTR, kind, bytes, value),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetPolicyInformation(session, [0xd800, 0].as_ptr(), kind, bytes, value),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetPolicyInformation(session, prod.as_ptr(), bytes, bytes, value),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetPolicyInformation(session, prod.as_ptr(), kind, null_mut(), value),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetPolicyInformation(session, prod.as_ptr(), kind, bytes, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetPolicyInformationDWORD(session, prod.as_ptr(), null_mut()),
                E_INVALIDARG
            );
            assert_eq!(raw, saved);

            assert_eq!(sppc::SLClose(session), S_OK);
            assert_eq!(
                SLGetPolicyInformation(session, prod.as_ptr(), kind, bytes, value),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetPolicyInformationDWORD(session, prod.as_ptr(), dword_out),
                E_INVALIDARG
            );
            assert_eq!(raw, saved);
        }
    }

    #[test]
    fn application_policy_context_lifecycle_and_handle_namespace_isolation() {
        unsafe {
            let mut session = null_mut();
            assert_eq!(sppc::SLOpen(&mut session), S_OK);

            // Odd-aligned GUIDs and outputs
            let mut buf = [0x42u8; 64];
            let app_odd = buf.as_mut_ptr().add(1).cast::<GUID>();
            app_odd.write_unaligned(WINDOWS_APPLICATION_ID);
            let sku_odd = buf.as_mut_ptr().add(17).cast::<GUID>();
            sku_odd.write_unaligned(WINDOWS_DESKTOP_SKU_ID);
            let ctx1_out = buf.as_mut_ptr().add(35).cast::<HANDLE>();
            let ctx2_out = buf.as_mut_ptr().add(45).cast::<HANDLE>();

            // SLPersistApplicationPolicies argument validation & guest-only success
            assert_eq!(SLPersistApplicationPolicies(null(), null(), 0), E_INVALIDARG);
            assert_eq!(
                SLPersistApplicationPolicies(1usize as *const GUID, null(), 0),
                E_INVALIDARG
            );
            assert_eq!(
                SLPersistApplicationPolicies(app_odd, 1usize as *const GUID, 0),
                E_INVALIDARG
            );
            assert_eq!(SLPersistApplicationPolicies(app_odd, sku_odd, 1), E_INVALIDARG);
            assert_eq!(SLPersistApplicationPolicies(app_odd, null(), 0), S_OK);
            assert_eq!(SLPersistApplicationPolicies(app_odd, sku_odd, 0), S_OK);
            assert_eq!(SLPersistApplicationPolicies(&OTHER_APP, null(), 0), SL_E_NOT_SUPPORTED);

            // SLLoadApplicationPolicies rejects invalid args and unknown apps/SKUs without writing
            let before = buf;
            assert_eq!(
                SLLoadApplicationPolicies(null(), null(), 0, ctx1_out),
                E_INVALIDARG
            );
            assert_eq!(
                SLLoadApplicationPolicies(app_odd, null(), 1, ctx1_out),
                E_INVALIDARG
            );
            assert_eq!(
                SLLoadApplicationPolicies(app_odd, 1usize as *const GUID, 0, ctx1_out),
                E_INVALIDARG
            );
            assert_eq!(
                SLLoadApplicationPolicies(app_odd, null(), 0, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                SLLoadApplicationPolicies(&OTHER_APP, null(), 0, ctx1_out),
                SL_E_APPLICATION_POLICIES_MISSING
            );
            assert_eq!(
                SLLoadApplicationPolicies(app_odd, &OTHER_SKU, 0, ctx1_out),
                SL_E_APPLICATION_POLICIES_MISSING
            );
            assert_eq!(buf, before);

            // Load two independent contexts (NULL SKU and explicit desktop SKU)
            assert_eq!(SLLoadApplicationPolicies(app_odd, null(), 0, ctx1_out), S_OK);
            assert_eq!(
                SLLoadApplicationPolicies(app_odd, sku_odd, 0, ctx2_out),
                S_OK
            );
            let ctx1 = ctx1_out.read_unaligned();
            let ctx2 = ctx2_out.read_unaligned();
            assert!(!ctx1.is_null() && !ctx2.is_null() && ctx1 != ctx2 && ctx1 != session);
            assert_eq!((buf[0], buf[34], buf[44], buf[55]), (0x42, 0x42, 0x42, 0x42));

            // Query policies via SLGetApplicationPolicy
            let mut out = [0x33u8; 24];
            let kind = out.as_mut_ptr().add(1).cast::<u32>();
            let bytes = out.as_mut_ptr().add(5).cast::<u32>();
            let value = out.as_mut_ptr().add(9).cast::<*mut u8>();

            let edition = to_wide_z("Kernel-Licensing-Edition");
            assert_eq!(
                SLGetApplicationPolicy(ctx1, edition.as_ptr(), kind, bytes, value),
                S_OK
            );
            assert_eq!(kind.read_unaligned(), super::super::SL_DATA_SZ);
            let ptr = value.read_unaligned();
            assert_eq!(name(ptr.cast()).as_deref(), Some("Professional"));
            assert_eq!(bytes.read_unaligned(), 26);
            assert!(LocalFree(ptr.cast()).is_null());

            let num = to_wide_z("kernel-mui-number-allowed");
            assert_eq!(
                SLGetApplicationPolicy(ctx2, num.as_ptr(), null_mut(), bytes, value),
                S_OK
            );
            assert_eq!(bytes.read_unaligned(), 4);
            let ptr = value.read_unaligned();
            assert_eq!(ptr.cast::<u32>().read_unaligned(), 1);
            assert!(LocalFree(ptr.cast()).is_null());

            // Negative & boundary checks
            let saved_out = out;
            assert_eq!(
                SLGetApplicationPolicy(null_mut(), edition.as_ptr(), kind, bytes, value),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetApplicationPolicy(ctx1, null(), kind, bytes, value),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetApplicationPolicy(ctx1, [0xdc00, 0].as_ptr(), kind, bytes, value),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetApplicationPolicy(ctx1, edition.as_ptr(), bytes, bytes, value),
                E_INVALIDARG
            );
            assert_eq!(
                SLGetApplicationPolicy(ctx1, to_wide_z("").as_ptr(), kind, bytes, value),
                SL_E_RIGHT_NOT_GRANTED
            );
            assert_eq!(
                SLGetApplicationPolicy(ctx1, to_wide_z("*").as_ptr(), kind, bytes, value),
                SL_E_NOT_SUPPORTED
            );
            assert_eq!(
                SLGetApplicationPolicy(ctx1, to_wide_z("Unknown-Policy").as_ptr(), kind, bytes, value),
                SL_E_VALUE_NOT_FOUND
            );
            // Handle namespace isolation: HSLC cannot be used as HSLP and vice versa
            assert_eq!(
                SLGetApplicationPolicy(session, edition.as_ptr(), kind, bytes, value),
                SL_E_APPLICATION_POLICIES_NOT_LOADED
            );
            assert_eq!(
                SLGetPolicyInformation(ctx1, edition.as_ptr(), kind, bytes, value),
                E_INVALIDARG
            );
            assert_eq!(slc::SLClose(ctx1), E_INVALIDARG);
            assert_eq!(
                SLUnloadApplicationPolicies(session, 0),
                SL_E_APPLICATION_POLICIES_NOT_LOADED
            );
            assert_eq!(SLUnloadApplicationPolicies(null_mut(), 0), E_INVALIDARG);
            // Non-zero flags fail without unloading ctx1
            assert_eq!(SLUnloadApplicationPolicies(ctx1, 1), E_INVALIDARG);
            assert_eq!(out, saved_out);

            // Unload ctx1 -> ctx1 stops working, ctx2 remains live
            assert_eq!(SLUnloadApplicationPolicies(ctx1, 0), S_OK);
            assert_eq!(
                SLUnloadApplicationPolicies(ctx1, 0),
                SL_E_APPLICATION_POLICIES_NOT_LOADED
            );
            assert_eq!(
                SLGetApplicationPolicy(ctx1, edition.as_ptr(), kind, bytes, value),
                SL_E_APPLICATION_POLICIES_NOT_LOADED
            );
            assert_eq!(
                SLGetApplicationPolicy(ctx2, num.as_ptr(), kind, bytes, value),
                S_OK
            );
            assert!(LocalFree(value.read_unaligned().cast()).is_null());

            assert_eq!(SLUnloadApplicationPolicies(ctx2, 0), S_OK);
            assert_eq!(slc::SLClose(session), S_OK);
        }
    }
}
