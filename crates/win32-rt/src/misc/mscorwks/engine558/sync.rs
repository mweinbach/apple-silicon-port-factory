//! `.NET 2.0` `mscorwks.dll` `CExecutionEngine` (`IExecutionEngine`)
//! synchronization slots 9..28.
//!
//! Verified against retail Win64 `mscorwks.dll` (ImageBase `0x6427f330000`) and
//! `mscorwks.pdb`:
//! - `??_7CExecutionEngine@@6BIExecutionEngine@@@`: VA `0x6427f38ca70` (RVA `0x5ca70`)
//! - `??_7CExecutionEngine@@6BIEEMemoryManager@@@`: VA `0x6427f38cb70` (RVA `0x5cb70`)
//!
//! Verified slot table (`METHODS` maps to `IExecutionEngine` slots `9..28`):
//! - `[ 9]` `CreateLock`          RVA `0x131288` (`EECreateCriticalSection` `0x144588`, `CrstBase::InitWorker` `0x55d280`)
//! - `[10]` `DestroyLock`         RVA `0x0fb940` (`CrstBase::Destroy` `0x52e130`)
//! - `[11]` `AcquireLock`         RVA `0x16b1f0` (`CrstBase::Enter` `0x6bf710`)
//! - `[12]` `ReleaseLock`         RVA `0x16b2a0` (`CrstBase::Leave` `0x751d10`)
//! - `[13]` `CreateAutoEvent`     RVA `0x57dc30` (`CLREvent::CreateAutoEvent` `0x55cd40`)
//! - `[14]` `CreateManualEvent`   RVA `0x0e7b5c` (`CLREvent::CreateManualEvent` `0x55cc30`)
//! - `[15]` `CloseEvent`          RVA `0x28f4bc` (`CLREvent::CloseEvent` `0x52a3b0`)
//! - `[16]` `ClrSetEvent`         RVA `0x27522c` (`CLREvent::Set` `0x52a230`, null branch `0x45cac0`)
//! - `[17]` `ClrResetEvent`       RVA `0x233b70` (`CLREvent::Reset` `0x52a150`, null branch `0x45cab0`)
//! - `[18]` `WaitForEvent`        RVA `0x26b2c4` (`CLREvent::Wait` `0x1d4d5c`, `WaitEx` `0x1c32a0`, null branch `0x48cdb0`/`0x48cdc9`)
//! - `[19]` `WaitForSingleObject` RVA `0x584b40` (delegates directly to `KERNEL32!WaitForSingleObject`)
//! - `[20]` `ClrCreateSemaphore`  RVA `0x579af0` (`CLRSemaphore::Create` `0x55c9a0`)
//! - `[21]` `ClrCloseSemaphore`   RVA `0x518c20` (`CLRSemaphore::Close` `0x512910`)
//! - `[22]` `ClrWaitForSemaphore` RVA `0x70e680` (`CLRSemaphore::Wait` `0x70d8a0`)
//! - `[23]` `ClrReleaseSemaphore` RVA `0x52ee50` (`CLRSemaphore::Release` `0x52a070`)
//! - `[24]` `ClrCreateMutex`      RVA `0x6f39f0` (`CLRMutex::Create` `0x55c950`)
//! - `[25]` `ClrWaitForMutex`     RVA `0x541f10` (`CLRMutex::Wait` `0x5400a0`)
//! - `[26]` `ClrReleaseMutex`     RVA `0x541f20` (`CLRMutex::Release` `0x5400e0`)
//! - `[27]` `ClrCloseMutex`       RVA `0x52ee20` (`CLRMutex::Close` `0x4fd750`)
//! - `[28]` `ClrSleepEx`          RVA `0x2236cc` (`EESleepEx` `0x52d6a0`)
//!
//! Containment & honesty boundaries:
//! - Locks, events, semaphores, and mutexes are backed directly by private
//!   `Arc<Event>`, `Arc<Semaphore>`, and `Arc<MutexObj>` waitables stored in a
//!   bounded opaque-cookie table (`MAX_LIVE_COOKIES = 4096`) and are NEVER
//!   inserted into the guest Win32 handle table. Guest `CloseHandle` cannot
//!   close, alias, or replace any `IExecutionEngine` sync object.
//! - Cookie values carry a non-canonical high-byte magic (`0xEE`), type tag,
//!   monotonic 36-bit generation, and bounded slot index so stale, forged,
//!   wrong-type, null, and kernel32-handle values are deterministically rejected.
//! - No internal table lock is ever held across waits, sleeps, APC callbacks,
//!   or object drops.
//! - `CreateLock` supports `CRST_DEFAULT` (`0x00`) and `CRST_REENTRANCY` (`0x01`)
//!   with thread-owned recursive mutual exclusion (matching retail `mscorwks`
//!   unhosted `CRITICAL_SECTION` backing) plus strict owner checking on
//!   `ReleaseLock`. CLR runtime-only `CrstFlags` (`CRST_UNSAFE_SAMELEVEL`,
//!   `CRST_UNSAFE_COOPGC`, `CRST_UNSAFE_ANYMODE`, `CRST_DEBUGGER_THREAD`,
//!   `CRST_HOST_BREAKABLE`, `CRST_FORBID_SUSPEND`) and lock-level ranking are
//!   not emulated and return `NULL` with `ERROR_NOT_SUPPORTED` (unknown bits
//!   return `ERROR_INVALID_PARAMETER`). `szTag` and `level` are never
//!   dereferenced (retail `mscorwks` passes `CrstType` enum values in `level`).
//! - `ClrCreateMutex` supports anonymous process-private mutexes only; non-null
//!   `lpMutexAttributes` or non-empty `lpName` return `NULL` with
//!   `ERROR_NOT_SUPPORTED` instead of silently ignoring security descriptors,
//!   inheritance flags, or cross-process named namespace semantics.

use crate::handles::{self, Event, KObject, MutexObj, WaitGuard, WaitResult, Waitable};
use crate::kernel32::{guest, memory, threads, time};
use crate::teb;
use crate::thread;
use crate::types::{
    err, BOOL, FALSE, HANDLE, INFINITE, LPCSTR, LPCWSTR, TRUE, WAIT_ABANDONED_0, WAIT_FAILED,
    WAIT_IO_COMPLETION, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use crate::Ptr;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Arc, LazyLock, Mutex};

const MAX_LIVE_COOKIES: usize = 4096;
const MAX_NAME_CHARS: usize = 260;

