//! Device-local WDDM 2.x hardware contexts, hardware queues, and CPU-backed
//! monitored-fence FIFO ordering. Packet layouts follow Microsoft WDK
//! shared/d3dkmthk.h and shared/d3dukmdt.h.
//!
//! Each hardware queue owns a read-only monitored progress fence created in
//! the shared KMT sync table and participates in the same FIFO advance loop
//! as legacy contexts. No guest DMA commands execute on Metal here; private
//! KMD payloads, GPU timeout overrides, doorbell submission, and native
//! progress fences are rejected with STATUS_NOT_SUPPORTED.

use super::*;
use context::{Operand, Operation, IDLE};
use std::collections::{HashSet, VecDeque};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use sync::Kind;

const DISABLE_GPU_TIMEOUT: u32 = 1 << 0;
const NO_BROADCAST_SIGNAL: u32 = 1 << 1;
const USER_MODE_SUBMISSION: u32 = 1 << 4;
const NATIVE_PROGRESS_FENCE: u32 = 1 << 5;
const TEST_QUEUE: u32 = 1 << 6;
const KNOWN_HWQUEUE_FLAGS: u32 = 0x7f;
const UNSUPPORTED_HWQUEUE_FLAGS: u32 =
    DISABLE_GPU_TIMEOUT | USER_MODE_SUBMISSION | NATIVE_PROGRESS_FENCE | TEST_QUEUE;

const AT_SUBMISSION: u32 = 1;
const REWIND: u32 = 4;

pub(super) struct HwContext {
    pub(super) device: u32,
}

pub(in crate::misc::win32u) struct HwCommand {
    pub(in crate::misc::win32u) queues: Vec<u32>,
    pub(in crate::misc::win32u) operation: Operation,
}

pub(in crate::misc::win32u) struct HwQueue {
    pub(in crate::misc::win32u) device: u32,
    pub(super) hw_context: u32,
    pub(in crate::misc::win32u) progress_fence: u32,
    no_broadcast_signal: bool,
    pub(super) queue: VecDeque<Arc<HwCommand>>,
}

impl Registry {
    pub(super) fn remove_hw_contexts(&mut self, device: u32) {
        self.hw_contexts.retain(|_, ctx| ctx.device != device);
        self.hw_queues.retain(|_, q| q.device != device);
        IDLE.notify_all();
    }

    pub(super) fn next_hw_command(&self) -> Option<Arc<HwCommand>> {
        self.hw_queues
            .iter()
            .filter_map(|(&token, queue)| {
                let command = queue.queue.front()?;
                if command.queues[0] != token || !command.operation.ready() {
                    return None;
                }
                if !command.queues.iter().all(|h| {
                    self.hw_queues
                        .get(h)
                        .and_then(|q| q.queue.front())
                        .is_some_and(|head| Arc::ptr_eq(command, head))
                }) {
                    return None;
                }
                Some((std::cmp::Reverse(token), command))
            })
            .max_by_key(|(rank, _)| *rank)
            .map(|(_, cmd)| Arc::clone(cmd))
    }

    pub(in crate::misc::win32u) fn enqueue_hw(&mut self, command: HwCommand) -> Result {
        let command = Arc::new(command);
        for handle in &command.queues {
            let queue = self.hw_queues.get_mut(handle).ok_or(INVALID)?;
            queue.queue.try_reserve(1).map_err(|_| NO_MEMORY)?;
        }
        for handle in &command.queues {
            if let Some(queue) = self.hw_queues.get_mut(handle) {
                queue.queue.push_back(Arc::clone(&command));
            }
        }
        self.advance();
        Ok(())
    }
}

