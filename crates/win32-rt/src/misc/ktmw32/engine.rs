// Local in-process Kernel Transaction Manager (KTM) engine.
// Public API contracts from Windows SDK ktmw32.h / ktmtypes.h / winerror.h
// (Microsoft Learn Win32 KTM documentation).
//! Transaction Managers (`TmTm`), Resource Managers (`TmRm`), Enlistments (`TmEn`),
//! two-phase commit (2PC) state machine, single-phase optimization/reject, superior
//! enlistments, recovery info blobs, synchronous notification queues, and async
//! `OVERLAPPED` / IOCP notification delivery.

use std::any::Any;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock, Weak};
use std::time::{Duration, Instant};

use crate::handles::{self, Event, KObject, WaitGuard, WaitResult, Waitable};
use crate::kernel32::file::{
    register_external_cancel_hook, IoCompletionPort, IocpPacket, OVERLAPPED,
};
use crate::kernel32::memory::inaccessible;
use crate::teb;
use crate::types::err::*;
use crate::types::*;

use super::{
    KtmTransactionObj, ERROR_TRANSACTION_ALREADY_ABORTED, ERROR_TRANSACTION_ALREADY_COMMITTED,
    ERROR_TRANSACTION_NOT_ACTIVE, TRANSACTION_OUTCOME_ABORTED, TRANSACTION_OUTCOME_COMMITTED,
    TRANSACTION_OUTCOME_UNDETERMINED,
};

// ---------------------------------------------------------------------------
// Constants & ABI structures (ktmtypes.h / winerror.h, Win64)
// ---------------------------------------------------------------------------

pub const MAX_RESOURCEMANAGER_DESCRIPTION_LENGTH: usize = 64;

pub const TRANSACTION_MANAGER_COMMIT_DEFAULT: u32 = 0x0000_0000;
pub const TRANSACTION_MANAGER_VOLATILE: u32 = 0x0000_0001;
pub const TRANSACTION_MANAGER_COMMIT_SYSTEM_VOLUME: u32 = 0x0000_0002;
pub const TRANSACTION_MANAGER_COMMIT_SYSTEM_HIVES: u32 = 0x0000_0004;
pub const TRANSACTION_MANAGER_COMMIT_LOWEST: u32 = 0x0000_0008;
pub const TRANSACTION_MANAGER_CORRUPT_FOR_RECOVERY: u32 = 0x0000_0010;
pub const TRANSACTION_MANAGER_CORRUPT_FOR_PROGRESS: u32 = 0x0000_0020;
pub const TRANSACTION_MANAGER_MAXIMUM_OPTION: u32 = 0x0000_003F;

pub const TRANSACTION_DO_NOT_PROMOTE: u32 = 0x0000_0001;
pub const TRANSACTION_MAXIMUM_OPTION: u32 = 0x0000_0001;

pub const RESOURCE_MANAGER_VOLATILE: u32 = 0x0000_0001;
pub const RESOURCE_MANAGER_COMMUNICATION: u32 = 0x0000_0002;
pub const RESOURCE_MANAGER_MAXIMUM_OPTION: u32 = 0x0000_0003;

pub const ENLISTMENT_SUPERIOR: u32 = 0x0000_0001;
pub const ENLISTMENT_MAXIMUM_OPTION: u32 = 0x0000_0001;

pub const TRANSACTION_NOTIFY_MASK: u32 = 0x3FFF_FFFF;
pub const TRANSACTION_NOTIFY_PREPREPARE: u32 = 0x0000_0001;
pub const TRANSACTION_NOTIFY_PREPARE: u32 = 0x0000_0002;
pub const TRANSACTION_NOTIFY_COMMIT: u32 = 0x0000_0004;
pub const TRANSACTION_NOTIFY_ROLLBACK: u32 = 0x0000_0008;
pub const TRANSACTION_NOTIFY_PREPREPARE_COMPLETE: u32 = 0x0000_0010;
pub const TRANSACTION_NOTIFY_PREPARE_COMPLETE: u32 = 0x0000_0020;
pub const TRANSACTION_NOTIFY_COMMIT_COMPLETE: u32 = 0x0000_0040;
pub const TRANSACTION_NOTIFY_ROLLBACK_COMPLETE: u32 = 0x0000_0080;
pub const TRANSACTION_NOTIFY_RECOVER: u32 = 0x0000_0100;
pub const TRANSACTION_NOTIFY_SINGLE_PHASE_COMMIT: u32 = 0x0000_0200;
pub const TRANSACTION_NOTIFY_LAST_RECOVER: u32 = 0x0000_2000;
pub const TRANSACTION_NOTIFY_INDOUBT: u32 = 0x0000_4000;
pub const TRANSACTION_NOTIFY_COMMIT_REQUEST: u32 = 0x0400_0000;

pub const ERROR_TRANSACTION_REQUEST_NOT_VALID: u32 = 6702;
pub const ERROR_TRANSACTION_NOT_REQUESTED: u32 = 6703;
pub const ERROR_TRANSACTION_SUPERIOR_EXISTS: u32 = 6709;
pub const ERROR_RESOURCEMANAGER_NOT_FOUND: u32 = 6716;
pub const ERROR_ENLISTMENT_NOT_FOUND: u32 = 6717;
pub const ERROR_TRANSACTIONMANAGER_NOT_FOUND: u32 = 6718;
pub const ERROR_TRANSACTIONMANAGER_RECOVERY_NAME_COLLISION: u32 = 6720;
pub const ERROR_ENLISTMENT_NOT_SUPERIOR: u32 = 6820;
pub const ERROR_TM_VOLATILE: u32 = 6828;

const STATUS_PENDING_USIZE: usize = 0x0000_0103;
const STATUS_ACCESS_VIOLATION_USIZE: usize = 0xC000_0005;
const STATUS_BUFFER_TOO_SMALL_USIZE: usize = 0xC000_0023;
const STATUS_CANCELLED_USIZE: usize = 0xC000_0120;
const MAX_RECOVERY_INFO_BYTES: usize = 16 * 1024 * 1024;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TRANSACTION_NOTIFICATION {
    pub TransactionKey: usize,
    pub TransactionNotification: u32,
    pub _pad0: u32,
    pub TmVirtualClock: i64,
    pub ArgumentLength: u32,
    pub _pad1: u32,
}
const _: () = assert!(std::mem::size_of::<TRANSACTION_NOTIFICATION>() == 32);

// ---------------------------------------------------------------------------
// 2PC phase types stored inside KtmTransactionObj::state
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TxPhase {
    Active,
    CommitRequested,
    SinglePhaseCommitting,
    PrePreparing,
    PrePrepared,
    Preparing,
    Prepared,
    Committing,
    Committed,
    RollingBack,
    RolledBack,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EnlistmentVote {
    Active,
    SinglePhaseSent,
    PrePrepareSent,
    PrePrepared,
    PrepareSent,
    Prepared,
    CommitSent,
    Committed,
    RollbackSent,
    RolledBack,
    ReadOnly,
}

pub(super) struct TxEnlistmentEntry {
    pub id: [u8; 16],
    pub rm: Weak<KtmResourceManagerObj>,
    pub en: Weak<KtmEnlistmentObj>,
    pub mask: u32,
    pub superior: bool,
    pub key: usize,
    pub vote: EnlistmentVote,
}

// ---------------------------------------------------------------------------
// Notification payload & pending async request
// ---------------------------------------------------------------------------

pub(super) struct KtmNotification {
    pub key: usize,
    pub kind: u32,
    pub clock: i64,
    pub argument: Vec<u8>,
}

struct PendingAsyncNotification {
    handle: usize,
    tid: u32,
    notif_buf: usize,
    buf_len: u32,
    return_len: usize,
    overlapped: usize,
}

pub(super) type DispatchList = Vec<(Arc<KtmResourceManagerObj>, KtmNotification)>;

pub(super) unsafe fn write_notification_unaligned(
    dst: *mut TRANSACTION_NOTIFICATION,
    notif: &KtmNotification,
) -> usize {
    let hdr = TRANSACTION_NOTIFICATION {
        TransactionKey: notif.key,
        TransactionNotification: notif.kind,
        _pad0: 0,
        TmVirtualClock: notif.clock,
        ArgumentLength: notif.argument.len() as u32,
        _pad1: 0,
    };
    let hdr_bytes = std::slice::from_raw_parts(
        (&hdr as *const TRANSACTION_NOTIFICATION) as *const u8,
        std::mem::size_of::<TRANSACTION_NOTIFICATION>(),
    );
    let out_bytes = dst as *mut u8;
    std::ptr::copy_nonoverlapping(hdr_bytes.as_ptr(), out_bytes, hdr_bytes.len());
    if !notif.argument.is_empty() {
        std::ptr::copy_nonoverlapping(
            notif.argument.as_ptr(),
            out_bytes.add(hdr_bytes.len()),
            notif.argument.len(),
        );
    }
    hdr_bytes.len() + notif.argument.len()
}

pub(super) fn canonical_log_key(path: &str) -> String {
    path.replace('/', "\\").to_ascii_lowercase()
}

// ---------------------------------------------------------------------------
// Transaction Manager (`TmTm`)
// ---------------------------------------------------------------------------

struct ClosedDurableTm {
    id: [u8; 16],
    log_file_name: String,
    create_options: u32,
    commit_strength: u32,
    virtual_clock: i64,
}

struct TmRegistry {
    by_id: HashMap<[u8; 16], Weak<KtmTransactionManagerObj>>,
    by_log: HashMap<String, [u8; 16]>,
    closed_durable: HashMap<String, ClosedDurableTm>,
}

fn tm_registry() -> &'static Mutex<TmRegistry> {
    static REG: OnceLock<Mutex<TmRegistry>> = OnceLock::new();
    REG.get_or_init(|| {
        Mutex::new(TmRegistry {
            by_id: HashMap::new(),
            by_log: HashMap::new(),
            closed_durable: HashMap::new(),
        })
    })
}

