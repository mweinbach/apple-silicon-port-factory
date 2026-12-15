//! Guest-local WDDM 2.4+ hardware-queue present submission syscalls for `win32u.dll`.
//!
//! # Exports (2)
//! - `NtDxgkSubmitPresentBltToHwQueue` (`D3DKMT_SUBMITPRESENTBLTTOHWQUEUE`, 376 B prefix)
//! - `NtDxgkSubmitPresentToHwQueue` (`D3DKMT_SUBMITPRESENTTOHWQUEUE`, 368 B prefix)
//!
//! # Primary references
//! - Microsoft WDK `km/d3dkmthk.h` (WDDM 2.4+ / Windows 10 1809+) and Microsoft
//!   Learn WDK DDI documentation (`D3DKMTSubmitPresentBltToHwQueue`,
//!   `D3DKMT_SUBMITPRESENTBLTTOHWQUEUE`, `D3DKMTSubmitPresentToHwQueue`,
//!   `D3DKMT_SUBMITPRESENTTOHWQUEUE`, `D3DKMT_PRESENT`, `D3DKMT_PRESENTFLAGS`).
//! - Wine 12 `dlls/win32u/win32u.spec` (LGPL-2.1-or-later) for syscall export names.
//! - Existing guest KMT hardware-queue FIFO scheduler (`super::hwqueue`),
//!   monitored progress fences (`super::sync`, `super::context`), and virtual
//!   HWND `ColorFill` presentation (`super::display::NtGdiDdDDIPresent`).
//!
//! # Real consumers
//! - `NtDxgkSubmitPresentBltToHwQueue` validates the target guest `HwQueue`,
//!   owning device, monotonic `HwQueueProgressFenceId`, and `D3DKMT_PRESENT`
//!   parameters; renders validated `ColorFill` rectangles to the guest virtual
//!   HWND GDI bitmap (observable via `GetPixel`/`BitBlt`); and enqueues a
//!   monitored-fence signal on the `HwQueue` FIFO advancing the queue's
//!   `hHwQueueProgressFence` (observable via `*pHwQueueProgressFenceCpuVa`,
//!   `NtGdiDdDDIWaitForSynchronizationObjectFromCpu`,
//!   `NtGdiDdDDISubmitWaitForSyncObjectsToHwQueue` on another queue, and
//!   monotonicity checks in `NtGdiDdDDISubmitCommandToHwQueue`).
//! - `NtDxgkSubmitPresentToHwQueue` validates the `hHwQueues[BroadcastContextCount + 1]`
//!   hardware-queue array and `D3DKMT_PRESENT` parameters and renders validated
//!   single-queue `ColorFill` rectangles to the guest virtual HWND GDI bitmap.
//!
//! # Documented limits
//! - Matches `NtGdiDdDDIPresent` (`super::display`) and `present_device`
//!   (`super::context`): only `Flags.ColorFill` (with optional `DstRectValid`)
//!   on non-native guest windows is executed; driver `Blt`, `Flip`, broadcast
//!   presents (`BroadcastContextCount > 0`), `PresentLimitSemaphore`, native
//!   swapchain windows, and other flags return `STATUS_NOT_SUPPORTED`.
//! - When a targeted hardware queue has an unsatisfied pending command/wait in
//!   its FIFO, submission returns `STATUS_GRAPHICS_ALLOCATION_BUSY` (`0xc01e0102`)
//!   without painting ahead of the pending wait or advancing the progress fence.
//! - Intentionally omitted (blocked in `dxgkrnl.sys` or lacking verified public
//!   WDK ABI / real consumer; see also `super::super::kstats74` and
//!   `super::kmt_device`):
//!   - `NtGdiDdDDI{Get,Set}YieldPercentage`,
//!     `NtGdiDdDDI{Get,Set}ProcessSchedulingPriorityBand`,
//!     `NtGdiDdDDI{Get,Set}MemoryBudgetTarget`: restricted in Windows 11
//!     `26100.863` `dxgkrnl.sys` (helper RVA `0x3e08c8`) via
//!     `RtlCheckTokenMembership` to `NT SERVICE\BrokerInfrastructure`
//!     (`S-1-5-80-1988685059-1921232356-378231328-2704142597-890457928`),
//!     undocumented in public WDK headers, and without a GPU scheduler consumer.

