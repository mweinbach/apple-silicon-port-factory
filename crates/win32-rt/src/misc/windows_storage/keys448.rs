//! Verified AMD64 `windows.storage.dll` 10.0.10240.16384 (PDB `327062DA...1`,
//! `#180` RVA `0x40f490` -> `0x993f8`, cold `0x2363c8`) named-only export:
//!
//! `HRESULT WINAPI STORAGE_FillResultWithNullForKeys(IQueryResult *pqr, IPropertyKeyStore *ppks, int fOverwrite);`
//!
//! Semantics:
//! - No `QueryInterface`, `AddRef`, or `Release` calls on `pqr` or `ppks`.
//! - Calls `ppks` slot 3 (`IPropertyKeyStore::GetKeyCount(&count)`). If `hr < 0`,
//!   returns `hr` immediately.
//! - For `i` in `0..count`, calls `ppks` slot 4 (`IPropertyKeyStore::GetKeyAt(i, &key)`).
//!   When `GetKeyAt` succeeds (`>= 0`), calls `pqr` slot 6 (`SetValue(&key, &vt_null)`)
//!   with a 24-byte `PROPVARIANT` (`vt = VT_NULL (1)`, remaining 22 bytes zero) —
//!   ignoring `SetValue`'s `HRESULT` — whenever `fOverwrite == 1`, or `pqr` slot 8
//!   (`GetState(&key, &state)`) returns `< 0`, or `state == PSC_DIRTY (2)`.
//! - Returns the `HRESULT` produced by `GetKeyCount`.
//!
//! Safety hardening:
//! - Pins both COM interfaces, their vtables, and only the required callback slots
//!   with [`MethodWatch`] and revalidates before every callout (catches callback
//!   revocation: `HeapFree`/ABA reuse, `VirtualFree`, `VirtualProtect`, vtable swap,
//!   slot mutation, or image unload).
//! - Stages all callback argument and out-parameter buffers in a non-guest-freeable
//!   [`ProcessView`] (no borrowed host stack pointers passed to or reused across
//!   callbacks) and refreshes every input buffer before each callout.
//! - Bounds both key count (`MAX_KEY_COUNT`) and reentrancy (`MAX_REENTRANCY_DEPTH`).

use crate::heap::ProcessView;
use crate::misc::combase::interface::{ComResult, MethodWatch};
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, HRESULT};
use std::cell::Cell;
use std::ffi::c_void;
use std::mem::size_of;

const SLOT_GET_KEY_COUNT: usize = 3;
const SLOT_GET_KEY_AT: usize = 4;
const SLOT_SET_VALUE: usize = 6;
const SLOT_GET_STATE: usize = 8;

const PSC_NORMAL: u32 = 0;
const PSC_DIRTY: u32 = 2;
const VT_NULL: u16 = 1;

const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as HRESULT;

/// Matches `propsys::retail::MAX_KEY_STORE_KEYS` so a malicious guest
/// `IPropertyKeyStore::GetKeyCount` cannot drive an unbounded loop.
const MAX_KEY_COUNT: i32 = 65_536;
const MAX_REENTRANCY_DEPTH: u8 = 8;

#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct PropertyKey {
    fmtid: [u8; 16],
    pid: u32,
}

/// Exact 24-byte Win64 `PROPVARIANT` with `vt = VT_NULL (1)` and all other
/// 22 bytes zeroed.
const VT_NULL_PROPVARIANT: [u8; 24] = [
    VT_NULL as u8,
    (VT_NULL >> 8) as u8,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
    0,
];

const OFF_COUNT: usize = 0;
const OFF_KEY: usize = 8;
const OFF_STATE: usize = 32;
const OFF_PROPVAR: usize = 40;
const STAGED_BYTES: usize = 64;

const _: () = {
    assert!(size_of::<PropertyKey>() == 20);
    assert!(OFF_COUNT + size_of::<i32>() <= OFF_KEY);
    assert!(OFF_KEY + size_of::<PropertyKey>() <= OFF_STATE);
    assert!(OFF_STATE + size_of::<u32>() <= OFF_PROPVAR);
    assert!(OFF_PROPVAR + VT_NULL_PROPVARIANT.len() <= STAGED_BYTES);
    assert!(OFF_KEY % 8 == 0 && OFF_STATE % 8 == 0 && OFF_PROPVAR % 8 == 0);
};

thread_local! {
    static REENTRANCY_DEPTH: Cell<u8> = const { Cell::new(0) };
}

struct DepthGuard;

impl DepthGuard {
    #[inline]
    fn enter() -> Option<Self> {
        let depth = REENTRANCY_DEPTH.get();
        if depth >= MAX_REENTRANCY_DEPTH {
            return None;
        }
        REENTRANCY_DEPTH.set(depth + 1);
        Some(Self)
    }
}

