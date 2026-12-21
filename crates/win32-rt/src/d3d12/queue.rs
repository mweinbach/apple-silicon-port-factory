//! ID3D12CommandQueue1 and ID3D12CommandAllocator.

use super::cmdlist;
use super::com::*;
use super::cs;
use super::device::{current_health, Health};
use super::tr::tr;
use super::failed;
use super::fence;
use super::vtables::*;
use crate::types::*;
use d3d12_metal::metal::cmdlist::CommandAllocator as MtlAllocator;
use d3d12_metal::metal::queue::{ListType, Queue};
use d3d12_metal::types::CommandQueueDesc;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Queue
// ---------------------------------------------------------------------------

pub struct CommandQueue {
    pub q: Arc<Queue>,
    pub desc: CommandQueueDesc,
    pub(super) health: Arc<Health>,
}

static QCLASS: OnceLock<Class> = OnceLock::new();

impl ComClass for CommandQueue {
    fn belongs_to(&self, device: &super::device::Device) -> bool {
        device.owns(&self.health)
    }

    fn class() -> &'static Class {
        class_once(&QCLASS, || Class {
            name: "ID3D12CommandQueue1",
            vtbl: build_named::<CommandQueue>(
                "ID3D12CommandQueue1",
                ID3D12CommandQueue1,
                &[
                    m!("ExecuteCommandLists" => execute_command_lists),
                    m!("SetMarker" => marker),
                    m!("BeginEvent" => marker),
                    m!("EndEvent" => end_event),
                    m!("Signal" => signal),
                    m!("Wait" => wait),
                    m!("GetTimestampFrequency" => get_timestamp_frequency),
                    m!("GetDesc" => get_desc),
                ],
            ),
            iids: &[IID_ID3D12Object, IID_ID3D12DeviceChild, IID_ID3D12Pageable, IID_ID3D12CommandQueue, IID_ID3D12CommandQueue1],
        })
    }

    fn final_release(&self) {
        // Outstanding GPU work keeps Metal objects alive by itself; wait so
        // deferred releases run and the app's "release after idle" holds.
        cs::flush();
        self.q.wait_idle();
    }
}

pub type PQ = *mut Obj<CommandQueue>;

pub unsafe fn from_ptr<'a>(p: *mut c_void) -> Option<&'a CommandQueue> {
    Obj::<CommandQueue>::from_iface(p).map(|o| &(*o).inner)
}

/// Submit a single closed D3D12 command list on `queue` (used by internal
/// present-time frame-generation hooks).
pub(crate) unsafe fn submit_one_list(queue: *mut c_void, list: *mut c_void) {
    let Some(q) = Obj::<CommandQueue>::from_iface(queue) else {
        return;
    };
    let arr = [list];
    execute_command_lists(q, 1, arr.as_ptr());
}

/// Reset a `CommandAllocator` COM interface owned by an internal caller.
pub(crate) unsafe fn reset_allocator(alloc: *mut c_void) -> HRESULT {
    let Some(a) = Obj::<CommandAllocator>::from_iface(alloc) else {
        return E_INVALIDARG;
    };
    allocator_reset(a)
}

