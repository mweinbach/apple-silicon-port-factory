//! Media Foundation D3D12 sample synchronization, as specified in mfd3d12.h.
//! https://learn.microsoft.com/windows/win32/api/mfd3d12/nf-mfd3d12-mfcreated3d12synchronizationobject
//!
//! Behavior checked against Wine 12.0-rc2, dlls/mfplat/main.c (Austin English),
//! include/mfd3d12.idl (Nikolay Sivov, CodeWeavers) and dlls/mfplat/tests/mfplat.c
//! (Michael Müller), LGPL-2.1-or-later. One shared producer timeline spans
//! resets. Each consumer needs an independent fence because queue completion
//! can occur out of submission order.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use crate::com::{
    com_add_ref, com_call_slot, com_call_slot_raw, com_release, guid, qi_helper, read_guid,
    register_vtable_once, write_null_out, ComObj, ComPtr, Guid, IID_IUnknown,
};
use crate::d3d12::vtables::IID_ID3D12Fence;
use crate::handles::{self, Event};
use crate::kernel32::threads::{CloseHandle, CreateEventW};
use crate::misc::mf::{check_hr, receive_com};
use crate::misc::mferror::MF_E_UNEXPECTED;
use crate::misc::rtworkq;
use crate::types::{
    E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FALSE, HANDLE, HRESULT, S_OK,
};

use super::{
    IID_IMFAsyncCallback, MFCreateAsyncResult, MFPutWaitingWorkItem, E_HANDLE,
    MFASYNC_CALLBACK_QUEUE_STANDARD, MF_E_SHUTDOWN,
};

const IID_SYNC: Guid = guid("802302b0-82de-45e1-b421-f19ee5bdaf23");
const IID_COMMANDS: Guid = guid("09d0f835-92ff-4e53-8efa-40faa551f233");

// Slots in ID3D12Device, ID3D12CommandQueue and ID3D12Fence respectively.
const CREATE_FENCE: usize = 36;
const SIGNAL: usize = 14;
const WAIT: usize = 15;
const SET_EVENT_ON_COMPLETION: usize = 9;

unsafe fn create_fence(device: &ComPtr) -> Result<ComPtr, HRESULT> {
    const D3D12_FENCE_FLAG_SHARED: u64 = 1;
    receive_com(|out| {
        // ppFence is the fifth Win64 argument including this.
        com_call_slot_raw(
            device.as_ptr(),
            CREATE_FENCE,
            &[
                0,
                D3D12_FENCE_FLAG_SHARED,
                (&IID_ID3D12Fence as *const Guid) as u64,
                out as u64,
            ],
        )
        .map_or(E_NOTIMPL, |value| value as HRESULT)
    })
}

struct State {
    generation: u64,
    pending: usize,
    final_release: Option<(usize, Weak<Event>)>,
    // An outstanding wait discarded by platform shutdown is not evidence
    // of GPU completion. Never permit the associated resource to be reused.
    lost_wait: bool,
}

#[repr(C)]
struct SyncObject {
    commands: *const usize,
    device: ComPtr,
    ready: ComPtr,
    state: Mutex<State>,
}

type Object = ComObj<SyncObject>;
const COMMANDS: usize = std::mem::offset_of!(Object, inner);

impl SyncObject {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn generation(&self) -> Result<u64, HRESULT> {
        let state = self.lock();
        if state.lost_wait {
            Err(MF_E_SHUTDOWN)
        } else {
            Ok(state.generation)
        }
    }

    fn reserve(&self) -> Result<u64, HRESULT> {
        let mut state = self.lock();
        if state.lost_wait {
            return Err(MF_E_SHUTDOWN);
        }
        state.pending = state.pending.checked_add(1).ok_or(E_OUTOFMEMORY)?;
        Ok(state.generation)
    }

