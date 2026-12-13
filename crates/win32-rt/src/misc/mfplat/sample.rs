//! `IMFSample` COM implementation (inherits `IMFAttributes`, slots 33..46) for `mfplat.dll`.
//! Buffer copy and flattening behavior based on Wine 12.0-rc2 `dlls/mfplat/sample.c`,
//! Copyright 2021 Nikolay Sivov for CodeWeavers, LGPL-2.1-or-later.

use std::ffi::c_void;
use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{com_call_add_ref, register_vtable, ComPtr, Guid};
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};

use super::attributes::{fill_attr_slots, qi_attr_common, AttrHeader, AttrStore};
use super::buffer::{
    buf_get_current_length, buf_get_max_length, buf_lock, buf_set_current_length, buf_unlock,
    create_memory_buffer,
};
use super::{
    E_UNEXPECTED, IID_IMFSample, MF_E_BUFFERTOOSMALL, MF_E_NO_SAMPLE_DURATION,
    MF_E_NO_SAMPLE_TIMESTAMP,
};

#[repr(C)]
pub(crate) struct SampleObj {
    pub(crate) hdr: AttrHeader,
    sample: Mutex<SampleState>,
}

impl SampleObj {
    pub(crate) fn new_with_vtable(vtbl: *const usize) -> Self {
        Self {
            hdr: AttrHeader {
                vtbl,
                refs: AtomicU32::new(1),
                attrs: AttrStore::new(8),
            },
            sample: Mutex::new(SampleState::default()),
        }
    }

    pub(crate) fn clear_metadata(&self) {
        let mut st = self.sample.lock().unwrap_or_else(|e| e.into_inner());
        st.flags = 0;
        st.sample_time = None;
        st.sample_duration = None;
    }
}

#[derive(Default)]
struct SampleState {
    flags: u32,
    sample_time: Option<i64>,
    sample_duration: Option<i64>,
    // Clone the Arc while holding the sample mutex. AddRef, Release and
    // other potentially reentrant guest calls run after dropping the lock.
    buffers: Vec<Arc<ComPtr>>,
}

#[inline]
unsafe fn sample_ref<'a>(this: usize) -> Option<&'a SampleObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const SampleObj))
    }
}

unsafe extern "win64" fn sample_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_attr_common(this, riid, ppv, Some(IID_IMFSample))
}

unsafe extern "win64" fn sample_get_flags(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(s) = sample_ref(this) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(out, s.sample.lock().unwrap().flags);
    S_OK
}

unsafe extern "win64" fn sample_set_flags(this: usize, flags: u32) -> HRESULT {
    let Some(s) = sample_ref(this) else {
        return E_INVALIDARG;
    };
    s.sample.lock().unwrap().flags = flags;
    S_OK
}

unsafe extern "win64" fn sample_get_time(this: usize, out: *mut i64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(s) = sample_ref(this) else {
        return E_INVALIDARG;
    };
    match s.sample.lock().unwrap().sample_time {
        Some(t) => {
            std::ptr::write_unaligned(out, t);
            S_OK
        }
        None => MF_E_NO_SAMPLE_TIMESTAMP,
    }
}

unsafe extern "win64" fn sample_set_time(this: usize, t: i64) -> HRESULT {
    let Some(s) = sample_ref(this) else {
        return E_INVALIDARG;
    };
    s.sample.lock().unwrap().sample_time = Some(t);
    S_OK
}

unsafe extern "win64" fn sample_get_duration(this: usize, out: *mut i64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(s) = sample_ref(this) else {
        return E_INVALIDARG;
    };
    match s.sample.lock().unwrap().sample_duration {
        Some(d) => {
            std::ptr::write_unaligned(out, d);
            S_OK
        }
        None => MF_E_NO_SAMPLE_DURATION,
    }
}

unsafe extern "win64" fn sample_set_duration(this: usize, d: i64) -> HRESULT {
    let Some(s) = sample_ref(this) else {
        return E_INVALIDARG;
    };
    s.sample.lock().unwrap().sample_duration = Some(d);
    S_OK
}

unsafe extern "win64" fn sample_get_buffer_count(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(s) = sample_ref(this) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(out, s.sample.lock().unwrap().buffers.len() as u32);
    S_OK
}

unsafe extern "win64" fn sample_get_buffer_by_index(
    this: usize,
    index: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, std::ptr::null_mut());
    let Some(s) = sample_ref(this) else {
        return E_INVALIDARG;
    };
    let buffer = s
        .sample
        .lock()
        .unwrap()
        .buffers
        .get(index as usize)
        .cloned();
    let Some(buffer) = buffer else {
        return E_INVALIDARG;
    };
    com_call_add_ref(buffer.as_ptr());
    out.write_unaligned(buffer.as_ptr());
    S_OK
}

