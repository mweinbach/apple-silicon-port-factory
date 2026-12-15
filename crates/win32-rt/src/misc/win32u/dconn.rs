//! Guest-local DirectComposition connection, shared-section, synchronization-object,
//! and channel commit-completion-event syscalls (`win32u.dll`).
//!
//! # Exports
//! - `NtUserCheckProcessSession` and `NtUserGetDesktopID`: queries by the
//!   live local compositor for its guest session and input desktop.
//! - `NtDCompositionBoostCompositorClock`: balance process clock requests
//!   and replay outstanding work on the fixed-refresh local compositor.
//! - `NtDCompositionSetBlurredWallpaperSurface`: retains a shared visual
//!   surface and its rectangle on the interactive session's default connection.
//!   The guest has no DWM backdrop renderer.
//! - `NtDCompositionSyncWait`: waits for this or the following local composition
//!   pass to process a system-channel request on the active connection.
//! - `NtDCompositionCreateConnection`: creates the singleton process-local
//!   DirectComposition connection handle with an optional retained notification
//!   event wrapper (`EventArgument`).
//! - `NtDCompositionDestroyConnection`: destroys a live DirectComposition
//!   connection handle, clearing the process singleton and releasing its event.
//! - `NtDCompositionCreateAndBindSharedSection`: allocates a real pagefile-backed
//!   RW NT section handle and binds it to `(Channel, ResourceId)` on a live
//!   composition channel from `win32u::composition`.
//! - `NtDCompositionCreateSynchronizationObject`: creates a waitable
//!   `DCompSynchronizationObject` handle (initially unsignaled).
//! - `NtDCompositionCommitSynchronizationObject`: idempotently commits a
//!   `DCompSynchronizationObject` handle; on the first transition, releases
//!   deferred application channel completions and wakes local sync waiters.
//!   The connection work event is signaled on submission and deferral.
//! - `NtDCompositionSetChannelCommitCompletionEvent`: binds, replaces, or clears
//!   a Win32 event handle on a live composition channel (`flags != 0` signals
//!   immediately when the channel has no pending deferred batches).
//! - `NtDCompositionNotifySuperWetInkWork`: validates a live 32-bit application
//!   channel handle (`STATUS_ACCESS_DENIED` if absent/zero/destroyed) and signals
//!   the active connection's registered notification event (`CConnection + 0x58`),
//!   if any, returning `STATUS_SUCCESS`.
//!
//! # Primary sources
//! - Wine 12.0-rc2 `dlls/win32u/win32u.spec` (`@ stub -syscall` entries).
//! - System Informer `phnt/include/ntuser.h` (`NtDCompositionCreateConnection`,
//!   `NtDCompositionDestroyConnection`, `NtDCompositionCreateAndBindSharedSection`,
//!   `NtDCompositionCreateSynchronizationObject`,
//!   `NtDCompositionCommitSynchronizationObject`,
//!   `NtDCompositionSetChannelCommitCompletionEvent`).
//! - Windows `win32kbase.sys` PDB symbols & retail x64 disassembly
//!   (`10.0.22000.194`, `10.0.22621.382`, `10.0.26100.863`), `win32u.dll`
//!   (`10.0.26100.863` ord `43`, SSN `0x1131`), and `dcomp.dll` (`10.0.26100.560`
//!   `?NotifySuperWetInkWork@KernelChannel@DirectComposition@@UEAAJXZ` `0x10a750`):
//!   - `?CreateAndBindSharedSection@CApplicationChannel@DirectComposition@@QEAAJI_KPEAPEAX@Z`
//!   - `?SetCommitCompletionEvent@CApplicationChannel@DirectComposition@@QEAAJPEAX_N@Z`
//!   - `?ResolveHandle@SynchronizationObject@DirectComposition@@KAJPEAXKDPEAPEAU12@@Z`
//!   - `NtDCompositionNotifySuperWetInkWork` (`win32kbase.sys` `26100.863` `0x2399b0..0x239a43`,
//!     `22621.382` `0x2511d0..0x251230`, `22000.194` `0x229f10..0x229f70`): resolves
//!     `channel: u32` via `CApplicationChannel::ReferenceHandleAndLock` (`0x5e840`,
//!     missing/zero -> `STATUS_ACCESS_DENIED`), acquires `CConnection` shared lock,
//!     and calls `KeSetEvent(pEvent->m_pKernelEvent, 1, FALSE)` when `CConnection+0x58`
//!     is non-null, returning `STATUS_SUCCESS` cleanly when no event is attached.
//!
//! # Documented limits
//! - All connection, shared-section, synchronization-object, and completion-event
//!   state is strictly process-local within the guest; there is no external
//!   `dwm.exe` compositor or cross-process channel marshaling.
//! - `NtDCompositionCreateConnection` permits a single active guest-local
//!   connection for the current process without requiring an external DWM token
//!   and rejects a second concurrent connection with `STATUS_ACCESS_DENIED`.
//! - `NtDCompositionCreateConnection`'s `ConnectionOption` is normalized to a
//!   boolean per `phnt/include/ntuser.h` (its internal Windows meaning is
//!   unresolved and not speculated).
//! - `NtDCompositionCreateAndBindSharedSection` caps per-section size at 64 MiB
//!   and binds directly to a live `NtDCompositionCreateChannel` channel without
//!   requiring separate batch-buffer marshaler creation commands.
//! - `NtDCompositionSetChannelCommitCompletionEvent` treats `flags != 0` as
//!   immediate completion signaling on an idle local channel and signals armed
//!   events (`flags == 0`) only when that channel commits a batch.
//! - `NtDCompositionNotifySuperWetInkWork` signals the channel's own guest-local
//!   connection notification event when present and returns
//!   `STATUS_SUCCESS` when the channel is live but disconnected or bound without
//!   an event; there is no external `dwm.exe` super-wet ink render loop.

use super::composition;
use super::share286::{resolve_shared_handle, SharedResourceObject, MIL_RESOURCE_TYPE_VISUAL_SURFACE};
use crate::handles::{self, KObject, WaitGuard, Waitable};
use crate::kernel32::guest::OutputBatch;
use crate::kernel32::{file, memory};
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER,
    STATUS_NO_MEMORY, STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS, STATUS_UNSUCCESSFUL,
};
use crate::teb;
use crate::types::{err, BOOL, HANDLE, NTSTATUS};
use crate::user32::RECT;
use std::any::Any;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::Duration;

mod transport;
pub(super) mod capture668;
pub use transport::*;
mod tokens;
pub use tokens::*;
mod identity;
pub use identity::*;
mod duplicate671;
pub use duplicate671::NtDCompositionDuplicateSwapchainHandleToDwm;
mod redirection;
pub use redirection::*;
mod dwm;
pub use dwm::{
    NtDCompositionCreateDwmChannel, NtDCompositionReferenceSharedResourceOnDwmChannel,
    NtDCompositionSubmitDWMBatch,
};
pub(super) use dwm::{destroy_dwm_channel, is_dwm_channel};
pub(super) use dwm::application::{close_application, open_application, submit_application};

const SHARED_SECTION_PAGE: usize = 0x1000;
const MAX_SHARED_SECTION_SIZE: usize = 64 * 1024 * 1024;
const SEC_COMMIT: u32 = 0x0800_0000;
const SECTION_ALL_ACCESS: u32 = 0x000f_001f;

struct DCompConnectionObject {
    extended: bool,
    id: u64,
    handles: AtomicUsize,
    event: Mutex<Option<Arc<handles::Event>>>,
    responses: Mutex<Responses>,
    changed: Condvar,
}