pub unsafe fn create(desc: *const CommandQueueDesc, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    if desc.is_null() {
        return failed!(E_INVALIDARG, "CreateCommandQueue: null desc");
    }
    let d = std::ptr::read_unaligned(desc);
    let Some(kind) = ListType::from_raw(d.Type).filter(|k| *k != ListType::Bundle) else {
        return failed!(E_INVALIDARG, "CreateCommandQueue: type {}", d.Type);
    };
    if out.is_null() {
        return S_FALSE;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    let Some(q) = Queue::new(kind, &format!("D3D12 {kind:?} queue")) else {
        return failed!(E_OUTOFMEMORY, "CreateCommandQueue({d:?}): MTL4CommandQueue creation failed");
    };
    let o = Obj::new(CommandQueue { q: Arc::new(q), desc: d, health: current_health() });
    let hr = query_out_obj(o, riid, out);
    Obj::release(o);
    log::info!(target: "d3d", "CreateCommandQueue({d:?}) -> {hr:#x} ({:?})", std::ptr::read_unaligned(out));
    hr
}

static ECL_CALLS_TOTAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static ECL_LISTS_TOTAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static SUBMIT_CBS_TOTAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static LAST_SUBMIT_TID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Monotonic D3D12 command-queue submission counters:
/// `(execute_command_lists_calls, submitted_lists, admitted_metal_cbs, last_caller_tid)`.
pub fn submit_counters() -> (u64, u64, u64, u32) {
    (
        ECL_CALLS_TOTAL.load(std::sync::atomic::Ordering::Relaxed),
        ECL_LISTS_TOTAL.load(std::sync::atomic::Ordering::Relaxed),
        SUBMIT_CBS_TOTAL.load(std::sync::atomic::Ordering::Relaxed),
        LAST_SUBMIT_TID.load(std::sync::atomic::Ordering::Relaxed),
    )
}

// Keep the common small array inline, including across the CS handoff.
// Validate the complete call before preparing a single Metal command buffer.
type ListPtr = cs::SendPtr<Obj<cmdlist::CommandList>>;

unsafe extern "win64" fn execute_command_lists(this: PQ, n: u32, lists: *const *mut c_void) {
    crate::shadow::guard_host("d3d12 ExecuteCommandLists");
    ECL_CALLS_TOTAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    LAST_SUBMIT_TID.store(crate::teb::current_tid() as u32, std::sync::atomic::Ordering::Relaxed);
    let queue = Obj::get(this);
    if queue.health.removed() || n == 0 {
        return;
    }
    if lists.is_null() {
        log::error!(target: "d3d", "ExecuteCommandLists dropped entire batch: null array");
        return;
    }
    super::tr::sync_uploads();
    tr!(
        let ids: Vec<u64> = (0..n as usize).map(|i| std::ptr::read_unaligned(lists.add(i)) as u64).collect();
        Call::ExecuteCommandLists { queue: this as u64, lists: U64s::from_slice(&ids) }
    );
    let t_ecl = d3d12_metal::metal::queue::capture_submit_timestamp();
    let n = n as usize;
    let empty: ListPtr = cs::SendPtr(std::ptr::null());
    let mut inline = [empty; 8];
    let mut overflow = Vec::new();
    let ls = if n <= inline.len() {
        &mut inline[..n]
    } else {
        overflow.resize(n, empty);
        &mut overflow[..]
    };
    let mut native = false;
    for (i, slot) in ls.iter_mut().enumerate() {
        let p = std::ptr::read_unaligned(lists.add(i));
        let Some(l) = Obj::<cmdlist::CommandList>::from_iface(p) else {
            log::error!(target: "d3d", "ExecuteCommandLists dropped entire batch: foreign list {i}");
            return;
        };
        let Some(observe) = Obj::get(l).can_submit(
            &queue.health, i, p as usize, this as usize, queue.q.kind,
        ) else { return };
        native |= observe;
        *slot = cs::SendPtr(l);
    }
    // The backend claims native recordings. A reference-only member of a
    // mixed batch needs the same protection, even across separate calls.
    for (i, l) in ls.iter().enumerate() {
        if !Obj::get(l.get().cast_mut()).claim_submission(native) {
            queue.health.remove(
                DXGI_ERROR_DRIVER_INTERNAL_ERROR,
                format!("ExecuteCommandLists rejected batch: list {i} already submitted or repeated. Metal requires a fresh recording"),
            );
            return;
        }
    }
    let kind = queue.q.kind as u32;
    crate::hitch::queue_op(crate::hitch::QOP_ECL_CALL, kind, n as u64, 0);
    if crate::wait_trace::enabled() {
        crate::wait_trace::record_queue_op(crate::wait_trace::QueueSubKind::EclCall, kind, 0, n as u64);
    }
    if !cs::enabled() {
        submit_lists(&queue.q, &queue.health, ls, native, t_ecl);
        return;
    }
    for l in ls {
        Obj::add_ref(l.get().cast_mut());
    }
    let q = queue.q.clone();
    let health = queue.health.clone();
    let target = cs::push_job(move || {
        let ls = if overflow.is_empty() { &inline[..n] } else { &overflow[..] };
        submit_lists(&q, &health, ls, native, t_ecl);
        for l in ls {
            Obj::release(l.get().cast_mut());
        }
    }, true);
    if native && !d3d12_metal::metal::compat_async_replay() {
        // A following Signal or GetDeviceRemovedReason must observe rejection.
        // Admission also consumes volatile descriptors at the Execute boundary.
        cs::wait_for_replay(target);
    }
}

unsafe fn submit_lists(q: &Queue, health: &Arc<Health>, ls: &[ListPtr], native: bool, t_ecl: u64) {
    if health.removed() {
        return;
    }
    let n = ls.len();
    let scope = crate::hitch::Scope::enter(crate::hitch::ActKind::CmdSubmit, n as u64);
    let mut batch = q.begin_prepare(t_ecl);
    for (i, l) in ls.iter().enumerate() {
        let mut g = Obj::get(l.get().cast_mut()).state.lock().unwrap();
        if g.l.is_open() || g.close_hr != S_OK {
            drop(g);
            health.remove(DXGI_ERROR_INVALID_CALL, format!("ExecuteCommandLists rejected batch: list {i} did not close"));
            return;
        }
        if native {
            // A reference-only list may have closed under the compatibility
            // policy. Do not silently omit its failed commands in a mixed call.
            if let Some((_, e)) = &g.error {
                let detail = format!("ExecuteCommandLists rejected mixed batch: list {i}: {e}");
                drop(g);
                health.remove(DXGI_ERROR_DRIVER_INTERNAL_ERROR, detail);
                return;
            }
            if g.l.kind != q.kind {
                let detail = format!("ExecuteCommandLists rejected batch: {:?} list {i} on {:?} queue", g.l.kind, q.kind);
                drop(g);
                health.remove(DXGI_ERROR_INVALID_CALL, detail);
                return;
            }
        }
        q.prepare_list(&mut batch, &mut g.l, i);
    }
    let device = health.clone();
    let res = match q.try_submit_prepared_with_native_fault(batch, move |e| {
        device.remove(DXGI_ERROR_DRIVER_INTERNAL_ERROR, format!("native completion: {e}"));
    }) {
        Ok(res) => res,
        Err(e) => {
            // Admission can reject a legal D3D binding the renderer cannot
            // prove. Preserve its exact diagnostic without claiming a GPU hang.
            health.remove(DXGI_ERROR_DRIVER_INTERNAL_ERROR, format!("ExecuteCommandLists rejected batch ({n} lists): {e}"));
            return;
        }
    };
    ECL_LISTS_TOTAL.fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
    let elapsed_ns = scope.elapsed_ns();
    drop(scope);
    if crate::wait_trace::enabled() {
        crate::wait_trace::record_queue_op(
            crate::wait_trace::QueueSubKind::EclExec,
            q.kind as u32,
            res.timeline_value,
            res.submitted_cbs as u64,
        );
    }
    SUBMIT_CBS_TOTAL.fetch_add(res.submitted_cbs as u64, std::sync::atomic::Ordering::Relaxed);
    crate::hitch::record_cmd_submit(res.submitted_cbs as u64, elapsed_ns);
    log::trace!(
        target: "d3d",
        "ExecuteCommandLists({n}) -> {} command buffers, timeline {}",
        res.submitted_cbs,
        res.timeline_value
    );
}

/// PIX markers: no semantics (Metal debug groups would need an open encoder).
unsafe extern "win64" fn marker(_this: PQ, _meta: u32, _data: *const c_void, _size: u32) {}
unsafe extern "win64" fn end_event(_this: PQ) {}

unsafe extern "win64" fn signal(this: PQ, f: *mut c_void, v: u64) -> HRESULT {
    crate::shadow::guard_host("d3d12 CommandQueue::Signal");
    tr!(Call::QueueSignal { queue: this as u64, fence: f as u64, value: v });
    let fp = f;
    let Some(f) = fence::from_ptr(f) else { return failed!(E_INVALIDARG, "ID3D12CommandQueue::Signal: foreign fence {f:?}") };
    let queue = Obj::get(this);
    if queue.health.removed() || f.health.removed() { return DXGI_ERROR_DEVICE_REMOVED; }
    if !Arc::ptr_eq(&queue.health, &f.health) { return E_INVALIDARG; }
    let kind = queue.q.kind as u32;
    let fence_id = f.id;
    crate::hitch::queue_op(crate::hitch::QOP_SIGNAL_CALL, kind, fp as u64, v);
    if crate::wait_trace::enabled() {
        crate::wait_trace::record_queue_op(
            crate::wait_trace::QueueSubKind::SignalCall,
            kind,
            fence_id,
            v,
        );
    }
    if !cs::enabled() {
        if crate::wait_trace::enabled() {
            crate::wait_trace::record_queue_op(
                crate::wait_trace::QueueSubKind::SignalExec,
                kind,
                fence_id,
                v,
            );
        }
        Obj::get(this).q.signal(&f.f, v);
        return S_OK;
    }
    let q = queue.q.clone();
    let health = queue.health.clone();
    let fp = cs::SendPtr(fp as *const c_void);
    com_add_ref(fp.0 as *mut c_void);
    cs::submit_queue_op(move || {
        crate::hitch::queue_op(crate::hitch::QOP_SIGNAL_EXEC, kind, fp.get() as u64, v);
        if crate::wait_trace::enabled() {
            crate::wait_trace::record_queue_op(
                crate::wait_trace::QueueSubKind::SignalExec,
                kind,
                fence_id,
                v,
            );
        }
        if !health.removed() {
            q.signal(&Obj::get(fp.get() as fence::PF).f, v);
        }
        com_release(fp.get() as *mut c_void);
    });
    S_OK
}

unsafe extern "win64" fn wait(this: PQ, f: *mut c_void, v: u64) -> HRESULT {
    tr!(Call::QueueWait { queue: this as u64, fence: f as u64, value: v });
    let fp = f;
    let Some(f) = fence::from_ptr(f) else { return failed!(E_INVALIDARG, "ID3D12CommandQueue::Wait: foreign fence {f:?}") };
    let queue = Obj::get(this);
    if queue.health.removed() || f.health.removed() { return DXGI_ERROR_DEVICE_REMOVED; }
    if !Arc::ptr_eq(&queue.health, &f.health) { return E_INVALIDARG; }
    f.note_wait(v);
    let kind = queue.q.kind as u32;
    let fence_id = f.id;
    crate::hitch::queue_op(crate::hitch::QOP_WAIT_CALL, kind, fp as u64, v);
    if crate::wait_trace::enabled() {
        crate::wait_trace::record_queue_op(
            crate::wait_trace::QueueSubKind::WaitCall,
            kind,
            fence_id,
            v,
        );
    }
    if !cs::enabled() {
        if crate::wait_trace::enabled() {
            crate::wait_trace::record_queue_op(
                crate::wait_trace::QueueSubKind::WaitExec,
                kind,
                fence_id,
                v,
            );
        }
        Obj::get(this).q.wait(&f.f, v);
        return S_OK;
    }
    let q = queue.q.clone();
    let health = queue.health.clone();
    let fp = cs::SendPtr(fp as *const c_void);
    com_add_ref(fp.0 as *mut c_void);
    cs::submit_queue_op(move || {
        crate::hitch::queue_op(crate::hitch::QOP_WAIT_EXEC, kind, fp.get() as u64, v);
        if crate::wait_trace::enabled() {
            crate::wait_trace::record_queue_op(
                crate::wait_trace::QueueSubKind::WaitExec,
                kind,
                fence_id,
                v,
            );
        }
        if !health.removed() {
            q.wait(&Obj::get(fp.get() as fence::PF).f, v);
        }
        com_release(fp.get() as *mut c_void);
    });
    S_OK
}

unsafe extern "win64" fn get_timestamp_frequency(_this: PQ, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, d3d12_metal::metal::query::timestamp_frequency());
    S_OK
}

