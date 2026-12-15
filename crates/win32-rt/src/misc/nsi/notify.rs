//! One-shot NSI notifications with a shared device and real OVERLAPPED I/O.
//! Contract from Wine 12.0-rc2 dlls/nsi/{nsi.c,tests/nsi.c} and
//! dlls/iphlpapi/iphlpapi_main.c. Copyright (C) 2021 Huw Davies and
//! 2003, 2006 Juan Lang. LGPL-2.1-or-later.
//!
//! The worker samples local metadata only. It copies ticket numbers and
//! digests before querying the host, never guest pointers. Cancellation and
//! natural completion compete to remove one pending request under the lock.

use super::*;
use crate::handles::{self, Event, KObject, Waitable};
use crate::kernel32::file::{
    external_io_event, lookup_io_completion_binding, publish_io_completion,
    register_external_cancel_hook, unregister_external_io_handle, win32_to_ntstatus,
    IoCompletionBinding, OVERLAPPED, STATUS_CANCELLED, STATUS_PENDING, STATUS_SUCCESS,
};
use crate::kernel32::guest::OutputBatch;
use crate::kernel32::memory::allocation_generation;
use crate::misc::ws2_32::reserve_io_handle;
use crate::thread::{defer_lock, is_current_terminate_requested, TerminateDeferGuard};
use crate::types::err;
use std::collections::BTreeMap;
use std::mem::offset_of;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

const ERROR_OPERATION_ABORTED: DWORD = 995;
const SYNC_PENDING: u32 = u32::MAX;
const WAIT_POLL_SLICE: Duration = Duration::from_millis(10);

const _: () = {
    assert!(size_of::<OVERLAPPED>() == 32);
    assert!(offset_of!(OVERLAPPED, internal) == 0);
    assert!(offset_of!(OVERLAPPED, internal_high) == 8);
    assert!(offset_of!(OVERLAPPED, h_event) == 24);
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Scope {
    Interfaces,
    Addresses4,
    Addresses6,
    Routes4,
    Routes6,
    LegacyRoutes,
    LegacySubset,
}

// tcpip.sys 5.2.3790.5440: IOCTL 0x120034 and 0x12007c are separate
// one-shot lists. Count guest mutations so a quick add/delete is observable
// even when both changes happen between two monitor samples.
static ALL_CHANGES: AtomicU64 = AtomicU64::new(0);
static SUBSET_CHANGES: AtomicU64 = AtomicU64::new(0);

fn route_generation_changed(scope: Scope, baseline: u64, route_gen: u64) -> bool {
    match scope {
        Scope::LegacyRoutes => baseline != ALL_CHANGES.load(Ordering::Acquire),
        Scope::LegacySubset => baseline != SUBSET_CHANGES.load(Ordering::Acquire),
        Scope::Routes4 => route_gen != ALL_CHANGES.load(Ordering::Acquire),
        _ => false,
    }
}

pub(super) fn route_changed(restricted: bool) {
    ALL_CHANGES.fetch_add(1, Ordering::AcqRel);
    if !restricted {
        SUBSET_CHANGES.fetch_add(1, Ordering::AcqRel);
    }
    finish(|r| {
        route_generation_changed(r.scope, r.baseline, r.route_gen).then_some(Outcome::Success)
    });
}

fn sample(scope: Scope) -> Result<u64, DWORD> {
    let (table, family) = match scope {
        Scope::Interfaces => (ChangeTable::Interfaces, 0),
        Scope::Addresses4 => (ChangeTable::Unicast, 2),
        Scope::Addresses6 => (ChangeTable::Unicast, 23),
        Scope::Routes4 => {
            let generation = ALL_CHANGES.load(Ordering::Acquire);
            return Ok(monitor::fingerprint(&(route_fingerprint(2)?, generation)));
        }
        Scope::Routes6 => return route_fingerprint(23),
        Scope::LegacyRoutes => return Ok(ALL_CHANGES.load(Ordering::Acquire)),
        Scope::LegacySubset => return Ok(SUBSET_CHANGES.load(Ordering::Acquire)),
    };
    Ok(monitor::fingerprint(&change_snapshot(table, family)?))
}

#[derive(Default)]
struct Device {
    count: AtomicUsize,
    core: OnceLock<Arc<Core>>,
}

struct Core {
    handle: usize,
    event: Arc<Event>,
    binding: Arc<IoCompletionBinding>,
}

impl KObject for Device {
    fn type_name(&self) -> &'static str {
        "File"
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn waitable(&self) -> Option<&dyn Waitable> {
        self.core
            .get()
            .map(|core| core.event.as_ref() as &dyn Waitable)
    }

    fn on_handle_open(&self) {
        self.count.fetch_add(1, Ordering::AcqRel);
    }

    fn has_open_handles(&self) -> bool {
        self.count.load(Ordering::Acquire) != 0
    }

    fn on_handle_close(&self) {
        if self.count.fetch_sub(1, Ordering::AcqRel) == 1 {
            if let Some(core) = self.core.get() {
                finish(|r| (r.core.handle == core.handle).then_some(Outcome::Cancelled));
                unregister_external_io_handle(core.handle as HANDLE);
            }
        }
    }
}

// NsiRequestChangeNotification returns a borrowed reference to the same
// async device to each caller. Reopen if a guest explicitly closed it.
fn device() -> Result<(Arc<Device>, Arc<Core>), DWORD> {
    static CURRENT: Mutex<usize> = Mutex::new(0);
    let mut current = defer_lock(&CURRENT);
    if let Some(device) = handles::get_as::<Device>(*current as HANDLE) {
        if let Some(core) = device.core.get().cloned() {
            return Ok((device, core));
        }
    }
    register_external_cancel_hook(cancel_io);
    loop {
        let device = Arc::new(Device::default());
        let handle = handles::insert(device.clone());
        if !reserve_io_handle(handle) {
            handles::close(handle);
            continue;
        }
        let (Some(event), Some(binding)) = (
            external_io_event(handle),
            lookup_io_completion_binding(handle),
        ) else {
            unregister_external_io_handle(handle);
            handles::close(handle);
            return Err(ERROR_OUTOFMEMORY);
        };
        let core = Arc::new(Core {
            handle: handle as usize,
            event,
            binding,
        });
        device.core.get_or_init(|| core.clone());
        if !device.has_open_handles() {
            unregister_external_io_handle(handle);
            return Err(err::ERROR_INVALID_HANDLE);
        }
        *current = core.handle;
        return Ok((device, core));
    }
}

type Sample = fn(Scope) -> Result<u64, DWORD>;

#[derive(Clone, Copy)]
enum Outcome {
    Success,
    Cancelled,
    Error(DWORD),
}

impl Outcome {
    fn ntstatus(self) -> usize {
        match self {
            Self::Success => STATUS_SUCCESS,
            Self::Cancelled => STATUS_CANCELLED,
            Self::Error(code) => win32_to_ntstatus(code),
        }
    }

    fn win32(self) -> DWORD {
        match self {
            Self::Success => ERROR_SUCCESS,
            Self::Cancelled => ERROR_OPERATION_ABORTED,
            Self::Error(code) => code,
        }
    }
}

enum Target {
    Async {
        status: OutputBatch<1>,
        event: Option<Arc<Event>>,
        suppress_port: bool,
    },
    Sync {
        event: Arc<Event>,
        result: Arc<AtomicU32>,
    },
}

struct Pending {
    ticket: u64,
    scope: Scope,
    sample: Sample,
    baseline: u64,
    route_gen: u64,
    core: Arc<Core>,
    ov: usize,
    target: Target,
    tid: u32,
}

struct Registry {
    next: u64,
    requests: Vec<Pending>,
    completing: BTreeMap<u64, (usize, std::thread::ThreadId)>,
    watcher: Option<monitor::Subscription>,
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    next: 1,
    requests: Vec::new(),
    completing: BTreeMap::new(),
    watcher: None,
});
static FINISHED: Condvar = Condvar::new();

