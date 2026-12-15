//! Guest-local DWM vertical-blank events and sync-refresh wait targets.
//!
//! # Primary references (`dxgkrnl.sys` AMD64 26100.863)
//! - `NtGdiDdDDIGetDWMVerticalBlankEvent` (`0x1c0412c20`),
//!   `DxgkGetDWMVerticalBlankEventInternal` (`0x1c0412d4c`),
//!   `ADAPTER_DISPLAY::GetVBlankEvent` (`0x1c018b6f0`),
//!   `DISPLAY_SOURCE::Initialize` (`0x1c018b7ac`): captures a 24-byte
//!   `D3DKMT_GETDWMVERTICALBLANKEVENT` (`{hAdapter, hDevice?, VidPnSourceId,
//!   phEvent}`), gates on the DWM process (`STATUS_ACCESS_DENIED`), validates
//!   adapter/source/device, opens a separate user handle with access
//!   `0x0010_0002` (`SYNCHRONIZE | EVENT_MODIFY_STATE`) to the source's
//!   manual-reset (`NotificationEvent`, initially unsignaled) event, and
//!   writes the handle to `*phEvent`.
//! - `NtGdiDdDDISetSyncRefreshCountWaitTarget` (`0x1c028c690`),
//!   `DxgkSetSyncRefreshCountWaitTargetInternal` (`0x1c028c7ec`),
//!   `ADAPTER_DISPLAY::SetSyncRefreshCountWaitTarget` (`0x1c028d228`),
//!   `ADAPTER_DISPLAY::SetSyncRefreshCountWaitTargetNonPaged` (`0x1c003c5d4`),
//!   `ADAPTER_DISPLAY::SignalVerticalBlankEvent` (`0x1c000fcb8`): captures a
//!   16-byte `D3DKMT_SETSYNCREFRESHCOUNTWAITTARGET` (`{hAdapter, hDevice?,
//!   VidPnSourceId, TargetSyncRefreshCount}`), resets the event, immediately
//!   signals when `target != 0 && target <= last_count`, and otherwise arms
//!   signaling on the next tick (`target == 0`) or when the refresh count
//!   reaches `target`.
//!
//! # Documented limits
//! - Events, refresh pacing (`crate::dxgi::adapter`), and compositor peer
//!   generations (`win32u::dconn::PeerLease`) are strictly guest-local.
//! - At most one shared short-lived worker thread runs while any live display
//!   source is armed, exiting as soon as all live targets complete or cancel.
//! - Lock order: `dconn::SESSION` before `VBLANK`. No VM probes, handle-table
//!   mutations, display queries, or blocking waits run while holding `VBLANK`.

use super::super::dconn::PeerLease;
use super::{
    adapter, dxgi, registry, status, Result, ACCESS_DENIED, INVALID, NO_MEMORY,
};
use crate::handles::{self, Event};
use crate::kernel32::guest::{self as kguest, OutputBatch};
use crate::thread::{defer_lock, TerminateDeferGuard};
use crate::types::{HANDLE, NTSTATUS};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

const GET_VBLANK_EVENT_SIZE: usize = 24;
const SET_WAIT_TARGET_SIZE: usize = 16;
// dxgkrnl 0x1c0412ca2: ObOpenObjectByPointer(..., 0x100002, ...).
const VBLANK_EVENT_ACCESS: u32 = handles::EVENT_SYNCHRONIZE | handles::EVENT_MODIFY_STATE;

struct SourceVBlank {
    event: Arc<Event>,
    target: u32,
    last_count: u32,
    refresh_hz: u32,
    armed: bool,
    armed_at_seq: u64,
}

#[derive(Default)]
struct VBlankState {
    generation: u64,
    arm_seq: u64,
    worker_running: bool,
    sources: HashMap<u32, SourceVBlank>,
}