unsafe extern "win64" fn get_desc(this: PQ, ret: *mut CommandQueueDesc) -> *mut CommandQueueDesc {
    std::ptr::write_unaligned(ret, Obj::get(this).desc);
    ret
}

// ---------------------------------------------------------------------------
// Allocator
// ---------------------------------------------------------------------------

pub struct CommandAllocator {
    pub a: Arc<MtlAllocator>,
    pub(super) health: Arc<Health>,
    usage: Arc<Mutex<AllocatorState>>,
}

#[derive(Default)]
struct AllocatorState {
    generation: u64,
    recording: bool,
}

/// Capture on the calling thread. A later Reset can already be enqueued
/// when the CS thread executes an earlier (valid) batch.
pub(super) struct AllocatorUse {
    usage: Arc<Mutex<AllocatorState>>,
    generation: u64,
    pub(super) open: bool,
}

impl CommandAllocator {
    pub(super) fn begin(&self, kind: ListType) -> Result<AllocatorUse, HRESULT> {
        let mut usage = self.usage.lock().unwrap();
        if self.health.removed() {
            return Err(DXGI_ERROR_DEVICE_REMOVED);
        }
        if self.a.kind != kind || usage.recording {
            return Err(failed!(E_INVALIDARG, "command allocator has the wrong type or is already recording"));
        }
        usage.recording = true;
        Ok(AllocatorUse { usage: self.usage.clone(), generation: usage.generation, open: true })
    }
}

