//! Verified guest-local Win64 `odbc32.dll` per-handle recursive locking
//! (`LockHandle`) and reassessment of the remaining 9 Wine 12 `odbc32.dll`
//! stub rows in `db/wine12_exports.tsv`.
//!
//! # Implemented export (1 `odbc32.dll` named-only export)
//! - `odbc32!LockHandle(handle: SQLHANDLE, handle_type: SQLINTEGER, lock: BOOL)`
//!   (Wine `odbc32.spec`: `@ stub LockHandle`, named-only `-`; retail Windows 10/11
//!   x64 `odbc32.dll` `sha256: 21ae45c7309de6a03122a36afd4798c4274c738e1c9d3ab6671ef97ee1abb5d2`,
//!   ImageBase `0x180000000`, ord `#89`, RVA `0x41560`; MinGW `lib32/odbc32.def`
//!   `LockHandle@12`; imported by retail x64 `odbccr32.dll` at IAT `0x180010418`,
//!   called at `0x180009154` with `edx=3, r8d=1` and `0x180009257` with `edx=3, r8d=0`).
//!   - **ABI**: 3 integer/pointer arguments (`rcx = SQLHANDLE`, `edx = 32-bit handle_type`,
//!     `r8d = BOOL fLock`), returning `void`. Retail `0x18004156d..0x18004157f` uses 32-bit
//!     `subl`/`cmpl` on `%edx` accepting strictly `1..=4` (`SQL_HANDLE_ENV`, `SQL_HANDLE_DBC`,
//!     `SQL_HANDLE_STMT`, `SQL_HANDLE_DESC`) and ignoring any other 32-bit value.
//!   - **Ordinal discipline**: kept **named-only** in `odbc32::ORDINALS` because Wine 12
//!     assigns ordinal `#89` to `ODBCSharedPerfMon` while retail Win10/11 x64 assigns
//!     `#89` to `LockHandle`. Never introduces a conflicting ordinal mapping.
//!   - **Retail contract & live handle consumers**: in retail `odbc32.dll`, `LockHandle`
//!     dispatches `edx == 1..=4` to the exact same per-handle recursive critical sections
//!     entered/left by `CheckLockHandle` (`0x18003a6f0`) and `UnlockHandle` (`0x18003d3e8`)
//!     across public `SQL*` handle entry points. This module maintains a bounded
//!     guest-local per-handle recursive lock table backed
//!     by `Mutex` + `Condvar`, validated against `odbc_state().handles` without ever
//!     holding `odbc_state()` across a wait, and consumed directly by live `odbc32.rs`
//!     handle operations via [`lock_handle_guard`], [`lock_any_handle_guard`], and
//!     [`retire_handles`] on `SQLFreeHandle`.
//!
//! # Audited remaining `odbc32.dll` Wine 12 stub rows intentionally withheld (8 rows)
//! Verified via read-only `xcrun llvm-objdump -p -d --no-show-raw-insn` and public
//! CodeView symbols (`ODBC32.pdb`) against retail x64 `odbc32.dll`, `odbccr32.dll`
//! (`sha256: 0304354315a933513309e2704b1cc80aa622461b3ceda0cb903e8813d9519472`),
//! `odbccu32.dll` (`sha256: 0129ec12e620e931032dd80bad27941e1a4076f0c8f8280624c2745f094bc610`),
//! `odbccp32.dll`, and MinGW `lib32/odbc32.def` + `lib-common/odbc32.def`:
//! - `CursorLibLockDbc` (`#81`, RVA `0x28330`), `CursorLibLockDesc` (`#82`, RVA `0x28380`),
//!   `CursorLibLockStmt` (`#83`, RVA `0x283d0`): NOT mutexes. All three swap private
//!   cursor-library vs underlying-driver handle slots (`+0x20/+0x30`, `+0x78/+0x88`,
//!   `+0x68/+0x78`, helper `0x18006091c`) and tail-jump to `SwapCursorFuncs` (`0x18002ac50`),
//!   toggling bit `0x20` of `pDrv+0xc8` and swapping driver vtable `pDrv+0xa8`. Guest
//!   `odbccu32.rs` forwards directly to `odbc32.rs` with no external cursor-library
//!   interception table; implementing these would be a no-op or fabricated state.
//! - `ODBCSharedPerfMon` (Wine `#89`) and `ODBCSharedVSFlag` (Wine `#90`): legacy MDAC 2.x
//!   32-bit `.sdata` `DWORD` data exports (undecorated in `lib32/odbc32.def`; replaced in
//!   Vista+ x64 by `GetODBCSharedData` returning `{fTrace(+0), fVSFlag(+4), fPerfMon(+8)}`,
//!   consumed by `odbccp32.dll` at `0x180012922..0x18001292d`). Both directly conflict with
//!   retail Win10/11 x64 ordinals (`#89` = function `LockHandle`, `#90` = function
//!   `ODBCInternalConnectW`); additionally `fVSFlag` (`+0x04`) has zero readers anywhere in
//!   retail Windows 10/11 `odbc32.dll` (only zero-initialized at `0x18000a73c`).
//! - `VRetrieveDriverErrorsRowCol` (Wine `-`, retail `#99`, RVA `0x0b010`, `lib32` `@24`):
//!   dereferences private internal driver-handle struct `pDrv = *(pDrvHandle + 0xb0)` and
//!   invokes external ODBC driver vtable slot `pDrv->pfnTable->pfnSQLGetDiagFieldW` (`+0x218`).
//!   Guest `odbc32.rs` uses the built-in SQLite driver with direct diagnostic queue insertion
//!   and has no external driver vtables.
//!
//! # Scope and limits
//! - Strictly guest-local: no host filesystem, host identity, network, or hardware access.
//! - Lock-order invariant: `odbc_state()` is never held while waiting on the per-handle
//!   `Condvar`, and the handle-lock mutex is never held while acquiring `odbc_state()`.
//! - Entries exist only while actively locked or waited on, bounded by live handles,
//!   and retired deterministically when handles are freed via `SQLFreeHandle`.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::collections::HashMap;
use std::sync::{Condvar, Mutex, OnceLock};
use std::thread::ThreadId;

