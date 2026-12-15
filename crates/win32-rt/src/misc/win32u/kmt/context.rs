//! Device-local WDDM command contexts, priority, and CPU-backed ordering.
//! Packet layouts follow Microsoft WDK shared/d3dkmthk.h and d3dukmdt.h.
//! Each context is a FIFO. A broadcast signal is observable only once
//! every participating queue has reached it. No guest commands execute on
//! Metal here. Only empty render/resize submissions and synchronization
//! packets are supported.

use super::*;
use crate::handles::{self, Event};
use std::cell::UnsafeCell;
use std::collections::{HashSet, VecDeque};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar};
use sync::{Kind, Object};

pub(super) static IDLE: Condvar = Condvar::new();

/// Dedicated guest-writable storage, independent of the registry's maps.
/// The ABI expresses command size in bytes, both list sizes in elements.
struct Buffer {
    cells: Vec<UnsafeCell<u64>>,
    count: u32,
}

impl Buffer {
    fn new(count: u32, stride: usize) -> Result<Self> {
        let bytes = count as usize * stride;
        if bytes == 0 {
            return Err(INVALID);
        }
        if bytes > 64 * 1024 * 1024 {
            return Err(NO_MEMORY);
        }
        let mut cells = Vec::new();
        cells
            .try_reserve_exact(bytes.div_ceil(8))
            .map_err(|_| NO_MEMORY)?;
        cells.resize_with(bytes.div_ceil(8), || UnsafeCell::new(0));
        Ok(Self { cells, count })
    }

    unsafe fn publish(&self, p: *mut u8, offset: usize) {
        write(p, offset, self.cells[0].get());
        write(p, offset + 8, self.count);
    }
}

pub(in crate::misc::win32u) struct Context {
    pub(in crate::misc::win32u) device: u32,
    pub(in crate::misc::win32u) virtual_addressing: bool,
    priority: i32,
    local_priority: i32,
    buffers: Option<[Buffer; 3]>,
    queue: VecDeque<Arc<Command>>,
}