struct TmState {
    log_file_name: Option<String>,
    virtual_clock: i64,
    recovered: bool,
    rms: HashMap<[u8; 16], Weak<KtmResourceManagerObj>>,
}

pub(crate) struct KtmTransactionManagerObj {
    pub(super) id: [u8; 16],
    create_options: u32,
    _commit_strength: u32,
    state: Mutex<TmState>,
}

impl KtmTransactionManagerObj {
    // Check the same log mapping used by rename and reopen under their
    // lock order. A volatile manager has no recoverable clock to publish.
    pub(super) fn probe_log(&self) -> Result<(), u32> {
        let mut reg = tm_registry().lock().unwrap_or_else(|e| e.into_inner());
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let name = state.log_file_name.as_deref().ok_or(ERROR_TM_VOLATILE)?;
        if reg.by_log.get(&canonical_log_key(name)) != Some(&self.id) {
            return Err(ERROR_TRANSACTIONMANAGER_NOT_FOUND);
        }
        reg.closed_durable.try_reserve(1).map_err(|_| ERROR_NOT_ENOUGH_MEMORY)
    }

    pub(super) fn is_volatile(&self) -> bool {
        (self.create_options & TRANSACTION_MANAGER_VOLATILE) != 0
    }

    pub(super) fn current_clock(&self) -> i64 {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .virtual_clock
    }

    pub(super) fn advance_clock(&self, supplied: Option<i64>) -> i64 {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match supplied {
            Some(v) => {
                if v > st.virtual_clock {
                    st.virtual_clock = v;
                }
            }
            None => {
                st.virtual_clock = st.virtual_clock.saturating_add(1);
            }
        }
        st.virtual_clock
    }

    pub(super) fn recover(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.recovered {
            st.recovered = true;
            if st.virtual_clock < 1 {
                st.virtual_clock = 1;
            }
        }
    }

    pub(super) fn rollforward(&self, target_clock: Option<i64>) -> Result<(), u32> {
        if self.is_volatile() {
            return Err(ERROR_TM_VOLATILE);
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(target) = target_clock {
            if target < st.virtual_clock {
                return Err(ERROR_INVALID_PARAMETER);
            }
            st.virtual_clock = target;
        } else {
            st.virtual_clock = st.virtual_clock.saturating_add(1);
        }
        if !st.recovered {
            st.recovered = true;
        }
        Ok(())
    }

    fn register_rm(&self, rm: &Arc<KtmResourceManagerObj>) -> Result<(), u32> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = st.rms.get(&rm.id) {
            if existing.strong_count() > 0 {
                return Err(ERROR_ALREADY_EXISTS);
            }
        }
        st.rms.insert(rm.id, Arc::downgrade(rm));
        Ok(())
    }

    pub(super) fn open_rm(&self, rm_id: &[u8; 16]) -> Option<Arc<KtmResourceManagerObj>> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match st.rms.get(rm_id).and_then(Weak::upgrade) {
            Some(rm) => Some(rm),
            None => {
                st.rms.remove(rm_id);
                None
            }
        }
    }
}

impl KObject for KtmTransactionManagerObj {
    fn type_name(&self) -> &'static str {
        "TmTm"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Drop for KtmTransactionManagerObj {
    fn drop(&mut self) {
        let (log_name, virtual_clock) = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (st.log_file_name.clone(), st.virtual_clock)
        };
        if let Ok(mut reg) = tm_registry().lock() {
            let dead = reg
                .by_id
                .get(&self.id)
                .map_or(true, |weak| weak.strong_count() == 0);
            if dead {
                reg.by_id.remove(&self.id);
                if let Some(name) = log_name {
                    let k = canonical_log_key(&name);
                    if reg.by_log.get(&k) == Some(&self.id) {
                        reg.by_log.remove(&k);
                    }
                    if !self.is_volatile() {
                        reg.closed_durable.insert(
                            k,
                            ClosedDurableTm {
                                id: self.id,
                                log_file_name: name,
                                create_options: self.create_options,
                                commit_strength: self._commit_strength,
                                virtual_clock,
                            },
                        );
                    }
                }
            }
        }
    }
}

pub(super) fn create_tm(
    log_name: Option<String>,
    create_options: u32,
    commit_strength: u32,
) -> Result<Arc<KtmTransactionManagerObj>, u32> {
    if commit_strength != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if (create_options & !TRANSACTION_MANAGER_MAXIMUM_OPTION) != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let is_volatile = (create_options & TRANSACTION_MANAGER_VOLATILE) != 0;
    if is_volatile {
        if create_options != TRANSACTION_MANAGER_VOLATILE || log_name.is_some() {
            return Err(ERROR_INVALID_PARAMETER);
        }
    } else {
        if (create_options
            & (TRANSACTION_MANAGER_CORRUPT_FOR_RECOVERY
                | TRANSACTION_MANAGER_CORRUPT_FOR_PROGRESS))
            != 0
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if (create_options
            & (TRANSACTION_MANAGER_COMMIT_SYSTEM_VOLUME
                | TRANSACTION_MANAGER_COMMIT_SYSTEM_HIVES
                | TRANSACTION_MANAGER_COMMIT_LOWEST))
            != 0
        {
            return Err(ERROR_NOT_SUPPORTED);
        }
        let Some(ref name) = log_name else {
            return Err(ERROR_INVALID_PARAMETER);
        };
        if name.is_empty() {
            return Err(ERROR_INVALID_PARAMETER);
        }
    }

    let mut reg = tm_registry().lock().unwrap_or_else(|e| e.into_inner());
    let log_key = log_name.as_deref().map(canonical_log_key);
    if let Some(ref key) = log_key {
        if reg.closed_durable.contains_key(key) {
            return Err(ERROR_ALREADY_EXISTS);
        }
        if let Some(existing_id) = reg.by_log.get(key).copied() {
            if reg
                .by_id
                .get(&existing_id)
                .and_then(Weak::upgrade)
                .is_some()
            {
                return Err(ERROR_ALREADY_EXISTS);
            }
            reg.by_log.remove(key);
            reg.by_id.remove(&existing_id);
        }
    }

    let id = crate::misc::new_guid();
    let tm = Arc::new(KtmTransactionManagerObj {
        id,
        create_options,
        _commit_strength: commit_strength,
        state: Mutex::new(TmState {
            log_file_name: log_name,
            virtual_clock: 1,
            recovered: false,
            rms: HashMap::new(),
        }),
    });
    reg.by_id.insert(id, Arc::downgrade(&tm));
    if let Some(key) = log_key {
        reg.by_log.insert(key, id);
    }
    Ok(tm)
}

pub(super) fn open_tm_by_log(
    log_name: &str,
    open_options: u32,
) -> Result<Arc<KtmTransactionManagerObj>, u32> {
    if open_options != 0 || log_name.is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let key = canonical_log_key(log_name);
    let mut reg = tm_registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(id) = reg.by_log.get(&key).copied() {
        if let Some(tm) = reg.by_id.get(&id).and_then(Weak::upgrade) {
            return Ok(tm);
        }
        reg.by_log.remove(&key);
        reg.by_id.remove(&id);
    }
    if let Some(saved) = reg.closed_durable.remove(&key) {
        let tm = Arc::new(KtmTransactionManagerObj {
            id: saved.id,
            create_options: saved.create_options,
            _commit_strength: saved.commit_strength,
            state: Mutex::new(TmState {
                log_file_name: Some(saved.log_file_name),
                virtual_clock: saved.virtual_clock,
                recovered: false,
                rms: HashMap::new(),
            }),
        });
        reg.by_id.insert(saved.id, Arc::downgrade(&tm));
        reg.by_log.insert(key, saved.id);
        return Ok(tm);
    }
    Err(ERROR_TRANSACTIONMANAGER_NOT_FOUND)
}

pub(super) fn open_tm_by_id(
    id: &[u8; 16],
    open_options: u32,
) -> Result<Arc<KtmTransactionManagerObj>, u32> {
    if open_options != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut reg = tm_registry().lock().unwrap_or_else(|e| e.into_inner());
    match reg.by_id.get(id).and_then(Weak::upgrade) {
        Some(tm) => Ok(tm),
        None => {
            reg.by_id.remove(id);
            Err(ERROR_TRANSACTIONMANAGER_NOT_FOUND)
        }
    }
}