struct RegistryGuard {
    guard: MutexGuard<'static, Registry>,
    _defer: TerminateDeferGuard,
}

impl Deref for RegistryGuard {
    type Target = Registry;

    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

impl DerefMut for RegistryGuard {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.guard
    }
}

impl RegistryGuard {
    fn wait_finished(self) -> Self {
        let Self { guard, _defer } = self;
        let (guard, _) = FINISHED
            .wait_timeout(guard, WAIT_POLL_SLICE)
            .unwrap_or_else(|e| e.into_inner());
        Self { guard, _defer }
    }
}

fn lock_registry() -> RegistryGuard {
    let _defer = TerminateDeferGuard::enter();
    let guard = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    RegistryGuard { guard, _defer }
}

fn finish(select: impl Fn(&Pending) -> Option<Outcome>) -> bool {
    let _defer = TerminateDeferGuard::enter();
    let mut claimed = Vec::new();
    {
        let mut state = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        let mut i = 0;
        while i < state.requests.len() {
            if let Some(outcome) = select(&state.requests[i]) {
                let request = state.requests.swap_remove(i);
                if matches!(request.target, Target::Async { .. }) {
                    state
                        .completing
                        .insert(request.ticket, (request.ov, std::thread::current().id()));
                }
                claimed.push((request, outcome));
            } else {
                i += 1;
            }
        }
        if state.requests.is_empty() {
            state.watcher = None;
        }
    }
    if claimed.is_empty() {
        return false;
    }
    struct CompletingCleanup {
        tickets: Vec<u64>,
    }
    impl Drop for CompletingCleanup {
        fn drop(&mut self) {
            if !self.tickets.is_empty() {
                let mut state = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
                for ticket in self.tickets.drain(..) {
                    state.completing.remove(&ticket);
                }
                FINISHED.notify_all();
            }
        }
    }
    let mut cleanup = CompletingCleanup {
        tickets: claimed
            .iter()
            .filter_map(|(r, _)| matches!(r.target, Target::Async { .. }).then_some(r.ticket))
            .collect(),
    };
    for (request, outcome) in claimed {
        match request.target {
            Target::Async {
                status: out_status,
                event,
                suppress_port,
            } => {
                let status = outcome.ntstatus();
                // InternalHigh was cleared when armed. These notifications always
                // transfer zero bytes. Never reread hEvent or touch replacement storage.
                let _ = publish_io_completion(
                    Some(&request.core.binding),
                    event,
                    if suppress_port { 0 } else { request.ov },
                    status,
                    0,
                    false,
                    || unsafe {
                        out_status
                            .publish([&status.to_le_bytes()])
                            .then_some(())
                            .ok_or(err::ERROR_NOACCESS)
                    },
                    || {},
                );
                REGISTRY
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .completing
                    .remove(&request.ticket);
                if let Some(pos) = cleanup.tickets.iter().position(|&t| t == request.ticket) {
                    cleanup.tickets.swap_remove(pos);
                }
                FINISHED.notify_all();
            }
            Target::Sync { event, result } => {
                result.store(outcome.win32(), Ordering::Release);
                event.set();
            }
        }
    }
    true
}

fn poll() {
    let pending: Vec<_> = lock_registry()
        .requests
        .iter()
        .map(|r| (r.ticket, r.scope, r.sample, r.baseline))
        .collect();
    let mut samples = BTreeMap::new();
    let mut ready = BTreeMap::new();
    for (ticket, scope, read, baseline) in pending {
        let value = *samples
            .entry((scope, read as usize))
            .or_insert_with(|| read(scope));
        let outcome = match value {
            Ok(next) if next == baseline => continue,
            Ok(_) => Outcome::Success,
            Err(e) => Outcome::Error(e),
        };
        ready.insert(ticket, outcome);
    }
    if !ready.is_empty() {
        // A cancelled OVERLAPPED can already have been reused at the same
        // address by a newer request, so compare the registration ticket.
        finish(|r| ready.get(&r.ticket).copied());
    }
}

unsafe fn cancel_io(handle: HANDLE, ov: *mut OVERLAPPED, ex: bool) -> Option<bool> {
    let device = handles::get_as::<Device>(handle)?;
    let core = device.core.get()?;
    let tid = crate::teb::thread_id();
    Some(finish(|r| {
        let matches = if ex {
            ov.is_null() || (r.ov != 0 && r.ov == ov as usize)
        } else {
            r.tid == tid
        };
        (r.core.handle == core.handle && matches).then_some(Outcome::Cancelled)
    }))
}

pub(super) fn cancel(ov: LPVOID) -> DWORD {
    if ov.is_null() {
        return ERROR_NOT_FOUND;
    }
    if finish(|r| (r.ov == ov as usize).then_some(Outcome::Cancelled)) {
        return ERROR_SUCCESS;
    }
    // A concurrent completion may already have claimed this request. Do not
    // return while it might still access the caller's storage. A reentrant
    // cancel from our own completion sink cannot wait for itself.
    let me = std::thread::current().id();
    let mut state = lock_registry();
    while state
        .completing
        .values()
        .any(|&(ptr, who)| ptr == ov as usize && who != me)
    {
        if is_current_terminate_requested() {
            break;
        }
        state = state.wait_finished();
    }
    ERROR_NOT_FOUND
}

// Each outstanding OVERLAPPED owns its whole storage through completion.
// An unaligned handle slot can also overlap just one byte of an event handle
// or status word. Check before reading hEvent and again when publishing,
// since host sampling runs without this lock.
fn lock_for_arm(ov: usize, out: usize) -> Result<RegistryGuard, DWORD> {
    let overlaps = |base: usize, start: usize, len: usize| {
        base != 0
            && start < base.saturating_add(size_of::<OVERLAPPED>())
            && base < start.saturating_add(len)
    };
    let aliases_output = |base| out != 0 && overlaps(base, out, size_of::<HANDLE>());
    if aliases_output(ov) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let conflict = |base| aliases_output(base) || overlaps(base, ov, size_of::<OVERLAPPED>());
    let mut state = lock_registry();
    loop {
        if state.requests.iter().any(|r| r.ov != 0 && conflict(r.ov)) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let Some(&(previous, who)) = state.completing.values().find(|(ptr, _)| conflict(*ptr))
        else {
            return Ok(state);
        };
        // Permit reuse of the same OVERLAPPED on another thread once the
        // previous event and completion packet have both been published.
        if previous != ov || who == std::thread::current().id() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if is_current_terminate_requested() {
            return Err(ERROR_OPERATION_ABORTED);
        }
        state = state.wait_finished();
    }
}