    fn release_finished(&self, lost: bool) {
        let event = {
            let mut state = self.lock();
            state.pending -= 1;
            state.lost_wait |= lost;
            if state.lost_wait {
                state.final_release = None;
                None
            } else if state.pending == 0 {
                state.final_release.take()
            } else {
                None
            }
        };
        if let Some((handle, original)) = event {
            // The caller can cancel the notification by closing the handle.
            // A duplicate keeps the event alive, but does not inherit this
            // registration. Also reject reuse of the same numeric handle.
            if let Some(live) = handles::get_as::<Event>(handle as HANDLE) {
                if Arc::as_ptr(&live) == original.as_ptr() {
                    live.set();
                }
            }
        }
    }
}

unsafe extern "win64" fn query(
    this: *mut Object,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if this.is_null() {
        return E_POINTER;
    }
    let interface = match read_guid(iid) {
        Some(IID_IUnknown | IID_SYNC) => this.cast(),
        Some(IID_COMMANDS) => this.cast::<u8>().add(COMMANDS).cast(),
        Some(_) => return E_NOINTERFACE,
        None => return E_POINTER,
    };
    Object::add_ref(this);
    out.write_unaligned(interface);
    S_OK
}

unsafe fn owner(commands: *mut c_void) -> *mut Object {
    if commands.is_null() {
        null_mut()
    } else {
        commands.cast::<u8>().sub(COMMANDS).cast()
    }
}

unsafe extern "win64" fn commands_query(
    this: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    query(owner(this), iid, out)
}

unsafe extern "win64" fn commands_add_ref(this: *mut c_void) -> u32 {
    Object::add_ref(owner(this))
}

unsafe extern "win64" fn commands_release(this: *mut c_void) -> u32 {
    Object::release(owner(this))
}

unsafe extern "win64" fn signal_on_final_release(this: *mut Object, event: HANDLE) -> HRESULT {
    if this.is_null() || event.is_null() {
        return E_INVALIDARG;
    }
    let Some(target) = handles::get_as::<Event>(event) else {
        return E_HANDLE;
    };
    let mut state = Object::inner(this).lock();
    if state.lost_wait {
        return MF_E_SHUTDOWN;
    }
    // The native tests show a pending producer ready signal alone does not
    // delay this event. It tracks consumer releases, including parallel ones.
    if state.pending == 0 {
        drop(state);
        target.set();
    } else {
        state.final_release = Some((event as usize, Arc::downgrade(&target)));
    }
    S_OK
}

unsafe extern "win64" fn reset(this: *mut Object) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut state = Object::inner(this).lock();
    if state.lost_wait {
        return MF_E_SHUTDOWN;
    }
    if state.pending != 0 || state.generation >= u64::MAX - 1 {
        return MF_E_UNEXPECTED;
    }
    state.generation += 1;
    S_OK
}

unsafe fn ready_command(this: *mut c_void, queue: *mut c_void, slot: usize) -> HRESULT {
    if this.is_null() || queue.is_null() {
        return E_INVALIDARG;
    }
    let sync = Object::inner(owner(this));
    let generation = match sync.generation() {
        Ok(generation) => generation,
        Err(hr) => return hr,
    };
    // Queue::Signal/Wait check device compatibility. In particular the native
    // backend rejects foreign fences. Preserve its HRESULT without emulating
    // cross-device synchronization using a CPU-side signal.
    com_call_slot(queue, slot, sync.ready.as_usize() as u64, generation, 0)
}

unsafe extern "win64" fn enqueue_ready(this: *mut c_void, queue: *mut c_void) -> HRESULT {
    ready_command(this, queue, SIGNAL)
}

unsafe extern "win64" fn enqueue_ready_wait(this: *mut c_void, queue: *mut c_void) -> HRESULT {
    ready_command(this, queue, WAIT)
}

unsafe extern "win64" fn signal_on_ready(this: *mut c_void, event: HANDLE) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let sync = Object::inner(owner(this));
    let generation = match sync.generation() {
        Ok(generation) => generation,
        Err(hr) => return hr,
    };
    // NULL is a valid synchronous wait on ID3D12Fence.
    com_call_slot(
        sync.ready.as_ptr(),
        SET_EVENT_ON_COMPLETION,
        generation,
        event as u64,
        0,
    )
}

