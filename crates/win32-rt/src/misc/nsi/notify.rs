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
    complete_overlapped_binding, external_io_event, lookup_io_completion_binding,
    prepare_overlapped_pending, register_external_cancel_hook, unregister_external_io_handle,
    win32_to_ntstatus, IoCompletionBinding, OVERLAPPED, STATUS_CANCELLED, STATUS_SUCCESS,
};
use crate::kernel32::memory::inaccessible;
use crate::misc::ws2_32::reserve_io_handle;
use crate::types::err;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard, OnceLock};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Scope {
    Interfaces,
    Addresses4,
    Addresses6,
    Routes4,
    Routes6,
}

fn sample(scope: Scope) -> Result<u64, DWORD> {
    let (table, family) = match scope {
        Scope::Interfaces => (ChangeTable::Interfaces, 0),
        Scope::Addresses4 => (ChangeTable::Unicast, 2),
        Scope::Addresses6 => (ChangeTable::Unicast, 23),
        Scope::Routes4 => return route_fingerprint(2),
        Scope::Routes6 => return route_fingerprint(23),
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
                finish(|r| (r.core.handle == core.handle).then_some(STATUS_CANCELLED));
                unregister_external_io_handle(core.handle as HANDLE);
            }
        }
    }
}

// NsiRequestChangeNotification returns a borrowed reference to the same
// async device to each caller. Reopen if a guest explicitly closed it.
fn device() -> Result<(Arc<Device>, Arc<Core>), DWORD> {
    static CURRENT: Mutex<usize> = Mutex::new(0);
    let mut current = CURRENT.lock().unwrap();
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

struct Pending {
    ticket: u64,
    scope: Scope,
    sample: Sample,
    baseline: u64,
    core: Arc<Core>,
    ov: usize,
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

fn finish(select: impl Fn(&Pending) -> Option<usize>) -> bool {
    let mut claimed = Vec::new();
    {
        let mut state = REGISTRY.lock().unwrap();
        let mut i = 0;
        while i < state.requests.len() {
            if let Some(status) = select(&state.requests[i]) {
                let request = state.requests.swap_remove(i);
                state
                    .completing
                    .insert(request.ticket, (request.ov, std::thread::current().id()));
                claimed.push((request, status));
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
    for (request, status) in claimed {
        // As for any OVERLAPPED request, the guest must retain writable storage
        // through completion. Capture the binding before publishing Internal.
        unsafe {
            complete_overlapped_binding(
                Some(&request.core.binding),
                request.ov as *mut OVERLAPPED,
                status,
                0,
                false,
            );
        }
        REGISTRY.lock().unwrap().completing.remove(&request.ticket);
        FINISHED.notify_all();
    }
    true
}

fn poll() {
    let pending: Vec<_> = REGISTRY
        .lock()
        .unwrap()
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
        let status = match value {
            Ok(next) if next == baseline => continue,
            Ok(_) => STATUS_SUCCESS,
            Err(e) => win32_to_ntstatus(e),
        };
        ready.insert(ticket, status);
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
            ov.is_null() || r.ov == ov as usize
        } else {
            r.tid == tid
        };
        (r.core.handle == core.handle && matches).then_some(STATUS_CANCELLED)
    }))
}

pub(super) fn cancel(ov: LPVOID) -> DWORD {
    if ov.is_null() {
        return ERROR_NOT_FOUND;
    }
    if finish(|r| (r.ov == ov as usize).then_some(STATUS_CANCELLED)) {
        return ERROR_SUCCESS;
    }
    // A concurrent completion may already have claimed this request. Do not
    // return while it might still access the caller's storage. A reentrant
    // cancel from our own completion sink cannot wait for itself.
    let me = std::thread::current().id();
    let mut state = REGISTRY.lock().unwrap();
    while state
        .completing
        .values()
        .any(|&(ptr, who)| ptr == ov as usize && who != me)
    {
        state = FINISHED.wait(state).unwrap();
    }
    ERROR_NOT_FOUND
}

// Each outstanding OVERLAPPED owns its whole storage through completion.
// An unaligned handle slot can also overlap just one byte of an event handle
// or status word. Check before reading hEvent and again when publishing,
// since host sampling runs without this lock.
fn lock_for_arm(ov: usize, out: usize) -> Result<MutexGuard<'static, Registry>, DWORD> {
    let overlaps = |base: usize, start: usize, len: usize| {
        start < base.saturating_add(size_of::<OVERLAPPED>()) && base < start.saturating_add(len)
    };
    let aliases_output = |base| out != 0 && overlaps(base, out, size_of::<HANDLE>());
    if aliases_output(ov) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let conflict = |base| aliases_output(base) || overlaps(base, ov, size_of::<OVERLAPPED>());
    let mut state = REGISTRY.lock().unwrap();
    loop {
        if state.requests.iter().any(|r| conflict(r.ov)) {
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
        state = FINISHED.wait(state).unwrap();
    }
}

unsafe fn arm(
    scope: Scope,
    read: Sample,
    ov: *mut OVERLAPPED,
    out: *mut HANDLE,
) -> Result<DWORD, DWORD> {
    if ov.is_null() {
        let baseline = read(scope)?;
        let (tx, rx) = mpsc::sync_channel(1);
        let _watch = monitor::subscribe(move || {
            let result = match read(scope) {
                Ok(next) if next == baseline => return,
                Ok(_) => ERROR_SUCCESS,
                Err(e) => e,
            };
            let _ = tx.try_send(result);
        })?;
        return rx.recv().map_err(|_| ERROR_NOT_SUPPORTED);
    }
    if inaccessible(ov as usize, size_of::<OVERLAPPED>(), true).is_some()
        || (!out.is_null() && inaccessible(out as usize, size_of::<HANDLE>(), true).is_some())
    {
        return Err(err::ERROR_NOACCESS);
    }
    let event = {
        let _guard = lock_for_arm(ov as usize, out as usize)?;
        std::ptr::addr_of!((*ov).h_event).read_unaligned() as usize & !1
    };
    if event != 0 && handles::get_as::<Event>(event as HANDLE).is_none() {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    let baseline = read(scope)?;
    let (owner, core) = device()?;
    let mut state = lock_for_arm(ov as usize, out as usize)?;
    if !owner.has_open_handles() {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    if state.watcher.is_none() {
        state.watcher = Some(monitor::subscribe(poll)?);
    }
    let ticket = state.next;
    state.next = ticket.wrapping_add(1);
    prepare_overlapped_pending(ov);
    core.event.reset();
    if !out.is_null() {
        out.write_unaligned(core.handle as HANDLE);
    }
    state.requests.push(Pending {
        ticket,
        scope,
        sample: read,
        baseline,
        core,
        ov: ov as usize,
        tid: crate::teb::thread_id(),
    });
    Ok(ERROR_IO_PENDING)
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
mod tests {
    use super::*;
    use crate::handles::{wait_single_handle, WaitResult};
    use crate::kernel32::file::{load_ov_internal, GetOverlappedResult, STATUS_PENDING};
    use crate::misc::iphlpapi::{CancelIPChangeNotify, NotifyAddrChange};
    use crate::types::{FALSE, TRUE};
    use std::ptr::null_mut;
    use std::time::Duration;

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
            assert!(!finish(|r| (r.ticket == ticket).then_some(STATUS_SUCCESS)));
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
}
