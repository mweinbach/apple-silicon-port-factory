// Ported from Wine 11.23 dlls/ktmw32/ (LGPL-2.1-or-later)
//! `ktmw32.dll`: Windows Kernel Transaction Manager (KTM) Win32 API.
//!
//! Wires `CreateTransaction` / `CommitTransaction` to `crate::ntdll` when native NT KTM objects
//! are returned, and backs transactions with real waitable `crate::handles::KObject` kernel
//! handles (compatible with `CloseHandle`, `DuplicateHandle`, and `WaitForSingleObject`) keyed by
//! UOW GUID so `OpenTransaction`, `CommitTransaction{,Async}`, `RollbackTransaction{,Async}`,
//! `GetTransactionInformation`, `SetTransactionInformation`, and `GetTransactionId` all operate
//! with faithful Windows state-machine and error-code semantics.

use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use crate::handles::{self, KObject, WaitGuard, Waitable};
use crate::strings::{from_wide, to_wide_z};
use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & ABI structures (ktmw32.h / ktmtypes.h, Win64)
// ---------------------------------------------------------------------------

pub const MAX_TRANSACTION_DESCRIPTION_LENGTH: usize = 64;

// TRANSACTION_OUTCOME
pub const TRANSACTION_OUTCOME_UNDETERMINED: u32 = 1;
pub const TRANSACTION_OUTCOME_COMMITTED: u32 = 2;
pub const TRANSACTION_OUTCOME_ABORTED: u32 = 3;

// KTM-specific Win32 error codes (winerror.h)
pub const ERROR_TRANSACTION_NOT_ACTIVE: u32 = 6701;
pub const ERROR_TRANSACTION_ALREADY_ABORTED: u32 = 6704;
pub const ERROR_TRANSACTION_ALREADY_COMMITTED: u32 = 6705;
pub const ERROR_TRANSACTION_NOT_FOUND: u32 = 6707;
const ERROR_BUFFER_OVERFLOW: u32 = 111;

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_NOT_IMPLEMENTED: NTSTATUS = 0xC000_0002u32 as i32;

const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SECURITY_ATTRIBUTES {
    pub nLength: u32,
    pub lpSecurityDescriptor: LPVOID,
    pub bInheritHandle: BOOL,
}
const _: () = assert!(std::mem::size_of::<SECURITY_ATTRIBUTES>() == 24);

// ---------------------------------------------------------------------------
// Real kernel Transaction object in `crate::handles`
// ---------------------------------------------------------------------------

struct TransactionState {
    outcome: u32,
    isolation_level: u32,
    isolation_flags: u32,
    timeout_ms: u32,
    description: String,
}

pub(crate) struct KtmTransactionObj {
    uow: [u8; 16],
    _create_options: u32,
    state: Mutex<TransactionState>,
}

impl KtmTransactionObj {
    fn new(
        uow: [u8; 16],
        create_options: u32,
        isolation_level: u32,
        isolation_flags: u32,
        timeout_ms: u32,
        description: String,
    ) -> Self {
        Self {
            uow,
            _create_options: create_options,
            state: Mutex::new(TransactionState {
                outcome: TRANSACTION_OUTCOME_UNDETERMINED,
                isolation_level,
                isolation_flags,
                timeout_ms,
                description,
            }),
        }
    }

    fn outcome(&self) -> u32 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).outcome
    }

    fn transition(&self, target: u32) -> Result<(), u32> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match st.outcome {
            TRANSACTION_OUTCOME_UNDETERMINED => {
                st.outcome = target;
                drop(st);
                handles::notify_waiters();
                Ok(())
            }
            TRANSACTION_OUTCOME_COMMITTED => Err(ERROR_TRANSACTION_ALREADY_COMMITTED),
            TRANSACTION_OUTCOME_ABORTED => Err(ERROR_TRANSACTION_ALREADY_ABORTED),
            _ => Err(ERROR_TRANSACTION_NOT_ACTIVE),
        }
    }
}

