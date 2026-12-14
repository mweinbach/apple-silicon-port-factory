//! Retail Windows 10 x64 `ktmw32.dll` guest-local private transaction exports
//! (`PrivCreateTransaction`, `PrivIsLogWritableTransactionManager`) backed
//! strictly by the in-process KTM engine (`super::KtmTransactionObj`,
//! `super::uow_registry`, `super::engine::KtmTransactionManagerObj`).
//!
//! # Static factual ABI evidence
//! Verified read-only via `llvm-objdump -p` and `-d --no-show-raw-insn` against
//! Microsoft x64 `ktmw32.dll`
//! (SHA-256 `6df4a653e70922fc6eda2a9f3967db2e0088aab4da97af7833033fac4c65fac1`):
//!
//! - `PrivCreateTransaction` (ord `#26`, RVA `0x2260`):
//!   `HANDLE WINAPI PrivCreateTransaction(LPSECURITY_ATTRIBUTES lpTransactionAttributes,
//!   LPGUID UOW, DWORD CreateOptions, DWORD IsolationLevel, DWORD IsolationFlags,
//!   DWORD Timeout, LPWSTR Description)`.
//!   `CreateTransaction` (`0x15f0`) rejects non-NULL `UOW` (`rdx`) with
//!   `ERROR_INVALID_PARAMETER` (`0x57`) and tail-jumps to `PrivCreateTransaction`.
//!   `PrivCreateTransaction` builds `OBJECT_ATTRIBUTES` from `lpTransactionAttributes`
//!   (`+0x08` `lpSecurityDescriptor`, `+0x10` `bInheritHandle != 0 -> OBJ_INHERIT`),
//!   maps `Timeout == 0 || Timeout == INFINITE` to `NULL` (else `-(Timeout as i64) * 10_000`),
//!   initializes `UNICODE_STRING` via `ntdll!RtlInitUnicodeStringEx` when `Description != NULL`,
//!   and calls `ntdll!NtCreateTransaction(..., TRANSACTION_ALL_ACCESS (0x1f003f), &oa, UOW, ...)`.
//!   On `NT_SUCCESS`, sets `LastError` to `ERROR_ALREADY_EXISTS` (`0xb7`) if
//!   `STATUS_OBJECT_NAME_EXISTS` (`0x40000000`) else `ERROR_SUCCESS` (`0`), and returns the
//!   transaction handle; on failure sets `RtlNtStatusToDosError(status)` and returns
//!   `INVALID_HANDLE_VALUE`.
//!
//! - `PrivIsLogWritableTransactionManager` (ord `#27`, RVA `0x23d0`):
//!   `BOOL WINAPI PrivIsLogWritableTransactionManager(HANDLE TransactionManagerHandle)`.
//!   Calls `ntdll!NtSetInformationTransactionManager(TransactionManagerHandle,
//!   TransactionManagerOnlineProbeInformation (3), NULL, 0)`. Returns `TRUE` (`1`) without
//!   modifying `LastError` on `NT_SUCCESS`; on failure sets `RtlNtStatusToDosError(status)`
//!   and returns `FALSE` (`0`).
//!
//! # Intentionally withheld Wine 12 exceptions (3 exports remain stubs)
//! - `PrivPropagationComplete` (ord `#28`, RVA `0x2420`,
//!   `(HANDLE ResourceManagerHandle, ULONG RequestCookie, ULONG BufferLength, PVOID Buffer) -> BOOL`
//!   -> `ntdll!NtPropagationComplete`): completes a kernel-issued distributed-transaction
//!   propagation `RequestCookie` on a Communication Resource Manager (`RESOURCE_MANAGER_COMMUNICATION`).
//!   Because `engine::create_rm` explicitly rejects `RESOURCE_MANAGER_COMMUNICATION` with
//!   `ERROR_NOT_SUPPORTED` and no local KTM API generates propagation cookies, any honest
//!   route would be failure-only and accepting invented cookies would be inert.
//! - `PrivPropagationFailed` (ord `#29`, RVA `0x2470`,
//!   `(HANDLE ResourceManagerHandle, ULONG RequestCookie) -> BOOL`
//!   -> `ntdll!NtPropagationFailed(rcx, edx, 0)`): aborts a pending CRM propagation
//!   `RequestCookie` (passing `PropStatus = 0` in `r8d`). Withheld for the same reason.
//! - `PrivRegisterProtocolAddressInformation` (ord `#30`, RVA `0x24c0`,
//!   `(HANDLE ResourceManager, LPGUID ProtocolId, ULONG ProtocolInformationSize,
//!   PVOID ProtocolInformation, ULONG CreateOptions) -> BOOL`
//!   -> `ntdll!NtRegisterProtocolAddressInformation`): registers a distributed-transaction
//!   protocol endpoint blob on a Communication Resource Manager. `RESOURCE_MANAGER_COMMUNICATION`
//!   is unsupported (`ERROR_NOT_SUPPORTED`) and no `ktmw32.dll` or `ntdll` export queries or
//!   triggers propagation over registered protocol addresses, so implementing it on non-CRM
//!   handles would be an inert write-only sink or failure-only.
//!
//! # Scope and limitations
//! - Purely guest-local in-process KTM objects (`KtmTransactionObj`, `KtmTransactionManagerObj`);
//!   zero host filesystem/log/network/identity/policy access.
//! - `PrivCreateTransaction` accepts caller-supplied UOW GUIDs (rejecting live UOW collisions
//!   with `ERROR_ALREADY_EXISTS`), enforces checked unaligned reads on all guest pointers,
//!   truncates descriptions to `MAX_TRANSACTION_DESCRIPTION_LENGTH` (64 chars), and does not
//!   implement TxF/MSDTC distributed promotion.
//! - `PrivIsLogWritableTransactionManager` probes the in-process TM durability state: durable
//!   log-backed TMs return `TRUE`, volatile TMs return `FALSE` (`ERROR_TM_VOLATILE`), and
//!   invalid/non-TM/closed handles return `FALSE` (`ERROR_INVALID_HANDLE`).
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::mem::size_of;
use std::ptr;
use std::sync::Arc;

