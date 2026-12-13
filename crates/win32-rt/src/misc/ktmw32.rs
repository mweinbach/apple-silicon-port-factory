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
use crate::kernel32::file::{IoCompletionPort, OVERLAPPED};
use crate::strings::{from_wide, to_wide_z};
use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;

mod engine;
pub use engine::{
    ENLISTMENT_MAXIMUM_OPTION, ENLISTMENT_SUPERIOR, ERROR_ENLISTMENT_NOT_FOUND,
    ERROR_ENLISTMENT_NOT_SUPERIOR, ERROR_RESOURCEMANAGER_NOT_FOUND, ERROR_TM_VOLATILE,
    ERROR_TRANSACTIONMANAGER_NOT_FOUND, ERROR_TRANSACTIONMANAGER_RECOVERY_NAME_COLLISION,
    ERROR_TRANSACTION_NOT_REQUESTED, ERROR_TRANSACTION_REQUEST_NOT_VALID,
    ERROR_TRANSACTION_SUPERIOR_EXISTS, MAX_RESOURCEMANAGER_DESCRIPTION_LENGTH,
    RESOURCE_MANAGER_COMMUNICATION, RESOURCE_MANAGER_MAXIMUM_OPTION, RESOURCE_MANAGER_VOLATILE,
    TRANSACTION_DO_NOT_PROMOTE, TRANSACTION_MANAGER_COMMIT_DEFAULT,
    TRANSACTION_MANAGER_COMMIT_LOWEST, TRANSACTION_MANAGER_COMMIT_SYSTEM_HIVES,
    TRANSACTION_MANAGER_COMMIT_SYSTEM_VOLUME, TRANSACTION_MANAGER_CORRUPT_FOR_PROGRESS,
    TRANSACTION_MANAGER_CORRUPT_FOR_RECOVERY, TRANSACTION_MANAGER_MAXIMUM_OPTION,
    TRANSACTION_MANAGER_VOLATILE, TRANSACTION_MAXIMUM_OPTION, TRANSACTION_NOTIFICATION,
    TRANSACTION_NOTIFY_COMMIT, TRANSACTION_NOTIFY_COMMIT_COMPLETE,
    TRANSACTION_NOTIFY_COMMIT_REQUEST, TRANSACTION_NOTIFY_INDOUBT,
    TRANSACTION_NOTIFY_LAST_RECOVER, TRANSACTION_NOTIFY_MASK, TRANSACTION_NOTIFY_PREPARE,
    TRANSACTION_NOTIFY_PREPARE_COMPLETE, TRANSACTION_NOTIFY_PREPREPARE,
    TRANSACTION_NOTIFY_PREPREPARE_COMPLETE, TRANSACTION_NOTIFY_RECOVER,
    TRANSACTION_NOTIFY_ROLLBACK, TRANSACTION_NOTIFY_ROLLBACK_COMPLETE,
    TRANSACTION_NOTIFY_SINGLE_PHASE_COMMIT,
};
use engine::{KtmEnlistmentObj, KtmResourceManagerObj, KtmTransactionManagerObj, TxEnlistmentEntry, TxPhase};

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
    phase: TxPhase,
    tm_id: Option<[u8; 16]>,
    enlistments: Vec<TxEnlistmentEntry>,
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
                phase: TxPhase::Active,
                tm_id: None,
                enlistments: Vec::new(),
            }),
        }
    }

    fn outcome(&self) -> u32 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).outcome
    }

    fn is_terminal(&self) -> bool {
        matches!(
            self.state.lock().unwrap_or_else(|e| e.into_inner()).phase,
            TxPhase::Committed | TxPhase::RolledBack
        )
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
        self.is_terminal()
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

unsafe fn read_opt_clock(p: *const i64) -> Option<i64> {
    if p.is_null() {
        None
    } else {
        Some(std::ptr::read_unaligned(p))
    }
}

unsafe fn sa_handle_flags(sa: *const SECURITY_ATTRIBUTES) -> u32 {
    if !sa.is_null()
        && std::ptr::read_unaligned(std::ptr::addr_of!((*sa).bInheritHandle)) != FALSE
    {
        HANDLE_FLAG_INHERIT
    } else {
        0
    }
}

fn finish_bool(res: Result<(), u32>) -> BOOL {
    match res {
        Ok(()) => TRUE,
        Err(e) => {
            set_last_error(e);
            FALSE
        }
    }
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

    if (CreateOptions & !TRANSACTION_MAXIMUM_OPTION) != 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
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
        return finish_bool(engine::initiate_commit(&tx, true));
    }
    set_ntstatus(crate::ntdll::NtCommitTransaction(TransactionHandle, 1))
}

