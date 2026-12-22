//! Win64 command-buffer imports. The dynamic integer-only hot path can still use
//! native MoltenVK procs directly. Static imports have no baked-in VkDevice, so
//! remember the device at allocation time and lazily resolve each command once
//! per device. Destroying the pool implicitly frees all its command buffers.

mod maintenance;

use super::{
    dispatch::Scope, vulkan_backend, VkCommandBufferAllocateInfo, VK_ERROR_INCOMPATIBLE_DRIVER,
    VK_ERROR_INITIALIZATION_FAILED,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_void, CStr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

#[derive(Clone)]
struct Binding {
    device: usize,
    pool: u64,
    procs: Arc<CommandProcs>,
}

#[derive(Default)]
struct Registry {
    by_buffer: HashMap<usize, Binding>,
    by_device: HashMap<usize, Arc<CommandProcs>>,
}

fn bindings() -> &'static RwLock<Registry> {
    static RECORDS: OnceLock<RwLock<Registry>> = OnceLock::new();
    RECORDS.get_or_init(|| RwLock::new(Registry::default()))
}

// Bumped under `bindings().write()` whenever any command-buffer binding is
// removed or overwritten so the lock-free per-thread lookup cache below can
// never serve a freed buffer or a reused device handle, while holding an `Arc`
// prevents use-after-free on concurrent teardown.
static REGISTRY_EPOCH: AtomicU64 = AtomicU64::new(1);

struct TlsCmdCache {
    epoch: u64,
    buffer: usize,
    procs: Option<Arc<CommandProcs>>,
}

thread_local! {
    static TLS_CMD: RefCell<TlsCmdCache> = const {
        RefCell::new(TlsCmdCache {
            epoch: 0,
            buffer: 0,
            procs: None,
        })
    };
}

#[inline]
fn clear_tls() {
    TLS_CMD.with(|cell| {
        let mut c = cell.borrow_mut();
        c.epoch = 0;
        c.buffer = 0;
        c.procs = None;
    });
}

#[inline]
fn store_tls(epoch: u64, buffer: usize, procs: Arc<CommandProcs>) {
    TLS_CMD.with(|cell| {
        let mut c = cell.borrow_mut();
        c.epoch = epoch;
        c.buffer = buffer;
        c.procs = Some(procs);
    });
}

pub(super) fn owner(buffer: usize) -> Option<usize> {
    bindings()
        .read()
        .unwrap()
        .by_buffer
        .get(&buffer)
        .map(|r| r.device)
}

pub(super) unsafe fn allocated(
    device: usize,
    info: &VkCommandBufferAllocateInfo,
    buffers: *const usize,
) {
    let mut replaced = false;
    {
        let mut records = bindings().write().unwrap();
        let batch = Binding {
            device,
            pool: info.command_pool,
            procs: records.by_device.entry(device).or_default().clone(),
        };
        for i in 0..info.command_buffer_count as usize {
            let buffer = buffers.add(i).read_unaligned();
            if buffer != 0 && records.by_buffer.insert(buffer, batch.clone()).is_some() {
                replaced = true;
            }
        }
        if replaced {
            REGISTRY_EPOCH.fetch_add(1, Ordering::Release);
        }
    }
    if replaced {
        clear_tls();
    }
}

pub(super) unsafe fn freed(device: usize, pool: u64, count: u32, buffers: *const usize) {
    let mut removed = false;
    {
        let mut records = bindings().write().unwrap();
        for i in 0..count as usize {
            let buffer = buffers.add(i).read_unaligned();
            if records
                .by_buffer
                .get(&buffer)
                .is_some_and(|r| r.device == device && r.pool == pool)
            {
                records.by_buffer.remove(&buffer);
                removed = true;
            }
        }
        if removed {
            REGISTRY_EPOCH.fetch_add(1, Ordering::Release);
        }
    }
    if removed {
        clear_tls();
    }
}

pub(super) fn forget_pool(device: usize, pool: u64) {
    let removed = {
        let mut records = bindings().write().unwrap();
        let before = records.by_buffer.len();
        records
            .by_buffer
            .retain(|_, r| r.device != device || r.pool != pool);
        let removed = records.by_buffer.len() != before;
        if removed {
            REGISTRY_EPOCH.fetch_add(1, Ordering::Release);
        }
        removed
    };
    if removed {
        clear_tls();
    }
}