use crate::types::BOOL;

use super::{
    odbc_state, SQLHANDLE, SQLINTEGER, SQLSMALLINT, SQL_HANDLE_DBC, SQL_HANDLE_DESC,
    SQL_HANDLE_ENV, SQL_HANDLE_STMT,
};

pub(super) const MAX_HANDLES: usize = 65_536;

#[derive(Debug, Default)]
struct HandleLockEntry {
    owner: Option<ThreadId>,
    depth: u64,
    waiters: usize,
}

#[derive(Debug, Default)]
struct HandleLockTable {
    entries: HashMap<usize, HandleLockEntry>,
}

fn lock_table() -> &'static (Mutex<HandleLockTable>, Condvar) {
    static TABLE: OnceLock<(Mutex<HandleLockTable>, Condvar)> = OnceLock::new();
    TABLE.get_or_init(|| (Mutex::new(HandleLockTable::default()), Condvar::new()))
}

#[inline]
fn parse_handle_type(raw: SQLINTEGER) -> Option<SQLSMALLINT> {
    match raw {
        1 => Some(SQL_HANDLE_ENV),
        2 => Some(SQL_HANDLE_DBC),
        3 => Some(SQL_HANDLE_STMT),
        4 => Some(SQL_HANDLE_DESC),
        _ => None,
    }
}

/// Validates that `id` is currently allocated in `odbc_state().handles` and,
/// when `expected_type` is `Some`, matches that exact ODBC handle type.
/// Releases `odbc_state()` immediately before returning.
fn handle_is_live(id: usize, expected_type: Option<SQLSMALLINT>) -> bool {
    if id == 0 {
        return false;
    }
    let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    match st.handles.get(&id) {
        Some(obj) => expected_type.is_none_or(|ty| obj.handle_type() == ty),
        None => false,
    }
}

fn acquire_handle_lock(id: usize, expected_type: Option<SQLSMALLINT>) -> bool {
    // Serialize registration with removal. Otherwise a stale caller could
    // create a new entry after the final retirement notification.
    let state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    if !state.handles.get(&id).is_some_and(|h| expected_type.is_none_or(|ty| h.handle_type() == ty)) {
        return false;
    }
    let me = std::thread::current().id();
    let (mu, cv) = lock_table();
    let mut table = mu.lock().unwrap_or_else(|e| e.into_inner());
    drop(state);

    if let Some(entry) = table.entries.get_mut(&id) {
        if entry.owner == Some(me) {
            // Recursion is a counter, not a new allocation. Ignoring an
            // acquisition would allow a later unlock to release too early.
            entry.depth += 1;
            return true;
        }
        if entry.owner.is_none() {
            entry.owner = Some(me);
            entry.depth = 1;
            return true;
        }
        entry.waiters = entry.waiters.saturating_add(1);
    } else {
        table.entries.insert(
            id,
            HandleLockEntry {
                owner: Some(me),
                depth: 1,
                waiters: 0,
            },
        );
        return true;
    }

    loop {
        table = cv.wait(table).unwrap_or_else(|e| e.into_inner());
        let Some(entry) = table.entries.get_mut(&id) else {
            return false;
        };
        if entry.owner.is_none() {
            entry.waiters = entry.waiters.saturating_sub(1);
            entry.owner = Some(me);
            entry.depth = 1;
            return true;
        }
    }
}

/// Called under odbc_state(). New acquisitions need that lock first.
/// A queued waiter can still inherit a released child lock, so include
/// handoffs. Never wait on a child while holding the parent or state.
pub(super) fn busy_children(mut ids: impl Iterator<Item = usize>) -> bool {
    let me = std::thread::current().id();
    let table = lock_table().0.lock().unwrap_or_else(|e| e.into_inner());
    ids.any(|id| table.entries.get(&id).is_some_and(|e| e.owner != Some(me)))
}