pub(super) fn rename_tm(new_log_name: &str, existing_id: &[u8; 16]) -> Result<(), u32> {
    if new_log_name.is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let new_key = canonical_log_key(new_log_name);
    let mut reg = tm_registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(other_id) = reg.by_log.get(&new_key).copied() {
        if other_id != *existing_id {
            if reg.by_id.get(&other_id).and_then(Weak::upgrade).is_some() {
                return Err(ERROR_TRANSACTIONMANAGER_RECOVERY_NAME_COLLISION);
            }
            reg.by_log.remove(&new_key);
            reg.by_id.remove(&other_id);
        }
    }
    if let Some(closed) = reg.closed_durable.get(&new_key) {
        if closed.id != *existing_id {
            return Err(ERROR_TRANSACTIONMANAGER_RECOVERY_NAME_COLLISION);
        }
    }
    if let Some(tm) = reg.by_id.get(existing_id).and_then(Weak::upgrade) {
        if tm.is_volatile() {
            return Err(ERROR_TM_VOLATILE);
        }
        let mut st = tm.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old_key) = st.log_file_name.as_deref().map(canonical_log_key) {
            if reg.by_log.get(&old_key) == Some(existing_id) {
                reg.by_log.remove(&old_key);
            }
        }
        st.log_file_name = Some(new_log_name.to_string());
        reg.by_log.insert(new_key, *existing_id);
        return Ok(());
    }
    reg.by_id.remove(existing_id);
    if let Some(old_key) = reg
        .closed_durable
        .iter()
        .find_map(|(k, v)| (v.id == *existing_id).then(|| k.clone()))
    {
        if let Some(mut entry) = reg.closed_durable.remove(&old_key) {
            entry.log_file_name = new_log_name.to_string();
            reg.closed_durable.insert(new_key, entry);
            return Ok(());
        }
    }
    Err(ERROR_TRANSACTIONMANAGER_NOT_FOUND)
}

// ---------------------------------------------------------------------------
// Resource Manager (`TmRm`)
// ---------------------------------------------------------------------------

struct RmState {
    recovered: bool,
    _description: String,
    notifications: VecDeque<KtmNotification>,
    pending_async: VecDeque<PendingAsyncNotification>,
    iocp: Option<(Arc<IoCompletionPort>, usize)>,
    enlistments: HashMap<[u8; 16], Weak<KtmEnlistmentObj>>,
}

pub(crate) struct KtmResourceManagerObj {
    pub(super) id: [u8; 16],
    _create_options: u32,
    pub(super) tm: Arc<KtmTransactionManagerObj>,
    open_handles: AtomicUsize,
    state: Mutex<RmState>,
}

fn ensure_cancel_hook_registered() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        register_external_cancel_hook(ktm_cancel_io_hook);
    });
}

unsafe fn ktm_cancel_io_hook(h: HANDLE, ov: *mut OVERLAPPED, is_ex: bool) -> Option<bool> {
    let rm = handles::get_as::<KtmResourceManagerObj>(h)?;
    let handle_key = h as usize;
    let tid_filter = (!is_ex).then(teb::thread_id);
    let ov_filter = (is_ex && !ov.is_null()).then_some(ov as usize);
    let (cancelled, iocp) = rm.take_matching_pending(|req| {
        req.handle == handle_key
            && tid_filter.map_or(true, |t| req.tid == t)
            && ov_filter.map_or(true, |o| req.overlapped == o)
    });
    let any = !cancelled.is_empty();
    for req in cancelled {
        complete_async_error(&req, STATUS_CANCELLED_USIZE, 0, iocp.as_ref());
    }
    if is_ex {
        Some(any)
    } else {
        Some(true)
    }
}

impl KtmResourceManagerObj {
    pub(super) fn set_completion_port(
        &self,
        port: Arc<IoCompletionPort>,
        key: usize,
    ) -> Result<(), u32> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.iocp.is_some() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        st.iocp = Some((port, key));
        Ok(())
    }

    fn take_matching_pending(
        &self,
        mut pred: impl FnMut(&PendingAsyncNotification) -> bool,
    ) -> (
        Vec<PendingAsyncNotification>,
        Option<(Arc<IoCompletionPort>, usize)>,
    ) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut kept = VecDeque::with_capacity(st.pending_async.len());
        let mut taken = Vec::new();
        while let Some(req) = st.pending_async.pop_front() {
            if pred(&req) {
                taken.push(req);
            } else {
                kept.push_back(req);
            }
        }
        st.pending_async = kept;
        let iocp = st.iocp.clone();
        (taken, iocp)
    }

    pub(super) fn enqueue_notification(&self, notif: KtmNotification) {
        let needed = std::mem::size_of::<TRANSACTION_NOTIFICATION>() + notif.argument.len();
        loop {
            let (undersized, candidate, iocp) = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let mut bad = Vec::new();
                let mut good = None;
                while let Some(req) = st.pending_async.pop_front() {
                    if (req.buf_len as usize) < needed {
                        bad.push(req);
                    } else {
                        good = Some(req);
                        break;
                    }
                }
                let iocp = st.iocp.clone();
                if good.is_none() {
                    st.notifications.push_back(notif);
                    drop(st);
                    for req in bad {
                        unsafe {
                            complete_async_error(
                                &req,
                                STATUS_BUFFER_TOO_SMALL_USIZE,
                                needed,
                                iocp.as_ref(),
                            );
                        }
                    }
                    handles::notify_waiters();
                    return;
                }
                (bad, good.unwrap(), iocp)
            };

            for req in undersized {
                unsafe {
                    complete_async_error(
                        &req,
                        STATUS_BUFFER_TOO_SMALL_USIZE,
                        needed,
                        iocp.as_ref(),
                    );
                }
            }

            if unsafe { complete_async_request(&candidate, &notif, iocp.as_ref()) } {
                return;
            }
            // Candidate's guest buffer became inaccessible while pending; retry with
            // any subsequent pending waiter or enqueue `notif` so it is not lost.
        }
    }

    pub(super) unsafe fn get_notification_sync(
        self: &Arc<Self>,
        notif_buf: *mut TRANSACTION_NOTIFICATION,
        notif_len: u32,
        timeout_ms: u32,
        return_len: *mut u32,
    ) -> Result<(), u32> {
        let deadline = if timeout_ms == INFINITE {
            None
        } else {
            Some(Instant::now() + Duration::from_millis(timeout_ms as u64))
        };

        loop {
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(front) = st.notifications.front() {
                    let needed =
                        std::mem::size_of::<TRANSACTION_NOTIFICATION>() + front.argument.len();
                    if (notif_len as usize) < needed {
                        if !return_len.is_null() {
                            std::ptr::write_unaligned(return_len, needed as u32);
                        }
                        return Err(ERROR_INSUFFICIENT_BUFFER);
                    }
                    let item = st.notifications.pop_front().unwrap();
                    drop(st);
                    let written = write_notification_unaligned(notif_buf, &item);
                    if !return_len.is_null() {
                        std::ptr::write_unaligned(return_len, written as u32);
                    }
                    return Ok(());
                }
            }

            if timeout_ms == 0 {
                return Err(WAIT_TIMEOUT);
            }
            let wait_dur = match deadline {
                None => None,
                Some(dl) => {
                    let now = Instant::now();
                    if now >= dl {
                        return Err(WAIT_TIMEOUT);
                    }
                    Some(dl - now)
                }
            };
            let wait_obj: Arc<dyn KObject> = self.clone();
            match handles::wait_for_duration(&[wait_obj], false, wait_dur, false) {
                WaitResult::Timeout => return Err(WAIT_TIMEOUT),
                WaitResult::Failed(e) => return Err(e),
                WaitResult::Object(_) | WaitResult::Abandoned(_) | WaitResult::IoCompletion => {}
            }
        }
    }

    pub(super) unsafe fn get_notification_async(
        &self,
        rm_handle: HANDLE,
        notif_buf: *mut TRANSACTION_NOTIFICATION,
        buf_len: u32,
        return_len: *mut u32,
        overlapped: *mut OVERLAPPED,
    ) -> Result<(), u32> {
        ensure_cancel_hook_registered();
        let min_hdr = std::mem::size_of::<TRANSACTION_NOTIFICATION>() as u32;
        if buf_len < min_hdr {
            if !return_len.is_null() && inaccessible(return_len as usize, 4, true).is_none() {
                std::ptr::write_unaligned(return_len, min_hdr);
            }
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        if inaccessible(notif_buf as usize, buf_len as usize, true).is_some()
            || inaccessible(overlapped as usize, std::mem::size_of::<OVERLAPPED>(), true).is_some()
            || (!return_len.is_null() && inaccessible(return_len as usize, 4, true).is_some())
        {
            return Err(ERROR_NOACCESS);
        }

        let immediate = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(front) = st.notifications.front() {
                let needed =
                    std::mem::size_of::<TRANSACTION_NOTIFICATION>() + front.argument.len();
                if (buf_len as usize) < needed {
                    if !return_len.is_null() {
                        std::ptr::write_unaligned(return_len, needed as u32);
                    }
                    return Err(ERROR_INSUFFICIENT_BUFFER);
                }
                let item = st.notifications.pop_front().unwrap();
                let iocp = st.iocp.clone();
                Some((item, iocp))
            } else {
                // Mark OVERLAPPED pending and reset caller event if provided.
                std::ptr::write_unaligned(std::ptr::addr_of_mut!((*overlapped).internal_high), 0);
                std::sync::atomic::fence(Ordering::Release);
                std::ptr::write_unaligned(
                    std::ptr::addr_of_mut!((*overlapped).internal),
                    STATUS_PENDING_USIZE,
                );
                let raw_ev = std::ptr::read_unaligned(std::ptr::addr_of!((*overlapped).h_event));
                let ev_handle = ((raw_ev as usize) & !1usize) as HANDLE;
                if !ev_handle.is_null() && ev_handle != INVALID_HANDLE_VALUE {
                    handles::with_event(ev_handle, |e| e.reset());
                }
                st.pending_async.push_back(PendingAsyncNotification {
                    handle: rm_handle as usize,
                    tid: teb::thread_id(),
                    notif_buf: notif_buf as usize,
                    buf_len,
                    return_len: return_len as usize,
                    overlapped: overlapped as usize,
                });
                None
            }
        };

        if let Some((item, iocp)) = immediate {
            let req = PendingAsyncNotification {
                handle: rm_handle as usize,
                tid: teb::thread_id(),
                notif_buf: notif_buf as usize,
                buf_len,
                return_len: return_len as usize,
                overlapped: overlapped as usize,
            };
            if complete_async_request(&req, &item, iocp.as_ref()) {
                Ok(())
            } else {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.notifications.push_front(item);
                Err(ERROR_NOACCESS)
            }
        } else {
            Err(ERROR_IO_PENDING)
        }
    }

    pub(super) fn recover(&self) {
        let live_ens: Vec<Arc<KtmEnlistmentObj>> = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.recovered {
                st.recovered = true;
            }
            st.enlistments.retain(|_, w| w.strong_count() > 0);
            st.enlistments
                .values()
                .filter_map(Weak::upgrade)
                .collect()
        };

        let mut to_recover: Vec<([u8; 16], [u8; 16])> = Vec::new();
        for en in live_ens {
            let needs_recovery = {
                let tst = en.tx.state.lock().unwrap_or_else(|e| e.into_inner());
                tst.enlistments.iter().find(|e| e.id == en.id).is_some_and(|entry| {
                    matches!(
                        entry.vote,
                        EnlistmentVote::Prepared
                            | EnlistmentVote::CommitSent
                            | EnlistmentVote::RollbackSent
                    )
                })
            };
            if needs_recovery {
                to_recover.push((en.id, en.tx.uow));
            }
        }

        for (en_id, uow) in to_recover {
            let clock = self.tm.advance_clock(None);
            let mut arg = Vec::with_capacity(32);
            arg.extend_from_slice(&en_id);
            arg.extend_from_slice(&uow);
            self.enqueue_notification(KtmNotification {
                key: 0,
                kind: TRANSACTION_NOTIFY_RECOVER,
                clock,
                argument: arg,
            });
        }
        let clock = self.tm.advance_clock(None);
        self.enqueue_notification(KtmNotification {
            key: 0,
            kind: TRANSACTION_NOTIFY_LAST_RECOVER,
            clock,
            argument: Vec::new(),
        });
    }

    fn register_enlistment(&self, en: &Arc<KtmEnlistmentObj>) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.enlistments.insert(en.id, Arc::downgrade(en));
    }

    pub(super) fn open_enlistment(&self, en_id: &[u8; 16]) -> Option<Arc<KtmEnlistmentObj>> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match st.enlistments.get(en_id).and_then(Weak::upgrade) {
            Some(en) => Some(en),
            None => {
                st.enlistments.remove(en_id);
                None
            }
        }
    }
}