pub(super) fn forget_device(device: usize) {
    let changed = {
        let mut records = bindings().write().unwrap();
        let before = records.by_buffer.len();
        records.by_buffer.retain(|_, r| r.device != device);
        let removed_dev = records.by_device.remove(&device).is_some();
        let changed = records.by_buffer.len() != before || removed_dev;
        if changed {
            REGISTRY_EPOCH.fetch_add(1, Ordering::Release);
        }
        changed
    };
    if changed {
        clear_tls();
    }
}

#[inline]
unsafe fn command_proc(
    buffer: usize,
    name: &CStr,
    slot: impl Fn(&CommandProcs) -> &OnceLock<Result<usize, i32>>,
) -> Result<usize, i32> {
    let epoch = REGISTRY_EPOCH.load(Ordering::Acquire);
    if let Some(cached) = TLS_CMD.with(|cell| {
        let c = cell.borrow();
        if c.epoch == epoch && c.buffer == buffer {
            c.procs.as_ref().and_then(|p| slot(p).get().copied())
        } else {
            None
        }
    }) {
        return cached;
    }
    let (binding, snap_epoch) = {
        let records = bindings().read().unwrap();
        let binding = records
            .by_buffer
            .get(&buffer)
            .ok_or(VK_ERROR_INITIALIZATION_FAILED)?;
        let snap_epoch = REGISTRY_EPOCH.load(Ordering::Acquire);
        if let Some(cached) = slot(&binding.procs).get().copied() {
            let procs = binding.procs.clone();
            drop(records);
            store_tls(snap_epoch, buffer, procs);
            return cached;
        }
        (binding.clone(), snap_epoch)
    };
    // Resolve outside the registry lock. Cache negative results too. This
    // device's enabled extensions cannot change during its lifetime.
    let address = Scope::Device
        .resolve(binding.device, name)
        .map(|p| p as usize);
    let _ = slot(&binding.procs).set(address);
    store_tls(snap_epoch, buffer, binding.procs);
    address
}

/// Resolve a command-buffer entrypoint via the per-device `CommandProcs` cache,
/// preserving `Scope::Command.resolve`'s `VK_ERROR_INCOMPATIBLE_DRIVER` status
/// when no Vulkan backend is available.
#[inline]
pub(super) unsafe fn resolve_cmd(
    buffer: usize,
    name: &CStr,
    slot: impl Fn(&CommandProcs) -> &OnceLock<Result<usize, i32>>,
) -> Result<*const c_void, i32> {
    match command_proc(buffer, name, slot) {
        Ok(ptr) => Ok(ptr as *const c_void),
        Err(VK_ERROR_INITIALIZATION_FAILED) if vulkan_backend().is_none() => {
            Err(VK_ERROR_INCOMPATIBLE_DRIVER)
        }
        Err(error) => Err(error),
    }
}

