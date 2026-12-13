//! The parent of an announced stream is the sequencer. Forward request
//! tokens and stream events unchanged to the native aggregate stream.

use super::*;
use crate::misc::mf::IID_IMFMediaStream;

#[repr(C)]
pub(super) struct Stream {
    table: usize,
    owner: Weak<Sequence>,
    segment: Weak<Segment>,
    child: ComPtr,
    descriptor: ComPtr,
}

impl Stream {
    pub(super) fn source(&self) -> Hr<Arc<Sequence>> {
        let owner = self.owner.upgrade().ok_or(MF_E_SHUTDOWN)?;
        owner.lock().active()?;
        Ok(owner)
    }

    pub(super) fn target(&self) -> Hr<Object> {
        self.source()?;
        Ok(self.child.as_ptr())
    }

    pub(super) unsafe fn open(
        owner: &Arc<Sequence>,
        segment: &Arc<Segment>,
        child: ComPtr,
    ) -> Hr<(Arc<Self>, bool)> {
        let descriptor = segment.descriptor(child.as_ptr())?;
        let key = descriptor.as_usize();
        let mut state = owner.lock();
        state.active()?;
        if let Some(old) = state.streams.get(&key).and_then(Weak::upgrade) {
            if old.child.as_ptr() == child.as_ptr() {
                return Ok((old, true));
            }
            drop(state);
            drop(old);
            state = owner.lock();
            state.active()?;
        }
        let stream = Arc::new(Self {
            table: table(),
            owner: Arc::downgrade(owner),
            segment: Arc::downgrade(segment),
            child,
            descriptor,
        });
        let previous = state.streams.insert(key, Arc::downgrade(&stream));
        Ok((stream, previous.is_some()))
    }
}

unsafe extern "win64" fn query_stream(
    this: *const Stream,
    iid: *const Guid,
    out: *mut Object,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(iid) = read_guid(iid) else {
        return E_POINTER;
    };
    if iid != IID_IUnknown && iid != IID_IMFMediaStream && iid != IID_IMFMediaEventGenerator {
        return E_NOINTERFACE;
    }
    Arc::increment_strong_count(this);
    out.write_unaligned(this.cast_mut().cast());
    S_OK
}

unsafe extern "win64" fn add_stream(this: *const Stream) -> u32 {
    Arc::increment_strong_count(this);
    let value = ManuallyDrop::new(Arc::from_raw(this));
    Arc::strong_count(&value) as u32
}

unsafe extern "win64" fn release_stream(this: *const Stream) -> u32 {
    let value = Arc::from_raw(this);
    (Arc::strong_count(&value) - 1) as u32
}

unsafe extern "win64" fn source(this: *const Stream, out: *mut Object) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    match (*this).source() {
        Ok(owner) => {
            out.write_unaligned(Arc::into_raw(owner).byte_add(SOURCE).cast_mut().cast());
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn descriptor(this: *const Stream, out: *mut Object) -> HRESULT {
    result_object(out, || {
        (*this).source()?;
        Ok((*this).descriptor.clone())
    })
}

unsafe extern "win64" fn request(this: *const Stream, token: Object) -> HRESULT {
    let stream = &*this;
    let owner = match stream.source() {
        Ok(owner) => owner,
        Err(hr) => return hr,
    };
    {
        let state = owner.lock();
        let Some(current) = &state.current else {
            return MF_E_INVALIDREQUEST;
        };
        if !std::ptr::eq(Arc::as_ptr(current), stream.segment.as_ptr()) {
            return MF_E_INVALIDREQUEST;
        }
    }
    com_call_slot(stream.child.as_ptr(), 9, token as u64, 0, 0)
}

fn table() -> usize {
    static TABLE: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            query_stream as *const () as usize,
            add_stream as *const () as usize,
            release_stream as *const () as usize,
            events::get::<true> as *const () as usize,
            events::begin::<true> as *const () as usize,
            events::end::<true> as *const () as usize,
            events::queue::<true> as *const () as usize,
            source as *const () as usize,
            descriptor as *const () as usize,
            request as *const () as usize,
        ]
    }) as usize
}