unsafe fn publish_overlapped(
    ov_addr: usize,
    status: usize,
    bytes: usize,
    iocp: Option<&(Arc<IoCompletionPort>, usize)>,
) {
    if ov_addr == 0
        || inaccessible(ov_addr, std::mem::size_of::<OVERLAPPED>(), true).is_some()
    {
        return;
    }
    let ov = ov_addr as *mut OVERLAPPED;
    // Snapshot h_event and resolve the Event object before publishing terminal status
    // so a polling caller cannot race to close/free the event or OVERLAPPED.
    let raw_ev = std::ptr::read_unaligned(std::ptr::addr_of!((*ov).h_event)) as usize;
    let suppress_iocp = (raw_ev & 1usize) != 0;
    let ev_handle = (raw_ev & !1usize) as HANDLE;
    let explicit_event = if !ev_handle.is_null() && ev_handle != INVALID_HANDLE_VALUE {
        handles::get_as::<Event>(ev_handle)
    } else {
        None
    };
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*ov).internal_high), bytes);
    std::sync::atomic::fence(Ordering::Release);
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*ov).internal), status);
    if let Some(ev) = explicit_event {
        ev.set();
    }
    if !suppress_iocp {
        if let Some((port, key)) = iocp {
            port.post(IocpPacket {
                bytes: bytes as u32,
                key: *key,
                overlapped: ov_addr,
                internal_status: status,
            });
        }
    }
}

unsafe fn complete_async_request(
    req: &PendingAsyncNotification,
    notif: &KtmNotification,
    iocp: Option<&(Arc<IoCompletionPort>, usize)>,
) -> bool {
    let needed = std::mem::size_of::<TRANSACTION_NOTIFICATION>() + notif.argument.len();
    if req.notif_buf == 0 || inaccessible(req.notif_buf, needed, true).is_some() {
        publish_overlapped(req.overlapped, STATUS_ACCESS_VIOLATION_USIZE, 0, iocp);
        return false;
    }
    let written = write_notification_unaligned(req.notif_buf as *mut TRANSACTION_NOTIFICATION, notif);
    if req.return_len != 0 && inaccessible(req.return_len, 4, true).is_none() {
        std::ptr::write_unaligned(req.return_len as *mut u32, written as u32);
    }
    publish_overlapped(req.overlapped, 0, written, iocp);
    true
}

unsafe fn complete_async_error(
    req: &PendingAsyncNotification,
    status: usize,
    bytes: usize,
    iocp: Option<&(Arc<IoCompletionPort>, usize)>,
) {
    if bytes != 0 && req.return_len != 0 && inaccessible(req.return_len, 4, true).is_none() {
        std::ptr::write_unaligned(req.return_len as *mut u32, bytes as u32);
    }
    publish_overlapped(req.overlapped, status, bytes, iocp);
}

impl KObject for KtmResourceManagerObj {
    fn type_name(&self) -> &'static str {
        "TmRm"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn waitable(&self) -> Option<&dyn Waitable> {
        Some(self)
    }

    fn on_handle_open(&self) {
        self.open_handles.fetch_add(1, Ordering::AcqRel);
    }

    fn on_handle_close(&self) {
        let prev = self.open_handles.fetch_sub(1, Ordering::AcqRel);
        let self_ptr = self as *const Self;
        let (cancelled, iocp) = self.take_matching_pending(|req| {
            if prev <= 1 {
                return true;
            }
            match handles::get_as::<KtmResourceManagerObj>(req.handle as HANDLE) {
                Some(cur) => !std::ptr::eq(Arc::as_ptr(&cur), self_ptr),
                None => true,
            }
        });
        for req in cancelled {
            unsafe {
                complete_async_error(&req, STATUS_CANCELLED_USIZE, 0, iocp.as_ref());
            }
        }
    }

    fn has_open_handles(&self) -> bool {
        self.open_handles.load(Ordering::Acquire) != 0
    }
}

impl Waitable for KtmResourceManagerObj {
    fn is_signaled(&self, _g: &WaitGuard, _tid: u32) -> bool {
        !self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .notifications
            .is_empty()
    }

    fn acquire(&self, _g: &WaitGuard, _tid: u32) -> bool {
        false
    }
}

impl Drop for KtmResourceManagerObj {
    fn drop(&mut self) {
        let (remaining, iocp) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let rem: Vec<PendingAsyncNotification> = st.pending_async.drain(..).collect();
            (rem, st.iocp.clone())
        };
        for req in remaining {
            unsafe {
                complete_async_error(&req, STATUS_CANCELLED_USIZE, 0, iocp.as_ref());
            }
        }
        if let Ok(mut st) = self.tm.state.lock() {
            if let Some(weak) = st.rms.get(&self.id) {
                if weak.strong_count() == 0 {
                    st.rms.remove(&self.id);
                }
            }
        }
    }
}