// Typed PFN declarations follow Wine 12 include/wine/vulkan.h, generated from
// the Khronos Vulkan registry (Copyright 2015-2026 The Khronos Group Inc.,
// Apache-2.0 OR MIT). All structures here are opaque pointers on both ABIs.
// The two calls with stack arguments beyond x7 place pointers on 8-byte
// boundaries after each u32 on Darwin, matching the Win64 argument slots.
macro_rules! command_imports {
    (@missing $error:ident, $args:tt) => {
        let _ = $error;
    };
    (@missing $error:ident, $args:tt => $fallback:ident) => {
        if $error == super::VK_ERROR_EXTENSION_NOT_PRESENT {
            maintenance::$fallback $args;
        }
    };
    ($($name:ident($($arg:ident : $ty:ty),* $(,)?) $(if $valid:expr)? $(=> $fallback:ident)?;)*) => {
        #[derive(Default)]
        pub(super) struct CommandProcs {
            line_stipple: OnceLock<Result<usize, i32>>,
            pub(super) begin_command_buffer: OnceLock<Result<usize, i32>>,
            pub(super) end_command_buffer: OnceLock<Result<usize, i32>>,
            pub(super) reset_command_buffer: OnceLock<Result<usize, i32>>,
            pub(super) cmd_begin_rendering: OnceLock<Result<usize, i32>>,
            pub(super) cmd_begin_rendering_khr: OnceLock<Result<usize, i32>>,
            pub(super) cmd_end_rendering: OnceLock<Result<usize, i32>>,
            pub(super) cmd_end_rendering_khr: OnceLock<Result<usize, i32>>,
            pub(super) cmd_pipeline_barrier2: OnceLock<Result<usize, i32>>,
            pub(super) cmd_pipeline_barrier2_khr: OnceLock<Result<usize, i32>>,
            pub(super) cmd_copy_buffer2: OnceLock<Result<usize, i32>>,
            pub(super) cmd_copy_buffer2_khr: OnceLock<Result<usize, i32>>,
            pub(super) cmd_copy_image2: OnceLock<Result<usize, i32>>,
            pub(super) cmd_copy_image2_khr: OnceLock<Result<usize, i32>>,
            pub(super) cmd_copy_buffer_to_image2: OnceLock<Result<usize, i32>>,
            pub(super) cmd_copy_buffer_to_image2_khr: OnceLock<Result<usize, i32>>,
            pub(super) cmd_copy_image_to_buffer2: OnceLock<Result<usize, i32>>,
            pub(super) cmd_copy_image_to_buffer2_khr: OnceLock<Result<usize, i32>>,
            pub(super) cmd_blit_image2: OnceLock<Result<usize, i32>>,
            pub(super) cmd_blit_image2_khr: OnceLock<Result<usize, i32>>,
            pub(super) cmd_resolve_image2: OnceLock<Result<usize, i32>>,
            pub(super) cmd_resolve_image2_khr: OnceLock<Result<usize, i32>>,
            $($name: OnceLock<Result<usize, i32>>,)*
        }

        $(
            pub(crate) unsafe extern "win64" fn $name(cmd: usize, $($arg: $ty),*) {
                if cmd == 0 $(|| !($valid))? {
                    return;
                }
                const SYMBOL: &CStr = match CStr::from_bytes_with_nul(
                    concat!(stringify!($name), "\0").as_bytes()
                ) {
                    Ok(s) => s,
                    Err(_) => unreachable!(),
                };
                let ptr = match command_proc(cmd, SYMBOL, |table| &table.$name) {
                    Ok(ptr) => ptr,
                    Err(error) => {
                        command_imports!(@missing error, (cmd, $($arg),*) $(=> $fallback)?);
                        return;
                    }
                };
                let call: unsafe extern "C" fn(usize, $($ty),*) = std::mem::transmute(ptr);
                call(cmd, $($arg),*);
            }
        )*
    };
}