struct PrivateEvent(usize);
impl Drop for PrivateEvent {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0 as HANDLE);
        }
    }
}

// The RTWorkQ async result owns this callback until dispatch or cancellation.
// Keep the interface, consumer fence and private event alive even when the
// caller drops both public interfaces immediately after queueing a release.
struct ReleaseWait {
    owner: ComPtr,
    fence: ComPtr,
    event: PrivateEvent,
    finished: AtomicBool,
}

impl ReleaseWait {
    fn finish(&self, lost: bool) {
        if !self.finished.swap(true, Ordering::AcqRel) {
            // owner was retained from our own primary interface.
            unsafe { Object::inner(self.owner.as_ptr().cast()).release_finished(lost) };
        }
    }
}

impl Drop for ReleaseWait {
    fn drop(&mut self) {
        // Shutdown may discard a wait without ever invoking the callback.
        self.finish(true);
    }
}

type Callback = ComObj<ReleaseWait>;

unsafe extern "win64" fn callback_query(
    this: *mut Callback,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IMFAsyncCallback])
}

unsafe extern "win64" fn callback_parameters(
    _this: *mut Callback,
    flags: *mut u32,
    queue: *mut u32,
) -> HRESULT {
    if flags.is_null() || queue.is_null() {
        return E_POINTER;
    }
    flags.write_unaligned(0);
    queue.write_unaligned(MFASYNC_CALLBACK_QUEUE_STANDARD);
    S_OK
}

unsafe extern "win64" fn callback_invoke(this: *mut Callback, result: *mut c_void) -> HRESULT {
    if this.is_null() || result.is_null() {
        return E_POINTER;
    }
    let status = com_call_slot(result, 4, 0, 0, 0); // IMFAsyncResult::GetStatus
    Callback::inner(this).finish(status < 0);
    S_OK
}

unsafe fn submit_release(object: *mut Object, queue: *mut c_void) -> Result<(), HRESULT> {
    if !rtworkq::is_platform_active() {
        return Err(MF_E_SHUTDOWN);
    }
    let sync = Object::inner(object);
    let owner = ComPtr::retain(object.cast()).ok_or(E_POINTER)?;
    let fence = create_fence(&sync.device)?;
    let event = CreateEventW(null_mut(), FALSE, FALSE, null());
    if event.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    let event = PrivateEvent(event as usize);
    static CALLBACK: OnceLock<[usize; 5]> = OnceLock::new();
    let table = register_vtable_once(&CALLBACK, || {
        [
            callback_query as *const () as usize,
            com_add_ref::<ReleaseWait> as *const () as usize,
            com_release::<ReleaseWait> as *const () as usize,
            callback_parameters as *const () as usize,
            callback_invoke as *const () as usize,
        ]
    });
    // Reserve the release before any callback can complete or re-enter Reset.
    // No mutex is held across a guest call or an asynchronous registration.
    let generation = sync.reserve()?;
    let callback = Callback::new(
        table,
        ReleaseWait {
            owner,
            fence,
            event,
            finished: AtomicBool::new(false),
        },
    );
    let callback_ref = ComPtr::from_raw(callback.cast()).unwrap();
    let job = Callback::inner(callback);
    let mut key = 0;
    let mut register = || -> Result<(), HRESULT> {
        let result = receive_com(|out| {
            MFCreateAsyncResult(null_mut(), callback_ref.as_ptr(), null_mut(), out)
        })?;
        check_hr(MFPutWaitingWorkItem(
            job.event.0 as HANDLE,
            0,
            result.as_ptr(),
            &mut key,
        ))?;
        check_hr(com_call_slot(
            queue,
            SIGNAL,
            job.fence.as_usize() as u64,
            generation,
            0,
        ))?;
        check_hr(com_call_slot(
            job.fence.as_ptr(),
            SET_EVENT_ON_COMPLETION,
            generation,
            job.event.0 as u64,
            0,
        ))
    };
    if let Err(hr) = register() {
        // A rejected command owns no outstanding release. Cancellations may
        // still run the callback, so retire the reservation exactly once.
        job.finish(false);
        if key != 0 {
            rtworkq::RtwqCancelWorkItem(key);
        }
        return Err(hr);
    }
    Ok(())
}