pub(super) fn create_rm(
    tm: Arc<KtmTransactionManagerObj>,
    rm_id: [u8; 16],
    create_options: u32,
    description: String,
) -> Result<Arc<KtmResourceManagerObj>, u32> {
    if (create_options & !RESOURCE_MANAGER_MAXIMUM_OPTION) != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if (create_options & RESOURCE_MANAGER_COMMUNICATION) != 0 {
        return Err(ERROR_NOT_SUPPORTED);
    }
    if rm_id == [0u8; 16] {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if tm.is_volatile() && (create_options & RESOURCE_MANAGER_VOLATILE) == 0 {
        return Err(ERROR_TM_VOLATILE);
    }
    ensure_cancel_hook_registered();
    let rm = Arc::new(KtmResourceManagerObj {
        id: rm_id,
        _create_options: create_options,
        tm: Arc::clone(&tm),
        open_handles: AtomicUsize::new(0),
        state: Mutex::new(RmState {
            recovered: false,
            _description: description,
            notifications: VecDeque::new(),
            pending_async: VecDeque::new(),
            iocp: None,
            enlistments: HashMap::new(),
        }),
    });
    tm.register_rm(&rm)?;
    Ok(rm)
}

// ---------------------------------------------------------------------------
// Enlistment (`TmEn`)
// ---------------------------------------------------------------------------

pub(crate) struct KtmEnlistmentObj {
    pub(super) id: [u8; 16],
    pub(super) rm: Arc<KtmResourceManagerObj>,
    pub(super) tx: Arc<KtmTransactionObj>,
    pub(super) superior: bool,
    recovery_info: Mutex<Vec<u8>>,
}

impl KtmEnlistmentObj {
    pub(super) fn set_recovery_info(&self, bytes: Vec<u8>) {
        *self.recovery_info.lock().unwrap_or_else(|e| e.into_inner()) = bytes;
    }

    pub(super) fn get_recovery_info(&self) -> Vec<u8> {
        self.recovery_info
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl KObject for KtmEnlistmentObj {
    fn type_name(&self) -> &'static str {
        "TmEn"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Drop for KtmEnlistmentObj {
    fn drop(&mut self) {
        if let Ok(mut st) = self.rm.state.lock() {
            if let Some(weak) = st.enlistments.get(&self.id) {
                if weak.strong_count() == 0 {
                    st.enlistments.remove(&self.id);
                }
            }
        }
        let mut dispatch = DispatchList::new();
        let mut signal_tx = false;
        if let Ok(mut tst) = self.tx.state.lock() {
            let mut removed_vote = None;
            if let Some(pos) = tst.enlistments.iter().position(|e| e.id == self.id) {
                removed_vote = Some(tst.enlistments.remove(pos).vote);
            }
            if let Some(vote) = removed_vote {
                let clock = self.rm.tm.advance_clock(None);
                match vote {
                    EnlistmentVote::RollbackSent if tst.phase == TxPhase::RollingBack => {
                        if !tst
                            .enlistments
                            .iter()
                            .any(|e| e.vote == EnlistmentVote::RollbackSent)
                        {
                            tst.phase = TxPhase::RolledBack;
                            signal_tx = true;
                            notify_superior(
                                &tst.enlistments,
                                TRANSACTION_NOTIFY_ROLLBACK_COMPLETE,
                                clock,
                                &mut dispatch,
                            );
                        }
                    }
                    EnlistmentVote::CommitSent if tst.phase == TxPhase::Committing => {
                        if !tst
                            .enlistments
                            .iter()
                            .any(|e| e.vote == EnlistmentVote::CommitSent)
                        {
                            tst.phase = TxPhase::Committed;
                            signal_tx = true;
                            notify_superior(
                                &tst.enlistments,
                                TRANSACTION_NOTIFY_COMMIT_COMPLETE,
                                clock,
                                &mut dispatch,
                            );
                        }
                    }
                    EnlistmentVote::PrePrepareSent
                    | EnlistmentVote::PrepareSent
                    | EnlistmentVote::SinglePhaseSent => {
                        if tst.outcome == TRANSACTION_OUTCOME_UNDETERMINED {
                            start_rollback_phase(&mut tst, None, clock, &mut dispatch, &mut signal_tx);
                        }
                    }
                    _ if self.superior
                        && tst.phase == TxPhase::CommitRequested
                        && tst.outcome == TRANSACTION_OUTCOME_UNDETERMINED =>
                    {
                        start_rollback_phase(&mut tst, None, clock, &mut dispatch, &mut signal_tx);
                    }
                    _ => {}
                }
            } else {
                let clock = self.rm.tm.advance_clock(None);
                if tst.phase == TxPhase::RollingBack
                    && !tst
                        .enlistments
                        .iter()
                        .any(|e| e.vote == EnlistmentVote::RollbackSent)
                {
                    tst.phase = TxPhase::RolledBack;
                    signal_tx = true;
                    notify_superior(
                        &tst.enlistments,
                        TRANSACTION_NOTIFY_ROLLBACK_COMPLETE,
                        clock,
                        &mut dispatch,
                    );
                } else if tst.phase == TxPhase::Committing
                    && !tst
                        .enlistments
                        .iter()
                        .any(|e| e.vote == EnlistmentVote::CommitSent)
                {
                    tst.phase = TxPhase::Committed;
                    signal_tx = true;
                    notify_superior(
                        &tst.enlistments,
                        TRANSACTION_NOTIFY_COMMIT_COMPLETE,
                        clock,
                        &mut dispatch,
                    );
                }
            }
        }
        if !dispatch.is_empty() || signal_tx {
            dispatch_all(dispatch, signal_tx);
        }
    }
}

pub(super) fn create_enlistment(
    rm: Arc<KtmResourceManagerObj>,
    tx: Arc<KtmTransactionObj>,
    notification_mask: u32,
    create_options: u32,
    enlistment_key: usize,
) -> Result<Arc<KtmEnlistmentObj>, u32> {
    if (create_options & !ENLISTMENT_MAXIMUM_OPTION) != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if notification_mask == 0 || (notification_mask & !TRANSACTION_NOTIFY_MASK) != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let superior = (create_options & ENLISTMENT_SUPERIOR) != 0;
    let id = crate::misc::new_guid();
    let en = Arc::new(KtmEnlistmentObj {
        id,
        rm: Arc::clone(&rm),
        tx: Arc::clone(&tx),
        superior,
        recovery_info: Mutex::new(Vec::new()),
    });

    {
        let mut tst = tx.state.lock().unwrap_or_else(|e| e.into_inner());
        prune_dead_enlistments(&mut tst.enlistments);
        if let Some(bound_tm) = tst.tm_id {
            if bound_tm != rm.tm.id {
                return Err(ERROR_INVALID_PARAMETER);
            }
        }
        match tst.outcome {
            TRANSACTION_OUTCOME_COMMITTED => return Err(ERROR_TRANSACTION_ALREADY_COMMITTED),
            TRANSACTION_OUTCOME_ABORTED => return Err(ERROR_TRANSACTION_ALREADY_ABORTED),
            TRANSACTION_OUTCOME_UNDETERMINED => {}
            _ => return Err(ERROR_TRANSACTION_NOT_ACTIVE),
        }
        if !matches!(
            tst.phase,
            TxPhase::Active | TxPhase::PrePreparing | TxPhase::PrePrepared
        ) {
            return Err(ERROR_TRANSACTION_NOT_ACTIVE);
        }
        if superior && tst.enlistments.iter().any(|e| e.superior) {
            return Err(ERROR_TRANSACTION_SUPERIOR_EXISTS);
        }
        if tst.tm_id.is_none() {
            tst.tm_id = Some(rm.tm.id);
        }
        tst.enlistments.push(TxEnlistmentEntry {
            id,
            rm: Arc::downgrade(&rm),
            en: Arc::downgrade(&en),
            mask: notification_mask,
            superior,
            key: enlistment_key,
            vote: EnlistmentVote::Active,
        });
    }

    rm.register_enlistment(&en);
    Ok(en)
}

// ---------------------------------------------------------------------------
// 2PC Protocol Engine on KtmTransactionObj
// ---------------------------------------------------------------------------

pub(super) fn dispatch_all(list: DispatchList, signal_tx: bool) {
    if signal_tx {
        handles::notify_waiters();
    }
    for (rm, notif) in list {
        rm.enqueue_notification(notif);
    }
}

fn prune_dead_enlistments(list: &mut Vec<TxEnlistmentEntry>) {
    list.retain(|e| e.en.strong_count() > 0 && e.rm.strong_count() > 0);
}

fn push_notif(
    out: &mut DispatchList,
    entry: &TxEnlistmentEntry,
    kind: u32,
    clock: i64,
) {
    if (entry.mask & kind) == 0 {
        return;
    }
    if let Some(rm) = entry.rm.upgrade() {
        out.push((
            rm,
            KtmNotification {
                key: entry.key,
                kind,
                clock,
                argument: Vec::new(),
            },
        ));
    }
}

fn has_live_superior(entries: &[TxEnlistmentEntry]) -> bool {
    entries.iter().any(|e| e.superior)
}

fn notify_superior(entries: &[TxEnlistmentEntry], kind: u32, clock: i64, out: &mut DispatchList) {
    if let Some(sup) = entries.iter().find(|e| e.superior) {
        push_notif(out, sup, kind, clock);
    }
}

fn start_preprepare_phase(
    st: &mut super::TransactionState,
    clock: i64,
    out: &mut DispatchList,
    signal_tx: &mut bool,
) {
    let mut sent = 0usize;
    for e in st.enlistments.iter_mut() {
        if e.superior || e.vote == EnlistmentVote::ReadOnly {
            continue;
        }
        if (e.mask & TRANSACTION_NOTIFY_PREPREPARE) != 0 {
            e.vote = EnlistmentVote::PrePrepareSent;
            push_notif(out, e, TRANSACTION_NOTIFY_PREPREPARE, clock);
            sent += 1;
        }
    }
    if sent > 0 {
        st.phase = TxPhase::PrePreparing;
        return;
    }
    if has_live_superior(&st.enlistments) {
        st.phase = TxPhase::PrePrepared;
        notify_superior(&st.enlistments, TRANSACTION_NOTIFY_PREPREPARE_COMPLETE, clock, out);
    } else {
        start_prepare_phase(st, clock, out, signal_tx);
    }
}

fn start_prepare_phase(
    st: &mut super::TransactionState,
    clock: i64,
    out: &mut DispatchList,
    signal_tx: &mut bool,
) {
    let mut sent = 0usize;
    for e in st.enlistments.iter_mut() {
        if e.superior || e.vote == EnlistmentVote::ReadOnly {
            continue;
        }
        if (e.mask & TRANSACTION_NOTIFY_PREPARE) != 0 {
            e.vote = EnlistmentVote::PrepareSent;
            push_notif(out, e, TRANSACTION_NOTIFY_PREPARE, clock);
            sent += 1;
        }
    }
    if sent > 0 {
        st.phase = TxPhase::Preparing;
        return;
    }
    if has_live_superior(&st.enlistments) {
        st.phase = TxPhase::Prepared;
        notify_superior(&st.enlistments, TRANSACTION_NOTIFY_PREPARE_COMPLETE, clock, out);
    } else {
        start_commit_phase(st, clock, out, signal_tx);
    }
}

fn start_commit_phase(
    st: &mut super::TransactionState,
    clock: i64,
    out: &mut DispatchList,
    signal_tx: &mut bool,
) {
    st.outcome = TRANSACTION_OUTCOME_COMMITTED;
    let mut sent = 0usize;
    for e in st.enlistments.iter_mut() {
        if e.superior || e.vote == EnlistmentVote::ReadOnly {
            continue;
        }
        if (e.mask & TRANSACTION_NOTIFY_COMMIT) != 0 {
            e.vote = EnlistmentVote::CommitSent;
            push_notif(out, e, TRANSACTION_NOTIFY_COMMIT, clock);
            sent += 1;
        } else {
            e.vote = EnlistmentVote::Committed;
        }
    }
    if sent > 0 {
        st.phase = TxPhase::Committing;
    } else {
        st.phase = TxPhase::Committed;
        *signal_tx = true;
        notify_superior(&st.enlistments, TRANSACTION_NOTIFY_COMMIT_COMPLETE, clock, out);
    }
}

fn start_rollback_phase(
    st: &mut super::TransactionState,
    skip_id: Option<[u8; 16]>,
    clock: i64,
    out: &mut DispatchList,
    signal_tx: &mut bool,
) {
    st.outcome = TRANSACTION_OUTCOME_ABORTED;
    let mut sent = 0usize;
    for e in st.enlistments.iter_mut() {
        if e.superior
            || e.vote == EnlistmentVote::ReadOnly
            || e.vote == EnlistmentVote::RolledBack
            || skip_id == Some(e.id)
        {
            continue;
        }
        if (e.mask & TRANSACTION_NOTIFY_ROLLBACK) != 0 {
            e.vote = EnlistmentVote::RollbackSent;
            push_notif(out, e, TRANSACTION_NOTIFY_ROLLBACK, clock);
            sent += 1;
        } else {
            e.vote = EnlistmentVote::RolledBack;
        }
    }
    if sent > 0 {
        st.phase = TxPhase::RollingBack;
    } else {
        st.phase = TxPhase::RolledBack;
        *signal_tx = true;
        notify_superior(&st.enlistments, TRANSACTION_NOTIFY_ROLLBACK_COMPLETE, clock, out);
    }
}

/// Initiate commit on a transaction (`CommitTransaction` / `CommitTransactionAsync`).
pub(super) fn initiate_commit(tx: &Arc<KtmTransactionObj>, synchronous: bool) -> Result<(), u32> {
    let mut dispatch = DispatchList::new();
    let mut signal_tx = false;
    {
        let mut st = tx.state.lock().unwrap_or_else(|e| e.into_inner());
        prune_dead_enlistments(&mut st.enlistments);
        match st.outcome {
            TRANSACTION_OUTCOME_COMMITTED => return Err(ERROR_TRANSACTION_ALREADY_COMMITTED),
            TRANSACTION_OUTCOME_ABORTED => return Err(ERROR_TRANSACTION_ALREADY_ABORTED),
            TRANSACTION_OUTCOME_UNDETERMINED => {}
            _ => return Err(ERROR_TRANSACTION_NOT_ACTIVE),
        }
        if st.phase != TxPhase::Active {
            return Err(ERROR_TRANSACTION_REQUEST_NOT_VALID);
        }

        if st.enlistments.is_empty() {
            st.outcome = TRANSACTION_OUTCOME_COMMITTED;
            st.phase = TxPhase::Committed;
            signal_tx = true;
        } else if has_live_superior(&st.enlistments) {
            st.phase = TxPhase::CommitRequested;
            let clock = st
                .enlistments
                .iter()
                .find_map(|e| e.rm.upgrade().map(|r| r.tm.advance_clock(None)))
                .unwrap_or(1);
            notify_superior(
                &st.enlistments,
                TRANSACTION_NOTIFY_COMMIT_REQUEST,
                clock,
                &mut dispatch,
            );
        } else {
            let clock = st
                .enlistments
                .iter()
                .find_map(|e| e.rm.upgrade().map(|r| r.tm.advance_clock(None)))
                .unwrap_or(1);
            let active_subs: Vec<usize> = st
                .enlistments
                .iter()
                .enumerate()
                .filter(|(_, e)| !e.superior && e.vote != EnlistmentVote::ReadOnly)
                .map(|(i, _)| i)
                .collect();
            let single_phase_idx = if active_subs.len() == 1 {
                let idx = active_subs[0];
                let mask = st.enlistments[idx].mask;
                if (mask & TRANSACTION_NOTIFY_SINGLE_PHASE_COMMIT) != 0
                    && (mask & TRANSACTION_NOTIFY_PREPREPARE) == 0
                {
                    Some(idx)
                } else {
                    None
                }
            } else {
                None
            };

            if let Some(idx) = single_phase_idx {
                st.phase = TxPhase::SinglePhaseCommitting;
                st.enlistments[idx].vote = EnlistmentVote::SinglePhaseSent;
                push_notif(
                    &mut dispatch,
                    &st.enlistments[idx],
                    TRANSACTION_NOTIFY_SINGLE_PHASE_COMMIT,
                    clock,
                );
            } else {
                start_preprepare_phase(&mut st, clock, &mut dispatch, &mut signal_tx);
            }
        }
    }

    dispatch_all(dispatch, signal_tx);

    if synchronous {
        loop {
            if tx.is_terminal() {
                return match tx.outcome() {
                    TRANSACTION_OUTCOME_COMMITTED => Ok(()),
                    TRANSACTION_OUTCOME_ABORTED => Err(ERROR_TRANSACTION_ALREADY_ABORTED),
                    _ => Err(ERROR_TRANSACTION_NOT_ACTIVE),
                };
            }
            let wait_obj: Arc<dyn KObject> = tx.clone();
            if let WaitResult::Failed(e) =
                handles::wait_for_duration(&[wait_obj], false, None, false)
            {
                return Err(e);
            }
        }
    }
    Ok(())
}

/// Initiate rollback on a transaction (`RollbackTransaction` / `RollbackTransactionAsync`).
pub(super) fn initiate_rollback(tx: &Arc<KtmTransactionObj>, synchronous: bool) -> Result<(), u32> {
    let mut dispatch = DispatchList::new();
    let mut signal_tx = false;
    {
        let mut st = tx.state.lock().unwrap_or_else(|e| e.into_inner());
        prune_dead_enlistments(&mut st.enlistments);
        match st.outcome {
            TRANSACTION_OUTCOME_COMMITTED => return Err(ERROR_TRANSACTION_ALREADY_COMMITTED),
            TRANSACTION_OUTCOME_ABORTED => return Err(ERROR_TRANSACTION_ALREADY_ABORTED),
            TRANSACTION_OUTCOME_UNDETERMINED => {}
            _ => return Err(ERROR_TRANSACTION_NOT_ACTIVE),
        }
        let clock = st
            .enlistments
            .iter()
            .find_map(|e| e.rm.upgrade().map(|r| r.tm.advance_clock(None)))
            .unwrap_or(1);
        start_rollback_phase(&mut st, None, clock, &mut dispatch, &mut signal_tx);
    }
    dispatch_all(dispatch, signal_tx);

    if synchronous {
        loop {
            if tx.is_terminal() {
                return match tx.outcome() {
                    TRANSACTION_OUTCOME_ABORTED => Ok(()),
                    TRANSACTION_OUTCOME_COMMITTED => Err(ERROR_TRANSACTION_ALREADY_COMMITTED),
                    _ => Err(ERROR_TRANSACTION_NOT_ACTIVE),
                };
            }
            let wait_obj: Arc<dyn KObject> = tx.clone();
            if let WaitResult::Failed(e) =
                handles::wait_for_duration(&[wait_obj], false, None, false)
            {
                return Err(e);
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Enlistment Protocol Operations
// ---------------------------------------------------------------------------

pub(super) fn preprepare_enlistment(
    en: &Arc<KtmEnlistmentObj>,
    supplied_clock: Option<i64>,
) -> Result<(), u32> {
    if !en.superior {
        return Err(ERROR_ENLISTMENT_NOT_SUPERIOR);
    }
    let clock = en.rm.tm.advance_clock(supplied_clock);
    let mut dispatch = DispatchList::new();
    let mut signal_tx = false;
    {
        let mut st = en.tx.state.lock().unwrap_or_else(|e| e.into_inner());
        prune_dead_enlistments(&mut st.enlistments);
        match st.outcome {
            TRANSACTION_OUTCOME_COMMITTED => return Err(ERROR_TRANSACTION_ALREADY_COMMITTED),
            TRANSACTION_OUTCOME_ABORTED => return Err(ERROR_TRANSACTION_ALREADY_ABORTED),
            TRANSACTION_OUTCOME_UNDETERMINED => {}
            _ => return Err(ERROR_TRANSACTION_NOT_ACTIVE),
        }
        if !matches!(st.phase, TxPhase::Active | TxPhase::CommitRequested) {
            return Err(ERROR_TRANSACTION_REQUEST_NOT_VALID);
        }
        start_preprepare_phase(&mut st, clock, &mut dispatch, &mut signal_tx);
    }
    dispatch_all(dispatch, signal_tx);
    Ok(())
}

pub(super) fn preprepare_complete(
    en: &Arc<KtmEnlistmentObj>,
    supplied_clock: Option<i64>,
) -> Result<(), u32> {
    let clock = en.rm.tm.advance_clock(supplied_clock);
    let mut dispatch = DispatchList::new();
    let mut signal_tx = false;
    {
        let mut st = en.tx.state.lock().unwrap_or_else(|e| e.into_inner());
        prune_dead_enlistments(&mut st.enlistments);
        if st.outcome == TRANSACTION_OUTCOME_ABORTED {
            return Err(ERROR_TRANSACTION_ALREADY_ABORTED);
        }
        let Some(entry) = st.enlistments.iter_mut().find(|e| e.id == en.id) else {
            return Err(ERROR_ENLISTMENT_NOT_FOUND);
        };
        if entry.vote != EnlistmentVote::PrePrepareSent {
            return Err(ERROR_TRANSACTION_NOT_REQUESTED);
        }
        entry.vote = EnlistmentVote::PrePrepared;
        if !st
            .enlistments
            .iter()
            .any(|e| e.vote == EnlistmentVote::PrePrepareSent)
        {
            if has_live_superior(&st.enlistments) {
                st.phase = TxPhase::PrePrepared;
                notify_superior(
                    &st.enlistments,
                    TRANSACTION_NOTIFY_PREPREPARE_COMPLETE,
                    clock,
                    &mut dispatch,
                );
            } else {
                start_prepare_phase(&mut st, clock, &mut dispatch, &mut signal_tx);
            }
        }
    }
    dispatch_all(dispatch, signal_tx);
    Ok(())
}

pub(super) fn prepare_enlistment(
    en: &Arc<KtmEnlistmentObj>,
    supplied_clock: Option<i64>,
) -> Result<(), u32> {
    if !en.superior {
        return Err(ERROR_ENLISTMENT_NOT_SUPERIOR);
    }
    let clock = en.rm.tm.advance_clock(supplied_clock);
    let mut dispatch = DispatchList::new();
    let mut signal_tx = false;
    {
        let mut st = en.tx.state.lock().unwrap_or_else(|e| e.into_inner());
        prune_dead_enlistments(&mut st.enlistments);
        match st.outcome {
            TRANSACTION_OUTCOME_COMMITTED => return Err(ERROR_TRANSACTION_ALREADY_COMMITTED),
            TRANSACTION_OUTCOME_ABORTED => return Err(ERROR_TRANSACTION_ALREADY_ABORTED),
            TRANSACTION_OUTCOME_UNDETERMINED => {}
            _ => return Err(ERROR_TRANSACTION_NOT_ACTIVE),
        }
        if !matches!(
            st.phase,
            TxPhase::Active | TxPhase::CommitRequested | TxPhase::PrePrepared
        ) {
            return Err(ERROR_TRANSACTION_REQUEST_NOT_VALID);
        }
        start_prepare_phase(&mut st, clock, &mut dispatch, &mut signal_tx);
    }
    dispatch_all(dispatch, signal_tx);
    Ok(())
}

pub(super) fn prepare_complete(
    en: &Arc<KtmEnlistmentObj>,
    supplied_clock: Option<i64>,
) -> Result<(), u32> {
    let clock = en.rm.tm.advance_clock(supplied_clock);
    let mut dispatch = DispatchList::new();
    let mut signal_tx = false;
    {
        let mut st = en.tx.state.lock().unwrap_or_else(|e| e.into_inner());
        prune_dead_enlistments(&mut st.enlistments);
        if st.outcome == TRANSACTION_OUTCOME_ABORTED {
            return Err(ERROR_TRANSACTION_ALREADY_ABORTED);
        }
        let Some(entry) = st.enlistments.iter_mut().find(|e| e.id == en.id) else {
            return Err(ERROR_ENLISTMENT_NOT_FOUND);
        };
        if entry.vote != EnlistmentVote::PrepareSent {
            return Err(ERROR_TRANSACTION_NOT_REQUESTED);
        }
        entry.vote = EnlistmentVote::Prepared;
        if !st
            .enlistments
            .iter()
            .any(|e| e.vote == EnlistmentVote::PrepareSent)
        {
            if has_live_superior(&st.enlistments) {
                st.phase = TxPhase::Prepared;
                notify_superior(
                    &st.enlistments,
                    TRANSACTION_NOTIFY_PREPARE_COMPLETE,
                    clock,
                    &mut dispatch,
                );
            } else {
                start_commit_phase(&mut st, clock, &mut dispatch, &mut signal_tx);
            }
        }
    }
    dispatch_all(dispatch, signal_tx);
    Ok(())
}

pub(super) fn commit_enlistment(
    en: &Arc<KtmEnlistmentObj>,
    supplied_clock: Option<i64>,
) -> Result<(), u32> {
    if !en.superior {
        return Err(ERROR_ENLISTMENT_NOT_SUPERIOR);
    }
    let clock = en.rm.tm.advance_clock(supplied_clock);
    let mut dispatch = DispatchList::new();
    let mut signal_tx = false;
    {
        let mut st = en.tx.state.lock().unwrap_or_else(|e| e.into_inner());
        prune_dead_enlistments(&mut st.enlistments);
        match st.outcome {
            TRANSACTION_OUTCOME_COMMITTED => return Err(ERROR_TRANSACTION_ALREADY_COMMITTED),
            TRANSACTION_OUTCOME_ABORTED => return Err(ERROR_TRANSACTION_ALREADY_ABORTED),
            TRANSACTION_OUTCOME_UNDETERMINED => {}
            _ => return Err(ERROR_TRANSACTION_NOT_ACTIVE),
        }
        if !matches!(
            st.phase,
            TxPhase::Active | TxPhase::CommitRequested | TxPhase::PrePrepared | TxPhase::Prepared
        ) {
            return Err(ERROR_TRANSACTION_REQUEST_NOT_VALID);
        }
        start_commit_phase(&mut st, clock, &mut dispatch, &mut signal_tx);
    }
    dispatch_all(dispatch, signal_tx);
    Ok(())
}

pub(super) fn commit_complete(
    en: &Arc<KtmEnlistmentObj>,
    supplied_clock: Option<i64>,
) -> Result<(), u32> {
    let clock = en.rm.tm.advance_clock(supplied_clock);
    let mut dispatch = DispatchList::new();
    let mut signal_tx = false;
    {
        let mut st = en.tx.state.lock().unwrap_or_else(|e| e.into_inner());
        prune_dead_enlistments(&mut st.enlistments);
        if st.outcome == TRANSACTION_OUTCOME_ABORTED {
            return Err(ERROR_TRANSACTION_ALREADY_ABORTED);
        }
        let Some(entry) = st.enlistments.iter_mut().find(|e| e.id == en.id) else {
            return Err(ERROR_ENLISTMENT_NOT_FOUND);
        };
        match entry.vote {
            EnlistmentVote::SinglePhaseSent => {
                entry.vote = EnlistmentVote::Committed;
                st.outcome = TRANSACTION_OUTCOME_COMMITTED;
                st.phase = TxPhase::Committed;
                signal_tx = true;
            }
            EnlistmentVote::CommitSent => {
                entry.vote = EnlistmentVote::Committed;
                if !st
                    .enlistments
                    .iter()
                    .any(|e| e.vote == EnlistmentVote::CommitSent)
                {
                    st.phase = TxPhase::Committed;
                    signal_tx = true;
                    notify_superior(
                        &st.enlistments,
                        TRANSACTION_NOTIFY_COMMIT_COMPLETE,
                        clock,
                        &mut dispatch,
                    );
                }
            }
            _ => return Err(ERROR_TRANSACTION_NOT_REQUESTED),
        }
    }
    dispatch_all(dispatch, signal_tx);
    Ok(())
}

pub(super) fn rollback_enlistment(
    en: &Arc<KtmEnlistmentObj>,
    supplied_clock: Option<i64>,
) -> Result<(), u32> {
    let clock = en.rm.tm.advance_clock(supplied_clock);
    let mut dispatch = DispatchList::new();
    let mut signal_tx = false;
    {
        let mut st = en.tx.state.lock().unwrap_or_else(|e| e.into_inner());
        prune_dead_enlistments(&mut st.enlistments);
        let Some(idx) = st.enlistments.iter().position(|e| e.id == en.id) else {
            return Err(ERROR_ENLISTMENT_NOT_FOUND);
        };
        if !en.superior {
            if matches!(
                st.enlistments[idx].vote,
                EnlistmentVote::Prepared
                    | EnlistmentVote::ReadOnly
                    | EnlistmentVote::CommitSent
                    | EnlistmentVote::Committed
                    | EnlistmentVote::RollbackSent
                    | EnlistmentVote::RolledBack
            ) {
                return Err(ERROR_TRANSACTION_REQUEST_NOT_VALID);
            }
        }
        match st.outcome {
            TRANSACTION_OUTCOME_COMMITTED => return Err(ERROR_TRANSACTION_ALREADY_COMMITTED),
            TRANSACTION_OUTCOME_ABORTED => return Err(ERROR_TRANSACTION_ALREADY_ABORTED),
            TRANSACTION_OUTCOME_UNDETERMINED => {}
            _ => return Err(ERROR_TRANSACTION_NOT_ACTIVE),
        }
        if !en.superior {
            st.enlistments[idx].vote = EnlistmentVote::RolledBack;
        }
        let skip = if en.superior { None } else { Some(en.id) };
        start_rollback_phase(&mut st, skip, clock, &mut dispatch, &mut signal_tx);
    }
    dispatch_all(dispatch, signal_tx);
    Ok(())
}

pub(super) fn rollback_complete(
    en: &Arc<KtmEnlistmentObj>,
    supplied_clock: Option<i64>,
) -> Result<(), u32> {
    let clock = en.rm.tm.advance_clock(supplied_clock);
    let mut dispatch = DispatchList::new();
    let mut signal_tx = false;
    {
        let mut st = en.tx.state.lock().unwrap_or_else(|e| e.into_inner());
        prune_dead_enlistments(&mut st.enlistments);
        if st.outcome == TRANSACTION_OUTCOME_COMMITTED {
            return Err(ERROR_TRANSACTION_ALREADY_COMMITTED);
        }
        let Some(entry) = st.enlistments.iter_mut().find(|e| e.id == en.id) else {
            return Err(ERROR_ENLISTMENT_NOT_FOUND);
        };
        if entry.vote != EnlistmentVote::RollbackSent {
            return Err(ERROR_TRANSACTION_NOT_REQUESTED);
        }
        entry.vote = EnlistmentVote::RolledBack;
        if !st
            .enlistments
            .iter()
            .any(|e| e.vote == EnlistmentVote::RollbackSent)
        {
            st.phase = TxPhase::RolledBack;
            signal_tx = true;
            notify_superior(
                &st.enlistments,
                TRANSACTION_NOTIFY_ROLLBACK_COMPLETE,
                clock,
                &mut dispatch,
            );
        }
    }
    dispatch_all(dispatch, signal_tx);
    Ok(())
}

pub(super) fn readonly_enlistment(
    en: &Arc<KtmEnlistmentObj>,
    supplied_clock: Option<i64>,
) -> Result<(), u32> {
    if en.superior {
        return Err(ERROR_TRANSACTION_REQUEST_NOT_VALID);
    }
    let clock = en.rm.tm.advance_clock(supplied_clock);
    let mut dispatch = DispatchList::new();
    let mut signal_tx = false;
    {
        let mut st = en.tx.state.lock().unwrap_or_else(|e| e.into_inner());
        prune_dead_enlistments(&mut st.enlistments);
        match st.outcome {
            TRANSACTION_OUTCOME_COMMITTED => return Err(ERROR_TRANSACTION_ALREADY_COMMITTED),
            TRANSACTION_OUTCOME_ABORTED => return Err(ERROR_TRANSACTION_ALREADY_ABORTED),
            TRANSACTION_OUTCOME_UNDETERMINED => {}
            _ => return Err(ERROR_TRANSACTION_NOT_ACTIVE),
        }
        let Some(entry) = st.enlistments.iter_mut().find(|e| e.id == en.id) else {
            return Err(ERROR_ENLISTMENT_NOT_FOUND);
        };
        let prev = entry.vote;
        if !matches!(
            prev,
            EnlistmentVote::Active
                | EnlistmentVote::SinglePhaseSent
                | EnlistmentVote::PrePrepareSent
                | EnlistmentVote::PrePrepared
                | EnlistmentVote::PrepareSent
        ) {
            return Err(ERROR_TRANSACTION_REQUEST_NOT_VALID);
        }
        entry.vote = EnlistmentVote::ReadOnly;

        match prev {
            EnlistmentVote::SinglePhaseSent => {
                st.outcome = TRANSACTION_OUTCOME_COMMITTED;
                st.phase = TxPhase::Committed;
                signal_tx = true;
            }
            EnlistmentVote::PrePrepareSent => {
                if !st
                    .enlistments
                    .iter()
                    .any(|e| e.vote == EnlistmentVote::PrePrepareSent)
                {
                    if has_live_superior(&st.enlistments) {
                        st.phase = TxPhase::PrePrepared;
                        notify_superior(
                            &st.enlistments,
                            TRANSACTION_NOTIFY_PREPREPARE_COMPLETE,
                            clock,
                            &mut dispatch,
                        );
                    } else {
                        start_prepare_phase(&mut st, clock, &mut dispatch, &mut signal_tx);
                    }
                }
            }
            EnlistmentVote::PrepareSent => {
                if !st
                    .enlistments
                    .iter()
                    .any(|e| e.vote == EnlistmentVote::PrepareSent)
                {
                    if has_live_superior(&st.enlistments) {
                        st.phase = TxPhase::Prepared;
                        notify_superior(
                            &st.enlistments,
                            TRANSACTION_NOTIFY_PREPARE_COMPLETE,
                            clock,
                            &mut dispatch,
                        );
                    } else {
                        start_commit_phase(&mut st, clock, &mut dispatch, &mut signal_tx);
                    }
                }
            }
            _ => {}
        }
    }
    dispatch_all(dispatch, signal_tx);
    Ok(())
}

pub(super) fn single_phase_reject(
    en: &Arc<KtmEnlistmentObj>,
    supplied_clock: Option<i64>,
) -> Result<(), u32> {
    let clock = en.rm.tm.advance_clock(supplied_clock);
    let mut dispatch = DispatchList::new();
    let mut signal_tx = false;
    {
        let mut st = en.tx.state.lock().unwrap_or_else(|e| e.into_inner());
        prune_dead_enlistments(&mut st.enlistments);
        match st.outcome {
            TRANSACTION_OUTCOME_COMMITTED => return Err(ERROR_TRANSACTION_ALREADY_COMMITTED),
            TRANSACTION_OUTCOME_ABORTED => return Err(ERROR_TRANSACTION_ALREADY_ABORTED),
            TRANSACTION_OUTCOME_UNDETERMINED => {}
            _ => return Err(ERROR_TRANSACTION_NOT_ACTIVE),
        }
        let Some(entry) = st.enlistments.iter_mut().find(|e| e.id == en.id) else {
            return Err(ERROR_ENLISTMENT_NOT_FOUND);
        };
        if entry.vote != EnlistmentVote::SinglePhaseSent {
            return Err(ERROR_TRANSACTION_NOT_REQUESTED);
        }
        entry.vote = EnlistmentVote::Active;
        start_preprepare_phase(&mut st, clock, &mut dispatch, &mut signal_tx);
    }
    dispatch_all(dispatch, signal_tx);
    Ok(())
}

pub(super) fn recover_enlistment(
    en: &Arc<KtmEnlistmentObj>,
    new_key: usize,
) -> Result<(), u32> {
    let clock = en.rm.tm.advance_clock(None);
    let notif_kind = {
        let mut st = en.tx.state.lock().unwrap_or_else(|e| e.into_inner());
        prune_dead_enlistments(&mut st.enlistments);
        let outcome = st.outcome;
        let phase = st.phase;
        let Some(entry) = st.enlistments.iter_mut().find(|e| e.id == en.id) else {
            return Err(ERROR_ENLISTMENT_NOT_FOUND);
        };
        if entry.vote == EnlistmentVote::ReadOnly {
            return Err(ERROR_TRANSACTION_REQUEST_NOT_VALID);
        }
        let kind = match outcome {
            TRANSACTION_OUTCOME_COMMITTED => TRANSACTION_NOTIFY_COMMIT,
            TRANSACTION_OUTCOME_ABORTED => TRANSACTION_NOTIFY_ROLLBACK,
            TRANSACTION_OUTCOME_UNDETERMINED => {
                let in_doubt = entry.vote == EnlistmentVote::Prepared
                    || (en.superior && phase == TxPhase::Prepared);
                if !in_doubt {
                    return Err(ERROR_TRANSACTION_REQUEST_NOT_VALID);
                }
                TRANSACTION_NOTIFY_INDOUBT
            }
            _ => return Err(ERROR_TRANSACTION_NOT_ACTIVE),
        };
        entry.key = new_key;
        kind
    };
    en.rm.enqueue_notification(KtmNotification {
        key: new_key,
        kind: notif_kind,
        clock,
        argument: Vec::new(),
    });
    Ok(())
}

pub(super) unsafe fn set_enlistment_recovery_info(
    en: &Arc<KtmEnlistmentObj>,
    buf_size: u32,
    buf: LPVOID,
) -> Result<(), u32> {
    let len = buf_size as usize;
    if len > MAX_RECOVERY_INFO_BYTES {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if len > 0 && buf.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut data = vec![0u8; len];
    if len > 0 {
        std::ptr::copy_nonoverlapping(buf as *const u8, data.as_mut_ptr(), len);
    }
    en.set_recovery_info(data);
    Ok(())
}

pub(super) unsafe fn get_enlistment_recovery_info(
    en: &Arc<KtmEnlistmentObj>,
    buf_size: u32,
    buf: LPVOID,
    buf_used: *mut u32,
) -> Result<(), u32> {
    let data = en.get_recovery_info();
    let needed = data.len() as u32;
    if !buf_used.is_null() {
        std::ptr::write_unaligned(buf_used, needed);
    }
    if buf_size < needed {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    if !data.is_empty() {
        if buf.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), buf as *mut u8, data.len());
    }
    Ok(())
}