command_imports! {
    vkCmdBeginQuery(pool: u64, query: u32, flags: u32) if pool != 0;
    vkCmdEndQuery(pool: u64, query: u32) if pool != 0;
    vkCmdResetQueryPool(pool: u64, first: u32, count: u32) if pool != 0;
    vkCmdWriteTimestamp(stage: u32, pool: u64, query: u32) if pool != 0;
    vkCmdCopyQueryPoolResults(pool: u64, first: u32, count: u32, dst: u64,
        offset: u64, stride: u64, flags: u32) if pool != 0 && dst != 0;

    vkCmdBeginRenderPass(begin: *const c_void, contents: u32) if !begin.is_null();
    vkCmdBeginRenderPass2(begin: *const c_void, subpass: *const c_void)
        if !begin.is_null() && !subpass.is_null();
    vkCmdEndRenderPass();
    vkCmdEndRenderPass2(end: *const c_void) if !end.is_null();
    vkCmdNextSubpass(contents: u32);
    vkCmdNextSubpass2(begin: *const c_void, end: *const c_void)
        if !begin.is_null() && !end.is_null();
    vkCmdExecuteCommands(count: u32, buffers: *const usize) if count > 0 && !buffers.is_null();

    vkCmdBindDescriptorSets(bind_point: u32, layout: u64, first: u32, count: u32, sets: *const u64,
        offset_count: u32, offsets: *const u32)
        if (count == 0 || !sets.is_null()) && (offset_count == 0 || !offsets.is_null());
    vkCmdBindDescriptorSets2(info: *const c_void) if !info.is_null() => bind_sets;
    vkCmdBindIndexBuffer(buffer: u64, offset: u64, index_type: u32);
    vkCmdBindIndexBuffer2(buffer: u64, offset: u64, size: u64, index_type: u32) => bind_index;
    vkCmdBindPipeline(bind_point: u32, pipeline: u64) if pipeline != 0;
    vkCmdBindVertexBuffers(first: u32, count: u32, buffers: *const u64, offsets: *const u64)
        if count > 0 && !buffers.is_null() && !offsets.is_null();
    vkCmdBindVertexBuffers2(first: u32, count: u32, buffers: *const u64, offsets: *const u64,
        sizes: *const u64, strides: *const u64)
        if count > 0 && !buffers.is_null() && !offsets.is_null();

    vkCmdBlitImage(src: u64, src_layout: u32, dst: u64, dst_layout: u32,
        count: u32, regions: *const c_void, filter: u32) if count > 0 && !regions.is_null();
    vkCmdClearAttachments(count: u32, attachments: *const c_void, rect_count: u32,
        rects: *const c_void)
        if count > 0 && !attachments.is_null() && rect_count > 0 && !rects.is_null();
    vkCmdClearColorImage(image: u64, layout: u32, color: *const c_void, count: u32,
        ranges: *const c_void) if !color.is_null() && count > 0 && !ranges.is_null();
    vkCmdClearDepthStencilImage(image: u64, layout: u32, depth_stencil: *const c_void,
        count: u32, ranges: *const c_void)
        if !depth_stencil.is_null() && count > 0 && !ranges.is_null();
    vkCmdCopyBuffer(src: u64, dst: u64, count: u32, regions: *const c_void)
        if count > 0 && !regions.is_null();
    vkCmdCopyBufferToImage(src: u64, dst: u64, dst_layout: u32, count: u32,
        regions: *const c_void) if count > 0 && !regions.is_null();
    vkCmdCopyImage(src: u64, src_layout: u32, dst: u64, dst_layout: u32, count: u32,
        regions: *const c_void) if count > 0 && !regions.is_null();
    vkCmdCopyImageToBuffer(src: u64, src_layout: u32, dst: u64, count: u32,
        regions: *const c_void) if count > 0 && !regions.is_null();
    vkCmdResolveImage(src: u64, src_layout: u32, dst: u64, dst_layout: u32, count: u32,
        regions: *const c_void) if count > 0 && !regions.is_null();
    vkCmdFillBuffer(dst: u64, offset: u64, size: u64, data: u32) if dst != 0;
    vkCmdUpdateBuffer(dst: u64, offset: u64, size: u64, data: *const c_void)
        if dst != 0 && !data.is_null();

    vkCmdDispatch(x: u32, y: u32, z: u32);
    vkCmdDispatchBase(base_x: u32, base_y: u32, base_z: u32, x: u32, y: u32, z: u32);
    vkCmdDispatchIndirect(buffer: u64, offset: u64) if buffer != 0;
    vkCmdDraw(vertices: u32, instances: u32, first_vertex: u32, first_instance: u32);
    vkCmdDrawIndexed(indices: u32, instances: u32, first_index: u32, vertex_offset: i32,
        first_instance: u32);
    vkCmdDrawIndexedIndirect(buffer: u64, offset: u64, count: u32, stride: u32) if buffer != 0;
    vkCmdDrawIndexedIndirectCount(buffer: u64, offset: u64, count_buffer: u64,
        count_offset: u64, max_count: u32, stride: u32) if buffer != 0 && count_buffer != 0;
    vkCmdDrawIndirect(buffer: u64, offset: u64, count: u32, stride: u32) if buffer != 0;
    vkCmdDrawIndirectCount(buffer: u64, offset: u64, count_buffer: u64,
        count_offset: u64, max_count: u32, stride: u32) if buffer != 0 && count_buffer != 0;

    vkCmdSetEvent(event: u64, stages: u32) if event != 0;
    vkCmdResetEvent(event: u64, stages: u32) if event != 0;
    vkCmdPipelineBarrier(src: u32, dst: u32, flags: u32,
        memory_count: u32, memory: *const c_void, buffer_count: u32, buffers: *const c_void,
        image_count: u32, images: *const c_void)
        if (memory_count == 0 || !memory.is_null()) && (buffer_count == 0 || !buffers.is_null())
            && (image_count == 0 || !images.is_null());
    vkCmdWaitEvents(count: u32, events: *const u64, src: u32, dst: u32,
        memory_count: u32, memory: *const c_void, buffer_count: u32, buffers: *const c_void,
        image_count: u32, images: *const c_void)
        if count > 0 && !events.is_null() && (memory_count == 0 || !memory.is_null())
            && (buffer_count == 0 || !buffers.is_null()) && (image_count == 0 || !images.is_null());

    vkCmdPushConstants(layout: u64, stages: u32, offset: u32, size: u32, values: *const c_void)
        if !values.is_null();
    vkCmdPushConstants2(info: *const c_void) if !info.is_null() => push_constants;
    vkCmdPushDescriptorSet(bind_point: u32, layout: u64, set: u32, count: u32,
        writes: *const c_void) if count == 0 || !writes.is_null();
    vkCmdPushDescriptorSet2(info: *const c_void) if !info.is_null() => push_set;
    vkCmdPushDescriptorSetWithTemplate(template: u64, layout: u64, set: u32, data: *const c_void)
        if !data.is_null();
    vkCmdPushDescriptorSetWithTemplate2(info: *const c_void) if !info.is_null() => push_template;

    // blendConstants[4] decays to a pointer. This is not a by-value float ABI.
    vkCmdSetBlendConstants(constants: *const f32) if !constants.is_null();
    vkCmdSetCullMode(mode: u32);
    vkCmdSetDepthBiasEnable(enabled: u32);
    vkCmdSetDepthBoundsTestEnable(enabled: u32);
    vkCmdSetDepthCompareOp(op: u32);
    vkCmdSetDepthTestEnable(enabled: u32);
    vkCmdSetDepthWriteEnable(enabled: u32);
    vkCmdSetDeviceMask(mask: u32);
    vkCmdSetFrontFace(front: u32);
    vkCmdSetPrimitiveRestartEnable(enabled: u32);
    vkCmdSetPrimitiveTopology(topology: u32);
    vkCmdSetRasterizerDiscardEnable(enabled: u32);
    vkCmdSetRenderingAttachmentLocations(info: *const c_void) if !info.is_null();
    vkCmdSetRenderingInputAttachmentIndices(info: *const c_void) if !info.is_null();
    vkCmdSetScissor(first: u32, count: u32, scissors: *const c_void)
        if count == 0 || !scissors.is_null();
    vkCmdSetScissorWithCount(count: u32, scissors: *const c_void)
        if count == 0 || !scissors.is_null();
    vkCmdSetStencilCompareMask(faces: u32, mask: u32);
    vkCmdSetStencilOp(faces: u32, fail: u32, pass: u32, depth_fail: u32, compare: u32);
    vkCmdSetStencilReference(faces: u32, reference: u32);
    vkCmdSetStencilTestEnable(enabled: u32);
    vkCmdSetStencilWriteMask(faces: u32, mask: u32);
    vkCmdSetViewport(first: u32, count: u32, viewports: *const c_void)
        if count == 0 || !viewports.is_null();
    vkCmdSetViewportWithCount(count: u32, viewports: *const c_void)
        if count == 0 || !viewports.is_null();
}