impl VBlankState {
    fn ensure_source(&mut self, monitor_id: u32, refresh_hz: u32) -> Result<&mut SourceVBlank> {
        if !self.sources.contains_key(&monitor_id) {
            self.sources.try_reserve(1).map_err(|_| NO_MEMORY)?;
            self.sources.insert(
                monitor_id,
                SourceVBlank {
                    // dxgkrnl 0x1c018b7ac: NotificationEvent (manual-reset), InitialState = FALSE.
                    event: Arc::new(Event::new(true, false, None)),
                    target: 0,
                    last_count: 0,
                    refresh_hz,
                    armed: false,
                    armed_at_seq: 0,
                },
            );
        }
        Ok(self.sources.get_mut(&monitor_id).expect("source present"))
    }
}

static VBLANK: LazyLock<Mutex<VBlankState>> = LazyLock::new(Default::default);

// Same 10 MHz time base as DXGI frame_statistics, at this source's rate.
fn refresh_count(hz: u32) -> u32 {
    let time = crate::kernel32::time::interrupt_time_100ns();
    (u128::from(time) * u128::from(hz) / 10_000_000) as u32
}

fn resolve_target(h_adapter: u32, h_device: u32, source: u32) -> Result<(u64, u32, u32)> {
    let luid = adapter::current_luid(h_adapter)?;
    let generation = defer_lock(&VBLANK).generation;
    // Source bounds (4130bf, 28cecb) precede the stopped-device check.
    let live = crate::macos::display::monitors();
    let monitor = live.get(source as usize).ok_or(INVALID)?;
    if h_device != 0 {
        let table = registry();
        let dev = table.device(h_device)?;
        if dev.luid != luid {
            return Err(INVALID);
        }
    }
    Ok((generation, monitor.id, monitor.refresh_hz.max(1)))
}

struct WorkerGuard {
    armed: bool,
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        if self.armed {
            defer_lock(&VBLANK).worker_running = false;
        }
    }
}

fn worker_loop() {
    let mut guard = WorkerGuard { armed: true };
    loop {
        let wait_target = {
            let mut state = defer_lock(&VBLANK);
            let next = state
                .sources
                .iter()
                .filter(|(_, src)| src.armed)
                .map(|(&id, src)| (id, src.refresh_hz))
                .max_by_key(|&(_, hz)| hz);
            let Some((monitor_id, refresh_hz)) = next else {
                state.worker_running = false;
                guard.armed = false;
                return;
            };
            (monitor_id, refresh_hz, state.generation, state.arm_seq)
        };

        let (monitor_id, refresh_hz, generation, tick_seq) = wait_target;
        dxgi::vblank::wait(monitor_id, refresh_hz);

        let mut state = defer_lock(&VBLANK);
        if state.generation != generation {
            continue;
        }
        for src in state.sources.values_mut() {
            if !src.armed || src.armed_at_seq > tick_seq {
                continue;
            }
            let count = refresh_count(src.refresh_hz);
            // A display-link wakeup can precede the next boundary of our
            // guest refresh clock. Target zero also requires a new count.
            if count == src.last_count {
                continue;
            }
            src.last_count = count;
            // dxgkrnl 0x1c000fd8b: target 0 signals on the next vblank tick
            // after arming; non-zero targets signal once refresh_count >= target.
            if src.target <= src.last_count {
                src.armed = false;
                src.event.set();
            }
        }
    }
}

fn spawn_vblank_worker() -> Result {
    if let Err(err) = std::thread::Builder::new()
        .name("kmt-vblank".into())
        .spawn(worker_loop)
    {
        log::warn!("win32u: failed to spawn kmt-vblank worker: {err}");
        return Err(NO_MEMORY);
    }
    Ok(())
}

/// Revoke the active compositor peer generation and disarm all VBlank wait
/// targets. Safe to call while holding `dconn::SESSION` (lock order:
/// `SESSION` before `VBLANK`).
pub(crate) fn disconnect() {
    let mut state = defer_lock(&VBLANK);
    state.generation = state.generation.wrapping_add(1);
    // The event belongs to DISPLAY_SOURCE, not the compositor. Existing
    // grants and signal state survive disconnect, but local waits stop.
    for source in state.sources.values_mut() {
        source.armed = false;
    }
}