#[derive(Default)]
struct Wallpaper {
    surface: Option<Arc<SharedResourceObject>>,
    rect: RECT,
}

// 26100.863: GetDefaultConnection (8e084) falls back to the interactive
// session connection created at 11bb30. Disconnect (12b17c) leaves the
// wallpaper for replay at 23a449. Only replacement, clear or owner process
// exit (115340) drops it. This runtime has one interactive session per
// process, independent of the lifetime of the explicit compositor handle.
static SESSION_WALLPAPER: LazyLock<Mutex<Wallpaper>> = LazyLock::new(Default::default);

// System-channel requests are ordered. A single composition can process
// multiple requests, so a high-water mark suffices even if callers time out.
#[derive(Default)]
struct Responses {
    submitted: u64,
    completed: u64,
    previous: u64,
    // The most recent system-channel clock command awaiting a composition
    // pass. Both edges can arrive before a single successful device commit.
    clock_ticket: u64,
    waiters: usize,
    retired: bool,
}

impl DCompConnectionObject {
    fn retire(&self) {
        self.responses.lock().unwrap_or_else(|e| e.into_inner()).retired = true;
        self.changed.notify_all();
        *self.event.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn signal(&self) {
        // Serialize the actual signal with retirement of the retained event.
        if let Some(event) = crate::thread::defer_lock(&self.event).as_ref() {
            event.set();
        }
    }

    fn sync_wait(&self, deferred: bool, timeout: Duration) -> NTSTATUS {
        let _defer = crate::thread::TerminateDeferGuard::enter();
        let mut state = self.responses.lock().unwrap_or_else(|e| e.into_inner());
        if state.retired {
            return STATUS_ACCESS_DENIED;
        }
        if state.waiters >= 256 || state.submitted == u64::MAX {
            return STATUS_NO_MEMORY;
        }
        state.submitted += 1;
        let ticket = state.submitted;
        state.waiters += 1;
        drop(state);
        // Wake the consumer, never wait on or consume its notification event.
        self.signal();
        let state = self.responses.lock().unwrap_or_else(|e| e.into_inner());
        let done = |s: &Responses| (if deferred { s.previous } else { s.completed }) >= ticket;
        let (mut state, _) = self.changed
            .wait_timeout_while(state, timeout, |s| !s.retired && !done(s))
            .unwrap_or_else(|e| e.into_inner());
        state.waiters -= 1;
        if done(&state) {
            STATUS_SUCCESS
        } else if state.retired {
            STATUS_ACCESS_DENIED
        } else {
            crate::ntdll::STATUS_TIMEOUT
        }
    }
}

impl KObject for DCompConnectionObject {
    fn type_name(&self) -> &'static str {
        "DCompConnection"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn on_handle_open(&self) {
        self.handles.fetch_add(1, Ordering::Relaxed);
    }

    fn on_handle_close(&self) {
        if self.handles.fetch_sub(1, Ordering::AcqRel) == 1 {
            release_active_connection(self.id);
        }
    }
}

pub(super) struct DCompSyncObject {
    committed: AtomicBool,
}

impl DCompSyncObject {
    pub(super) fn new() -> Self {
        Self {
            committed: AtomicBool::new(false),
        }
    }

    pub(super) fn committed(&self) -> bool {
        self.committed.load(Ordering::Acquire)
    }

    pub(super) fn mark_committed(&self) -> bool {
        self.committed
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    fn wake_waiters(&self) {
        handles::notify_object_key(Waitable::wait_key(self), usize::MAX);
    }

    pub(super) fn commit(&self) -> bool {
        let _defer = crate::thread::TerminateDeferGuard::enter();
        let _resources = composition::resource_transaction();
        {
            // Serialize the transition with both kinds of batch submission.
            let _session = crate::thread::defer_lock(&SESSION);
            if !self.mark_committed() {
                return false;
            }
        }
        composition::release_deferred_channels();
        self.wake_waiters();
        true
    }
}

impl KObject for DCompSyncObject {
    fn type_name(&self) -> &'static str {
        "DCompSynchronizationObject"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn waitable(&self) -> Option<&dyn Waitable> {
        Some(self)
    }
}

impl Waitable for DCompSyncObject {
    fn is_signaled(&self, _g: &WaitGuard, _tid: u32) -> bool {
        self.committed.load(Ordering::Acquire)
    }

    fn acquire(&self, _g: &WaitGuard, _tid: u32) -> bool {
        false
    }
}

#[derive(Default)]
struct Session {
    connection: Option<Arc<DCompConnectionObject>>,
    transport: transport::FrameTransport,
    pointer_owners: std::collections::HashMap<u32, u32>,
    // Session objects outlive the individual compositor connection.
    tokens: Option<Arc<tokens::TokenManager>>,
    redirection: Option<Arc<handles::Event>>,
    cursor_request: BOOL,
    software_cursor_count: u32,
    // One guest process owns the default session connection. Its requests
    // survive compositor disconnect; the last-sent bit belongs to that peer.
    boost_requests: u32,
    boost_sent: bool,
}

static SESSION: LazyLock<Mutex<Session>> = LazyLock::new(Default::default);
static NEXT_CONNECTION_ID: AtomicU64 = AtomicU64::new(1);

pub(super) fn blocked_groups() -> composition::BlockedGroups {
    crate::thread::defer_lock(&SESSION).transport.dwm.blocked_groups()
}

fn active_connection() -> Option<Arc<DCompConnectionObject>> {
    crate::thread::defer_lock(&SESSION).connection.clone()
}

// Keep a short, callback-free mutation on the authorized peer generation.
// Lock order: SESSION before the surface binding table.
pub(super) fn connected_peer() -> Option<impl Sized> {
    let session = crate::thread::defer_lock(&SESSION);
    session.connected().then_some(session)
}

// A multi-record syscall must release SESSION around guest memory probes,
// but a replacement compositor cannot authorize the remaining records.
pub(super) struct PeerLease(Arc<DCompConnectionObject>);

impl PeerLease {
    pub(super) fn capture() -> Option<Self> {
        let session = crate::thread::defer_lock(&SESSION);
        if !session.connected() {
            return None;
        }
        session.connection.clone().map(Self)
    }