use crate::handles;
use crate::kernel32::memory::{inaccessible, read_terminated_text};
use crate::teb::set_last_error;
use crate::types::err::{
    ERROR_ALREADY_EXISTS, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_NOACCESS,
    ERROR_NOT_SUPPORTED, ERROR_SUCCESS,
};
use crate::types::{BOOL, FALSE, HANDLE, INFINITE, INVALID_HANDLE_VALUE, LPCWSTR, TRUE};

use super::engine::KtmTransactionManagerObj;
use super::{
    uow_registry, KtmTransactionObj, HANDLE_FLAG_INHERIT, MAX_TRANSACTION_DESCRIPTION_LENGTH,
    SECURITY_ATTRIBUTES, TRANSACTION_MAXIMUM_OPTION,
};

/// `RtlNtStatusToDosError(STATUS_NAME_TOO_LONG)` for descriptions exceeding
/// `UNICODE_STRING` capacity (`RtlInitUnicodeStringEx` 32,767-WCHAR limit).
const ERROR_FILENAME_EXCED_RANGE: u32 = 206;
const MAX_UNICODE_STRING_UNITS: usize = 32_768;

/// Retail `ktmw32.dll` ordinal `#26` (`PrivCreateTransaction`, RVA `0x2260`).
///
/// Creates a guest-local KTM transaction object, optionally using a caller-supplied
/// non-zero UOW GUID. Rejects live UOW collisions with `ERROR_ALREADY_EXISTS`.
pub unsafe extern "win64" fn PrivCreateTransaction(
    lpTransactionAttributes: *const SECURITY_ATTRIBUTES,
    UOW: *const u8,
    CreateOptions: u32,
    IsolationLevel: u32,
    IsolationFlags: u32,
    Timeout: u32,
    Description: LPCWSTR,
) -> HANDLE {
    if (CreateOptions & !TRANSACTION_MAXIMUM_OPTION) != 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return INVALID_HANDLE_VALUE;
    }

    let handle_flags = if !lpTransactionAttributes.is_null() {
        if inaccessible(
            lpTransactionAttributes as usize,
            size_of::<SECURITY_ATTRIBUTES>(),
            false,
        )
        .is_some()
        {
            set_last_error(ERROR_NOACCESS);
            return INVALID_HANDLE_VALUE;
        }
        let attrs = lpTransactionAttributes.read_unaligned();
        if !attrs.lpSecurityDescriptor.is_null() {
            set_last_error(ERROR_NOT_SUPPORTED);
            return INVALID_HANDLE_VALUE;
        }
        let inherit = attrs.bInheritHandle;
        if inherit != FALSE {
            HANDLE_FLAG_INHERIT
        } else {
            0
        }
    } else {
        0
    };

    let caller_uow = if !UOW.is_null() {
        if inaccessible(UOW as usize, 16, false).is_some() {
            set_last_error(ERROR_NOACCESS);
            return INVALID_HANDLE_VALUE;
        }
        let mut g = [0u8; 16];
        ptr::copy_nonoverlapping(UOW, g.as_mut_ptr(), 16);
        if g == [0u8; 16] {
            None
        } else {
            Some(g)
        }
    } else {
        None
    };

    let desc = if !Description.is_null() {
        match read_terminated_text(Description as usize, true, MAX_UNICODE_STRING_UNITS) {
            Ok(s) => s.chars().take(MAX_TRANSACTION_DESCRIPTION_LENGTH).collect(),
            Err(ERROR_NOACCESS) => {
                set_last_error(ERROR_NOACCESS);
                return INVALID_HANDLE_VALUE;
            }
            Err(_) => {
                set_last_error(ERROR_FILENAME_EXCED_RANGE);
                return INVALID_HANDLE_VALUE;
            }
        }
    } else {
        String::new()
    };

    let uow = caller_uow.unwrap_or_else(crate::misc::new_guid);
    let effective_timeout = if Timeout == 0 { INFINITE } else { Timeout };

    let obj = Arc::new(KtmTransactionObj::new(
        uow,
        CreateOptions,
        IsolationLevel,
        IsolationFlags,
        effective_timeout,
        desc,
    ));

    {
        let mut reg = uow_registry().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = reg.get(&uow) {
            if existing.strong_count() > 0 {
                set_last_error(ERROR_ALREADY_EXISTS);
                return INVALID_HANDLE_VALUE;
            }
            reg.remove(&uow);
        }
        reg.insert(uow, Arc::downgrade(&obj));
    }

    let handle = handles::insert_with_flags(obj, handle_flags);
    set_last_error(ERROR_SUCCESS);
    handle
}

