//! Guest-local FlipManager redirected monitored-fence waits (`win32u.dll`).
//!
//! # Exports (1)
//! - `NtGdiDdDDIPresentRedirected(p: *const u8) -> NTSTATUS`
//!   (`D3DKMT_PRESENT_REDIRECTED`, 0x460 B read-only)
//!
//! # Primary references
//! - Windows 10 `10.0.19041` AMD64 `dxgkrnl.sys` (PDB
//!   `2ED7A69FFB2CA660A90BB89542F2ED361`, `DxgkPresentRedirected` `0x284330` ->
//!   `0x65c84`) and `dxgmms2.sys` (`0x35a70` / `0x30a90`).
//! - Microsoft WDK `shared/d3dkmthk.h` (`D3DKMT_PRESENT_REDIRECTED`,
//!   `D3DKMT_PRESENTHISTORYTOKEN`, `D3DKMT_PRESENT_MODEL`,
//!   `D3DKMT_FLIPMANAGER_PRESENTHISTORYTOKEN`, `D3DKMT_PRESENT_REDIRECTED_FLAGS`).
//! - Wine 12 `dlls/win32u/win32u.spec` (LGPL-2.1-or-later) for syscall export name.
//!
//! # Documented limits & locking
//! - User-mode `D3DKMT_PM_REDIRECTED_FLIPMANAGER` (`Model == 9`) only, with
//!   `PresentAtQpc == 0`, `FlipManager.Flags == 0`, `Flags == 0`, `hSource == 0`,
//!   and `PrivateDriverDataSize == 0`.
//! - Performs an unsigned monitored-fence comparison (`current >= waited`):
//!   already-satisfied fences complete immediately; unsatisfied fences enqueue a
//!   bounded async wait (`MAX_PENDING_REDIRECTED = 1024`) completed in FIFO order
//!   by later CPU or GPU monitored-fence signals (`Registry::advance`). Never
//!   signals the waited fence.
//! - Lock order is strictly `KMT registry -> flip -> buffer`. The KMT registry
//!   lock is held continuously across validation, queue reservation,
//!   `flip110::mark_pending`, immediate or deferred `PendingFlip::complete`, and
//!   destruction revocation.

use super::*;
use crate::misc::win32u::flip110::{self, PendingFlip};
use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::sync::Arc;

// Microsoft WDK shared/d3dkmthk.h (x64, sizeof == 0x460):
//   +0x000  hSyncObj: D3DKMT_HANDLE (u32)
//   +0x004  hDevice: D3DKMT_HANDLE (u32)
//   +0x008  WaitedFenceValue: ULONGLONG (u64)
//   +0x010  PresentHistoryToken.Model: D3DKMT_PRESENT_MODEL (u32)
//   +0x020  PresentHistoryToken.Token.FlipManager.hPrivateData: HANDLE
//   +0x028  PresentHistoryToken.Token.FlipManager.PresentAtQpc: ULONGLONG (u64)
//   +0x030  PresentHistoryToken.Token.FlipManager.Flags: u32
//   +0x448  Flags: D3DKMT_PRESENT_REDIRECTED_FLAGS (u32)
//   +0x44c  hSource: D3DKMT_HANDLE (u32)
//   +0x450  PrivateDriverDataSize: UINT (u32)
const PRESENT_REDIRECTED_SIZE: usize = 0x460;
const OFF_SYNC_OBJ: usize = 0x000;
const OFF_DEVICE: usize = 0x004;
const OFF_WAITED_FENCE: usize = 0x008;
const OFF_MODEL: usize = 0x010;
const OFF_TOKEN: usize = 0x020;
const OFF_PRESENT_AT_QPC: usize = 0x028;
const OFF_FLIP_FLAGS: usize = 0x030;
const OFF_FLAGS: usize = 0x448;
const OFF_SOURCE: usize = 0x44c;
const OFF_PRIVATE_SIZE: usize = 0x450;

const MODEL_REDIRECTED_FLIPMANAGER: u32 = 9;

// D3DKMT_FLIPMANAGER_PRESENTHISTORYTOKENFLAGS:
//   bit 0 = Discard, bit 1 = PresentAt, bit 2 = hPrivateDataIsPointer (kernel-only).
const FLIP_FLAG_DISCARD: u32 = 1 << 0;
const FLIP_FLAG_PRESENT_AT: u32 = 1 << 1;
const FLIP_FLAG_USER_UNSUPPORTED: u32 = FLIP_FLAG_DISCARD | FLIP_FLAG_PRESENT_AT;

