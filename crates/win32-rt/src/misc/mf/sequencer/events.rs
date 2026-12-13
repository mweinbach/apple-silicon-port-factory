//! The sequencer owns its own event queue. Translate source announcements
//! into its stream objects, and wait for a native end before advancing.

use super::*;
use crate::com::{com_add_ref, com_release, qi_helper, ComObj};
use crate::misc::mf::IID_IMFMediaStream;
use crate::misc::mfplat::{
    IID_IMFAsyncCallback, MFCreateMediaEvent, MFPutWorkItem, E_UNEXPECTED,
    MFASYNC_CALLBACK_QUEUE_STANDARD,
};
use crate::misc::ole32::PropVariantClear;
use std::sync::atomic::Ordering;
use stream::Stream;

const TOPOLOGY_CANCELED: Guid = guid("db62f650-9a5e-4704-acf3-563bc6a73364");

unsafe fn call(target: Object, slot: usize, args: &[u64]) -> HRESULT {
    com_call_slot_raw(target, slot, args).map_or(E_NOTIMPL, |v| v as HRESULT)
}

unsafe fn dispatch<const STREAM: bool>(this: Object, slot: usize, args: &[u64]) -> HRESULT {
    if STREAM {
        match (*this.cast::<Stream>()).target() {
            Ok(child) => call(child, slot, args),
            Err(hr) => hr,
        }
    } else {
        let owner = retain::<SOURCE>(this);
        if owner.lock().shutdown {
            return MF_E_SHUTDOWN;
        }
        call(
            owner.events.as_ptr(),
            if slot == 6 { 7 } else { slot },
            args,
        )
    }
}

pub(super) unsafe extern "win64" fn get<const STREAM: bool>(
    this: Object,
    flags: u32,
    out: *mut Object,
) -> HRESULT {
    dispatch::<STREAM>(this, 3, &[flags as u64, out as u64])
}

pub(super) unsafe extern "win64" fn begin<const STREAM: bool>(
    this: Object,
    callback: Object,
    state: Object,
) -> HRESULT {
    dispatch::<STREAM>(this, 4, &[callback as u64, state as u64])
}

pub(super) unsafe extern "win64" fn end<const STREAM: bool>(
    this: Object,
    result: Object,
    out: *mut Object,
) -> HRESULT {
    dispatch::<STREAM>(this, 5, &[result as u64, out as u64])
}

pub(super) unsafe extern "win64" fn queue<const STREAM: bool>(
    this: Object,
    kind: u32,
    extension: *const Guid,
    hr: HRESULT,
    value: *const u8,
) -> HRESULT {
    dispatch::<STREAM>(
        this,
        6,
        &[
            kind as u64,
            extension as u64,
            hr as u32 as u64,
            value as u64,
        ],
    )
}

unsafe fn child_stream(event: Object) -> Hr<ComPtr> {
    let mut value = [0u64; 3];
    check_hr(com_call_slot(event, 36, value.as_mut_ptr() as u64, 0, 0))?;
    let stream = if value[0] as u16 == 13 {
        ComPtr::retain(value[1] as Object)
            .ok_or(E_UNEXPECTED)
            .and_then(|ptr| ptr.query_interface(&IID_IMFMediaStream))
    } else {
        Err(E_UNEXPECTED)
    };
    PropVariantClear(value.as_mut_ptr().cast());
    stream
}

impl Sequence {
    pub(super) unsafe fn signal(&self, kind: u32, hr: HRESULT) -> Hr<()> {
        check_hr(call(
            self.events.as_ptr(),
            7,
            &[
                kind as u64,
                &Guid::ZERO as *const Guid as u64,
                hr as u32 as u64,
                0,
            ],
        ))
    }

    unsafe fn forward(&self, event: &ComPtr) -> Hr<()> {
        check_hr(com_call_slot(
            self.events.as_ptr(),
            6,
            event.as_ptr() as u64,
            0,
            0,
        ))
    }

    pub(super) unsafe fn end_segment(&self, canceled: bool) -> Hr<()> {
        let event = receive_com(|p| {
            MFCreateMediaEvent(ME_END_SEGMENT, &Guid::ZERO, S_OK, std::ptr::null(), p)
        })?;
        check_hr(com_call_slot(
            event.as_ptr(),
            21,
            &TOPOLOGY_CANCELED as *const Guid as u64,
            canceled as u64,
            0,
        ))?;
        self.forward(&event)
    }

    unsafe fn object(&self, kind: u32, object: Object) -> Hr<()> {
        check_hr(call(
            self.events.as_ptr(),
            8,
            &[
                kind as u64,
                &Guid::ZERO as *const Guid as u64,
                0,
                object as u64,
            ],
        ))
    }

    pub(super) unsafe fn announce(&self, segment: &Segment) -> Hr<()> {
        let pd = segment.presentation()?;
        self.object(ME_NEW_PRESENTATION, pd.as_ptr())
    }