unsafe fn with_locked_bytes(
    buffer: *mut c_void,
    use_bytes: impl FnOnce(*mut u8, u32, u32) -> HRESULT,
) -> HRESULT {
    let (ptr, capacity, length) = match buf_lock(buffer) {
        Ok(lock) => lock,
        Err(hr) => return hr,
    };
    let hr = if length > capacity {
        E_INVALIDARG
    } else if (capacity != 0 && ptr.is_null())
        || (length != 0 && crate::kernel32::memory::IsBadReadPtr(ptr.cast(), length as usize) != 0)
    {
        E_POINTER
    } else {
        use_bytes(ptr, capacity, length)
    };
    let unlock_hr = buf_unlock(buffer);
    if hr < 0 {
        hr
    } else {
        unlock_hr
    }
}

// A 2D buffer's Lock exposes the packed image length, which may differ
// from both GetCurrentLength and the underlying pitched allocation.
unsafe fn write_buffer(dest: *mut c_void, src: *const u8, len: u32) -> HRESULT {
    let hr = with_locked_bytes(dest, |dst, capacity, _| {
        if len > capacity {
            return MF_E_BUFFERTOOSMALL;
        }
        if len != 0 {
            if crate::kernel32::memory::IsBadWritePtr(dst.cast(), len as usize) != 0 {
                return E_POINTER;
            }
            // Different buffer wrappers can refer to overlapping storage.
            std::ptr::copy(src, dst, len as usize);
        }
        S_OK
    });
    if hr < 0 {
        return hr;
    }
    buf_set_current_length(dest, len)
}

unsafe fn collect_bytes(buffers: &[Arc<ComPtr>], limit: u32) -> Result<Vec<u8>, HRESULT> {
    let mut data = Vec::new();
    for buffer in buffers {
        let hr = with_locked_bytes(buffer.as_ptr(), |src, _, len| {
            if len as usize > limit as usize - data.len() {
                return MF_E_BUFFERTOOSMALL;
            }
            if len != 0 {
                if data.try_reserve(len as usize).is_err() {
                    return E_OUTOFMEMORY;
                }
                data.extend_from_slice(std::slice::from_raw_parts(src, len as usize));
            }
            S_OK
        });
        if hr < 0 {
            return Err(hr);
        }
    }
    Ok(data)
}

unsafe fn flatten_buffers_into(buffers: &[Arc<ComPtr>], dest: *mut c_void) -> HRESULT {
    let hr = match buffers {
        [] => buf_set_current_length(dest, 0),
        [single] if single.as_ptr() == dest => with_locked_bytes(dest, |_, _, _| S_OK),
        [single] => with_locked_bytes(single.as_ptr(), |src, _, len| write_buffer(dest, src, len)),
        // When the destination is also a later source, a series of memmoves
        // would overwrite that source before it was read. Snapshot first.
        _ => match buf_get_max_length(dest).and_then(|limit| collect_bytes(buffers, limit)) {
            Ok(data) => write_buffer(dest, data.as_ptr(), data.len() as u32),
            Err(hr) => hr,
        },
    };
    if hr == MF_E_BUFFERTOOSMALL {
        let _ = buf_set_current_length(dest, 0);
    }
    hr
}

unsafe extern "win64" fn sample_convert_to_contiguous_buffer(
    this: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        out.write_unaligned(std::ptr::null_mut());
    }
    let Some(s) = sample_ref(this) else {
        return E_INVALIDARG;
    };
    let snapshot = s.sample.lock().unwrap().buffers.clone();
    let single = match snapshot.as_slice() {
        [] => return E_UNEXPECTED,
        [single] => Arc::clone(single),
        _ => {
            let data = match collect_bytes(&snapshot, u32::MAX) {
                Ok(data) => data,
                Err(hr) => return hr,
            };
            let mut raw = std::ptr::null_mut();
            let hr = create_memory_buffer(data.len() as u32, &mut raw);
            if hr < 0 {
                return hr;
            }
            let Some(buffer) = ComPtr::from_raw(raw) else {
                return E_UNEXPECTED;
            };
            let hr = write_buffer(raw, data.as_ptr(), data.len() as u32);
            if hr < 0 {
                return hr;
            }
            let buffer = Arc::new(buffer);
            let mut state = s.sample.lock().unwrap();
            // A guest Lock or Unlock can edit our list reentrantly. Never
            // discard those edits by publishing a stale conversion.
            if state.buffers.len() != snapshot.len()
                || !state
                    .buffers
                    .iter()
                    .zip(&snapshot)
                    .all(|(a, b)| Arc::ptr_eq(a, b))
            {
                return super::MF_E_INVALIDREQUEST;
            }
            // The snapshot pins the old buffers until after the mutex drops.
            state.buffers = vec![Arc::clone(&buffer)];
            buffer
        }
    };
    if !out.is_null() {
        com_call_add_ref(single.as_ptr());
        out.write_unaligned(single.as_ptr());
    }
    S_OK
}