fn release_handle_lock(id: usize) {
    if id == 0 {
        return;
    }
    let me = std::thread::current().id();
    let (mu, cv) = lock_table();
    let mut table = mu.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = table.entries.get_mut(&id) else {
        return;
    };
    if entry.owner != Some(me) || entry.depth == 0 {
        return;
    }
    entry.depth -= 1;
    if entry.depth == 0 {
        entry.owner = None;
        if entry.waiters == 0 {
            table.entries.remove(&id);
        }
        cv.notify_all();
    }
}

/// RAII guard for live `odbc32` handle operations (`CheckLockHandle` /
/// `UnlockHandle` equivalent). Re-entrant on the thread already holding
/// `LockHandle` and blocking across threads until the handle lock is released.
pub(super) struct HandleLockGuard {
    id: Option<usize>,
}

impl HandleLockGuard {
    #[inline]
    fn none() -> Self {
        Self { id: None }
    }
}

impl Drop for HandleLockGuard {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            release_handle_lock(id);
        }
    }
}

/// Acquires the per-handle recursive lock for a live handle matching
/// `handle_type`, returning a guard that releases one level on drop.
/// Returns a no-op guard for `NULL`, invalid `handle_type`, or unknown handles
/// so the caller's existing `SQL_INVALID_HANDLE` validation runs unchanged.
pub(super) fn lock_handle_guard(handle: SQLHANDLE, handle_type: SQLSMALLINT) -> HandleLockGuard {
    if handle.is_null() {
        return HandleLockGuard::none();
    }
    let Some(ty) = parse_handle_type(handle_type as SQLINTEGER) else {
        return HandleLockGuard::none();
    };
    let id = handle as usize;
    if acquire_handle_lock(id, Some(ty)) {
        HandleLockGuard { id: Some(id) }
    } else {
        HandleLockGuard::none()
    }
}

/// Acquires the per-handle recursive lock for any live ODBC handle regardless
/// of handle type (used by handle-generic consumers such as `PostComponentError`,
/// `SearchStatusCode`, and `VFreeErrors`).
pub(super) fn lock_any_handle_guard(handle: SQLHANDLE) -> HandleLockGuard {
    if handle.is_null() {
        return HandleLockGuard::none();
    }
    let id = handle as usize;
    if acquire_handle_lock(id, None) {
        HandleLockGuard { id: Some(id) }
    } else {
        HandleLockGuard::none()
    }
}

/// Retires per-handle lock entries for handles freed by `SQLFreeHandle`,
/// waking any blocked waiters so they observe the handle as freed and
/// preventing unbounded state growth. The caller holds `odbc_state()`,
/// matching the order in acquire_handle_lock. IDs are never recycled, so
/// waiters can recognize a retired lock by its absence.
pub(super) fn retire_handles(ids: &[usize]) {
    if ids.is_empty() {
        return;
    }
    let (mu, cv) = lock_table();
    let mut table = mu.lock().unwrap_or_else(|e| e.into_inner());
    let mut woke = false;
    for &id in ids {
        woke |= table.entries.remove(&id).is_some_and(|entry| entry.waiters != 0);
    }
    if woke {
        cv.notify_all();
    }
}

// ---------------------------------------------------------------------------
// Exported Win64 API (re-exported via misc/odbc32.rs `// @exports LockHandle`)
// ---------------------------------------------------------------------------