impl AllocatorUse {
    pub(super) fn close(&mut self) {
        if self.open {
            self.usage.lock().unwrap().recording = false;
            self.open = false;
        }
    }

    pub(super) fn stale(&self) -> bool {
        self.usage.lock().unwrap().generation != self.generation
    }
}

impl Drop for AllocatorUse {
    fn drop(&mut self) {
        self.close();
    }
}

static ACLASS: OnceLock<Class> = OnceLock::new();

impl ComClass for CommandAllocator {
    fn belongs_to(&self, device: &super::device::Device) -> bool {
        device.owns(&self.health)
    }

    fn class() -> &'static Class {
        class_once(&ACLASS, || Class {
            name: "ID3D12CommandAllocator",
            vtbl: build_named::<CommandAllocator>("ID3D12CommandAllocator", ID3D12CommandAllocator, &[m!("Reset" => allocator_reset)]),
            iids: &[IID_ID3D12Object, IID_ID3D12DeviceChild, IID_ID3D12Pageable, IID_ID3D12CommandAllocator],
        })
    }

    fn final_release(&self) {
        cs::defer_gpu_drop(self.a.clone());
    }
}

pub unsafe fn allocator_from_ptr<'a>(p: *mut c_void) -> Option<&'a CommandAllocator> {
    Obj::<CommandAllocator>::from_iface(p).map(|o| &(*o).inner)
}