// This explicit declaration also gets the win64-abi narrow scalar guard on
// ARM64. Guest callers need only initialize the low 16 bits of the third slot.
pub(crate) unsafe extern "win64" fn vkCmdSetLineStipple(cmd: usize, factor: u32, pattern: u16) {
    if cmd == 0 || !(1..=256).contains(&factor) {
        return;
    }
    let Ok(ptr) = command_proc(cmd, c"vkCmdSetLineStipple", |table| &table.line_stipple) else {
        return;
    };
    let call: unsafe extern "C" fn(usize, u32, u16) = std::mem::transmute(ptr);
    call(cmd, factor, pattern);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    fn allocation(pool: u64, count: u32) -> VkCommandBufferAllocateInfo {
        VkCommandBufferAllocateInfo {
            s_type: super::super::VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
            p_next: null(),
            command_pool: pool,
            level: 0,
            command_buffer_count: count,
        }
    }

    // Each recorder captures the values reaching the native C call site, so
    // a swapped argument, truncated handle or lost stack word is observable.
    unsafe extern "C" fn record_wait(
        cmd: usize,
        count: u32,
        events: *const u64,
        src: u32,
        dst: u32,
        memory_count: u32,
        memory: *const c_void,
        buffer_count: u32,
        buffers: *const c_void,
        image_count: u32,
        images: *const c_void,
    ) {
        (cmd as *mut [usize; 10]).write_unaligned([
            count as usize,
            events as usize,
            src as usize,
            dst as usize,
            memory_count as usize,
            memory as usize,
            buffer_count as usize,
            buffers as usize,
            image_count as usize,
            images as usize,
        ]);
    }

    unsafe extern "C" fn record_stipple(cmd: usize, factor: u32, pattern: u16) {
        (cmd as *mut [usize; 2]).write_unaligned([factor as usize, pattern as usize]);
    }

    #[test]
    fn command_slots_preserve_wide_calls_validate_counted_pointers_and_retire_on_free() {
        let mut recorded = [0usize; 10];
        let buffer = recorded.as_mut_ptr() as usize;
        let pool = 0xdead_beef_0000_0001;
        let device = buffer + 1;
        unsafe {
            allocated(device, &allocation(pool, 1), &buffer);
            let cache = bindings().read().unwrap().by_buffer[&buffer].procs.clone();
            cache
                .vkCmdWaitEvents
                .set(Ok(record_wait as *const () as usize))
                .unwrap();
            cache
                .line_stipple
                .set(Ok(record_stipple as *const () as usize))
                .unwrap();
            let events = [1u64; 2];
            let memory = events.as_ptr().cast();
            let buffers = events.as_ptr().add(1).cast();
            let images = std::ptr::addr_of!(device).cast();
            vkCmdWaitEvents(
                buffer,
                2,
                events.as_ptr(),
                3,
                4,
                5,
                memory,
                6,
                buffers,
                7,
                null(),
            );
            assert_eq!(recorded, [0; 10]);
            vkCmdWaitEvents(
                buffer,
                2,
                events.as_ptr(),
                3,
                4,
                5,
                memory,
                6,
                buffers,
                7,
                images,
            );
            assert_eq!(
                recorded,
                [
                    2,
                    events.as_ptr() as usize,
                    3,
                    4,
                    5,
                    memory as usize,
                    6,
                    buffers as usize,
                    7,
                    images as usize
                ]
            );
            vkCmdSetLineStipple(buffer, 256, 0xfe01);
            vkCmdSetLineStipple(buffer, 257, 0x1234);
            assert_eq!(recorded[..2], [256, 0xfe01]);
            freed(device, pool, 1, &buffer);
            vkCmdSetLineStipple(buffer, 1, 0xffff);
            assert_eq!(recorded[..2], [256, 0xfe01]);
            forget_device(device);
        }
    }

    #[test]
    fn ownership_handles_batch_unaligned_free_pool_and_device_teardown() {
        let mut storage = [0u8; 17];
        let a = storage.as_ptr() as usize;
        let b = a + 1;
        let c = a + 2;
        let d = a + 3;
        let first = a + 4;
        let second = a + 5;
        unsafe {
            let ptr = storage.as_mut_ptr().add(1).cast::<usize>();
            ptr.write_unaligned(a);
            ptr.add(1).write_unaligned(b);
            allocated(first, &allocation(1, 2), ptr);
            allocated(first, &allocation(2, 1), &c);
            allocated(second, &allocation(1, 1), &d);
            assert_eq!(owner(a), Some(first));
            assert_eq!(owner(d), Some(second));
            {
                let registry = bindings().read().unwrap();
                let all = &registry.by_buffer;
                assert!(Arc::ptr_eq(&all[&a].procs, &all[&c].procs));
                assert!(!Arc::ptr_eq(&all[&a].procs, &all[&d].procs));
            }
            freed(first, 2, 1, ptr);
            assert!(bindings().read().unwrap().by_buffer.contains_key(&a));
            freed(first, 1, 1, ptr);
            assert!(!bindings().read().unwrap().by_buffer.contains_key(&a));
            assert!(bindings().read().unwrap().by_buffer.contains_key(&b));
        }
        forget_pool(first, 1);
        assert!(!bindings().read().unwrap().by_buffer.contains_key(&b));
        assert!(bindings().read().unwrap().by_buffer.contains_key(&c));
        let old = bindings().read().unwrap().by_device[&first].clone();
        forget_device(first);
        assert!(!bindings().read().unwrap().by_buffer.contains_key(&c));
        assert!(!bindings().read().unwrap().by_device.contains_key(&first));
        // A reused native handle must never inherit cached function pointers.
        unsafe { allocated(first, &allocation(1, 1), &a) };
        assert!(!Arc::ptr_eq(
            &old,
            &bindings().read().unwrap().by_device[&first]
        ));
        forget_device(first);
        assert!(bindings().read().unwrap().by_buffer.contains_key(&d));
        forget_device(second);
    }
}