unsafe extern "win64" fn enqueue_release(this: *mut c_void, queue: *mut c_void) -> HRESULT {
    if this.is_null() || queue.is_null() {
        return E_INVALIDARG;
    }
    submit_release(owner(this), queue).err().unwrap_or(S_OK)
}

pub unsafe extern "win64" fn MFCreateD3D12SynchronizationObject(
    device: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    if device.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    let Some(device) = ComPtr::retain(device) else {
        return E_INVALIDARG;
    };
    let ready = match create_fence(&device) {
        Ok(fence) => fence,
        Err(hr) => return hr,
    };
    static SYNC: OnceLock<[usize; 5]> = OnceLock::new();
    static COMMAND: OnceLock<[usize; 7]> = OnceLock::new();
    let table = register_vtable_once(&SYNC, || {
        [
            query as *const () as usize,
            com_add_ref::<SyncObject> as *const () as usize,
            com_release::<SyncObject> as *const () as usize,
            signal_on_final_release as *const () as usize,
            reset as *const () as usize,
        ]
    });
    let commands = register_vtable_once(&COMMAND, || {
        [
            commands_query as *const () as usize,
            commands_add_ref as *const () as usize,
            commands_release as *const () as usize,
            enqueue_ready as *const () as usize,
            enqueue_ready_wait as *const () as usize,
            signal_on_ready as *const () as usize,
            enqueue_release as *const () as usize,
        ]
    });
    let object = Object::new(
        table,
        SyncObject {
            commands,
            device,
            ready,
            state: Mutex::new(State {
                generation: 1,
                pending: 0,
                final_release: None,
                lost_wait: false,
            }),
        },
    );
    let hr = query(object, iid, out);
    Object::release(object);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::d3d12::vtables::{IID_ID3D12CommandQueue, IID_ID3D12Device};
    use crate::kernel32::threads::WaitForSingleObject;
    use crate::misc::mfplat::{MFShutdown, MFStartup, MF_VERSION};
    use crate::types::E_FAIL;
    use std::sync::atomic::AtomicI32;

    // CPU doubles only. Signals stay queued until complete() advances the
    // indicated fence, allowing reverse completion without blocking a GPU.
    #[derive(Default)]
    struct Device {
        issued: Mutex<Vec<(u64, u32, Guid)>>,
        fail_create: AtomicBool,
        arm_error: Arc<AtomicI32>,
    }

    struct Fence {
        completed: u64,
        events: Vec<(u64, Arc<Event>)>,
        arm_error: Arc<AtomicI32>,
    }
    type FenceObject = ComObj<Mutex<Fence>>;

    #[derive(Default)]
    struct Queue {
        waits: Mutex<Vec<(ComPtr, u64)>>,
        signals: Mutex<Vec<(ComPtr, u64)>>,
        foreign: AtomicBool,
    }
    type QueueObject = ComObj<Queue>;

    unsafe extern "win64" fn device_query(
        this: *mut ComObj<Device>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_ID3D12Device])
    }

    unsafe extern "win64" fn fence_query(
        this: *mut FenceObject,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_ID3D12Fence])
    }

    unsafe extern "win64" fn queue_query(
        this: *mut QueueObject,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_ID3D12CommandQueue])
    }

    unsafe extern "win64" fn mock_arm(this: *mut FenceObject, value: u64, h: HANDLE) -> HRESULT {
        let mut fence = FenceObject::inner(this).lock().unwrap();
        let error = fence.arm_error.swap(S_OK, Ordering::SeqCst);
        if error < 0 {
            return error;
        }
        // Exercise the synchronous NULL path only on an already-met value.
        if h.is_null() {
            return if fence.completed >= value {
                S_OK
            } else {
                E_FAIL
            };
        }
        let Some(event) = handles::get_as::<Event>(h) else {
            return E_HANDLE;
        };
        if fence.completed >= value {
            drop(fence);
            event.set();
        } else {
            fence.events.push((value, event));
        }
        S_OK
    }

    unsafe extern "win64" fn mock_create(
        this: *mut ComObj<Device>,
        initial: u64,
        flags: u32,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() || iid.is_null() {
            return E_POINTER;
        }
        write_null_out(out);
        let device = ComObj::inner(this);
        device
            .issued
            .lock()
            .unwrap()
            .push((initial, flags, iid.read_unaligned()));
        if device.fail_create.load(Ordering::SeqCst) {
            return E_OUTOFMEMORY;
        }
        static FENCE: OnceLock<[usize; 11]> = OnceLock::new();
        let table = register_vtable_once(&FENCE, || {
            let mut v = [0; 11];
            v[0] = fence_query as *const () as usize;
            v[1] = com_add_ref::<Mutex<Fence>> as *const () as usize;
            v[2] = com_release::<Mutex<Fence>> as *const () as usize;
            v[9] = mock_arm as *const () as usize;
            v
        });
        let fence = Mutex::new(Fence {
            completed: initial,
            events: Vec::new(),
            arm_error: Arc::clone(&device.arm_error),
        });
        out.write_unaligned(FenceObject::new(table, fence).cast());
        S_OK
    }

    unsafe extern "win64" fn mock_signal(
        this: *mut QueueObject,
        fence: *mut c_void,
        value: u64,
    ) -> HRESULT {
        let q = QueueObject::inner(this);
        if q.foreign.load(Ordering::SeqCst) {
            return E_INVALIDARG;
        }
        let Some(fence) = ComPtr::retain(fence) else {
            return E_POINTER;
        };
        q.signals.lock().unwrap().push((fence, value));
        S_OK
    }

    unsafe extern "win64" fn mock_wait(
        this: *mut QueueObject,
        fence: *mut c_void,
        value: u64,
    ) -> HRESULT {
        let q = QueueObject::inner(this);
        if q.foreign.load(Ordering::SeqCst) {
            return E_INVALIDARG;
        }
        let Some(fence) = ComPtr::retain(fence) else {
            return E_POINTER;
        };
        q.waits.lock().unwrap().push((fence, value));
        S_OK
    }

    unsafe fn complete(queue: &Queue, index: usize) {
        let (fence, value) = queue.signals.lock().unwrap().remove(index);
        let events = {
            let mut data = FenceObject::inner(fence.as_ptr().cast()).lock().unwrap();
            data.completed = value;
            let mut wake = Vec::new();
            data.events.retain(|(target, event)| {
                if *target <= value {
                    wake.push(Arc::clone(event));
                }
                *target > value
            });
            wake
        };
        for event in events {
            event.set();
        }
    }

    unsafe fn device() -> ComPtr {
        static DEVICE: OnceLock<[usize; 37]> = OnceLock::new();
        let table = register_vtable_once(&DEVICE, || {
            let mut v = [0; 37];
            v[0] = device_query as *const () as usize;
            v[1] = com_add_ref::<Device> as *const () as usize;
            v[2] = com_release::<Device> as *const () as usize;
            v[36] = mock_create as *const () as usize;
            v
        });
        ComPtr::from_raw(ComObj::new(table, Device::default()).cast()).unwrap()
    }

    unsafe fn queue() -> ComPtr {
        static QUEUE: OnceLock<[usize; 16]> = OnceLock::new();
        let table = register_vtable_once(&QUEUE, || {
            let mut v = [0; 16];
            v[0] = queue_query as *const () as usize;
            v[1] = com_add_ref::<Queue> as *const () as usize;
            v[2] = com_release::<Queue> as *const () as usize;
            v[14] = mock_signal as *const () as usize;
            v[15] = mock_wait as *const () as usize;
            v
        });
        ComPtr::from_raw(QueueObject::new(table, Queue::default()).cast()).unwrap()
    }

    unsafe fn event() -> PrivateEvent {
        let event = CreateEventW(null_mut(), FALSE, FALSE, null());
        assert!(!event.is_null());
        PrivateEvent(event as usize)
    }

    unsafe fn new_sync(device: &ComPtr) -> (ComPtr, ComPtr) {
        let commands = receive_com(|out| {
            MFCreateD3D12SynchronizationObject(device.as_ptr(), &IID_COMMANDS, out)
        })
        .unwrap();
        let sync = commands.query_interface(&IID_SYNC).unwrap();
        (sync, commands)
    }

    struct Platform;
    impl Platform {
        unsafe fn start() -> Self {
            assert_eq!(MFStartup(MF_VERSION, 0), S_OK);
            Self
        }
    }
    impl Drop for Platform {
        fn drop(&mut self) {
            unsafe {
                MFShutdown();
            }
        }
    }

    #[test]
    fn d3d12_sync_factory_validates_abi_identity_and_fence_ownership() {
        unsafe {
            let factory: unsafe extern "win64" fn(
                *mut c_void,
                *const Guid,
                *mut *mut c_void,
            ) -> HRESULT = MFCreateD3D12SynchronizationObject;
            assert_eq!(
                crate::lookup("mfplat.dll", "MFCreateD3D12SynchronizationObject"),
                Some(factory as *const ())
            );
            let d = device();
            let device = ComObj::<Device>::inner(d.as_ptr().cast());
            let mut result = d.as_ptr();
            assert_eq!(factory(d.as_ptr(), &IID_SYNC, null_mut()), E_INVALIDARG);
            assert_eq!(factory(null_mut(), &IID_SYNC, &mut result), E_INVALIDARG);
            assert!(result.is_null());
            assert_eq!(factory(d.as_ptr(), null(), &mut result), E_INVALIDARG);
            assert_eq!(factory(d.as_ptr(), &Guid::ZERO, &mut result), E_NOINTERFACE);
            assert!(result.is_null());
            device.fail_create.store(true, Ordering::SeqCst);
            assert_eq!(factory(d.as_ptr(), &IID_SYNC, &mut result), E_OUTOFMEMORY);
            assert!(result.is_null());
            device.fail_create.store(false, Ordering::SeqCst);
            assert_eq!(ComObj::<Device>::ref_count(d.as_ptr().cast()), 1);

            #[repr(align(8))]
            struct Scratch([u8; 32]);
            let mut scratch = Scratch([0xcd; 32]);
            let iid = scratch.0.as_mut_ptr().add(1).cast::<Guid>();
            let out = scratch.0.as_mut_ptr().add(17).cast::<*mut c_void>();
            iid.write_unaligned(IID_IUnknown);
            assert_eq!(factory(d.as_ptr(), iid, out), S_OK);
            assert_eq!(scratch.0[0], 0xcd);
            assert_eq!(scratch.0[25], 0xcd);
            let unknown = ComPtr::from_raw(out.read_unaligned()).unwrap();
            let sync = unknown.query_interface(&IID_SYNC).unwrap();
            let cmd = unknown.query_interface(&IID_COMMANDS).unwrap();
            assert_eq!(sync.as_ptr(), unknown.as_ptr());
            assert_ne!(sync.as_ptr(), cmd.as_ptr());
            assert_eq!(
                cmd.query_interface(&IID_IUnknown).unwrap().as_ptr(),
                sync.as_ptr()
            );
            assert!(device
                .issued
                .lock()
                .unwrap()
                .iter()
                .all(|entry| *entry == (0, 1, IID_ID3D12Fence)));
            for slot in [3, 4, 6] {
                assert_eq!(com_call_slot(cmd.as_ptr(), slot, 0, 0, 0), E_INVALIDARG);
            }
            assert_eq!(com_call_slot(sync.as_ptr(), 3, 0, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(sync.as_ptr(), 3, u64::MAX, 0, 0), E_HANDLE);
            drop((cmd, sync, unknown));
            assert_eq!(ComObj::<Device>::ref_count(d.as_ptr().cast()), 1);
        }
    }

    #[test]
    fn producer_waits_and_events_share_a_monotonic_timeline_across_reset() {
        unsafe {
            let d = device();
            let (sync, cmd) = new_sync(&d);
            let q = queue();
            let producer = QueueObject::inner(q.as_ptr().cast());
            let first = event();
            let second = event();
            let released = event();
            let command = |slot| com_call_slot(cmd.as_ptr(), slot, q.as_usize() as u64, 0, 0);
            producer.foreign.store(true, Ordering::SeqCst);
            assert_eq!(command(3), E_INVALIDARG);
            assert_eq!(command(4), E_INVALIDARG);
            producer.foreign.store(false, Ordering::SeqCst);
            assert_eq!(command(4), S_OK);
            assert_eq!(command(3), S_OK);
            assert_eq!(com_call_slot(cmd.as_ptr(), 5, first.0 as u64, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(sync.as_ptr(), 3, released.0 as u64, 0, 0),
                S_OK
            );
            assert_eq!(WaitForSingleObject(released.0 as HANDLE, 0), 0);
            assert_eq!(com_call_slot(sync.as_ptr(), 4, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(cmd.as_ptr(), 5, second.0 as u64, 0, 0), S_OK);
            assert_eq!(command(3), S_OK);
            {
                let signals = producer.signals.lock().unwrap();
                let waits = producer.waits.lock().unwrap();
                assert_eq!(signals.len(), 2);
                assert_eq!(waits.len(), 1);
                assert_eq!(signals[0].0.as_ptr(), waits[0].0.as_ptr());
                assert_eq!(signals[1].0.as_ptr(), waits[0].0.as_ptr());
                assert_eq!((signals[0].1, waits[0].1, signals[1].1), (1, 1, 2));
            }
            assert_eq!(WaitForSingleObject(first.0 as HANDLE, 0), 0x102);
            complete(producer, 0);
            assert_eq!(WaitForSingleObject(first.0 as HANDLE, 0), 0);
            assert_eq!(WaitForSingleObject(second.0 as HANDLE, 0), 0x102);
            complete(producer, 0);
            assert_eq!(WaitForSingleObject(second.0 as HANDLE, 0), 0);
            assert_eq!(com_call_slot(cmd.as_ptr(), 5, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(cmd.as_ptr(), 5, first.0 as u64, 0, 0), S_OK);
            assert_eq!(WaitForSingleObject(first.0 as HANDLE, 0), 0);
        }
    }

    #[test]
    fn consumer_release_callbacks_keep_fences_alive_and_rollback_failed_registration() {
        unsafe {
            let d = device();
            let device = ComObj::<Device>::inner(d.as_ptr().cast());
            let (sync, cmd) = new_sync(&d);
            let q = queue();
            let consumer = QueueObject::inner(q.as_ptr().cast());
            let release = || com_call_slot(cmd.as_ptr(), 6, q.as_usize() as u64, 0, 0);
            if !rtworkq::is_platform_active() {
                assert_eq!(release(), MF_E_SHUTDOWN);
            }
            let _platform = Platform::start();
            device.fail_create.store(true, Ordering::SeqCst);
            assert_eq!(release(), E_OUTOFMEMORY);
            device.fail_create.store(false, Ordering::SeqCst);
            consumer.foreign.store(true, Ordering::SeqCst);
            assert_eq!(release(), E_INVALIDARG);
            consumer.foreign.store(false, Ordering::SeqCst);
            device.arm_error.store(E_FAIL, Ordering::SeqCst);
            assert_eq!(release(), E_FAIL);
            // The previous queue signal cannot be recalled. Completing it
            // must not satisfy either of the next two release operations.
            assert_eq!(com_call_slot(sync.as_ptr(), 4, 0, 0, 0), S_OK);
            assert_eq!(release(), S_OK);
            assert_eq!(release(), S_OK);
            {
                let signals = consumer.signals.lock().unwrap();
                assert_eq!(signals.len(), 3);
                assert_eq!((signals[0].1, signals[1].1, signals[2].1), (1, 2, 2));
                assert_ne!(signals[1].0.as_ptr(), signals[2].0.as_ptr());
            }
            let done = event();
            assert_eq!(com_call_slot(sync.as_ptr(), 3, done.0 as u64, 0, 0), S_OK);
            complete(consumer, 0);
            complete(consumer, 1);
            assert_eq!(WaitForSingleObject(done.0 as HANDLE, 0), 0x102);
            assert_eq!(com_call_slot(sync.as_ptr(), 4, 0, 0, 0), MF_E_UNEXPECTED);
            assert!(device
                .issued
                .lock()
                .unwrap()
                .iter()
                .all(|entry| *entry == (0, 1, IID_ID3D12Fence)));
            drop((sync, cmd, d));
            complete(consumer, 0);
            assert_eq!(WaitForSingleObject(done.0 as HANDLE, 2000), 0);
        }
    }

    #[test]
    fn final_release_uses_the_last_live_handle_and_does_not_follow_duplicates() {
        use crate::kernel32::threads::DuplicateHandle;
        unsafe {
            let d = device();
            let (sync, _cmd) = new_sync(&d);
            let object = Object::inner(sync.as_ptr().cast());
            let first = event();
            let second = event();
            object.reserve().unwrap();
            assert_eq!(com_call_slot(sync.as_ptr(), 3, first.0 as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(sync.as_ptr(), 3, second.0 as u64, 0, 0), S_OK);
            object.release_finished(false);
            assert_eq!(WaitForSingleObject(first.0 as HANDLE, 0), 0x102);
            assert_eq!(WaitForSingleObject(second.0 as HANDLE, 0), 0);

            object.reserve().unwrap();
            assert_eq!(com_call_slot(sync.as_ptr(), 3, first.0 as u64, 0, 0), S_OK);
            let mut duplicate = null_mut();
            assert_ne!(
                DuplicateHandle(
                    handles::CURRENT_PROCESS,
                    first.0 as HANDLE,
                    handles::CURRENT_PROCESS,
                    &mut duplicate,
                    0,
                    FALSE,
                    2, // DUPLICATE_SAME_ACCESS
                ),
                FALSE
            );
            let duplicate = PrivateEvent(duplicate as usize);
            drop(first);
            let replacement = event();
            object.release_finished(false);
            assert_eq!(WaitForSingleObject(duplicate.0 as HANDLE, 0), 0x102);
            assert_eq!(WaitForSingleObject(replacement.0 as HANDLE, 0), 0x102);
        }
    }

    #[test]
    fn discarded_release_wait_never_signals_an_unfinished_resource() {
        unsafe {
            let d = device();
            let (sync, cmd) = new_sync(&d);
            let object = Object::inner(sync.as_ptr().cast());
            object.reserve().unwrap();
            let wait = ReleaseWait {
                owner: sync.clone(),
                fence: create_fence(&d).unwrap(),
                event: event(),
                finished: AtomicBool::new(false),
            };
            let done = event();
            assert_eq!(com_call_slot(sync.as_ptr(), 3, done.0 as u64, 0, 0), S_OK);
            drop(wait);
            assert_eq!(WaitForSingleObject(done.0 as HANDLE, 0), 0x102);
            assert_eq!(com_call_slot(sync.as_ptr(), 4, 0, 0, 0), MF_E_SHUTDOWN);
            assert_eq!(
                com_call_slot(sync.as_ptr(), 3, done.0 as u64, 0, 0),
                MF_E_SHUTDOWN
            );
            let q = queue();
            for slot in [3, 4, 6] {
                assert_eq!(
                    com_call_slot(cmd.as_ptr(), slot, q.as_usize() as u64, 0, 0),
                    MF_E_SHUTDOWN
                );
            }
            assert_eq!(
                com_call_slot(cmd.as_ptr(), 5, done.0 as u64, 0, 0),
                MF_E_SHUTDOWN
            );
        }
    }
}