use super::*;
use std::sync::atomic::Ordering;
use std::sync::Arc;

const BUSY: NTSTATUS = 0xc01e_0102u32 as i32; // STATUS_GRAPHICS_ALLOCATION_BUSY
const MAX_BROADCAST_CONTEXT: usize = 64; // D3DDDI_MAX_BROADCAST_CONTEXT


// WDK km/d3dkmthk.h x64 prefix sizes:
// D3DKMT_PRESENT common prefix through PresentLimitSemaphore (offset 352..360): 360 B.
// D3DKMT_SUBMITPRESENTBLTTOHWQUEUE:
//   0..4   hHwQueue: D3DKMT_HANDLE (u32) + 4 B pad
//   8..16  HwQueueProgressFenceId: UINT64 (u64)
//   16..376 PrivatePresentData: D3DKMT_PRESENT prefix
// D3DKMT_SUBMITPRESENTTOHWQUEUE:
//   0..8   hHwQueues: *const D3DKMT_HANDLE
//   8..368 PrivatePresentData: D3DKMT_PRESENT prefix
const PRESENT_PREFIX_SIZE: usize = 360;
const SUBMIT_PRESENT_BLT_SIZE: usize = 16 + PRESENT_PREFIX_SIZE;
const SUBMIT_PRESENT_HQ_SIZE: usize = 8 + PRESENT_PREFIX_SIZE;


// Reserve the head of the FIFO before releasing the KMT lock for GDI.
// Concurrent waits, broadcasts and idle queries must see this submission.
// A failed paint never signals progress, even if other work arrived meanwhile.
fn present_on_queue(
    handle: u32,
    owner: u32,
    progress: Option<u64>,
    paint: impl FnOnce() -> Result,
) -> Result {
    let pending = Arc::new(hwqueue::HwCommand {
        queues: vec![handle],
        operation: context::Operation::PresentPending,
    });
    let signal = {
        let mut table = registry();
        let q = table.hw_queues.get(&handle).ok_or(INVALID)?;
        table.device(q.device)?;
        if owner != 0 && owner != q.device && owner != q.hw_context {
            return Err(INVALID);
        }
        if !q.queue.is_empty() {
            return Err(BUSY);
        }
        let signal = if let Some(value) = progress {
            let object = &table.sync.local.get(&q.progress_fence).ok_or(INVALID)?.object;
            if value < object.value.load(Ordering::Acquire) {
                return Err(INVALID);
            }
            Some(context::Operation::Signal(vec![context::Operand {
                object: Arc::clone(object), value
            }], false))
        } else {
            None
        };
        let queue = &mut table.hw_queues.get_mut(&handle).ok_or(INVALID)?.queue;
        queue.try_reserve(1).map_err(|_| NO_MEMORY)?;
        queue.push_back(Arc::clone(&pending));
        signal
    };
    let painted = paint();
    let mut table = registry();
    let queue = &mut table.hw_queues.get_mut(&handle).ok_or(INVALID)?.queue;
    if !queue.front().is_some_and(|head| Arc::ptr_eq(head, &pending)) {
        return Err(INVALID);
    }
    queue.pop_front();
    if painted.is_ok() {
        if let Some(signal) = signal {
            signal.execute();
        }
    }
    table.advance();
    painted
}

unsafe fn submit_present_blt_to_hw_queue(p: *const u8) -> Result {
    packet(p, SUBMIT_PRESENT_BLT_SIZE, false)?;
    let present = p.add(16);
    if read::<u32>(present, 92) as usize > MAX_BROADCAST_CONTEXT {
        return Err(INVALID);
    }
    present_on_queue(read(p, 0), read(present, 0), Some(read(p, 8)), || display::present_fill(present))
}

pub unsafe extern "win64" fn NtDxgkSubmitPresentBltToHwQueue(p: *const u8) -> NTSTATUS {
    status(submit_present_blt_to_hw_queue(p))
}