// Non-canonical high-byte magic keeps private cookies disjoint from guest
// pointers, Win32 handles (0x100..), NULL (0), and INVALID_HANDLE_VALUE (-1).
const COOKIE_MAGIC_SHIFT: u32 = 56;
const COOKIE_MAGIC: u64 = 0xEE;
const COOKIE_KIND_SHIFT: u32 = 52;
const COOKIE_KIND_MASK: u64 = 0xF;
const COOKIE_GEN_SHIFT: u32 = 16;
const COOKIE_GEN_MASK: u64 = (1u64 << 36) - 1;
const COOKIE_SLOT_MASK: u64 = 0xFFFF;

// Verified .NET 2.0 CrstFlags (`__MIDL___MIDL_itf_clrinternal_0000_0001`).
const CRST_DEFAULT: u32 = 0x00;
const CRST_REENTRANCY: u32 = 0x01;
const CRST_SUPPORTED_FLAGS: u32 = CRST_DEFAULT | CRST_REENTRANCY;
// Flags that require CLR runtime lock-ranking, GC-mode transitions, debugger
// cant-stop / forbid-suspend tracking, or IHostSyncManager host breakability.
const CRST_UNSUPPORTED_RUNTIME_FLAGS: u32 = 0x02 | 0x04 | 0x08 | 0x10 | 0x20 | 0x40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum CookieKind {
    Lock = 1,
    Event = 2,
    Semaphore = 3,
    Mutex = 4,
}

enum SyncEntry {
    Lock(Arc<MutexObj>),
    Event(Arc<Event>),
    Semaphore(Arc<Semaphore>),
    Mutex(Arc<MutexObj>),
}

impl SyncEntry {
    fn kind(&self) -> CookieKind {
        match self {
            SyncEntry::Lock(_) => CookieKind::Lock,
            SyncEntry::Event(_) => CookieKind::Event,
            SyncEntry::Semaphore(_) => CookieKind::Semaphore,
            SyncEntry::Mutex(_) => CookieKind::Mutex,
        }
    }
}

struct CookieSlot {
    generation: u64,
    entry: Option<SyncEntry>,
}

struct CookieTable {
    capacity: usize,
    slots: Vec<CookieSlot>,
    free: Vec<usize>,
    next_gen: u64,
}

impl CookieTable {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            capacity: capacity.min(COOKIE_SLOT_MASK as usize),
            slots: Vec::new(),
            free: Vec::new(),
            next_gen: 1,
        }
    }

    fn encode(kind: CookieKind, generation: u64, slot: usize) -> *mut c_void {
        let raw = (COOKIE_MAGIC << COOKIE_MAGIC_SHIFT)
            | ((kind as u64) << COOKIE_KIND_SHIFT)
            | ((generation & COOKIE_GEN_MASK) << COOKIE_GEN_SHIFT)
            | ((slot as u64) & COOKIE_SLOT_MASK);
        raw as usize as *mut c_void
    }

    fn decode(cookie: *mut c_void, expected_kind: CookieKind) -> Option<(usize, u64)> {
        let raw = cookie as usize as u64;
        if (raw >> COOKIE_MAGIC_SHIFT) != COOKIE_MAGIC {
            return None;
        }
        if ((raw >> COOKIE_KIND_SHIFT) & COOKIE_KIND_MASK) != expected_kind as u64 {
            return None;
        }
        let generation = (raw >> COOKIE_GEN_SHIFT) & COOKIE_GEN_MASK;
        if generation == 0 {
            return None;
        }
        let slot = (raw & COOKIE_SLOT_MASK) as usize;
        Some((slot, generation))
    }

    fn insert(&mut self, entry: SyncEntry) -> Option<*mut c_void> {
        let kind = entry.kind();
        // Never hand a stale cookie to a later object, even at exhaustion.
        let generation = self.next_gen;
        if generation > COOKIE_GEN_MASK {
            return None;
        }
        let idx = if let Some(idx) = self.free.pop() {
            let slot = &mut self.slots[idx];
            slot.generation = generation;
            slot.entry = Some(entry);
            idx
        } else {
            if self.slots.len() >= self.capacity {
                return None;
            }
            let idx = self.slots.len();
            self.slots.push(CookieSlot {
                generation,
                entry: Some(entry),
            });
            idx
        };
        self.next_gen += 1;
        Some(Self::encode(kind, generation, idx))
    }

    fn get(&self, cookie: *mut c_void, expected_kind: CookieKind) -> Option<&SyncEntry> {
        let (idx, generation) = Self::decode(cookie, expected_kind)?;
        let slot = self.slots.get(idx)?;
        if slot.generation != generation {
            return None;
        }
        let entry = slot.entry.as_ref()?;
        (entry.kind() == expected_kind).then_some(entry)
    }

    fn remove(&mut self, cookie: *mut c_void, expected_kind: CookieKind) -> Option<SyncEntry> {
        let (idx, generation) = Self::decode(cookie, expected_kind)?;
        let slot = self.slots.get_mut(idx)?;
        if slot.generation != generation {
            return None;
        }
        if slot
            .entry
            .as_ref()
            .is_none_or(|e| e.kind() != expected_kind)
        {
            return None;
        }
        let removed = slot.entry.take();
        slot.generation = 0;
        self.free.push(idx);
        removed
    }
}

static COOKIES: LazyLock<Mutex<CookieTable>> =
    LazyLock::new(|| Mutex::new(CookieTable::with_capacity(MAX_LIVE_COOKIES)));

/// Private mutexes have no Win32 handles. Retire ownership before publishing
/// the thread exit code, including when the owner held multiple recursions.
pub(crate) fn abandon_mutexes(tid: u32) {
    if tid == 0 || crate::shadow::heap_on() {
        return;
    }
    let Some(cookies) = LazyLock::get(&COOKIES) else {
        return;
    };
    let table = thread::defer_lock(cookies);
    let mut abandoned = Vec::new();
    {
        let guard = handles::wait_lock();
        for slot in &table.slots {
            if let Some(SyncEntry::Mutex(m)) = &slot.entry {
                let state = m.state.get(&guard);
                if state.0 == tid {
                    *state = (0, 0, true);
                    abandoned.push(m.clone());
                }
            }
        }
    }
    drop(table);
    for m in abandoned {
        handles::notify_object_key(handles::obj_key(Arc::as_ptr(&m)), 1);
    }
}

fn insert_cookie(entry: SyncEntry) -> *mut c_void {
    let mut table = thread::defer_lock(&COOKIES);
    match table.insert(entry) {
        Some(cookie) => cookie,
        None => {
            drop(table);
            teb::set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
            null_mut()
        }
    }
}

fn lookup_lock(cookie: *mut c_void) -> Option<Arc<MutexObj>> {
    let table = thread::defer_lock(&COOKIES);
    match table.get(cookie, CookieKind::Lock) {
        Some(SyncEntry::Lock(m)) => Some(Arc::clone(m)),
        _ => None,
    }
}

