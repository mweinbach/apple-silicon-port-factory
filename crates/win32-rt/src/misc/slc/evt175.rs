//! Windows-application Software Licensing event registration wrappers:
//! `SLRegisterWindowsEvent` and `SLUnregisterWindowsEvent` (`slc.dll` only).
//!
//! Corroborated retail Windows behavior and Win64 ABI:
//! - Retail `slc.dll` 10.0.22621.1 (`2AEF8FE62d000`, SHA-256
//!   `61ae0d26767b2b186d6619476e38ff41cedf1efd3c58d7904f2f97dcc651de85`):
//!   - Export `#34` `SLRegisterWindowsEvent` (RVA `0x7f10`, 2-arg stdcall `@8`):
//!     checks `pwszEventId == NULL || hEvent == NULL` -> `E_INVALIDARG` (`0x80070057`),
//!     then forwards directly to delay-imported
//!     `sppc.dll!SLRegisterEvent(NULL, pwszEventId, &WINDOWS_APPLICATION_ID, hEvent)`.
//!   - Export `#40` `SLUnregisterWindowsEvent` (RVA `0x7eb0`, 2-arg stdcall `@8`):
//!     checks `pwszEventId == NULL || hEvent == NULL` -> `E_INVALIDARG` (`0x80070057`),
//!     then forwards directly to delay-imported
//!     `sppc.dll!SLUnregisterEvent(NULL, pwszEventId, &WINDOWS_APPLICATION_ID, hEvent)`.
//!   - Both reference `.rdata` `0x100012c8` = `{55c92734-d682-4d71-983e-d6ec3f16059f}`
//!     (`WINDOWS_APPLICATION_ID`).
//! - Windows SDK import library `libwinapi_slc.a`: `_SLRegisterWindowsEvent@8`,
//!   `_SLUnregisterWindowsEvent@8`.
//! - Wine 12 `dlls/slc/slc.spec`: exported by `slc.dll` only (absent from `sppc.spec`).
//!
//! No activation, product key, or licensing bypass; no host state mutation.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::queries::WINDOWS_APPLICATION_ID;
use super::{SLRegisterEvent, SLUnregisterEvent};
use crate::types::{E_INVALIDARG, HANDLE, HRESULT, LPCWSTR};
use std::ptr::null_mut;

pub unsafe extern "win64" fn SLRegisterWindowsEvent(
    pwszEventId: LPCWSTR,
    hEvent: HANDLE,
) -> HRESULT {
    if pwszEventId.is_null() || hEvent.is_null() {
        return E_INVALIDARG;
    }
    SLRegisterEvent(null_mut(), pwszEventId, &WINDOWS_APPLICATION_ID, hEvent)
}