impl KObject for KtmTransactionObj {
    fn type_name(&self) -> &'static str {
        "TmTx"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn waitable(&self) -> Option<&dyn Waitable> {
        Some(self)
    }
}

impl Waitable for KtmTransactionObj {
    fn is_signaled(&self, _g: &WaitGuard, _tid: u32) -> bool {
        self.outcome() != TRANSACTION_OUTCOME_UNDETERMINED
    }

    fn acquire(&self, _g: &WaitGuard, _tid: u32) -> bool {
        false
    }
}

impl Drop for KtmTransactionObj {
    fn drop(&mut self) {
        if let Ok(mut map) = uow_registry().lock() {
            if let Some(weak) = map.get(&self.uow) {
                if weak.strong_count() == 0 {
                    map.remove(&self.uow);
                }
            }
        }
    }
}

fn uow_registry() -> &'static Mutex<HashMap<[u8; 16], Weak<KtmTransactionObj>>> {
    static REG: OnceLock<Mutex<HashMap<[u8; 16], Weak<KtmTransactionObj>>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn set_ntstatus(status: NTSTATUS) -> BOOL {
    if status == STATUS_SUCCESS {
        TRUE
    } else {
        set_last_error(crate::ntdll::RtlNtStatusToDosError(status));
        FALSE
    }
}

fn read_guid_unaligned(p: *const u8) -> [u8; 16] {
    let mut g = [0u8; 16];
    unsafe { std::ptr::copy_nonoverlapping(p, g.as_mut_ptr(), 16) };
    g
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CreateTransaction(
    lpTransactionAttributes: *const SECURITY_ATTRIBUTES,
    UOW: *const u8,
    CreateOptions: u32,
    IsolationLevel: u32,
    IsolationFlags: u32,
    Timeout: u32,
    Description: LPCWSTR,
) -> HANDLE {
    // First probe `crate::ntdll::NtCreateTransaction`; if `ntdll` provides native KTM objects,
    // use that handle directly. Otherwise fall back to our in-process `handles::KObject` KTM object.
    let mut nt_handle: HANDLE = std::ptr::null_mut();
    let timeout_val = if Timeout == INFINITE || Timeout == 0 {
        None
    } else {
        Some(-(Timeout as i64) * 10_000)
    };
    let timeout_ptr = timeout_val
        .as_ref()
        .map_or(std::ptr::null(), |v| v as *const i64);
    let nt_status = crate::ntdll::NtCreateTransaction(
        &mut nt_handle,
        0x0012_003F, // TRANSACTION_ALL_ACCESS
        std::ptr::null(),
        UOW,
        std::ptr::null_mut(),
        CreateOptions,
        IsolationLevel,
        IsolationFlags,
        timeout_ptr,
        std::ptr::null(),
    );
    if nt_status == STATUS_SUCCESS && !nt_handle.is_null() {
        return nt_handle;
    }
    if nt_status != STATUS_NOT_IMPLEMENTED {
        set_last_error(crate::ntdll::RtlNtStatusToDosError(nt_status));
        return INVALID_HANDLE_VALUE;
    }

    let uow = if UOW.is_null() {
        crate::misc::new_guid()
    } else {
        let g = read_guid_unaligned(UOW);
        if g == [0u8; 16] {
            crate::misc::new_guid()
        } else {
            g
        }
    };

    let desc = if Description.is_null() {
        String::new()
    } else {
        let s = from_wide(Description);
        s.chars().take(MAX_TRANSACTION_DESCRIPTION_LENGTH).collect()
    };

    let inherit = !lpTransactionAttributes.is_null()
        && std::ptr::read_unaligned(std::ptr::addr_of!((*lpTransactionAttributes).bInheritHandle)) != FALSE;
    let handle_flags = if inherit { HANDLE_FLAG_INHERIT } else { 0 };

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
        reg.insert(uow, Arc::downgrade(&obj));
    }
    handles::insert_with_flags(obj, handle_flags)
}

