//! Source event subscriptions. Stream-level events are read directly from
//! the original IMFMediaStream so sample buffers and token identity survive.

use super::*;
use crate::com::{com_add_ref, com_release, qi_helper, ComObj};
use crate::misc::mfplat::IID_IMFAsyncCallback;
use crate::misc::ole32::PropVariantClear;

pub(super) enum Notice {
    Event(ComPtr),
    Stream(u32, Arc<Stream>),
    Signal(u32, HRESULT, Option<i64>),
}

impl Notice {
    unsafe fn send(self, queue: Object) -> HRESULT {
        let ext = &Guid::ZERO as *const Guid as u64;
        match self {
            Self::Event(event) => com_call_slot(queue, 6, event.as_ptr() as u64, 0, 0),
            Self::Stream(kind, stream) => invoke(
                queue,
                8,
                &[kind as u64, ext, 0, Arc::as_ptr(&stream) as u64],
            ),
            Self::Signal(kind, status, time) => {
                let value = time.map(|ticks| [20u64, ticks as u64, 0]);
                let ptr = value.as_ref().map_or(0, |pv| pv.as_ptr() as u64);
                invoke(queue, 7, &[kind as u64, ext, status as u32 as u64, ptr])
            }
        }
    }
}

unsafe fn event_stream(event: &ComPtr) -> Hr<ComPtr> {
    let mut value = [0u64; 3];
    check_hr(com_call_slot(
        event.as_ptr(),
        36,
        value.as_mut_ptr() as u64,
        0,
        0,
    ))?;
    let stream = if value[0] as u16 == 13 {
        // VT_UNKNOWN
        ComPtr::retain(value[1] as Object)
            .ok_or(E_UNEXPECTED)
            .and_then(|unknown| unknown.query_interface(&IID_IMFMediaStream))
    } else {
        Err(E_UNEXPECTED)
    };
    PropVariantClear(value.as_mut_ptr().cast());
    stream
}

impl Source {
    /// One drainer serializes announcements with aggregate completion.
    /// Both QueueEvent and the eventual Release of the COM payload can
    /// execute caller code, so they must run outside the state lock.
    pub(super) unsafe fn drain(&self) {
        {
            let mut state = self.lock();
            if state.draining || state.issuing || state.shutdown {
                return;
            }
            state.draining = true;
        }
        loop {
            let notice = {
                let mut state = self.lock();
                if state.shutdown || state.issuing || state.notices.is_empty() {
                    state.draining = false;
                    return;
                }
                state.notices.pop_front().unwrap()
            };
            let hr = notice.send(self.queue.as_ptr());
            if hr < 0 && hr != MF_E_SHUTDOWN {
                log::warn!(target:"mf", "Aggregate event delivery failed ({hr:#x})");
            }
        }
    }

    unsafe fn announce(self: &Arc<Self>, member: usize, event: &ComPtr) -> Hr<()> {
        let child = event_stream(event)?;
        let sd = receive_com(|out| com_call_slot(child.as_ptr(), 8, out as u64, 0, 0))?;
        let id = read_u32(sd.as_ptr(), 33)?;
        let index = *self.layout.members[member]
            .by_id
            .get(&id)
            .ok_or(MF_E_INVALIDSTREAMNUMBER)?;
        let proposed = Arc::new(Stream {
            table: stream_table(),
            parent: Arc::clone(self),
            index,
            child,
        });
        let mut state = self.lock();
        if state.shutdown || !state.active[member] {
            return Ok(());
        }
        let previous = state.streams[index].upgrade();
        let current = previous
            .as_ref()
            .filter(|s| s.child.as_ptr() == proposed.child.as_ptr())
            .unwrap_or(&proposed);
        state.streams[index] = Arc::downgrade(current);
        let kind = if state.announced[index] {
            ME_UPDATED_STREAM
        } else {
            ME_NEW_STREAM
        };
        state.announced[index] = true;
        state
            .notices
            .push_back(Notice::Stream(kind, Arc::clone(current)));
        drop(state);
        Ok(())
    }

