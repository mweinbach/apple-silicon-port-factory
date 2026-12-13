//! Shared fixed-stream file sink I/O. All buffers and byte streams may be
//! foreign COM objects. The caller must release its state lock before entry.
//! Based on the internal ASF sink helpers. ABI references from Wine 12.0-rc2
//! include dlls/mfasfsrcsnk/mfasfsrcsnk.c (Copyright 2024 Rémi Bernon for
//! CodeWeavers) and dlls/mfsrcsnk/wave.c (Copyright 2022 Nikolay Sivov
//! for CodeWeavers), LGPL-2.1-or-later.

use super::async_work::async_extension;
use super::{MFCreateAsyncResult, MFPutWorkItemEx, MFASYNC_CALLBACK_QUEUE_STANDARD};
use crate::com::{com_call_release, com_call_slot, ComPtr};
use crate::misc::mf::{check_hr, receive_com};
use crate::types::{E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

type Object = *mut c_void;

pub(in crate::misc) unsafe fn read_buffer_bytes(buf: *mut c_void) -> Result<Vec<u8>, HRESULT> {
    read_buffer_prefix(buf, usize::MAX)
}

/// Copy only the prefix needed for an object header, even when a caller
/// passes an entire media file as a single IMFMediaBuffer.
pub(in crate::misc) unsafe fn read_buffer_prefix(
    buf: *mut c_void,
    limit: usize,
) -> Result<Vec<u8>, HRESULT> {
    if buf.is_null() {
        return Err(E_POINTER);
    }
    let mut data_ptr: *mut u8 = std::ptr::null_mut();
    let mut max_len = 0u32;
    let mut cur_len = 0u32;
    let hr = com_call_slot(
        buf,
        3,
        (&mut data_ptr as *mut *mut u8) as u64,
        (&mut max_len as *mut u32) as u64,
        (&mut cur_len as *mut u32) as u64,
    );
    if hr < 0 {
        return Err(hr);
    }
    if cur_len > max_len || (cur_len != 0 && data_ptr.is_null()) {
        let _ = com_call_slot(buf, 4, 0, 0, 0);
        return Err(E_INVALIDARG);
    }
    let len = (cur_len as usize).min(limit);
    let mut out = Vec::new();
    if out.try_reserve_exact(len).is_err() {
        let _ = com_call_slot(buf, 4, 0, 0, 0);
        return Err(E_OUTOFMEMORY);
    }
    if len > 0 {
        out.extend_from_slice(std::slice::from_raw_parts(data_ptr, len));
    }
    check_hr(com_call_slot(buf, 4, 0, 0, 0))?;
    Ok(out)
}

pub(in crate::misc) unsafe fn read_sample_bytes(sample: *mut c_void) -> Result<Vec<u8>, HRESULT> {
    if sample.is_null() {
        return Err(E_POINTER);
    }
    let mut buf: *mut c_void = std::ptr::null_mut();
    // IMFSample::ConvertToContiguousBuffer is slot 41
    let hr = com_call_slot(sample, 41, (&mut buf as *mut *mut c_void) as u64, 0, 0);
    if hr < 0 || buf.is_null() {
        if !buf.is_null() {
            com_call_release(buf);
        }
        return Err(if hr < 0 { hr } else { E_FAIL });
    }
    let bytes = read_buffer_bytes(buf);
    com_call_release(buf);
    bytes
}

pub(in crate::misc) unsafe fn bs_write_all(bs: *mut c_void, data: &[u8]) -> HRESULT {
    let mut cursor = 0usize;
    while cursor < data.len() {
        let remaining = (data.len() - cursor).min(u32::MAX as usize);
        let mut written = 0u32;
        let hr = com_call_slot(
            bs,
            12,
            data.as_ptr().add(cursor) as u64,
            remaining as u64,
            (&mut written as *mut u32) as u64,
        );
        if hr < 0 {
            return hr;
        }
        if written == 0 || written as usize > remaining {
            return 0x8003_001du32 as HRESULT; // STG_E_WRITEFAULT
        }
        cursor += written as usize;
    }
    S_OK
}

pub(in crate::misc) unsafe fn bs_get_pos(bs: *mut c_void) -> Result<u64, HRESULT> {
    let mut pos = 0u64;
    // IMFByteStream::GetCurrentPosition is slot 6
    let hr = com_call_slot(bs, 6, (&mut pos as *mut u64) as u64, 0, 0);
    if hr < 0 {
        Err(hr)
    } else {
        Ok(pos)
    }
}

pub(in crate::misc) unsafe fn bs_set_pos(bs: *mut c_void, pos: u64) -> HRESULT {
    // IMFByteStream::SetCurrentPosition is slot 7
    com_call_slot(bs, 7, pos, 0, 0)
}

// A callback can only complete its originating sink, and only once. The
// async result pins the owner so object-address reuse cannot validate a stale result.
struct Finalized {
    owner: ComPtr,
    consumed: AtomicBool,
}

pub(in crate::misc) unsafe fn begin_finalize(
    this: usize,
    callback: Object,
    state: Object,
    finish: impl FnOnce() -> Result<(), HRESULT>,
) -> Result<(), HRESULT> {
    if callback.is_null() {
        return finish();
    }
    let result =
        receive_com(|out| MFCreateAsyncResult(std::ptr::null_mut(), callback, state, out))?;
    let token = Finalized {
        owner: ComPtr::retain(this as Object).ok_or(E_INVALIDARG)?,
        consumed: AtomicBool::new(false),
    };
    async_extension(result.as_ptr())
        .ok_or(E_FAIL)?
        .set(Box::new(token))
        .map_err(|_| E_FAIL)?;
    let hr = finish().map_or_else(|hr| hr, |_| S_OK);
    check_hr(com_call_slot(result.as_ptr(), 5, hr as u32 as u64, 0, 0))?;
    check_hr(MFPutWorkItemEx(
        MFASYNC_CALLBACK_QUEUE_STANDARD,
        result.as_ptr(),
    ))
}

pub(in crate::misc) unsafe fn end_finalize(this: usize, result: Object) -> HRESULT {
    let Some(token) = async_extension(result).and_then(|e| e.get()?.downcast_ref::<Finalized>())
    else {
        return E_INVALIDARG;
    };
    if token.owner.as_ptr() != this as Object || token.consumed.swap(true, Ordering::AcqRel) {
        return E_INVALIDARG;
    }
    com_call_slot(result, 4, 0, 0, 0)
}

// A rateless sink still observes start/stop and rate notifications. Validate
// the source and register the replacement before detaching the current clock.
// https://learn.microsoft.com/windows/win32/api/mfidl/nf-mfidl-imfmediasink-setpresentationclock
#[derive(Default)]
pub(in crate::misc) struct ClockSlot {
    pub current: Option<std::sync::Arc<ComPtr>>,
    pub changing: bool,
}

pub(in crate::misc) unsafe fn replace_clock<T>(
    state: &std::sync::Mutex<T>,
    subscriber: usize,
    clock: Object,
    slot: impl Fn(&mut T) -> Option<&mut ClockSlot>,
) -> HRESULT {
    use crate::misc::mferror::{MF_E_CLOCK_NO_TIME_SOURCE, MF_E_INVALIDREQUEST, MF_E_SHUTDOWN};
    let old = {
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(binding) = slot(&mut guard) else {
            return MF_E_SHUTDOWN;
        };
        if binding.changing {
            return MF_E_INVALIDREQUEST;
        }
        let previous = binding
            .current
            .as_ref()
            .map_or(std::ptr::null_mut(), |p| p.as_ptr());
        if clock == previous {
            return S_OK;
        }
        binding.changing = true;
        binding.current.clone()
    };

    let next = ComPtr::retain(clock).map(std::sync::Arc::new);
    let notify =
        |obj: &ComPtr, method| com_call_slot(obj.as_ptr(), method, subscriber as u64, 0, 0);
    let update = (|| -> Result<(), HRESULT> {
        if let Some(target) = &next {
            let mut source = std::ptr::null_mut::<c_void>();
            let hr = com_call_slot(
                target.as_ptr(),
                9,
                std::ptr::addr_of_mut!(source) as u64,
                0,
                0,
            );
            let source = ComPtr::from_raw(source);
            check_hr(hr)?;
            let _source = source.ok_or(MF_E_CLOCK_NO_TIME_SOURCE)?;
            check_hr(notify(target, 11))?;
        }
        if let Some(previous) = &old {
            let hr = notify(previous, 12);
            if hr < 0 {
                if let Some(target) = &next {
                    let _ = notify(target, 12);
                }
                return Err(hr);
            }
        }
        Ok(())
    })();
    {
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        // Shutdown checks changing before it can close the slot.
        let Some(binding) = slot(&mut guard) else {
            return MF_E_SHUTDOWN;
        };
        binding.changing = false;
        if update.is_ok() {
            // The previous clock is still pinned by old until this lock drops.
            binding.current = next.clone();
        }
    }
    update.map_or_else(|hr| hr, |_| S_OK)
}

pub(in crate::misc) const RATE_CHANGED: u32 = 304; // MEStreamSinkRateChanged, VT_EMPTY.
