//! Caller identities shared by the MF block map and byte cache. Capture both
//! targets before entering guest code, and carry the same state lease through
//! queueing, result delivery and GetState.
use super::{cache440, plugin124};
use crate::com::{com_call_slot, ComPtr};
use crate::heap::OutputSpan;
use crate::misc::combase::interface::MethodWatch;
use crate::misc::mfplat::async_work::{async_extension, create_leased_result, StateLease};
use crate::misc::mfplat::{MFInvokeCallback, E_UNEXPECTED};
use crate::types::{E_INVALIDARG, E_POINTER, HRESULT, S_OK};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::Arc;

/// Owned reference to a caller/guest COM interface with pre/post validation
/// and guarded `Release` on drop.
pub(super) struct GuestComRef {
    ptr: *mut c_void,
    identity: Option<MethodWatch<2>>,
    callback: Option<MethodWatch<2>>,
}

unsafe impl Send for GuestComRef {}
unsafe impl Sync for GuestComRef {}

impl GuestComRef {
    unsafe fn retain_callback(ptr: *mut c_void, null_hr: HRESULT) -> Result<Self, HRESULT> {
        cache440::validate_async_callback(ptr, null_hr)?;
        if plugin124::is_own_non_callback_object(ptr) {
            return Err(E_INVALIDARG);
        }
        let callback = MethodWatch::capture(ptr, [3, 4])?;
        let mut guard = Self::retain_unknown(ptr)?;
        callback.target(3)?;
        callback.target(4)?;
        guard.callback = Some(callback);
        Ok(guard)
    }

    pub(super) unsafe fn retain_unknown(ptr: *mut c_void) -> Result<Self, HRESULT> {
        if ptr.is_null() {
            return Err(E_POINTER);
        }
        if cache440::is_own_object(ptr) {
            return Err(E_INVALIDARG);
        }
        let watch = MethodWatch::capture(ptr, [1, 2])?;
        if crate::call_guest8(watch.target(1)?, ptr as u64, 0, 0, 0, 0, 0, 0, 0) as u32 == 0 {
            return Err(E_POINTER);
        }
        let guard = Self {
            ptr,
            identity: Some(watch),
            callback: None,
        };
        guard.validate()?;
        Ok(guard)
    }

    #[inline]
    pub(super) fn as_ptr(&self) -> *mut c_void {
        self.ptr
    }

    pub(super) unsafe fn validate(&self) -> Result<(), HRESULT> {
        let identity = self.identity.as_ref().ok_or(E_POINTER)?;
        identity.target(1)?;
        identity.target(2)?;
        if let Some(callback) = &self.callback {
            callback.target(3)?;
            callback.target(4)?;
        }
        Ok(())
    }
}

impl Drop for GuestComRef {
    fn drop(&mut self) {
        unsafe {
            if let Some(release) = self
                .identity
                .as_ref()
                .and_then(|watch| watch.target(2).ok())
            {
                crate::call_guest8(release, self.ptr as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

impl StateLease for GuestComRef {
    fn as_unknown(&self) -> *mut c_void {
        if unsafe { self.validate() }.is_ok() {
            self.ptr
        } else {
            null_mut()
        }
    }

    unsafe fn copy_to(&self, out: *mut *mut c_void) -> HRESULT {
        let Some(span) = OutputSpan::capture(out as usize, size_of::<usize>(), |addr, len| {
            cache440::writable_guest_span(addr, len)
                && !plugin124::overlaps_own_com_header(addr, len)
        }) else {
            return E_POINTER;
        };
        if self.validate().is_err() {
            return E_POINTER;
        }
        let mut copy = match Self::retain_unknown(self.ptr) {
            Ok(copy) => copy,
            Err(hr) => return hr,
        };
        if self.validate().is_err() || !span.publish(None, || out.write_unaligned(self.ptr)) {
            return E_POINTER;
        }
        copy.identity = None; // The caller owns this reference.
        S_OK
    }
}

pub(super) unsafe fn retain_targets(
    callback: *mut c_void,
    state: *mut c_void,
) -> Result<(GuestComRef, Option<Arc<GuestComRef>>), HRESULT> {
    // Capture both identities before either AddRef can replace the other.
    let state_watch = if state.is_null() {
        None
    } else {
        Some(MethodWatch::capture(state, [1, 2])?)
    };
    let callback = GuestComRef::retain_callback(callback, E_INVALIDARG)?;
    let lease = if let Some(watch) = state_watch {
        watch.target(1)?;
        watch.target(2)?;
        let retained = Arc::new(GuestComRef::retain_unknown(state)?);
        watch.target(1)?;
        watch.target(2)?;
        callback.validate()?;
        Some(retained)
    } else {
        None
    };
    Ok((callback, lease))
}

pub(super) unsafe fn dispatch_completion_callback<C: Send + Sync + 'static>(
    callback: &GuestComRef,
    state: Option<&Arc<GuestComRef>>,
    status: HRESULT,
    completion: C,
) -> HRESULT {
    if callback.validate().is_err() || state.is_some_and(|s| s.validate().is_err()) {
        return E_POINTER;
    }
    let lease = state.map(|s| Arc::clone(s) as Arc<dyn StateLease>);
    let mut raw_res = null_mut();
    let hr = create_leased_result(null_mut(), callback.as_ptr(), lease, &mut raw_res);
    if hr < 0 {
        return hr;
    }
    let Some(result) = ComPtr::from_raw(raw_res) else {
        return E_UNEXPECTED;
    };

    if callback.validate().is_err() || state.is_some_and(|s| s.validate().is_err()) {
        return E_POINTER;
    }
    let hr = com_call_slot(result.as_ptr(), 5, status as u32 as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    let Some(ext) = async_extension(result.as_ptr()) else {
        return E_UNEXPECTED;
    };
    if ext.set(Box::new(completion)).is_err() {
        return E_UNEXPECTED;
    }
    MFInvokeCallback(result.as_ptr())
}