unsafe fn create(p: *mut u8, virtual_addressing: bool) -> Result {
    packet(p, if virtual_addressing { 40 } else { 96 }, true)?;
    let [device, node, engine, flags] = read::<[u32; 4]>(p, 0);
    if node != 0 || engine > 1 || flags & !0x7f != 0 {
        return Err(INVALID);
    }
    let mut table = registry();
    table.device(device)?;
    // A single logical node supports synchronization and null rendering.
    // Do not accept private KMD payloads, hardware queues or timeout changes.
    if read::<u32>(p, 24) != 0 || flags & !(1 | 8 | 0x20) != 0 {
        return Err(unsupported(
            "context driver data or unsupported context flags",
        ));
    }
    let buffers = if virtual_addressing || flags & 8 != 0 {
        None
    } else {
        Some([
            Buffer::new(4096, 1)?,
            Buffer::new(32, 8)?,
            Buffer::new(32, 24)?,
        ])
    };
    table.contexts.try_reserve(1).map_err(|_| NO_MEMORY)?;
    let token = table.token()?;
    if !virtual_addressing {
        for index in 0..3 {
            let offset = 40 + index * 16;
            if let Some(buffers) = &buffers {
                buffers[index].publish(p, offset);
            } else {
                write(p, offset, 0u64);
                write(p, offset + 8, 0u32);
            }
        }
        write(p, 88, 0u64); // no GPU mapping for system-memory command buffers
    }
    table.contexts.insert(
        token,
        Context {
            device,
            virtual_addressing,
            priority: 0,
            local_priority: 0,
            buffers,
            queue: VecDeque::new(),
        },
    );
    write(p, 32, token);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDICreateContext(p: *mut u8) -> NTSTATUS {
    status(create(p, false))
}

pub unsafe extern "win64" fn NtGdiDdDDICreateContextVirtual(p: *mut u8) -> NTSTATUS {
    status(create(p, true))
}

pub unsafe extern "win64" fn NtGdiDdDDIDestroyContext(p: *const u8) -> NTSTATUS {
    if packet(p, 4, false).is_err() {
        return INVALID;
    }
    let handle = read::<u32>(p, 0);
    let mut table = registry();
    if table.contexts.remove(&handle).is_none() {
        return INVALID;
    }
    table.va.remove_context(handle);
    // A broadcast referencing a destroyed stream cannot execute later.
    for context in table.contexts.values_mut() {
        context
            .queue
            .retain(|command| !command.contexts.contains(&handle));
    }
    table.advance();
    STATUS_SUCCESS
}

unsafe fn priority(p: *mut u8, local: bool, set: bool) -> Result {
    packet(p, 8, !set)?;
    let mut table = registry();
    let handle = read::<u32>(p, 0);
    let context = table.contexts.get_mut(&handle).ok_or(INVALID)?;
    let field = if local {
        &mut context.local_priority
    } else {
        &mut context.priority
    };
    if set {
        let requested = read::<i32>(p, 4);
        if local && !(0..=1).contains(&requested) {
            return Err(INVALID);
        }
        if !local && !(-7..=7).contains(&requested) {
            // Do not grant absolute scheduler privileges.
            if requested >= 0x4000_0000 {
                return Err(ACCESS_DENIED);
            }
            return Err(INVALID);
        }
        *field = requested;
    } else {
        write(p, 4, *field);
    }
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIGetContextSchedulingPriority(p: *mut u8) -> NTSTATUS {
    status(priority(p, false, false))
}

pub unsafe extern "win64" fn NtGdiDdDDISetContextSchedulingPriority(p: *const u8) -> NTSTATUS {
    status(priority(p.cast_mut(), false, true))
}

pub unsafe extern "win64" fn NtGdiDdDDIGetContextInProcessSchedulingPriority(
    p: *mut u8,
) -> NTSTATUS {
    status(priority(p, true, false))
}

pub unsafe extern "win64" fn NtGdiDdDDISetContextInProcessSchedulingPriority(
    p: *const u8,
) -> NTSTATUS {
    status(priority(p.cast_mut(), true, true))
}

pub unsafe extern "win64" fn NtGdiDdDDIGetProcessSchedulingPriorityClass(
    process: HANDLE,
    out: *mut u32,
) -> NTSTATUS {
    if let Err(error) = current_process(process) {
        return error;
    }
    if !guest::valid(out as usize, 4, true) {
        return INVALID;
    }
    out.write_unaligned(registry().process_priority.unwrap_or(2));
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn NtGdiDdDDISetProcessSchedulingPriorityClass(
    process: HANDLE,
    class: u32,
) -> NTSTATUS {
    if let Err(error) = current_process(process) {
        return error;
    }
    if class > 5 {
        return INVALID;
    }
    if class == 5 {
        return ACCESS_DENIED;
    }
    // This affects only the isolated guest scheduling domain. It never
    // changes host thread or process priorities.
    registry().process_priority = Some(class);
    STATUS_SUCCESS
}

unsafe fn render(p: *mut u8) -> Result {
    // D3DDDI_MAX_BROADCAST_CONTEXT is 64, placing QueuedBufferCount at 340.
    packet(p, 368, true)?;
    let [token, offset, length, allocs, patches] = read::<[u32; 5]>(p, 0);
    let flags = read::<u32>(p, 68);
    let mut table = registry();
    let context = table.contexts.get_mut(&token).ok_or(INVALID)?;
    let buffers = context.buffers.as_mut().ok_or(INVALID)?;
    if offset > buffers[0].count
        || length > buffers[0].count - offset
        || allocs > buffers[1].count
        || patches > buffers[2].count
        || flags & !0x7f != 0
    {
        return Err(INVALID);
    }
    if length | allocs | patches | (flags & !15) | read::<u32>(p, 80) | read::<u32>(p, 360) != 0 {
        return Err(unsupported(
            "render command stream, patching, or private driver data",
        ));
    }
    let mut replacements = [None, None, None];
    for (i, stride) in [1, 8, 24].into_iter().enumerate() {
        if flags & (1 << i) != 0 {
            let count = read::<u32>(p, 32 + i * 16);
            replacements[i] = Some(Buffer::new(count, stride)?);
        }
    }
    // Failure to allocate any replacement leaves all previous mappings live.
    for (i, replacement) in replacements.into_iter().enumerate() {
        if let Some(new) = replacement {
            buffers[i] = new;
        }
        buffers[i].publish(p, 24 + i * 16);
    }
    write(p, 340, 0u32); // No submitted DMA buffers
    write(p, 344, 0u64);
    Ok(())
}

pub unsafe extern "win64" fn NtGdiDdDDIRender(p: *mut u8) -> NTSTATUS {
    status(render(p))
}

pub(in crate::misc::win32u) struct Operand {
    pub(in crate::misc::win32u) object: Arc<Object>,
    pub(in crate::misc::win32u) value: u64,
}

pub(in crate::misc::win32u) enum Operation {
    Barrier,
    // Occupies the FIFO until the submitting thread finishes its HWND paint.
    PresentPending,
    Wait(Vec<Operand>),
    Signal(Vec<Operand>, bool),
    Event(Arc<Event>),
}

struct Command {
    contexts: Vec<u32>,
    operation: Operation,
}

impl Operation {
    pub(super) fn ready(&self) -> bool {
        match self {
            Self::Event(_) | Self::Barrier => true,
            Self::PresentPending => false,
            Self::Wait(list) => list.iter().all(|operand| {
                let current = operand.object.value.load(Ordering::Acquire);
                match operand.object.kind {
                    Kind::Mutex => current == 0,
                    Kind::Semaphore(_) => current != 0,
                    Kind::Fence | Kind::Monitored => current >= operand.value,
                    Kind::Notification(_) => false,
                }
            }),
            Self::Signal(list, _) => list.iter().all(|operand| {
                if let Kind::Semaphore(max) = operand.object.kind {
                    operand.object.value.load(Ordering::Acquire) < u64::from(max)
                } else {
                    true
                }
            }),
        }
    }

    pub(super) fn execute(&self) {
        match self {
            Self::Barrier => std::sync::atomic::fence(Ordering::SeqCst),
            Self::PresentPending => unreachable!("pending presentations cannot be dequeued"),
            Self::Event(event) => event.set(),
            Self::Wait(list) => {
                for operand in list {
                    let value = &operand.object.value;
                    match operand.object.kind {
                        Kind::Mutex => value.store(1, Ordering::Release),
                        Kind::Semaphore(_) => {
                            value.fetch_sub(1, Ordering::AcqRel);
                        }
                        _ => (),
                    }
                }
            }
            Self::Signal(list, rewind) => {
                for operand in list {
                    let value = &operand.object.value;
                    match &operand.object.kind {
                        Kind::Mutex => value.store(0, Ordering::Release),
                        Kind::Semaphore(_) => {
                            value.fetch_add(1, Ordering::AcqRel);
                        }
                        Kind::Fence | Kind::Monitored if *rewind => {
                            value.store(operand.value, Ordering::Release)
                        }
                        Kind::Fence | Kind::Monitored => {
                            value.fetch_max(operand.value, Ordering::AcqRel);
                        }
                        Kind::Notification(event) => event.set(),
                    }
                }
            }
        }
    }
}

impl Registry {
    pub(super) fn present_device(&self, handle: u32) -> Result<u32> {
        let device = if let Some(ctx) = self.contexts.get(&handle) {
            if !ctx.queue.is_empty() {
                return Err(0xc01e_0102u32 as i32); // STATUS_GRAPHICS_ALLOCATION_BUSY
            }
            ctx.device
        } else {
            self.device(handle)?;
            if self
                .contexts
                .values()
                .any(|ctx| ctx.device == handle && !ctx.queue.is_empty())
                || self
                    .hw_queues
                    .values()
                    .any(|q| q.device == handle && !q.queue.is_empty())
            {
                return Err(0xc01e_0102u32 as i32);
            }
            handle
        };
        self.device(device)?;
        Ok(device)
    }

    pub(super) fn remove_contexts(&mut self, device: u32) {
        // Broadcast lists are confined to one device.
        self.contexts.retain(|_, context| context.device != device);
        IDLE.notify_all();
    }

    pub(in crate::misc::win32u) fn advance(&mut self) {
        // Snapshot CPU wait completions at each transition, including
        // a signal that is immediately followed by a permitted rewind.
        loop {
            self.sync.notify();
            if self.drain_ready_va_updates() {
                continue;
            }
            let next = self
                .contexts
                .iter()
                .filter_map(|(&token, context)| {
                    let command = context.queue.front()?;
                    if command.contexts[0] != token || !command.operation.ready() {
                        return None;
                    }
                    if !command.contexts.iter().all(|h| {
                        self.contexts
                            .get(h)
                            .and_then(|c| c.queue.front())
                            .is_some_and(|head| Arc::ptr_eq(command, head))
                    }) {
                        return None;
                    }
                    Some((
                        (
                            context.local_priority,
                            context.priority,
                            std::cmp::Reverse(token),
                        ),
                        command,
                    ))
                })
                .max_by_key(|(rank, _)| *rank)
                .map(|(_, op)| Arc::clone(op));
            if let Some(command) = next {
                for handle in &command.contexts {
                    if let Some(context) = self.contexts.get_mut(handle) {
                        context.queue.pop_front();
                    }
                }
                command.operation.execute();
                continue;
            }
            if let Some(command) = self.next_hw_command() {
                for handle in &command.queues {
                    if let Some(queue) = self.hw_queues.get_mut(handle) {
                        queue.queue.pop_front();
                    }
                }
                command.operation.execute();
                continue;
            }
            break;
        }
        IDLE.notify_all();
    }

    // A null-render broadcast has no DMA payload, but still takes a slot
    // in every participating FIFO. Later signals must wait for all of them.
    pub(in crate::misc::win32u) fn enqueue_barrier(&mut self, contexts: Vec<u32>) -> Result {
        self.enqueue(Command { contexts, operation: Operation::Barrier })
    }

    fn enqueue(&mut self, command: Command) -> Result {
        let command = Arc::new(command);
        for handle in &command.contexts {
            let context = self.contexts.get_mut(handle).ok_or(INVALID)?;
            context.queue.try_reserve(1).map_err(|_| NO_MEMORY)?;
        }
        for handle in &command.contexts {
            if let Some(context) = self.contexts.get_mut(handle) {
                context.queue.push_back(Arc::clone(&command));
            }
        }
        self.advance();
        Ok(())
    }
}

pub unsafe extern "win64" fn NtGdiDdDDIWaitForIdle(p: *const u8) -> NTSTATUS {
    if packet(p, 4, false).is_err() {
        return INVALID;
    }
    let device = read::<u32>(p, 0);
    let mut table = registry();
    loop {
        if let Err(error) = table.device(device) {
            return error;
        }
        if !table
            .contexts
            .values()
            .any(|c| c.device == device && !c.queue.is_empty())
            && !table
                .hw_queues
                .values()
                .any(|q| q.device == device && !q.queue.is_empty())
        {
            return STATUS_SUCCESS;
        }
        table = IDLE.wait(table).unwrap_or_else(|e| e.into_inner());
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Legacy,
    Gpu,
    Broadcast,
}

unsafe fn submit(p: *const u8, format: Format, signal: bool) -> Result {
    const AT_SUBMISSION: u32 = 1;
    const CPU_EVENT: u32 = 2;
    const REWIND: u32 = 4;
    let (contexts, count, tokens, flags, data) = match format {
        Format::Legacy => {
            packet(p, if signal { 140 } else { 136 }, false)?;
            let flags = if signal { read::<u32>(p, 136) } else { 0 };
            let [handle, count] = read::<[u32; 2]>(p, 0);
            if count > 32 || flags & !AT_SUBMISSION != 0 {
                return Err(INVALID);
            }
            (vec![handle], count, p.add(8).cast(), flags, 0u64)
        }
        Format::Gpu => {
            packet(p, 80, false)?;
            let [handle, count] = read::<[u32; 2]>(p, 0);
            (
                vec![handle],
                count,
                read::<*const u32>(p, 8),
                0,
                read(p, 16),
            )
        }
        Format::Broadcast => {
            packet(p, 96, false)?;
            let flags = read::<u32>(p, 16);
            let count = read::<u32>(p, 20) as usize;
            let handles = read::<*const u32>(p, 24);
            if !(1..=64).contains(&count) || flags & !(AT_SUBMISSION | CPU_EVENT | REWIND) != 0 {
                return Err(INVALID);
            }
            packet(handles.cast(), count * 4, false)?;
            let mut contexts = Vec::with_capacity(count);
            for i in 0..count {
                let token = handles.add(i).read_unaligned();
                if contexts.contains(&token) {
                    return Err(INVALID);
                }
                contexts.push(token);
            }
            (contexts, read(p, 0), read(p, 8), flags, read(p, 32))
        }
    };
    let mut table = registry();
    let device = table.contexts.get(&contexts[0]).ok_or(INVALID)?.device;
    let luid = table.device(device)?.luid;
    if !contexts.iter().all(|handle| {
        table
            .contexts
            .get(handle)
            .is_some_and(|c| c.device == device)
    }) {
        return Err(INVALID);
    }
    if flags & CPU_EVENT != 0 {
        if count != 0 || flags & REWIND != 0 {
            return Err(INVALID);
        }
        let event = handles::get_as::<Event>(data as HANDLE).ok_or(INVALID_HANDLE)?;
        return table.enqueue(Command {
            contexts,
            operation: Operation::Event(event),
        });
    }
    let count = count as usize;
    if count == 0 || count > table.sync.local.len() {
        return Err(INVALID);
    }
    packet(tokens.cast(), count * 4, false)?;
    let mut list = Vec::new();
    let mut seen = HashSet::new();
    list.try_reserve_exact(count).map_err(|_| NO_MEMORY)?;
    seen.try_reserve(count).map_err(|_| NO_MEMORY)?;
    let mut monitored = false;
    let mut plain_fence = false;
    for i in 0..count {
        let token = tokens.add(i).read_unaligned();
        let local = table.sync.local.get(&token).ok_or(INVALID)?;
        local.gpu_usable(device, luid, signal)?;
        let object = Arc::clone(&local.object);
        if !seen.insert(Arc::as_ptr(&object)) {
            return Err(INVALID);
        }
        match object.kind {
            Kind::Notification(_) if !signal => return Err(INVALID),
            Kind::Monitored => monitored = true,
            Kind::Fence => plain_fence = true,
            _ => (),
        }
        list.push(Operand { object, value: 0 });
    }
    // The x64 union holds either a pointer to monitored thresholds or a
    // single legacy fence value. Never reinterpret a mixed list as both.
    if (monitored && plain_fence)
        || (format == Format::Legacy && (monitored || plain_fence))
        || (signal && format == Format::Gpu && plain_fence)
        || (flags & REWIND != 0 && !monitored && !plain_fence)
    {
        return Err(INVALID);
    }
    let thresholds = data as *const u64;
    if monitored {
        packet(thresholds.cast(), count * 8, false)?;
    }
    for (i, operand) in list.iter_mut().enumerate() {
        operand.value = match operand.object.kind {
            Kind::Monitored => thresholds.add(i).read_unaligned(),
            Kind::Fence => data,
            _ => continue,
        };
        if signal
            && flags & REWIND == 0
            && operand.value < operand.object.value.load(Ordering::Acquire)
        {
            return Err(INVALID);
        }
    }
    let operation = if signal {
        Operation::Signal(list, flags & REWIND != 0)
    } else {
        Operation::Wait(list)
    };
    if signal && !operation.ready() && contexts.iter().all(|h| table.contexts[h].queue.is_empty()) {
        return Err(INVALID); // The semaphore is already full.
    }
    table.enqueue(Command {
        contexts,
        operation,
    })
}

pub unsafe extern "win64" fn NtGdiDdDDIWaitForSynchronizationObject(p: *const u8) -> NTSTATUS {
    status(submit(p, Format::Legacy, false))
}

pub unsafe extern "win64" fn NtGdiDdDDISignalSynchronizationObject(p: *const u8) -> NTSTATUS {
    status(submit(p, Format::Legacy, true))
}

pub unsafe extern "win64" fn NtGdiDdDDIWaitForSynchronizationObjectFromGpu(
    p: *const u8,
) -> NTSTATUS {
    status(submit(p, Format::Gpu, false))
}

pub unsafe extern "win64" fn NtGdiDdDDISignalSynchronizationObjectFromGpu(
    p: *const u8,
) -> NTSTATUS {
    status(submit(p, Format::Gpu, true))
}

pub unsafe extern "win64" fn NtGdiDdDDISignalSynchronizationObjectFromGpu2(
    p: *const u8,
) -> NTSTATUS {
    status(submit(p, Format::Broadcast, true))
}