const MAX_PENDING_REDIRECTED: usize = 1024;

#[inline]
fn fence_reached(current: u64, waited: u64) -> bool {
    current >= waited
}

struct PendingRedirected {
    device: u32,
    sync_token: u32,
    fence: Arc<sync::Object>,
    waited: u64,
    flip: PendingFlip,
}

impl PendingRedirected {
    fn ready(&self) -> bool {
        fence_reached(self.fence.value.load(Ordering::Acquire), self.waited)
    }
}

/// Bounded FIFO queue of FlipManager redirected waits parked in `sync::Table`.
///
/// Every method runs while holding the KMT `Registry` lock, maintaining the
/// strict `KMT registry -> flip -> buffer` lock hierarchy.
#[derive(Default)]
pub(super) struct Queue {
    pending: VecDeque<PendingRedirected>,
}

impl Queue {
    fn reserve_slot(&mut self) -> Result {
        self.pending.retain(|wait| !wait.flip.retired());
        if self.pending.len() >= MAX_PENDING_REDIRECTED {
            return Err(NO_MEMORY);
        }
        self.pending.try_reserve(1).map_err(|_| NO_MEMORY)
    }

    fn push(&mut self, wait: PendingRedirected) {
        self.pending.push_back(wait);
    }

    pub(super) fn notify_ready(&mut self) {
        let count = self.pending.len();
        for _ in 0..count {
            let Some(wait) = self.pending.pop_front() else {
                break;
            };
            if wait.flip.retired() {
                drop(wait);
            } else if wait.ready() {
                wait.flip.complete();
            } else {
                self.pending.push_back(wait);
            }
        }
    }

    pub(super) fn revoke_sync(&mut self, token: u32) {
        self.pending
            .retain(|wait| wait.sync_token != token && !wait.flip.retired());
    }

    pub(super) fn revoke_device(&mut self, device: u32) {
        self.pending
            .retain(|wait| wait.device != device && !wait.flip.retired());
    }
}