/// Retail `ktmw32.dll` ordinal `#27` (`PrivIsLogWritableTransactionManager`, RVA `0x23d0`).
///
/// Probes whether the transaction manager's log stream is writable
/// (`TransactionManagerOnlineProbeInformation`). Returns `TRUE` for durable
/// log-backed TMs without altering `LastError`, `FALSE` (`ERROR_TM_VOLATILE`)
/// for volatile TMs, and `FALSE` (`ERROR_INVALID_HANDLE`) for invalid or non-TM handles.
pub unsafe extern "win64" fn PrivIsLogWritableTransactionManager(
    TransactionManagerHandle: HANDLE,
) -> BOOL {
    if TransactionManagerHandle.is_null() || TransactionManagerHandle == INVALID_HANDLE_VALUE {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let Some(tm) = handles::get_as::<KtmTransactionManagerObj>(TransactionManagerHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if let Err(err) = tm.probe_log() {
        set_last_error(err);
        return FALSE;
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::super::ERROR_TM_VOLATILE;
    use super::*;
    use crate::kernel32::threads::{GetHandleInformation, WaitForSingleObject};
    use crate::strings::{from_wide, to_wide_z};
    use crate::teb::last_error;
    use crate::types::{LPVOID, WAIT_OBJECT_0};

    use super::super::{
        CommitComplete, CommitTransactionAsync, CreateEnlistment, CreateResourceManager,
        CreateTransactionManager, GetNotificationResourceManager, GetTransactionId,
        GetTransactionInformation, GetTransactionManagerId, OpenTransaction,
        OpenTransactionManager, OpenTransactionManagerById, PrepareComplete,
        RecoverTransactionManager, RenameTransactionManager, RollbackTransaction,
        RollforwardTransactionManager, ERROR_TRANSACTION_NOT_FOUND, RESOURCE_MANAGER_VOLATILE,
        TRANSACTION_DO_NOT_PROMOTE, TRANSACTION_MANAGER_VOLATILE, TRANSACTION_NOTIFICATION,
        TRANSACTION_NOTIFY_COMMIT, TRANSACTION_NOTIFY_PREPARE, TRANSACTION_NOTIFY_ROLLBACK,
        TRANSACTION_OUTCOME_ABORTED, TRANSACTION_OUTCOME_COMMITTED,
        TRANSACTION_OUTCOME_UNDETERMINED,
    };

    #[test]
    fn retail_exports_registered_and_withheld_stay_stubs() {
        for (name, expected) in [
            ("PrivCreateTransaction", PrivCreateTransaction as *const ()),
            (
                "PrivIsLogWritableTransactionManager",
                PrivIsLogWritableTransactionManager as *const (),
            ),
        ] {
            let ptr = crate::lookup("ktmw32.dll", name).expect(name);
            assert_eq!(ptr, expected, "{name}");
            assert!(!crate::is_wine_stub(ptr), "{name} must not be wine stub");
        }

        for withheld in [
            "PrivPropagationComplete",
            "PrivPropagationFailed",
            "PrivRegisterProtocolAddressInformation",
        ] {
            let ptr = crate::lookup("ktmw32.dll", withheld).expect(withheld);
            assert!(crate::is_wine_stub(ptr), "{withheld} must stay wine stub");
        }
    }

    #[test]
    fn priv_create_transaction_uow_unaligned_and_2pc_lifecycle() {
        unsafe {
            let custom_uow: [u8; 16] = [
                0x71, 0x62, 0x53, 0x44, 0x35, 0x26, 0x17, 0x08, 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE,
                0xF0, 0x12,
            ];
            // Odd-aligned UOW, SECURITY_ATTRIBUTES, and UTF-16 Description inputs.
            let mut uow_raw = [0xCCu8; 20];
            uow_raw[1..17].copy_from_slice(&custom_uow);
            assert_eq!(
                super::super::CreateTransaction(
                    ptr::null(),
                    custom_uow.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    ptr::null()
                ),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            let sa_val = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: ptr::null_mut(),
                bInheritHandle: TRUE,
            };
            let mut sa_raw = [0xAAu8; size_of::<SECURITY_ATTRIBUTES>() + 4];
            ptr::copy_nonoverlapping(
                (&sa_val as *const SECURITY_ATTRIBUTES).cast::<u8>(),
                sa_raw.as_mut_ptr().add(1),
                size_of::<SECURITY_ATTRIBUTES>(),
            );

            let desc_w = to_wide_z("RetailPrivTx");
            let mut desc_raw = vec![0x55u8; desc_w.len() * 2 + 4];
            ptr::copy_nonoverlapping(
                desc_w.as_ptr().cast::<u8>(),
                desc_raw.as_mut_ptr().add(1),
                desc_w.len() * 2,
            );

            set_last_error(ERROR_INVALID_PARAMETER);
            let h1 = PrivCreateTransaction(
                sa_raw.as_ptr().add(1).cast::<SECURITY_ATTRIBUTES>(),
                uow_raw.as_ptr().add(1),
                TRANSACTION_DO_NOT_PROMOTE,
                0x123,
                0x45,
                4321,
                desc_raw.as_ptr().add(1).cast::<u16>(),
            );
            assert_ne!(h1, INVALID_HANDLE_VALUE);
            assert_eq!(last_error(), ERROR_SUCCESS);

            // Inheritable handle flag propagated from odd-aligned SECURITY_ATTRIBUTES.
            let mut hflags = 0u32;
            assert_eq!(GetHandleInformation(h1, &mut hflags), TRUE);
            assert_ne!(hflags & HANDLE_FLAG_INHERIT, 0);

            // Exact UOW preserved and discoverable via OpenTransaction.
            let mut got_uow = [0u8; 16];
            assert_eq!(GetTransactionId(h1, got_uow.as_mut_ptr()), TRUE);
            assert_eq!(got_uow, custom_uow);

            let h2 = OpenTransaction(0x0012_003F, custom_uow.as_ptr());
            assert_ne!(h2, INVALID_HANDLE_VALUE);
            assert_ne!(h2, h1);

            let mut outcome = 0u32;
            let mut iso_level = 0u32;
            let mut iso_flags = 0u32;
            let mut timeout = 0u32;
            let mut dbuf = [0u16; 64];
            assert_eq!(
                GetTransactionInformation(
                    h2,
                    &mut outcome,
                    &mut iso_level,
                    &mut iso_flags,
                    &mut timeout,
                    (dbuf.len() * 2) as u32,
                    dbuf.as_mut_ptr(),
                ),
                TRUE
            );
            assert_eq!(outcome, TRANSACTION_OUTCOME_UNDETERMINED);
            assert_eq!(iso_level, 0x123);
            assert_eq!(iso_flags, 0x45);
            assert_eq!(timeout, 4321);
            assert_eq!(from_wide(dbuf.as_ptr()), "RetailPrivTx");

            // Duplicate live UOW is rejected without clobbering the active transaction.
            assert_eq!(
                PrivCreateTransaction(ptr::null(), custom_uow.as_ptr(), 0, 0, 0, 0, ptr::null(),),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_ALREADY_EXISTS);

            // Drive full 2PC enlistment lifecycle on the PrivCreateTransaction handle.
            let tm =
                CreateTransactionManager(ptr::null(), ptr::null(), TRANSACTION_MANAGER_VOLATILE, 0);
            assert_ne!(tm, INVALID_HANDLE_VALUE);
            let rm_guid = [0x91u8; 16];
            let rm = CreateResourceManager(
                ptr::null(),
                rm_guid.as_ptr(),
                RESOURCE_MANAGER_VOLATILE,
                tm,
                ptr::null(),
            );
            assert_ne!(rm, INVALID_HANDLE_VALUE);
            let en = CreateEnlistment(
                ptr::null(),
                rm,
                h1,
                TRANSACTION_NOTIFY_PREPARE
                    | TRANSACTION_NOTIFY_COMMIT
                    | TRANSACTION_NOTIFY_ROLLBACK,
                0,
                0xBEEF as LPVOID,
            );
            assert_ne!(en, INVALID_HANDLE_VALUE);

            assert_eq!(CommitTransactionAsync(h1), TRUE);
            let mut notif = TRANSACTION_NOTIFICATION {
                TransactionKey: 0,
                TransactionNotification: 0,
                _pad0: 0,
                TmVirtualClock: 0,
                ArgumentLength: 0,
                _pad1: 0,
            };
            let mut ret_len = 0u32;
            assert_eq!(
                GetNotificationResourceManager(
                    rm,
                    &mut notif,
                    size_of::<TRANSACTION_NOTIFICATION>() as u32,
                    0,
                    &mut ret_len,
                ),
                TRUE
            );
            assert_eq!(notif.TransactionNotification, TRANSACTION_NOTIFY_PREPARE);
            assert_eq!(notif.TransactionKey, 0xBEEF);
            assert_eq!(PrepareComplete(en, ptr::null()), TRUE);

            assert_eq!(
                GetNotificationResourceManager(
                    rm,
                    &mut notif,
                    size_of::<TRANSACTION_NOTIFICATION>() as u32,
                    0,
                    &mut ret_len,
                ),
                TRUE
            );
            assert_eq!(notif.TransactionNotification, TRANSACTION_NOTIFY_COMMIT);
            assert_eq!(CommitComplete(en, ptr::null()), TRUE);

            assert_eq!(WaitForSingleObject(h2, 0), WAIT_OBJECT_0);
            assert_eq!(
                GetTransactionInformation(
                    h2,
                    &mut outcome,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                ),
                TRUE
            );
            assert_eq!(outcome, TRANSACTION_OUTCOME_COMMITTED);

            assert!(handles::close(en));
            assert!(handles::close(rm));
            assert!(handles::close(tm));
            assert!(handles::close(h2));
            assert!(handles::close(h1));

            // Once closed, OpenTransaction fails and the UOW can be created anew.
            assert_eq!(
                OpenTransaction(0x0012_003F, custom_uow.as_ptr()),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_TRANSACTION_NOT_FOUND);

            let h_reused =
                PrivCreateTransaction(ptr::null(), custom_uow.as_ptr(), 0, 0, 0, 0, ptr::null());
            assert_ne!(h_reused, INVALID_HANDLE_VALUE);
            assert_eq!(last_error(), ERROR_SUCCESS);
            assert_eq!(
                GetTransactionInformation(
                    h_reused,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    &mut timeout,
                    0,
                    ptr::null_mut(),
                ),
                TRUE
            );
            assert_eq!(timeout, INFINITE);
            assert_eq!(RollbackTransaction(h_reused), TRUE);
            assert_eq!(
                GetTransactionInformation(
                    h_reused,
                    &mut outcome,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                ),
                TRUE
            );
            assert_eq!(outcome, TRANSACTION_OUTCOME_ABORTED);
            assert!(handles::close(h_reused));

            // NULL and all-zero UOW generate distinct non-zero UOWs; >64-char description truncates.
            let long_desc = to_wide_z(&"X".repeat(80));
            let h_null = PrivCreateTransaction(
                ptr::null(),
                ptr::null(),
                0,
                0,
                0,
                INFINITE,
                long_desc.as_ptr(),
            );
            let zero_uow = [0u8; 16];
            let h_zero =
                PrivCreateTransaction(ptr::null(), zero_uow.as_ptr(), 0, 0, 0, 0, ptr::null());
            assert_ne!(h_null, INVALID_HANDLE_VALUE);
            assert_ne!(h_zero, INVALID_HANDLE_VALUE);
            let mut uow_a = [0u8; 16];
            let mut uow_b = [0u8; 16];
            assert_eq!(GetTransactionId(h_null, uow_a.as_mut_ptr()), TRUE);
            assert_eq!(GetTransactionId(h_zero, uow_b.as_mut_ptr()), TRUE);
            assert_ne!(uow_a, [0u8; 16]);
            assert_ne!(uow_b, [0u8; 16]);
            assert_ne!(uow_a, uow_b);
            let mut long_out = [0u16; 80];
            assert_eq!(
                GetTransactionInformation(
                    h_null,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    &mut timeout,
                    (long_out.len() * 2) as u32,
                    long_out.as_mut_ptr(),
                ),
                TRUE
            );
            assert_eq!(timeout, INFINITE);
            assert_eq!(
                from_wide(long_out.as_ptr()).len(),
                MAX_TRANSACTION_DESCRIPTION_LENGTH
            );
            assert!(handles::close(h_null));
            assert!(handles::close(h_zero));
        }
    }

    #[test]
    fn priv_create_transaction_validation_and_bad_pointers() {
        unsafe {
            assert_eq!(
                PrivCreateTransaction(ptr::null(), ptr::null(), 0x2, 0, 0, 0, ptr::null()),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            assert_eq!(
                PrivCreateTransaction(
                    0x10usize as *const SECURITY_ATTRIBUTES,
                    ptr::null(),
                    0,
                    0,
                    0,
                    0,
                    ptr::null(),
                ),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_NOACCESS);

            assert_eq!(
                PrivCreateTransaction(ptr::null(), 0x10usize as *const u8, 0, 0, 0, 0, ptr::null(),),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_NOACCESS);

            assert_eq!(
                PrivCreateTransaction(ptr::null(), ptr::null(), 0, 0, 0, 0, 0x10usize as LPCWSTR,),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_NOACCESS);
        }
    }

    #[test]
    fn priv_is_log_writable_tm_durable_volatile_and_errors() {
        unsafe {
            // Invalid / bogus handles rejected.
            assert_eq!(PrivIsLogWritableTransactionManager(ptr::null_mut()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(
                PrivIsLogWritableTransactionManager(INVALID_HANDLE_VALUE),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(
                PrivIsLogWritableTransactionManager(0xdead_beefusize as HANDLE),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);

            // Volatile TM has no log stream -> ERROR_TM_VOLATILE.
            let vtm =
                CreateTransactionManager(ptr::null(), ptr::null(), TRANSACTION_MANAGER_VOLATILE, 0);
            assert_ne!(vtm, INVALID_HANDLE_VALUE);
            assert_eq!(PrivIsLogWritableTransactionManager(vtm), FALSE);
            assert_eq!(last_error(), ERROR_TM_VOLATILE);

            // Non-TM KTM handles (Tx, RM, Enlistment) rejected with ERROR_INVALID_HANDLE.
            let tx = PrivCreateTransaction(ptr::null(), ptr::null(), 0, 0, 0, 0, ptr::null());
            let rm_guid = [0x92u8; 16];
            let rm = CreateResourceManager(
                ptr::null(),
                rm_guid.as_ptr(),
                RESOURCE_MANAGER_VOLATILE,
                vtm,
                ptr::null(),
            );
            let en = CreateEnlistment(
                ptr::null(),
                rm,
                tx,
                TRANSACTION_NOTIFY_COMMIT | TRANSACTION_NOTIFY_ROLLBACK,
                0,
                ptr::null_mut(),
            );
            assert_ne!(tx, INVALID_HANDLE_VALUE);
            assert_ne!(rm, INVALID_HANDLE_VALUE);
            assert_ne!(en, INVALID_HANDLE_VALUE);
            for non_tm in [tx, rm, en] {
                assert_eq!(PrivIsLogWritableTransactionManager(non_tm), FALSE);
                assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            }
            assert!(handles::close(en));
            assert!(handles::close(rm));
            assert!(handles::close(tx));
            assert!(handles::close(vtm));

            // Durable log-backed TM succeeds without clobbering LastError,
            // across OpenTransactionManager, OpenTransactionManagerById,
            // Recover/Rollforward, and close + rename + reopen.
            let log_a = to_wide_z("C:\\ktm\\retail_writable_a.blf");
            let log_b = to_wide_z("C:\\ktm\\retail_writable_b.blf");
            let tm = CreateTransactionManager(ptr::null(), log_a.as_ptr(), 0, 0);
            assert_ne!(tm, INVALID_HANDLE_VALUE);
            let mut tm_id = [0u8; 16];
            assert_eq!(GetTransactionManagerId(tm, tm_id.as_mut_ptr()), TRUE);

            set_last_error(ERROR_INVALID_PARAMETER);
            assert_eq!(PrivIsLogWritableTransactionManager(tm), TRUE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            let tm_by_log = OpenTransactionManager(log_a.as_ptr(), 0, 0);
            let tm_by_id = OpenTransactionManagerById(tm_id.as_ptr(), 0, 0);
            assert_ne!(tm_by_log, INVALID_HANDLE_VALUE);
            assert_ne!(tm_by_id, INVALID_HANDLE_VALUE);
            assert_eq!(PrivIsLogWritableTransactionManager(tm_by_log), TRUE);
            assert_eq!(PrivIsLogWritableTransactionManager(tm_by_id), TRUE);

            assert_eq!(RecoverTransactionManager(tm), TRUE);
            let target: i64 = 42;
            assert_eq!(RollforwardTransactionManager(tm, &target), TRUE);
            assert_eq!(PrivIsLogWritableTransactionManager(tm), TRUE);

            assert!(handles::close(tm_by_id));
            assert!(handles::close(tm_by_log));
            assert!(handles::close(tm));

            // Closed TM handle must be rejected.
            assert_eq!(PrivIsLogWritableTransactionManager(tm), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);

            // Rename closed durable TM and reopen -> still writable.
            assert_eq!(
                RenameTransactionManager(log_b.as_ptr(), tm_id.as_ptr()),
                TRUE
            );
            let tm_reopened = OpenTransactionManager(log_b.as_ptr(), 0, 0);
            assert_ne!(tm_reopened, INVALID_HANDLE_VALUE);
            assert_eq!(PrivIsLogWritableTransactionManager(tm_reopened), TRUE);
            assert!(handles::close(tm_reopened));
        }
    }
}