pub unsafe fn create_allocator(ty: u32, riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let Some(kind) = ListType::from_raw(ty) else { return failed!(E_INVALIDARG, "CreateCommandAllocator: type {ty}") };
    if out.is_null() {
        return S_FALSE;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    let Some(a) = MtlAllocator::new(kind) else { return failed!(E_OUTOFMEMORY, "CreateCommandAllocator({kind:?}): newCommandAllocator failed") };
    let o = Obj::new(CommandAllocator { a: Arc::new(a), health: current_health(), usage: Arc::default() });
    let hr = query_out_obj(o, riid, out);
    Obj::release(o);
    hr
}

/// Ordered on the CS thread after the commands recorded with the allocator.
unsafe extern "win64" fn allocator_reset(this: *mut Obj<CommandAllocator>) -> HRESULT {
    let allocator = Obj::get(this);
    let mut usage = allocator.usage.lock().unwrap();
    if allocator.health.removed() {
        return DXGI_ERROR_DEVICE_REMOVED;
    }
    if usage.recording {
        return failed!(E_FAIL, "CommandAllocator::Reset while recording");
    }
    usage.generation += 1;
    if !cs::enabled() {
        allocator.a.reset();
        return S_OK;
    }
    Obj::add_ref(this);
    let a = cs::SendPtr(this as *const Obj<CommandAllocator>);
    cs::submit(move || {
        let this = a.get() as *mut Obj<CommandAllocator>;
        let allocator = Obj::get(this);
        if !allocator.health.removed() {
            allocator.a.reset();
        }
        Obj::release(this);
    });
    S_OK
}

pub(crate) fn plain_fns() -> &'static [usize] {
    static FNS: OnceLock<Box<[usize]>> = OnceLock::new();
    FNS.get_or_init(|| {
        vec![
            execute_command_lists as *const () as usize,
            marker as *const () as usize,
            end_event as *const () as usize,
            signal as *const () as usize,
            wait as *const () as usize,
            get_timestamp_frequency as *const () as usize,
            get_desc as *const () as usize,
            allocator_reset as *const () as usize,
        ]
        .into_boxed_slice()
    })
}