pub(crate) fn topology_changed() {
    let mut state = defer_lock(&VBLANK);
    state.generation = state.generation.wrapping_add(1);
    state.sources.clear();
}

unsafe fn get_dwm_vblank_event(p: *const u8) -> Result {
    let raw = kguest::read::<GET_VBLANK_EVENT_SIZE>(p).map_err(|_| INVALID)?;
    let h_adapter = u32::from_le_bytes(raw[0..4].try_into().unwrap());
    let h_device = u32::from_le_bytes(raw[4..8].try_into().unwrap());
    let source = u32::from_le_bytes(raw[8..12].try_into().unwrap());
    let ph_event = usize::from_le_bytes(raw[16..24].try_into().unwrap());

    let peer = PeerLease::capture().ok_or(ACCESS_DENIED)?;
    let (generation, monitor_id, refresh_hz) = resolve_target(h_adapter, h_device, source)?;
    let out = OutputBatch::capture([(ph_event, std::mem::size_of::<HANDLE>())]).ok_or(INVALID)?;

    let _defer = TerminateDeferGuard::enter();
    let event = {
        let Some(_session) = peer.lock() else {
            return Err(ACCESS_DENIED);
        };
        let mut state = defer_lock(&VBLANK);
        if generation != state.generation {
            return Err(INVALID);
        }
        state.ensure_source(monitor_id, refresh_hz)?.event.clone()
    };

    let handle = handles::insert_with_flags(
        event.clone(),
        handles::event_flags(VBLANK_EVENT_ACCESS),
    );
    let Some(_session) = peer.lock() else {
        handles::close_owned(handle, &*event);
        return Err(ACCESS_DENIED);
    };
    let live = defer_lock(&VBLANK).sources.get(&monitor_id)
        .is_some_and(|source| Arc::ptr_eq(&source.event, &event));
    if !live || !out.publish([&(handle as usize).to_le_bytes()]) {
        drop(_session);
        handles::close_owned(handle, &*event);
        return Err(INVALID);
    }
    Ok(())
}