pub unsafe extern "win64" fn OpenTransaction(
    _dwDesiredAccess: u32,
    TransactionId: *const u8,
) -> HANDLE {
    if TransactionId.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return INVALID_HANDLE_VALUE;
    }
    let uow = read_guid_unaligned(TransactionId);
    let found = {
        let mut reg = uow_registry().lock().unwrap_or_else(|e| e.into_inner());
        match reg.get(&uow).and_then(Weak::upgrade) {
            Some(obj) => Some(obj),
            None => {
                reg.remove(&uow);
                None
            }
        }
    };
    let Some(obj) = found else {
        set_last_error(ERROR_TRANSACTION_NOT_FOUND);
        return INVALID_HANDLE_VALUE;
    };
    handles::insert(obj)
}

pub unsafe extern "win64" fn CommitTransaction(TransactionHandle: HANDLE) -> BOOL {
    if TransactionHandle.is_null() || TransactionHandle == INVALID_HANDLE_VALUE {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if let Some(tx) = handles::get_as::<KtmTransactionObj>(TransactionHandle) {
        return match tx.transition(TRANSACTION_OUTCOME_COMMITTED) {
            Ok(()) => TRUE,
            Err(e) => {
                set_last_error(e);
                FALSE
            }
        };
    }
    set_ntstatus(crate::ntdll::NtCommitTransaction(TransactionHandle, 1))
}

pub unsafe extern "win64" fn CommitTransactionAsync(TransactionHandle: HANDLE) -> BOOL {
    if TransactionHandle.is_null() || TransactionHandle == INVALID_HANDLE_VALUE {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if let Some(tx) = handles::get_as::<KtmTransactionObj>(TransactionHandle) {
        return match tx.transition(TRANSACTION_OUTCOME_COMMITTED) {
            Ok(()) => TRUE,
            Err(e) => {
                set_last_error(e);
                FALSE
            }
        };
    }
    set_ntstatus(crate::ntdll::NtCommitTransaction(TransactionHandle, 0))
}

pub unsafe extern "win64" fn RollbackTransaction(TransactionHandle: HANDLE) -> BOOL {
    if TransactionHandle.is_null() || TransactionHandle == INVALID_HANDLE_VALUE {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let Some(tx) = handles::get_as::<KtmTransactionObj>(TransactionHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    match tx.transition(TRANSACTION_OUTCOME_ABORTED) {
        Ok(()) => TRUE,
        Err(e) => {
            set_last_error(e);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn RollbackTransactionAsync(TransactionHandle: HANDLE) -> BOOL {
    RollbackTransaction(TransactionHandle)
}

pub unsafe extern "win64" fn GetTransactionInformation(
    TransactionHandle: HANDLE,
    Outcome: *mut u32,
    IsolationLevel: *mut u32,
    IsolationFlags: *mut u32,
    Timeout: *mut u32,
    BufferLength: u32,
    Description: LPWSTR,
) -> BOOL {
    let Some(tx) = handles::get_as::<KtmTransactionObj>(TransactionHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let st = tx.state.lock().unwrap_or_else(|e| e.into_inner());
    if !Outcome.is_null() {
        std::ptr::write_unaligned(Outcome, st.outcome);
    }
    if !IsolationLevel.is_null() {
        std::ptr::write_unaligned(IsolationLevel, st.isolation_level);
    }
    if !IsolationFlags.is_null() {
        std::ptr::write_unaligned(IsolationFlags, st.isolation_flags);
    }
    if !Timeout.is_null() {
        std::ptr::write_unaligned(Timeout, st.timeout_ms);
    }
    if !Description.is_null() {
        let w = to_wide_z(&st.description);
        let needed_bytes = (w.len() * 2) as u32;
        if BufferLength < needed_bytes {
            // Write as much as fits and report ERROR_BUFFER_OVERFLOW / ERROR_INSUFFICIENT_BUFFER
            let max_chars = (BufferLength as usize) / 2;
            if max_chars > 0 {
                let copy_n = (max_chars - 1).min(w.len().saturating_sub(1));
                if copy_n > 0 {
                    std::ptr::copy_nonoverlapping(
                        w.as_ptr() as *const u8,
                        Description as *mut u8,
                        copy_n * 2,
                    );
                }
                std::ptr::write_unaligned((Description as *mut u8).add(copy_n * 2) as *mut u16, 0u16);
            }
            set_last_error(ERROR_BUFFER_OVERFLOW);
            return FALSE;
        }
        std::ptr::copy_nonoverlapping(
            w.as_ptr() as *const u8,
            Description as *mut u8,
            w.len() * 2,
        );
    }
    TRUE
}

pub unsafe extern "win64" fn SetTransactionInformation(
    TransactionHandle: HANDLE,
    IsolationLevel: u32,
    IsolationFlags: u32,
    Timeout: u32,
    Description: LPCWSTR,
) -> BOOL {
    let Some(tx) = handles::get_as::<KtmTransactionObj>(TransactionHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let mut st = tx.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.outcome != TRANSACTION_OUTCOME_UNDETERMINED {
        set_last_error(if st.outcome == TRANSACTION_OUTCOME_COMMITTED {
            ERROR_TRANSACTION_ALREADY_COMMITTED
        } else {
            ERROR_TRANSACTION_ALREADY_ABORTED
        });
        return FALSE;
    }
    st.isolation_level = IsolationLevel;
    st.isolation_flags = IsolationFlags;
    if Timeout != 0 {
        st.timeout_ms = Timeout;
    }
    if !Description.is_null() {
        let s = from_wide(Description);
        st.description = s.chars().take(MAX_TRANSACTION_DESCRIPTION_LENGTH).collect();
    }
    TRUE
}

pub unsafe extern "win64" fn GetTransactionId(
    TransactionHandle: HANDLE,
    TransactionId: *mut u8,
) -> BOOL {
    if TransactionId.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(tx) = handles::get_as::<KtmTransactionObj>(TransactionHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    std::ptr::copy_nonoverlapping(tx.uow.as_ptr(), TransactionId, 16);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb::last_error;

    #[test]
    fn exports_present_in_ktmw32_table() {
        for sym in [
            "CreateTransaction",
            "OpenTransaction",
            "CommitTransaction",
            "CommitTransactionAsync",
            "RollbackTransaction",
            "RollbackTransactionAsync",
            "GetTransactionInformation",
            "SetTransactionInformation",
            "GetTransactionId",
        ] {
            assert!(crate::lookup("ktmw32.dll", sym).is_some(), "missing ktmw32.dll!{sym}");
        }
    }

    #[test]
    fn create_open_query_set_commit_and_wait_transaction() {
        unsafe {
            let desc = to_wide_z("InstallerTx");
            let h = CreateTransaction(
                std::ptr::null(),
                std::ptr::null(),
                0,
                0x100,
                0x2,
                5000,
                desc.as_ptr(),
            );
            assert_ne!(h, INVALID_HANDLE_VALUE);
            assert!(!h.is_null());

            // Not yet signaled while undetermined
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(h, 0), WAIT_TIMEOUT);

            // Read UOW and open a second handle via OpenTransaction
            let mut uow = [0u8; 16];
            assert_eq!(GetTransactionId(h, uow.as_mut_ptr()), TRUE);
            assert_ne!(uow, [0u8; 16]);

            let h2 = OpenTransaction(0x0012_003F, uow.as_ptr());
            assert_ne!(h2, INVALID_HANDLE_VALUE);
            assert_ne!(h2, h);

            // Query & mutate info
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
                    dbuf.as_mut_ptr()
                ),
                TRUE
            );
            assert_eq!(outcome, TRANSACTION_OUTCOME_UNDETERMINED);
            assert_eq!(iso_level, 0x100);
            assert_eq!(iso_flags, 0x2);
            assert_eq!(timeout, 5000);
            assert_eq!(from_wide(dbuf.as_ptr()), "InstallerTx");

            let new_desc = to_wide_z("UpdatedTx");
            assert_eq!(SetTransactionInformation(h, 0x200, 0x4, 9000, new_desc.as_ptr()), TRUE);
            assert_eq!(
                GetTransactionInformation(
                    h2,
                    &mut outcome,
                    &mut iso_level,
                    &mut iso_flags,
                    &mut timeout,
                    (dbuf.len() * 2) as u32,
                    dbuf.as_mut_ptr()
                ),
                TRUE
            );
            assert_eq!(iso_level, 0x200);
            assert_eq!(timeout, 9000);
            assert_eq!(from_wide(dbuf.as_ptr()), "UpdatedTx");

            // Commit via handle 1 -> handle 2 observes committed & signaled
            assert_eq!(CommitTransaction(h), TRUE);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(h2, 0), WAIT_OBJECT_0);
            assert_eq!(
                GetTransactionInformation(h2, &mut outcome, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), 0, std::ptr::null_mut()),
                TRUE
            );
            assert_eq!(outcome, TRANSACTION_OUTCOME_COMMITTED);

            // Double commit or rollback after commit must fail cleanly
            assert_eq!(CommitTransactionAsync(h2), FALSE);
            assert_eq!(last_error(), ERROR_TRANSACTION_ALREADY_COMMITTED);
            assert_eq!(RollbackTransaction(h2), FALSE);
            assert_eq!(last_error(), ERROR_TRANSACTION_ALREADY_COMMITTED);

            // Close both handles -> UOW is removed from registry
            assert!(handles::close(h));
            assert!(handles::close(h2));
            assert_eq!(OpenTransaction(0x0012_003F, uow.as_ptr()), INVALID_HANDLE_VALUE);
            assert_eq!(last_error(), ERROR_TRANSACTION_NOT_FOUND);
        }
    }

    #[test]
    fn rollback_and_error_paths() {
        unsafe {
            assert_eq!(CommitTransaction(std::ptr::null_mut()), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(RollbackTransaction(INVALID_HANDLE_VALUE), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(OpenTransaction(0, std::ptr::null()), INVALID_HANDLE_VALUE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            let h = CreateTransaction(std::ptr::null(), std::ptr::null(), 0, 0, 0, 0, std::ptr::null());
            assert_ne!(h, INVALID_HANDLE_VALUE);
            assert_eq!(RollbackTransactionAsync(h), TRUE);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(h, 0), WAIT_OBJECT_0);
            assert_eq!(CommitTransaction(h), FALSE);
            assert_eq!(last_error(), ERROR_TRANSACTION_ALREADY_ABORTED);
            assert!(handles::close(h));
        }
    }

    #[test]
    fn get_transaction_information_odd_aligned_description() {
        unsafe {
            let desc = to_wide_z("OddAlignedTxDesc");
            let h = CreateTransaction(
                std::ptr::null(),
                std::ptr::null(),
                0,
                0,
                0,
                1000,
                desc.as_ptr(),
            );
            assert_ne!(h, INVALID_HANDLE_VALUE);

            // Odd-aligned full write
            let mut raw = [0u8; 128];
            let odd_dst = raw.as_mut_ptr().add(1) as LPWSTR;
            assert_eq!((odd_dst as usize) & 1, 1);
            assert_eq!(
                GetTransactionInformation(
                    h,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    126,
                    odd_dst,
                ),
                TRUE
            );
            assert_eq!(from_wide(odd_dst), "OddAlignedTxDesc");

            // Odd-aligned truncated/overflow write
            let mut short_raw = [0xFFu8; 16];
            let odd_short = short_raw.as_mut_ptr().add(1) as LPWSTR;
            assert_eq!(
                GetTransactionInformation(
                    h,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    8, // room for 3 chars + NUL
                    odd_short,
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_BUFFER_OVERFLOW);
            assert_eq!(from_wide(odd_short), "Odd");

            assert!(handles::close(h));
        }
    }
}
