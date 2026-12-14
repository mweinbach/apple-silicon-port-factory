//! Guest-local DirectComposition connection, shared-section, synchronization-object,
//! and channel commit-completion-event syscalls (`win32u.dll`).
//!
//! # Exports (6)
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
//! - `NtDCompositionCommitSynchronizationObject`: commits and signals a
//!   `DCompSynchronizationObject` once, waking any waiters on the sync handle,
//!   signaling the active connection's event wrapper (if any), and signaling
//!   registered channel commit-completion events.
//! - `NtDCompositionSetChannelCommitCompletionEvent`: binds, replaces, or clears
//!   a Win32 event handle on a live composition channel (`flags != 0` signals
//!   immediately because local channels hold no unretired pending batches).
//!
//! # Primary sources
//! - Wine 12.0-rc2 `dlls/win32u/win32u.spec` (`@ stub -syscall` entries).
//! - System Informer `phnt/include/ntuser.h` (`NtDCompositionCreateConnection`,
//!   `NtDCompositionDestroyConnection`, `NtDCompositionCreateAndBindSharedSection`,
//!   `NtDCompositionCreateSynchronizationObject`,
//!   `NtDCompositionCommitSynchronizationObject`,
//!   `NtDCompositionSetChannelCommitCompletionEvent`).
//! - Windows `win32kbase.sys` PDB symbols:
//!   - `?CreateAndBindSharedSection@CApplicationChannel@DirectComposition@@QEAAJI_KPEAPEAX@Z`
//!   - `?SetCommitCompletionEvent@CApplicationChannel@DirectComposition@@QEAAJPEAX_N@Z`
//!   - `?ResolveHandle@SynchronizationObject@DirectComposition@@KAJPEAXKDPEAPEAU12@@Z`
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

use super::composition;
use crate::handles::{self, KObject, WaitGuard, Waitable};
use crate::kernel32::{file, memory};
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER,
    STATUS_NO_MEMORY, STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS, STATUS_UNSUCCESSFUL,
};
use crate::teb;
use crate::types::{err, BOOL, HANDLE, NTSTATUS};
use std::any::Any;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

const SHARED_SECTION_PAGE: usize = 0x1000;
const MAX_SHARED_SECTION_SIZE: usize = 64 * 1024 * 1024;
const SEC_COMMIT: u32 = 0x0800_0000;
const SECTION_ALL_ACCESS: u32 = 0x000f_001f;

struct DCompConnectionObject {
    id: u64,
    event: Mutex<Option<Arc<handles::Event>>>,
}

impl DCompConnectionObject {
    fn clear_event(&self) {
        *self.event.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn event(&self) -> Option<Arc<handles::Event>> {
        self.event
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(Arc::clone)
    }
}

impl KObject for DCompConnectionObject {
    fn type_name(&self) -> &'static str {
        "DCompConnection"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn on_handle_close(&self) {
        self.clear_event();
        release_active_connection(self.id);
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

    pub(super) fn wake_waiters(&self) {
        handles::notify_object_key(Waitable::wait_key(self), usize::MAX);
        signal_active_connection_event();
    }

    pub(super) fn commit(&self) -> bool {
        if !self.mark_committed() {
            return false;
        }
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

static ACTIVE_CONNECTION: LazyLock<Mutex<Option<Arc<DCompConnectionObject>>>> =
    LazyLock::new(Default::default);
static NEXT_CONNECTION_ID: AtomicU64 = AtomicU64::new(1);

pub(super) fn active_connection_id() -> u64 {
    ACTIVE_CONNECTION.lock().unwrap_or_else(|e| e.into_inner())
        .as_ref().map_or(0, |connection| connection.id)
}

fn release_active_connection(id: u64) {
    let mut active = ACTIVE_CONNECTION.lock().unwrap_or_else(|e| e.into_inner());
    if active.as_ref().is_some_and(|cur| cur.id == id) {
        *active = None;
    }
}

fn signal_active_connection_event() {
    let conn = ACTIVE_CONNECTION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(Arc::clone);
    if let Some(conn) = conn {
        if let Some(ev) = conn.event() {
            ev.set();
        }
    }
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
    let _option = connection_option != 0;
    if connection.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !memory::guest_io_accessible(connection as usize, std::mem::size_of::<HANDLE>(), true) {
        return STATUS_ACCESS_VIOLATION;
    }

    let event = if event_argument.is_null() {
        None
    } else if let Some(ev) = handles::get_as::<handles::Event>(event_argument) {
        Some(ev)
    } else if handles::get(event_argument).is_some() {
        return STATUS_OBJECT_TYPE_MISMATCH;
    } else {
        return STATUS_INVALID_HANDLE;
    };

    let (conn_obj, handle) = {
        let mut active = ACTIVE_CONNECTION.lock().unwrap_or_else(|e| e.into_inner());
        if active.is_some() {
            return STATUS_ACCESS_DENIED;
        }
        let id = NEXT_CONNECTION_ID.fetch_add(1, Ordering::Relaxed);
        let obj = Arc::new(DCompConnectionObject {
            id,
            event: Mutex::new(event),
        });
        let handle = handles::insert(Arc::clone(&obj) as Arc<dyn KObject>);
        *active = Some(Arc::clone(&obj));
        (obj, handle)
    };

    if memory::write_guest_io_bytes(connection.cast(), &(handle as usize).to_le_bytes()).is_err() {
        conn_obj.clear_event();
        release_active_connection(conn_obj.id);
        handles::close(handle);
        return STATUS_ACCESS_VIOLATION;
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
    conn.clear_event();
    release_active_connection(conn.id);
    if !handles::close(connection) {
        return STATUS_INVALID_HANDLE;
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

/// Commits and signals a guest-local DirectComposition synchronization object,
/// waking waiters on the object and notifying any active connection event
/// wrapper. A standalone sync object has no channel.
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
    if !sync_obj.commit() {
        return STATUS_INVALID_PARAMETER;
    }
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
        let mut active = ACTIVE_CONNECTION.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(conn) = active.take() {
            conn.clear_event();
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

            // Connection event is unsignaled until a synchronization commit occurs.
            assert_eq!(WaitForSingleObject(conn_ev, 0), WAIT_TIMEOUT);
            teb::set_last_error(0x4143);
            assert_eq!(
                NtDCompositionCommitSynchronizationObject(sync_h),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x4143);
            assert_eq!(WaitForSingleObject(conn_ev, 0), WAIT_OBJECT_0);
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
            assert_eq!(composition::commit_channel(cid, None), Ok(1));
            assert_eq!(WaitForSingleObject(ev2, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(ev1, 0), WAIT_TIMEOUT);

            // Double-commit on the same sync object is rejected.
            teb::set_last_error(0x6166);
            assert_eq!(
                NtDCompositionCommitSynchronizationObject(sync_h),
                STATUS_INVALID_PARAMETER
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
            assert_eq!(composition::commit_channel(cid, None), Ok(2));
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
}