unsafe fn submit_present_to_hw_queue(p: *const u8) -> Result {
    packet(p, SUBMIT_PRESENT_HQ_SIZE, false)?;
    let queues_ptr = read::<*const u32>(p, 0);
    let present = p.add(8);
    let present_owner = read::<u32>(present, 0);
    let broadcast_count = read::<u32>(present, 92) as usize;
    if broadcast_count > MAX_BROADCAST_CONTEXT || queues_ptr.is_null() {
        return Err(INVALID);
    }
    let queue_count = broadcast_count + 1;
    let queue_bytes = queue_count.checked_mul(4).ok_or(INVALID)?;
    packet(queues_ptr.cast(), queue_bytes, false)?;

    let mut queues = Vec::new();
    queues.try_reserve_exact(queue_count).map_err(|_| NO_MEMORY)?;
    for i in 0..queue_count {
        let token = queues_ptr.add(i).read_unaligned();
        if queues.contains(&token) {
            return Err(INVALID);
        }
        queues.push(token);
    }

    {
        let table = registry();
        let first = table.hw_queues.get(&queues[0]).ok_or(INVALID)?;
        let device = first.device;
        let first_ctx = first.hw_context;
        table.device(device)?;
        if present_owner != 0 && present_owner != device && present_owner != first_ctx {
            return Err(INVALID);
        }
        for &hq in &queues {
            let q = table.hw_queues.get(&hq).ok_or(INVALID)?;
            if q.device != device {
                return Err(INVALID);
            }
            if !q.queue.is_empty() {
                return Err(BUSY);
            }
        }
    }

    if broadcast_count != 0 {
        return Err(unsupported("hardware queue broadcast present"));
    }
    present_on_queue(queues[0], present_owner, None, || display::present_fill(present))
}