unsafe fn create_hw_context(p: *mut u8) -> Result {
    // D3DKMT_CREATEHWCONTEXT (x64): 40 bytes; hHwContext output at offset 32.
    packet(p, 40, true)?;
    let [device, node, engine, flags, priv_size] = read::<[u32; 5]>(p, 0);
    if node != 0 || engine > 1 || flags != 0 {
        return Err(INVALID);
    }
    let mut table = registry();
    table.device(device)?;
    if priv_size != 0 {
        return Err(unsupported("hw context private driver data"));
    }
    table.hw_contexts.try_reserve(1).map_err(|_| NO_MEMORY)?;
    let token = table.token()?;
    table.hw_contexts.insert(token, HwContext { device });
    write(p, 32, token);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDICreateHwContext(p: *mut u8) -> NTSTATUS {
    status(create_hw_context(p))
}

pub unsafe extern "win64" fn NtGdiDdDDIDestroyHwContext(p: *const u8) -> NTSTATUS {
    if packet(p, 4, false).is_err() {
        return INVALID;
    }
    let handle = read::<u32>(p, 0);
    let mut table = registry();
    if table.hw_contexts.remove(&handle).is_none() {
        return INVALID;
    }
    let removed: Vec<u32> = table
        .hw_queues
        .iter()
        .filter_map(|(&token, q)| (q.hw_context == handle).then_some(token))
        .collect();
    for token in &removed {
        if let Some(queue) = table.hw_queues.remove(token) {
            let _ = table.sync.close(queue.progress_fence);
        }
    }
    if !removed.is_empty() {
        for queue in table.hw_queues.values_mut() {
            queue
                .queue
                .retain(|cmd| !cmd.queues.iter().any(|h| removed.contains(h)));
        }
    }
    table.advance();
    STATUS_SUCCESS
}

unsafe fn create_hw_queue(p: *mut u8) -> Result {
    // D3DKMT_CREATEHWQUEUE (x64): 48 bytes; outputs start at offset 24.
    packet(p, 48, true)?;
    let [hw_ctx, flags, priv_size] = read::<[u32; 3]>(p, 0);
    if flags & !KNOWN_HWQUEUE_FLAGS != 0 {
        return Err(INVALID);
    }
    let mut table = registry();
    let device = table.hw_contexts.get(&hw_ctx).ok_or(INVALID)?.device;
    table.device(device)?;
    if priv_size != 0 || flags & UNSUPPORTED_HWQUEUE_FLAGS != 0 {
        return Err(unsupported(
            "hw queue driver data or unsupported hw queue flags",
        ));
    }
    table.hw_queues.try_reserve(1).map_err(|_| NO_MEMORY)?;
    let token = table.token()?;
    let (progress_fence, cpu_va) = sync::create_paging_fence(&mut table, device)?;
    table.hw_queues.insert(
        token,
        HwQueue {
            device,
            hw_context: hw_ctx,
            progress_fence,
            no_broadcast_signal: flags & NO_BROADCAST_SIGNAL != 0,
            queue: VecDeque::new(),
        },
    );
    write(p, 24, [token, progress_fence]);
    write(p, 32, cpu_va);
    write(p, 40, 0u64); // no GPU mapping for progress fence
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDICreateHwQueue(p: *mut u8) -> NTSTATUS {
    status(create_hw_queue(p))
}

pub unsafe extern "win64" fn NtGdiDdDDIDestroyHwQueue(p: *const u8) -> NTSTATUS {
    if packet(p, 4, false).is_err() {
        return INVALID;
    }
    let handle = read::<u32>(p, 0);
    let mut table = registry();
    let Some(queue) = table.hw_queues.remove(&handle) else {
        return INVALID;
    };
    let _ = table.sync.close(queue.progress_fence);
    for other in table.hw_queues.values_mut() {
        other.queue.retain(|cmd| !cmd.queues.contains(&handle));
    }
    table.advance();
    STATUS_SUCCESS
}

unsafe fn collect_monitored(
    table: &Registry,
    device: u32,
    luid: u64,
    count: usize,
    tokens: *const u32,
    values: *const u64,
    signal: bool,
    rewind: bool,
) -> Result<Vec<Operand>> {
    if count == 0 || count > table.sync.local.len() {
        return Err(INVALID);
    }
    packet(tokens.cast(), count * 4, false)?;
    packet(values.cast(), count * 8, false)?;
    let mut list = Vec::new();
    let mut seen = HashSet::new();
    list.try_reserve_exact(count).map_err(|_| NO_MEMORY)?;
    seen.try_reserve(count).map_err(|_| NO_MEMORY)?;
    for i in 0..count {
        let token = tokens.add(i).read_unaligned();
        let local = table.sync.local.get(&token).ok_or(INVALID)?;
        local.gpu_usable(device, luid, signal)?;
        let object = Arc::clone(&local.object);
        if !matches!(object.kind, Kind::Monitored) || !seen.insert(Arc::as_ptr(&object)) {
            return Err(INVALID);
        }
        let value = values.add(i).read_unaligned();
        if signal && !rewind && value < object.value.load(Ordering::Acquire) {
            return Err(INVALID);
        }
        list.push(Operand { object, value });
    }
    Ok(list)
}

unsafe fn submit_wait_hw(p: *const u8) -> Result {
    // D3DKMT_SUBMITWAITFORSYNCOBJECTSTOHWQUEUE (x64): 24 bytes.
    packet(p, 24, false)?;
    let [handle, count] = read::<[u32; 2]>(p, 0);
    let tokens = read::<*const u32>(p, 8);
    let values = read::<*const u64>(p, 16);
    let mut table = registry();
    let device = table.hw_queues.get(&handle).ok_or(INVALID)?.device;
    let luid = table.device(device)?.luid;
    let list = collect_monitored(&table, device, luid, count as usize, tokens, values, false, false)?;
    table.enqueue_hw(HwCommand {
        queues: vec![handle],
        operation: Operation::Wait(list),
    })
}

pub unsafe extern "win64" fn NtGdiDdDDISubmitWaitForSyncObjectsToHwQueue(
    p: *const u8,
) -> NTSTATUS {
    status(submit_wait_hw(p))
}

unsafe fn submit_signal_hw(p: *const u8) -> Result {
    // D3DKMT_SUBMITSIGNALSYNCOBJECTSTOHWQUEUE (x64): 40 bytes.
    packet(p, 40, false)?;
    let [flags, q_count] = read::<[u32; 2]>(p, 0);
    let q_handles = read::<*const u32>(p, 8);
    let obj_count = read::<u32>(p, 16) as usize;
    let obj_handles = read::<*const u32>(p, 24);
    let fence_values = read::<*const u64>(p, 32);
    let q_count = q_count as usize;
    if !(1..=64).contains(&q_count) || flags & !(AT_SUBMISSION | REWIND) != 0 {
        return Err(INVALID);
    }
    packet(q_handles.cast(), q_count * 4, false)?;
    let mut queues = Vec::with_capacity(q_count);
    for i in 0..q_count {
        let token = q_handles.add(i).read_unaligned();
        if queues.contains(&token) {
            return Err(INVALID);
        }
        queues.push(token);
    }
    let mut table = registry();
    let device = table.hw_queues.get(&queues[0]).ok_or(INVALID)?.device;
    let luid = table.device(device)?.luid;
    if !queues.iter().all(|handle| {
        table
            .hw_queues
            .get(handle)
            .is_some_and(|q| q.device == device && (q_count == 1 || !q.no_broadcast_signal))
    }) {
        return Err(INVALID);
    }
    let rewind = flags & REWIND != 0;
    let list = collect_monitored(
        &table,
        device,
        luid,
        obj_count,
        obj_handles,
        fence_values,
        true,
        rewind,
    )?;
    table.enqueue_hw(HwCommand {
        queues,
        operation: Operation::Signal(list, rewind),
    })
}

pub unsafe extern "win64" fn NtGdiDdDDISubmitSignalSyncObjectsToHwQueue(
    p: *const u8,
) -> NTSTATUS {
    status(submit_signal_hw(p))
}