    pub(super) fn lock(&self) -> Option<impl Sized> {
        let session = crate::thread::defer_lock(&SESSION);
        (session.connected() && Arc::ptr_eq(session.connection.as_ref()?, &self.0)).then_some(session)
    }
}

fn release_active_connection(id: u64) {
    let mut session = crate::thread::defer_lock(&SESSION);
    if let Some(conn) = session.connection.take_if(|cur| cur.id == id) {
        super::kmt::vblank675::disconnect();
        session.stop_redirection();
        let rescan = session.transport.dwm.has_waiting_groups();
        session.transport = Default::default();
        session.pointer_owners.clear();
        session.boost_sent = false;
        conn.retire();
        drop(session);
        if rescan {
            let _resources = composition::resource_transaction();
            composition::release_deferred_channels();
        }
    }
}

/// 26100.863 RVA 8b6f0: arbitrary nonzero BOOL, process-wide nesting.
/// dwmcore 26100.1000 (182a90, 24fcf0) cannot shorten the VBlank period
/// on fixed-rate targets. A request never satisfies a compositor clock wait.
pub unsafe extern "win64" fn NtDCompositionBoostCompositorClock(enable: BOOL) -> NTSTATUS {
    let _defer = crate::thread::TerminateDeferGuard::enter();
    let notify = {
        let mut session = crate::thread::defer_lock(&SESSION);
        let old = session.boost_requests;
        let next = if enable != 0 {
            old.checked_add(1)
        } else {
            old.checked_sub(1)
        };
        let Some(next) = next else {
            return STATUS_UNSUCCESSFUL;
        };
        // 8bbf3: enable is deferred on fixed-rate targets. A final release
        // still posts 0xfb(false) if Connect replayed 0xfb(true).
        if next != 0 || !session.boost_sent {
            session.boost_requests = next;
            return STATUS_SUCCESS;
        }
        let Some(conn) = session.connection.as_ref() else {
            return STATUS_ACCESS_DENIED;
        };
        let mut state = crate::thread::defer_lock(&conn.responses);
        let Some(ticket) = state.submitted.checked_add(1) else {
            return STATUS_UNSUCCESSFUL;
        };
        state.submitted = ticket;
        state.clock_ticket = ticket;
        drop(state);
        let notify = conn.clone();
        session.boost_requests = next;
        session.boost_sent = false;
        notify
    };
    notify.signal();
    STATUS_SUCCESS
}

/// Capture the system-channel boundary before applying a device graph. A
/// failed commit drops this snapshot without acknowledging any requests.
pub(crate) struct CompositionResponses(Arc<DCompConnectionObject>, u64);

pub(crate) fn pending_composition_responses() -> Option<CompositionResponses> {
    let conn = active_connection()?;
    let state = crate::thread::defer_lock(&conn.responses);
    let sync_pending = state.waiters != 0 && state.previous != state.submitted;
    if state.retired || (!sync_pending && state.clock_ticket <= state.completed) {
        return None;
    }
    let ticket = state.submitted;
    drop(state);
    Some(CompositionResponses(conn, ticket))
}

impl CompositionResponses {
    pub(crate) fn complete(self) {
        let Self(conn, ticket) = self;
        let mut state = crate::thread::defer_lock(&conn.responses);
        if !state.retired {
            // A late commit can only acknowledge requests it captured.
            state.previous = state.previous.max(state.completed.min(ticket));
            state.completed = state.completed.max(ticket);
            conn.changed.notify_all();
        }
    }
}

/// win32kbase 26100.863 RVAs 5da30, 5dc6c, 5de40: command 0x10a on
/// the default connection, private event with a -20,000,000 tick timeout.
/// dwmcore 26100.1000 Partition_Synchronize (219e28) holds an extra
/// reference if deferred. PostRender drops it at 23301e *after* draining
/// responses at 232ea3, so it signals at the next pass, not this one.
pub unsafe extern "win64" fn NtDCompositionSyncWait(deferred: BOOL) -> NTSTATUS {
    let Some(conn) = active_connection() else {
        return STATUS_ACCESS_DENIED;
    };
    conn.sync_wait(deferred != 0, Duration::from_secs(2))
}

/// Creates the singleton process-local DirectComposition connection handle.
///
/// Follows System Informer `phnt/include/ntuser.h`:
/// - `connection == NULL` returns `STATUS_INVALID_PARAMETER`.
/// - Unwritable `connection` returns `STATUS_ACCESS_VIOLATION`.
/// - `connection_option` is normalized to boolean.
/// - Non-null `event_argument` must be a live Win32/NT Event handle.
/// - Creating a second active connection returns `STATUS_ACCESS_DENIED`.
/// - Output is written only after successful creation.
pub unsafe extern "win64" fn NtDCompositionCreateConnection(
    connection_option: BOOL,
    event_argument: *mut c_void,
    connection: *mut HANDLE,
) -> NTSTATUS {
    if connection.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(output) = OutputBatch::capture([(connection as usize, std::mem::size_of::<HANDLE>())])
    else {
        return STATUS_ACCESS_VIOLATION;
    };

    let event = if event_argument.is_null() {
        None
    } else if let Some(ev) = handles::get_as::<handles::Event>(event_argument) {
        // CEvent::Initialize, 5b329: the supplied handle must allow KeSetEvent.
        if let Err(code) = handles::event_access(event_argument, handles::EVENT_MODIFY_STATE) {
            return if code == err::ERROR_ACCESS_DENIED {
                STATUS_ACCESS_DENIED
            } else {
                STATUS_INVALID_HANDLE
            };
        }
        if !handles::get_as::<handles::Event>(event_argument)
            .is_some_and(|current| Arc::ptr_eq(&ev, &current))
        {
            return STATUS_INVALID_HANDLE;
        }
        Some(ev)
    } else if handles::get(event_argument).is_some() {
        return STATUS_OBJECT_TYPE_MISMATCH;
    } else {
        return STATUS_INVALID_HANDLE;
    };

    let _defer = crate::thread::TerminateDeferGuard::enter();
    let replay = {
        let mut session = crate::thread::defer_lock(&SESSION);
        if session.connection.is_some() {
            return STATUS_ACCESS_DENIED;
        }
        let id = NEXT_CONNECTION_ID.fetch_add(1, Ordering::Relaxed);
        // Connect (23a08a) replays an outstanding request once, regardless
        // of target capabilities. System-channel commit (18b6f8, 6298a)
        // signals the retained event, never a subsequently reused handle.
        let replay = session.boost_requests != 0;
        let first_ticket = u64::from(replay);
        let obj = Arc::new(DCompConnectionObject {
            extended: connection_option != 0,
            id,
            handles: AtomicUsize::new(0),
            event: Mutex::new(event),
            responses: Mutex::new(Responses {
                submitted: first_ticket,
                clock_ticket: first_ticket,
                ..Responses::default()
            }),
            changed: Condvar::new(),
        });
        let handle = handles::insert(Arc::clone(&obj) as Arc<dyn KObject>);
        if !output.publish([&(handle as usize).to_le_bytes()]) {
            drop(session);
            handles::close_owned(handle, &*obj);
            return STATUS_ACCESS_VIOLATION;
        }
        let notification = (replay || !obj.extended).then(|| obj.clone());
        session.transport = Default::default();
        if !obj.extended {
            session.transport.dwm.connect_system();
        }
        session.connection = Some(obj);
        session.boost_sent = replay;
        notification
    };
    if let Some(conn) = replay {
        conn.signal();
    }
    STATUS_SUCCESS
}

/// Destroys a guest-local DirectComposition connection handle and releases its
/// singleton slot and retained event wrapper.
pub unsafe extern "win64" fn NtDCompositionDestroyConnection(connection: HANDLE) -> NTSTATUS {
    let Some(conn) = handles::get_as::<DCompConnectionObject>(connection) else {
        return if handles::get(connection).is_some() {
            STATUS_OBJECT_TYPE_MISMATCH
        } else {
            STATUS_INVALID_HANDLE
        };
    };
    if !handles::close_matching(connection, &*conn) {
        return STATUS_INVALID_HANDLE;
    }
    release_active_connection(conn.id);
    STATUS_SUCCESS
}

/// Win11 26100.863 win32kbase 184530, CConnection 184620/1846b8.
/// Keep the guest connection's reference and rectangle. The separate
/// outbound DWM notification at 1847cc requires an external compositor.
pub unsafe extern "win64" fn NtDCompositionSetBlurredWallpaperSurface(
    surface: HANDLE,
    rect: *const RECT,
) -> NTSTATUS {
    let rect = if rect.is_null() && surface.is_null() {
        RECT::default()
    } else {
        let Some(value) = super::shared296::read_guest_rect(rect) else {
            return STATUS_INVALID_PARAMETER;
        };
        value
    };
    let next = if surface.is_null() {
        None
    } else {
        match resolve_shared_handle(surface) {
            Ok(obj) if obj.resource_type() == MIL_RESOURCE_TYPE_VISUAL_SURFACE => Some(obj),
            Ok(_) => return STATUS_INVALID_PARAMETER,
            Err(status) => return status,
        }
    };
    let mut current = crate::thread::defer_lock(&SESSION_WALLPAPER);
    if current.rect != rect
        || current.surface.as_ref().map(Arc::as_ptr) != next.as_ref().map(Arc::as_ptr)
    {
        *current = Wallpaper { surface: next, rect };
    }
    STATUS_SUCCESS
}

/// Creates a pagefile-backed RW shared section handle and binds it to
/// `(channel, resource_id)` on a live local composition channel.
///
/// Follows System Informer `phnt/include/ntuser.h` and `win32kbase.sys`
/// `CApplicationChannel::CreateAndBindSharedSection(unsigned int, unsigned __int64, void **)`:
/// `section_handle` receives a real user section handle (not a mapping) written
/// only on success, which the caller must close via `CloseHandle` / `NtClose`.
pub unsafe extern "win64" fn NtDCompositionCreateAndBindSharedSection(
    channel: u32,
    resource_id: u32,
    section_size: usize,
    section_handle: *mut HANDLE,
) -> NTSTATUS {
    if channel == 0 {
        return STATUS_INVALID_HANDLE;
    }
    if is_dwm_channel(channel) {
        return STATUS_INVALID_PARAMETER;
    }
    if resource_id == 0 || section_size == 0 || section_size > MAX_SHARED_SECTION_SIZE {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(aligned_size) = section_size
        .checked_add(SHARED_SECTION_PAGE - 1)
        .map(|v| v & !(SHARED_SECTION_PAGE - 1))
    else {
        return STATUS_INVALID_PARAMETER;
    };
    if !memory::guest_io_accessible(section_handle as usize, std::mem::size_of::<HANDLE>(), true) {
        return STATUS_ACCESS_VIOLATION;
    }
    if let Err(status) = composition::check_channel_resource_slot(channel, resource_id) {
        return status;
    }

    let saved_err = teb::last_error();
    let handle = file::create_mapping_with_access(
        file::INVALID_HANDLE_VALUE,
        memory::PAGE_READWRITE | SEC_COMMIT,
        aligned_size as u64,
        None,
        SECTION_ALL_ACCESS,
        0,
    );
    let create_err = teb::last_error();
    teb::set_last_error(saved_err);

    if handle.is_null() {
        return match create_err {
            err::ERROR_NOT_ENOUGH_MEMORY => STATUS_NO_MEMORY,
            err::ERROR_ACCESS_DENIED => STATUS_ACCESS_DENIED,
            _ => STATUS_INVALID_PARAMETER,
        };
    }

    let Some(section_obj) = handles::get(handle) else {
        handles::close(handle);
        return STATUS_UNSUCCESSFUL;
    };

    let _resources = composition::resource_transaction();
    if let Err(status) = composition::bind_channel_shared_section(channel, resource_id, section_obj)
    {
        handles::close(handle);
        return status;
    }

    if memory::write_guest_io_bytes(section_handle.cast(), &(handle as usize).to_le_bytes())
        .is_err()
    {
        composition::unbind_channel_shared_section(channel, resource_id);
        handles::close(handle);
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_SUCCESS
}

/// Creates a waitable guest-local DirectComposition synchronization object
/// handle (initially unsignaled until committed).
pub unsafe extern "win64" fn NtDCompositionCreateSynchronizationObject(
    synchronization_object: *mut HANDLE,
) -> NTSTATUS {
    if !memory::guest_io_accessible(
        synchronization_object as usize,
        std::mem::size_of::<HANDLE>(),
        true,
    ) {
        return STATUS_ACCESS_VIOLATION;
    }
    let handle = handles::insert(Arc::new(DCompSyncObject::new()));
    if memory::write_guest_io_bytes(
        synchronization_object.cast(),
        &(handle as usize).to_le_bytes(),
    )
    .is_err()
    {
        handles::close(handle);
        return STATUS_ACCESS_VIOLATION;
    }
    STATUS_SUCCESS
}

/// Idempotently commits a guest-local DirectComposition synchronization object.
/// On the first commit, releases deferred application channel completions,
/// and wakes waiters on the object. No connection work is posted here.
pub unsafe extern "win64" fn NtDCompositionCommitSynchronizationObject(
    synchronization_object: HANDLE,
) -> NTSTATUS {
    let Some(sync_obj) = handles::get_as::<DCompSyncObject>(synchronization_object) else {
        return if handles::get(synchronization_object).is_some() {
            STATUS_OBJECT_TYPE_MISMATCH
        } else {
            STATUS_INVALID_HANDLE
        };
    };
    sync_obj.commit();
    STATUS_SUCCESS
}

/// Associates, replaces, or clears a commit-completion Win32/NT Event handle
/// on a live DirectComposition channel.
///
/// Follows `phnt/include/ntuser.h` and `win32kbase.sys`
/// `CApplicationChannel::SetCommitCompletionEvent(void *, bool)`.
pub unsafe extern "win64" fn NtDCompositionSetChannelCommitCompletionEvent(
    channel: u32,
    event_handle: HANDLE,
    flags: i32,
) -> NTSTATUS {
    if is_dwm_channel(channel) {
        return STATUS_INVALID_PARAMETER;
    }
    match composition::set_channel_commit_completion_event(channel, event_handle) {
        Ok(Some(ev)) => {
            if flags != 0 {
                ev.set();
            }
            STATUS_SUCCESS
        }
        Ok(None) => STATUS_SUCCESS,
        Err(status) => status,
    }
}

/// Notifies the active DirectComposition connection that super-wet ink work is
/// available for a live application channel.
///
/// Follows retail Windows 11 `win32kbase.sys` (`26100.863` `0x2399b0`,
/// `22621.382` `0x2511d0`, `22000.194` `0x229f10`) and `dcomp.dll`
/// (`DirectComposition::KernelChannel::NotifySuperWetInkWork` `0x10a750`):
/// - Resolves the 32-bit application channel handle via
///   `CApplicationChannel::ReferenceHandleAndLock` (`0`, unknown, or destroyed
///   channels return `STATUS_ACCESS_DENIED` without signaling any event or
///   mutating `LastError`).
/// - On a live channel, signals its own connection's registered notification
///   event (`CConnection + 0x58`, set by `NtDCompositionCreateConnection` and
///   cleared by `NtDCompositionDestroyConnection` / `CloseHandle`) when present,
///   and returns `STATUS_SUCCESS` even when no connection or event is currently
///   attached.
/// - Does not advance channel batch IDs, signal channel commit-completion
///   events, or commit standalone synchronization objects.
pub unsafe extern "win64" fn NtDCompositionNotifySuperWetInkWork(channel: u32) -> NTSTATUS {
    // Serialize with DestroyChannel through event selection. A stale channel
    // must never signal a connection installed after its destruction.
    let _resources = composition::resource_transaction();
    if is_dwm_channel(channel) {
        return STATUS_INVALID_PARAMETER;
    }
    if channel == 0 || composition::channel_batch_id(channel).is_none() {
        return STATUS_ACCESS_DENIED;
    }
    if let Some(peer) = active_connection().filter(|p| composition::belongs_to_connection(channel, p.id)) {
        peer.signal();
    }
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::file::{MapViewOfFile, UnmapViewOfFile};
    use crate::kernel32::threads::{CloseHandle, CreateEventW, ResetEvent, WaitForSingleObject};
    use crate::ntdll::NtQuerySection;
    use std::ptr::{null, null_mut};

    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 0x102;
    const FILE_MAP_ALL_ACCESS: u32 = 0x000f_001f;

    fn reset_active_connection_for_test() {
        let mut session = crate::thread::defer_lock(&SESSION);
        session.stop_redirection();
        if let Some(conn) = session.connection.take() {
            conn.retire();
        }
        *session = Session::default();
    }

    #[test]
    fn compositor_queries_follow_connection_and_desktop_identity() {
        unsafe {
            reset_active_connection_for_test();
            let mut buf = [0xcc; 10];
            let out = buf.as_mut_ptr().add(1).cast::<u64>();
            assert_eq!(NtUserGetDesktopID(1, out), 0);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            let mut h = null_mut();
            assert_eq!(NtDCompositionCreateConnection(1, null_mut(), &mut h), 0);
            teb::set_last_error(0x4321);
            assert_eq!(NtUserGetDesktopID(1, null_mut()), 0);
            assert_eq!(NtUserGetDesktopID(3, out), 0);
            assert_eq!(buf, [0xcc; 10]);
            assert_eq!(NtUserGetDesktopID(1, out), 1);
            assert_eq!(Some(out.read_unaligned()), crate::user32::misc::station::input_desktop_id());
            assert_eq!((buf[0], buf[9]), (0xcc, 0xcc));
            assert_eq!(NtUserCheckProcessSession(std::process::id()), 1);
            assert_eq!(teb::last_error(), 0x4321);
            assert_eq!(NtUserCheckProcessSession(0), 0);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(CloseHandle(h), 1);
            assert_eq!(NtUserCheckProcessSession(0), 0);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
        }
    }

    #[test]
    fn clock_replay_and_release_follow_the_consuming_connection_and_frame() {
        unsafe {
            reset_active_connection_for_test();
            let boost = NtDCompositionBoostCompositorClock;
            crate::thread::defer_lock(&SESSION).boost_requests = u32::MAX;
            assert_eq!(boost(1), STATUS_UNSUCCESSFUL);
            assert_eq!(crate::thread::defer_lock(&SESSION).boost_requests, u32::MAX);
            reset_active_connection_for_test();
            assert_eq!(boost(0), STATUS_UNSUCCESSFUL);
            assert_eq!(boost(-1), STATUS_SUCCESS);
            let mut h = null_mut();
            assert_eq!(NtDCompositionCreateConnection(1, null_mut(), &mut h), 0);
            let stale = pending_composition_responses().unwrap();
            assert!(handles::close(h));
            assert_eq!(NtDCompositionCreateConnection(1, null_mut(), &mut h), 0);
            stale.complete();
            let replay = pending_composition_responses().unwrap();
            let conn = active_connection().unwrap();
            crate::thread::defer_lock(&conn.responses).submitted = u64::MAX;
            assert_eq!(boost(0), STATUS_UNSUCCESSFUL);
            assert_eq!(crate::thread::defer_lock(&SESSION).boost_requests, 1);
            crate::thread::defer_lock(&conn.responses).submitted = replay.1;
            assert_eq!(boost(0), STATUS_SUCCESS);
            replay.complete();
            // The release arrived after capture and needs a second pass.
            pending_composition_responses().unwrap().complete();
            assert!(pending_composition_responses().is_none());
            assert_eq!(boost(1), STATUS_SUCCESS);
            assert_eq!(boost(0), STATUS_SUCCESS);
            assert!(pending_composition_responses().is_none());
            assert!(handles::close(h));
        }
    }

    #[test]
    fn session_wallpaper_outlives_explicit_compositor_handles_until_cleared() {
        unsafe {
            reset_active_connection_for_test();
            let set = NtDCompositionSetBlurredWallpaperSurface;
            let mut connection = null_mut();
            assert_eq!(NtDCompositionCreateConnection(0, null_mut(), &mut connection), 0);
            let binding = super::super::share286::Binding::create(MIL_RESOURCE_TYPE_VISUAL_SURFACE).unwrap();
            let weak = Arc::downgrade(&binding.obj);
            let handle = binding.export_handle().unwrap();
            let rect = RECT::new(-48, 8, 100, 96);
            assert_eq!(set(handle, &rect), 0);
            assert_eq!(set(handle, null()), STATUS_INVALID_PARAMETER);
            assert_eq!(set(connection, &rect), STATUS_OBJECT_TYPE_MISMATCH);
            assert_eq!(crate::thread::defer_lock(&SESSION_WALLPAPER).rect, rect);
            let moved = RECT::new(23, 38, 103, 98);
            assert_eq!(set(handle, &moved), 0);
            assert_eq!(crate::thread::defer_lock(&SESSION_WALLPAPER).rect, moved);
            drop(binding);
            assert!(handles::close(handle));
            assert_eq!(weak.strong_count(), 1);
            let alias = handles::duplicate(connection).unwrap();
            assert!(handles::close(connection));
            assert_eq!(weak.strong_count(), 1);
            assert!(handles::close(alias));
            assert_eq!(weak.strong_count(), 1);
            assert_eq!(set(null_mut(), null()), STATUS_SUCCESS);
            assert_eq!(weak.strong_count(), 0);
        }
    }

    #[test]
    fn sync_wait_orders_requests_and_rejects_stale_frame_completions() {
        unsafe {
            reset_active_connection_for_test();
            assert_eq!(NtDCompositionSyncWait(0), STATUS_ACCESS_DENIED);
            let event = CreateEventW(null_mut(), 0, 0, null());
            let mut h = null_mut();
            assert_eq!(NtDCompositionCreateConnection(1, event, &mut h), STATUS_SUCCESS);
            let conn = handles::get_as::<DCompConnectionObject>(h).unwrap();
            let alias = handles::duplicate(h).unwrap();
            assert_ne!(CloseHandle(h), 0);
            assert_eq!(WaitForSingleObject(event, 0), WAIT_TIMEOUT);
            assert_eq!(conn.sync_wait(true, Duration::ZERO), crate::ntdll::STATUS_TIMEOUT);
            assert_eq!(WaitForSingleObject(event, 0), WAIT_OBJECT_0);
            assert!(pending_composition_responses().is_none());

            let request = |deferred| {
                let worker = std::thread::spawn(move || NtDCompositionSyncWait(deferred));
                assert_eq!(WaitForSingleObject(event, 1_000), WAIT_OBJECT_0);
                worker
            };
            let delayed = request(-1);
            let first = request(0);
            let first_frame = pending_composition_responses().unwrap();
            let late_frame = pending_composition_responses().unwrap();
            let second = request(1);
            first_frame.complete();
            assert_eq!(first.join().unwrap(), STATUS_SUCCESS);
            assert!(!delayed.is_finished());
            pending_composition_responses().unwrap().complete();
            assert_eq!(delayed.join().unwrap(), STATUS_SUCCESS);
            late_frame.complete();
            let state = crate::thread::defer_lock(&conn.responses);
            assert!(state.previous < state.submitted);
            drop(state);
            assert!(!second.is_finished());
            let stale = pending_composition_responses().unwrap();
            assert_eq!(NtDCompositionDestroyConnection(alias), STATUS_SUCCESS);
            assert_eq!(second.join().unwrap(), STATUS_ACCESS_DENIED);

            assert_eq!(NtDCompositionCreateConnection(1, event, &mut h), STATUS_SUCCESS);
            let fresh = request(0);
            stale.complete();
            assert!(!fresh.is_finished());
            pending_composition_responses().unwrap().complete();
            assert_eq!(fresh.join().unwrap(), STATUS_SUCCESS);
            assert_ne!(CloseHandle(h), 0);
            assert_eq!(NtDCompositionSyncWait(0), STATUS_ACCESS_DENIED);
            assert_ne!(CloseHandle(event), 0);
        }
    }

    #[test]
    fn connection_singleton_lifecycle_event_validation_and_unaligned_output() {
        unsafe {
            reset_active_connection_for_test();
            let conn_ev = CreateEventW(null_mut(), 0, 0, null());
            assert!(!conn_ev.is_null());

            teb::set_last_error(0x4142);

            let mut guard = [0xaau8; 10];
            let out = guard.as_mut_ptr().add(1).cast::<HANDLE>();
            let sentinel = 0xdead_beefusize as HANDLE;
            out.write_unaligned(sentinel);

            // NULL output pointer returns STATUS_INVALID_PARAMETER per phnt.
            assert_eq!(
                NtDCompositionCreateConnection(0, null_mut(), null_mut()),
                STATUS_INVALID_PARAMETER
            );
            // Invalid / non-event EventArgument rejected without mutating output.
            assert_eq!(
                NtDCompositionCreateConnection(1, 0x7777_7770usize as *mut c_void, out),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(out.read_unaligned(), sentinel);

            let mut sync_h: HANDLE = null_mut();
            assert_eq!(
                NtDCompositionCreateSynchronizationObject(&mut sync_h),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtDCompositionCreateConnection(1, sync_h, out),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(out.read_unaligned(), sentinel);

            // Create connection with a real Event wrapper and verify singleton enforcement.
            assert_eq!(
                NtDCompositionCreateConnection(1, conn_ev, out),
                STATUS_SUCCESS
            );
            let conn = out.read_unaligned();
            assert!(!conn.is_null());
            assert_eq!((guard[0], guard[9]), (0xaa, 0xaa));

            // Second concurrent connection fails with STATUS_ACCESS_DENIED without touching output.
            let mut out2 = sentinel;
            assert_eq!(
                NtDCompositionCreateConnection(0, null_mut(), &mut out2),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(out2, sentinel);
            assert_eq!(teb::last_error(), 0x4142);

            // A standalone synchronization object never posts connection work.
            assert_eq!(WaitForSingleObject(conn_ev, 0), WAIT_TIMEOUT);
            teb::set_last_error(0x4143);
            assert_eq!(
                NtDCompositionCommitSynchronizationObject(sync_h),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x4143);
            assert_eq!(WaitForSingleObject(conn_ev, 0), WAIT_TIMEOUT);
            assert_eq!(
                NtDCompositionCommitSynchronizationObject(sync_h),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(conn_ev, 0), WAIT_TIMEOUT);

            // Destroy rejects foreign / null handles and releases singleton slot on valid handle.
            teb::set_last_error(0x4144);
            assert_eq!(
                NtDCompositionDestroyConnection(null_mut()),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtDCompositionDestroyConnection(conn_ev),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(NtDCompositionDestroyConnection(conn), STATUS_SUCCESS);
            assert_eq!(
                NtDCompositionDestroyConnection(conn),
                STATUS_INVALID_HANDLE
            );

            // After destruction, a new connection (with NULL EventArgument) succeeds,
            // and CloseHandle also releases the singleton slot cleanly.
            assert_eq!(
                NtDCompositionCreateConnection(0, null_mut(), &mut out2),
                STATUS_SUCCESS
            );
            assert!(!out2.is_null());
            assert_eq!(teb::last_error(), 0x4144);
            assert_ne!(CloseHandle(out2), 0);
            assert_eq!(
                NtDCompositionDestroyConnection(out2),
                STATUS_INVALID_HANDLE
            );

            let mut out3 = null_mut();
            assert_eq!(
                NtDCompositionCreateConnection(0, null_mut(), &mut out3),
                STATUS_SUCCESS
            );
            assert_eq!(NtDCompositionDestroyConnection(out3), STATUS_SUCCESS);

            assert_ne!(CloseHandle(sync_h), 0);
            assert_ne!(CloseHandle(conn_ev), 0);
        }
    }

    #[test]
    fn shared_section_binds_to_channel_and_maps_shared_rw_views() {
        unsafe {
            teb::set_last_error(0x5152);

            let mut ch: HANDLE = null_mut();
            let mut ch_sz: usize = 0x1000;
            let mut ch_map: *mut c_void = null_mut();
            assert_eq!(
                composition::NtDCompositionCreateChannel(&mut ch, &mut ch_sz, &mut ch_map),
                STATUS_SUCCESS
            );
            let cid = ch as u32;

            let mut guard = [0xbbu8; 10];
            let sec_out = guard.as_mut_ptr().add(1).cast::<HANDLE>();
            let sentinel = 0x1234_5678usize as HANDLE;
            sec_out.write_unaligned(sentinel);

            // Negative argument checks leave output untouched.
            assert_eq!(
                NtDCompositionCreateAndBindSharedSection(0, 1, 0x1000, sec_out),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtDCompositionCreateAndBindSharedSection(cid ^ 0x7fff, 1, 0x1000, sec_out),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtDCompositionCreateAndBindSharedSection(cid, 0, 0x1000, sec_out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionCreateAndBindSharedSection(cid, 1, 0, sec_out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionCreateAndBindSharedSection(
                    cid,
                    1,
                    MAX_SHARED_SECTION_SIZE + 1,
                    sec_out
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtDCompositionCreateAndBindSharedSection(cid, 1, 0x1000, null_mut()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(sec_out.read_unaligned(), sentinel);

            // Create and bind a non-page-multiple shared section; verify 4 KiB rounding.
            assert_eq!(
                NtDCompositionCreateAndBindSharedSection(cid, 7, 0x1500, sec_out),
                STATUS_SUCCESS
            );
            let sec = sec_out.read_unaligned();
            assert!(!sec.is_null());
            assert_eq!((guard[0], guard[9]), (0xbb, 0xbb));

            // Duplicate resource ID on the same live channel is rejected.
            let mut dup_out = sentinel;
            assert_eq!(
                NtDCompositionCreateAndBindSharedSection(cid, 7, 0x1000, &mut dup_out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(dup_out, sentinel);
            assert_eq!(teb::last_error(), 0x5152);

            // Query section metadata via NtQuerySection(SectionBasicInformation).
            let mut info = [0u8; 24];
            let mut ret_len = 0usize;
            assert_eq!(
                NtQuerySection(sec, 0, info.as_mut_ptr(), info.len(), &mut ret_len),
                STATUS_SUCCESS
            );
            assert_eq!(ret_len, 24);
            let attrs = u32::from_le_bytes([info[8], info[9], info[10], info[11]]);
            let queried_size = i64::from_le_bytes([
                info[16], info[17], info[18], info[19], info[20], info[21], info[22], info[23],
            ]);
            assert_eq!(attrs, SEC_COMMIT);
            assert_eq!(queried_size, 0x2000);

            // Map two views of the returned section handle and verify shared RW coherence.
            let v1 = MapViewOfFile(sec, FILE_MAP_ALL_ACCESS, 0, 0, 0x2000);
            let v2 = MapViewOfFile(sec, FILE_MAP_ALL_ACCESS, 0, 0, 0x2000);
            assert!(!v1.is_null() && !v2.is_null());
            let s1 = std::slice::from_raw_parts_mut(v1.cast::<u8>(), 0x2000);
            let s2 = std::slice::from_raw_parts_mut(v2.cast::<u8>(), 0x2000);
            s1[0] = 0x5c;
            s1[0x1fff] = 0xc5;
            assert_eq!(s2[0], 0x5c);
            assert_eq!(s2[0x1fff], 0xc5);

            // Destroying the channel rejects future bindings while keeping caller's section usable.
            teb::set_last_error(0x5153);
            assert_eq!(composition::NtDCompositionDestroyChannel(ch), STATUS_SUCCESS);
            assert_eq!(
                NtDCompositionCreateAndBindSharedSection(cid, 8, 0x1000, &mut dup_out),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(teb::last_error(), 0x5153);
            assert_eq!(s2[0], 0x5c);

            assert_ne!(UnmapViewOfFile(v1), 0);
            assert_ne!(UnmapViewOfFile(v2), 0);
            assert_ne!(CloseHandle(sec), 0);
        }
    }

    #[test]
    fn sync_object_wait_commit_cross_thread_and_completion_events() {
        unsafe {
            reset_active_connection_for_test();

            let ev1 = CreateEventW(null_mut(), 1, 0, null());
            let ev2 = CreateEventW(null_mut(), 1, 0, null());
            assert!(!ev1.is_null() && !ev2.is_null());

            teb::set_last_error(0x6162);

            // Unaligned sync object creation + negative checks.
            let mut guard = [0xccu8; 10];
            let sync_out = guard.as_mut_ptr().add(1).cast::<HANDLE>();
            assert_eq!(
                NtDCompositionCreateSynchronizationObject(null_mut()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtDCompositionCreateSynchronizationObject(sync_out),
                STATUS_SUCCESS
            );
            let sync_h = sync_out.read_unaligned();
            assert!(!sync_h.is_null());
            assert_eq!((guard[0], guard[9]), (0xcc, 0xcc));
            assert_eq!(teb::last_error(), 0x6162);
            assert_eq!(WaitForSingleObject(sync_h, 0), WAIT_TIMEOUT);

            // Commit rejects null/invalid/non-sync handles.
            teb::set_last_error(0x6163);
            assert_eq!(
                NtDCompositionCommitSynchronizationObject(null_mut()),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtDCompositionCommitSynchronizationObject(ev1),
                STATUS_OBJECT_TYPE_MISMATCH
            );

            // Channel commit completion event validation + arming + replacement + clearing.
            let mut ch: HANDLE = null_mut();
            let mut ch_sz: usize = 0x1000;
            let mut ch_map: *mut c_void = null_mut();
            assert_eq!(
                composition::NtDCompositionCreateChannel(&mut ch, &mut ch_sz, &mut ch_map),
                STATUS_SUCCESS
            );
            let cid = ch as u32;

            assert_eq!(
                NtDCompositionSetChannelCommitCompletionEvent(0, ev1, 0),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtDCompositionSetChannelCommitCompletionEvent(cid ^ 0x5555, ev1, 0),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtDCompositionSetChannelCommitCompletionEvent(
                    cid,
                    0x7777_8880usize as HANDLE,
                    0
                ),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtDCompositionSetChannelCommitCompletionEvent(cid, sync_h, 0),
                STATUS_OBJECT_TYPE_MISMATCH
            );

            // flags != 0 signals immediately on an idle local channel.
            assert_eq!(
                NtDCompositionSetChannelCommitCompletionEvent(cid, ev1, 1),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x6163);
            assert_eq!(WaitForSingleObject(ev1, 0), WAIT_OBJECT_0);
            assert_ne!(ResetEvent(ev1), 0);

            // Replace ev1 with ev2 (flags == 0: armed, not signaled yet).
            teb::set_last_error(0x6164);
            assert_eq!(
                NtDCompositionSetChannelCommitCompletionEvent(cid, ev2, 0),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x6164);
            assert_eq!(WaitForSingleObject(ev1, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(ev2, 0), WAIT_TIMEOUT);

            // Spawn a waiter thread blocked on sync_h and wake it via commit.
            let sync_addr = sync_h as usize;
            let waiter = std::thread::spawn(move || {
                WaitForSingleObject(sync_addr as HANDLE, 5_000)
            });

            teb::set_last_error(0x6165);
            assert_eq!(
                NtDCompositionCommitSynchronizationObject(sync_h),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x6165);
            assert_eq!(waiter.join().unwrap(), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(sync_h, 0), WAIT_OBJECT_0);
            assert_eq!(
                composition::NtDCompositionWaitForCompositorClock(1, &sync_h, 0),
                0
            );

            // Waiting on a standalone object cannot complete a channel batch.
            assert_eq!(WaitForSingleObject(ev2, 0), WAIT_TIMEOUT);
            assert_eq!(composition::commit_channel(cid, None, |_| true), Ok(1));
            assert_eq!(WaitForSingleObject(ev2, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(ev1, 0), WAIT_TIMEOUT);

            // Repeat commit on the same sync object is idempotent and preserves LastError.
            teb::set_last_error(0x6166);
            assert_eq!(
                NtDCompositionCommitSynchronizationObject(sync_h),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x6166);

            // Clearing the completion event with NULL prevents further signaling.
            assert_ne!(ResetEvent(ev2), 0);
            teb::set_last_error(0x6167);
            assert_eq!(
                NtDCompositionSetChannelCommitCompletionEvent(cid, null_mut(), 0),
                STATUS_SUCCESS
            );
            let mut sync2: HANDLE = null_mut();
            assert_eq!(
                NtDCompositionCreateSynchronizationObject(&mut sync2),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtDCompositionCommitSynchronizationObject(sync2),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x6167);
            assert_eq!(composition::commit_channel(cid, None, |_| true), Ok(2));
            assert_eq!(WaitForSingleObject(ev2, 0), WAIT_TIMEOUT);

            assert_eq!(composition::NtDCompositionDestroyChannel(ch), STATUS_SUCCESS);
            assert_eq!(
                NtDCompositionSetChannelCommitCompletionEvent(cid, ev1, 0),
                STATUS_INVALID_HANDLE
            );
            assert_ne!(CloseHandle(sync_h), 0);
            assert_ne!(CloseHandle(sync2), 0);
            assert_ne!(CloseHandle(ev1), 0);
            assert_ne!(CloseHandle(ev2), 0);
        }
    }

    #[test]
    fn super_wet_ink_work_validates_channel_and_signals_active_connection_event() {
        unsafe {
            reset_active_connection_for_test();

            let conn_ev1 = CreateEventW(null_mut(), 0, 0, null());
            let conn_ev2 = CreateEventW(null_mut(), 1, 0, null());
            let ch_ev = CreateEventW(null_mut(), 1, 0, null());
            assert!(!conn_ev1.is_null() && !conn_ev2.is_null() && !ch_ev.is_null());

            let mut sync_h: HANDLE = null_mut();
            assert_eq!(
                NtDCompositionCreateSynchronizationObject(&mut sync_h),
                STATUS_SUCCESS
            );

            let mut ch1: HANDLE = null_mut();
            let mut sz1: usize = 0x1000;
            let mut map1: *mut c_void = null_mut();
            assert_eq!(
                composition::NtDCompositionCreateChannel(&mut ch1, &mut sz1, &mut map1),
                STATUS_SUCCESS
            );
            let cid1 = ch1 as usize as u32;

            let mut ch2: HANDLE = null_mut();
            let mut sz2: usize = 0x1000;
            let mut map2: *mut c_void = null_mut();
            assert_eq!(
                composition::NtDCompositionCreateChannel(&mut ch2, &mut sz2, &mut map2),
                STATUS_SUCCESS
            );
            let cid2 = ch2 as usize as u32;
            assert_ne!(cid1, cid2);

            assert_eq!(
                NtDCompositionSetChannelCommitCompletionEvent(cid1, ch_ev, 0),
                STATUS_SUCCESS
            );

            teb::set_last_error(0x7172);

            // Before any connection exists: invalid channels fail with STATUS_ACCESS_DENIED,
            // while live channels succeed cleanly without side effects.
            assert_eq!(
                NtDCompositionNotifySuperWetInkWork(0),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtDCompositionNotifySuperWetInkWork(cid1 ^ 0x4000_0000),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtDCompositionNotifySuperWetInkWork(u32::MAX),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(NtDCompositionNotifySuperWetInkWork(cid1), STATUS_SUCCESS);
            assert_eq!(composition::channel_batch_id(cid1), Some(0));
            assert_eq!(WaitForSingleObject(ch_ev, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(sync_h, 0), WAIT_TIMEOUT);
            assert_eq!(teb::last_error(), 0x7172);

            // Attach an active DWM connection with auto-reset event conn_ev1.
            let mut conn1: HANDLE = null_mut();
            assert_eq!(
                NtDCompositionCreateConnection(1, conn_ev1, &mut conn1),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(conn_ev1, 0), WAIT_TIMEOUT);

            // Invalid / unknown channels must fail without signaling conn_ev1.
            teb::set_last_error(0x7173);
            assert_eq!(
                NtDCompositionNotifySuperWetInkWork(0),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtDCompositionNotifySuperWetInkWork(cid1 ^ 0x4000_0000),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                NtDCompositionNotifySuperWetInkWork(u32::MAX),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(WaitForSingleObject(conn_ev1, 0), WAIT_TIMEOUT);
            assert_eq!(teb::last_error(), 0x7173);

            // A channel created without this peer cannot signal it.
            assert_eq!(NtDCompositionNotifySuperWetInkWork(cid1), STATUS_SUCCESS);
            assert_eq!(teb::last_error(), 0x7173);
            assert_eq!(WaitForSingleObject(conn_ev1, 0), WAIT_TIMEOUT);
            assert_eq!(composition::NtDCompositionDestroyChannel(ch1), STATUS_SUCCESS);
            assert_eq!(composition::NtDCompositionCreateChannel(&mut ch1, &mut sz1, &mut map1), 0);
            let cid1 = ch1 as u32;
            assert_eq!(NtDCompositionSetChannelCommitCompletionEvent(cid1, ch_ev, 0), 0);
            assert_eq!(NtDCompositionNotifySuperWetInkWork(cid1), STATUS_SUCCESS);
            assert_eq!(WaitForSingleObject(conn_ev1, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(conn_ev1, 0), WAIT_TIMEOUT);
            assert_eq!(composition::channel_batch_id(cid1), Some(0));
            assert_eq!(WaitForSingleObject(ch_ev, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(sync_h, 0), WAIT_TIMEOUT);

            assert_eq!(NtDCompositionNotifySuperWetInkWork(cid2), STATUS_SUCCESS);
            assert_eq!(WaitForSingleObject(conn_ev1, 0), WAIT_TIMEOUT);

            // Cross-thread consumer blocked on conn_ev1 wakes when cid1 notifies work.
            let ev1_addr = conn_ev1 as usize;
            let (ready_tx, ready_rx) = std::sync::mpsc::channel();
            let waiter = std::thread::spawn(move || {
                ready_tx.send(()).unwrap();
                WaitForSingleObject(ev1_addr as HANDLE, 5_000)
            });
            ready_rx.recv().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
            teb::set_last_error(0x7174);
            assert_eq!(NtDCompositionNotifySuperWetInkWork(cid1), STATUS_SUCCESS);
            assert_eq!(teb::last_error(), 0x7174);
            assert_eq!(waiter.join().unwrap(), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(conn_ev1, 0), WAIT_TIMEOUT);

            // Destroying the connection clears its event; live channel still succeeds without signaling conn_ev1.
            assert_eq!(NtDCompositionDestroyConnection(conn1), STATUS_SUCCESS);
            assert_eq!(NtDCompositionNotifySuperWetInkWork(cid1), STATUS_SUCCESS);
            assert_eq!(WaitForSingleObject(conn_ev1, 0), WAIT_TIMEOUT);

            // Connection created with NULL event returns STATUS_SUCCESS without signaling old event.
            let mut conn2: HANDLE = null_mut();
            assert_eq!(
                NtDCompositionCreateConnection(0, null_mut(), &mut conn2),
                STATUS_SUCCESS
            );
            assert_eq!(NtDCompositionNotifySuperWetInkWork(cid1), STATUS_SUCCESS);
            assert_eq!(WaitForSingleObject(conn_ev1, 0), WAIT_TIMEOUT);
            assert_ne!(CloseHandle(conn2), 0);

            // A replacement peer accepts notifications only from its own channel.
            let mut conn3: HANDLE = null_mut();
            assert_eq!(
                NtDCompositionCreateConnection(1, conn_ev2, &mut conn3),
                STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(conn_ev2, 0), WAIT_TIMEOUT);
            assert_eq!(NtDCompositionNotifySuperWetInkWork(cid1), STATUS_SUCCESS);
            assert_eq!(WaitForSingleObject(conn_ev2, 0), WAIT_TIMEOUT);
            assert_eq!(composition::NtDCompositionDestroyChannel(ch2), STATUS_SUCCESS);
            assert_eq!(composition::NtDCompositionCreateChannel(&mut ch2, &mut sz2, &mut map2), 0);
            let cid2 = ch2 as u32;
            assert_eq!(NtDCompositionNotifySuperWetInkWork(cid2), STATUS_SUCCESS);
            assert_eq!(WaitForSingleObject(conn_ev2, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(conn_ev2, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(conn_ev1, 0), WAIT_TIMEOUT);
            assert_ne!(ResetEvent(conn_ev2), 0);

            // Destroying ch1 rejects future cid1 notifications with STATUS_ACCESS_DENIED while ch2 stays live.
            teb::set_last_error(0x7175);
            assert_eq!(composition::NtDCompositionDestroyChannel(ch1), STATUS_SUCCESS);
            assert_eq!(
                NtDCompositionNotifySuperWetInkWork(cid1),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(teb::last_error(), 0x7175);
            assert_eq!(WaitForSingleObject(conn_ev2, 0), WAIT_TIMEOUT);

            assert_eq!(NtDCompositionNotifySuperWetInkWork(cid2), STATUS_SUCCESS);
            assert_eq!(teb::last_error(), 0x7175);
            assert_eq!(WaitForSingleObject(conn_ev2, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(ch_ev, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(sync_h, 0), WAIT_TIMEOUT);

            assert_eq!(composition::NtDCompositionDestroyChannel(ch2), STATUS_SUCCESS);
            assert_eq!(NtDCompositionDestroyConnection(conn3), STATUS_SUCCESS);
            assert_ne!(CloseHandle(sync_h), 0);
            assert_ne!(CloseHandle(ch_ev), 0);
            assert_ne!(CloseHandle(conn_ev1), 0);
            assert_ne!(CloseHandle(conn_ev2), 0);
        }
    }
}