unsafe fn set_sync_refresh_count_wait_target(p: *const u8) -> Result {
    let raw = kguest::read::<SET_WAIT_TARGET_SIZE>(p).map_err(|_| INVALID)?;
    let h_adapter = u32::from_le_bytes(raw[0..4].try_into().unwrap());
    let h_device = u32::from_le_bytes(raw[4..8].try_into().unwrap());
    let source = u32::from_le_bytes(raw[8..12].try_into().unwrap());
    let target = u32::from_le_bytes(raw[12..16].try_into().unwrap());

    let peer = PeerLease::capture().ok_or(ACCESS_DENIED)?;
    let (generation, monitor_id, refresh_hz) = resolve_target(h_adapter, h_device, source)?;
    let _defer = TerminateDeferGuard::enter();
    {
        let Some(_session) = peer.lock() else {
            return Err(ACCESS_DENIED);
        };
        let mut state = defer_lock(&VBLANK);
        if generation != state.generation {
            return Err(INVALID);
        }
        let now_count = refresh_count(refresh_hz);
        let arm = target == 0 || target > now_count;
        state.ensure_source(monitor_id, refresh_hz)?;
        // Serialize worker creation with other arm requests. If spawning
        // fails, neither a previous target nor a signal is consumed.
        if arm && !state.worker_running {
            spawn_vblank_worker()?;
            state.worker_running = true;
        }
        let next_seq = state.arm_seq.wrapping_add(1);
        let src = state.ensure_source(monitor_id, refresh_hz)?;
        src.refresh_hz = refresh_hz;
        src.last_count = now_count;
        // dxgkrnl 0x1c003c5d4: always reset first; target 0 arms next tick;
        // non-zero target <= current count signals immediately.
        src.event.reset();
        src.target = target;
        src.armed = arm;
        if !arm {
            src.event.set();
        } else {
            src.armed_at_seq = next_seq;
            state.arm_seq = next_seq;
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIGetDWMVerticalBlankEvent(p: *const u8) -> NTSTATUS {
    status(get_dwm_vblank_event(p))
}

pub unsafe extern "win64" fn NtGdiDdDDISetSyncRefreshCountWaitTarget(p: *const u8) -> NTSTATUS {
    status(set_sync_refresh_count_wait_target(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handles::CURRENT_PROCESS;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::kernel32::threads::{DuplicateHandle, ResetEvent, SetEvent, WaitForSingleObject};
    use crate::misc::win32u::dconn::{
        NtDCompositionCreateConnection, NtDCompositionDestroyConnection,
    };
    use crate::ntdll::{NtCompareObjects, NtQueryEvent};
    use crate::types::{FALSE, TRUE};
    use std::ptr::{null, null_mut};
    use std::time::{Duration, Instant};

    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 0x102;
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    fn current_refresh_count() -> u32 {
        dxgi::frame_statistics(0, 0).sync_refresh_count
    }

    struct DwmPeer(HANDLE);

    impl DwmPeer {
        unsafe fn connect() -> Self {
            let mut h = null_mut();
            assert_eq!(
                NtDCompositionCreateConnection(TRUE, null_mut(), &mut h),
                super::super::STATUS_SUCCESS
            );
            Self(h)
        }

        unsafe fn close(mut self) {
            if !self.0.is_null() {
                assert_eq!(
                    NtDCompositionDestroyConnection(self.0),
                    super::super::STATUS_SUCCESS
                );
                self.0 = null_mut();
            }
        }
    }

    impl Drop for DwmPeer {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = NtDCompositionDestroyConnection(self.0);
                }
                self.0 = null_mut();
            }
        }
    }

    struct OpenAdapter(u32);

    impl OpenAdapter {
        unsafe fn open() -> Option<Self> {
            let luid = dxgi::adapter_luid();
            if luid == 0 {
                return None;
            }
            let mut pkt = [luid as u32, (luid >> 32) as u32, u32::MAX];
            assert_eq!(
                adapter::open_from_luid(pkt.as_mut_ptr().cast()),
                super::super::STATUS_SUCCESS
            );
            Some(Self(pkt[2]))
        }
    }

    impl Drop for OpenAdapter {
        fn drop(&mut self) {
            unsafe {
                let _ = adapter::NtGdiDdDDICloseAdapter((&self.0 as *const u32).cast());
            }
        }
    }

    struct OwnedDevice(u32);

    impl OwnedDevice {
        unsafe fn create(h_adapter: u32) -> Self {
            let mut pkt = [0u8; 64];
            pkt[0..4].copy_from_slice(&h_adapter.to_le_bytes());
            assert_eq!(
                super::super::NtGdiDdDDICreateDevice(pkt.as_mut_ptr()),
                super::super::STATUS_SUCCESS
            );
            let h_device = u32::from_le_bytes(pkt[12..16].try_into().unwrap());
            Self(h_device)
        }
    }

    impl Drop for OwnedDevice {
        fn drop(&mut self) {
            unsafe {
                let _ = super::super::NtGdiDdDDIDestroyDevice((&self.0 as *const u32).cast());
            }
        }
    }

    struct OwnedHandle(HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                handles::close(self.0);
                self.0 = null_mut();
            }
        }
    }

    fn worker_is_running() -> bool {
        defer_lock(&VBLANK).worker_running
    }

    fn wait_worker_idle(timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if !worker_is_running() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        !worker_is_running()
    }

    fn pack_get(h_adapter: u32, h_device: u32, source: u32, ph_event: *mut HANDLE) -> [u8; 24] {
        let mut buf = [0u8; 24];
        buf[0..4].copy_from_slice(&h_adapter.to_le_bytes());
        buf[4..8].copy_from_slice(&h_device.to_le_bytes());
        buf[8..12].copy_from_slice(&source.to_le_bytes());
        buf[16..24].copy_from_slice(&(ph_event as usize).to_le_bytes());
        buf
    }

    fn pack_set(h_adapter: u32, h_device: u32, source: u32, target: u32) -> [u8; 16] {
        let mut buf = [0u8; 16];
        buf[0..4].copy_from_slice(&h_adapter.to_le_bytes());
        buf[4..8].copy_from_slice(&h_device.to_le_bytes());
        buf[8..12].copy_from_slice(&source.to_le_bytes());
        buf[12..16].copy_from_slice(&target.to_le_bytes());
        buf
    }

    #[test]
    fn dwm_gate_validation_watched_output_and_0x100002_event_rights() {
        unsafe {
            topology_changed();
            assert!(wait_worker_idle(Duration::from_millis(500)));

            // Invalid input pointers fail before DWM gate.
            assert_eq!(NtGdiDdDDIGetDWMVerticalBlankEvent(null()), INVALID);
            assert_eq!(NtGdiDdDDISetSyncRefreshCountWaitTarget(null()), INVALID);

            // Disconnected caller is denied.
            let mut out = null_mut();
            let get_pkt = pack_get(0, 0, 0, &mut out);
            let set_pkt = pack_set(0, 0, 0, 0);
            assert_eq!(NtGdiDdDDIGetDWMVerticalBlankEvent(get_pkt.as_ptr()), ACCESS_DENIED);
            assert_eq!(NtGdiDdDDISetSyncRefreshCountWaitTarget(set_pkt.as_ptr()), ACCESS_DENIED);

            let peer = DwmPeer::connect();
            assert_eq!(NtGdiDdDDIGetDWMVerticalBlankEvent(get_pkt.as_ptr()), INVALID);
            assert_eq!(NtGdiDdDDISetSyncRefreshCountWaitTarget(set_pkt.as_ptr()), INVALID);

            let Some(adp) = OpenAdapter::open() else {
                peer.close();
                return;
            };
            let monitors = crate::macos::display::monitors();
            if monitors.is_empty() {
                peer.close();
                return;
            }
            let bad_source = monitors.len() as u32;
            let dev = OwnedDevice::create(adp.0);

            // Out-of-range VidPnSourceId and bogus hDevice return INVALID.
            let bad_src_get = pack_get(adp.0, dev.0, bad_source, &mut out);
            let bad_src_set = pack_set(adp.0, dev.0, bad_source, 0);
            assert_eq!(NtGdiDdDDIGetDWMVerticalBlankEvent(bad_src_get.as_ptr()), INVALID);
            assert_eq!(NtGdiDdDDISetSyncRefreshCountWaitTarget(bad_src_set.as_ptr()), INVALID);

            let bad_dev_get = pack_get(adp.0, 0xdead_beef, 0, &mut out);
            let bad_dev_set = pack_set(adp.0, 0xdead_beef, 0, 0);
            assert_eq!(NtGdiDdDDIGetDWMVerticalBlankEvent(bad_dev_get.as_ptr()), INVALID);
            assert_eq!(NtGdiDdDDISetSyncRefreshCountWaitTarget(bad_dev_set.as_ptr()), INVALID);

            // Watched output failures (null, unmapped, read-only) do not leak handles.
            let before = handles::live_count();
            let null_out = pack_get(adp.0, 0, 0, null_mut());
            assert_eq!(NtGdiDdDDIGetDWMVerticalBlankEvent(null_out.as_ptr()), INVALID);
            let unmapped_out = pack_get(adp.0, 0, 0, 1usize as *mut HANDLE);
            assert_eq!(NtGdiDdDDIGetDWMVerticalBlankEvent(unmapped_out.as_ptr()), INVALID);

            let ro_page = VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!ro_page.is_null());
            let mut old_prot = 0u32;
            assert_ne!(VirtualProtect(ro_page, 4096, PAGE_READONLY, &mut old_prot), FALSE);
            let ro_pkt = pack_get(adp.0, 0, 0, ro_page.cast());
            assert_eq!(NtGdiDdDDIGetDWMVerticalBlankEvent(ro_pkt.as_ptr()), INVALID);
            assert_ne!(VirtualFree(ro_page, 0, MEM_RELEASE), FALSE);
            assert_eq!(handles::live_count(), before);

            // Unaligned packet and unaligned phEvent succeed; two calls open distinct
            // handles to the same manual-reset event with exact 0x100002 grant.
            let mut raw_out1 = [0u8; 16];
            let ph1 = raw_out1.as_mut_ptr().add(1).cast::<HANDLE>();
            let mut raw_pkt1 = [0u8; 25];
            raw_pkt1[1..25].copy_from_slice(&pack_get(adp.0, 0, 0, ph1));
            assert_eq!(
                NtGdiDdDDIGetDWMVerticalBlankEvent(raw_pkt1.as_ptr().add(1)),
                super::super::STATUS_SUCCESS
            );
            let h1 = OwnedHandle(ph1.read_unaligned());
            assert!(!h1.0.is_null());

            let mut raw_h2 = null_mut();
            let pkt2 = pack_get(adp.0, dev.0, 0, &mut raw_h2);
            assert_eq!(
                NtGdiDdDDIGetDWMVerticalBlankEvent(pkt2.as_ptr()),
                super::super::STATUS_SUCCESS
            );
            let h2 = OwnedHandle(raw_h2);
            assert!(!h2.0.is_null());
            assert_ne!(h1.0, h2.0);
            assert_eq!(NtCompareObjects(h1.0, h2.0), super::super::STATUS_SUCCESS);
            assert_eq!(handles::event_grant(h1.0), Some(VBLANK_EVENT_ACCESS));
            assert_eq!(handles::event_grant(h2.0), Some(VBLANK_EVENT_ACCESS));

            // EVENT_QUERY_STATE (0x1) and elevation via DuplicateHandle are denied.
            let mut info = [0u8; 8];
            assert_eq!(NtQueryEvent(h1.0, 0, info.as_mut_ptr(), 8, null_mut()), ACCESS_DENIED);
            let mut elevated = null_mut();
            assert_eq!(
                DuplicateHandle(
                    CURRENT_PROCESS,
                    h1.0,
                    CURRENT_PROCESS,
                    &mut elevated,
                    0x001f_0003,
                    FALSE,
                    0,
                ),
                FALSE
            );
            assert!(elevated.is_null());

            // Initially unsignaled, manual-reset, and EVENT_MODIFY_STATE works.
            assert_eq!(WaitForSingleObject(h1.0, 0), WAIT_TIMEOUT);
            assert_ne!(SetEvent(h1.0), FALSE);
            assert_eq!(WaitForSingleObject(h1.0, 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(h2.0, 0), WAIT_OBJECT_0);
            assert_ne!(ResetEvent(h2.0), FALSE);
            assert_eq!(WaitForSingleObject(h1.0, 0), WAIT_TIMEOUT);
            assert!(!worker_is_running());

            // Stopped device returns REMOVED for valid source, INVALID for bad source.
            let stop_pkt = [dev.0, 0x8000_0006u32];
            assert_eq!(
                super::super::NtGdiDdDDIMarkDeviceAsError(stop_pkt.as_ptr().cast()),
                super::super::STATUS_SUCCESS
            );
            let mut out_stopped = null_mut();
            let stopped_get = pack_get(adp.0, dev.0, 0, &mut out_stopped);
            let stopped_set = pack_set(adp.0, dev.0, 0, 0);
            assert_eq!(
                NtGdiDdDDIGetDWMVerticalBlankEvent(stopped_get.as_ptr()),
                super::super::REMOVED
            );
            assert_eq!(
                NtGdiDdDDISetSyncRefreshCountWaitTarget(stopped_set.as_ptr()),
                super::super::REMOVED
            );
            let stopped_bad_src = pack_get(adp.0, dev.0, bad_source, &mut out_stopped);
            assert_eq!(NtGdiDdDDIGetDWMVerticalBlankEvent(stopped_bad_src.as_ptr()), INVALID);

            drop(h2);
            drop(h1);
            drop(dev);
            peer.close();
            assert!(wait_worker_idle(Duration::from_millis(500)));
        }
    }

    #[test]
    fn sync_refresh_target_immediate_zero_next_tick_and_future_count() {
        unsafe {
            disconnect();
            assert!(wait_worker_idle(Duration::from_millis(500)));

            let peer = DwmPeer::connect();
            let Some(adp) = OpenAdapter::open() else {
                peer.close();
                return;
            };
            if crate::macos::display::monitors().is_empty() {
                peer.close();
                return;
            }

            let mut raw_h = null_mut();
            let get_pkt = pack_get(adp.0, 0, 0, &mut raw_h);
            assert_eq!(
                NtGdiDdDDIGetDWMVerticalBlankEvent(get_pkt.as_ptr()),
                super::super::STATUS_SUCCESS
            );
            let h = OwnedHandle(raw_h);

            // Non-zero target <= current sync_refresh_count signals immediately without a worker.
            let now = current_refresh_count();
            if now > 0 {
                let imm = pack_set(adp.0, 0, 0, now);
                assert_eq!(
                    NtGdiDdDDISetSyncRefreshCountWaitTarget(imm.as_ptr()),
                    super::super::STATUS_SUCCESS
                );
                assert_eq!(WaitForSingleObject(h.0, 0), WAIT_OBJECT_0);
                assert_eq!(WaitForSingleObject(h.0, 0), WAIT_OBJECT_0);
                assert!(!worker_is_running());
            }

            // Target 0 resets an already-signaled event and signals on the next vblank tick.
            let before = current_refresh_count();
            let next_tick = pack_set(adp.0, 0, 0, 0);
            assert_eq!(
                NtGdiDdDDISetSyncRefreshCountWaitTarget(next_tick.as_ptr()),
                super::super::STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(h.0, 1500), WAIT_OBJECT_0);
            assert_ne!(current_refresh_count(), before);
            assert_eq!(WaitForSingleObject(h.0, 0), WAIT_OBJECT_0);
            assert!(wait_worker_idle(Duration::from_millis(500)));

            // Future target waits until actual dxgi::adapter sync_refresh_count reaches it.
            let base = current_refresh_count();
            let future_target = base.saturating_add(3);
            let mut unaligned_set = [0u8; 17];
            unaligned_set[1..17].copy_from_slice(&pack_set(adp.0, 0, 0, future_target));
            assert_eq!(
                NtGdiDdDDISetSyncRefreshCountWaitTarget(unaligned_set.as_ptr().add(1)),
                super::super::STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(h.0, 0), WAIT_TIMEOUT);
            assert_eq!(WaitForSingleObject(h.0, 2000), WAIT_OBJECT_0);
            assert!(current_refresh_count() >= future_target);
            assert_eq!(WaitForSingleObject(h.0, 0), WAIT_OBJECT_0);
            assert!(wait_worker_idle(Duration::from_millis(500)));

            drop(h);
            peer.close();
        }
    }

    #[test]
    fn only_monitor_teardown_replaces_the_event_and_both_teardowns_stop_worker() {
        unsafe {
            disconnect();
            assert!(wait_worker_idle(Duration::from_millis(500)));

            let peer1 = DwmPeer::connect();
            let Some(adp) = OpenAdapter::open() else {
                peer1.close();
                return;
            };
            let monitors = crate::macos::display::monitors();
            if monitors.is_empty() {
                peer1.close();
                return;
            }

            let mut raw_h1 = null_mut();
            let get1 = pack_get(adp.0, 0, 0, &mut raw_h1);
            assert_eq!(
                NtGdiDdDDIGetDWMVerticalBlankEvent(get1.as_ptr()),
                super::super::STATUS_SUCCESS
            );
            let h1 = OwnedHandle(raw_h1);

            // Arm a far-future target, then cancel via monitor teardown.
            let far = current_refresh_count().saturating_add(50_000);
            let far_pkt = pack_set(adp.0, 0, 0, far);
            assert_eq!(
                NtGdiDdDDISetSyncRefreshCountWaitTarget(far_pkt.as_ptr()),
                super::super::STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(h1.0, 0), WAIT_TIMEOUT);
            assert!(worker_is_running());

            topology_changed();
            assert!(wait_worker_idle(Duration::from_millis(500)));
            assert_eq!(WaitForSingleObject(h1.0, 0), WAIT_TIMEOUT);

            // Re-acquiring after monitor teardown produces a new event; ticking it
            // does not signal the revoked handle.
            let mut raw_h2 = null_mut();
            let get2 = pack_get(adp.0, 0, 0, &mut raw_h2);
            assert_eq!(
                NtGdiDdDDIGetDWMVerticalBlankEvent(get2.as_ptr()),
                super::super::STATUS_SUCCESS
            );
            let h2 = OwnedHandle(raw_h2);
            assert_ne!(NtCompareObjects(h1.0, h2.0), super::super::STATUS_SUCCESS);

            let next_tick = pack_set(adp.0, 0, 0, 0);
            assert_eq!(
                NtGdiDdDDISetSyncRefreshCountWaitTarget(next_tick.as_ptr()),
                super::super::STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(h2.0, 1500), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(h1.0, 0), WAIT_TIMEOUT);
            assert!(wait_worker_idle(Duration::from_millis(500)));

            // Disconnect cancels the local wait without destroying the source event.
            let far2 = current_refresh_count().saturating_add(50_000);
            let far2_pkt = pack_set(adp.0, 0, 0, far2);
            assert_eq!(
                NtGdiDdDDISetSyncRefreshCountWaitTarget(far2_pkt.as_ptr()),
                super::super::STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(h2.0, 0), WAIT_TIMEOUT);
            assert!(worker_is_running());

            peer1.close();
            assert!(wait_worker_idle(Duration::from_millis(500)));
            assert_eq!(WaitForSingleObject(h2.0, 0), WAIT_TIMEOUT);
            assert_eq!(NtGdiDdDDIGetDWMVerticalBlankEvent(get2.as_ptr()), ACCESS_DENIED);
            assert_eq!(NtGdiDdDDISetSyncRefreshCountWaitTarget(next_tick.as_ptr()), ACCESS_DENIED);

            let peer2 = DwmPeer::connect();
            let mut raw_h3 = null_mut();
            let get3 = pack_get(adp.0, 0, 0, &mut raw_h3);
            assert_eq!(
                NtGdiDdDDIGetDWMVerticalBlankEvent(get3.as_ptr()),
                super::super::STATUS_SUCCESS
            );
            let h3 = OwnedHandle(raw_h3);
            assert_eq!(NtCompareObjects(h2.0, h3.0), super::super::STATUS_SUCCESS);

            assert_eq!(
                NtGdiDdDDISetSyncRefreshCountWaitTarget(next_tick.as_ptr()),
                super::super::STATUS_SUCCESS
            );
            assert_eq!(WaitForSingleObject(h3.0, 1500), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(h2.0, 0), WAIT_OBJECT_0);
            assert!(wait_worker_idle(Duration::from_millis(500)));

            drop(h3);
            drop(h2);
            drop(h1);
            peer2.close();
        }
    }
}