fn lookup_event(cookie: *mut c_void) -> Option<Arc<Event>> {
    let table = thread::defer_lock(&COOKIES);
    match table.get(cookie, CookieKind::Event) {
        Some(SyncEntry::Event(e)) => Some(Arc::clone(e)),
        _ => None,
    }
}

fn lookup_semaphore(cookie: *mut c_void) -> Option<Arc<Semaphore>> {
    let table = thread::defer_lock(&COOKIES);
    match table.get(cookie, CookieKind::Semaphore) {
        Some(SyncEntry::Semaphore(s)) => Some(Arc::clone(s)),
        _ => None,
    }
}

fn lookup_mutex(cookie: *mut c_void) -> Option<Arc<MutexObj>> {
    let table = thread::defer_lock(&COOKIES);
    match table.get(cookie, CookieKind::Mutex) {
        Some(SyncEntry::Mutex(m)) => Some(Arc::clone(m)),
        _ => None,
    }
}

fn close_cookie(cookie: *mut c_void, kind: CookieKind) {
    if cookie.is_null() {
        return;
    }
    // Extract under lock and drop the Arc only after releasing COOKIES.
    let removed = {
        let mut table = thread::defer_lock(&COOKIES);
        table.remove(cookie, kind)
    };
    if removed.is_none() {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
    }
    drop(removed);
}

fn wait_object(obj: Arc<dyn KObject>, timeout_ms: u32, alertable: bool) -> u32 {
    crate::thread::sched::flush_pending_qos();
    let t0 = if timeout_ms != 0 {
        crate::hitch::span_begin()
    } else {
        0
    };
    let res = handles::wait_for(&[obj], false, timeout_ms, alertable);
    crate::hitch::span_end(t0, crate::hitch::SPAN_OBJ_WAIT);
    crate::thread::sched::flush_pending_qos();
    match res {
        WaitResult::Object(i) => WAIT_OBJECT_0 + i as u32,
        WaitResult::Abandoned(i) => WAIT_ABANDONED_0 + i as u32,
        WaitResult::Timeout => WAIT_TIMEOUT,
        WaitResult::IoCompletion => WAIT_IO_COMPLETION,
        WaitResult::Failed(code) => {
            teb::set_last_error(code);
            WAIT_FAILED
        }
    }
}

// ---------------------------------------------------------------------------
// Core implementations (separated from `super::valid_engine` check)
// ---------------------------------------------------------------------------

fn create_lock_impl(_sz_tag: LPCSTR, _level: LPCSTR, flags: u32) -> *mut c_void {
    let unsupported = flags & !CRST_SUPPORTED_FLAGS;
    if unsupported != 0 {
        if (unsupported & !CRST_UNSUPPORTED_RUNTIME_FLAGS) != 0 {
            teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        } else {
            teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        }
        return null_mut();
    }
    insert_cookie(SyncEntry::Lock(Arc::new(MutexObj::new(0, 0, None))))
}

fn destroy_lock_impl(lock: *mut c_void) {
    close_cookie(lock, CookieKind::Lock);
}

fn acquire_lock_impl(lock: *mut c_void) {
    let Some(mutex) = lookup_lock(lock) else {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return;
    };
    let _ = wait_object(mutex as Arc<dyn KObject>, INFINITE, false);
}

fn release_lock_impl(lock: *mut c_void) {
    let Some(mutex) = lookup_lock(lock) else {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return;
    };
    if !mutex.release(teb::thread_id()) {
        teb::set_last_error(err::ERROR_NOT_OWNER);
    }
}

fn create_event_impl(manual_reset: bool, initial_state: BOOL) -> *mut c_void {
    insert_cookie(SyncEntry::Event(Arc::new(Event::new(
        manual_reset,
        initial_state != 0,
        None,
    ))))
}

fn close_event_impl(event: *mut c_void) {
    close_cookie(event, CookieKind::Event);
}