    unsafe fn accept(self: &Arc<Self>, index: usize, event: ComPtr) -> Hr<()> {
        let kind = read_u32(event.as_ptr(), 33)?;
        let hr = read_u32(event.as_ptr(), 35)? as HRESULT;
        if matches!(kind, ME_NEW_STREAM | ME_UPDATED_STREAM) {
            check_hr(hr)?;
            return self.announce(index, &event);
        }
        let mut state = self.lock();
        if state.shutdown {
            return Ok(());
        }
        match kind {
            ME_SOURCE_STARTED | ME_SOURCE_SEEKED | ME_SOURCE_PAUSED | ME_SOURCE_STOPPED => {
                state.complete(index, kind, hr);
            }
            ME_END_OF_PRESENTATION if hr >= 0 => {
                if state.active[index] {
                    state.ended[index] = true;
                    state.finish();
                }
            }
            _ => {
                if kind == ME_ERROR || hr < 0 {
                    state.complete(index, ME_ERROR, if hr < 0 { hr } else { E_UNEXPECTED });
                }
                state.notices.push_back(Notice::Event(event));
            }
        }
        Ok(())
    }

    fn failed(&self, member: usize, hr: HRESULT, disconnected: bool) {
        let mut state = self.lock();
        if state.shutdown {
            return;
        }
        if disconnected {
            state.subscribed[member] = false;
        }
        state.complete(member, ME_ERROR, hr);
        state.notices.push_back(Notice::Signal(ME_ERROR, hr, None));
    }

    pub(super) unsafe fn listen(self: &Arc<Self>, index: usize) -> Hr<()> {
        {
            let mut state = self.lock();
            if state.shutdown {
                return Err(MF_E_SHUTDOWN);
            }
            if state.subscribed[index] {
                return Ok(());
            }
            state.subscribed[index] = true;
        }
        let listener = Listener {
            owner: Arc::downgrade(self),
            index,
            arm: Mutex::new(Arm::default()),
        };
        let object = ComObj::new(callback_table(), listener);
        let result = arm(object, self);
        com_release(object);
        if result.is_err() {
            self.lock().subscribed[index] = false;
        }
        result
    }
}

#[derive(Default)]
struct Arm {
    calling: bool,
    again: bool,
}

struct Listener {
    owner: Weak<Source>,
    index: usize,
    arm: Mutex<Arm>,
}

type ListenerPtr = *mut ComObj<Listener>;

/// A guest may invoke the callback inline from BeginGetEvent. Rearm
/// iteratively in this case rather than recursing once per queued event.
unsafe fn arm(this: ListenerPtr, owner: &Source) -> Hr<()> {
    let reader = ComObj::inner(this);
    {
        let mut arm = reader.arm.lock().unwrap_or_else(|e| e.into_inner());
        if arm.calling {
            arm.again = true;
            return Ok(());
        }
        arm.calling = true;
    }
    let member = &owner.layout.members[reader.index];
    loop {
        let result = owner
            .active()
            .and_then(|_| check_hr(com_call_slot(member.source.as_ptr(), 4, this as u64, 0, 0)));
        let mut arm = reader.arm.lock().unwrap_or_else(|e| e.into_inner());
        if result.is_err() || !arm.again {
            *arm = Arm::default();
            return result;
        }
        arm.again = false;
    }
}

unsafe extern "win64" fn callback_query(
    this: ListenerPtr,
    iid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IMFAsyncCallback])
}

unsafe extern "win64" fn parameters(
    _this: ListenerPtr,
    _flags: *mut u32,
    _queue: *mut u32,
) -> HRESULT {
    E_NOTIMPL // Use the default MF callback queue.
}

unsafe extern "win64" fn callback(this: ListenerPtr, result: Object) -> HRESULT {
    let reader = ComObj::inner(this);
    let Some(owner) = reader.owner.upgrade() else {
        return S_OK;
    };
    let index = reader.index;
    let member = owner.layout.members[index].source.as_ptr();
    let event = receive_com(|out| com_call_slot(member, 5, result as u64, out as u64, 0));
    match event {
        Ok(event) => {
            if let Err(hr) = owner.accept(index, event) {
                owner.failed(index, hr, false);
            }
            if let Err(hr) = arm(this, &owner) {
                owner.failed(index, hr, true);
            }
        }
        Err(hr) => owner.failed(index, hr, true),
    }
    owner.drain();
    S_OK
}

fn callback_table() -> *const usize {
    static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
    TABLE
        .get_or_init(|| {
            register_vtable([
                callback_query as *const () as usize,
                com_add_ref::<Listener> as *const () as usize,
                com_release::<Listener> as *const () as usize,
                parameters as *const () as usize,
                callback as *const () as usize,
            ])
        })
        .as_ptr()
}