pub unsafe extern "win64" fn SLUnregisterWindowsEvent(
    pwszEventId: LPCWSTR,
    hEvent: HANDLE,
) -> HRESULT {
    if pwszEventId.is_null() || hEvent.is_null() {
        return E_INVALIDARG;
    }
    SLUnregisterEvent(null_mut(), pwszEventId, &WINDOWS_APPLICATION_ID, hEvent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::test_admin_token;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::kernel32::threads::{
        CloseHandle, CreateEventW, CreateMutexW, DuplicateHandle, ResetEvent, WaitForSingleObject,
    };
    use crate::misc::{slc, sppc};
    use crate::strings::to_wide_z;
    use crate::teb::{last_error, set_last_error};
    use crate::types::{FALSE, GUID, S_OK, TRUE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use std::ptr::null;

    const SL_E_INVALID_EVENT_ID: HRESULT = 0xC004_F019u32 as i32;
    const SL_E_EVENT_NOT_REGISTERED: HRESULT = 0xC004_F01Au32 as i32;
    const SL_E_EVENT_ALREADY_REGISTERED: HRESULT = 0xC004_F01Bu32 as i32;
    const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;

    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READWRITE: u32 = 0x04;
    const DUPLICATE_SAME_ACCESS: u32 = 0x0000_0002;
    const CURRENT_PROCESS: HANDLE = (-1isize) as HANDLE;

    const OTHER_APP: GUID = GUID {
        data1: 0x1750_0001,
        data2: 0x2233,
        data3: 0x4455,
        data4: [0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD],
    };

    #[test]
    fn windows_event_exports_live_on_slc_only() {
        for sym in ["SLRegisterWindowsEvent", "SLUnregisterWindowsEvent"] {
            assert!(
                crate::lookup("slc.dll", sym).is_some(),
                "missing slc.dll!{sym}"
            );
            assert!(
                crate::lookup("sppc.dll", sym).is_none(),
                "unexpected sppc.dll!{sym}"
            );
        }
    }

    #[test]
    fn windows_event_forwards_to_sl_event_and_signals_live_listeners() {
        unsafe {
            let mut session = null_mut();
            assert_eq!(slc::SLOpen(&mut session), S_OK);
            assert!(!session.is_null());

            let ev_a = CreateEventW(null_mut(), TRUE, FALSE, null());
            let ev_b = CreateEventW(null_mut(), TRUE, FALSE, null());
            let ev_other = CreateEventW(null_mut(), TRUE, FALSE, null());
            let ev_kind = CreateEventW(null_mut(), TRUE, FALSE, null());
            let ev_close = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(
                !ev_a.is_null()
                    && !ev_b.is_null()
                    && !ev_other.is_null()
                    && !ev_kind.is_null()
                    && !ev_close.is_null()
            );

            let state = to_wide_z("msft:rm/event/licensingstatechanged");
            let policy = to_wide_z("msft:rm/event/policychanged");
            let notif = to_wide_z("msft:rm/event/usernotification");

            // Register via SLRegisterWindowsEvent and confirm shared Windows app table with sppc.
            set_last_error(0x1750_1111);
            assert_eq!(SLRegisterWindowsEvent(policy.as_ptr(), ev_a), S_OK);
            assert_eq!(last_error(), 0x1750_1111);
            assert_eq!(
                SLRegisterWindowsEvent(policy.as_ptr(), ev_a),
                SL_E_EVENT_ALREADY_REGISTERED
            );
            assert_eq!(
                sppc::SLRegisterEvent(session, policy.as_ptr(), &WINDOWS_APPLICATION_ID, ev_a),
                SL_E_EVENT_ALREADY_REGISTERED
            );

            // DuplicateHandle resolves to the same kernel Event object.
            let mut dup_a = null_mut();
            assert_ne!(
                DuplicateHandle(
                    CURRENT_PROCESS,
                    ev_a,
                    CURRENT_PROCESS,
                    &mut dup_a,
                    0,
                    FALSE,
                    DUPLICATE_SAME_ACCESS,
                ),
                FALSE
            );
            assert_eq!(
                SLRegisterWindowsEvent(policy.as_ptr(), dup_a),
                SL_E_EVENT_ALREADY_REGISTERED
            );
            assert_eq!(SLUnregisterWindowsEvent(policy.as_ptr(), dup_a), S_OK);
            assert_eq!(
                SLUnregisterWindowsEvent(policy.as_ptr(), ev_a),
                SL_E_EVENT_NOT_REGISTERED
            );
            assert_ne!(CloseHandle(dup_a), FALSE);

            // Re-register ev_a + ev_b on policy, ev_kind on state, ev_other on OTHER_APP.
            assert_eq!(SLRegisterWindowsEvent(policy.as_ptr(), ev_a), S_OK);
            assert_eq!(SLRegisterWindowsEvent(policy.as_ptr(), ev_b), S_OK);
            assert_eq!(SLRegisterWindowsEvent(state.as_ptr(), ev_kind), S_OK);
            assert_eq!(
                slc::SLRegisterEvent(session, policy.as_ptr(), &OTHER_APP, ev_other),
                S_OK
            );
            // Unregistering OTHER_APP listener via Windows wrapper must fail with NOT_REGISTERED.
            assert_eq!(
                SLUnregisterWindowsEvent(policy.as_ptr(), ev_other),
                SL_E_EVENT_NOT_REGISTERED
            );

            // Policy persistence/load coexists cleanly without spurious signaling.
            assert_eq!(
                slc::SLPersistApplicationPolicies(&WINDOWS_APPLICATION_ID, null(), 0),
                S_OK
            );
            assert_eq!(WaitForSingleObject(ev_a, 0), WAIT_TIMEOUT);

            // Default non-admin guest token: SLFireEvent fails closed with E_ACCESSDENIED.
            if !super::super::events::is_administrator() {
                assert_eq!(
                    sppc::SLFireEvent(session, policy.as_ptr(), &WINDOWS_APPLICATION_ID),
                    E_ACCESSDENIED
                );
                assert_eq!(WaitForSingleObject(ev_a, 0), WAIT_TIMEOUT);
                assert_eq!(WaitForSingleObject(ev_b, 0), WAIT_TIMEOUT);
            }

            // Admin producer (SLFireEvent) signals only matching Windows-app + event-kind listeners.
            {
                let _admin = test_admin_token();
                assert_eq!(
                    sppc::SLFireEvent(session, policy.as_ptr(), &WINDOWS_APPLICATION_ID),
                    S_OK
                );
                assert_eq!(WaitForSingleObject(ev_a, 0), WAIT_OBJECT_0);
                assert_eq!(WaitForSingleObject(ev_b, 0), WAIT_OBJECT_0);
                assert_eq!(WaitForSingleObject(ev_kind, 0), WAIT_TIMEOUT);
                assert_eq!(WaitForSingleObject(ev_other, 0), WAIT_TIMEOUT);

                // Reset and verify firing OTHER_APP does not signal Windows listeners.
                assert_ne!(ResetEvent(ev_a), FALSE);
                assert_ne!(ResetEvent(ev_b), FALSE);
                assert_eq!(slc::SLFireEvent(session, policy.as_ptr(), &OTHER_APP), S_OK);
                assert_eq!(WaitForSingleObject(ev_other, 0), WAIT_OBJECT_0);
                assert_eq!(WaitForSingleObject(ev_a, 0), WAIT_TIMEOUT);
                assert_eq!(WaitForSingleObject(ev_b, 0), WAIT_TIMEOUT);

                // Verify licensingstatechanged and usernotification live delivery.
                assert_eq!(
                    slc::SLFireEvent(session, state.as_ptr(), &WINDOWS_APPLICATION_ID),
                    S_OK
                );
                assert_eq!(WaitForSingleObject(ev_kind, 0), WAIT_OBJECT_0);

                // Register via sppc::SLRegisterEvent, signal, and unregister via SLUnregisterWindowsEvent.
                assert_eq!(
                    sppc::SLRegisterEvent(session, notif.as_ptr(), &WINDOWS_APPLICATION_ID, ev_a),
                    S_OK
                );
                assert_eq!(
                    SLRegisterWindowsEvent(notif.as_ptr(), ev_a),
                    SL_E_EVENT_ALREADY_REGISTERED
                );
                assert_eq!(
                    slc::SLFireEvent(session, notif.as_ptr(), &WINDOWS_APPLICATION_ID),
                    S_OK
                );
                assert_eq!(WaitForSingleObject(ev_a, 0), WAIT_OBJECT_0);
                assert_eq!(SLUnregisterWindowsEvent(notif.as_ptr(), ev_a), S_OK);
                assert_eq!(
                    sppc::SLUnregisterEvent(session, notif.as_ptr(), &WINDOWS_APPLICATION_ID, ev_a),
                    SL_E_EVENT_NOT_REGISTERED
                );
                assert_eq!(
                    slc::SLFireEvent(session, notif.as_ptr(), &WINDOWS_APPLICATION_ID),
                    SL_E_EVENT_NOT_REGISTERED
                );

                // Closed guest event handle automatically drops its Windows registration.
                assert_eq!(SLRegisterWindowsEvent(notif.as_ptr(), ev_close), S_OK);
                assert_ne!(CloseHandle(ev_close), FALSE);
                assert_eq!(
                    slc::SLFireEvent(session, notif.as_ptr(), &WINDOWS_APPLICATION_ID),
                    SL_E_EVENT_NOT_REGISTERED
                );
                assert_eq!(SLUnregisterWindowsEvent(notif.as_ptr(), ev_close), E_INVALIDARG);

                // Cross-DLL unregister of ev_a (sppc) and native unregister of ev_b/ev_kind.
                assert_eq!(
                    sppc::SLUnregisterEvent(
                        session,
                        policy.as_ptr(),
                        &WINDOWS_APPLICATION_ID,
                        ev_a
                    ),
                    S_OK
                );
                assert_eq!(SLUnregisterWindowsEvent(policy.as_ptr(), ev_b), S_OK);
                assert_eq!(
                    slc::SLFireEvent(session, policy.as_ptr(), &WINDOWS_APPLICATION_ID),
                    SL_E_EVENT_NOT_REGISTERED
                );
            }

            assert_eq!(SLUnregisterWindowsEvent(state.as_ptr(), ev_kind), S_OK);
            assert_eq!(
                slc::SLUnregisterEvent(session, policy.as_ptr(), &OTHER_APP, ev_other),
                S_OK
            );
            assert_ne!(CloseHandle(ev_a), FALSE);
            assert_ne!(CloseHandle(ev_b), FALSE);
            assert_ne!(CloseHandle(ev_other), FALSE);
            assert_ne!(CloseHandle(ev_kind), FALSE);
            assert_eq!(slc::SLClose(session), S_OK);
        }
    }

    #[test]
    fn windows_event_validates_null_order_handles_odd_strings_and_guard_pages() {
        unsafe {
            let mut session = null_mut();
            assert_eq!(slc::SLOpen(&mut session), S_OK);
            let ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            let mutex = CreateMutexW(null_mut(), FALSE, null());
            assert!(!ev.is_null() && !mutex.is_null());

            let policy = to_wide_z("msft:rm/event/policychanged");
            let invalid = to_wide_z("invalid");
            let empty = to_wide_z("");
            let upper = to_wide_z("MSFT:RM/EVENT/POLICYCHANGED");

            set_last_error(0x1750_2222);

            // Retail NULL check order: NULL pwszEventId or NULL hEvent returns E_INVALIDARG
            // before event-ID validation (even when pwszEventId is unknown or unmapped).
            assert_eq!(SLRegisterWindowsEvent(null(), ev), E_INVALIDARG);
            assert_eq!(SLRegisterWindowsEvent(policy.as_ptr(), null_mut()), E_INVALIDARG);
            assert_eq!(SLRegisterWindowsEvent(invalid.as_ptr(), null_mut()), E_INVALIDARG);
            assert_eq!(SLRegisterWindowsEvent(1usize as LPCWSTR, null_mut()), E_INVALIDARG);
            assert_eq!(SLUnregisterWindowsEvent(null(), ev), E_INVALIDARG);
            assert_eq!(SLUnregisterWindowsEvent(policy.as_ptr(), null_mut()), E_INVALIDARG);
            assert_eq!(SLUnregisterWindowsEvent(invalid.as_ptr(), null_mut()), E_INVALIDARG);
            assert_eq!(SLUnregisterWindowsEvent(1usize as LPCWSTR, null_mut()), E_INVALIDARG);

            // Invalid/unmapped/malformed UTF-16 event IDs with a live Event handle.
            assert_eq!(SLRegisterWindowsEvent(1usize as LPCWSTR, ev), E_INVALIDARG);
            assert_eq!(SLUnregisterWindowsEvent(1usize as LPCWSTR, ev), E_INVALIDARG);
            assert_eq!(SLRegisterWindowsEvent([0xD800, 0].as_ptr(), ev), E_INVALIDARG);
            assert_eq!(SLUnregisterWindowsEvent([0xDC00, 0].as_ptr(), ev), E_INVALIDARG);

            // Unknown or wrong-case event IDs return SL_E_INVALID_EVENT_ID.
            for bad in [invalid.as_ptr(), empty.as_ptr(), upper.as_ptr()] {
                assert_eq!(SLRegisterWindowsEvent(bad, ev), SL_E_INVALID_EVENT_ID);
                assert_eq!(SLUnregisterWindowsEvent(bad, ev), SL_E_INVALID_EVENT_ID);
            }

            // Non-event handles (HSLC session, Mutex, bogus handle) fail with E_INVALIDARG.
            for bad_h in [session, mutex, 0x1234usize as HANDLE] {
                assert_eq!(SLRegisterWindowsEvent(policy.as_ptr(), bad_h), E_INVALIDARG);
                assert_eq!(SLUnregisterWindowsEvent(policy.as_ptr(), bad_h), E_INVALIDARG);
            }

            // Odd-aligned (+1 byte) wide event ID succeeds for register and unregister.
            let mut odd_buf = [0xAAu8; 96];
            let byte_len = policy.len() * 2;
            std::ptr::copy_nonoverlapping(
                policy.as_ptr().cast::<u8>(),
                odd_buf.as_mut_ptr().add(1),
                byte_len,
            );
            let odd_ptr = odd_buf.as_ptr().add(1).cast::<u16>();
            assert_eq!(SLRegisterWindowsEvent(odd_ptr, ev), S_OK);
            assert_eq!(SLUnregisterWindowsEvent(odd_ptr, ev), S_OK);
            assert_eq!((odd_buf[0], odd_buf[1 + byte_len]), (0xAA, 0xAA));

            // Guard-page boundary: terminated string at RW page end succeeds;
            // unterminated string straddling into PAGE_NOACCESS fails safely with E_INVALIDARG.
            let pages = VirtualAlloc(
                null_mut(),
                0x8000,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!pages.is_null());
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(pages.add(0x4000).cast(), 0x4000, PAGE_NOACCESS, &mut old_prot),
                FALSE
            );

            let at_end = pages.add(0x4000 - byte_len);
            std::ptr::copy_nonoverlapping(policy.as_ptr().cast::<u8>(), at_end, byte_len);
            assert_eq!(SLRegisterWindowsEvent(at_end.cast(), ev), S_OK);
            assert_eq!(SLUnregisterWindowsEvent(at_end.cast(), ev), S_OK);

            // Drop the trailing NUL so scanning reaches the PAGE_NOACCESS guard page.
            let unterminated = pages.add(0x4000 - (byte_len - 2));
            std::ptr::copy_nonoverlapping(
                policy.as_ptr().cast::<u8>(),
                unterminated,
                byte_len - 2,
            );
            assert_eq!(SLRegisterWindowsEvent(unterminated.cast(), ev), E_INVALIDARG);
            assert_eq!(SLUnregisterWindowsEvent(unterminated.cast(), ev), E_INVALIDARG);
            assert_eq!(
                SLRegisterWindowsEvent(pages.add(0x4000).cast(), ev),
                E_INVALIDARG
            );
            assert_eq!(
                SLUnregisterWindowsEvent(pages.add(0x4000).cast(), ev),
                E_INVALIDARG
            );

            assert_eq!(last_error(), 0x1750_2222);

            assert_ne!(VirtualFree(pages.cast(), 0, MEM_RELEASE), FALSE);
            assert_ne!(CloseHandle(mutex), FALSE);
            assert_ne!(CloseHandle(ev), FALSE);
            assert_eq!(slc::SLClose(session), S_OK);
        }
    }
}