fn clr_set_event_impl(event: *mut c_void) -> BOOL {
    let Some(ev) = lookup_event(event) else {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    ev.set();
    TRUE
}

fn clr_reset_event_impl(event: *mut c_void) -> BOOL {
    let Some(ev) = lookup_event(event) else {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    ev.reset();
    TRUE
}

fn wait_for_event_impl(event: *mut c_void, timeout_ms: u32, alertable: BOOL) -> u32 {
    let Some(ev) = lookup_event(event) else {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return WAIT_FAILED;
    };
    wait_object(ev as Arc<dyn KObject>, timeout_ms, alertable != 0)
}

unsafe fn wait_for_single_object_impl(handle: HANDLE, timeout_ms: u32) -> u32 {
    threads::WaitForSingleObject(handle, timeout_ms)
}

// An ordinary lock-free ReleaseSemaphore makes permits visible before
// previous-count copyout. Serialize this private count so a revoked output
// cannot release a permit and then report failure. Waiters take WAIT_LOCK
// first. The publisher never takes WAIT_LOCK while holding count.
struct Semaphore {
    count: Mutex<i32>,
    max: i32,
}

impl KObject for Semaphore {
    fn type_name(&self) -> &'static str {
        "Semaphore"
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn waitable(&self) -> Option<&dyn Waitable> {
        Some(self)
    }
}

impl Waitable for Semaphore {
    fn is_signaled(&self, _: &WaitGuard, _: u32) -> bool {
        *thread::defer_lock(&self.count) > 0
    }

    fn acquire(&self, _: &WaitGuard, _: u32) -> bool {
        *thread::defer_lock(&self.count) -= 1;
        false
    }
}

impl Semaphore {
    unsafe fn post(&self, n: i32, output: Option<guest::WatchedDword>) -> Result<(), u32> {
        let _defer = thread::TerminateDeferGuard::enter();
        let mut count = thread::defer_lock(&self.count);
        let next = count
            .checked_add(n)
            .filter(|&c| c <= self.max)
            .ok_or(err::ERROR_TOO_MANY_POSTS)?;
        if output.is_some_and(|out| !out.write(*count as u32)) {
            return Err(err::ERROR_NOACCESS);
        }
        *count = next;
        drop(count);
        handles::notify_object_key(handles::obj_key(self), n as usize);
        Ok(())
    }
}

fn clr_create_semaphore_impl(initial: u32, max: u32) -> *mut c_void {
    let initial_i = initial as i32;
    let max_i = max as i32;
    if max_i <= 0 || initial_i < 0 || initial_i > max_i {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    insert_cookie(SyncEntry::Semaphore(Arc::new(Semaphore {
        count: Mutex::new(initial_i),
        max: max_i,
    })))
}

fn clr_close_semaphore_impl(semaphore: *mut c_void) {
    close_cookie(semaphore, CookieKind::Semaphore);
}

fn clr_wait_for_semaphore_impl(semaphore: *mut c_void, timeout_ms: u32, alertable: BOOL) -> u32 {
    let Some(sem) = lookup_semaphore(semaphore) else {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return WAIT_FAILED;
    };
    wait_object(sem as Arc<dyn KObject>, timeout_ms, alertable != 0)
}

unsafe fn clr_release_semaphore_impl(
    semaphore: *mut c_void,
    release_count: i32,
    previous_count: *mut i32,
) -> BOOL {
    let Some(sem) = lookup_semaphore(semaphore) else {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if release_count <= 0 {
        teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let output = if previous_count.is_null() {
        None
    } else if let Some(out) = guest::WatchedDword::capture(previous_count.cast()) {
        Some(out)
    } else {
        teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    };
    match sem.post(release_count, output) {
        Ok(()) => TRUE,
        Err(code) => {
            teb::set_last_error(code);
            FALSE
        }
    }
}

fn clr_create_mutex_impl(
    security_attributes: *mut c_void,
    initial_owner: BOOL,
    name: LPCWSTR,
) -> *mut c_void {
    if !security_attributes.is_null() {
        teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return null_mut();
    }
    if !name.is_null() {
        match memory::read_terminated_text(name as usize, true, MAX_NAME_CHARS) {
            Ok(s) if s.is_empty() => {}
            Ok(_) => {
                teb::set_last_error(err::ERROR_NOT_SUPPORTED);
                return null_mut();
            }
            Err(_) => {
                teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                return null_mut();
            }
        }
    }
    let mutex = if initial_owner != 0 {
        MutexObj::new(teb::thread_id(), 1, None)
    } else {
        MutexObj::new(0, 0, None)
    };
    insert_cookie(SyncEntry::Mutex(Arc::new(mutex)))
}

fn clr_wait_for_mutex_impl(mutex: *mut c_void, timeout_ms: u32, alertable: BOOL) -> u32 {
    let Some(m) = lookup_mutex(mutex) else {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return WAIT_FAILED;
    };
    wait_object(m as Arc<dyn KObject>, timeout_ms, alertable != 0)
}

fn clr_release_mutex_impl(mutex: *mut c_void) -> BOOL {
    let Some(m) = lookup_mutex(mutex) else {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if m.release(teb::thread_id()) {
        TRUE
    } else {
        teb::set_last_error(err::ERROR_NOT_OWNER);
        FALSE
    }
}

fn clr_close_mutex_impl(mutex: *mut c_void) {
    close_cookie(mutex, CookieKind::Mutex);
}

unsafe fn clr_sleep_ex_impl(timeout_ms: u32, alertable: BOOL) -> u32 {
    time::SleepEx(timeout_ms, alertable)
}

// ---------------------------------------------------------------------------
// IExecutionEngine Win64 vtable methods (slots 9..28)
// ---------------------------------------------------------------------------

// Slot 9: ?CreateLock@CExecutionEngine@@EEAAPEAXPEBD0W4__MIDL___MIDL_itf_clrinternal_0000_0001@@@Z (RVA 0x131288)
unsafe extern "win64" fn create_lock(
    this: *mut c_void,
    sz_tag: LPCSTR,
    level: LPCSTR,
    flags: u32,
) -> *mut c_void {
    if !super::valid_engine(this) {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return null_mut();
    }
    create_lock_impl(sz_tag, level, flags)
}

// Slot 10: ?DestroyLock@CExecutionEngine@@EEAAXPEAX@Z (RVA 0x0fb940)
unsafe extern "win64" fn destroy_lock(this: *mut c_void, lock: *mut c_void) {
    if !super::valid_engine(this) {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return;
    }
    destroy_lock_impl(lock);
}

// Slot 11: ?AcquireLock@CExecutionEngine@@EEAAXPEAX@Z (RVA 0x16b1f0)
unsafe extern "win64" fn acquire_lock(this: *mut c_void, lock: *mut c_void) {
    if !super::valid_engine(this) {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return;
    }
    acquire_lock_impl(lock);
}

// Slot 12: ?ReleaseLock@CExecutionEngine@@EEAAXPEAX@Z (RVA 0x16b2a0)
unsafe extern "win64" fn release_lock(this: *mut c_void, lock: *mut c_void) {
    if !super::valid_engine(this) {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return;
    }
    release_lock_impl(lock);
}

// Slot 13: ?CreateAutoEvent@CExecutionEngine@@EEAAPEAXH@Z (RVA 0x57dc30)
unsafe extern "win64" fn create_auto_event(this: *mut c_void, initial_state: BOOL) -> *mut c_void {
    if !super::valid_engine(this) {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return null_mut();
    }
    create_event_impl(false, initial_state)
}

// Slot 14: ?CreateManualEvent@CExecutionEngine@@EEAAPEAXH@Z (RVA 0x0e7b5c)
unsafe extern "win64" fn create_manual_event(
    this: *mut c_void,
    initial_state: BOOL,
) -> *mut c_void {
    if !super::valid_engine(this) {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return null_mut();
    }
    create_event_impl(true, initial_state)
}

// Slot 15: ?CloseEvent@CExecutionEngine@@EEAAXPEAX@Z (RVA 0x28f4bc)
unsafe extern "win64" fn close_event(this: *mut c_void, event: *mut c_void) {
    if !super::valid_engine(this) {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return;
    }
    close_event_impl(event);
}

// Slot 16: ?ClrSetEvent@CExecutionEngine@@EEAAHPEAX@Z (RVA 0x27522c)
unsafe extern "win64" fn clr_set_event(this: *mut c_void, event: *mut c_void) -> BOOL {
    if !super::valid_engine(this) {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    clr_set_event_impl(event)
}

// Slot 17: ?ClrResetEvent@CExecutionEngine@@EEAAHPEAX@Z (RVA 0x233b70)
unsafe extern "win64" fn clr_reset_event(this: *mut c_void, event: *mut c_void) -> BOOL {
    if !super::valid_engine(this) {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    clr_reset_event_impl(event)
}

// Slot 18: ?WaitForEvent@CExecutionEngine@@EEAAKPEAXKH@Z (RVA 0x26b2c4)
unsafe extern "win64" fn wait_for_event(
    this: *mut c_void,
    event: *mut c_void,
    timeout_ms: u32,
    alertable: BOOL,
) -> u32 {
    if !super::valid_engine(this) {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return WAIT_FAILED;
    }
    wait_for_event_impl(event, timeout_ms, alertable)
}

// Slot 19: ?WaitForSingleObject@CExecutionEngine@@EEAAKPEAXK@Z (RVA 0x584b40)
unsafe extern "win64" fn wait_for_single_object(
    this: *mut c_void,
    handle: HANDLE,
    timeout_ms: u32,
) -> u32 {
    if !super::valid_engine(this) {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return WAIT_FAILED;
    }
    wait_for_single_object_impl(handle, timeout_ms)
}

// Slot 20: ?ClrCreateSemaphore@CExecutionEngine@@EEAAPEAXKK@Z (RVA 0x579af0)
unsafe extern "win64" fn clr_create_semaphore(
    this: *mut c_void,
    initial: u32,
    max: u32,
) -> *mut c_void {
    if !super::valid_engine(this) {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return null_mut();
    }
    clr_create_semaphore_impl(initial, max)
}

// Slot 21: ?ClrCloseSemaphore@CExecutionEngine@@EEAAXPEAX@Z (RVA 0x518c20)
unsafe extern "win64" fn clr_close_semaphore(this: *mut c_void, semaphore: *mut c_void) {
    if !super::valid_engine(this) {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return;
    }
    clr_close_semaphore_impl(semaphore);
}

// Slot 22: ?ClrWaitForSemaphore@CExecutionEngine@@EEAAKPEAXKH@Z (RVA 0x70e680)
unsafe extern "win64" fn clr_wait_for_semaphore(
    this: *mut c_void,
    semaphore: *mut c_void,
    timeout_ms: u32,
    alertable: BOOL,
) -> u32 {
    if !super::valid_engine(this) {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return WAIT_FAILED;
    }
    clr_wait_for_semaphore_impl(semaphore, timeout_ms, alertable)
}

// Slot 23: ?ClrReleaseSemaphore@CExecutionEngine@@EEAAHPEAXJPEAJ@Z (RVA 0x52ee50)
unsafe extern "win64" fn clr_release_semaphore(
    this: *mut c_void,
    semaphore: *mut c_void,
    release_count: i32,
    previous_count: *mut i32,
) -> BOOL {
    if !super::valid_engine(this) {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    clr_release_semaphore_impl(semaphore, release_count, previous_count)
}

// Slot 24: ?ClrCreateMutex@CExecutionEngine@@EEAAPEAXPEAU_SECURITY_ATTRIBUTES@@HPEBG@Z (RVA 0x6f39f0)
unsafe extern "win64" fn clr_create_mutex(
    this: *mut c_void,
    security_attributes: *mut c_void,
    initial_owner: BOOL,
    name: LPCWSTR,
) -> *mut c_void {
    if !super::valid_engine(this) {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return null_mut();
    }
    clr_create_mutex_impl(security_attributes, initial_owner, name)
}

// Slot 25: ?ClrWaitForMutex@CExecutionEngine@@EEAAKPEAXKH@Z (RVA 0x541f10)
unsafe extern "win64" fn clr_wait_for_mutex(
    this: *mut c_void,
    mutex: *mut c_void,
    timeout_ms: u32,
    alertable: BOOL,
) -> u32 {
    if !super::valid_engine(this) {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return WAIT_FAILED;
    }
    clr_wait_for_mutex_impl(mutex, timeout_ms, alertable)
}

// Slot 26: ?ClrReleaseMutex@CExecutionEngine@@EEAAHPEAX@Z (RVA 0x541f20)
unsafe extern "win64" fn clr_release_mutex(this: *mut c_void, mutex: *mut c_void) -> BOOL {
    if !super::valid_engine(this) {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    clr_release_mutex_impl(mutex)
}

// Slot 27: ?ClrCloseMutex@CExecutionEngine@@EEAAXPEAX@Z (RVA 0x52ee20)
unsafe extern "win64" fn clr_close_mutex(this: *mut c_void, mutex: *mut c_void) {
    if !super::valid_engine(this) {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return;
    }
    clr_close_mutex_impl(mutex);
}

// Slot 28: ?ClrSleepEx@CExecutionEngine@@EEAAKKH@Z (RVA 0x2236cc)
unsafe extern "win64" fn clr_sleep_ex(this: *mut c_void, timeout_ms: u32, alertable: BOOL) -> u32 {
    if !super::valid_engine(this) {
        teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return WAIT_FAILED;
    }
    clr_sleep_ex_impl(timeout_ms, alertable)
}

/// Static table of the 20 Win64 function pointers for `IExecutionEngine`
/// slots 9..28 in exact `.NET 2.0` `mscorwks.dll` vtable order (RVA `0x5ca70`).
pub(super) const METHODS: [Ptr; 20] = [
    Ptr(create_lock as *const ()),            // slot 9  (RVA 0x131288)
    Ptr(destroy_lock as *const ()),           // slot 10 (RVA 0x0fb940)
    Ptr(acquire_lock as *const ()),           // slot 11 (RVA 0x16b1f0)
    Ptr(release_lock as *const ()),           // slot 12 (RVA 0x16b2a0)
    Ptr(create_auto_event as *const ()),      // slot 13 (RVA 0x57dc30)
    Ptr(create_manual_event as *const ()),    // slot 14 (RVA 0x0e7b5c)
    Ptr(close_event as *const ()),            // slot 15 (RVA 0x28f4bc)
    Ptr(clr_set_event as *const ()),          // slot 16 (RVA 0x27522c)
    Ptr(clr_reset_event as *const ()),        // slot 17 (RVA 0x233b70)
    Ptr(wait_for_event as *const ()),         // slot 18 (RVA 0x26b2c4)
    Ptr(wait_for_single_object as *const ()), // slot 19 (RVA 0x584b40)
    Ptr(clr_create_semaphore as *const ()),   // slot 20 (RVA 0x579af0)
    Ptr(clr_close_semaphore as *const ()),    // slot 21 (RVA 0x518c20)
    Ptr(clr_wait_for_semaphore as *const ()), // slot 22 (RVA 0x70e680)
    Ptr(clr_release_semaphore as *const ()),  // slot 23 (RVA 0x52ee50)
    Ptr(clr_create_mutex as *const ()),       // slot 24 (RVA 0x6f39f0)
    Ptr(clr_wait_for_mutex as *const ()),     // slot 25 (RVA 0x541f10)
    Ptr(clr_release_mutex as *const ()),      // slot 26 (RVA 0x541f20)
    Ptr(clr_close_mutex as *const ()),        // slot 27 (RVA 0x52ee20)
    Ptr(clr_sleep_ex as *const ()),           // slot 28 (RVA 0x2236cc)
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::ptr::null;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Barrier;
    use std::thread;

    #[test]
    fn methods_table_and_invalid_engine_rejection() {
        let slots = METHODS.map(|p| p.0 as usize);
        assert_eq!(slots.len(), 20);
        let unique: HashSet<usize> = slots.iter().copied().collect();
        assert_eq!(unique.len(), 20);
        assert!(slots.iter().all(|&addr| addr != 0));

        let mut bogus_obj = 0usize;
        let bogus = (&mut bogus_obj as *mut usize).cast::<c_void>();
        for invalid in [null_mut(), bogus] {
            unsafe {
                teb::set_last_error(0);
                assert!(create_lock(invalid, null(), null(), CRST_DEFAULT).is_null());
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

                teb::set_last_error(0);
                destroy_lock(invalid, null_mut());
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

                teb::set_last_error(0);
                acquire_lock(invalid, null_mut());
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

                teb::set_last_error(0);
                release_lock(invalid, null_mut());
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

                teb::set_last_error(0);
                assert!(create_auto_event(invalid, FALSE).is_null());
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

                teb::set_last_error(0);
                assert!(create_manual_event(invalid, TRUE).is_null());
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

                teb::set_last_error(0);
                close_event(invalid, null_mut());
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

                teb::set_last_error(0);
                assert_eq!(clr_set_event(invalid, null_mut()), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

                teb::set_last_error(0);
                assert_eq!(clr_reset_event(invalid, null_mut()), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

                teb::set_last_error(0);
                assert_eq!(wait_for_event(invalid, null_mut(), 0, FALSE), WAIT_FAILED);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

                teb::set_last_error(0);
                assert_eq!(wait_for_single_object(invalid, null_mut(), 0), WAIT_FAILED);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

                teb::set_last_error(0);
                assert!(clr_create_semaphore(invalid, 0, 1).is_null());
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

                teb::set_last_error(0);
                clr_close_semaphore(invalid, null_mut());
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

                teb::set_last_error(0);
                assert_eq!(
                    clr_wait_for_semaphore(invalid, null_mut(), 0, FALSE),
                    WAIT_FAILED
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

                teb::set_last_error(0);
                assert_eq!(
                    clr_release_semaphore(invalid, null_mut(), 1, null_mut()),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

                teb::set_last_error(0);
                assert!(clr_create_mutex(invalid, null_mut(), FALSE, null()).is_null());
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

                teb::set_last_error(0);
                assert_eq!(
                    clr_wait_for_mutex(invalid, null_mut(), 0, FALSE),
                    WAIT_FAILED
                );
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

                teb::set_last_error(0);
                assert_eq!(clr_release_mutex(invalid, null_mut()), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

                teb::set_last_error(0);
                clr_close_mutex(invalid, null_mut());
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

                teb::set_last_error(0);
                assert_eq!(clr_sleep_ex(invalid, 0, FALSE), WAIT_FAILED);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            }
        }
    }

    #[test]
    fn cookie_table_bounds_stale_and_wrong_kind_rejection() {
        let mut table = CookieTable::with_capacity(3);
        let c_ev = table
            .insert(SyncEntry::Event(Arc::new(Event::new(false, false, None))))
            .unwrap();
        let c_sem = table
            .insert(SyncEntry::Semaphore(Arc::new(super::Semaphore {
                count: Mutex::new(1),
                max: 2,
            })))
            .unwrap();
        let c_mtx = table
            .insert(SyncEntry::Mutex(Arc::new(MutexObj::new(0, 0, None))))
            .unwrap();
        assert!(table
            .insert(SyncEntry::Lock(Arc::new(MutexObj::new(0, 0, None))))
            .is_none());

        // Wrong kind lookups and removals fail without disturbing the live entry.
        assert!(table.get(c_ev, CookieKind::Mutex).is_none());
        assert!(table.remove(c_ev, CookieKind::Semaphore).is_none());
        assert!(table.get(c_ev, CookieKind::Event).is_some());

        // Null, INVALID_HANDLE_VALUE, and Win32 handle values are rejected.
        for bad in [
            null_mut(),
            usize::MAX as *mut c_void,
            0x100usize as *mut c_void,
        ] {
            assert!(table.get(bad, CookieKind::Event).is_none());
            assert!(table.remove(bad, CookieKind::Event).is_none());
        }

        // Remove and recycle slot: generation increments so stale cookie is rejected.
        assert!(table.remove(c_ev, CookieKind::Event).is_some());
        assert!(table.get(c_ev, CookieKind::Event).is_none());
        let c_lock = table
            .insert(SyncEntry::Lock(Arc::new(MutexObj::new(0, 0, None))))
            .unwrap();
        assert_ne!(c_lock, c_ev);
        assert!(table.get(c_ev, CookieKind::Event).is_none());
        assert!(table.get(c_ev, CookieKind::Lock).is_none());
        assert!(table.get(c_lock, CookieKind::Lock).is_some());

        assert!(table.remove(c_sem, CookieKind::Semaphore).is_some());
        assert!(table.remove(c_mtx, CookieKind::Mutex).is_some());
        assert!(table.remove(c_lock, CookieKind::Lock).is_some());
    }

    #[test]
    fn lock_flag_limits_reentrancy_ownership_and_contention() {
        for unsupported in [0x02, 0x04, 0x08, 0x10, 0x20, 0x40] {
            teb::set_last_error(0);
            assert!(create_lock_impl(null(), null(), unsupported).is_null());
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
        }
        for invalid in [0x80, 0x8000_0000] {
            teb::set_last_error(0);
            assert!(create_lock_impl(null(), null(), invalid).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }

        // Retail mscorwks passes integer CrstType enum values cast to LPCSTR in `level`.
        let lock = create_lock_impl(null(), 7usize as LPCSTR, CRST_DEFAULT);
        assert!(!lock.is_null());
        let reentrant = create_lock_impl(null(), 9usize as LPCSTR, CRST_REENTRANCY);
        assert!(!reentrant.is_null());

        // Guest CloseHandle cannot close or corrupt the private lock cookie.
        unsafe {
            assert_eq!(threads::CloseHandle(lock), FALSE);
        }

        // Recursive acquire + cross-thread contention + non-owner release rejection.
        acquire_lock_impl(reentrant);
        acquire_lock_impl(reentrant);

        let stage = Arc::new(AtomicU32::new(0));
        let ready = Arc::new(Barrier::new(2));
        let raw_lock = reentrant as usize;
        let stage_bg = Arc::clone(&stage);
        let ready_bg = Arc::clone(&ready);
        let worker = thread::spawn(move || {
            let l = raw_lock as *mut c_void;
            // Non-owner release must fail without unlocking.
            teb::set_last_error(0);
            release_lock_impl(l);
            assert_eq!(teb::last_error(), err::ERROR_NOT_OWNER);

            ready_bg.wait();
            acquire_lock_impl(l);
            stage_bg.store(1, Ordering::Release);
            release_lock_impl(l);
        });

        ready.wait();
        // First release drops depth from 2 -> 1; worker must stay blocked.
        release_lock_impl(reentrant);
        thread::sleep(std::time::Duration::from_millis(15));
        assert_eq!(stage.load(Ordering::Acquire), 0);

        // Second release drops depth 1 -> 0; worker acquires and completes.
        release_lock_impl(reentrant);
        worker.join().unwrap();
        assert_eq!(stage.load(Ordering::Acquire), 1);

        destroy_lock_impl(null_mut());
        destroy_lock_impl(lock);
        destroy_lock_impl(reentrant);

        // Stale lock cookie rejected cleanly.
        teb::set_last_error(0);
        acquire_lock_impl(lock);
        assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
        teb::set_last_error(0);
        release_lock_impl(lock);
        assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
    }

    #[test]
    fn auto_and_manual_events_contention_timeouts_and_isolation() {
        let auto_ev = create_event_impl(false, TRUE);
        assert!(!auto_ev.is_null());

        // Guest CloseHandle must fail and leave private event intact.
        unsafe {
            assert_eq!(threads::CloseHandle(auto_ev), FALSE);
        }

        // Auto-reset consumes signal on first wait; second times out.
        assert_eq!(wait_for_event_impl(auto_ev, 0, FALSE), WAIT_OBJECT_0);
        assert_eq!(wait_for_event_impl(auto_ev, 0, FALSE), WAIT_TIMEOUT);

        // Auto-reset wakes exactly one of two waiters.
        let woken = Arc::new(AtomicU32::new(0));
        let timed_out = Arc::new(AtomicU32::new(0));
        let start = Arc::new(Barrier::new(3));
        let raw_auto = auto_ev as usize;
        let mut workers = Vec::new();
        for _ in 0..2 {
            let w = Arc::clone(&woken);
            let t = Arc::clone(&timed_out);
            let b = Arc::clone(&start);
            workers.push(thread::spawn(move || {
                b.wait();
                match wait_for_event_impl(raw_auto as *mut c_void, 60, FALSE) {
                    WAIT_OBJECT_0 => {
                        w.fetch_add(1, Ordering::AcqRel);
                    }
                    WAIT_TIMEOUT => {
                        t.fetch_add(1, Ordering::AcqRel);
                    }
                    other => panic!("unexpected auto-event wait result: {other:#x}"),
                }
            }));
        }
        start.wait();
        thread::sleep(std::time::Duration::from_millis(10));
        assert_eq!(clr_set_event_impl(auto_ev), TRUE);
        for h in workers {
            h.join().unwrap();
        }
        assert_eq!(woken.load(Ordering::Acquire), 1);
        assert_eq!(timed_out.load(Ordering::Acquire), 1);

        // Manual-reset wakes all waiters and stays signaled until reset.
        let manual_ev = create_event_impl(true, FALSE);
        assert!(!manual_ev.is_null());
        assert_eq!(wait_for_event_impl(manual_ev, 0, FALSE), WAIT_TIMEOUT);

        let manual_woken = Arc::new(AtomicU32::new(0));
        let start_m = Arc::new(Barrier::new(3));
        let raw_manual = manual_ev as usize;
        let mut m_workers = Vec::new();
        for _ in 0..2 {
            let w = Arc::clone(&manual_woken);
            let b = Arc::clone(&start_m);
            m_workers.push(thread::spawn(move || {
                b.wait();
                assert_eq!(
                    wait_for_event_impl(raw_manual as *mut c_void, 1000, FALSE),
                    WAIT_OBJECT_0
                );
                w.fetch_add(1, Ordering::AcqRel);
            }));
        }
        start_m.wait();
        thread::sleep(std::time::Duration::from_millis(10));
        assert_eq!(clr_set_event_impl(manual_ev), TRUE);
        for h in m_workers {
            h.join().unwrap();
        }
        assert_eq!(manual_woken.load(Ordering::Acquire), 2);
        assert_eq!(wait_for_event_impl(manual_ev, 0, TRUE), WAIT_OBJECT_0);
        assert_eq!(clr_reset_event_impl(manual_ev), TRUE);
        assert_eq!(wait_for_event_impl(manual_ev, 0, TRUE), WAIT_TIMEOUT);

        // Wrong-type close does not close event.
        clr_close_mutex_impl(manual_ev);
        assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
        assert_eq!(clr_set_event_impl(manual_ev), TRUE);

        close_event_impl(auto_ev);
        close_event_impl(manual_ev);

        // Stale event cookie rejected.
        teb::set_last_error(0);
        assert_eq!(clr_set_event_impl(auto_ev), FALSE);
        assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
        teb::set_last_error(0);
        assert_eq!(wait_for_event_impl(manual_ev, 0, FALSE), WAIT_FAILED);
        assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
    }

    #[test]
    fn semaphore_bounds_release_validation_and_contention() {
        for (init, max) in [(0, 0), (2, 1), (0, 0x8000_0000), (0x8000_0000, 0x8000_0001)] {
            teb::set_last_error(0);
            assert!(clr_create_semaphore_impl(init, max).is_null());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }

        let sem = clr_create_semaphore_impl(1, 2);
        assert!(!sem.is_null());

        unsafe {
            assert_eq!(threads::CloseHandle(sem), FALSE);
        }

        assert_eq!(clr_wait_for_semaphore_impl(sem, 0, TRUE), WAIT_OBJECT_0);
        assert_eq!(clr_wait_for_semaphore_impl(sem, 0, TRUE), WAIT_TIMEOUT);

        unsafe {
            let mut prev: i32 = -1;
            teb::set_last_error(0);
            assert_eq!(clr_release_semaphore_impl(sem, 0, &mut prev), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            teb::set_last_error(0);
            assert_eq!(clr_release_semaphore_impl(sem, 3, &mut prev), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_TOO_MANY_POSTS);
            assert_eq!(prev, -1);

            // Bad output pointer must fail BEFORE incrementing count.
            teb::set_last_error(0);
            assert_eq!(
                clr_release_semaphore_impl(sem, 1, 0x1000usize as *mut i32),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(clr_wait_for_semaphore_impl(sem, 0, FALSE), WAIT_TIMEOUT);
            let page = memory::VirtualAlloc(
                null_mut(),
                0x4000,
                memory::MEM_RESERVE | memory::MEM_COMMIT,
                memory::PAGE_READWRITE,
            );
            assert!(!page.is_null());
            let out = guest::WatchedDword::capture(page.cast()).unwrap();
            assert_eq!(memory::VirtualFree(page, 0, memory::MEM_RELEASE), TRUE);
            assert_eq!(
                lookup_semaphore(sem).unwrap().post(1, Some(out)),
                Err(err::ERROR_NOACCESS)
            );
            assert_eq!(clr_wait_for_semaphore_impl(sem, 0, FALSE), WAIT_TIMEOUT);
        }

        // Release 2 units: wakes blocked worker and leaves 1 unit for caller.
        let ready = Arc::new(Barrier::new(2));
        let ready_bg = Arc::clone(&ready);
        let raw_sem = sem as usize;
        let worker = thread::spawn(move || {
            ready_bg.wait();
            assert_eq!(
                clr_wait_for_semaphore_impl(raw_sem as *mut c_void, 1000, FALSE),
                WAIT_OBJECT_0
            );
        });

        ready.wait();
        thread::sleep(std::time::Duration::from_millis(10));
        let mut prev: i32 = -1;
        unsafe {
            assert_eq!(clr_release_semaphore_impl(sem, 2, &mut prev), TRUE);
        }
        assert_eq!(prev, 0);
        worker.join().unwrap();

        assert_eq!(clr_wait_for_semaphore_impl(sem, 0, TRUE), WAIT_OBJECT_0);
        assert_eq!(clr_wait_for_semaphore_impl(sem, 0, TRUE), WAIT_TIMEOUT);

        clr_close_semaphore_impl(sem);
        teb::set_last_error(0);
        assert_eq!(clr_wait_for_semaphore_impl(sem, 0, FALSE), WAIT_FAILED);
        assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
    }

    #[test]
    fn mutex_limits_ownership_reentrancy_and_contention() {
        // Non-null security attributes rejected honestly.
        let mut dummy_sec = [0u64; 3];
        teb::set_last_error(0);
        assert!(clr_create_mutex_impl(dummy_sec.as_mut_ptr().cast(), FALSE, null()).is_null());
        assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);

        // Non-empty named mutex rejected honestly.
        let named: Vec<u16> = "Local\\Engine558Test\0".encode_utf16().collect();
        teb::set_last_error(0);
        assert!(clr_create_mutex_impl(null_mut(), FALSE, named.as_ptr()).is_null());
        assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);

        // Unreadable name pointer rejected safely.
        teb::set_last_error(0);
        assert!(clr_create_mutex_impl(null_mut(), FALSE, 0x1000usize as LPCWSTR).is_null());
        assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

        // Empty wide name is treated as anonymous.
        let empty = [0u16];
        let anon = clr_create_mutex_impl(null_mut(), FALSE, empty.as_ptr());
        assert!(!anon.is_null());
        clr_close_mutex_impl(anon);

        // Initial owner + recursive acquire + cross-thread contention.
        let mtx = clr_create_mutex_impl(null_mut(), TRUE, null());
        assert!(!mtx.is_null());
        unsafe {
            assert_eq!(threads::CloseHandle(mtx), FALSE);
        }

        // Recursive wait by owner succeeds (depth 1 -> 2).
        assert_eq!(clr_wait_for_mutex_impl(mtx, 0, FALSE), WAIT_OBJECT_0);

        let raw_mtx = mtx as usize;
        let check_worker = thread::spawn(move || {
            let m = raw_mtx as *mut c_void;
            assert_eq!(clr_wait_for_mutex_impl(m, 10, FALSE), WAIT_TIMEOUT);
            teb::set_last_error(0);
            assert_eq!(clr_release_mutex_impl(m), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOT_OWNER);
        });
        check_worker.join().unwrap();

        // First release drops depth 2 -> 1; still owned by caller.
        assert_eq!(clr_release_mutex_impl(mtx), TRUE);
        let ready = Arc::new(Barrier::new(2));
        let ready_bg = Arc::clone(&ready);
        let acquired = Arc::new(AtomicU32::new(0));
        let acq_bg = Arc::clone(&acquired);
        let waiter = thread::spawn(move || {
            let m = raw_mtx as *mut c_void;
            assert_eq!(clr_wait_for_mutex_impl(m, 10, FALSE), WAIT_TIMEOUT);
            ready_bg.wait();
            assert_eq!(clr_wait_for_mutex_impl(m, 1000, FALSE), WAIT_OBJECT_0);
            acq_bg.store(1, Ordering::Release);
            assert_eq!(clr_release_mutex_impl(m), TRUE);
        });

        ready.wait();
        thread::sleep(std::time::Duration::from_millis(10));
        assert_eq!(acquired.load(Ordering::Acquire), 0);
        // Second release drops depth 1 -> 0 and wakes waiter.
        assert_eq!(clr_release_mutex_impl(mtx), TRUE);
        waiter.join().unwrap();
        assert_eq!(acquired.load(Ordering::Acquire), 1);

        // Unowned release fails with ERROR_NOT_OWNER.
        teb::set_last_error(0);
        assert_eq!(clr_release_mutex_impl(mtx), FALSE);
        assert_eq!(teb::last_error(), err::ERROR_NOT_OWNER);

        clr_close_mutex_impl(mtx);
        teb::set_last_error(0);
        assert_eq!(clr_release_mutex_impl(mtx), FALSE);
        assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
    }

    #[test]
    fn wait_for_single_object_and_sleep_ex() {
        unsafe {
            let k32_ev = threads::CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!k32_ev.is_null());
            assert_eq!(wait_for_single_object_impl(k32_ev, 0), WAIT_TIMEOUT);
            assert_eq!(threads::SetEvent(k32_ev), TRUE);
            assert_eq!(wait_for_single_object_impl(k32_ev, 0), WAIT_OBJECT_0);
            assert_eq!(threads::CloseHandle(k32_ev), TRUE);
            teb::set_last_error(0);
            assert_eq!(wait_for_single_object_impl(k32_ev, 0), WAIT_FAILED);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);

            // Private event cookie is not a kernel32 handle and must fail cleanly.
            let priv_ev = create_event_impl(true, TRUE);
            assert!(!priv_ev.is_null());
            teb::set_last_error(0);
            assert_eq!(wait_for_single_object_impl(priv_ev, 0), WAIT_FAILED);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(wait_for_event_impl(priv_ev, 0, FALSE), WAIT_OBJECT_0);
            close_event_impl(priv_ev);

            assert_eq!(clr_sleep_ex_impl(0, FALSE), 0);
            assert_eq!(clr_sleep_ex_impl(1, FALSE), 0);
            assert_eq!(clr_sleep_ex_impl(0, TRUE), 0);
        }
    }
}
