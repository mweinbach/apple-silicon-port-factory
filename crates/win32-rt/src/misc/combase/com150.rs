//! Verified guest-local retail Windows 10/11 x64 `combase.dll` cleanup-flag
//! exports replacing Wine 12 stub entries in `db/wine12_exports.tsv`:
//! - `SetCleanupFlag`
//! - `ClearCleanupFlag`
//!
//! # Static binary & PDB evidence
//! Inspected statically via `xcrun llvm-objdump -d --x86-asm-syntax=intel` and
//! MSF `S_PUB32` public symbols from official Microsoft Symbol Server builds:
//! - Retail x64 `combase.dll` `10.0.10240.16384`
//!   (SHA-256 `0024eef8897e104a92580a5c7534248c1e89a7934535531d06897b5ccee5ac09`,
//!    `combase.pdb` SHA-256 `bed589f4ba82761a893764e1ccf51c34b26af7d78d2e8743692cae2c72cdbafc`):
//!   - `SetCleanupFlag` (ord `466`, RVA `0xcd6f0`):
//!     `void WINAPI SetCleanupFlag(DWORD dwFlag)` ->
//!     `lock or dword ptr [rip + 0x16b405], ecx; ret` (process-global `DWORD` at RVA `0x238afc`).
//!   - `ClearCleanupFlag` (ord `172`, RVA `0xcd700`):
//!     `void WINAPI ClearCleanupFlag(DWORD dwFlag)` ->
//!     `not ecx; lock and dword ptr [rip + 0x16b3f3], ecx; ret` (same RVA `0x238afc`).
//!   - Consumers of RVA `0x238afc`:
//!     - `FinishShutdown` (RVA `0x33100..0x33169`, apartment final `CoUninitialize`):
//!       tests bit `0x1` (`test al, 0x1`), invoking `ole32!CleanROTForApartment`
//!       (RVA `0xcc6f4..0xcc712`) when set without clearing bit `0x1`.
//!     - `ProcessUninitialize` (RVA `0xa16ef..0xa1930` & `0xa18b7..0x141704`, last
//!       COM apartment in process): tests bit `0x1`, invoking
//!       `ole32!DestroyRunningObjectTable`; tests bit `0x2`, invoking
//!       `ole32!DeletePatternAndExtensionTables`.
//! - Retail x64 `combase.dll` `10.0.26100.863`
//!   (SHA-256 `cb97ee199cc1f7f615ef433e33e728c7a21718c681d65e4d0cd7fa77a4c837d2`,
//!    `combase.pdb` SHA-256 `bdf656fc7daea74fb2ee9ede96c6e6128f11e13cd0ea44316e51112e9291813e`):
//!   - `SetCleanupFlag` (ord `567`, RVA `0x177690`) and `ClearCleanupFlag`
//!     (ord `251`, RVA `0x179780`): identical atomic `lock or` / `not; lock and`
//!     instructions on process-global `DWORD` at RVA `0x329d60`.
//!   - Identical consumers in `FinishShutdown` (`0x51764..0x5177c` ->
//!     `CleanROTForApartment`) and `ProcessUninitialize` (`0xfcb83..0xfce05` ->
//!     `DestroyRunningObjectTable`; `0xfcce4..0xfce41` ->
//!     `DeletePatternAndExtensionTables`).
//! - Retail x64 `ole32.dll` `10.0.10240.16384`
//!   (SHA-256 `7b4d8a39e14aa479345f70d36c0d427ab1286b53419b17dbdbf76875547c5fc2`,
//!    `ole32.pdb` SHA-256 `044582b39c4d833362790918f68e2bd5ec2c54737c14c8bc40f323d601ad7c5f`)
//!   and `ole32.dll` `10.0.26100.712`
//!   (SHA-256 `694bea2e6015f6756ca36245d39cca570ec543a49d02ac68de1a0aad430d129c`,
//!    `ole32.pdb` SHA-256 `3964097189e93a8cebc8bc4fc23ccfcaa73c685e5beed551df29a5d64762bf25`):
//!   - `CRunningObjectTable::Create` (`0x9162..0x9167` Win10 / `0x1bf2a` Win11,
//!     called from `GetRunningObjectTable` only when `pROT == NULL`): calls
//!     `SetCleanupFlag(0x1)`.
//!   - `DestroyRunningObjectTable` (`0x3d24..0x3d29` Win10 / `0x1d69e` Win11):
//!     calls `ClearCleanupFlag(0x1)` and tears down `pROT` (`pROT = NULL`).
//!   - `wCoGetClassExt` / `wCoGetClassPattern` call `SetCleanupFlag(0x2)`;
//!     `DeletePatternAndExtensionTables` calls `ClearCleanupFlag(0x2)`.
//!
//! # Withheld candidate exports (5 rows, intentionally kept as stubs)
//! - `CoVrfGetThreadState` (`#267`/`#356`), `CoVrfCheckThreadState` (`#266`/`#355`),
//!   `CoVrfReleaseThreadState` (`#268`/`#357`):
//!   Gated on `ComVerifierSettings::s_fEnableVerifyThreadState`, which requires
//!   `PEB->NtGlobalFlag & 0x100` (`FLG_APPLICATION_VERIFIER`), loaded
//!   `verifier.dll!VerifierQueryRuntimeFlags` returning `(flags & 0x100) != 0`,
//!   and IFEO `ComVerifyThreadState`, and invokes `ntdll!RtlApplicationVerifierStop`
//!   (`0x10000400`/`0x10000403`/`0x10000404`/`0x10000405`) on mismatch while
//!   comparing private `tagSOleTlsData` fields (`+0x28`/`+0x2c`/`+0x48`/`+0x68`/
//!   `+0x188`) against service-domain and `CObjectContext::GetContextId` state.
//!   Neither `verifier.dll` nor `ntdll!RtlApplicationVerifierStop` nor service
//!   domains exist in `win32-rt`; without verifier active the exact Windows
//!   behavior collapses to constant `*ppv = NULL; S_OK` / `FALSE` / no-op.
//! - `CleanupOleStateInAllTls` (`#169`/`#248`):
//!   Iterates process-wide `gpTlsMap` calling `CleanupTlsOleState(pTls)` to
//!   release an `IClipboardBroker*` stored at private `tagSOleTlsData` offset
//!   `+0x200` (Win10 `10240`, 536-byte struct) vs `+0x1f8` (Win11 `26100`). Both
//!   offsets conflict across Windows versions, lie out of bounds of `ole_tls.rs`'s
//!   320-byte Wine 12 `TlsData`, conflict with `ole_tls.rs!CleanupTlsOleState`
//!   (which frees the current thread's `TlsData` and clears `TEB->ReservedForOle`),
//!   and have no `IClipboardBroker` producer in `win32-rt`.
//! - `InternalSetAptCallCtrlOnTlsIfRequired` (`#419`/`#520`):
//!   Allocates and constructs private C++ `CAptCallCtrl` (`0x38` bytes in Win10
//!   `10240` vs `0x30` bytes in Win11 `26100`) into private `tagSOleTlsData+0xb0`
//!   solely for `ole32!CDdeObject::SendMsgAndWaitForReply`; conflicting private
//!   layout with zero consumers in `win32-rt`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::misc::ole32;
use std::sync::atomic::{AtomicU32, Ordering};