    pub(super) unsafe fn accept(self: &Arc<Self>, backend: &Arc<Backend>, event: ComPtr) -> Hr<()> {
        let (segment, phase) = {
            let state = self.lock();
            state.active()?;
            let Some(active) = &state.current else {
                return Ok(());
            };
            if !Arc::ptr_eq(&active.backend, backend) {
                return Ok(());
            }
            (active.clone(), state.phase)
        };
        let kind = number(event.as_ptr(), 33)?;
        let hr = number(event.as_ptr(), 35)? as HRESULT;
        if hr < 0 || kind == ME_ERROR {
            return self.forward(&event);
        }
        match kind {
            ME_NEW_STREAM | ME_UPDATED_STREAM if phase == Phase::Playing => {
                let child = child_stream(event.as_ptr())?;
                let (stream, repeated) = Stream::open(self, &segment, child)?;
                self.object(
                    if repeated {
                        ME_UPDATED_STREAM
                    } else {
                        ME_NEW_STREAM
                    },
                    Arc::as_ptr(&stream).cast_mut().cast(),
                )
            }
            ME_SOURCE_STARTED | ME_SOURCE_SEEKED if phase == Phase::Playing => {
                self.forward(&event)?;
                self.refresh()
            }
            ME_END_OF_PRESENTATION if matches!(phase, Phase::Playing | Phase::Paused) => {
                self.end(false)
            }
            ME_SOURCE_STOPPED if phase == Phase::Stopped => self.forward(&event),
            ME_SOURCE_PAUSED if phase == Phase::Paused => self.forward(&event),
            ME_NEW_STREAM
            | ME_UPDATED_STREAM
            | ME_SOURCE_STARTED
            | ME_SOURCE_SEEKED
            | ME_SOURCE_STOPPED
            | ME_SOURCE_PAUSED
            | ME_END_OF_PRESENTATION => Ok(()),
            _ => self.forward(&event),
        }
    }
}

enum Action {
    Subscribe(Weak<Backend>),
    Update(u32, ComPtr),
}

struct Listener {
    owner: Weak<Sequence>,
    action: Action,
}

type Callback = *mut ComObj<Listener>;

unsafe extern "win64" fn callback_qi(
    this: Callback,
    iid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IMFAsyncCallback])
}

unsafe extern "win64" fn parameters(
    _this: Callback,
    _flags: *mut u32,
    _queue: *mut u32,
) -> HRESULT {
    E_NOTIMPL // IMFAsyncCallback default queue selection.
}

unsafe extern "win64" fn invoke(this: Callback, result: Object) -> HRESULT {
    let callback = ComObj::inner(this);
    let Some(owner) = callback.owner.upgrade() else {
        return MF_E_SHUTDOWN;
    };
    match &callback.action {
        Action::Update(id, topology) => owner.push(Job::Update(*id, topology.clone())),
        Action::Subscribe(backend) => {
            let Some(backend) = backend.upgrade() else {
                return MF_E_SHUTDOWN;
            };
            let source = backend.source.as_ptr();
            let event = receive_com(|p| com_call_slot(source, 5, result as u64, p as u64, 0));
            let received = event.is_ok();
            owner.push(Job::Source(backend.clone(), event));
            // The aggregate uses MFCreateEventQueue, which schedules the next
            // callback asynchronously. End the prior read before subscribing.
            if received && !owner.lock().shutdown {
                let hr = com_call_slot(source, 4, this as u64, 0, 0);
                if hr < 0 {
                    backend.subscribed.store(false, Ordering::Release);
                    owner.push(Job::Source(backend, Err(hr)));
                }
            } else {
                backend.subscribed.store(false, Ordering::Release);
            }
        }
    }
    S_OK
}

unsafe fn listener(owner: &Arc<Sequence>, action: Action) -> Hr<ComPtr> {
    static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
    let table = register_vtable_once(&TABLE, || {
        [
            callback_qi as *const () as usize,
            com_add_ref::<Listener> as *const () as usize,
            com_release::<Listener> as *const () as usize,
            parameters as *const () as usize,
            invoke as *const () as usize,
        ]
    });
    let callback = Listener {
        owner: Arc::downgrade(owner),
        action,
    };
    ComPtr::from_raw(ComObj::new(table, callback).cast()).ok_or(E_OUTOFMEMORY)
}

pub(super) unsafe fn schedule(owner: &Arc<Sequence>, id: u32, topology: ComPtr) -> HRESULT {
    match listener(owner, Action::Update(id, topology)) {
        Ok(callback) => MFPutWorkItem(
            MFASYNC_CALLBACK_QUEUE_STANDARD,
            callback.as_ptr(),
            null_mut(),
        ),
        Err(hr) => hr,
    }
}

impl Backend {
    pub(super) unsafe fn subscribe(self: &Arc<Self>, owner: &Arc<Sequence>) -> Hr<()> {
        if self.subscribed.load(Ordering::Acquire) {
            return Ok(());
        }
        let callback = listener(owner, Action::Subscribe(Arc::downgrade(self)))?;
        self.subscribed.store(true, Ordering::Release);
        let hr = com_call_slot(self.source.as_ptr(), 4, callback.as_ptr() as u64, 0, 0);
        if hr < 0 {
            self.subscribed.store(false, Ordering::Release);
            return Err(hr);
        }
        Ok(())
    }
}