/// `void WINAPI LockHandle(SQLHANDLE hHandle, SQLINTEGER fHandleType, BOOL fLock)`
///
/// Acquires (`lock != 0`) or releases (`lock == 0`) the ODBC Driver Manager's
/// recursive per-handle critical section for `handle` when `handle_type` is
/// `1..=4` (`SQL_HANDLE_ENV`, `SQL_HANDLE_DBC`, `SQL_HANDLE_STMT`,
/// `SQL_HANDLE_DESC`) and matches the live handle in `odbc_state()`.
pub unsafe extern "win64" fn LockHandle(
    handle: SQLHANDLE,
    handle_type: SQLINTEGER,
    lock: BOOL,
) {
    if handle.is_null() {
        return;
    }
    let Some(ty) = parse_handle_type(handle_type) else {
        return;
    };
    let id = handle as usize;
    if lock != 0 {
        let _ = acquire_handle_lock(id, Some(ty));
    } else if handle_is_live(id, Some(ty)) {
        release_handle_lock(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::ptr::{null_mut, read_unaligned};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use crate::misc::odbc32::retail::{
        PostComponentError, PostComponentErrorParams, SearchStatusCode, VFreeErrors,
        ValidateErrorQueue,
    };
    use crate::misc::odbc32::{
        SQLAllocHandle, SQLCancel, SQLDisconnect, SQLDriverConnectW, SQLEndTran, SQLExecDirectW,
        SQLFreeHandle, SQLGetConnectAttr, SQLGetDescField, SQLGetDiagRecW, SQLGetEnvAttr,
        SQLGetStmtAttr, SQLSetConnectAttr, SQLSetDescField, SQLSetEnvAttr, SQLPOINTER, SQLRETURN,
        SQL_ATTR_APP_ROW_DESC, SQL_ATTR_LOGIN_TIMEOUT, SQL_ATTR_ODBC_VERSION, SQL_COMMIT,
        SQL_DESC_COUNT, SQL_INVALID_HANDLE, SQL_NTS, SQL_OV_ODBC3, SQL_SUCCESS,
    };
    use crate::strings::to_wide_z;
    use crate::types::{FALSE, LPCWSTR, TRUE};

    fn tracked_depth(id: usize) -> Option<(bool, u64)> {
        let (mu, _) = lock_table();
        let table = mu.lock().unwrap_or_else(|e| e.into_inner());
        let me = std::thread::current().id();
        table
            .entries
            .get(&id)
            .map(|e| (e.owner == Some(me), e.depth))
    }

    unsafe fn alloc_full_stack() -> (SQLHANDLE, SQLHANDLE, SQLHANDLE, SQLHANDLE) {
        let mut env: SQLHANDLE = null_mut();
        let mut dbc: SQLHANDLE = null_mut();
        let mut stmt: SQLHANDLE = null_mut();
        let mut desc: SQLHANDLE = null_mut();
        assert_eq!(
            SQLAllocHandle(SQL_HANDLE_ENV, null_mut(), &mut env),
            SQL_SUCCESS
        );
        assert_eq!(
            SQLSetEnvAttr(env, SQL_ATTR_ODBC_VERSION, SQL_OV_ODBC3 as SQLPOINTER, 0),
            SQL_SUCCESS
        );
        assert_eq!(SQLAllocHandle(SQL_HANDLE_DBC, env, &mut dbc), SQL_SUCCESS);
        let conn = to_wide_z("DRIVER={SQLite3 ODBC Driver};DATABASE=:memory:;");
        assert_eq!(
            SQLDriverConnectW(
                dbc,
                null_mut(),
                conn.as_ptr(),
                SQL_NTS as SQLSMALLINT,
                null_mut(),
                0,
                null_mut(),
                0,
            ),
            SQL_SUCCESS
        );
        assert_eq!(SQLAllocHandle(SQL_HANDLE_STMT, dbc, &mut stmt), SQL_SUCCESS);
        assert_eq!(SQLAllocHandle(SQL_HANDLE_DESC, dbc, &mut desc), SQL_SUCCESS);
        (env, dbc, stmt, desc)
    }

    unsafe fn free_full_stack(
        env: SQLHANDLE,
        dbc: SQLHANDLE,
        stmt: SQLHANDLE,
        desc: SQLHANDLE,
    ) {
        assert_eq!(SQLFreeHandle(SQL_HANDLE_DESC, desc), SQL_SUCCESS);
        assert_eq!(SQLFreeHandle(SQL_HANDLE_STMT, stmt), SQL_SUCCESS);
        assert_eq!(SQLDisconnect(dbc), SQL_SUCCESS);
        assert_eq!(SQLFreeHandle(SQL_HANDLE_DBC, dbc), SQL_SUCCESS);
        assert_eq!(SQLFreeHandle(SQL_HANDLE_ENV, env), SQL_SUCCESS);
    }

    #[test]
    fn peer_cannot_retire_locked_automatic_or_explicit_descriptors() {
        unsafe {
            let (env, dbc, stmt, desc) = alloc_full_stack();
            let mut automatic: SQLHANDLE = null_mut();
            assert_eq!(SQLGetStmtAttr(stmt, SQL_ATTR_APP_ROW_DESC,
                (&raw mut automatic).cast(), 0, null_mut()), SQL_SUCCESS);
            assert!(!automatic.is_null());
            for child in [automatic, desc] {
                LockHandle(child, SQL_HANDLE_DESC.into(), TRUE);
                let stmt_id = stmt as usize;
                let dbc_id = dbc as usize;
                let is_automatic = child == automatic;
                std::thread::spawn(move || {
                    if is_automatic {
                        assert_eq!(SQLFreeHandle(SQL_HANDLE_STMT, stmt_id as SQLHANDLE), super::super::SQL_ERROR);
                    }
                    assert_eq!(SQLDisconnect(dbc_id as SQLHANDLE), super::super::SQL_ERROR);
                }).join().unwrap();
                assert_eq!(tracked_depth(child as usize), Some((true, 1)));
                LockHandle(child, SQL_HANDLE_DESC.into(), FALSE);
            }
            free_full_stack(env, dbc, stmt, desc);
        }
    }

    #[test]
    fn deep_recursion_keeps_the_outer_lock() {
        unsafe {
            let mut env = null_mut();
            assert_eq!(SQLAllocHandle(SQL_HANDLE_ENV, null_mut(), &mut env), SQL_SUCCESS);
            LockHandle(env, SQL_HANDLE_ENV.into(), TRUE);
            for _ in 0..1024 {
                LockHandle(env, SQL_HANDLE_ENV.into(), TRUE);
            }
            for _ in 0..1024 {
                LockHandle(env, SQL_HANDLE_ENV.into(), FALSE);
            }
            assert_eq!(tracked_depth(env as usize), Some((true, 1)));
            LockHandle(env, SQL_HANDLE_ENV.into(), FALSE);
            assert_eq!(SQLFreeHandle(SQL_HANDLE_ENV, env), SQL_SUCCESS);
        }
    }

    #[test]
    fn lock_handle_export_registered_named_only_and_withheld_stay_stubs() {
        let ptr = crate::lookup("odbc32.dll", "LockHandle").expect("LockHandle");
        assert_eq!(ptr, LockHandle as *const ());
        assert!(!crate::is_wine_stub(ptr), "LockHandle must not be wine stub");

        // Wine #89 belongs to ODBCSharedPerfMon (conflicting with retail #89 LockHandle).
        let ord89 = crate::lookup_ordinal("odbc32.dll", 89).expect("odbc32 #89");
        assert_ne!(ord89, ptr, "LockHandle must not claim Wine ordinal #89");

        for (ord, withheld) in [
            (Some(81u16), "CursorLibLockDbc"),
            (Some(82), "CursorLibLockDesc"),
            (Some(83), "CursorLibLockStmt"),
            (Some(89), "ODBCSharedPerfMon"),
            (Some(90), "ODBCSharedVSFlag"),
            (None, "VRetrieveDriverErrorsRowCol"),
        ] {
            let p = crate::lookup("odbc32.dll", withheld).expect(withheld);
            if let Some(o) = ord {
                assert_eq!(crate::lookup_ordinal("odbc32.dll", o), Some(p), "{withheld}");
            }
            assert!(crate::is_wine_stub(p), "{withheld} must remain wine stub");
        }
    }

    #[test]
    fn lock_handle_rejects_invalid_mismatched_and_unowned_calls() {
        unsafe {
            let (env, dbc, stmt, desc) = alloc_full_stack();

            // NULL, bogus, and out-of-range 32-bit handle types (including upper-16-bit garbage).
            LockHandle(null_mut(), SQL_HANDLE_ENV as SQLINTEGER, TRUE);
            LockHandle(null_mut(), SQL_HANDLE_ENV as SQLINTEGER, FALSE);
            let bogus = 0xDEAD_BEEFusize as SQLHANDLE;
            LockHandle(bogus, SQL_HANDLE_DBC as SQLINTEGER, TRUE);
            assert_eq!(tracked_depth(bogus as usize), None);

            for bad_ty in [0i32, -1, 5, 0x0001_0001, 0x0002_0002, i32::MIN, i32::MAX] {
                LockHandle(env, bad_ty, TRUE);
                LockHandle(dbc, bad_ty, TRUE);
                assert_eq!(tracked_depth(env as usize), None);
                assert_eq!(tracked_depth(dbc as usize), None);
            }

            // Type mismatches must neither acquire nor release.
            LockHandle(dbc, SQL_HANDLE_ENV as SQLINTEGER, TRUE);
            LockHandle(stmt, SQL_HANDLE_DBC as SQLINTEGER, TRUE);
            LockHandle(desc, SQL_HANDLE_STMT as SQLINTEGER, TRUE);
            LockHandle(env, SQL_HANDLE_DESC as SQLINTEGER, TRUE);
            assert_eq!(tracked_depth(dbc as usize), None);
            assert_eq!(tracked_depth(stmt as usize), None);
            assert_eq!(tracked_depth(desc as usize), None);
            assert_eq!(tracked_depth(env as usize), None);

            // Unbalanced unlock on unlocked handle is a safe no-op.
            LockHandle(dbc, SQL_HANDLE_DBC as SQLINTEGER, FALSE);
            assert_eq!(tracked_depth(dbc as usize), None);

            // Mismatched-type unlock must NOT release an active lock.
            LockHandle(dbc, SQL_HANDLE_DBC as SQLINTEGER, TRUE);
            assert_eq!(tracked_depth(dbc as usize), Some((true, 1)));
            LockHandle(dbc, SQL_HANDLE_ENV as SQLINTEGER, FALSE);
            LockHandle(dbc, 0x0001_0002, FALSE);
            assert_eq!(tracked_depth(dbc as usize), Some((true, 1)));

            // Unauthorized unlock from another thread must NOT release the owner's lock.
            let dbc_raw = dbc as usize;
            let th = std::thread::spawn(move || {
                LockHandle(dbc_raw as SQLHANDLE, SQL_HANDLE_DBC as SQLINTEGER, FALSE);
            });
            th.join().unwrap();
            assert_eq!(tracked_depth(dbc as usize), Some((true, 1)));

            LockHandle(dbc, SQL_HANDLE_DBC as SQLINTEGER, FALSE);
            assert_eq!(tracked_depth(dbc as usize), None);

            free_full_stack(env, dbc, stmt, desc);

            // Freed handle cannot be locked.
            LockHandle(dbc, SQL_HANDLE_DBC as SQLINTEGER, TRUE);
            assert_eq!(tracked_depth(dbc as usize), None);
        }
    }

    #[test]
    fn lock_handle_recursive_reentrancy_and_live_sql_calls_all_handle_types() {
        unsafe {
            let (env, dbc, stmt, desc) = alloc_full_stack();

            // Same-thread recursive locking on ENV, DBC, STMT, DESC + live SQL calls.
            LockHandle(env, SQL_HANDLE_ENV as SQLINTEGER, TRUE);
            LockHandle(env, SQL_HANDLE_ENV as SQLINTEGER, TRUE);
            assert_eq!(tracked_depth(env as usize), Some((true, 2)));
            let mut raw_env = [0xA5u8; 16];
            let ver_ptr = raw_env.as_mut_ptr().add(1).cast::<u32>();
            let len_ptr = raw_env.as_mut_ptr().add(7).cast::<SQLINTEGER>();
            assert_eq!(
                SQLGetEnvAttr(env, SQL_ATTR_ODBC_VERSION, ver_ptr.cast(), 0, len_ptr),
                SQL_SUCCESS
            );
            assert_eq!(read_unaligned(ver_ptr), SQL_OV_ODBC3 as u32);
            assert_eq!(read_unaligned(len_ptr), 4);
            assert_eq!(tracked_depth(env as usize), Some((true, 2)));
            LockHandle(env, SQL_HANDLE_ENV as SQLINTEGER, FALSE);
            assert_eq!(tracked_depth(env as usize), Some((true, 1)));
            LockHandle(env, SQL_HANDLE_ENV as SQLINTEGER, FALSE);
            assert_eq!(tracked_depth(env as usize), None);

            LockHandle(dbc, SQL_HANDLE_DBC as SQLINTEGER, TRUE);
            assert_eq!(
                SQLSetConnectAttr(dbc, SQL_ATTR_LOGIN_TIMEOUT, 17 as SQLPOINTER, 0),
                SQL_SUCCESS
            );
            let mut timeout: u32 = 0;
            assert_eq!(
                SQLGetConnectAttr(
                    dbc,
                    SQL_ATTR_LOGIN_TIMEOUT,
                    (&mut timeout as *mut u32).cast(),
                    0,
                    null_mut(),
                ),
                SQL_SUCCESS
            );
            assert_eq!(timeout, 17);
            assert_eq!(SQLEndTran(SQL_HANDLE_DBC, dbc, SQL_COMMIT), SQL_SUCCESS);
            LockHandle(dbc, SQL_HANDLE_DBC as SQLINTEGER, FALSE);
            assert_eq!(tracked_depth(dbc as usize), None);

            LockHandle(stmt, SQL_HANDLE_STMT as SQLINTEGER, TRUE);
            let q = to_wide_z("SELECT 1");
            assert_eq!(SQLExecDirectW(stmt, q.as_ptr(), SQL_NTS), SQL_SUCCESS);
            assert_eq!(SQLCancel(stmt), SQL_SUCCESS);
            let mut ard: SQLHANDLE = null_mut();
            assert_eq!(
                SQLGetStmtAttr(
                    stmt,
                    SQL_ATTR_APP_ROW_DESC,
                    (&mut ard as *mut SQLHANDLE).cast(),
                    0,
                    null_mut(),
                ),
                SQL_SUCCESS
            );
            assert!(!ard.is_null());
            LockHandle(stmt, SQL_HANDLE_STMT as SQLINTEGER, FALSE);
            assert_eq!(tracked_depth(stmt as usize), None);

            LockHandle(desc, SQL_HANDLE_DESC as SQLINTEGER, TRUE);
            assert_eq!(
                SQLSetDescField(desc, 0, SQL_DESC_COUNT, 2 as SQLPOINTER, 0),
                SQL_SUCCESS
            );
            let mut count: SQLSMALLINT = 0;
            assert_eq!(
                SQLGetDescField(
                    desc,
                    0,
                    SQL_DESC_COUNT,
                    (&mut count as *mut SQLSMALLINT).cast(),
                    0,
                    null_mut(),
                ),
                SQL_SUCCESS
            );
            assert_eq!(count, 2);
            LockHandle(desc, SQL_HANDLE_DESC as SQLINTEGER, FALSE);
            assert_eq!(tracked_depth(desc as usize), None);

            free_full_stack(env, dbc, stmt, desc);
        }
    }

    #[test]
    fn lock_handle_blocks_peer_lock_and_live_sql_consumers_until_final_unlock() {
        unsafe {
            let (env, dbc, stmt, desc) = alloc_full_stack();
            let mut dbc2: SQLHANDLE = null_mut();
            assert_eq!(SQLAllocHandle(SQL_HANDLE_DBC, env, &mut dbc2), SQL_SUCCESS);
            assert_eq!(SQLSetConnectAttr(dbc2, SQL_ATTR_LOGIN_TIMEOUT, 37 as SQLPOINTER, 0), SQL_SUCCESS);

            // 1. Recursive depth-2 LockHandle blocks peer LockHandle until both unlocks finish.
            LockHandle(dbc, SQL_HANDLE_DBC as SQLINTEGER, TRUE);
            LockHandle(dbc, SQL_HANDLE_DBC as SQLINTEGER, TRUE);

            let entered = Arc::new(AtomicBool::new(false));
            let acquired = Arc::new(AtomicBool::new(false));
            let entered_c = Arc::clone(&entered);
            let acquired_c = Arc::clone(&acquired);
            let dbc_raw = dbc as usize;

            let peer = std::thread::spawn(move || {
                entered_c.store(true, Ordering::Release);
                LockHandle(dbc_raw as SQLHANDLE, SQL_HANDLE_DBC as SQLINTEGER, TRUE);
                acquired_c.store(true, Ordering::Release);
                LockHandle(dbc_raw as SQLHANDLE, SQL_HANDLE_DBC as SQLINTEGER, FALSE);
            });

            while !entered.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            std::thread::sleep(Duration::from_millis(30));
            assert!(!acquired.load(Ordering::Acquire), "peer acquired while depth == 2");

            // First unlock drops depth 2 -> 1; peer must STILL remain blocked.
            LockHandle(dbc, SQL_HANDLE_DBC as SQLINTEGER, FALSE);
            std::thread::sleep(Duration::from_millis(30));
            assert!(!acquired.load(Ordering::Acquire), "peer acquired while depth == 1");

            // Independent handle dbc2 is NOT blocked while dbc is locked.
            let dbc2_raw = dbc2 as usize;
            let other = std::thread::spawn(move || {
                let mut v: u32 = 99;
                assert_eq!(
                    SQLGetConnectAttr(
                        dbc2_raw as SQLHANDLE,
                        SQL_ATTR_LOGIN_TIMEOUT,
                        (&mut v as *mut u32).cast(),
                        0,
                        null_mut(),
                    ),
                    SQL_SUCCESS
                );
                v
            });
            assert_eq!(other.join().unwrap(), 37);

            // Second unlock drops depth 1 -> 0; peer unblocks cleanly.
            LockHandle(dbc, SQL_HANDLE_DBC as SQLINTEGER, FALSE);
            peer.join().unwrap();
            assert!(acquired.load(Ordering::Acquire));
            assert_eq!(tracked_depth(dbc as usize), None);

            // 2. Live SQL consumers across ENV / DBC / STMT / DESC block while LockHandle is held.
            let cases: &[(SQLHANDLE, SQLINTEGER, fn(usize) -> SQLRETURN)] = &[
                (env, SQL_HANDLE_ENV as SQLINTEGER, |h| {
                    let mut v: u32 = 0;
                    SQLGetEnvAttr(
                        h as SQLHANDLE,
                        SQL_ATTR_ODBC_VERSION,
                        (&mut v as *mut u32).cast(),
                        0,
                        null_mut(),
                    )
                }),
                (dbc, SQL_HANDLE_DBC as SQLINTEGER, |h| {
                    SQLSetConnectAttr(h as SQLHANDLE, SQL_ATTR_LOGIN_TIMEOUT, 23 as SQLPOINTER, 0)
                }),
                (stmt, SQL_HANDLE_STMT as SQLINTEGER, |h| {
                    SQLCancel(h as SQLHANDLE)
                }),
                (desc, SQL_HANDLE_DESC as SQLINTEGER, |h| {
                    let mut n: SQLSMALLINT = -1;
                    SQLGetDescField(
                        h as SQLHANDLE,
                        0,
                        SQL_DESC_COUNT,
                        (&mut n as *mut SQLSMALLINT).cast(),
                        0,
                        null_mut(),
                    )
                }),
            ];

            for &(h, htype, op) in cases {
                LockHandle(h, htype, TRUE);
                let started = Arc::new(AtomicBool::new(false));
                let done = Arc::new(AtomicBool::new(false));
                let started_c = Arc::clone(&started);
                let done_c = Arc::clone(&done);
                let h_raw = h as usize;

                let worker = std::thread::spawn(move || {
                    started_c.store(true, Ordering::Release);
                    let rc = op(h_raw);
                    done_c.store(true, Ordering::Release);
                    rc
                });

                while !started.load(Ordering::Acquire) {
                    std::thread::yield_now();
                }
                std::thread::sleep(Duration::from_millis(30));
                assert!(
                    !done.load(Ordering::Acquire),
                    "live SQL consumer bypassed LockHandle for handle_type={htype}"
                );

                LockHandle(h, htype, FALSE);
                assert_eq!(worker.join().unwrap(), SQL_SUCCESS);
                assert!(done.load(Ordering::Acquire));
                assert_eq!(tracked_depth(h as usize), None);
            }

            assert_eq!(SQLFreeHandle(SQL_HANDLE_DBC, dbc2), SQL_SUCCESS);
            free_full_stack(env, dbc, stmt, desc);
        }
    }

    static REENTRANT_CB_STMT: AtomicUsize = AtomicUsize::new(0);
    static REENTRANT_CB_HITS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn reentrant_lock_callback(state: LPCWSTR) -> BOOL {
        assert!(!state.is_null());
        let stmt = REENTRANT_CB_STMT.load(Ordering::Acquire) as SQLHANDLE;
        LockHandle(stmt, SQL_HANDLE_STMT as SQLINTEGER, TRUE);
        assert_eq!(SearchStatusCode(stmt, to_wide_z("42S02").as_ptr()), TRUE);
        LockHandle(stmt, SQL_HANDLE_STMT as SQLINTEGER, FALSE);
        REENTRANT_CB_HITS.fetch_add(1, Ordering::Relaxed);
        TRUE
    }

    #[test]
    fn lock_handle_is_callback_safe_and_retires_on_free() {
        unsafe {
            let (env, dbc, stmt, desc) = alloc_full_stack();

            // 1. Callback re-entrancy: LockHandle held across ValidateErrorQueue callback
            //    that itself calls LockHandle + SearchStatusCode on the same stmt.
            let st_w = to_wide_z("42S02");
            let msg_w = to_wide_z("Re-entrant diagnostic");
            let params = PostComponentErrorParams {
                cb_size: size_of::<PostComponentErrorParams>() as u32,
                _pad0: 0,
                handle: stmt,
                sql_state: st_w.as_ptr().cast(),
                native_error: 77,
                _pad1: 0,
                error_msg: msg_w.as_ptr().cast(),
                component_id: 0x880,
                flags: 0x8300,
                unicode: 1,
                row_number: 1,
                col_number: 1,
                _pad2: 0,
            };
            PostComponentError(&params);

            REENTRANT_CB_STMT.store(stmt as usize, Ordering::Release);
            REENTRANT_CB_HITS.store(0, Ordering::Relaxed);

            LockHandle(stmt, SQL_HANDLE_STMT as SQLINTEGER, TRUE);
            assert_eq!(
                ValidateErrorQueue(stmt, reentrant_lock_callback as *const c_void),
                TRUE
            );
            assert_eq!(REENTRANT_CB_HITS.load(Ordering::Relaxed), 1);
            let mut state_out = [0u16; 8];
            let mut msg_out = [0u16; 64];
            let mut native_out: SQLINTEGER = 0;
            let mut text_len: SQLSMALLINT = 0;
            assert_eq!(
                SQLGetDiagRecW(
                    SQL_HANDLE_STMT,
                    stmt,
                    1,
                    state_out.as_mut_ptr(),
                    &mut native_out,
                    msg_out.as_mut_ptr(),
                    msg_out.len() as SQLSMALLINT,
                    &mut text_len,
                ),
                SQL_SUCCESS
            );
            assert_eq!(native_out, 77);
            VFreeErrors(stmt);
            LockHandle(stmt, SQL_HANDLE_STMT as SQLINTEGER, FALSE);
            assert_eq!(tracked_depth(stmt as usize), None);

            // 2. Owner-free retirement wakes a waiting peer cleanly with SQL_INVALID_HANDLE.
            let mut stmt2: SQLHANDLE = null_mut();
            assert_eq!(SQLAllocHandle(SQL_HANDLE_STMT, dbc, &mut stmt2), SQL_SUCCESS);
            LockHandle(stmt2, SQL_HANDLE_STMT as SQLINTEGER, TRUE);

            let waiting = Arc::new(AtomicBool::new(false));
            let waiting_c = Arc::clone(&waiting);
            let stmt2_raw = stmt2 as usize;
            let waiter = std::thread::spawn(move || {
                waiting_c.store(true, Ordering::Release);
                SQLCancel(stmt2_raw as SQLHANDLE)
            });

            while !waiting.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            std::thread::sleep(Duration::from_millis(30));

            // Owner frees stmt2 while holding LockHandle; waiter must wake with SQL_INVALID_HANDLE.
            assert_eq!(SQLFreeHandle(SQL_HANDLE_STMT, stmt2), SQL_SUCCESS);
            assert_eq!(waiter.join().unwrap(), SQL_INVALID_HANDLE);
            assert_eq!(tracked_depth(stmt2 as usize), None);

            // Subsequent unlock on freed handle is a safe no-op.
            LockHandle(stmt2, SQL_HANDLE_STMT as SQLINTEGER, FALSE);
            assert_eq!(tracked_depth(stmt2 as usize), None);

            free_full_stack(env, dbc, stmt, desc);
        }
    }
}