/// `CLEANUP_ROT` (`0x1`): set by `ole32!CRunningObjectTable::Create`, cleared by
/// `ole32!DestroyRunningObjectTable`, tested by `combase!FinishShutdown`
/// (`CleanROTForApartment`) and `combase!ProcessUninitialize`
/// (`DestroyRunningObjectTable`).
pub(in crate::misc) const CLEANUP_FLAG_ROT: u32 = 0x1;

/// `CLEANUP_PAT_EXT` (`0x2`): set by `ole32!wCoGetClassExt` /
/// `wCoGetClassPattern`, cleared by `ole32!DeletePatternAndExtensionTables`,
/// tested by `combase!ProcessUninitialize`.
pub(in crate::misc) const CLEANUP_FLAG_PAT_EXT: u32 = 0x2;

static CLEANUP_FLAGS: AtomicU32 = AtomicU32::new(0);

/// `void WINAPI SetCleanupFlag(DWORD dwFlag)`
pub unsafe extern "win64" fn SetCleanupFlag(dw_flag: u32) {
    CLEANUP_FLAGS.fetch_or(dw_flag, Ordering::AcqRel);
}

/// `void WINAPI ClearCleanupFlag(DWORD dwFlag)`
pub unsafe extern "win64" fn ClearCleanupFlag(dw_flag: u32) {
    CLEANUP_FLAGS.fetch_and(!dw_flag, Ordering::AcqRel);
}