unsafe fn present_redirected(p: *const u8) -> Result {
    packet(p, PRESENT_REDIRECTED_SIZE, false)?;

    // Snapshot all inspected packet fields once from guest memory before locking.
    let h_sync_obj = read::<u32>(p, OFF_SYNC_OBJ);
    let h_device = read::<u32>(p, OFF_DEVICE);
    let waited = read::<u64>(p, OFF_WAITED_FENCE);
    let model = read::<u32>(p, OFF_MODEL);
    let token = read::<HANDLE>(p, OFF_TOKEN);
    let present_at_qpc = read::<u64>(p, OFF_PRESENT_AT_QPC);
    let flip_flags = read::<u32>(p, OFF_FLIP_FLAGS);
    let flags = read::<u32>(p, OFF_FLAGS);
    let h_source = read::<u32>(p, OFF_SOURCE);
    let private_size = read::<u32>(p, OFF_PRIVATE_SIZE);

    if flags != 0 {
        return Err(INVALID);
    }
    match model {
        MODEL_REDIRECTED_FLIPMANAGER => {}
        1..=8 => return Err(unsupported("non-FlipManager redirected present model")),
        _ => return Err(INVALID),
    }
    // User mode may never pass kernel-only hPrivateDataIsPointer (bit 2) or reserved bits.
    if flip_flags & !FLIP_FLAG_USER_UNSUPPORTED != 0 {
        return Err(INVALID);
    }
    if flip_flags & FLIP_FLAG_USER_UNSUPPORTED != 0 {
        return Err(unsupported(
            "FlipManager Discard or PresentAt redirected present",
        ));
    }
    if present_at_qpc != 0 {
        return Err(INVALID);
    }
    if h_source != 0 || private_size != 0 {
        return Err(unsupported(
            "redirected present source allocation or private driver data",
        ));
    }

    let mut table = registry();
    let luid = table.device(h_device)?.luid;
    let fence = {
        let local = table.sync.local.get(&h_sync_obj).ok_or(INVALID)?;
        local.gpu_usable(h_device, luid, false)?;
        if !matches!(local.object.kind, sync::Kind::Monitored) {
            return Err(INVALID);
        }
        Arc::clone(&local.object)
    };
    if token.is_null() {
        return Err(INVALID);
    }

    let ready_now = fence_reached(fence.value.load(Ordering::Acquire), waited);
    if !ready_now {
        // Reclaim retired entries and reserve fallibly before mutating FlipManager state.
        table.sync.redirected.reserve_slot()?;
    }

    // Hold the KMT registry lock through mark_pending and immediate completion
    // (lock order: KMT registry -> flip -> buffer). Never signal the fence.
    let flip = flip110::mark_pending(token, luid)?;
    if ready_now || fence_reached(fence.value.load(Ordering::Acquire), waited) {
        flip.complete();
        return Ok(());
    }
    table.sync.redirected.push(PendingRedirected {
        device: h_device,
        sync_token: h_sync_obj,
        fence,
        waited,
        flip,
    });
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIPresentRedirected(p: *const u8) -> NTSTATUS {
    status(present_redirected(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory;
    use crate::teb;
    use crate::user32::TEST_SERIAL;
    use std::ptr::{null, null_mut};

    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_STRIDE: usize = 0x4000;

    unsafe fn open_adapter() -> Option<u32> {
        let luid = dxgi::adapter_luid();
        if luid == 0 {
            return None;
        }
        let mut pkt = [luid as u32, (luid >> 32) as u32, u32::MAX];
        assert_eq!(
            adapter::open_from_luid(pkt.as_mut_ptr().cast()),
            STATUS_SUCCESS
        );
        Some(pkt[2])
    }

    unsafe fn close_adapter(h_adapter: u32) {
        assert_eq!(
            adapter::NtGdiDdDDICloseAdapter(std::ptr::addr_of!(h_adapter).cast()),
            STATUS_SUCCESS
        );
    }

    unsafe fn make_device(h_adapter: u32) -> u32 {
        let mut buf = [0u8; 64];
        write(buf.as_mut_ptr(), 0, h_adapter);
        assert_eq!(NtGdiDdDDICreateDevice(buf.as_mut_ptr()), STATUS_SUCCESS);
        read::<u32>(buf.as_ptr(), 12)
    }

    unsafe fn destroy_device(device: u32) {
        assert_eq!(
            NtGdiDdDDIDestroyDevice(std::ptr::addr_of!(device).cast()),
            STATUS_SUCCESS
        );
    }

    unsafe fn make_context(device: u32) -> u32 {
        let mut buf = [0u8; 96];
        write(buf.as_mut_ptr(), 0, device);
        assert_eq!(NtGdiDdDDICreateContext(buf.as_mut_ptr()), STATUS_SUCCESS);
        read::<u32>(buf.as_ptr(), 32)
    }

    unsafe fn make_sync(device: u32, ty: u32, flags: u32, initial: u64) -> (u32, *const u64) {
        let mut buf = [0u8; 96];
        let p = buf.as_mut_ptr();
        write(p, 0, device);
        write(p, 8, ty);
        write(p, 12, flags);
        write(p, 16, initial);
        assert_eq!(NtGdiDdDDICreateSynchronizationObject2(p), STATUS_SUCCESS);
        (read::<u32>(p, 88), read::<*const u64>(p, 24))
    }

    unsafe fn init_model9_packet(
        p: *mut u8,
        sync_obj: u32,
        device: u32,
        waited: u64,
        token: HANDLE,
    ) {
        std::ptr::write_bytes(p, 0, PRESENT_REDIRECTED_SIZE);
        write(p, OFF_SYNC_OBJ, sync_obj);
        write(p, OFF_DEVICE, device);
        write(p, OFF_WAITED_FENCE, waited);
        write(p, OFF_MODEL, MODEL_REDIRECTED_FLIPMANAGER);
        write(p, OFF_TOKEN, token);
    }

    #[test]
    fn present_redirected_queue_is_send_sync_and_unsigned() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<PendingFlip>();
        assert_send_sync::<PendingRedirected>();
        assert_send_sync::<Queue>();

        assert!(fence_reached(0, 0));
        assert!(!fence_reached(0, 1));
        assert!(!fence_reached(0, u64::MAX));
        assert!(!fence_reached((1u64 << 63) - 1, 1u64 << 63));
        assert!(fence_reached(1u64 << 63, (1u64 << 63) - 1));
        assert!(fence_reached(u64::MAX, u64::MAX));
        assert!(fence_reached(u64::MAX, 0));
    }

    #[test]
    fn present_redirected_rejects_null_unmapped_and_straddling_packets() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            teb::set_last_error(0x4721);
            assert_eq!(NtGdiDdDDIPresentRedirected(null()), INVALID);
            assert_eq!(
                NtGdiDdDDIPresentRedirected(0x1000usize as *const u8),
                INVALID
            );

            let base = memory::VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!base.is_null());
            let page0 = base.cast::<u8>();
            let page1 = page0.add(PAGE_STRIDE);

            // Prepare non-overlapping Model=2 packets: one straddling page0 -> page1,
            // and one wholly inside page1.
            let straddle = page0.add(PAGE_STRIDE - 0x200);
            let in_page1 = page1.add(0x400);
            std::ptr::write_bytes(straddle, 0, PRESENT_REDIRECTED_SIZE);
            write(straddle, OFF_MODEL, 2u32);
            std::ptr::write_bytes(in_page1, 0, PRESENT_REDIRECTED_SIZE);
            write(in_page1, OFF_MODEL, 2u32);

            // Straddling into PAGE_NOACCESS fails packet probe with INVALID.
            let mut old_prot = 0u32;
            assert_ne!(
                memory::VirtualProtect(page1.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot),
                0
            );
            assert_eq!(NtGdiDdDDIPresentRedirected(straddle), INVALID);
            assert_eq!(NtGdiDdDDIPresentRedirected(in_page1), INVALID);

            // Read-only memory is accepted because the packet is input-only.
            assert_ne!(
                memory::VirtualProtect(page1.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                0
            );
            assert_eq!(NtGdiDdDDIPresentRedirected(straddle), UNSUPPORTED);
            assert_eq!(NtGdiDdDDIPresentRedirected(in_page1), UNSUPPORTED);

            assert_ne!(
                memory::VirtualProtect(page1.cast(), PAGE_STRIDE, PAGE_READWRITE, &mut old_prot),
                0
            );
            assert_ne!(memory::VirtualFree(base, 0, MEM_RELEASE), 0);
            assert_eq!(teb::last_error(), 0x4721);
        }
    }

    #[test]
    fn present_redirected_validates_fields_device_sync_and_never_signals_fence() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let Some(h_adapter) = open_adapter() else {
                return;
            };
            let dev1 = make_device(h_adapter);
            let dev2 = make_device(h_adapter);
            let ctx1 = make_context(dev1);
            let (fence_ok, cpu_va) = make_sync(dev1, 5, 0, 7);
            let (fence_other_dev, _) = make_sync(dev2, 5, 0, 0);
            let (fence_no_wait, _) = make_sync(dev1, 5, 32, 0);
            let (fence_no_gpu, _) = make_sync(dev1, 5, 128, 0);
            let (fence_no_signal, no_signal_va) = make_sync(dev1, 5, 16, 5);
            let (plain_fence, _) = make_sync(dev1, 3, 0, 0);
            let (mutex_sync, _) = make_sync(dev1, 1, 0, 0);

            // Odd-aligned 0x460-byte packet framed by sentinel guard bytes.
            let mut raw = [0x5au8; PRESENT_REDIRECTED_SIZE + 2];
            let p = raw.as_mut_ptr().add(1);
            let bogus_token = 0xdead_beefusize as HANDLE;

            // D3DKMT_PRESENT_REDIRECTED_FLAGS (+0x448) must be zero.
            init_model9_packet(p, fence_ok, dev1, 10, bogus_token);
            write(p, OFF_FLAGS, 1u32);
            assert_eq!(NtGdiDdDDIPresentRedirected(p), INVALID);
            write(p, OFF_FLAGS, 0x8000_0000u32);
            assert_eq!(NtGdiDdDDIPresentRedirected(p), INVALID);

            // PresentHistoryToken.Model (+0x10): 0 and >9 are INVALID; 1..=8 are UNSUPPORTED.
            for bad_model in [0u32, 10, u32::MAX] {
                init_model9_packet(p, fence_ok, dev1, 10, bogus_token);
                write(p, OFF_MODEL, bad_model);
                assert_eq!(NtGdiDdDDIPresentRedirected(p), INVALID);
            }
            for other_model in [1u32, 2, 7, 8] {
                init_model9_packet(p, fence_ok, dev1, 10, bogus_token);
                write(p, OFF_MODEL, other_model);
                assert_eq!(NtGdiDdDDIPresentRedirected(p), UNSUPPORTED);
            }

            // FlipManager.Flags (+0x30): kernel hPrivateDataIsPointer (bit 2) and reserved -> INVALID;
            // Discard (bit 0) and PresentAt (bit 1) -> UNSUPPORTED.
            for bad_flip_flags in [4u32, 5, 8, 0x8000_0000] {
                init_model9_packet(p, fence_ok, dev1, 10, bogus_token);
                write(p, OFF_FLIP_FLAGS, bad_flip_flags);
                assert_eq!(NtGdiDdDDIPresentRedirected(p), INVALID);
            }
            for unsup_flip_flags in [1u32, 2, 3] {
                init_model9_packet(p, fence_ok, dev1, 10, bogus_token);
                write(p, OFF_FLIP_FLAGS, unsup_flip_flags);
                assert_eq!(NtGdiDdDDIPresentRedirected(p), UNSUPPORTED);
            }

            // PresentAtQpc (+0x28) must be zero.
            init_model9_packet(p, fence_ok, dev1, 10, bogus_token);
            write(p, OFF_PRESENT_AT_QPC, 1u64);
            assert_eq!(NtGdiDdDDIPresentRedirected(p), INVALID);

            // hSource (+0x44c) and PrivateDriverDataSize (+0x450) must be zero.
            init_model9_packet(p, fence_ok, dev1, 10, bogus_token);
            write(p, OFF_SOURCE, 1u32);
            assert_eq!(NtGdiDdDDIPresentRedirected(p), UNSUPPORTED);
            init_model9_packet(p, fence_ok, dev1, 10, bogus_token);
            write(p, OFF_PRIVATE_SIZE, 16u32);
            assert_eq!(NtGdiDdDDIPresentRedirected(p), UNSUPPORTED);

            // Exact live device validation (rejects 0, unknown, and context handles).
            for bad_dev in [0u32, 0xbad0_0000, ctx1] {
                init_model9_packet(p, fence_ok, bad_dev, 10, bogus_token);
                assert_eq!(NtGdiDdDDIPresentRedirected(p), INVALID);
            }

            // Local monitored fence validation before mark_pending.
            for bad_sync in [0u32, 0xbad0_0040, plain_fence, mutex_sync, fence_other_dev] {
                init_model9_packet(p, bad_sync, dev1, 10, bogus_token);
                assert_eq!(NtGdiDdDDIPresentRedirected(p), INVALID);
            }
            init_model9_packet(p, fence_no_wait, dev1, 10, bogus_token);
            assert_eq!(NtGdiDdDDIPresentRedirected(p), ACCESS_DENIED);
            init_model9_packet(p, fence_no_gpu, dev1, 10, bogus_token);
            assert_eq!(NtGdiDdDDIPresentRedirected(p), ACCESS_DENIED);

            // Null token fails with INVALID after device & sync validation (including NO_SIGNAL fence).
            init_model9_packet(p, fence_ok, dev1, 10, null_mut());
            assert_eq!(NtGdiDdDDIPresentRedirected(p), INVALID);
            init_model9_packet(p, fence_no_signal, dev1, 10, null_mut());
            assert_eq!(NtGdiDdDDIPresentRedirected(p), INVALID);

            // Bogus non-null token propagates mark_pending failure without signaling or queueing.
            init_model9_packet(p, fence_ok, dev1, 2, bogus_token);
            let st_imm = NtGdiDdDDIPresentRedirected(p);
            assert!(matches!(st_imm, INVALID_HANDLE | INVALID));
            init_model9_packet(p, fence_ok, dev1, 99, bogus_token);
            let st_wait = NtGdiDdDDIPresentRedirected(p);
            assert!(matches!(st_wait, INVALID_HANDLE | INVALID));
            assert_eq!(cpu_va.read_unaligned(), 7);
            assert_eq!(no_signal_va.read_unaligned(), 5);
            assert!(registry().sync.redirected.pending.is_empty());

            // Stopped device fails with REMOVED.
            let mark_err = [dev2, 0x8000_0000u32];
            assert_eq!(
                NtGdiDdDDIMarkDeviceAsError(mark_err.as_ptr().cast()),
                STATUS_SUCCESS
            );
            init_model9_packet(p, fence_other_dev, dev2, 0, bogus_token);
            assert_eq!(NtGdiDdDDIPresentRedirected(p), REMOVED);

            // Destroyed sync object and destroyed device fail with INVALID.
            assert_eq!(
                NtGdiDdDDIDestroySynchronizationObject(std::ptr::addr_of!(fence_ok).cast()),
                STATUS_SUCCESS
            );
            init_model9_packet(p, fence_ok, dev1, 0, bogus_token);
            assert_eq!(NtGdiDdDDIPresentRedirected(p), INVALID);

            destroy_device(dev1);
            init_model9_packet(p, fence_no_signal, dev1, 0, bogus_token);
            assert_eq!(NtGdiDdDDIPresentRedirected(p), INVALID);

            destroy_device(dev2);
            close_adapter(h_adapter);
            assert_eq!((raw[0], raw[PRESENT_REDIRECTED_SIZE + 1]), (0x5a, 0x5a));
        }
    }
}