pub unsafe extern "win64" fn NtDxgkSubmitPresentToHwQueue(p: *const u8) -> NTSTATUS {
    status(submit_present_to_hw_queue(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::gdi32;
    use crate::types::HWND;
    use crate::user32::{window, RECT};
    use crate::handles::{self, Event, WaitResult};
    use crate::kernel32::memory;
    use crate::misc::win32u::NtGdiDdDDISubmitCommandToHwQueue;
    use crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W;
    use std::ptr::{null, null_mut};
    use std::time::Duration;

    unsafe fn open_adapter() -> Option<u32> {
        let luid = dxgi::adapter_luid();
        let mut pkt = [luid as u32, (luid >> 32) as u32, u32::MAX];
        let st = adapter::open_from_luid(pkt.as_mut_ptr().cast());
        if luid == 0 {
            assert_eq!(st, INVALID);
            return None;
        }
        assert_eq!(st, STATUS_SUCCESS);
        Some(pkt[2])
    }

    unsafe fn make_device(adapter: u32) -> u32 {
        let mut pkt = [0u8; 64];
        write(pkt.as_mut_ptr(), 0, adapter);
        assert_eq!(NtGdiDdDDICreateDevice(pkt.as_mut_ptr()), STATUS_SUCCESS);
        read::<u32>(pkt.as_ptr(), 12)
    }

    unsafe fn make_hw_context(device: u32) -> u32 {
        let mut pkt = [0u8; 40];
        write(pkt.as_mut_ptr(), 0, device);
        assert_eq!(NtGdiDdDDICreateHwContext(pkt.as_mut_ptr()), STATUS_SUCCESS);
        read::<u32>(pkt.as_ptr(), 32)
    }

    unsafe fn make_hw_queue(hw_ctx: u32) -> (u32, u32, *const u64) {
        let mut pkt = [0u8; 48];
        write(pkt.as_mut_ptr(), 0, hw_ctx);
        assert_eq!(NtGdiDdDDICreateHwQueue(pkt.as_mut_ptr()), STATUS_SUCCESS);
        let hq = read::<u32>(pkt.as_ptr(), 24);
        let pf = read::<u32>(pkt.as_ptr(), 28);
        let pf_cpu = read::<*const u64>(pkt.as_ptr(), 32);
        assert_ne!(hq, 0);
        assert_ne!(pf, 0);
        assert!(!pf_cpu.is_null());
        (hq, pf, pf_cpu)
    }

    unsafe fn make_monitored_fence(device: u32, initial: u64) -> (u32, *const u64) {
        let mut pkt = [0u8; 96];
        write(pkt.as_mut_ptr(), 0, device);
        write(pkt.as_mut_ptr(), 8, 5u32); // D3DDDI_MONITORED_FENCE
        write(pkt.as_mut_ptr(), 16, initial);
        assert_eq!(
            NtGdiDdDDICreateSynchronizationObject2(pkt.as_mut_ptr()),
            STATUS_SUCCESS
        );
        let handle = read::<u32>(pkt.as_ptr(), 88);
        let cpu = read::<*const u64>(pkt.as_ptr(), 24);
        assert_ne!(handle, 0);
        assert!(!cpu.is_null());
        (handle, cpu)
    }

    unsafe fn destroy_device(device: u32) {
        assert_eq!(
            NtGdiDdDDIDestroyDevice((&device as *const u32).cast()),
            STATUS_SUCCESS
        );
    }

    unsafe fn close_adapter(adapter: u32) {
        assert_eq!(
            adapter::NtGdiDdDDICloseAdapter((&adapter as *const u32).cast()),
            STATUS_SUCCESS
        );
    }

    fn event_signaled(h: HANDLE) -> bool {
        match handles::wait_single_handle(h, Some(Duration::ZERO), false) {
            WaitResult::Object(0) => true,
            WaitResult::Timeout => false,
            other => panic!("unexpected wait result: {other:?}"),
        }
    }

    #[test]
    fn hwqueue_present_blt_and_present_validate_paint_and_schedule_progress() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(NtDxgkSubmitPresentBltToHwQueue(null()), INVALID);
            assert_eq!(NtDxgkSubmitPresentToHwQueue(null()), INVALID);
            assert_eq!(
                NtDxgkSubmitPresentBltToHwQueue(0x1000usize as *const u8),
                INVALID
            );
            assert_eq!(
                NtDxgkSubmitPresentToHwQueue(0x1000usize as *const u8),
                INVALID
            );

            let Some(adapter) = open_adapter() else {
                return;
            };
            let dev1 = make_device(adapter);
            let dev2 = make_device(adapter);
            let hc1 = make_hw_context(dev1);
            let hc2 = make_hw_context(dev2);
            let (hq1, pf1, pf1_cpu) = make_hw_queue(hc1);
            let (hq1b, _pf1b, pf1b_cpu) = make_hw_queue(hc1);
            let (hq2, _pf2, pf2_cpu) = make_hw_queue(hc1);
            let (hq_other, _pf_other, _pf_other_cpu) = make_hw_queue(hc2);
            assert_eq!(*pf1_cpu, 0);
            assert_eq!(*pf2_cpu, 0);

            // Re-enter the scheduler during the unlocked paint. A later FIFO
            // signal must wait, and a failed present must not publish its ID.
            let mut later = [0u8; 56];
            write(later.as_mut_ptr(), 0, hq1b);
            write(later.as_mut_ptr(), 8, 3u64);
            let result = present_on_queue(hq1b, dev1, Some(7), || {
                assert_eq!(present_on_queue(hq1b, dev1, None, || Ok(())), Err(BUSY));
                assert_eq!(NtGdiDdDDISubmitCommandToHwQueue(later.as_ptr()), STATUS_SUCCESS);
                assert_eq!(*pf1b_cpu, 0);
                Err(INVALID)
            });
            assert_eq!(result, Err(INVALID));
            assert_eq!(*pf1b_cpu, 3);

            let hwnd = window::create_virtual_dialog_hwnd(
                "KmtHwQueuePresent",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as HWND;
            assert!(!hwnd.is_null());
            let dc = window::GetDC(hwnd);
            assert_ne!(dc, 0);
            let baseline = gdi32::GetPixel(dc, 10, 10);

            // 1. Guard-page straddling rejection for both packets and pointer payloads.
            let pages = memory::VirtualAlloc(
                null_mut(),
                0x8000,
                memory::MEM_COMMIT | memory::MEM_RESERVE,
                memory::PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pages.is_null());
            let mut old_prot = 0u32;
            assert_ne!(
                memory::VirtualProtect(pages.add(0x4000).cast(), 0x4000, memory::PAGE_NOACCESS, &mut old_prot),
                0
            );
            let straddle_blt = pages.add(0x4000 - 16);
            assert_eq!(NtDxgkSubmitPresentBltToHwQueue(straddle_blt), INVALID);
            let straddle_hq = pages.add(0x4000 - 16);
            assert_eq!(NtDxgkSubmitPresentToHwQueue(straddle_hq), INVALID);

            // 2. Unaligned SubmitPresentBltToHwQueue: atomic validation before paint/fence.
            let mut rects = [RECT::new(0, 0, 14, 14), RECT::new(40, 30, 35, 36)];
            let mut raw_blt = [0x5au8; SUBMIT_PRESENT_BLT_SIZE + 2];
            raw_blt[1..1 + SUBMIT_PRESENT_BLT_SIZE].fill(0);
            let pb = raw_blt.as_mut_ptr().add(1);
            let pr = pb.add(16);
            write(pb, 0, hq1);
            write(pb, 8, 5u64);
            write(pr, 0, dev2); // mismatched device handle
            write(pr, 8, hwnd);
            write(pr, 28, 0xff11_2233u32);
            write(pr, 32, RECT::new(8, 8, 48, 48));
            write(pr, 64, 2u32);
            write(pr, 72, rects.as_ptr());
            write(pr, 88, 0x42u32); // ColorFill | DstRectValid
            assert_eq!(NtDxgkSubmitPresentBltToHwQueue(pb), INVALID);
            assert_eq!(*pf1_cpu, 0);
            assert_eq!(gdi32::GetPixel(dc, 10, 10), baseline);

            // Fix owner to 0, still inverted second rect -> INVALID, no partial paint, no fence.
            write(pr, 0, 0u32);
            assert_eq!(NtDxgkSubmitPresentBltToHwQueue(pb), INVALID);
            assert_eq!(*pf1_cpu, 0);
            assert_eq!(gdi32::GetPixel(dc, 10, 10), baseline);

            // Unsupported modes: Blt (1), Flip (4), broadcast (1), semaphore != 0.
            rects[1] = RECT::new(30, 30, 38, 38);
            write(pr, 88, 1u32);
            assert_eq!(NtDxgkSubmitPresentBltToHwQueue(pb), UNSUPPORTED);
            write(pr, 88, 4u32);
            assert_eq!(NtDxgkSubmitPresentBltToHwQueue(pb), UNSUPPORTED);
            write(pr, 88, 0x42u32);
            write(pr, 92, 1u32);
            assert_eq!(NtDxgkSubmitPresentBltToHwQueue(pb), UNSUPPORTED);
            write(pr, 92, 65u32);
            assert_eq!(NtDxgkSubmitPresentBltToHwQueue(pb), INVALID);
            write(pr, 92, 0u32);
            write(pr, 352, 0x10usize);
            assert_eq!(NtDxgkSubmitPresentBltToHwQueue(pb), UNSUPPORTED);
            write(pr, 352, 0usize);
            assert_eq!(*pf1_cpu, 0);
            assert_eq!(gdi32::GetPixel(dc, 10, 10), baseline);

            // 3. Arm an async CPU waiter on pf1 >= 5 and a cross-queue waiter on hq2.
            let wake_ev = handles::insert(Arc::new(Event::new(false, false, None)));
            let target5 = 5u64;
            let mut cpu_wait = [0u8; 40];
            write(cpu_wait.as_mut_ptr(), 0, [dev1, 1u32]);
            write(cpu_wait.as_mut_ptr(), 8, std::ptr::addr_of!(pf1));
            write(cpu_wait.as_mut_ptr(), 16, std::ptr::addr_of!(target5));
            write(cpu_wait.as_mut_ptr(), 24, wake_ev);
            assert_eq!(
                NtGdiDdDDIWaitForSynchronizationObjectFromCpu(cpu_wait.as_ptr()),
                STATUS_SUCCESS
            );
            assert!(!event_signaled(wake_ev));

            // hq2 waits for pf1 >= 5, then submits empty command advancing pf2 to 9.
            let mut sw2 = [0u8; 24];
            write(sw2.as_mut_ptr(), 0, [hq2, 1u32]);
            write(sw2.as_mut_ptr(), 8, std::ptr::addr_of!(pf1));
            write(sw2.as_mut_ptr(), 16, std::ptr::addr_of!(target5));
            assert_eq!(
                NtGdiDdDDISubmitWaitForSyncObjectsToHwQueue(sw2.as_ptr()),
                STATUS_SUCCESS
            );
            let mut sh2 = [0u8; 56];
            write(sh2.as_mut_ptr(), 0, hq2);
            write(sh2.as_mut_ptr(), 8, 9u64);
            assert_eq!(NtGdiDdDDISubmitCommandToHwQueue(sh2.as_ptr()), STATUS_SUCCESS);
            assert_eq!(*pf2_cpu, 0);

            // 4. Block hq1 behind gate_f >= 1 -> BUSY without painting or advancing pf1.
            let (gate_f, _gate_cpu) = make_monitored_fence(dev1, 0);
            let gate_val = 1u64;
            let mut sw1 = [0u8; 24];
            write(sw1.as_mut_ptr(), 0, [hq1, 1u32]);
            write(sw1.as_mut_ptr(), 8, std::ptr::addr_of!(gate_f));
            write(sw1.as_mut_ptr(), 16, std::ptr::addr_of!(gate_val));
            assert_eq!(
                NtGdiDdDDISubmitWaitForSyncObjectsToHwQueue(sw1.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(NtDxgkSubmitPresentBltToHwQueue(pb), BUSY);
            let mut busy_hq = [0u8; SUBMIT_PRESENT_HQ_SIZE];
            write(busy_hq.as_mut_ptr(), 0, std::ptr::addr_of!(hq1));
            write(busy_hq.as_mut_ptr().add(8), 8, hwnd);
            write(busy_hq.as_mut_ptr().add(8), 28, 0xff11_2233u32);
            write(busy_hq.as_mut_ptr().add(8), 64, 1u32);
            write(busy_hq.as_mut_ptr().add(8), 72, rects.as_ptr());
            write(busy_hq.as_mut_ptr().add(8), 88, 0x02u32);
            assert_eq!(NtDxgkSubmitPresentToHwQueue(busy_hq.as_ptr()), BUSY);
            assert_eq!(*pf1_cpu, 0);
            assert_eq!(*pf2_cpu, 0);
            assert_eq!(gdi32::GetPixel(dc, 10, 10), baseline);
            assert!(!event_signaled(wake_ev));

            // Signal gate_f = 1 -> hq1 becomes idle -> SubmitPresentBltToHwQueue succeeds!
            let mut sig = [0u8; 32];
            write(sig.as_mut_ptr(), 0, [dev1, 1u32]);
            write(sig.as_mut_ptr(), 8, std::ptr::addr_of!(gate_f));
            write(sig.as_mut_ptr(), 16, std::ptr::addr_of!(gate_val));
            assert_eq!(
                NtGdiDdDDISignalSynchronizationObjectFromCpu(sig.as_ptr()),
                STATUS_SUCCESS
            );

            assert_eq!(NtDxgkSubmitPresentBltToHwQueue(pb), STATUS_SUCCESS);
            assert_eq!((raw_blt[0], raw_blt[SUBMIT_PRESENT_BLT_SIZE + 1]), (0x5a, 0x5a));
            assert_eq!(*pf1_cpu, 5);
            assert!(event_signaled(wake_ev));
            assert_eq!(*pf2_cpu, 9);
            assert_eq!(gdi32::GetPixel(dc, 10, 10), 0x0033_2211);
            assert_eq!(gdi32::GetPixel(dc, 32, 32), 0x0033_2211);
            assert_eq!(gdi32::GetPixel(dc, 7, 7), baseline);
            assert!(handles::close(wake_ev));

            // Regressed HwQueueProgressFenceId (< 5) fails in both Blt and Command submissions.
            write(pb, 8, 4u64);
            write(pr, 28, 0xffaa_bbccu32);
            assert_eq!(NtDxgkSubmitPresentBltToHwQueue(pb), INVALID);
            assert_eq!(gdi32::GetPixel(dc, 10, 10), 0x0033_2211);
            let mut sh1 = [0u8; 56];
            write(sh1.as_mut_ptr(), 0, hq1);
            write(sh1.as_mut_ptr(), 8, 4u64);
            assert_eq!(NtGdiDdDDISubmitCommandToHwQueue(sh1.as_ptr()), INVALID);

            // Explicit hDevice and hHwContext in PrivatePresentData both succeed.
            write(pb, 8, 6u64);
            write(pr, 0, dev1);
            write(pr, 28, 0xff44_5566u32);
            assert_eq!(NtDxgkSubmitPresentBltToHwQueue(pb), STATUS_SUCCESS);
            assert_eq!(*pf1_cpu, 6);
            assert_eq!(gdi32::GetPixel(dc, 10, 10), 0x0066_5544);

            write(pb, 8, 7u64);
            write(pr, 0, hc1);
            write(pr, 28, 0xff77_8899u32);
            assert_eq!(NtDxgkSubmitPresentBltToHwQueue(pb), STATUS_SUCCESS);
            assert_eq!(*pf1_cpu, 7);
            assert_eq!(gdi32::GetPixel(dc, 10, 10), 0x0099_8877);

            // 5. NtDxgkSubmitPresentToHwQueue: negative, broadcast, busy, positive.
            let mut raw_hq = [0xa5u8; SUBMIT_PRESENT_HQ_SIZE + 2];
            raw_hq[1..1 + SUBMIT_PRESENT_HQ_SIZE].fill(0);
            let ph = raw_hq.as_mut_ptr().add(1);
            let prh = ph.add(8);
            let mut q_arr = [0u8; 10];
            write(q_arr.as_mut_ptr(), 1, hq1);
            write(q_arr.as_mut_ptr(), 5, hq1);
            let q_unaligned = q_arr.as_ptr().add(1) as *const u32;

            write(ph, 0, q_unaligned);
            write(prh, 0, hc1);
            write(prh, 8, hwnd);
            write(prh, 28, 0xff12_3456u32);
            write(prh, 32, RECT::new(8, 8, 48, 48));
            write(prh, 64, 1u32);
            write(prh, 72, rects.as_ptr());
            write(prh, 88, 0x42u32);
            // Duplicate queue in broadcast array -> INVALID.
            write(prh, 92, 1u32);
            assert_eq!(NtDxgkSubmitPresentToHwQueue(ph), INVALID);
            // Cross-device queue in broadcast array -> INVALID.
            write(q_arr.as_mut_ptr(), 5, hq_other);
            assert_eq!(NtDxgkSubmitPresentToHwQueue(ph), INVALID);
            // Distinct same-device broadcast queues -> UNSUPPORTED.
            write(q_arr.as_mut_ptr(), 5, hq1b);
            assert_eq!(NtDxgkSubmitPresentToHwQueue(ph), UNSUPPORTED);
            // Guard-page straddling hHwQueues pointer -> INVALID.
            write(prh, 92, 0u32);
            write(ph, 0, pages.add(0x4000 - 2));
            assert_eq!(NtDxgkSubmitPresentToHwQueue(ph), INVALID);

            // Valid single-queue ColorFill without DstRectValid (clips to client bounds).
            write(ph, 0, q_unaligned);
            write(prh, 88, 0x02u32);
            assert_eq!(NtDxgkSubmitPresentToHwQueue(ph), STATUS_SUCCESS);
            assert_eq!((raw_hq[0], raw_hq[SUBMIT_PRESENT_HQ_SIZE + 1]), (0xa5, 0xa5));
            assert_eq!(gdi32::GetPixel(dc, 2, 2), 0x0056_3412);
            assert_eq!(gdi32::GetPixel(dc, 10, 10), 0x0056_3412);

            // Destroyed window fails without advancing progress fence.
            window::ReleaseDC(hwnd, dc);
            window::DestroyWindow(hwnd);
            write(pb, 8, 8u64);
            assert_eq!(NtDxgkSubmitPresentBltToHwQueue(pb), INVALID);
            assert_eq!(*pf1_cpu, 7);
            assert_eq!(NtDxgkSubmitPresentToHwQueue(ph), INVALID);

            // DestroyHwQueue invalidates subsequent submissions.
            assert_eq!(
                NtGdiDdDDIDestroyHwQueue((&hq1 as *const u32).cast()),
                STATUS_SUCCESS
            );
            assert_eq!(NtDxgkSubmitPresentBltToHwQueue(pb), INVALID);
            assert_eq!(NtDxgkSubmitPresentToHwQueue(ph), INVALID);

            // MarkDeviceAsError tears down hw queues on dev2.
            let stop_pkt = [dev2, 0x8000_0000u32];
            assert_eq!(NtGdiDdDDIMarkDeviceAsError(stop_pkt.as_ptr().cast()), STATUS_SUCCESS);
            write(pb, 0, hq_other);
            write(pb, 8, 1u64);
            write(pr, 0, 0u32);
            assert_eq!(NtDxgkSubmitPresentBltToHwQueue(pb), INVALID);

            assert_ne!(memory::VirtualFree(pages.cast(), 0, memory::MEM_RELEASE), 0);
            destroy_device(dev2);
            destroy_device(dev1);
            close_adapter(adapter);
        }
    }
}