impl Drop for DepthGuard {
    fn drop(&mut self) {
        REENTRANCY_DEPTH.set(REENTRANCY_DEPTH.get().saturating_sub(1));
    }
}

enum ResultWatch {
    OverwriteOnly(MethodWatch<1>),
    CheckAndSet(MethodWatch<2>),
}

impl ResultWatch {
    unsafe fn capture(pqr: *mut c_void, overwrite: bool) -> ComResult<Self> {
        if overwrite {
            Ok(Self::OverwriteOnly(MethodWatch::capture(
                pqr,
                [SLOT_SET_VALUE],
            )?))
        } else {
            Ok(Self::CheckAndSet(MethodWatch::capture(
                pqr,
                [SLOT_SET_VALUE, SLOT_GET_STATE],
            )?))
        }
    }

    unsafe fn target(&self, slot: usize) -> ComResult<usize> {
        match self {
            Self::OverwriteOnly(watch) => watch.target(slot),
            Self::CheckAndSet(watch) => watch.target(slot),
        }
    }
}

pub unsafe extern "win64" fn STORAGE_FillResultWithNullForKeys(
    pqr: *mut c_void,
    ppks: *mut c_void,
    f_overwrite: i32,
) -> HRESULT {
    let Some(_depth) = DepthGuard::enter() else {
        return E_UNEXPECTED;
    };

    let overwrite = f_overwrite == 1;
    let ppks_watch = match MethodWatch::capture(ppks, [SLOT_GET_KEY_COUNT, SLOT_GET_KEY_AT]) {
        Ok(watch) => watch,
        Err(err) => return err,
    };
    let pqr_watch = match ResultWatch::capture(pqr, overwrite) {
        Ok(watch) => watch,
        Err(err) => return err,
    };

    let Some(stage) = ProcessView::new(STAGED_BYTES) else {
        return E_OUTOFMEMORY;
    };
    let base = stage.as_ptr().cast::<u8>();
    let count_ptr = base.add(OFF_COUNT).cast::<i32>();
    let key_ptr = base.add(OFF_KEY).cast::<PropertyKey>();
    let state_ptr = base.add(OFF_STATE).cast::<u32>();
    let pv_ptr = base.add(OFF_PROPVAR);

    let get_key_count = match ppks_watch.target(SLOT_GET_KEY_COUNT) {
        Ok(target) => target,
        Err(err) => return err,
    };
    count_ptr.write_unaligned(0);
    let hr = crate::call_guest8(
        get_key_count,
        ppks as u64,
        count_ptr as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return hr;
    }

    let count = count_ptr.read_unaligned();
    if count <= 0 {
        return hr;
    }
    if count > MAX_KEY_COUNT {
        return E_INVALIDARG;
    }

    for i in 0..count {
        let get_key_at = match ppks_watch.target(SLOT_GET_KEY_AT) {
            Ok(target) => target,
            Err(err) => return err,
        };
        key_ptr.write_unaligned(PropertyKey::default());
        let key_hr = crate::call_guest8(
            get_key_at,
            ppks as u64,
            i as u32 as u64,
            key_ptr as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if key_hr < 0 {
            continue;
        }
        let key = key_ptr.read_unaligned();

        let should_set = if overwrite {
            true
        } else {
            let get_state = match pqr_watch.target(SLOT_GET_STATE) {
                Ok(target) => target,
                Err(err) => return err,
            };
            key_ptr.write_unaligned(key);
            state_ptr.write_unaligned(PSC_NORMAL);
            let state_hr = crate::call_guest8(
                get_state,
                pqr as u64,
                key_ptr as u64,
                state_ptr as u64,
                0,
                0,
                0,
                0,
                0,
            ) as HRESULT;
            state_hr < 0 || state_ptr.read_unaligned() == PSC_DIRTY
        };

        if should_set {
            let set_value = match pqr_watch.target(SLOT_SET_VALUE) {
                Ok(target) => target,
                Err(err) => return err,
            };
            key_ptr.write_unaligned(key);
            std::ptr::copy_nonoverlapping(
                VT_NULL_PROPVARIANT.as_ptr(),
                pv_ptr,
                VT_NULL_PROPVARIANT.len(),
            );
            let _ = crate::call_guest8(
                set_value,
                pqr as u64,
                key_ptr as u64,
                pv_ptr as u64,
                0,
                0,
                0,
                0,
                0,
            );
        }
    }

    hr
}

// ============================================================================
// Native unit tests (must stay at bottom so win32-rt/build.rs sees the export)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot, guid, register_vtable_once, Guid};
    use crate::kernel32::memory::{
        GetProcessHeap, HeapAlloc, HeapFree, VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT,
        MEM_RELEASE, MEM_RESERVE, PAGE_GUARD, PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::misc::propsys::PSCreateMemoryPropertyStore;
    use crate::types::{E_FAIL, E_NOTIMPL, E_POINTER, S_FALSE, S_OK};
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;

    const IID_IPROPERTY_STORE_CACHE: Guid = guid("3017056d-9a91-4e90-937d-746c72abbf4f");
    const IID_IPROPERTY_KEY_STORE: Guid = guid("75bd59aa-f23b-4963-aba4-0b355752a91b");
    const TEST_FMTID: Guid = guid("a1b2c3d4-1122-3344-5566-778899aabbcc");

    const PSC_NOTINSOURCE: u32 = 1;
    const PSC_READONLY: u32 = 3;
    const VT_UI4: u16 = 19;
    const STG_E_ACCESSDENIED: HRESULT = 0x8003_0005u32 as HRESULT;
    const TYPE_E_ELEMENTNOTFOUND: HRESULT = 0x8002_802Bu32 as HRESULT;
    const PAGE_STRIDE: usize = 0x4000;

    type FnCreateKeyStore =
        unsafe extern "win64" fn(*const u8, u32, *const u8, *mut *mut c_void) -> HRESULT;

    fn make_key(pid: u32) -> PropertyKey {
        PropertyKey {
            fmtid: TEST_FMTID.to_bytes(),
            pid,
        }
    }

    fn make_ui4_pv(v: u32) -> [u8; 24] {
        let mut raw = [0u8; 24];
        raw[0..2].copy_from_slice(&VT_UI4.to_le_bytes());
        raw[8..12].copy_from_slice(&v.to_le_bytes());
        raw
    }

    unsafe fn create_real_key_store(keys: &[PropertyKey]) -> *mut c_void {
        let entry = crate::lookup_ordinal("propsys.dll", 408)
            .expect("propsys.dll ordinal #408 (PSCreatePropertyKeyStore)");
        let create_fn: FnCreateKeyStore = std::mem::transmute(entry);
        let iid = IID_IPROPERTY_KEY_STORE.to_bytes();
        let mut raw = null_mut();
        let ptr = if keys.is_empty() {
            null()
        } else {
            keys.as_ptr().cast::<u8>()
        };
        assert_eq!(create_fn(ptr, keys.len() as u32, iid.as_ptr(), &mut raw), S_OK);
        assert!(!raw.is_null());
        raw
    }

    unsafe fn create_real_prop_store_cache() -> *mut c_void {
        let iid = IID_IPROPERTY_STORE_CACHE.to_bytes();
        let mut raw = null_mut();
        assert_eq!(PSCreateMemoryPropertyStore(iid.as_ptr(), &mut raw), S_OK);
        assert!(!raw.is_null());
        raw
    }

    unsafe fn set_value_and_state(store: *mut c_void, key: &PropertyKey, val: u32, state: u32) {
        let pv = make_ui4_pv(val);
        assert_eq!(
            com_call_slot(
                store,
                11,
                (key as *const PropertyKey) as u64,
                pv.as_ptr() as u64,
                state as u64,
            ),
            S_OK
        );
    }

    unsafe fn get_value(store: *mut c_void, key: &PropertyKey) -> [u8; 24] {
        let mut pv = [0xAAu8; 24];
        assert_eq!(
            com_call_slot(
                store,
                5,
                (key as *const PropertyKey) as u64,
                pv.as_mut_ptr() as u64,
                0,
            ),
            S_OK
        );
        pv
    }

    unsafe fn get_state(store: *mut c_void, key: &PropertyKey) -> (HRESULT, u32) {
        let mut state = 0xFFFF_FFFFu32;
        let hr = com_call_slot(
            store,
            8,
            (key as *const PropertyKey) as u64,
            (&mut state as *mut u32) as u64,
            0,
        );
        (hr, state)
    }

    #[test]
    fn real_memory_property_store_and_propsys_408_overwrite_and_dirty_checks() {
        unsafe {
            let store = create_real_prop_store_cache();
            let k_missing = make_key(10);
            let k_normal = make_key(20);
            let k_dirty = make_key(30);
            let k_notinsource = make_key(40);
            let k_readonly = make_key(50);
            let k_extra = make_key(60);

            set_value_and_state(store, &k_normal, 101, PSC_NORMAL);
            set_value_and_state(store, &k_dirty, 202, PSC_DIRTY);
            set_value_and_state(store, &k_notinsource, 303, PSC_NOTINSOURCE);
            set_value_and_state(store, &k_readonly, 404, PSC_READONLY);
            set_value_and_state(store, &k_extra, 505, PSC_DIRTY);

            let key_list = [k_missing, k_normal, k_dirty, k_notinsource, k_readonly];
            let ks = create_real_key_store(&key_list);

            // fOverwrite == 0: fills missing (GetState < 0) and PSC_DIRTY (2), preserves others.
            assert_eq!(STORAGE_FillResultWithNullForKeys(store, ks, 0), S_OK);
            assert_eq!(get_value(store, &k_missing), VT_NULL_PROPVARIANT);
            assert_eq!(get_state(store, &k_missing), (S_OK, PSC_NORMAL));
            assert_eq!(get_value(store, &k_dirty), VT_NULL_PROPVARIANT);
            assert_eq!(get_state(store, &k_dirty), (S_OK, PSC_DIRTY));
            assert_eq!(get_value(store, &k_normal), make_ui4_pv(101));
            assert_eq!(get_state(store, &k_normal), (S_OK, PSC_NORMAL));
            assert_eq!(get_value(store, &k_notinsource), make_ui4_pv(303));
            assert_eq!(get_state(store, &k_notinsource), (S_OK, PSC_NOTINSOURCE));
            assert_eq!(get_value(store, &k_readonly), make_ui4_pv(404));
            assert_eq!(get_state(store, &k_readonly), (S_OK, PSC_READONLY));
            assert_eq!(get_value(store, &k_extra), make_ui4_pv(505));
            assert_eq!(get_state(store, &k_extra), (S_OK, PSC_DIRTY));

            // Non-1 truthy fOverwrite (2 and -1) must NOT trigger overwrite (exact == 1 check).
            assert_eq!(STORAGE_FillResultWithNullForKeys(store, ks, 2), S_OK);
            assert_eq!(get_value(store, &k_normal), make_ui4_pv(101));
            assert_eq!(get_value(store, &k_notinsource), make_ui4_pv(303));
            assert_eq!(get_value(store, &k_readonly), make_ui4_pv(404));

            assert_eq!(STORAGE_FillResultWithNullForKeys(store, ks, -1), S_OK);
            assert_eq!(get_value(store, &k_normal), make_ui4_pv(101));

            // fOverwrite == 1: overwrites every listed key with VT_NULL; unlisted k_extra intact.
            assert_eq!(STORAGE_FillResultWithNullForKeys(store, ks, 1), S_OK);
            for k in &key_list {
                assert_eq!(get_value(store, k), VT_NULL_PROPVARIANT);
            }
            assert_eq!(get_value(store, &k_extra), make_ui4_pv(505));

            // Empty key store is a no-op returning S_OK.
            let empty_ks = create_real_key_store(&[]);
            assert_eq!(STORAGE_FillResultWithNullForKeys(store, empty_ks, 1), S_OK);
            assert_eq!(get_value(store, &k_extra), make_ui4_pv(505));

            com_call_release(empty_ks);
            com_call_release(ks);
            com_call_release(store);
        }
    }

    #[repr(C)]
    struct MockKeyStore {
        vtbl: *const usize,
        count_hr: HRESULT,
        count_val: i32,
        keys: [PropertyKey; 4],
        fail_index: i32,
        qi_or_ref_calls: u32,
        get_count_calls: u32,
        get_key_at_calls: u32,
        alt_called: u32,
        revoke_target_pqr: *mut c_void,
        revoke_via_heap_aba: bool,
        aba_reused_block: *mut c_void,
        reenter_pqr: *mut c_void,
        reenter_last_hr: HRESULT,
        reenter_count: u32,
    }

    #[repr(C)]
    struct MockResult {
        vtbl: *const usize,
        qi_or_ref_calls: u32,
        get_state_calls: u32,
        set_value_calls: u32,
        set_value_hr: HRESULT,
        corrupt_inputs: bool,
        all_null_pv_exact: bool,
        set_pids: [u32; 8],
        set_pid_count: usize,
        protect_self_in_get_state: bool,
        swap_ks_vtbl_in_set_value: *mut MockKeyStore,
        alt_ks_vtbl: *const usize,
    }

    unsafe extern "win64" fn mks_qi(
        this: *mut MockKeyStore,
        _riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        (*this).qi_or_ref_calls += 1;
        if !ppv.is_null() {
            ppv.write_unaligned(null_mut());
        }
        E_NOTIMPL
    }

    unsafe extern "win64" fn mks_addref(this: *mut MockKeyStore) -> u32 {
        (*this).qi_or_ref_calls += 1;
        1
    }

    unsafe extern "win64" fn mks_release(this: *mut MockKeyStore) -> u32 {
        (*this).qi_or_ref_calls += 1;
        1
    }

    unsafe extern "win64" fn mks_get_key_count(
        this: *mut MockKeyStore,
        out_count: *mut i32,
    ) -> HRESULT {
        (*this).get_count_calls += 1;
        if !(*this).reenter_pqr.is_null() {
            (*this).reenter_count += 1;
            let nested = STORAGE_FillResultWithNullForKeys(
                (*this).reenter_pqr,
                this.cast(),
                1,
            );
            (*this).reenter_last_hr = nested;
            return nested;
        }
        out_count.write_unaligned((*this).count_val);
        (*this).count_hr
    }

    unsafe extern "win64" fn mks_get_key_at(
        this: *mut MockKeyStore,
        index: i32,
        out_key: *mut PropertyKey,
    ) -> HRESULT {
        (*this).get_key_at_calls += 1;
        if (*this).revoke_via_heap_aba && !(*this).revoke_target_pqr.is_null() {
            let heap = GetProcessHeap();
            let victim = (*this).revoke_target_pqr;
            (*this).revoke_target_pqr = null_mut();
            let _ = HeapFree(heap, 0, victim);
            // Immediate same-size reuse kept live during the call to test ABA detection.
            let reused = HeapAlloc(heap, 0, size_of::<MockResult>());
            if !reused.is_null() {
                reused.cast::<MockResult>().write(make_mock_res());
                (*this).aba_reused_block = reused;
            }
        }
        if index == (*this).fail_index || index < 0 || (index as usize) >= (*this).keys.len() {
            return E_FAIL;
        }
        out_key.write_unaligned((*this).keys[index as usize]);
        S_OK
    }

    unsafe extern "win64" fn mres_qi(
        this: *mut MockResult,
        _riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        (*this).qi_or_ref_calls += 1;
        if !ppv.is_null() {
            ppv.write_unaligned(null_mut());
        }
        E_NOTIMPL
    }

    unsafe extern "win64" fn mres_addref(this: *mut MockResult) -> u32 {
        (*this).qi_or_ref_calls += 1;
        1
    }

    unsafe extern "win64" fn mres_release(this: *mut MockResult) -> u32 {
        (*this).qi_or_ref_calls += 1;
        1
    }

    unsafe extern "win64" fn mres_noop(_this: *mut MockResult) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mres_set_value(
        this: *mut MockResult,
        pkey: *mut PropertyKey,
        ppropvar: *mut u8,
    ) -> HRESULT {
        (*this).set_value_calls += 1;
        let key = pkey.read_unaligned();
        let mut pv_bytes = [0u8; 24];
        std::ptr::copy_nonoverlapping(ppropvar, pv_bytes.as_mut_ptr(), 24);
        if pv_bytes != VT_NULL_PROPVARIANT {
            (*this).all_null_pv_exact = false;
        }
        let n = (*this).set_pid_count;
        if n < (*this).set_pids.len() {
            (*this).set_pids[n] = key.pid;
            (*this).set_pid_count = n + 1;
        }
        if (*this).corrupt_inputs {
            // Hostile callback mutates const input buffers; next iteration must stay pristine.
            std::ptr::write_bytes(ppropvar, 0xCC, 24);
            pkey.write_unaligned(make_key(0xDEAD_BEEF));
        }
        if !(*this).swap_ks_vtbl_in_set_value.is_null() {
            (*(*this).swap_ks_vtbl_in_set_value).vtbl = (*this).alt_ks_vtbl;
            (*this).swap_ks_vtbl_in_set_value = null_mut();
        }
        (*this).set_value_hr
    }

    unsafe extern "win64" fn mres_get_state(
        this: *mut MockResult,
        pkey: *mut PropertyKey,
        pstate: *mut u32,
    ) -> HRESULT {
        (*this).get_state_calls += 1;
        let key = pkey.read_unaligned();
        if (*this).corrupt_inputs {
            // Hostile GetState mutates *pkey; SetValue must still receive original key.
            pkey.write_unaligned(make_key(0xBAD0_0000));
        }
        if (*this).protect_self_in_get_state {
            (*this).protect_self_in_get_state = false;
            let mut old = 0u32;
            let _ = VirtualProtect(this.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old);
            pstate.write_unaligned(PSC_DIRTY);
            return S_OK;
        }
        match key.pid {
            100 => {
                pstate.write_unaligned(PSC_DIRTY);
                S_OK
            }
            200 => {
                pstate.write_unaligned(PSC_NORMAL);
                S_OK
            }
            _ => TYPE_E_ELEMENTNOTFOUND,
        }
    }

    fn mock_ks_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mks_qi as *const () as usize,
                mks_addref as *const () as usize,
                mks_release as *const () as usize,
                mks_get_key_count as *const () as usize,
                mks_get_key_at as *const () as usize,
            ]
        })
    }

    unsafe extern "win64" fn mks_alt_get_key_at(
        this: *mut MockKeyStore,
        _index: i32,
        _out_key: *mut PropertyKey,
    ) -> HRESULT {
        (*this).alt_called += 1;
        E_FAIL
    }

    fn mock_ks_alt_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mks_qi as *const () as usize,
                mks_addref as *const () as usize,
                mks_release as *const () as usize,
                mks_get_key_count as *const () as usize,
                mks_alt_get_key_at as *const () as usize,
            ]
        })
    }

    fn mock_res_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mres_qi as *const () as usize,
                mres_addref as *const () as usize,
                mres_release as *const () as usize,
                mres_noop as *const () as usize,
                mres_noop as *const () as usize,
                mres_noop as *const () as usize,
                mres_set_value as *const () as usize,
                mres_noop as *const () as usize,
                mres_get_state as *const () as usize,
            ]
        })
    }

    fn mock_res_no_slot8_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mres_qi as *const () as usize,
                mres_addref as *const () as usize,
                mres_release as *const () as usize,
                mres_noop as *const () as usize,
                mres_noop as *const () as usize,
                mres_noop as *const () as usize,
                mres_set_value as *const () as usize,
                mres_noop as *const () as usize,
                0,
            ]
        })
    }

    fn make_mock_ks(count_hr: HRESULT, count_val: i32, keys: [PropertyKey; 4]) -> MockKeyStore {
        MockKeyStore {
            vtbl: mock_ks_vtbl(),
            count_hr,
            count_val,
            keys,
            fail_index: -1,
            qi_or_ref_calls: 0,
            get_count_calls: 0,
            get_key_at_calls: 0,
            alt_called: 0,
            revoke_target_pqr: null_mut(),
            revoke_via_heap_aba: false,
            aba_reused_block: null_mut(),
            reenter_pqr: null_mut(),
            reenter_last_hr: S_OK,
            reenter_count: 0,
        }
    }

    fn make_mock_res() -> MockResult {
        MockResult {
            vtbl: mock_res_vtbl(),
            qi_or_ref_calls: 0,
            get_state_calls: 0,
            set_value_calls: 0,
            set_value_hr: S_OK,
            corrupt_inputs: false,
            all_null_pv_exact: true,
            set_pids: [0; 8],
            set_pid_count: 0,
            protect_self_in_get_state: false,
            swap_ks_vtbl_in_set_value: null_mut(),
            alt_ks_vtbl: null(),
        }
    }

    #[test]
    fn no_qi_preserves_hr_ignores_set_value_hr_and_isolates_staged_inputs() {
        unsafe {
            let keys = [make_key(100), make_key(200), make_key(300), make_key(400)];

            // 1. GetKeyCount failure returns immediately with zero loop calls.
            let mut ks = make_mock_ks(E_FAIL, 3, keys);
            let mut res = make_mock_res();
            assert_eq!(
                STORAGE_FillResultWithNullForKeys(
                    (&mut res as *mut MockResult).cast(),
                    (&mut ks as *mut MockKeyStore).cast(),
                    0,
                ),
                E_FAIL
            );
            assert_eq!(ks.get_count_calls, 1);
            assert_eq!(ks.get_key_at_calls, 0);
            assert_eq!(res.get_state_calls, 0);
            assert_eq!(res.set_value_calls, 0);
            assert_eq!(ks.qi_or_ref_calls, 0);
            assert_eq!(res.qi_or_ref_calls, 0);

            // 2. GetKeyCount returns S_FALSE (positive success), index 1 GetKeyAt fails,
            //    GetState/SetValue mutate const input buffers, SetValue returns STG_E_ACCESSDENIED.
            let mut ks = make_mock_ks(S_FALSE, 4, keys);
            ks.fail_index = 1;
            let mut res = make_mock_res();
            res.set_value_hr = STG_E_ACCESSDENIED;
            res.corrupt_inputs = true;
            assert_eq!(
                STORAGE_FillResultWithNullForKeys(
                    (&mut res as *mut MockResult).cast(),
                    (&mut ks as *mut MockKeyStore).cast(),
                    0,
                ),
                S_FALSE
            );
            assert_eq!(ks.qi_or_ref_calls, 0);
            assert_eq!(res.qi_or_ref_calls, 0);
            assert_eq!(ks.get_key_at_calls, 4);
            // Index 0 (pid 100 -> PSC_DIRTY), index 1 skipped, index 2 (pid 300 -> missing <0),
            // index 3 (pid 400 -> missing <0).
            assert_eq!(res.get_state_calls, 3);
            assert_eq!(res.set_value_calls, 3);
            assert!(res.all_null_pv_exact);
            assert_eq!(&res.set_pids[..res.set_pid_count], &[100, 300, 400]);

            // 3. fOverwrite == 1 skips GetState completely and allows slot 8 == NULL.
            let mut ks = make_mock_ks(S_OK, 2, keys);
            let mut res = make_mock_res();
            res.vtbl = mock_res_no_slot8_vtbl();
            assert_eq!(
                STORAGE_FillResultWithNullForKeys(
                    (&mut res as *mut MockResult).cast(),
                    (&mut ks as *mut MockKeyStore).cast(),
                    1,
                ),
                S_OK
            );
            assert_eq!(res.get_state_calls, 0);
            assert_eq!(res.set_value_calls, 2);
            assert_eq!(&res.set_pids[..res.set_pid_count], &[100, 200]);

            // Same object with fOverwrite == 0 rejects NULL slot 8 up front with E_NOTIMPL.
            assert_eq!(
                STORAGE_FillResultWithNullForKeys(
                    (&mut res as *mut MockResult).cast(),
                    (&mut ks as *mut MockKeyStore).cast(),
                    0,
                ),
                E_NOTIMPL
            );

            // 4. Negative count executes 0 iterations and returns hr; excessive count is bounded.
            let mut ks_neg = make_mock_ks(S_OK, -5, keys);
            let mut res_ok = make_mock_res();
            assert_eq!(
                STORAGE_FillResultWithNullForKeys(
                    (&mut res_ok as *mut MockResult).cast(),
                    (&mut ks_neg as *mut MockKeyStore).cast(),
                    0,
                ),
                S_OK
            );
            assert_eq!(ks_neg.get_key_at_calls, 0);

            let mut ks_huge = make_mock_ks(S_OK, MAX_KEY_COUNT + 1, keys);
            assert_eq!(
                STORAGE_FillResultWithNullForKeys(
                    (&mut res_ok as *mut MockResult).cast(),
                    (&mut ks_huge as *mut MockKeyStore).cast(),
                    0,
                ),
                E_INVALIDARG
            );
            assert_eq!(ks_huge.get_key_at_calls, 0);
        }
    }

    #[test]
    fn negative_invalid_pointers_and_vtables_rejected() {
        unsafe {
            let store = create_real_prop_store_cache();
            let ks = create_real_key_store(&[make_key(1)]);

            // NULL pointers.
            assert_eq!(STORAGE_FillResultWithNullForKeys(null_mut(), ks, 0), E_POINTER);
            assert_eq!(STORAGE_FillResultWithNullForKeys(store, null_mut(), 0), E_POINTER);
            assert_eq!(STORAGE_FillResultWithNullForKeys(null_mut(), null_mut(), 1), E_POINTER);

            // PAGE_NOACCESS and PAGE_GUARD pages.
            let noaccess = VirtualAlloc(null_mut(), PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_NOACCESS);
            assert!(!noaccess.is_null());
            assert_eq!(STORAGE_FillResultWithNullForKeys(noaccess, ks, 0), E_POINTER);
            assert_eq!(STORAGE_FillResultWithNullForKeys(store, noaccess, 0), E_POINTER);
            let mut old = 0u32;
            assert_ne!(VirtualProtect(noaccess, PAGE_STRIDE, PAGE_READWRITE | PAGE_GUARD, &mut old), 0);
            assert_eq!(STORAGE_FillResultWithNullForKeys(noaccess, ks, 0), E_POINTER);
            assert_eq!(STORAGE_FillResultWithNullForKeys(store, noaccess, 0), E_POINTER);
            assert_ne!(VirtualFree(noaccess, 0, MEM_RELEASE), 0);

            // Short heap block (< 8 bytes).
            let heap = GetProcessHeap();
            let tiny = HeapAlloc(heap, 0, 4);
            assert!(!tiny.is_null());
            assert_eq!(STORAGE_FillResultWithNullForKeys(tiny, ks, 0), E_POINTER);
            assert_eq!(STORAGE_FillResultWithNullForKeys(store, tiny, 0), E_POINTER);
            assert_ne!(HeapFree(heap, 0, tiny), 0);

            // NULL vtable pointer.
            let mut null_vtbl_obj: *const usize = null();
            assert_eq!(
                STORAGE_FillResultWithNullForKeys((&mut null_vtbl_obj as *mut *const usize).cast(), ks, 0),
                E_POINTER
            );
            assert_eq!(
                STORAGE_FillResultWithNullForKeys(store, (&mut null_vtbl_obj as *mut *const usize).cast(), 0),
                E_POINTER
            );

            // Non-executable data pointer in required slot.
            let mut stack_data: u64 = 0x1234_5678;
            let bad_vtbl: [usize; 9] = [
                0,
                0,
                0,
                (&mut stack_data as *mut u64) as usize,
                (&mut stack_data as *mut u64) as usize,
                0,
                (&mut stack_data as *mut u64) as usize,
                0,
                (&mut stack_data as *mut u64) as usize,
            ];
            let mut bad_obj: *const usize = bad_vtbl.as_ptr();
            assert_eq!(
                STORAGE_FillResultWithNullForKeys((&mut bad_obj as *mut *const usize).cast(), ks, 1),
                E_POINTER
            );
            assert_eq!(
                STORAGE_FillResultWithNullForKeys(store, (&mut bad_obj as *mut *const usize).cast(), 0),
                E_POINTER
            );

            // NULL required slot -> E_NOTIMPL.
            let null_slot_vtbl: [usize; 9] = [0; 9];
            let mut null_slot_obj: *const usize = null_slot_vtbl.as_ptr();
            assert_eq!(
                STORAGE_FillResultWithNullForKeys((&mut null_slot_obj as *mut *const usize).cast(), ks, 1),
                E_NOTIMPL
            );
            assert_eq!(
                STORAGE_FillResultWithNullForKeys(store, (&mut null_slot_obj as *mut *const usize).cast(), 0),
                E_NOTIMPL
            );

            com_call_release(ks);
            com_call_release(store);
        }
    }

    #[test]
    fn callback_revocation_and_bounded_reentrancy() {
        unsafe {
            let keys = [make_key(100), make_key(200), make_key(300), make_key(400)];

            // 1. GetKeyAt frees heap-allocated pqr (+ ABA reuse) -> caught by MethodWatch.
            let heap = GetProcessHeap();
            let pqr_heap = HeapAlloc(heap, 0, size_of::<MockResult>()).cast::<MockResult>();
            assert!(!pqr_heap.is_null());
            pqr_heap.write(make_mock_res());
            let mut ks = make_mock_ks(S_OK, 2, keys);
            ks.revoke_target_pqr = pqr_heap.cast();
            ks.revoke_via_heap_aba = true;
            assert_eq!(
                STORAGE_FillResultWithNullForKeys(pqr_heap.cast(), (&mut ks as *mut MockKeyStore).cast(), 0),
                E_POINTER
            );
            assert_eq!(ks.get_key_at_calls, 1);
            if !ks.aba_reused_block.is_null() {
                let reused_res = ks.aba_reused_block.cast::<MockResult>();
                assert_eq!((*reused_res).get_state_calls, 0);
                assert_eq!((*reused_res).set_value_calls, 0);
                assert_ne!(HeapFree(heap, 0, ks.aba_reused_block), 0);
            }

            // 2. GetState reprotects VirtualAlloc'd pqr to PAGE_NOACCESS -> SetValue caught.
            let pqr_vm = VirtualAlloc(null_mut(), PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE)
                .cast::<MockResult>();
            assert!(!pqr_vm.is_null());
            pqr_vm.write(make_mock_res());
            (*pqr_vm).protect_self_in_get_state = true;
            let mut ks2 = make_mock_ks(S_OK, 1, keys);
            assert_eq!(
                STORAGE_FillResultWithNullForKeys(pqr_vm.cast(), (&mut ks2 as *mut MockKeyStore).cast(), 0),
                E_POINTER
            );
            let mut old = 0u32;
            assert_ne!(VirtualProtect(pqr_vm.cast(), PAGE_STRIDE, PAGE_READWRITE, &mut old), 0);
            assert_eq!((*pqr_vm).get_state_calls, 1);
            assert_eq!((*pqr_vm).set_value_calls, 0);
            assert_ne!(VirtualFree(pqr_vm.cast(), 0, MEM_RELEASE), 0);

            // 3. SetValue swaps ppks->lpVtbl -> next loop iteration caught by MethodWatch.
            let mut ks3 = make_mock_ks(S_OK, 2, keys);
            let mut res3 = make_mock_res();
            res3.swap_ks_vtbl_in_set_value = &mut ks3;
            res3.alt_ks_vtbl = mock_ks_alt_vtbl();
            assert_eq!(
                STORAGE_FillResultWithNullForKeys(
                    (&mut res3 as *mut MockResult).cast(),
                    (&mut ks3 as *mut MockKeyStore).cast(),
                    1,
                ),
                E_POINTER
            );
            assert_eq!(ks3.get_key_at_calls, 1);
            assert_eq!(ks3.alt_called, 0);
            assert_eq!(res3.set_value_calls, 1);

            // 4. Unbounded recursion hits MAX_REENTRANCY_DEPTH cleanly with E_UNEXPECTED.
            let mut res4 = make_mock_res();
            let mut ks4 = make_mock_ks(S_OK, 1, keys);
            ks4.reenter_pqr = (&mut res4 as *mut MockResult).cast();
            assert_eq!(
                STORAGE_FillResultWithNullForKeys(
                    (&mut res4 as *mut MockResult).cast(),
                    (&mut ks4 as *mut MockKeyStore).cast(),
                    1,
                ),
                E_UNEXPECTED
            );
            assert_eq!(ks4.reenter_count, u32::from(MAX_REENTRANCY_DEPTH));
            assert_eq!(ks4.reenter_last_hr, E_UNEXPECTED);
            assert_eq!(REENTRANCY_DEPTH.get(), 0);
        }
    }
}