pub unsafe extern "win64" fn CommitTransactionAsync(TransactionHandle: HANDLE) -> BOOL {
    if TransactionHandle.is_null() || TransactionHandle == INVALID_HANDLE_VALUE {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if let Some(tx) = handles::get_as::<KtmTransactionObj>(TransactionHandle) {
        return finish_bool(engine::initiate_commit(&tx, false));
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
    finish_bool(engine::initiate_rollback(&tx, true))
}

pub unsafe extern "win64" fn RollbackTransactionAsync(TransactionHandle: HANDLE) -> BOOL {
    if TransactionHandle.is_null() || TransactionHandle == INVALID_HANDLE_VALUE {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let Some(tx) = handles::get_as::<KtmTransactionObj>(TransactionHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    finish_bool(engine::initiate_rollback(&tx, false))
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

// ---------------------------------------------------------------------------
// Transaction Manager exports (ktmw32.h)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CreateTransactionManager(
    lpTransactionAttributes: *const SECURITY_ATTRIBUTES,
    LogFileName: LPCWSTR,
    CreateOptions: u32,
    CommitStrength: u32,
) -> HANDLE {
    let log_name = if LogFileName.is_null() {
        None
    } else {
        Some(from_wide(LogFileName))
    };
    let flags = sa_handle_flags(lpTransactionAttributes);
    match engine::create_tm(log_name, CreateOptions, CommitStrength) {
        Ok(tm) => handles::insert_with_flags(tm, flags),
        Err(e) => {
            set_last_error(e);
            INVALID_HANDLE_VALUE
        }
    }
}

pub unsafe extern "win64" fn OpenTransactionManager(
    LogFileName: LPCWSTR,
    _DesiredAccess: u32,
    OpenOptions: u32,
) -> HANDLE {
    if LogFileName.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return INVALID_HANDLE_VALUE;
    }
    let name = from_wide(LogFileName);
    match engine::open_tm_by_log(&name, OpenOptions) {
        Ok(tm) => handles::insert(tm),
        Err(e) => {
            set_last_error(e);
            INVALID_HANDLE_VALUE
        }
    }
}

pub unsafe extern "win64" fn OpenTransactionManagerById(
    TransactionManagerId: *const u8,
    _DesiredAccess: u32,
    OpenOptions: u32,
) -> HANDLE {
    if TransactionManagerId.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return INVALID_HANDLE_VALUE;
    }
    let id = read_guid_unaligned(TransactionManagerId);
    match engine::open_tm_by_id(&id, OpenOptions) {
        Ok(tm) => handles::insert(tm),
        Err(e) => {
            set_last_error(e);
            INVALID_HANDLE_VALUE
        }
    }
}

pub unsafe extern "win64" fn GetTransactionManagerId(
    TransactionManagerHandle: HANDLE,
    TransactionManagerId: *mut u8,
) -> BOOL {
    if TransactionManagerId.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(tm) = handles::get_as::<KtmTransactionManagerObj>(TransactionManagerHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    std::ptr::copy_nonoverlapping(tm.id.as_ptr(), TransactionManagerId, 16);
    TRUE
}

pub unsafe extern "win64" fn GetCurrentClockTransactionManager(
    TransactionManagerHandle: HANDLE,
    TmVirtualClock: *mut i64,
) -> BOOL {
    if TmVirtualClock.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(tm) = handles::get_as::<KtmTransactionManagerObj>(TransactionManagerHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    std::ptr::write_unaligned(TmVirtualClock, tm.current_clock());
    TRUE
}

pub unsafe extern "win64" fn RecoverTransactionManager(
    TransactionManagerHandle: HANDLE,
) -> BOOL {
    let Some(tm) = handles::get_as::<KtmTransactionManagerObj>(TransactionManagerHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    tm.recover();
    TRUE
}

pub unsafe extern "win64" fn RollforwardTransactionManager(
    TransactionManagerHandle: HANDLE,
    TmVirtualClock: *const i64,
) -> BOOL {
    let Some(tm) = handles::get_as::<KtmTransactionManagerObj>(TransactionManagerHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    finish_bool(tm.rollforward(read_opt_clock(TmVirtualClock)))
}

pub unsafe extern "win64" fn RenameTransactionManager(
    LogFileName: LPCWSTR,
    ExistingTransactionManagerGuid: *const u8,
) -> BOOL {
    if LogFileName.is_null() || ExistingTransactionManagerGuid.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let name = from_wide(LogFileName);
    let id = read_guid_unaligned(ExistingTransactionManagerGuid);
    finish_bool(engine::rename_tm(&name, &id))
}

// ---------------------------------------------------------------------------
// Resource Manager exports (ktmw32.h)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CreateResourceManager(
    lpResourceManagerAttributes: *const SECURITY_ATTRIBUTES,
    ResourceManagerID: *const u8,
    CreateOptions: u32,
    TmHandle: HANDLE,
    Description: LPCWSTR,
) -> HANDLE {
    if ResourceManagerID.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return INVALID_HANDLE_VALUE;
    }
    let Some(tm) = handles::get_as::<KtmTransactionManagerObj>(TmHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return INVALID_HANDLE_VALUE;
    };
    let rm_id = read_guid_unaligned(ResourceManagerID);
    let desc = if Description.is_null() {
        String::new()
    } else {
        from_wide(Description)
            .chars()
            .take(MAX_RESOURCEMANAGER_DESCRIPTION_LENGTH)
            .collect()
    };
    let flags = sa_handle_flags(lpResourceManagerAttributes);
    match engine::create_rm(tm, rm_id, CreateOptions, desc) {
        Ok(rm) => handles::insert_with_flags(rm, flags),
        Err(e) => {
            set_last_error(e);
            INVALID_HANDLE_VALUE
        }
    }
}

pub unsafe extern "win64" fn OpenResourceManager(
    _dwDesiredAccess: u32,
    TmHandle: HANDLE,
    RmGuid: *const u8,
) -> HANDLE {
    if RmGuid.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return INVALID_HANDLE_VALUE;
    }
    let Some(tm) = handles::get_as::<KtmTransactionManagerObj>(TmHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return INVALID_HANDLE_VALUE;
    };
    let gid = read_guid_unaligned(RmGuid);
    match tm.open_rm(&gid) {
        Some(rm) => handles::insert(rm),
        None => {
            set_last_error(ERROR_RESOURCEMANAGER_NOT_FOUND);
            INVALID_HANDLE_VALUE
        }
    }
}

pub unsafe extern "win64" fn RecoverResourceManager(ResourceManagerHandle: HANDLE) -> BOOL {
    let Some(rm) = handles::get_as::<KtmResourceManagerObj>(ResourceManagerHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    rm.recover();
    TRUE
}

pub unsafe extern "win64" fn SetResourceManagerCompletionPort(
    ResourceManagerHandle: HANDLE,
    IoCompletionPortHandle: HANDLE,
    CompletionKey: usize,
) -> BOOL {
    let Some(rm) = handles::get_as::<KtmResourceManagerObj>(ResourceManagerHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let Some(port) = handles::get_as::<IoCompletionPort>(IoCompletionPortHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    finish_bool(rm.set_completion_port(port, CompletionKey))
}

pub unsafe extern "win64" fn GetNotificationResourceManager(
    ResourceManagerHandle: HANDLE,
    TransactionNotification: *mut TRANSACTION_NOTIFICATION,
    NotificationLength: u32,
    dwMilliseconds: u32,
    ReturnLength: *mut u32,
) -> BOOL {
    if TransactionNotification.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(rm) = handles::get_as::<KtmResourceManagerObj>(ResourceManagerHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    finish_bool(rm.get_notification_sync(
        TransactionNotification,
        NotificationLength,
        dwMilliseconds,
        ReturnLength,
    ))
}

pub unsafe extern "win64" fn GetNotificationResourceManagerAsync(
    ResourceManagerHandle: HANDLE,
    TransactionNotification: *mut TRANSACTION_NOTIFICATION,
    TransactionNotificationLength: u32,
    ReturnLength: *mut u32,
    pOverlapped: *mut OVERLAPPED,
) -> BOOL {
    if TransactionNotification.is_null() || pOverlapped.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(rm) = handles::get_as::<KtmResourceManagerObj>(ResourceManagerHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    finish_bool(rm.get_notification_async(
        ResourceManagerHandle,
        TransactionNotification,
        TransactionNotificationLength,
        ReturnLength,
        pOverlapped,
    ))
}

// ---------------------------------------------------------------------------
// Enlistment & 2PC exports (ktmw32.h)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CreateEnlistment(
    lpEnlistmentAttributes: *const SECURITY_ATTRIBUTES,
    ResourceManagerHandle: HANDLE,
    TransactionHandle: HANDLE,
    NotificationMask: u32,
    CreateOptions: u32,
    EnlistmentKey: LPVOID,
) -> HANDLE {
    let Some(rm) = handles::get_as::<KtmResourceManagerObj>(ResourceManagerHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return INVALID_HANDLE_VALUE;
    };
    let Some(tx) = handles::get_as::<KtmTransactionObj>(TransactionHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return INVALID_HANDLE_VALUE;
    };
    let flags = sa_handle_flags(lpEnlistmentAttributes);
    match engine::create_enlistment(rm, tx, NotificationMask, CreateOptions, EnlistmentKey as usize) {
        Ok(en) => handles::insert_with_flags(en, flags),
        Err(e) => {
            set_last_error(e);
            INVALID_HANDLE_VALUE
        }
    }
}

pub unsafe extern "win64" fn OpenEnlistment(
    _dwDesiredAccess: u32,
    ResourceManagerHandle: HANDLE,
    EnlistmentId: *const u8,
) -> HANDLE {
    if EnlistmentId.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return INVALID_HANDLE_VALUE;
    }
    let Some(rm) = handles::get_as::<KtmResourceManagerObj>(ResourceManagerHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return INVALID_HANDLE_VALUE;
    };
    let eid = read_guid_unaligned(EnlistmentId);
    match rm.open_enlistment(&eid) {
        Some(en) => handles::insert(en),
        None => {
            set_last_error(ERROR_ENLISTMENT_NOT_FOUND);
            INVALID_HANDLE_VALUE
        }
    }
}

pub unsafe extern "win64" fn GetEnlistmentId(
    EnlistmentHandle: HANDLE,
    EnlistmentId: *mut u8,
) -> BOOL {
    if EnlistmentId.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(en) = handles::get_as::<KtmEnlistmentObj>(EnlistmentHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    std::ptr::copy_nonoverlapping(en.id.as_ptr(), EnlistmentId, 16);
    TRUE
}

pub unsafe extern "win64" fn SetEnlistmentRecoveryInformation(
    EnlistmentHandle: HANDLE,
    BufferSize: u32,
    Buffer: LPVOID,
) -> BOOL {
    let Some(en) = handles::get_as::<KtmEnlistmentObj>(EnlistmentHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    finish_bool(engine::set_enlistment_recovery_info(&en, BufferSize, Buffer))
}

pub unsafe extern "win64" fn GetEnlistmentRecoveryInformation(
    EnlistmentHandle: HANDLE,
    BufferSize: u32,
    Buffer: LPVOID,
    BufferUsed: *mut u32,
) -> BOOL {
    let Some(en) = handles::get_as::<KtmEnlistmentObj>(EnlistmentHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    finish_bool(engine::get_enlistment_recovery_info(&en, BufferSize, Buffer, BufferUsed))
}

pub unsafe extern "win64" fn RecoverEnlistment(
    EnlistmentHandle: HANDLE,
    EnlistmentKey: LPVOID,
) -> BOOL {
    let Some(en) = handles::get_as::<KtmEnlistmentObj>(EnlistmentHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    finish_bool(engine::recover_enlistment(&en, EnlistmentKey as usize))
}

pub unsafe extern "win64" fn PrePrepareEnlistment(
    EnlistmentHandle: HANDLE,
    TmVirtualClock: *const i64,
) -> BOOL {
    let Some(en) = handles::get_as::<KtmEnlistmentObj>(EnlistmentHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    finish_bool(engine::preprepare_enlistment(&en, read_opt_clock(TmVirtualClock)))
}

pub unsafe extern "win64" fn PrePrepareComplete(
    EnlistmentHandle: HANDLE,
    TmVirtualClock: *const i64,
) -> BOOL {
    let Some(en) = handles::get_as::<KtmEnlistmentObj>(EnlistmentHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    finish_bool(engine::preprepare_complete(&en, read_opt_clock(TmVirtualClock)))
}

pub unsafe extern "win64" fn PrepareEnlistment(
    EnlistmentHandle: HANDLE,
    TmVirtualClock: *const i64,
) -> BOOL {
    let Some(en) = handles::get_as::<KtmEnlistmentObj>(EnlistmentHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    finish_bool(engine::prepare_enlistment(&en, read_opt_clock(TmVirtualClock)))
}

pub unsafe extern "win64" fn PrepareComplete(
    EnlistmentHandle: HANDLE,
    TmVirtualClock: *const i64,
) -> BOOL {
    let Some(en) = handles::get_as::<KtmEnlistmentObj>(EnlistmentHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    finish_bool(engine::prepare_complete(&en, read_opt_clock(TmVirtualClock)))
}

pub unsafe extern "win64" fn CommitEnlistment(
    EnlistmentHandle: HANDLE,
    TmVirtualClock: *const i64,
) -> BOOL {
    let Some(en) = handles::get_as::<KtmEnlistmentObj>(EnlistmentHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    finish_bool(engine::commit_enlistment(&en, read_opt_clock(TmVirtualClock)))
}

pub unsafe extern "win64" fn CommitComplete(
    EnlistmentHandle: HANDLE,
    TmVirtualClock: *const i64,
) -> BOOL {
    let Some(en) = handles::get_as::<KtmEnlistmentObj>(EnlistmentHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    finish_bool(engine::commit_complete(&en, read_opt_clock(TmVirtualClock)))
}

pub unsafe extern "win64" fn RollbackEnlistment(
    EnlistmentHandle: HANDLE,
    TmVirtualClock: *const i64,
) -> BOOL {
    let Some(en) = handles::get_as::<KtmEnlistmentObj>(EnlistmentHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    finish_bool(engine::rollback_enlistment(&en, read_opt_clock(TmVirtualClock)))
}

pub unsafe extern "win64" fn RollbackComplete(
    EnlistmentHandle: HANDLE,
    TmVirtualClock: *const i64,
) -> BOOL {
    let Some(en) = handles::get_as::<KtmEnlistmentObj>(EnlistmentHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    finish_bool(engine::rollback_complete(&en, read_opt_clock(TmVirtualClock)))
}

pub unsafe extern "win64" fn ReadOnlyEnlistment(
    EnlistmentHandle: HANDLE,
    TmVirtualClock: *const i64,
) -> BOOL {
    let Some(en) = handles::get_as::<KtmEnlistmentObj>(EnlistmentHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    finish_bool(engine::readonly_enlistment(&en, read_opt_clock(TmVirtualClock)))
}

pub unsafe extern "win64" fn SinglePhaseReject(
    EnlistmentHandle: HANDLE,
    TmVirtualClock: *const i64,
) -> BOOL {
    let Some(en) = handles::get_as::<KtmEnlistmentObj>(EnlistmentHandle) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    finish_bool(engine::single_phase_reject(&en, read_opt_clock(TmVirtualClock)))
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

    #[test]
    fn ktm_full_export_surface_and_blocked_priv_stubs() {
        for sym in [
            "CreateTransactionManager",
            "OpenTransactionManager",
            "OpenTransactionManagerById",
            "GetTransactionManagerId",
            "GetCurrentClockTransactionManager",
            "RecoverTransactionManager",
            "RollforwardTransactionManager",
            "RenameTransactionManager",
            "CreateResourceManager",
            "OpenResourceManager",
            "RecoverResourceManager",
            "SetResourceManagerCompletionPort",
            "GetNotificationResourceManager",
            "GetNotificationResourceManagerAsync",
            "CreateEnlistment",
            "OpenEnlistment",
            "GetEnlistmentId",
            "GetEnlistmentRecoveryInformation",
            "SetEnlistmentRecoveryInformation",
            "RecoverEnlistment",
            "PrePrepareEnlistment",
            "PrePrepareComplete",
            "PrepareEnlistment",
            "PrepareComplete",
            "CommitEnlistment",
            "CommitComplete",
            "RollbackEnlistment",
            "RollbackComplete",
            "ReadOnlyEnlistment",
            "SinglePhaseReject",
        ] {
            let p = crate::lookup("ktmw32.dll", sym).unwrap_or_else(|| panic!("missing {sym}"));
            assert!(!crate::is_wine_stub(p), "{sym} should not be a wine stub");
        }
        for priv_sym in [
            "PrivCreateTransaction",
            "PrivIsLogWritableTransactionManager",
            "PrivPropagationComplete",
            "PrivPropagationFailed",
            "PrivRegisterProtocolAddressInformation",
        ] {
            let p = crate::lookup("ktmw32.dll", priv_sym).expect(priv_sym);
            assert!(crate::is_wine_stub(p), "{priv_sym} must stay a wine stub");
        }
    }

    #[test]
    fn transaction_manager_lifecycle_rename_clock_and_errors() {
        unsafe {
            // Volatile TM rejects non-null log name; non-volatile rejects null log name.
            let bad_log = to_wide_z("C:\\ktm\\bad.blf");
            assert_eq!(
                CreateTransactionManager(std::ptr::null(), bad_log.as_ptr(), TRANSACTION_MANAGER_VOLATILE, 0),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                CreateTransactionManager(std::ptr::null(), std::ptr::null(), 0, 0),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            // Volatile TM creation, clock query, and Rollforward rejection.
            let vtm = CreateTransactionManager(std::ptr::null(), std::ptr::null(), TRANSACTION_MANAGER_VOLATILE, 0);
            assert_ne!(vtm, INVALID_HANDLE_VALUE);
            assert_eq!(RecoverTransactionManager(vtm), TRUE);
            let mut vclock_raw = [0u8; 16];
            let odd_clock = vclock_raw.as_mut_ptr().add(1) as *mut i64;
            assert_eq!(GetCurrentClockTransactionManager(vtm, odd_clock), TRUE);
            assert!(std::ptr::read_unaligned(odd_clock) >= 1);
            assert_eq!(RollforwardTransactionManager(vtm, std::ptr::null()), FALSE);
            assert_eq!(last_error(), ERROR_TM_VOLATILE);

            // Non-volatile RM on volatile TM must fail with ERROR_TM_VOLATILE.
            let rm_guid = [0x11u8; 16];
            assert_eq!(
                CreateResourceManager(std::ptr::null(), rm_guid.as_ptr(), 0, vtm, std::ptr::null()),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_TM_VOLATILE);
            assert!(handles::close(vtm));

            // Durable TM creation, open by log & ID, rollforward, rename.
            let log1 = to_wide_z("C:\\ktm\\unit_tm_1.blf");
            let log2 = to_wide_z("C:\\ktm\\unit_tm_2.blf");
            let tm = CreateTransactionManager(std::ptr::null(), log1.as_ptr(), 0, 0);
            assert_ne!(tm, INVALID_HANDLE_VALUE);
            assert_eq!(
                CreateTransactionManager(std::ptr::null(), log1.as_ptr(), 0, 0),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_ALREADY_EXISTS);

            let mut id_raw = [0u8; 20];
            let odd_id = id_raw.as_mut_ptr().add(1);
            assert_eq!(GetTransactionManagerId(tm, odd_id), TRUE);
            let mut tm_id = [0u8; 16];
            std::ptr::copy_nonoverlapping(odd_id, tm_id.as_mut_ptr(), 16);

            let tm_by_log = OpenTransactionManager(log1.as_ptr(), 0, 0);
            assert_ne!(tm_by_log, INVALID_HANDLE_VALUE);
            let tm_by_id = OpenTransactionManagerById(odd_id, 0, 0);
            assert_ne!(tm_by_id, INVALID_HANDLE_VALUE);

            assert_eq!(RecoverTransactionManager(tm), TRUE);
            let target: i64 = 42;
            assert_eq!(RollforwardTransactionManager(tm, &target), TRUE);
            let mut clk: i64 = 0;
            assert_eq!(GetCurrentClockTransactionManager(tm_by_id, &mut clk), TRUE);
            assert_eq!(clk, 42);
            let backward: i64 = 10;
            assert_eq!(RollforwardTransactionManager(tm, &backward), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            assert_eq!(RenameTransactionManager(log2.as_ptr(), tm_id.as_ptr()), TRUE);
            assert_eq!(OpenTransactionManager(log1.as_ptr(), 0, 0), INVALID_HANDLE_VALUE);
            assert_eq!(last_error(), ERROR_TRANSACTIONMANAGER_NOT_FOUND);
            let tm_renamed = OpenTransactionManager(log2.as_ptr(), 0, 0);
            assert_ne!(tm_renamed, INVALID_HANDLE_VALUE);

            assert!(handles::close(tm_renamed));
            assert!(handles::close(tm_by_id));
            assert!(handles::close(tm_by_log));
            assert!(handles::close(tm));
            assert_eq!(OpenTransactionManagerById(tm_id.as_ptr(), 0, 0), INVALID_HANDLE_VALUE);
            assert_eq!(last_error(), ERROR_TRANSACTIONMANAGER_NOT_FOUND);
        }
    }

    #[test]
    fn two_phase_commit_readonly_single_phase_reject_and_recovery_info() {
        unsafe {
            let tm = CreateTransactionManager(std::ptr::null(), std::ptr::null(), TRANSACTION_MANAGER_VOLATILE, 0);
            assert_ne!(tm, INVALID_HANDLE_VALUE);
            assert_eq!(RecoverTransactionManager(tm), TRUE);

            let rm1_id = [0x21u8; 16];
            let rm2_id = [0x22u8; 16];
            let desc1 = to_wide_z("RM1");
            let rm1 = CreateResourceManager(
                std::ptr::null(),
                rm1_id.as_ptr(),
                RESOURCE_MANAGER_VOLATILE,
                tm,
                desc1.as_ptr(),
            );
            let rm2 = CreateResourceManager(
                std::ptr::null(),
                rm2_id.as_ptr(),
                RESOURCE_MANAGER_VOLATILE,
                tm,
                std::ptr::null(),
            );
            assert_ne!(rm1, INVALID_HANDLE_VALUE);
            assert_ne!(rm2, INVALID_HANDLE_VALUE);

            let rm1_dup = OpenResourceManager(0, tm, rm1_id.as_ptr());
            assert_ne!(rm1_dup, INVALID_HANDLE_VALUE);
            assert!(handles::close(rm1_dup));

            // RecoverResourceManager delivers TRANSACTION_NOTIFY_LAST_RECOVER.
            assert_eq!(RecoverResourceManager(rm1), TRUE);
            let mut nbuf = [0u8; 64];
            let odd_nbuf = nbuf.as_mut_ptr().add(1) as *mut TRANSACTION_NOTIFICATION;
            let mut ret_len = 0u32;
            assert_eq!(GetNotificationResourceManager(rm1, odd_nbuf, 8, 0, &mut ret_len), FALSE);
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(ret_len, 32);
            assert_eq!(GetNotificationResourceManager(rm1, odd_nbuf, 60, 0, &mut ret_len), TRUE);
            assert_eq!(ret_len, 32);
            let n = std::ptr::read_unaligned(odd_nbuf);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_LAST_RECOVER);
            assert_eq!(GetNotificationResourceManager(rm1, odd_nbuf, 60, 0, &mut ret_len), FALSE);
            assert_eq!(last_error(), WAIT_TIMEOUT);

            // Multi-enlistment 2PC: PrePrepare -> Prepare (RM2 votes ReadOnly) -> Commit.
            let tx = CreateTransaction(std::ptr::null(), std::ptr::null(), 0, 0, 0, 0, std::ptr::null());
            assert_ne!(tx, INVALID_HANDLE_VALUE);
            let mask1 = TRANSACTION_NOTIFY_PREPREPARE
                | TRANSACTION_NOTIFY_PREPARE
                | TRANSACTION_NOTIFY_COMMIT
                | TRANSACTION_NOTIFY_ROLLBACK;
            let mask2 = TRANSACTION_NOTIFY_PREPARE | TRANSACTION_NOTIFY_COMMIT | TRANSACTION_NOTIFY_ROLLBACK;
            let en1 = CreateEnlistment(std::ptr::null(), rm1, tx, mask1, 0, 0x101 as LPVOID);
            let en2 = CreateEnlistment(std::ptr::null(), rm2, tx, mask2, 0, 0x202 as LPVOID);
            assert_ne!(en1, INVALID_HANDLE_VALUE);
            assert_ne!(en2, INVALID_HANDLE_VALUE);

            // Enlistment ID, OpenEnlistment, and recovery info blob round-trip.
            let mut eid = [0u8; 16];
            assert_eq!(GetEnlistmentId(en1, eid.as_mut_ptr()), TRUE);
            let en1_open = OpenEnlistment(0, rm1, eid.as_ptr());
            assert_ne!(en1_open, INVALID_HANDLE_VALUE);
            let blob = b"KTMRM-RECOVERY-BLOB";
            assert_eq!(SetEnlistmentRecoveryInformation(en1, blob.len() as u32, blob.as_ptr() as LPVOID), TRUE);
            let mut used = 0u32;
            let mut rbuf = [0u8; 32];
            assert_eq!(GetEnlistmentRecoveryInformation(en1_open, 4, rbuf.as_mut_ptr() as LPVOID, &mut used), FALSE);
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(used, blob.len() as u32);
            assert_eq!(
                GetEnlistmentRecoveryInformation(en1_open, 30, rbuf.as_mut_ptr().add(1) as LPVOID, &mut used),
                TRUE
            );
            assert_eq!(used, blob.len() as u32);
            assert_eq!(&rbuf[1..1 + blob.len()], blob);
            assert!(handles::close(en1_open));

            assert_eq!(CommitTransactionAsync(tx), TRUE);
            assert_eq!(GetNotificationResourceManager(rm1, odd_nbuf, 60, 0, &mut ret_len), TRUE);
            let n = std::ptr::read_unaligned(odd_nbuf);
            assert_eq!(n.TransactionKey, 0x101);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_PREPREPARE);
            assert_eq!(PrePrepareComplete(en1, std::ptr::null()), TRUE);

            // Now both RM1 and RM2 get PREPARE.
            assert_eq!(GetNotificationResourceManager(rm1, odd_nbuf, 60, 0, &mut ret_len), TRUE);
            assert_eq!(std::ptr::read_unaligned(odd_nbuf).TransactionNotification, TRANSACTION_NOTIFY_PREPARE);
            assert_eq!(GetNotificationResourceManager(rm2, odd_nbuf, 60, 0, &mut ret_len), TRUE);
            assert_eq!(std::ptr::read_unaligned(odd_nbuf).TransactionNotification, TRANSACTION_NOTIFY_PREPARE);
            assert_eq!(ReadOnlyEnlistment(en2, std::ptr::null()), TRUE);
            assert_eq!(PrepareComplete(en1, std::ptr::null()), TRUE);

            // RM1 gets COMMIT, RM2 does not (ReadOnly).
            assert_eq!(GetNotificationResourceManager(rm1, odd_nbuf, 60, 0, &mut ret_len), TRUE);
            assert_eq!(std::ptr::read_unaligned(odd_nbuf).TransactionNotification, TRANSACTION_NOTIFY_COMMIT);
            assert_eq!(GetNotificationResourceManager(rm2, odd_nbuf, 60, 0, &mut ret_len), FALSE);
            assert_eq!(last_error(), WAIT_TIMEOUT);
            assert_eq!(CommitComplete(en1, std::ptr::null()), TRUE);

            let mut outcome = 0u32;
            assert_eq!(
                GetTransactionInformation(tx, &mut outcome, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), 0, std::ptr::null_mut()),
                TRUE
            );
            assert_eq!(outcome, TRANSACTION_OUTCOME_COMMITTED);

            // RecoverEnlistment re-delivers committed outcome with new key.
            assert_eq!(RecoverEnlistment(en1, 0x999 as LPVOID), TRUE);
            assert_eq!(GetNotificationResourceManager(rm1, odd_nbuf, 60, 0, &mut ret_len), TRUE);
            let n = std::ptr::read_unaligned(odd_nbuf);
            assert_eq!(n.TransactionKey, 0x999);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_COMMIT);

            assert!(handles::close(en1));
            assert!(handles::close(en2));
            assert!(handles::close(tx));

            // Single-phase commit + SinglePhaseReject -> fallback to Prepare -> Commit.
            let tx_sp = CreateTransaction(std::ptr::null(), std::ptr::null(), 0, 0, 0, 0, std::ptr::null());
            let mask_sp = TRANSACTION_NOTIFY_SINGLE_PHASE_COMMIT
                | TRANSACTION_NOTIFY_PREPARE
                | TRANSACTION_NOTIFY_COMMIT
                | TRANSACTION_NOTIFY_ROLLBACK;
            let en_sp = CreateEnlistment(std::ptr::null(), rm1, tx_sp, mask_sp, 0, 0x555 as LPVOID);
            assert_ne!(en_sp, INVALID_HANDLE_VALUE);
            assert_eq!(CommitTransactionAsync(tx_sp), TRUE);
            assert_eq!(GetNotificationResourceManager(rm1, odd_nbuf, 60, 0, &mut ret_len), TRUE);
            assert_eq!(
                std::ptr::read_unaligned(odd_nbuf).TransactionNotification,
                TRANSACTION_NOTIFY_SINGLE_PHASE_COMMIT
            );
            assert_eq!(SinglePhaseReject(en_sp, std::ptr::null()), TRUE);
            assert_eq!(GetNotificationResourceManager(rm1, odd_nbuf, 60, 0, &mut ret_len), TRUE);
            assert_eq!(
                std::ptr::read_unaligned(odd_nbuf).TransactionNotification,
                TRANSACTION_NOTIFY_PREPARE
            );
            assert_eq!(PrepareComplete(en_sp, std::ptr::null()), TRUE);
            assert_eq!(GetNotificationResourceManager(rm1, odd_nbuf, 60, 0, &mut ret_len), TRUE);
            assert_eq!(
                std::ptr::read_unaligned(odd_nbuf).TransactionNotification,
                TRANSACTION_NOTIFY_COMMIT
            );
            assert_eq!(CommitComplete(en_sp, std::ptr::null()), TRUE);

            assert!(handles::close(en_sp));
            assert!(handles::close(tx_sp));
            assert!(handles::close(rm2));
            assert!(handles::close(rm1));
            assert!(handles::close(tm));
        }
    }

    #[test]
    fn superior_enlistment_rollback_and_async_iocp_notifications() {
        unsafe {
            let tm = CreateTransactionManager(std::ptr::null(), std::ptr::null(), TRANSACTION_MANAGER_VOLATILE, 0);
            let rm_sup_id = [0x31u8; 16];
            let rm_sub_id = [0x32u8; 16];
            let rm_sup = CreateResourceManager(std::ptr::null(), rm_sup_id.as_ptr(), RESOURCE_MANAGER_VOLATILE, tm, std::ptr::null());
            let rm_sub = CreateResourceManager(std::ptr::null(), rm_sub_id.as_ptr(), RESOURCE_MANAGER_VOLATILE, tm, std::ptr::null());

            // Bind IOCP to rm_sub and post async notification before transaction advances.
            let iocp = crate::kernel32::file::CreateIoCompletionPort(INVALID_HANDLE_VALUE, std::ptr::null_mut(), 0, 1);
            assert!(!iocp.is_null());
            assert_eq!(SetResourceManagerCompletionPort(rm_sub, iocp, 0xCAFE_1234), TRUE);

            let tx = CreateTransaction(std::ptr::null(), std::ptr::null(), 0, 0, 0, 0, std::ptr::null());
            let sup_mask = TRANSACTION_NOTIFY_COMMIT_REQUEST
                | TRANSACTION_NOTIFY_PREPREPARE_COMPLETE
                | TRANSACTION_NOTIFY_PREPARE_COMPLETE
                | TRANSACTION_NOTIFY_COMMIT_COMPLETE
                | TRANSACTION_NOTIFY_ROLLBACK_COMPLETE;
            let sub_mask = TRANSACTION_NOTIFY_PREPREPARE
                | TRANSACTION_NOTIFY_PREPARE
                | TRANSACTION_NOTIFY_COMMIT
                | TRANSACTION_NOTIFY_ROLLBACK;
            let en_sup = CreateEnlistment(std::ptr::null(), rm_sup, tx, sup_mask, ENLISTMENT_SUPERIOR, 0xA1 as LPVOID);
            let en_sub = CreateEnlistment(std::ptr::null(), rm_sub, tx, sub_mask, 0, 0xB2 as LPVOID);
            assert_ne!(en_sup, INVALID_HANDLE_VALUE);
            assert_ne!(en_sub, INVALID_HANDLE_VALUE);

            // Second superior fails; subordinate calling PrePrepareEnlistment fails.
            assert_eq!(
                CreateEnlistment(std::ptr::null(), rm_sup, tx, sup_mask, ENLISTMENT_SUPERIOR, std::ptr::null_mut()),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_TRANSACTION_SUPERIOR_EXISTS);
            assert_eq!(PrePrepareEnlistment(en_sub, std::ptr::null()), FALSE);
            assert_eq!(last_error(), ERROR_ENLISTMENT_NOT_SUPERIOR);

            // Queue pending async receive on rm_sub with event + IOCP.
            let ev = crate::kernel32::threads::CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let mut async_notif = TRANSACTION_NOTIFICATION {
                TransactionKey: 0,
                TransactionNotification: 0,
                _pad0: 0,
                TmVirtualClock: 0,
                ArgumentLength: 0,
                _pad1: 0,
            };
            let mut async_len = 0u32;
            let mut ov = OVERLAPPED {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                h_event: ev,
            };
            assert_eq!(
                GetNotificationResourceManagerAsync(rm_sub, &mut async_notif, 32, &mut async_len, &mut ov),
                FALSE
            );
            assert_eq!(last_error(), ERROR_IO_PENDING);

            // Superior initiates PrePrepare -> completes async receive + signals event + posts IOCP.
            assert_eq!(PrePrepareEnlistment(en_sup, std::ptr::null()), TRUE);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            assert_eq!(async_len, 32);
            assert_eq!(async_notif.TransactionKey, 0xB2);
            assert_eq!(async_notif.TransactionNotification, TRANSACTION_NOTIFY_PREPREPARE);

            let mut bytes = 0u32;
            let mut key = 0usize;
            let mut out_ov: *mut OVERLAPPED = std::ptr::null_mut();
            assert_eq!(
                crate::kernel32::file::GetQueuedCompletionStatus(iocp, &mut bytes, &mut key, &mut out_ov, 0),
                TRUE
            );
            assert_eq!(bytes, 32);
            assert_eq!(key, 0xCAFE_1234);
            assert_eq!(out_ov, &mut ov as *mut OVERLAPPED);

            // Complete PrePrepare -> superior gets PREPREPARE_COMPLETE -> Prepare -> Rollback.
            assert_eq!(PrePrepareComplete(en_sub, std::ptr::null()), TRUE);
            let mut sup_notif = async_notif;
            let mut sup_len = 0u32;
            assert_eq!(GetNotificationResourceManager(rm_sup, &mut sup_notif, 32, 0, &mut sup_len), TRUE);
            assert_eq!(sup_notif.TransactionNotification, TRANSACTION_NOTIFY_PREPREPARE_COMPLETE);

            assert_eq!(PrepareEnlistment(en_sup, std::ptr::null()), TRUE);
            assert_eq!(GetNotificationResourceManager(rm_sub, &mut async_notif, 32, 0, &mut async_len), TRUE);
            assert_eq!(async_notif.TransactionNotification, TRANSACTION_NOTIFY_PREPARE);
            assert_eq!(PrepareComplete(en_sub, std::ptr::null()), TRUE);
            assert_eq!(GetNotificationResourceManager(rm_sup, &mut sup_notif, 32, 0, &mut sup_len), TRUE);
            assert_eq!(sup_notif.TransactionNotification, TRANSACTION_NOTIFY_PREPARE_COMPLETE);

            // Superior drives RollbackEnlistment -> subordinate gets ROLLBACK -> RollbackComplete -> superior gets ROLLBACK_COMPLETE.
            assert_eq!(RollbackEnlistment(en_sup, std::ptr::null()), TRUE);
            assert_eq!(GetNotificationResourceManager(rm_sub, &mut async_notif, 32, 0, &mut async_len), TRUE);
            assert_eq!(async_notif.TransactionNotification, TRANSACTION_NOTIFY_ROLLBACK);
            assert_eq!(RollbackComplete(en_sub, std::ptr::null()), TRUE);
            assert_eq!(GetNotificationResourceManager(rm_sup, &mut sup_notif, 32, 0, &mut sup_len), TRUE);
            assert_eq!(sup_notif.TransactionNotification, TRANSACTION_NOTIFY_ROLLBACK_COMPLETE);

            // Also verify CommitEnlistment path on a second transaction.
            let tx2 = CreateTransaction(std::ptr::null(), std::ptr::null(), 0, 0, 0, 0, std::ptr::null());
            let en_sup2 = CreateEnlistment(std::ptr::null(), rm_sup, tx2, sup_mask, ENLISTMENT_SUPERIOR, 0xC1 as LPVOID);
            let en_sub2 = CreateEnlistment(std::ptr::null(), rm_sub, tx2, sub_mask, 0, 0xD2 as LPVOID);
            assert_eq!(CommitEnlistment(en_sup2, std::ptr::null()), TRUE);
            assert_eq!(GetNotificationResourceManager(rm_sub, &mut async_notif, 32, 0, &mut async_len), TRUE);
            assert_eq!(async_notif.TransactionNotification, TRANSACTION_NOTIFY_COMMIT);
            assert_eq!(CommitComplete(en_sub2, std::ptr::null()), TRUE);
            assert_eq!(GetNotificationResourceManager(rm_sup, &mut sup_notif, 32, 0, &mut sup_len), TRUE);
            assert_eq!(sup_notif.TransactionNotification, TRANSACTION_NOTIFY_COMMIT_COMPLETE);

            assert!(handles::close(en_sub2));
            assert!(handles::close(en_sup2));
            assert!(handles::close(tx2));
            assert!(handles::close(ev));
            assert!(handles::close(iocp));
            assert!(handles::close(en_sub));
            assert!(handles::close(en_sup));
            assert!(handles::close(tx));
            assert!(handles::close(rm_sub));
            assert!(handles::close(rm_sup));
            assert!(handles::close(tm));
        }
    }

    #[test]
    fn rollback_enlistment_rejects_prepared_readonly_committed_and_rolledback() {
        unsafe {
            let tm = CreateTransactionManager(
                std::ptr::null(),
                std::ptr::null(),
                TRANSACTION_MANAGER_VOLATILE,
                0,
            );
            let rm_sup = CreateResourceManager(
                std::ptr::null(),
                [0x41u8; 16].as_ptr(),
                RESOURCE_MANAGER_VOLATILE,
                tm,
                std::ptr::null(),
            );
            let rm_sub1 = CreateResourceManager(
                std::ptr::null(),
                [0x42u8; 16].as_ptr(),
                RESOURCE_MANAGER_VOLATILE,
                tm,
                std::ptr::null(),
            );
            let rm_sub2 = CreateResourceManager(
                std::ptr::null(),
                [0x43u8; 16].as_ptr(),
                RESOURCE_MANAGER_VOLATILE,
                tm,
                std::ptr::null(),
            );

            let sup_mask = TRANSACTION_NOTIFY_COMMIT_REQUEST
                | TRANSACTION_NOTIFY_PREPARE_COMPLETE
                | TRANSACTION_NOTIFY_COMMIT_COMPLETE
                | TRANSACTION_NOTIFY_ROLLBACK_COMPLETE;
            let sub_mask = TRANSACTION_NOTIFY_PREPARE
                | TRANSACTION_NOTIFY_COMMIT
                | TRANSACTION_NOTIFY_ROLLBACK;

            let tx = CreateTransaction(std::ptr::null(), std::ptr::null(), 0, 0, 0, 0, std::ptr::null());
            let en_sup = CreateEnlistment(std::ptr::null(), rm_sup, tx, sup_mask, ENLISTMENT_SUPERIOR, 1 as LPVOID);
            let en_sub1 = CreateEnlistment(std::ptr::null(), rm_sub1, tx, sub_mask, 0, 2 as LPVOID);
            let en_sub2 = CreateEnlistment(std::ptr::null(), rm_sub2, tx, sub_mask, 0, 3 as LPVOID);

            let mut n = TRANSACTION_NOTIFICATION {
                TransactionKey: 0,
                TransactionNotification: 0,
                _pad0: 0,
                TmVirtualClock: 0,
                ArgumentLength: 0,
                _pad1: 0,
            };
            let mut ret_len = 0u32;

            assert_eq!(PrepareEnlistment(en_sup, std::ptr::null()), TRUE);
            assert_eq!(GetNotificationResourceManager(rm_sub1, &mut n, 32, 0, &mut ret_len), TRUE);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_PREPARE);
            assert_eq!(GetNotificationResourceManager(rm_sub2, &mut n, 32, 0, &mut ret_len), TRUE);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_PREPARE);

            // en_sub1 votes Prepared, en_sub2 votes ReadOnly -> neither may abort via RollbackEnlistment.
            assert_eq!(PrepareComplete(en_sub1, std::ptr::null()), TRUE);
            assert_eq!(ReadOnlyEnlistment(en_sub2, std::ptr::null()), TRUE);
            assert_eq!(GetNotificationResourceManager(rm_sup, &mut n, 32, 0, &mut ret_len), TRUE);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_PREPARE_COMPLETE);

            assert_eq!(RollbackEnlistment(en_sub1, std::ptr::null()), FALSE);
            assert_eq!(last_error(), ERROR_TRANSACTION_REQUEST_NOT_VALID);
            assert_eq!(RollbackEnlistment(en_sub2, std::ptr::null()), FALSE);
            assert_eq!(last_error(), ERROR_TRANSACTION_REQUEST_NOT_VALID);

            // Transaction remains undetermined and superior can still commit.
            let mut outcome = 0u32;
            assert_eq!(
                GetTransactionInformation(tx, &mut outcome, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), 0, std::ptr::null_mut()),
                TRUE
            );
            assert_eq!(outcome, TRANSACTION_OUTCOME_UNDETERMINED);

            assert_eq!(CommitEnlistment(en_sup, std::ptr::null()), TRUE);
            assert_eq!(GetNotificationResourceManager(rm_sub1, &mut n, 32, 0, &mut ret_len), TRUE);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_COMMIT);

            // CommitSent & Committed subordinates reject RollbackEnlistment with ERROR_TRANSACTION_REQUEST_NOT_VALID.
            assert_eq!(RollbackEnlistment(en_sub1, std::ptr::null()), FALSE);
            assert_eq!(last_error(), ERROR_TRANSACTION_REQUEST_NOT_VALID);
            assert_eq!(CommitComplete(en_sub1, std::ptr::null()), TRUE);
            assert_eq!(RollbackEnlistment(en_sub1, std::ptr::null()), FALSE);
            assert_eq!(last_error(), ERROR_TRANSACTION_REQUEST_NOT_VALID);
            assert_eq!(GetNotificationResourceManager(rm_sup, &mut n, 32, 0, &mut ret_len), TRUE);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_COMMIT_COMPLETE);

            assert!(handles::close(en_sub2));
            assert!(handles::close(en_sub1));
            assert!(handles::close(en_sup));
            assert!(handles::close(tx));

            // RollbackSent & RolledBack subordinates also reject RollbackEnlistment.
            let tx2 = CreateTransaction(std::ptr::null(), std::ptr::null(), 0, 0, 0, 0, std::ptr::null());
            let en2_a = CreateEnlistment(std::ptr::null(), rm_sub1, tx2, sub_mask, 0, 10 as LPVOID);
            let en2_b = CreateEnlistment(std::ptr::null(), rm_sub2, tx2, sub_mask, 0, 11 as LPVOID);
            assert_eq!(RollbackTransactionAsync(tx2), TRUE);
            assert_eq!(GetNotificationResourceManager(rm_sub1, &mut n, 32, 0, &mut ret_len), TRUE);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_ROLLBACK);
            assert_eq!(RollbackEnlistment(en2_a, std::ptr::null()), FALSE);
            assert_eq!(last_error(), ERROR_TRANSACTION_REQUEST_NOT_VALID);
            assert_eq!(RollbackComplete(en2_a, std::ptr::null()), TRUE);
            assert_eq!(RollbackEnlistment(en2_a, std::ptr::null()), FALSE);
            assert_eq!(last_error(), ERROR_TRANSACTION_REQUEST_NOT_VALID);
            assert_eq!(GetNotificationResourceManager(rm_sub2, &mut n, 32, 0, &mut ret_len), TRUE);
            assert_eq!(RollbackComplete(en2_b, std::ptr::null()), TRUE);

            assert!(handles::close(en2_b));
            assert!(handles::close(en2_a));
            assert!(handles::close(tx2));
            assert!(handles::close(rm_sub2));
            assert!(handles::close(rm_sub1));
            assert!(handles::close(rm_sup));
            assert!(handles::close(tm));
        }
    }

    #[test]
    fn superior_commit_request_phase_blocks_duplicate_and_late_enlistment() {
        unsafe {
            let tm = CreateTransactionManager(
                std::ptr::null(),
                std::ptr::null(),
                TRANSACTION_MANAGER_VOLATILE,
                0,
            );
            let rm_sup = CreateResourceManager(
                std::ptr::null(),
                [0x51u8; 16].as_ptr(),
                RESOURCE_MANAGER_VOLATILE,
                tm,
                std::ptr::null(),
            );
            let rm_sub = CreateResourceManager(
                std::ptr::null(),
                [0x52u8; 16].as_ptr(),
                RESOURCE_MANAGER_VOLATILE,
                tm,
                std::ptr::null(),
            );

            let tx = CreateTransaction(std::ptr::null(), std::ptr::null(), 0, 0, 0, 0, std::ptr::null());
            let sup_mask = TRANSACTION_NOTIFY_COMMIT_REQUEST
                | TRANSACTION_NOTIFY_PREPREPARE_COMPLETE
                | TRANSACTION_NOTIFY_PREPARE_COMPLETE
                | TRANSACTION_NOTIFY_COMMIT_COMPLETE;
            let sub_mask = TRANSACTION_NOTIFY_PREPREPARE
                | TRANSACTION_NOTIFY_PREPARE
                | TRANSACTION_NOTIFY_COMMIT
                | TRANSACTION_NOTIFY_ROLLBACK;
            let en_sup = CreateEnlistment(std::ptr::null(), rm_sup, tx, sup_mask, ENLISTMENT_SUPERIOR, 0x11 as LPVOID);
            let en_sub = CreateEnlistment(std::ptr::null(), rm_sub, tx, sub_mask, 0, 0x22 as LPVOID);

            let mut n = TRANSACTION_NOTIFICATION {
                TransactionKey: 0,
                TransactionNotification: 0,
                _pad0: 0,
                TmVirtualClock: 0,
                ArgumentLength: 0,
                _pad1: 0,
            };
            let mut ret_len = 0u32;

            // First CommitTransactionAsync transitions to CommitRequested and emits COMMIT_REQUEST.
            assert_eq!(CommitTransactionAsync(tx), TRUE);
            assert_eq!(GetNotificationResourceManager(rm_sup, &mut n, 32, 0, &mut ret_len), TRUE);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_COMMIT_REQUEST);

            // Second CommitTransactionAsync is rejected and emits no duplicate request.
            assert_eq!(CommitTransactionAsync(tx), FALSE);
            assert_eq!(last_error(), ERROR_TRANSACTION_REQUEST_NOT_VALID);
            assert_eq!(GetNotificationResourceManager(rm_sup, &mut n, 32, 0, &mut ret_len), FALSE);
            assert_eq!(last_error(), WAIT_TIMEOUT);

            // Late enlistment while in CommitRequested is rejected.
            assert_eq!(
                CreateEnlistment(std::ptr::null(), rm_sub, tx, sub_mask, 0, 0x33 as LPVOID),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_TRANSACTION_NOT_ACTIVE);

            // Superior can still drive full 2PC from CommitRequested.
            assert_eq!(PrePrepareEnlistment(en_sup, std::ptr::null()), TRUE);
            assert_eq!(GetNotificationResourceManager(rm_sub, &mut n, 32, 0, &mut ret_len), TRUE);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_PREPREPARE);
            assert_eq!(PrePrepareComplete(en_sub, std::ptr::null()), TRUE);
            assert_eq!(GetNotificationResourceManager(rm_sup, &mut n, 32, 0, &mut ret_len), TRUE);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_PREPREPARE_COMPLETE);

            assert_eq!(PrepareEnlistment(en_sup, std::ptr::null()), TRUE);
            assert_eq!(GetNotificationResourceManager(rm_sub, &mut n, 32, 0, &mut ret_len), TRUE);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_PREPARE);
            assert_eq!(PrepareComplete(en_sub, std::ptr::null()), TRUE);
            assert_eq!(GetNotificationResourceManager(rm_sup, &mut n, 32, 0, &mut ret_len), TRUE);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_PREPARE_COMPLETE);

            assert_eq!(CommitEnlistment(en_sup, std::ptr::null()), TRUE);
            assert_eq!(GetNotificationResourceManager(rm_sub, &mut n, 32, 0, &mut ret_len), TRUE);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_COMMIT);
            assert_eq!(CommitComplete(en_sub, std::ptr::null()), TRUE);
            assert_eq!(GetNotificationResourceManager(rm_sup, &mut n, 32, 0, &mut ret_len), TRUE);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_COMMIT_COMPLETE);

            assert!(handles::close(en_sub));
            assert!(handles::close(en_sup));
            assert!(handles::close(tx));
            assert!(handles::close(rm_sub));
            assert!(handles::close(rm_sup));
            assert!(handles::close(tm));
        }
    }

    #[test]
    fn sync_rollback_and_commit_wait_for_subordinate_completion() {
        use std::sync::atomic::{AtomicBool, Ordering};
        unsafe {
            let tm = CreateTransactionManager(
                std::ptr::null(),
                std::ptr::null(),
                TRANSACTION_MANAGER_VOLATILE,
                0,
            );
            let rm = CreateResourceManager(
                std::ptr::null(),
                [0x61u8; 16].as_ptr(),
                RESOURCE_MANAGER_VOLATILE,
                tm,
                std::ptr::null(),
            );
            let mask = TRANSACTION_NOTIFY_PREPARE
                | TRANSACTION_NOTIFY_COMMIT
                | TRANSACTION_NOTIFY_ROLLBACK;

            let mut n = TRANSACTION_NOTIFICATION {
                TransactionKey: 0,
                TransactionNotification: 0,
                _pad0: 0,
                TmVirtualClock: 0,
                ArgumentLength: 0,
                _pad1: 0,
            };
            let mut ret_len = 0u32;

            // Async rollback returns immediately before RollbackComplete; handle signals only after RollbackComplete.
            let tx_async = CreateTransaction(std::ptr::null(), std::ptr::null(), 0, 0, 0, 0, std::ptr::null());
            let en_async = CreateEnlistment(std::ptr::null(), rm, tx_async, mask, 0, 1 as LPVOID);
            assert_eq!(RollbackTransactionAsync(tx_async), TRUE);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(tx_async, 0), WAIT_TIMEOUT);
            assert_eq!(GetNotificationResourceManager(rm, &mut n, 32, 0, &mut ret_len), TRUE);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_ROLLBACK);
            assert_eq!(RollbackComplete(en_async, std::ptr::null()), TRUE);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(tx_async, 0), WAIT_OBJECT_0);
            assert!(handles::close(en_async));
            assert!(handles::close(tx_async));

            // Synchronous RollbackTransaction blocks until subordinate calls RollbackComplete.
            let tx_rb = CreateTransaction(std::ptr::null(), std::ptr::null(), 0, 0, 0, 0, std::ptr::null());
            let en_rb = CreateEnlistment(std::ptr::null(), rm, tx_rb, mask, 0, 2 as LPVOID);
            let rb_done = Arc::new(AtomicBool::new(false));
            let rb_done_bg = Arc::clone(&rb_done);
            let tx_rb_raw = tx_rb as usize;
            let rb_worker = std::thread::spawn(move || {
                let ok = RollbackTransaction(tx_rb_raw as HANDLE);
                rb_done_bg.store(true, Ordering::Release);
                ok
            });
            assert_eq!(GetNotificationResourceManager(rm, &mut n, 32, 5000, &mut ret_len), TRUE);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_ROLLBACK);
            std::thread::sleep(std::time::Duration::from_millis(15));
            assert!(!rb_done.load(Ordering::Acquire), "RollbackTransaction returned before RollbackComplete");
            assert_eq!(RollbackComplete(en_rb, std::ptr::null()), TRUE);
            assert_eq!(rb_worker.join().unwrap(), TRUE);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(tx_rb, 0), WAIT_OBJECT_0);
            assert!(handles::close(en_rb));
            assert!(handles::close(tx_rb));

            // Synchronous CommitTransaction blocks until subordinate calls CommitComplete.
            let tx_cm = CreateTransaction(std::ptr::null(), std::ptr::null(), 0, 0, 0, 0, std::ptr::null());
            let en_cm = CreateEnlistment(std::ptr::null(), rm, tx_cm, mask, 0, 3 as LPVOID);
            let cm_done = Arc::new(AtomicBool::new(false));
            let cm_done_bg = Arc::clone(&cm_done);
            let tx_cm_raw = tx_cm as usize;
            let cm_worker = std::thread::spawn(move || {
                let ok = CommitTransaction(tx_cm_raw as HANDLE);
                cm_done_bg.store(true, Ordering::Release);
                ok
            });
            assert_eq!(GetNotificationResourceManager(rm, &mut n, 32, 5000, &mut ret_len), TRUE);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_PREPARE);
            assert_eq!(PrepareComplete(en_cm, std::ptr::null()), TRUE);
            assert_eq!(GetNotificationResourceManager(rm, &mut n, 32, 5000, &mut ret_len), TRUE);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_COMMIT);
            std::thread::sleep(std::time::Duration::from_millis(15));
            assert!(!cm_done.load(Ordering::Acquire), "CommitTransaction returned before CommitComplete");
            assert_eq!(CommitComplete(en_cm, std::ptr::null()), TRUE);
            assert_eq!(cm_worker.join().unwrap(), TRUE);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(tx_cm, 0), WAIT_OBJECT_0);
            assert!(handles::close(en_cm));
            assert!(handles::close(tx_cm));

            // Synchronous CommitTransaction returns FALSE + ERROR_TRANSACTION_ALREADY_ABORTED when aborted during Prepare.
            let tx_ab = CreateTransaction(std::ptr::null(), std::ptr::null(), 0, 0, 0, 0, std::ptr::null());
            let en_ab = CreateEnlistment(std::ptr::null(), rm, tx_ab, mask, 0, 4 as LPVOID);
            let tx_ab_raw = tx_ab as usize;
            let ab_worker = std::thread::spawn(move || {
                let ok = CommitTransaction(tx_ab_raw as HANDLE);
                (ok, last_error())
            });
            assert_eq!(GetNotificationResourceManager(rm, &mut n, 32, 5000, &mut ret_len), TRUE);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_PREPARE);
            assert_eq!(RollbackEnlistment(en_ab, std::ptr::null()), TRUE);
            assert_eq!(ab_worker.join().unwrap(), (FALSE, ERROR_TRANSACTION_ALREADY_ABORTED));
            assert!(handles::close(en_ab));
            assert!(handles::close(tx_ab));

            assert!(handles::close(rm));
            assert!(handles::close(tm));
        }
    }

    #[test]
    fn async_notification_undersized_buffer_cancel_and_handle_close() {
        const ERROR_OPERATION_ABORTED: u32 = 995;
        unsafe {
            let tm = CreateTransactionManager(
                std::ptr::null(),
                std::ptr::null(),
                TRANSACTION_MANAGER_VOLATILE,
                0,
            );
            let rm_sup = CreateResourceManager(
                std::ptr::null(),
                [0x71u8; 16].as_ptr(),
                RESOURCE_MANAGER_VOLATILE,
                tm,
                std::ptr::null(),
            );
            let rm_sub = CreateResourceManager(
                std::ptr::null(),
                [0x72u8; 16].as_ptr(),
                RESOURCE_MANAGER_VOLATILE,
                tm,
                std::ptr::null(),
            );
            let iocp = crate::kernel32::file::CreateIoCompletionPort(
                INVALID_HANDLE_VALUE,
                std::ptr::null_mut(),
                0,
                1,
            );
            assert_eq!(SetResourceManagerCompletionPort(rm_sub, iocp, 0x7777), TRUE);

            // Prepare subordinate under a superior so it is in-doubt (recoverable -> 64-byte RECOVER notification).
            let tx = CreateTransaction(std::ptr::null(), std::ptr::null(), 0, 0, 0, 0, std::ptr::null());
            let mut uow = [0u8; 16];
            assert_eq!(GetTransactionId(tx, uow.as_mut_ptr()), TRUE);
            let en_sup = CreateEnlistment(
                std::ptr::null(),
                rm_sup,
                tx,
                TRANSACTION_NOTIFY_PREPARE_COMPLETE | TRANSACTION_NOTIFY_COMMIT_COMPLETE,
                ENLISTMENT_SUPERIOR,
                1 as LPVOID,
            );
            let en_sub = CreateEnlistment(
                std::ptr::null(),
                rm_sub,
                tx,
                TRANSACTION_NOTIFY_PREPARE | TRANSACTION_NOTIFY_COMMIT | TRANSACTION_NOTIFY_ROLLBACK,
                0,
                2 as LPVOID,
            );
            let mut eid = [0u8; 16];
            assert_eq!(GetEnlistmentId(en_sub, eid.as_mut_ptr()), TRUE);

            let mut n = TRANSACTION_NOTIFICATION {
                TransactionKey: 0,
                TransactionNotification: 0,
                _pad0: 0,
                TmVirtualClock: 0,
                ArgumentLength: 0,
                _pad1: 0,
            };
            let mut ret_len = 0u32;
            assert_eq!(PrepareEnlistment(en_sup, std::ptr::null()), TRUE);
            assert_eq!(GetNotificationResourceManager(rm_sub, &mut n, 32, 0, &mut ret_len), TRUE);
            assert_eq!(PrepareComplete(en_sub, std::ptr::null()), TRUE);
            assert_eq!(GetNotificationResourceManager(rm_sup, &mut n, 32, 0, &mut ret_len), TRUE);

            // Queue a 32-byte pending async receive (too small for 64-byte TRANSACTION_NOTIFY_RECOVER).
            let ev = crate::kernel32::threads::CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            let mut ov = OVERLAPPED {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                h_event: ev,
            };
            let mut small_buf = [0u8; 32];
            let mut small_ret = 0u32;
            assert_eq!(
                GetNotificationResourceManagerAsync(
                    rm_sub,
                    small_buf.as_mut_ptr() as *mut TRANSACTION_NOTIFICATION,
                    32,
                    &mut small_ret,
                    &mut ov,
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_IO_PENDING);

            // RecoverResourceManager enqueues 64-byte TRANSACTION_NOTIFY_RECOVER + 32-byte LAST_RECOVER.
            // The undersized pending async request must fail immediately with ERROR_INSUFFICIENT_BUFFER (needed = 64).
            assert_eq!(RecoverResourceManager(rm_sub), TRUE);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            let mut ov_bytes = 0u32;
            assert_eq!(
                crate::kernel32::file::GetOverlappedResult(rm_sub, &mut ov, &mut ov_bytes, FALSE),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(ov_bytes, 64);
            assert_eq!(small_ret, 64);

            let mut qbytes = 0u32;
            let mut qkey = 0usize;
            let mut qov: *mut OVERLAPPED = std::ptr::null_mut();
            assert_eq!(
                crate::kernel32::file::GetQueuedCompletionStatus(iocp, &mut qbytes, &mut qkey, &mut qov, 0),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(qbytes, 64);
            assert_eq!(qkey, 0x7777);
            assert_eq!(qov, &mut ov as *mut OVERLAPPED);

            // Retry with a 64-byte buffer succeeds and delivers TRANSACTION_NOTIFY_RECOVER with EnlistmentId + UOW.
            let mut big_buf = [0u8; 64];
            let mut big_ret = 0u32;
            let mut ov2 = OVERLAPPED {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                h_event: ev,
            };
            assert_eq!(
                GetNotificationResourceManagerAsync(
                    rm_sub,
                    big_buf.as_mut_ptr() as *mut TRANSACTION_NOTIFICATION,
                    64,
                    &mut big_ret,
                    &mut ov2,
                ),
                TRUE
            );
            assert_eq!(big_ret, 64);
            let hdr = std::ptr::read_unaligned(big_buf.as_ptr() as *const TRANSACTION_NOTIFICATION);
            assert_eq!(hdr.TransactionNotification, TRANSACTION_NOTIFY_RECOVER);
            assert_eq!(hdr.ArgumentLength, 32);
            assert_eq!(&big_buf[32..48], &eid);
            assert_eq!(&big_buf[48..64], &uow);
            assert_eq!(
                crate::kernel32::file::GetQueuedCompletionStatus(iocp, &mut qbytes, &mut qkey, &mut qov, 0),
                TRUE
            );
            assert_eq!(qbytes, 64);
            assert_eq!(qov, &mut ov2 as *mut OVERLAPPED);

            // Drain TRANSACTION_NOTIFY_LAST_RECOVER.
            assert_eq!(GetNotificationResourceManager(rm_sub, &mut n, 32, 0, &mut ret_len), TRUE);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_LAST_RECOVER);

            // Pending async request cancelled via CancelIoEx completes with ERROR_OPERATION_ABORTED.
            let mut ov_c = OVERLAPPED {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                h_event: ev,
            };
            assert_eq!(
                GetNotificationResourceManagerAsync(
                    rm_sub,
                    big_buf.as_mut_ptr() as *mut TRANSACTION_NOTIFICATION,
                    64,
                    &mut big_ret,
                    &mut ov_c,
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_IO_PENDING);
            assert_eq!(crate::kernel32::file::CancelIoEx(rm_sub, &mut ov_c), TRUE);
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            assert_eq!(
                crate::kernel32::file::GetOverlappedResult(rm_sub, &mut ov_c, &mut ov_bytes, FALSE),
                FALSE
            );
            assert_eq!(last_error(), ERROR_OPERATION_ABORTED);
            assert_eq!(
                crate::kernel32::file::GetQueuedCompletionStatus(iocp, &mut qbytes, &mut qkey, &mut qov, 0),
                FALSE
            );
            assert_eq!(last_error(), ERROR_OPERATION_ABORTED);
            assert_eq!(qov, &mut ov_c as *mut OVERLAPPED);
            assert_eq!(crate::kernel32::file::CancelIoEx(rm_sub, &mut ov_c), FALSE);
            assert_eq!(last_error(), ERROR_NOT_FOUND);

            // Pending async request cancelled automatically when the RM handle closes.
            let mut ov_close = OVERLAPPED {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                h_event: ev,
            };
            assert_eq!(
                GetNotificationResourceManagerAsync(
                    rm_sub,
                    big_buf.as_mut_ptr() as *mut TRANSACTION_NOTIFICATION,
                    64,
                    &mut big_ret,
                    &mut ov_close,
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_IO_PENDING);
            assert!(handles::close(rm_sub));
            assert_eq!(crate::kernel32::threads::WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            assert_eq!(
                crate::kernel32::file::GetOverlappedResult(INVALID_HANDLE_VALUE, &mut ov_close, &mut ov_bytes, FALSE),
                FALSE
            );
            assert_eq!(last_error(), ERROR_OPERATION_ABORTED);

            assert!(handles::close(en_sub));
            assert!(handles::close(en_sup));
            assert!(handles::close(tx));
            assert!(handles::close(ev));
            assert!(handles::close(iocp));
            assert!(handles::close(rm_sup));
            assert!(handles::close(tm));
        }
    }

    #[test]
    fn durable_tm_reopen_options_mask_cross_tm_iocp_and_recover_enlistment() {
        unsafe {
            // Unavailable / invalid TM, RM, Transaction options rejected.
            let log_bad = to_wide_z("C:\\ktm\\unit_opts_bad.blf");
            assert_eq!(
                CreateTransactionManager(std::ptr::null(), log_bad.as_ptr(), 0, 1),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                CreateTransactionManager(
                    std::ptr::null(),
                    log_bad.as_ptr(),
                    TRANSACTION_MANAGER_CORRUPT_FOR_RECOVERY,
                    0,
                ),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                CreateTransactionManager(
                    std::ptr::null(),
                    log_bad.as_ptr(),
                    TRANSACTION_MANAGER_COMMIT_SYSTEM_VOLUME,
                    0,
                ),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_NOT_SUPPORTED);
            assert_eq!(
                CreateTransaction(std::ptr::null(), std::ptr::null(), 0x2, 0, 0, 0, std::ptr::null()),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            // Durable TM survives handle close for OpenTransactionManager(LogFileName) & RenameTransactionManager.
            let log_a = to_wide_z("C:\\ktm\\unit_reopen_a.blf");
            let log_b = to_wide_z("C:\\ktm\\unit_reopen_b.blf");
            let tm_dur = CreateTransactionManager(std::ptr::null(), log_a.as_ptr(), 0, 0);
            assert_ne!(tm_dur, INVALID_HANDLE_VALUE);
            let mut tm_id = [0u8; 16];
            assert_eq!(GetTransactionManagerId(tm_dur, tm_id.as_mut_ptr()), TRUE);
            let target_clk: i64 = 77;
            assert_eq!(RollforwardTransactionManager(tm_dur, &target_clk), TRUE);
            assert_eq!(OpenTransactionManager(log_a.as_ptr(), 0, 1), INVALID_HANDLE_VALUE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(OpenTransactionManagerById(tm_id.as_ptr(), 0, 1), INVALID_HANDLE_VALUE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert!(handles::close(tm_dur));

            // After close: OpenTransactionManagerById fails, CreateTransactionManager collides, OpenTransactionManager reopens.
            assert_eq!(OpenTransactionManagerById(tm_id.as_ptr(), 0, 0), INVALID_HANDLE_VALUE);
            assert_eq!(last_error(), ERROR_TRANSACTIONMANAGER_NOT_FOUND);
            assert_eq!(
                CreateTransactionManager(std::ptr::null(), log_a.as_ptr(), 0, 0),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_ALREADY_EXISTS);
            assert_eq!(RenameTransactionManager(log_b.as_ptr(), tm_id.as_ptr()), TRUE);
            let tm_reopened = OpenTransactionManager(log_b.as_ptr(), 0, 0);
            assert_ne!(tm_reopened, INVALID_HANDLE_VALUE);
            let mut reopened_id = [0u8; 16];
            assert_eq!(GetTransactionManagerId(tm_reopened, reopened_id.as_mut_ptr()), TRUE);
            assert_eq!(reopened_id, tm_id);
            let mut reopened_clk = 0i64;
            assert_eq!(GetCurrentClockTransactionManager(tm_reopened, &mut reopened_clk), TRUE);
            assert_eq!(reopened_clk, 77);

            // RESOURCE_MANAGER_COMMUNICATION is rejected with ERROR_NOT_SUPPORTED.
            assert_eq!(
                CreateResourceManager(
                    std::ptr::null(),
                    [0x80u8; 16].as_ptr(),
                    RESOURCE_MANAGER_COMMUNICATION,
                    tm_reopened,
                    std::ptr::null(),
                ),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_NOT_SUPPORTED);

            // Invalid high bit (0x8000_0000) in NotificationMask & cross-TM enlistment rejected.
            let tm_other = CreateTransactionManager(
                std::ptr::null(),
                std::ptr::null(),
                TRANSACTION_MANAGER_VOLATILE,
                0,
            );
            let rm_a = CreateResourceManager(
                std::ptr::null(),
                [0x81u8; 16].as_ptr(),
                RESOURCE_MANAGER_VOLATILE,
                tm_reopened,
                std::ptr::null(),
            );
            let rm_sup = CreateResourceManager(
                std::ptr::null(),
                [0x82u8; 16].as_ptr(),
                RESOURCE_MANAGER_VOLATILE,
                tm_reopened,
                std::ptr::null(),
            );
            let rm_b = CreateResourceManager(
                std::ptr::null(),
                [0x83u8; 16].as_ptr(),
                RESOURCE_MANAGER_VOLATILE,
                tm_other,
                std::ptr::null(),
            );

            // SetResourceManagerCompletionPort must reject double-binding instead of overwriting.
            let iocp1 = crate::kernel32::file::CreateIoCompletionPort(INVALID_HANDLE_VALUE, std::ptr::null_mut(), 0, 1);
            let iocp2 = crate::kernel32::file::CreateIoCompletionPort(INVALID_HANDLE_VALUE, std::ptr::null_mut(), 0, 1);
            assert_eq!(SetResourceManagerCompletionPort(rm_a, iocp1, 0x1111), TRUE);
            assert_eq!(SetResourceManagerCompletionPort(rm_a, iocp2, 0x2222), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            let tx = CreateTransaction(std::ptr::null(), std::ptr::null(), 0, 0, 0, 0, std::ptr::null());
            assert_eq!(
                CreateEnlistment(
                    std::ptr::null(),
                    rm_a,
                    tx,
                    TRANSACTION_NOTIFY_PREPARE | 0x8000_0000,
                    0,
                    std::ptr::null_mut(),
                ),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                CreateEnlistment(std::ptr::null(), rm_a, tx, 0x8000_0000, 0, std::ptr::null_mut()),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            let en_sup = CreateEnlistment(
                std::ptr::null(),
                rm_sup,
                tx,
                TRANSACTION_NOTIFY_PREPARE_COMPLETE | TRANSACTION_NOTIFY_ROLLBACK_COMPLETE,
                ENLISTMENT_SUPERIOR,
                1 as LPVOID,
            );
            let en_a = CreateEnlistment(
                std::ptr::null(),
                rm_a,
                tx,
                TRANSACTION_NOTIFY_PREPARE | TRANSACTION_NOTIFY_COMMIT | TRANSACTION_NOTIFY_ROLLBACK,
                0,
                2 as LPVOID,
            );
            assert_ne!(en_sup, INVALID_HANDLE_VALUE);
            assert_ne!(en_a, INVALID_HANDLE_VALUE);

            // Cross-TM enlistment fails with ERROR_INVALID_PARAMETER.
            assert_eq!(
                CreateEnlistment(
                    std::ptr::null(),
                    rm_b,
                    tx,
                    TRANSACTION_NOTIFY_PREPARE | TRANSACTION_NOTIFY_ROLLBACK,
                    0,
                    3 as LPVOID,
                ),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            // RecoverEnlistment rejects unprepared Active enlistment (no INDOUBT).
            let mut n = TRANSACTION_NOTIFICATION {
                TransactionKey: 0,
                TransactionNotification: 0,
                _pad0: 0,
                TmVirtualClock: 0,
                ArgumentLength: 0,
                _pad1: 0,
            };
            let mut ret_len = 0u32;
            assert_eq!(RecoverEnlistment(en_a, 0x555 as LPVOID), FALSE);
            assert_eq!(last_error(), ERROR_TRANSACTION_REQUEST_NOT_VALID);
            assert_eq!(GetNotificationResourceManager(rm_a, &mut n, 32, 0, &mut ret_len), FALSE);
            assert_eq!(last_error(), WAIT_TIMEOUT);

            // Once Prepared (in-doubt), RecoverEnlistment succeeds and emits TRANSACTION_NOTIFY_INDOUBT.
            assert_eq!(PrepareEnlistment(en_sup, std::ptr::null()), TRUE);
            assert_eq!(GetNotificationResourceManager(rm_a, &mut n, 32, 0, &mut ret_len), TRUE);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_PREPARE);
            assert_eq!(PrepareComplete(en_a, std::ptr::null()), TRUE);
            assert_eq!(GetNotificationResourceManager(rm_sup, &mut n, 32, 0, &mut ret_len), TRUE);
            assert_eq!(RecoverEnlistment(en_a, 0x777 as LPVOID), TRUE);
            assert_eq!(GetNotificationResourceManager(rm_a, &mut n, 32, 0, &mut ret_len), TRUE);
            assert_eq!(n.TransactionNotification, TRANSACTION_NOTIFY_INDOUBT);
            assert_eq!(n.TransactionKey, 0x777);

            assert!(handles::close(en_a));
            assert!(handles::close(en_sup));
            assert!(handles::close(tx));
            assert!(handles::close(iocp2));
            assert!(handles::close(iocp1));
            assert!(handles::close(rm_b));
            assert!(handles::close(rm_sup));
            assert!(handles::close(rm_a));
            assert!(handles::close(tm_other));
            assert!(handles::close(tm_reopened));
        }
    }
}