/// Returns whether `CLEANUP_FLAG_ROT` (`0x1`) is currently set.
#[inline]
pub(in crate::misc) fn rot_cleanup_enabled() -> bool {
    (CLEANUP_FLAGS.load(Ordering::Acquire) & CLEANUP_FLAG_ROT) != 0
}

/// Records `CLEANUP_FLAG_ROT` (`0x1`) when the process ROT singleton is created
/// (mirrors `ole32!CRunningObjectTable::Create` -> `SetCleanupFlag(1)`).
#[inline]
pub(in crate::misc) fn on_rot_created() {
    CLEANUP_FLAGS.fetch_or(CLEANUP_FLAG_ROT, Ordering::AcqRel);
}

/// Clears `CLEANUP_FLAG_ROT` (`0x1`) when the process ROT singleton is destroyed
/// (mirrors `ole32!DestroyRunningObjectTable` -> `ClearCleanupFlag(1)`).
#[inline]
pub(in crate::misc) fn on_rot_destroyed() {
    CLEANUP_FLAGS.fetch_and(!CLEANUP_FLAG_ROT, Ordering::AcqRel);
}

/// Executes `combase!ProcessUninitialize` cleanup-flag consumers when the last
/// initialized COM apartment in the process uninitializes.
///
/// Return detached entries for release after the COM registry lock is dropped.
pub(super) fn on_process_uninitialize() -> impl Sized {
    let detached = rot_cleanup_enabled().then(ole32::moniker::detach_table);
    if (CLEANUP_FLAGS.load(Ordering::Acquire) & CLEANUP_FLAG_PAT_EXT) != 0 {
        // Retail calls `ole32!DeletePatternAndExtensionTables`, which calls
        // `ClearCleanupFlag(2)`. `win32-rt`'s `GetClassFile` queries virtual
        // HKCR directly without cached pattern/extension tables.
        CLEANUP_FLAGS.fetch_and(!CLEANUP_FLAG_PAT_EXT, Ordering::AcqRel);
    }
    detached
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{
        com_call_release, com_call_slot_raw, read_guid, register_vtable_once, ComPtr, Guid,
        IID_IUnknown,
    };
    use crate::misc::ole32::{
        CoInitializeEx, CoUninitialize, CreateItemMoniker, DestroyRunningObjectTable,
        GetRunningObjectTable,
    };
    use crate::strings::to_wide_z;
    use crate::types::{E_NOINTERFACE, E_POINTER, HRESULT, S_OK};
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Condvar, Mutex, OnceLock};

    const COINIT_MULTITHREADED: u32 = 0x0;
    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const ROTFLAGS_REGISTRATIONKEEPSALIVE: u32 = 0x1;

    #[repr(C)]
    struct TrackObj {
        #[allow(dead_code)]
        vtbl: *const usize,
        refs: AtomicU32,
        reentrant_toggle: bool,
        reentrant_ran: AtomicBool,
    }

    unsafe extern "win64" fn track_qi(
        this: *mut c_void,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        out.write_unaligned(null_mut());
        let Some(id) = read_guid(iid) else {
            return E_POINTER;
        };
        if id == IID_IUnknown {
            track_add_ref(this);
            out.write_unaligned(this);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn track_add_ref(this: *mut c_void) -> u32 {
        let obj = &*(this as *const TrackObj);
        obj.refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn track_release(this: *mut c_void) -> u32 {
        let obj = &*(this as *const TrackObj);
        let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
        if obj.reentrant_toggle {
            SetCleanupFlag(0x80);
            ClearCleanupFlag(0x80);
            obj.reentrant_ran.store(true, Ordering::Release);
        }
        prev.saturating_sub(1)
    }

    fn track_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                track_qi as *const () as usize,
                track_add_ref as *const () as usize,
                track_release as *const () as usize,
            ]
        })
    }

    fn make_track_obj(reentrant_toggle: bool) -> Box<TrackObj> {
        Box::new(TrackObj {
            vtbl: track_vtable(),
            refs: AtomicU32::new(1),
            reentrant_toggle,
            reentrant_ran: AtomicBool::new(false),
        })
    }

    unsafe fn rot_register(rot: *mut c_void, name: &str, obj: &TrackObj) {
        let mut mk_raw = null_mut();
        assert_eq!(
            CreateItemMoniker(
                to_wide_z("!").as_ptr(),
                to_wide_z(name).as_ptr(),
                &mut mk_raw,
            ),
            S_OK
        );
        let mk = ComPtr::from_raw(mk_raw).unwrap();
        let mut cookie = 0u32;
        let hr = com_call_slot_raw(
            rot,
            3,
            &[
                ROTFLAGS_REGISTRATIONKEEPSALIVE as u64,
                (obj as *const TrackObj) as usize as u64,
                mk.as_usize() as u64,
                (&mut cookie as *mut u32) as usize as u64,
            ],
        )
        .unwrap() as HRESULT;
        assert_eq!(hr, S_OK);
        assert_ne!(cookie, 0);
    }

    #[test]
    fn cleanup_flag_atomic_bitmask_operations_and_concurrency() {
        unsafe {
            let saved = CLEANUP_FLAGS.swap(0, Ordering::AcqRel);
            SetCleanupFlag(0);
            assert_eq!(CLEANUP_FLAGS.load(Ordering::Acquire), 0);
            SetCleanupFlag(0x5);
            assert_eq!(CLEANUP_FLAGS.load(Ordering::Acquire), 0x5);
            SetCleanupFlag(0xA);
            assert_eq!(CLEANUP_FLAGS.load(Ordering::Acquire), 0xF);
            ClearCleanupFlag(0);
            assert_eq!(CLEANUP_FLAGS.load(Ordering::Acquire), 0xF);
            ClearCleanupFlag(0x6);
            assert_eq!(CLEANUP_FLAGS.load(Ordering::Acquire), 0x9);
            ClearCleanupFlag(u32::MAX);
            assert_eq!(CLEANUP_FLAGS.load(Ordering::Acquire), 0);

            // Disjoint bits across threads must not lose updates.
            let t1 = std::thread::spawn(|| {
                for _ in 0..2_000 {
                    SetCleanupFlag(0x100);
                    ClearCleanupFlag(0x100);
                }
                SetCleanupFlag(0x100);
            });
            let t2 = std::thread::spawn(|| {
                for _ in 0..2_000 {
                    SetCleanupFlag(0x200);
                    ClearCleanupFlag(0x200);
                }
                SetCleanupFlag(0x200);
            });
            t1.join().unwrap();
            t2.join().unwrap();
            assert_eq!(CLEANUP_FLAGS.load(Ordering::Acquire), 0x300);
            ClearCleanupFlag(0x300);
            assert_eq!(CLEANUP_FLAGS.load(Ordering::Acquire), 0);
            CLEANUP_FLAGS.store(saved, Ordering::Release);
        }
    }

    #[test]
    fn cleanup_flags_control_rot_apartment_and_process_uninitialize() {
        // Ensure a clean starting state before exercising COM/ROT lifecycles.
        unsafe {
            DestroyRunningObjectTable();
            ClearCleanupFlag(u32::MAX);
        }

        // Hold an MTA apartment on a worker thread so STA CoUninitialize exercises
        // FinishShutdown without triggering ProcessUninitialize yet.
        let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));
        let gate_worker = Arc::clone(&gate);
        let mta_holder = std::thread::spawn(move || unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_MULTITHREADED), S_OK);
            {
                let (lock, cv) = &*gate_worker;
                let mut state = lock.lock().unwrap();
                state.0 = true;
                cv.notify_all();
                while !state.1 {
                    state = cv.wait(state).unwrap();
                }
            }
            CoUninitialize();
        });
        {
            let (lock, cv) = &*gate;
            let mut state = lock.lock().unwrap();
            while !state.0 {
                state = cv.wait(state).unwrap();
            }
        }

        let obj1 = make_track_obj(false);
        let obj2 = make_track_obj(false);
        let obj3 = make_track_obj(false);
        let obj4 = make_track_obj(false);
        let obj_reent = make_track_obj(true);

        unsafe {
            // 1. Default path: GetRunningObjectTable creates ROT -> sets bit 1;
            //    STA CoUninitialize runs CleanROTForApartment and keeps bit 1 set.
            assert!(!rot_cleanup_enabled());
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let mut rot = null_mut();
            assert_eq!(GetRunningObjectTable(0, &mut rot), S_OK);
            assert!(rot_cleanup_enabled());
            rot_register(rot, "com150_t1", &obj1);
            assert_eq!(obj1.refs.load(Ordering::Acquire), 2);
            com_call_release(rot);
            CoUninitialize();
            assert_eq!(obj1.refs.load(Ordering::Acquire), 1);
            assert!(rot_cleanup_enabled());

            // 2. ClearCleanupFlag(1) suppresses FinishShutdown ROT cleanup;
            //    unrelated bits do not re-enable it.
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            assert_eq!(GetRunningObjectTable(0, &mut rot), S_OK);
            rot_register(rot, "com150_t2", &obj2);
            assert_eq!(obj2.refs.load(Ordering::Acquire), 2);
            SetCleanupFlag(0x8);
            ClearCleanupFlag(CLEANUP_FLAG_ROT);
            assert!(!rot_cleanup_enabled());
            assert_eq!(CLEANUP_FLAGS.load(Ordering::Acquire) & 0x8, 0x8);
            com_call_release(rot);
            CoUninitialize();
            assert_eq!(obj2.refs.load(Ordering::Acquire), 2);

            // 3. Subsequent GetRunningObjectTable while ROT already exists does
            //    not re-set bit 1 (mirrors retail pROT != NULL fast path).
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            assert_eq!(GetRunningObjectTable(0, &mut rot), S_OK);
            assert!(!rot_cleanup_enabled());
            rot_register(rot, "com150_t3", &obj3);
            rot_register(rot, "com150_reent", &obj_reent);
            assert_eq!(obj3.refs.load(Ordering::Acquire), 2);
            assert_eq!(obj_reent.refs.load(Ordering::Acquire), 2);
            com_call_release(rot);
            CoUninitialize();
            assert_eq!(obj3.refs.load(Ordering::Acquire), 2);
            assert_eq!(obj_reent.refs.load(Ordering::Acquire), 2);

            // 4. SetCleanupFlag(1) re-enables FinishShutdown for the current STA
            //    only; ClearCleanupFlag(!1) preserves bit 1.
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            assert_eq!(GetRunningObjectTable(0, &mut rot), S_OK);
            rot_register(rot, "com150_t4", &obj4);
            assert_eq!(obj4.refs.load(Ordering::Acquire), 2);
            SetCleanupFlag(CLEANUP_FLAG_ROT);
            ClearCleanupFlag(!CLEANUP_FLAG_ROT);
            assert!(rot_cleanup_enabled());
            com_call_release(rot);
            CoUninitialize();
            assert_eq!(obj4.refs.load(Ordering::Acquire), 1);
            assert_eq!(obj2.refs.load(Ordering::Acquire), 2);
            assert_eq!(obj3.refs.load(Ordering::Acquire), 2);

            // Also mark CLEANUP_FLAG_PAT_EXT (0x2) and an unrelated bit (0x10).
            SetCleanupFlag(CLEANUP_FLAG_PAT_EXT | 0x10);
        }

        // 5. Release the last apartment (MTA holder) -> ProcessUninitialize runs
        //    DestroyRunningObjectTable (bit 1 -> clears bit 1, releases obj2/obj3/obj_reent)
        //    and clears bit 2, while preserving unrelated bit 0x10.
        {
            let (lock, cv) = &*gate;
            let mut state = lock.lock().unwrap();
            state.1 = true;
            cv.notify_all();
        }
        mta_holder.join().unwrap();

        unsafe {
            assert_eq!(obj2.refs.load(Ordering::Acquire), 1);
            assert_eq!(obj3.refs.load(Ordering::Acquire), 1);
            assert_eq!(obj_reent.refs.load(Ordering::Acquire), 1);
            assert!(obj_reent.reentrant_ran.load(Ordering::Acquire));
            assert!(!rot_cleanup_enabled());
            assert_eq!(CLEANUP_FLAGS.load(Ordering::Acquire) & CLEANUP_FLAG_PAT_EXT, 0);
            assert_eq!(CLEANUP_FLAGS.load(Ordering::Acquire) & 0x10, 0x10);
            ClearCleanupFlag(0x10);

            // 6. Post-ProcessUninitialize GetRunningObjectTable recreates ROT
            //    and re-sets bit 1; direct DestroyRunningObjectTable clears bit 1
            //    and drops entries immediately.
            let obj5 = make_track_obj(false);
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            let mut rot = null_mut();
            assert_eq!(GetRunningObjectTable(0, &mut rot), S_OK);
            assert!(rot_cleanup_enabled());
            rot_register(rot, "com150_t5", &obj5);
            assert_eq!(obj5.refs.load(Ordering::Acquire), 2);
            com_call_release(rot);
            DestroyRunningObjectTable();
            assert!(!rot_cleanup_enabled());
            assert_eq!(obj5.refs.load(Ordering::Acquire), 1);
            CoUninitialize();
        }
    }
}