unsafe fn arm(
    scope: Scope,
    read: Sample,
    ov: *mut OVERLAPPED,
    out: *mut HANDLE,
) -> Result<DWORD, DWORD> {
    if ov.is_null() {
        // Keep termination deferred from registration until SyncCleanup
        // has removed our ticket, including the handoff out of the lock.
        let _defer = TerminateDeferGuard::enter();
        let route_gen = ALL_CHANGES.load(Ordering::Acquire);
        let baseline = read(scope)?;
        let (owner, core) = device()?;
        let event = Arc::new(Event::new(true, false, None));
        let result = Arc::new(AtomicU32::new(SYNC_PENDING));
        let ticket = {
            let mut state = lock_registry();
            if !owner.has_open_handles() {
                return Err(err::ERROR_INVALID_HANDLE);
            }
            if state.requests.len() + state.completing.len() >= 4096 {
                return Err(ERROR_OUTOFMEMORY);
            }
            if route_generation_changed(scope, baseline, route_gen) {
                return Ok(ERROR_SUCCESS);
            }
            if state.watcher.is_none() {
                state.watcher = Some(monitor::subscribe(poll)?);
            }
            let ticket = state.next;
            state.next = ticket.wrapping_add(1);
            state.requests.push(Pending {
                ticket,
                scope,
                sample: read,
                baseline,
                route_gen,
                core,
                ov: 0,
                target: Target::Sync {
                    event: Arc::clone(&event),
                    result: Arc::clone(&result),
                },
                tid: crate::teb::thread_id(),
            });
            ticket
        };
        struct SyncCleanup(u64);
        impl Drop for SyncCleanup {
            fn drop(&mut self) {
                let mut state = lock_registry();
                if let Some(pos) = state.requests.iter().position(|r| r.ticket == self.0) {
                    state.requests.swap_remove(pos);
                    if state.requests.is_empty() {
                        state.watcher = None;
                    }
                }
            }
        }
        let _cleanup = SyncCleanup(ticket);
        let code = loop {
            let _ = event.wait_single_fast(None);
            let code = result.load(Ordering::Acquire);
            if code != SYNC_PENDING {
                break code;
            }
            if is_current_terminate_requested() {
                break ERROR_OPERATION_ABORTED;
            }
        };
        drop(_cleanup);
        drop(_defer);
        return match code {
            ERROR_SUCCESS => Ok(ERROR_SUCCESS),
            err_code => Err(err_code),
        };
    }
    let ov_addr = ov as usize;
    let ov_end = ov_addr
        .checked_add(size_of::<OVERLAPPED>())
        .ok_or(err::ERROR_NOACCESS)?;
    if allocation_generation(ov_addr) != allocation_generation(ov_end - 1) {
        return Err(err::ERROR_NOACCESS);
    }
    let ov_parts = OutputBatch::capture([
        (ov_addr, 16),
        (ov_addr + 16, 8),
        (ov_addr + 24, 4),
        (ov_addr + 28, 4),
    ])
    .ok_or(err::ERROR_NOACCESS)?;
    let handle = if out.is_null() {
        None
    } else {
        Some(
            OutputBatch::capture([(out as usize, size_of::<HANDLE>())])
                .ok_or(err::ERROR_NOACCESS)?,
        )
    };
    let raw_event = {
        let _guard = lock_for_arm(ov_addr, out as usize)?;
        let lo = ov_parts.read_count(2).ok_or(err::ERROR_NOACCESS)?;
        let hi = ov_parts.read_count(3).ok_or(err::ERROR_NOACCESS)?;
        (lo as usize) | ((hi as usize) << 32)
    };
    let [header, _, _, _] = ov_parts.into_parts();
    let event_handle = (raw_event & !1) as HANDLE;
    let event = if event_handle.is_null() {
        None
    } else {
        let event = handles::get_as::<Event>(event_handle).ok_or(err::ERROR_INVALID_HANDLE)?;
        handles::event_access(event_handle, handles::EVENT_MODIFY_STATE)?;
        if !handles::get_as::<Event>(event_handle).is_some_and(|cur| Arc::ptr_eq(&cur, &event)) {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        Some(event)
    };
    let route_gen = ALL_CHANGES.load(Ordering::Acquire);
    let baseline = read(scope)?;
    let (owner, core) = device()?;
    let ticket = {
        let mut state = lock_for_arm(ov_addr, out as usize)?;
        if !owner.has_open_handles() {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        if state.requests.len() + state.completing.len() >= 4096 {
            return Err(ERROR_OUTOFMEMORY);
        }
        let mut pending = [0; 16];
        pending[..8].copy_from_slice(&STATUS_PENDING.to_le_bytes());
        let pair = if let Some(handle) = handle {
            Ok(OutputBatch::join([header, handle]).ok_or(ERROR_INVALID_PARAMETER)?)
        } else {
            Err(header)
        };
        if state.watcher.is_none() {
            state.watcher = Some(monitor::subscribe(poll)?);
        }
        let header = match pair {
            Ok(pair) if pair.publish([&pending, &core.handle.to_le_bytes()]) => {
                let [header, _] = pair.into_parts();
                header
            }
            Err(header) if header.publish([&pending]) => header,
            _ => {
                if state.requests.is_empty() {
                    state.watcher = None;
                }
                return Err(err::ERROR_NOACCESS);
            }
        };
        let ticket = state.next;
        state.next = ticket.wrapping_add(1);
        if let Some(event) = &event {
            event.reset();
        }
        core.event.reset();
        state.requests.push(Pending {
            ticket,
            scope,
            sample: read,
            baseline,
            route_gen,
            core,
            ov: ov_addr,
            target: Target::Async {
                status: header.subrange(0, 8).unwrap(),
                event,
                suppress_port: raw_event & 1 != 0,
            },
            tid: crate::teb::thread_id(),
        });
        ticket
    };
    if route_generation_changed(scope, baseline, route_gen) {
        finish(|r| (r.ticket == ticket).then_some(Outcome::Success));
    }
    Ok(ERROR_IO_PENDING)
}

pub(in crate::misc) unsafe fn legacy_route_change(
    out: *mut HANDLE,
    ov: LPVOID,
    subset: bool,
) -> DWORD {
    let scope = if subset { Scope::LegacySubset } else { Scope::LegacyRoutes };
    let status = match security215::check_read(NsiModuleKind::Ipv4, NSI_IP_FORWARD_TABLE) {
        Err(code) => code,
        Ok(()) => {
            let ov = if out.is_null() { std::ptr::null_mut() } else { ov.cast() };
            match arm(scope, sample, ov, out) {
                Err(err::ERROR_NOACCESS) => ERROR_INVALID_PARAMETER,
                Err(code) | Ok(code) => code,
            }
        }
    };
    if status != ERROR_SUCCESS {
        crate::teb::set_last_error(status);
    }
    status
}

pub(super) unsafe fn request(
    module: NsiModuleKind,
    table: usize,
    ov: LPVOID,
    out: *mut HANDLE,
) -> DWORD {
    let Ok(table) = u32::try_from(table) else {
        return ERROR_INVALID_PARAMETER;
    };
    let scope = match (module, table) {
        (NsiModuleKind::Ndis, NSI_NDIS_IFINFO_TABLE) => Scope::Interfaces,
        (NsiModuleKind::Ipv4, NSI_IP_UNICAST_TABLE) => Scope::Addresses4,
        (NsiModuleKind::Ipv6, NSI_IP_UNICAST_TABLE) => Scope::Addresses6,
        (NsiModuleKind::Ipv4, NSI_IP_FORWARD_TABLE) => Scope::Routes4,
        (NsiModuleKind::Ipv6, NSI_IP_FORWARD_TABLE) => Scope::Routes6,
        (NsiModuleKind::Ndis, NSI_NDIS_INDEX_LUID_TABLE) => return ERROR_INVALID_PARAMETER,
        _ => {
            log::warn!("nsi: NsiRequestChangeNotification unsupported {module:?} table {table}");
            return ERROR_NOT_SUPPORTED;
        }
    };
    if let Err(status) = super::security215::check_read(module, table) {
        crate::teb::set_last_error(status);
        return status;
    }
    let status = arm(scope, sample, ov.cast(), out).unwrap_or_else(|e| e);
    if status != ERROR_SUCCESS {
        crate::teb::set_last_error(status);
    }
    status
}

#[cfg(test)]
pub(super) fn route_generations() -> (u64, u64) {
    (
        ALL_CHANGES.load(Ordering::Acquire),
        SUBSET_CHANGES.load(Ordering::Acquire),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::{wait_single_handle, WaitResult};
    use crate::kernel32::file::{
        load_ov_internal, CancelIoEx, CreateIoCompletionPort, GetOverlappedResult,
        GetQueuedCompletionStatus, STATUS_PENDING,
    };
    use crate::kernel32::memory::{
        ResetWriteWatch, VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        MEM_WRITE_WATCH, PAGE_READWRITE,
    };
    use crate::misc::iphlpapi::{
        CancelIPChangeNotify, NotifyAddrChange, NotifyRouteChange, NotifyRouteChangeEx,
    };
    use crate::types::{FALSE, TRUE};
    use std::ptr::null_mut;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    #[test]
    fn shared_device_cancels_only_the_requested_overlapped_and_signals_its_event() {
        unsafe {
            let saved = crate::teb::last_error();
            let mut storage = [0u8; 34];
            storage[0] = 0xaa;
            storage[33] = 0xbb;
            let ov = storage.as_mut_ptr().add(1).cast::<OVERLAPPED>();
            let event = handles::insert(Arc::new(Event::new(true, true, None)));
            std::ptr::addr_of_mut!((*ov).h_event).write_unaligned((event as usize | 1) as HANDLE);
            let mut slot = [0xa5u8; 10];
            let handle_out = slot.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(NotifyAddrChange(handle_out, ov.cast()), ERROR_IO_PENDING);
            assert_eq!(crate::teb::last_error(), ERROR_IO_PENDING);
            let handle = handle_out.read_unaligned();
            assert!(!handle.is_null());
            assert_eq!((slot[0], slot[9]), (0xa5, 0xa5));
            assert_eq!(load_ov_internal(ov), STATUS_PENDING);
            assert!(matches!(
                wait_single_handle(event, Some(Duration::ZERO), false),
                WaitResult::Timeout
            ));
            let mut ov2: OVERLAPPED = std::mem::zeroed();
            let mut handle2 = null_mut();
            assert_eq!(
                NsiRequestChangeNotification(
                    0,
                    &NPI_MS_NDIS_MODULEID,
                    NSI_NDIS_IFINFO_TABLE,
                    std::ptr::addr_of_mut!(ov2).cast(),
                    &mut handle2
                ),
                ERROR_IO_PENDING
            );
            assert_eq!(handle, handle2);
            let mut bytes = 0xdeadbeefu32;
            assert_eq!(GetOverlappedResult(handle, ov, &mut bytes, FALSE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_IO_INCOMPLETE);
            assert_eq!(CancelIPChangeNotify(ov.cast()), TRUE);
            assert_eq!(load_ov_internal(ov), STATUS_CANCELLED);
            assert!(matches!(
                wait_single_handle(event, Some(Duration::ZERO), false),
                WaitResult::Object(0)
            ));
            assert_eq!(GetOverlappedResult(handle, ov, &mut bytes, TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), 995); // ERROR_OPERATION_ABORTED
            assert_eq!(bytes, 0);
            assert_eq!((storage[0], storage[33]), (0xaa, 0xbb));
            assert_eq!(CancelIPChangeNotify(ov.cast()), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NOT_FOUND);
            assert_eq!(load_ov_internal(&mut ov2), STATUS_PENDING);
            assert_eq!(cancel_io(handle, &mut ov2, true), Some(true));
            assert_eq!(load_ov_internal(&mut ov2), STATUS_CANCELLED);
            assert!(handles::close(event));
            crate::teb::set_last_error(saved);
        }
    }

    #[test]
    fn arm_rejects_partial_aliases_without_corrupting_the_pending_status_or_event() {
        unsafe {
            const N: usize = size_of::<OVERLAPPED>();
            let mut bytes = [0u8; 2 * N + size_of::<HANDLE>() + 2];
            let start = bytes.as_mut_ptr().add(1);
            let first = start.cast::<OVERLAPPED>();
            let overlap = start.add(N - 1).cast();
            let adjacent = start.add(N).cast();
            let slot = start.add(2 * N).cast();
            let invalid = Err(ERROR_INVALID_PARAMETER);
            let pending = Ok(ERROR_IO_PENDING);
            assert_eq!(
                arm(Scope::Routes6, |_| Ok(1), first, start.add(N - 1).cast()),
                invalid
            );
            assert!(bytes.iter().all(|&b| b == 0));
            assert_eq!(arm(Scope::Routes6, |_| Ok(1), first, slot), pending);
            let saved = bytes;
            assert_eq!(arm(Scope::Routes6, |_| Ok(1), overlap, slot), invalid);
            assert_eq!(
                arm(Scope::Routes6, |_| Ok(1), adjacent, start.add(1).cast()),
                invalid
            );
            assert_eq!(bytes, saved);
            assert_eq!(arm(Scope::Routes6, |_| Ok(1), adjacent, slot), pending);
            assert_eq!(cancel(first.cast()), ERROR_SUCCESS);
            assert_eq!(load_ov_internal(adjacent), STATUS_PENDING);
            assert_eq!(cancel(adjacent.cast()), ERROR_SUCCESS);
            assert_eq!((bytes[0], bytes[bytes.len() - 1]), (0, 0));
        }
    }

    #[test]
    fn no_reentrant_rearm_while_the_old_ticket_is_completing() {
        unsafe {
            let mut storage: OVERLAPPED = std::mem::zeroed();
            storage.internal = 0xabcdef;
            let ov = std::ptr::addr_of_mut!(storage);
            let mut out = 0xfeedusize as HANDLE;
            let ticket = {
                let mut state = REGISTRY.lock().unwrap();
                let ticket = state.next;
                state.next = ticket.wrapping_add(1);
                state
                    .completing
                    .insert(ticket, (ov as usize, std::thread::current().id()));
                ticket
            };
            let status = arm(Scope::Addresses6, |_| Ok(1), ov, &mut out);
            REGISTRY.lock().unwrap().completing.remove(&ticket);
            FINISHED.notify_all();
            assert_eq!(status, Err(ERROR_INVALID_PARAMETER));
            assert_eq!(storage.internal, 0xabcdef);
            assert_eq!(out as usize, 0xfeed);
        }
    }

    #[test]
    fn cancelled_tickets_cannot_complete_a_later_use_of_the_same_address() {
        static CHANGE: AtomicUsize = AtomicUsize::new(0);
        fn current(_: Scope) -> Result<u64, u32> {
            Ok(CHANGE.load(Ordering::Acquire) as u64)
        }

        unsafe {
            let mut storage: OVERLAPPED = std::mem::zeroed();
            let ov = std::ptr::addr_of_mut!(storage);
            let mut handle = null_mut();
            assert_eq!(
                arm(Scope::Addresses6, current, ov, &mut handle),
                Ok(ERROR_IO_PENDING)
            );
            assert_eq!(
                arm(Scope::Addresses6, current, ov, &mut handle),
                Err(ERROR_INVALID_PARAMETER)
            );
            let ticket = REGISTRY
                .lock()
                .unwrap()
                .requests
                .iter()
                .find(|r| r.ov == ov as usize)
                .unwrap()
                .ticket;
            assert_eq!(cancel(ov.cast()), ERROR_SUCCESS);
            assert_eq!(
                arm(Scope::Addresses6, current, ov, &mut handle),
                Ok(ERROR_IO_PENDING)
            );
            assert!(!finish(|r| (r.ticket == ticket).then_some(Outcome::Success)));
            poll();
            assert_eq!(load_ov_internal(ov), STATUS_PENDING);
            CHANGE.fetch_add(1, Ordering::Release);
            poll();
            let mut bytes = u32::MAX;
            assert_eq!(GetOverlappedResult(handle, ov, &mut bytes, TRUE), TRUE);
            assert_eq!(bytes, 0);
            assert_eq!(load_ov_internal(ov), STATUS_SUCCESS);
            assert_eq!(cancel(ov.cast()), ERROR_NOT_FOUND);
        }
    }

    #[test]
    fn synchronous_watches_wait_for_change_and_setup_errors_leave_output_untouched() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn change(_: Scope) -> Result<u64, u32> {
            Ok(CALLS.fetch_add(1, Ordering::AcqRel) as u64)
        }

        unsafe {
            let mut storage: OVERLAPPED = std::mem::zeroed();
            storage.internal = 0xabcdef;
            let mut handle = 0xdeadbeefusize as HANDLE;
            assert_eq!(
                arm(
                    Scope::Routes6,
                    |_| Err(err::ERROR_ACCESS_DENIED),
                    &mut storage,
                    &mut handle
                ),
                Err(err::ERROR_ACCESS_DENIED)
            );
            assert_eq!(handle as usize, 0xdeadbeef);
            assert_eq!(storage.internal, 0xabcdef);
            assert_eq!(
                request(
                    NsiModuleKind::Ndis,
                    NSI_NDIS_INDEX_LUID_TABLE as usize,
                    null_mut(),
                    &mut handle
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                request(NsiModuleKind::Ipv4, 0x1_0000_000a, null_mut(), &mut handle),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                request(NsiModuleKind::Tcp, 0, null_mut(), &mut handle),
                ERROR_NOT_SUPPORTED
            );
        }
        let (tx, rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let status = unsafe { arm(Scope::Routes4, change, null_mut(), null_mut()) };
            tx.send(status).unwrap();
        });
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(10)).unwrap(),
            Ok(ERROR_SUCCESS)
        );
        worker.join().unwrap();
        assert!(CALLS.load(Ordering::Acquire) >= 2);
    }

    #[test]
    fn object_security_dacl_denies_and_restores_change_notification_requests() {
        use super::super::security215::{
            NsiObjectSecurityParams, NsiSetObjectSecurity, ResetObjectSecurityGuard,
        };
        use crate::advapi32::ConvertStringSecurityDescriptorToSecurityDescriptorW;
        use crate::kernel32::memory::LocalFree;
        use crate::strings::to_wide_z;

        let _guard = ResetObjectSecurityGuard::new(NsiModuleKind::Ipv4, NSI_IP_UNICAST_TABLE);
        let saved_err = crate::teb::last_error();

        let apply_sddl = |sddl: &str| unsafe {
            let _admin = crate::advapi32::test_admin_token();
            let wide = to_wide_z(sddl);
            let mut sd: LPVOID = null_mut();
            let mut sd_len: DWORD = 0;
            assert_eq!(
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide.as_ptr(),
                    1,
                    &mut sd,
                    &mut sd_len,
                ),
                TRUE
            );
            let mut params = NsiObjectSecurityParams {
                module_handle: 0,
                _pad0: 0,
                module_id: &NPI_MS_IPV4_MODULEID,
                object_index: NSI_IP_UNICAST_TABLE,
                _pad1: 0,
                security_information: 4, // DACL_SECURITY_INFORMATION
                _pad2: 0,
                security_descriptor: sd,
                security_descriptor_length: sd_len,
                _pad3: 0,
            };
            assert_eq!(NsiSetObjectSecurity(&mut params), ERROR_SUCCESS);
            assert!(LocalFree(sd).is_null());
        };

        apply_sddl("D:(A;;0xF003F;;;BA)");

        unsafe {
            let mut ov: OVERLAPPED = std::mem::zeroed();
            ov.internal = 0x11223344;
            let mut handle = 0xfeedfaceusize as HANDLE;
            assert_eq!(
                NsiRequestChangeNotification(
                    0,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_UNICAST_TABLE,
                    std::ptr::addr_of_mut!(ov).cast(),
                    &mut handle,
                ),
                err::ERROR_ACCESS_DENIED
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(ov.internal, 0x11223344);
            assert_eq!(handle as usize, 0xfeedface);

            apply_sddl("D:(A;;0xF003F;;;BA)(A;;0x20019;;;WD)");

            let mut ov2: OVERLAPPED = std::mem::zeroed();
            let mut handle2 = null_mut();
            assert_eq!(
                NsiRequestChangeNotification(
                    0,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_UNICAST_TABLE,
                    std::ptr::addr_of_mut!(ov2).cast(),
                    &mut handle2,
                ),
                ERROR_IO_PENDING
            );
            assert!(!handle2.is_null());
            assert_eq!(
                NsiCancelChangeNotification(std::ptr::addr_of_mut!(ov2).cast()),
                ERROR_SUCCESS
            );
            crate::teb::set_last_error(saved_err);
        }
    }

    #[test]
    fn original_event_grants_and_identity_are_enforced_through_completion() {
        struct CloseGuard(Vec<HANDLE>);
        impl Drop for CloseGuard {
            fn drop(&mut self) {
                for h in self.0.drain(..).rev() {
                    if !h.is_null() {
                        let _ = handles::close(h);
                    }
                }
            }
        }

        let saved_err = crate::teb::last_error();
        unsafe {
            let first = Arc::new(Event::new(true, true, None));
            let second = Arc::new(Event::new(true, false, None));
            let ro_ev = handles::insert_with_flags(
                first.clone(),
                handles::event_flags(handles::EVENT_SYNCHRONIZE),
            );
            let mut cleanup = CloseGuard(vec![ro_ev]);

            let mut ov: OVERLAPPED = std::mem::zeroed();
            ov.internal = 0x1357_2468;
            ov.h_event = ro_ev;
            let mut out = 0xfeed_beefusize as HANDLE;
            assert_eq!(
                NsiRequestChangeNotification(
                    0,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_FORWARD_TABLE,
                    std::ptr::addr_of_mut!(ov).cast(),
                    &mut out,
                ),
                err::ERROR_ACCESS_DENIED
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(ov.internal, 0x1357_2468);
            assert_eq!(out as usize, 0xfeed_beef);
            assert!(first.diag_state().0);

            ov.h_event = (ro_ev as usize | 1) as HANDLE;
            assert_eq!(
                NotifyRouteChangeEx(&mut out, std::ptr::addr_of_mut!(ov).cast(), FALSE),
                err::ERROR_ACCESS_DENIED
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(ov.internal, 0x1357_2468);
            assert_eq!(out as usize, 0xfeed_beef);
            assert!(first.diag_state().0);

            // Bind an IOCP to a dedicated shared device instance and close it on drop.
            let (_, core) = device().unwrap();
            let dev = core.handle as HANDLE;
            cleanup.0.push(dev);
            let key = 0x1122_3344_5566_7788usize;
            let port = CreateIoCompletionPort(dev, null_mut(), key, 0);
            assert!(!port.is_null());
            cleanup.0.push(port);

            let h1 = handles::insert(first.clone());
            let h2 = handles::insert(second.clone());
            cleanup.0.push(h2);

            // Original event with | 1 suppresses IOCP even if closed and overwritten without | 1.
            ov = std::mem::zeroed();
            ov.h_event = (h1 as usize | 1) as HANDLE;
            let mut h_out = null_mut();
            assert_eq!(
                NotifyRouteChangeEx(&mut h_out, std::ptr::addr_of_mut!(ov).cast(), FALSE),
                ERROR_IO_PENDING
            );
            assert_eq!(h_out, dev);
            assert!(!first.diag_state().0);
            assert!(handles::close(h1));
            ov.h_event = h2;

            route_changed(false);
            assert_eq!(load_ov_internal(&mut ov), STATUS_SUCCESS);
            assert!(first.diag_state().0);
            assert!(!second.diag_state().0);
            let (mut bytes, mut got_key, mut pkt) = (u32::MAX, 0usize, null_mut());
            assert_eq!(
                GetQueuedCompletionStatus(port, &mut bytes, &mut got_key, &mut pkt, 0),
                FALSE
            );
            assert!(pkt.is_null());

            // Original event without | 1 still delivers IOCP even if overwritten with | 1.
            let h1b = handles::insert(first.clone());
            ov = std::mem::zeroed();
            ov.h_event = h1b;
            assert_eq!(
                NotifyRouteChangeEx(&mut h_out, std::ptr::addr_of_mut!(ov).cast(), TRUE),
                ERROR_IO_PENDING
            );
            assert!(!first.diag_state().0);
            assert!(handles::close(h1b));
            ov.h_event = (h2 as usize | 1) as HANDLE;

            assert_eq!(CancelIPChangeNotify(std::ptr::addr_of_mut!(ov).cast()), TRUE);
            assert_eq!(load_ov_internal(&mut ov), STATUS_CANCELLED);
            assert!(first.diag_state().0);
            assert!(!second.diag_state().0);
            assert_eq!(
                GetQueuedCompletionStatus(port, &mut bytes, &mut got_key, &mut pkt, 100),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_OPERATION_ABORTED);
            assert_eq!((bytes, got_key, pkt), (0, key, std::ptr::addr_of_mut!(ov)));

            drop(cleanup);
            crate::teb::set_last_error(saved_err);
        }
    }

    #[test]
    fn overlapped_storage_replacement_never_corrupts_replacement_memory() {
        static REPLACE_TARGET: AtomicUsize = AtomicUsize::new(0);
        fn replace_mid_arm(_: Scope) -> Result<u64, DWORD> {
            let addr = REPLACE_TARGET.swap(0, Ordering::AcqRel);
            if addr != 0 {
                unsafe {
                    assert_ne!(VirtualFree(addr as LPVOID, 0, MEM_RELEASE), 0);
                    let next = VirtualAlloc(
                        addr as LPVOID,
                        0x4000,
                        MEM_COMMIT | MEM_RESERVE,
                        PAGE_READWRITE,
                    );
                    assert_eq!(next as usize, addr);
                    std::ptr::write_bytes(next.cast::<u8>(), 0x77, size_of::<OVERLAPPED>());
                }
            }
            Ok(1)
        }

        let saved_err = crate::teb::last_error();
        unsafe {
            // 1. Live MEM_WRITE_WATCH OVERLAPPED survives ResetWriteWatch cleanly.
            let buf = VirtualAlloc(
                null_mut(),
                0x4000,
                MEM_COMMIT | MEM_RESERVE | MEM_WRITE_WATCH,
                PAGE_READWRITE,
            );
            assert!(!buf.is_null());
            let ev_obj = Arc::new(Event::new(true, true, None));
            let ev_h = handles::insert(ev_obj.clone());
            let ov = buf.cast::<OVERLAPPED>();
            // Native test threads do not run the guest write-fault handler.
            let mut initial = [0u8; size_of::<OVERLAPPED>()];
            initial[offset_of!(OVERLAPPED, h_event)..].copy_from_slice(&(ev_h as usize).to_le_bytes());
            crate::kernel32::memory::write_guest_io_bytes(buf.cast(), &initial).unwrap();
            assert_eq!(ResetWriteWatch(buf, 0x4000), 0);
            let mut dev = null_mut();
            assert_eq!(
                NotifyRouteChangeEx(&mut dev, ov.cast(), FALSE),
                ERROR_IO_PENDING
            );
            assert!(!ev_obj.diag_state().0);
            assert_eq!(ResetWriteWatch(buf, 0x4000), 0);
            route_changed(false);
            assert_eq!(load_ov_internal(ov), STATUS_SUCCESS);
            assert!(ev_obj.diag_state().0);

            // 2. Post-arm VirtualFree + same-address VirtualAlloc before completion.
            crate::kernel32::memory::write_guest_io_bytes(buf.cast(), &initial).unwrap();
            assert_eq!(
                NotifyRouteChangeEx(&mut dev, ov.cast(), FALSE),
                ERROR_IO_PENDING
            );
            assert!(!ev_obj.diag_state().0);
            assert_ne!(VirtualFree(buf, 0, MEM_RELEASE), 0);
            let rep = VirtualAlloc(buf, 0x4000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert_eq!(rep, buf);
            std::ptr::write_bytes(rep.cast::<u8>(), 0x55, size_of::<OVERLAPPED>());

            route_changed(false);
            let observed = std::slice::from_raw_parts(rep.cast::<u8>(), size_of::<OVERLAPPED>());
            assert_eq!(observed, &[0x55u8; size_of::<OVERLAPPED>()]);
            assert!(!ev_obj.diag_state().0);

            // 3. Post-arm replacement before explicit cancel retires without touching replacement.
            let ov_rep = rep.cast::<OVERLAPPED>();
            ov_rep.write_unaligned(std::mem::zeroed());
            std::ptr::addr_of_mut!((*ov_rep).h_event).write_unaligned(ev_h);
            assert_eq!(
                NotifyRouteChangeEx(&mut dev, ov_rep.cast(), FALSE),
                ERROR_IO_PENDING
            );
            assert_ne!(VirtualFree(rep, 0, MEM_RELEASE), 0);
            let rep2 = VirtualAlloc(rep, 0x4000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert_eq!(rep2, rep);
            std::ptr::write_bytes(rep2.cast::<u8>(), 0x66, size_of::<OVERLAPPED>());
            assert_eq!(cancel(rep2), ERROR_SUCCESS);
            let observed2 = std::slice::from_raw_parts(rep2.cast::<u8>(), size_of::<OVERLAPPED>());
            assert_eq!(observed2, &[0x66u8; size_of::<OVERLAPPED>()]);
            assert!(!ev_obj.diag_state().0);

            // 4. Mid-arm replacement during host sampling rejects without touching replacement or event.
            ev_obj.set();
            let ov_mid = rep2.cast::<OVERLAPPED>();
            ov_mid.write_unaligned(std::mem::zeroed());
            std::ptr::addr_of_mut!((*ov_mid).h_event).write_unaligned(ev_h);
            let mut out_slot = 0x1234_5678usize as HANDLE;
            REPLACE_TARGET.store(rep2 as usize, Ordering::Release);
            assert_eq!(
                arm(Scope::Routes6, replace_mid_arm, ov_mid, &mut out_slot),
                Err(err::ERROR_NOACCESS)
            );
            let observed3 = std::slice::from_raw_parts(rep2.cast::<u8>(), size_of::<OVERLAPPED>());
            assert_eq!(observed3, &[0x77u8; size_of::<OVERLAPPED>()]);
            assert_eq!(out_slot as usize, 0x1234_5678);
            assert!(ev_obj.diag_state().0);
            assert_ne!(VirtualFree(rep2, 0, MEM_RELEASE), 0);

            // 5. Heap-backed OVERLAPPED retired via HeapFree never signals or faults on completion.
            let heap_ov = crate::heap::alloc(size_of::<OVERLAPPED>(), true).cast::<OVERLAPPED>();
            assert!(!heap_ov.is_null());
            std::ptr::addr_of_mut!((*heap_ov).h_event).write_unaligned(ev_h);
            assert_eq!(
                NotifyRouteChangeEx(&mut dev, heap_ov.cast(), FALSE),
                ERROR_IO_PENDING
            );
            assert!(!ev_obj.diag_state().0);
            assert!(crate::heap::free(heap_ov.cast()));
            route_changed(false);
            assert!(!ev_obj.diag_state().0);

            // 6. NotifyRouteChangeEx maps ERROR_NOACCESS to ERROR_INVALID_PARAMETER and sets LastError.
            crate::teb::set_last_error(0);
            assert_eq!(
                NotifyRouteChangeEx(&mut dev, 0x1000usize as LPVOID, FALSE),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);

            assert!(handles::close(ev_h));
            crate::teb::set_last_error(saved_err);
        }
    }

    #[test]
    fn synchronous_watches_support_cancel_io_ex_close_and_termination() {
        let wait_until_sync_armed = || {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !lock_registry().requests.iter().any(|r| r.ov == 0) {
                assert!(Instant::now() < deadline, "synchronous watch did not arm");
                std::thread::yield_now();
            }
        };

        let saved_err = crate::teb::last_error();
        unsafe {
            // 1. CancelIoEx(dev, NULL) cancels a blocked synchronous watch, while
            //    CancelIPChangeNotify(NULL) and CancelIoEx(dev, &other_ov) leave it waiting.
            let (_, core) = device().unwrap();
            let dev = core.handle as HANDLE;
            let mut other_ov: OVERLAPPED = std::mem::zeroed();
            let mut other_h = null_mut();
            assert_eq!(
                NotifyRouteChangeEx(&mut other_h, std::ptr::addr_of_mut!(other_ov).cast(), TRUE),
                ERROR_IO_PENDING
            );
            assert_eq!(other_h, dev);

            let (tx, rx) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                crate::teb::set_last_error(0);
                let rc = NotifyRouteChangeEx(null_mut(), null_mut(), TRUE);
                tx.send((rc, crate::teb::last_error())).unwrap();
            });
            wait_until_sync_armed();

            assert_eq!(CancelIPChangeNotify(null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_NOT_FOUND);
            assert_eq!(CancelIoEx(dev, &mut other_ov), TRUE);
            assert_eq!(load_ov_internal(&mut other_ov), STATUS_CANCELLED);
            assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());

            assert_eq!(CancelIoEx(dev, null_mut()), TRUE);
            assert_eq!(
                rx.recv_timeout(Duration::from_secs(5)).unwrap(),
                (ERROR_OPERATION_ABORTED, ERROR_OPERATION_ABORTED)
            );
            worker.join().unwrap();
            {
                let state = lock_registry();
                assert!(state.requests.is_empty());
                assert!(state.watcher.is_none());
            }

            // 2. Closing the shared device cancels a blocked synchronous watch cleanly.
            let (tx2, rx2) = mpsc::channel();
            let worker2 = std::thread::spawn(move || {
                crate::teb::set_last_error(0);
                let rc = NsiRequestChangeNotification(
                    0,
                    &NPI_MS_IPV6_MODULEID,
                    NSI_IP_UNICAST_TABLE,
                    null_mut(),
                    null_mut(),
                );
                tx2.send((rc, crate::teb::last_error())).unwrap();
            });
            wait_until_sync_armed();

            assert!(handles::close(dev));
            assert_eq!(
                rx2.recv_timeout(Duration::from_secs(5)).unwrap(),
                (ERROR_OPERATION_ABORTED, ERROR_OPERATION_ABORTED)
            );
            worker2.join().unwrap();
            let (_, reopened) = device().unwrap();
            assert_ne!(reopened.handle, dev as usize);

            // 3. TerminateThread interrupts a blocked synchronous watch and cleans up registry state.
            let obj = crate::thread::spawn(
                Box::new(|| NotifyRouteChangeEx(null_mut(), null_mut(), TRUE)),
                64 * 1024,
                false,
                false,
            )
            .expect("spawn sync waiter thread");
            let h_thread = handles::insert(obj);
            wait_until_sync_armed();

            assert_eq!(crate::kernel32::threads::TerminateThread(h_thread, 0x4242), TRUE);
            assert!(matches!(
                wait_single_handle(h_thread, Some(Duration::from_secs(5)), false),
                WaitResult::Object(0)
            ));
            assert!(handles::close(h_thread));
            {
                let state = lock_registry();
                assert!(state.requests.is_empty());
                assert!(state.watcher.is_none());
            }

            crate::teb::set_last_error(saved_err);
        }
    }

    #[test]
    fn restricted_vs_all_route_notification_generations_filter_legacy_and_nsi_watches() {
        let saved_err = crate::teb::last_error();
        unsafe {
            let (all0, sub0) = route_generations();
            let ev_all = handles::insert(Arc::new(Event::new(true, true, None)));
            let ev_sub = handles::insert(Arc::new(Event::new(true, true, None)));
            let ev_nsi = handles::insert(Arc::new(Event::new(true, true, None)));

            let mut ov_all: OVERLAPPED = std::mem::zeroed();
            let mut ov_sub: OVERLAPPED = std::mem::zeroed();
            let mut ov_nsi: OVERLAPPED = std::mem::zeroed();
            ov_all.h_event = ev_all;
            ov_sub.h_event = ev_sub;
            ov_nsi.h_event = ev_nsi;
            let (mut h_all, mut h_sub, mut h_nsi) = (null_mut(), null_mut(), null_mut());

            assert_eq!(
                NotifyRouteChangeEx(&mut h_all, std::ptr::addr_of_mut!(ov_all).cast(), FALSE),
                ERROR_IO_PENDING
            );
            assert_eq!(
                NotifyRouteChangeEx(&mut h_sub, std::ptr::addr_of_mut!(ov_sub).cast(), TRUE),
                ERROR_IO_PENDING
            );
            assert_eq!(
                NotifyRouteChange(&mut h_nsi, std::ptr::addr_of_mut!(ov_nsi).cast()),
                ERROR_IO_PENDING
            );

            // Restricted multihop route change advances ONLY `all`, waking `all` and `Routes4`,
            // while leaving `subset` pending even after a poll pass.
            super::super::change137::notify_ipv4_route_restricted(
                1,
                [198, 51, 100, 0],
                24,
                [198, 51, 100, 1],
                super::super::change137::NSI_ADD_INSTANCE,
            );
            assert_eq!(route_generations(), (all0 + 1, sub0));

            let mut bytes = u32::MAX;
            assert!(matches!(
                wait_single_handle(ev_all, Some(Duration::ZERO), false),
                WaitResult::Object(0)
            ));
            assert_eq!(GetOverlappedResult(h_all, &mut ov_all, &mut bytes, FALSE), TRUE);
            assert_eq!((bytes, load_ov_internal(&mut ov_all)), (0, STATUS_SUCCESS));

            bytes = u32::MAX;
            assert!(matches!(
                wait_single_handle(ev_nsi, Some(Duration::ZERO), false),
                WaitResult::Object(0)
            ));
            assert_eq!(GetOverlappedResult(h_nsi, &mut ov_nsi, &mut bytes, FALSE), TRUE);
            assert_eq!((bytes, load_ov_internal(&mut ov_nsi)), (0, STATUS_SUCCESS));

            poll();
            assert!(matches!(
                wait_single_handle(ev_sub, Some(Duration::ZERO), false),
                WaitResult::Timeout
            ));
            assert_eq!(load_ov_internal(&mut ov_sub), STATUS_PENDING);
            assert_eq!(GetOverlappedResult(h_sub, &mut ov_sub, &mut bytes, FALSE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_IO_INCOMPLETE);

            // Unrestricted route change advances BOTH generations and completes `subset` too.
            ov_all = std::mem::zeroed();
            ov_all.h_event = ev_all;
            ov_nsi = std::mem::zeroed();
            ov_nsi.h_event = ev_nsi;
            assert_eq!(
                NotifyRouteChangeEx(&mut h_all, std::ptr::addr_of_mut!(ov_all).cast(), FALSE),
                ERROR_IO_PENDING
            );
            assert_eq!(
                NotifyRouteChange(&mut h_nsi, std::ptr::addr_of_mut!(ov_nsi).cast()),
                ERROR_IO_PENDING
            );

            super::super::change137::notify_ipv4_route(
                1,
                [198, 51, 100, 0],
                24,
                [0; 4],
                super::super::change137::NSI_DELETE_INSTANCE,
            );
            assert_eq!(route_generations(), (all0 + 2, sub0 + 1));

            for (ev, h, ov) in [
                (ev_all, h_all, &mut ov_all),
                (ev_sub, h_sub, &mut ov_sub),
                (ev_nsi, h_nsi, &mut ov_nsi),
            ] {
                bytes = u32::MAX;
                assert!(matches!(
                    wait_single_handle(ev, Some(Duration::ZERO), false),
                    WaitResult::Object(0)
                ));
                assert_eq!(GetOverlappedResult(h, ov, &mut bytes, FALSE), TRUE);
                assert_eq!((bytes, load_ov_internal(ov)), (0, STATUS_SUCCESS));
            }

            // Synchronous subset watch ignores restricted mutations and wakes on unrestricted ones.
            let (tx, rx) = mpsc::channel();
            let sync_worker = std::thread::spawn(move || {
                let rc = NotifyRouteChangeEx(null_mut(), null_mut(), TRUE);
                tx.send(rc).unwrap();
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            while !lock_registry().requests.iter().any(|r| r.ov == 0) {
                assert!(Instant::now() < deadline, "synchronous subset watch did not arm");
                std::thread::yield_now();
            }
            super::super::change137::notify_ipv4_route_restricted(
                1,
                [203, 0, 113, 0],
                24,
                [203, 0, 113, 1],
                super::super::change137::NSI_ADD_INSTANCE,
            );
            assert_eq!(route_generations(), (all0 + 3, sub0 + 1));
            assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());

            super::super::change137::notify_ipv4_route(
                1,
                [203, 0, 113, 0],
                24,
                [0; 4],
                super::super::change137::NSI_ADD_INSTANCE,
            );
            assert_eq!(route_generations(), (all0 + 4, sub0 + 2));
            assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), ERROR_SUCCESS);
            sync_worker.join().unwrap();

            assert!(handles::close(ev_all));
            assert!(handles::close(ev_sub));
            assert!(handles::close(ev_nsi));
            crate::teb::set_last_error(saved_err);
        }
    }
}