unsafe extern "win64" fn sample_add_buffer(this: usize, buf: *mut c_void) -> HRESULT {
    let Some(s) = sample_ref(this) else {
        return E_INVALIDARG;
    };
    let Some(buffer) = ComPtr::retain(buf) else {
        return E_POINTER;
    };
    let buffer = Arc::new(buffer);
    let mut state = s.sample.lock().unwrap();
    if state.buffers.try_reserve(1).is_err() {
        return E_OUTOFMEMORY;
    }
    state.buffers.push(buffer);
    S_OK
}

unsafe extern "win64" fn sample_remove_buffer_by_index(this: usize, index: u32) -> HRESULT {
    let Some(s) = sample_ref(this) else {
        return E_INVALIDARG;
    };
    let removed = {
        let mut st = s.sample.lock().unwrap();
        if (index as usize) >= st.buffers.len() {
            return E_INVALIDARG;
        }
        st.buffers.remove(index as usize)
    };
    drop(removed);
    S_OK
}

unsafe extern "win64" fn sample_remove_all_buffers(this: usize) -> HRESULT {
    let Some(s) = sample_ref(this) else {
        return E_INVALIDARG;
    };
    let old = std::mem::take(&mut s.sample.lock().unwrap().buffers);
    drop(old);
    S_OK
}

unsafe extern "win64" fn sample_get_total_length(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(s) = sample_ref(this) else {
        return E_INVALIDARG;
    };
    let snapshot = s.sample.lock().unwrap().buffers.clone();
    let mut total = 0u32;
    for buffer in &snapshot {
        let len = match buf_get_current_length(buffer.as_ptr()) {
            Ok(len) => len,
            Err(hr) => return hr,
        };
        let Some(sum) = total.checked_add(len) else {
            return E_OUTOFMEMORY;
        };
        total = sum;
    }
    out.write_unaligned(total);
    S_OK
}

unsafe extern "win64" fn sample_copy_to_buffer(this: usize, dest: *mut c_void) -> HRESULT {
    if dest.is_null() {
        return E_POINTER;
    }
    let Some(s) = sample_ref(this) else {
        return E_INVALIDARG;
    };
    let snapshot = s.sample.lock().unwrap().buffers.clone();
    flatten_buffers_into(&snapshot, dest)
}

pub(crate) fn fill_sample_slots<T>(qi: usize, release_override: Option<usize>) -> [usize; 47] {
    let base = fill_attr_slots::<T>(qi);
    let mut full = [0usize; 47];
    full[..33].copy_from_slice(&base);
    if let Some(rel) = release_override {
        full[2] = rel;
    }
    full[33] = sample_get_flags as *const () as usize;
    full[34] = sample_set_flags as *const () as usize;
    full[35] = sample_get_time as *const () as usize;
    full[36] = sample_set_time as *const () as usize;
    full[37] = sample_get_duration as *const () as usize;
    full[38] = sample_set_duration as *const () as usize;
    full[39] = sample_get_buffer_count as *const () as usize;
    full[40] = sample_get_buffer_by_index as *const () as usize;
    full[41] = sample_convert_to_contiguous_buffer as *const () as usize;
    full[42] = sample_add_buffer as *const () as usize;
    full[43] = sample_remove_buffer_by_index as *const () as usize;
    full[44] = sample_remove_all_buffers as *const () as usize;
    full[45] = sample_get_total_length as *const () as usize;
    full[46] = sample_copy_to_buffer as *const () as usize;
    full
}

pub(super) fn sample_vtable() -> &'static [usize; 47] {
    static VTBL: OnceLock<[usize; 47]> = OnceLock::new();
    VTBL.get_or_init(|| register_vtable(fill_sample_slots::<SampleObj>(sample_qi as *const () as usize, None)))
}

pub(super) unsafe fn create_sample(pp_imf_sample: *mut *mut c_void) -> HRESULT {
    if pp_imf_sample.is_null() {
        return E_POINTER;
    }
    let obj = Box::new(SampleObj {
        hdr: AttrHeader {
            vtbl: sample_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(8),
        },
        sample: Mutex::new(SampleState::default()),
    });
    std::ptr::write_unaligned(pp_imf_sample, Box::into_raw(obj) as *mut c_void);
    S_OK
}
