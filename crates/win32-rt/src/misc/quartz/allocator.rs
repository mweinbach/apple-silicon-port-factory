// Ported from Wine 11.23 dlls/quartz/memallocator.c (LGPL-2.1-or-later)
//! `CLSID_MemoryAllocator`: `IMemAllocator` and `IMediaSample` / `IMediaSample2`
//! with aligned buffer allocation, timestamps, flags, and media type storage.

use super::abi::*;
use crate::com::{
    com_add_ref, com_call_add_ref, com_call_release, com_release, qi_helper, register_vtable_once,
    write_null_out, ComObj, Guid,
};
use crate::types::*;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

// ---------------------------------------------------------------------------
// IMediaSample / IMediaSample2
// ---------------------------------------------------------------------------

struct SampleState {
    buf: Vec<u8>,
    data_offset: usize,
    capacity: i32,
    actual_len: i32,
    start_time: Option<i64>,
    end_time: Option<i64>,
    media_start: Option<i64>,
    media_end: Option<i64>,
    sync_point: bool,
    preroll: bool,
    discontinuity: bool,
    media_type: Option<OwnedMediaType>,
    type_specific_flags: u32,
    stream_id: u32,
    allocator: Option<Arc<Mutex<AllocatorPool>>>,
    sample_id: usize,
}

pub struct MediaSampleInner {
    state: Mutex<SampleState>,
}

const AM_SAMPLE_SPLICEPOINT: u32 = 0x01;
const AM_SAMPLE_PREROLL: u32 = 0x02;
const AM_SAMPLE_DATADISCONTINUITY: u32 = 0x04;
const AM_SAMPLE_TYPECHANGED: u32 = 0x08;
const AM_SAMPLE_TIMEVALID: u32 = 0x10;
const AM_SAMPLE_STOPVALID: u32 = 0x100;

unsafe extern "win64" fn sample_qi(
    this: *mut ComObj<MediaSampleInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMediaSample, IID_IMediaSample2])
}

unsafe extern "win64" fn sample_release(this: *mut ComObj<MediaSampleInner>) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    if prev <= 1 {
        let (alloc, sid) = {
            let st = (*this).inner.state.lock().unwrap_or_else(|e| e.into_inner());
            (st.allocator.clone(), st.sample_id)
        };
        if let Some(pool) = alloc {
            let mut g = pool.lock().unwrap_or_else(|e| e.into_inner());
            g.outstanding.retain(|&x| x != sid);
        }
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn sample_get_pointer(
    this: *mut ComObj<MediaSampleInner>,
    pp_buffer: *mut *mut u8,
) -> HRESULT {
    if pp_buffer.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_buffer);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let off = st.data_offset;
    let ptr = st.buf.as_mut_ptr().add(off);
    std::ptr::write_unaligned(pp_buffer, ptr);
    S_OK
}

unsafe extern "win64" fn sample_get_size(this: *mut ComObj<MediaSampleInner>) -> i32 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).capacity
}

unsafe extern "win64" fn sample_get_time(
    this: *mut ComObj<MediaSampleInner>,
    p_start: *mut i64,
    p_end: *mut i64,
) -> HRESULT {
    if p_start.is_null() || p_end.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    match (st.start_time, st.end_time) {
        (Some(s), Some(e)) => {
            std::ptr::write_unaligned(p_start, s);
            std::ptr::write_unaligned(p_end, e);
            S_OK
        }
        (Some(s), None) => {
            std::ptr::write_unaligned(p_start, s);
            std::ptr::write_unaligned(p_end, s + 1);
            VFW_S_NO_MORE_ITEMS
        }
        _ => VFW_E_SAMPLE_TIME_NOT_SET,
    }
}

unsafe extern "win64" fn sample_set_time(
    this: *mut ComObj<MediaSampleInner>,
    p_start: *const i64,
    p_end: *const i64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if p_start.is_null() {
        st.start_time = None;
        st.end_time = None;
    } else {
        st.start_time = Some(std::ptr::read_unaligned(p_start));
        st.end_time = if p_end.is_null() {
            None
        } else {
            Some(std::ptr::read_unaligned(p_end))
        };
    }
    S_OK
}

unsafe extern "win64" fn sample_is_sync_point(this: *mut ComObj<MediaSampleInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).sync_point {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn sample_set_sync_point(
    this: *mut ComObj<MediaSampleInner>,
    is_sync: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).sync_point = is_sync != 0;
    S_OK
}

unsafe extern "win64" fn sample_is_preroll(this: *mut ComObj<MediaSampleInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).preroll {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn sample_set_preroll(
    this: *mut ComObj<MediaSampleInner>,
    preroll: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).preroll = preroll != 0;
    S_OK
}

unsafe extern "win64" fn sample_get_actual_data_length(this: *mut ComObj<MediaSampleInner>) -> i32 {
    if this.is_null() {
        return 0;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).actual_len
}

unsafe extern "win64" fn sample_set_actual_data_length(
    this: *mut ComObj<MediaSampleInner>,
    len: i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if len < 0 || len > st.capacity {
        return VFW_E_BUFFER_OVERFLOW;
    }
    st.actual_len = len;
    S_OK
}

unsafe extern "win64" fn sample_get_media_type(
    this: *mut ComObj<MediaSampleInner>,
    pp_mt: *mut *mut AmMediaType,
) -> HRESULT {
    if pp_mt.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_mt);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mt_opt = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).media_type.clone();
    let Some(mt) = mt_opt else {
        return S_FALSE;
    };
    match mt.alloc_co_task() {
        Ok(p) => {
            std::ptr::write_unaligned(pp_mt, p);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn sample_set_media_type(
    this: *mut ComObj<MediaSampleInner>,
    p_mt: *const AmMediaType,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let owned = OwnedMediaType::read_from(p_mt);
    if !p_mt.is_null() && owned.is_none() {
        return VFW_E_INVALIDMEDIATYPE;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).media_type = owned;
    S_OK
}

unsafe extern "win64" fn sample_is_discontinuity(this: *mut ComObj<MediaSampleInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).discontinuity {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn sample_set_discontinuity(
    this: *mut ComObj<MediaSampleInner>,
    discont: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).discontinuity =
        discont != 0;
    S_OK
}

unsafe extern "win64" fn sample_get_media_time(
    this: *mut ComObj<MediaSampleInner>,
    p_start: *mut i64,
    p_end: *mut i64,
) -> HRESULT {
    if p_start.is_null() || p_end.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    match (st.media_start, st.media_end) {
        (Some(s), Some(e)) => {
            std::ptr::write_unaligned(p_start, s);
            std::ptr::write_unaligned(p_end, e);
            S_OK
        }
        _ => VFW_E_MEDIA_TIME_NOT_SET,
    }
}

unsafe extern "win64" fn sample_set_media_time(
    this: *mut ComObj<MediaSampleInner>,
    p_start: *const i64,
    p_end: *const i64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if p_start.is_null() {
        st.media_start = None;
        st.media_end = None;
    } else {
        let s = std::ptr::read_unaligned(p_start);
        let e = if p_end.is_null() { s } else { std::ptr::read_unaligned(p_end) };
        st.media_start = Some(s);
        st.media_end = Some(e);
    }
    S_OK
}

unsafe extern "win64" fn sample_get_properties(
    this: *mut ComObj<MediaSampleInner>,
    cb_properties: u32,
    pb_properties: *mut u8,
) -> HRESULT {
    if cb_properties == 0 {
        return S_OK;
    }
    if pb_properties.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let mut flags = 0u32;
    if st.sync_point {
        flags |= AM_SAMPLE_SPLICEPOINT;
    }
    if st.preroll {
        flags |= AM_SAMPLE_PREROLL;
    }
    if st.discontinuity {
        flags |= AM_SAMPLE_DATADISCONTINUITY;
    }
    if st.media_type.is_some() {
        flags |= AM_SAMPLE_TYPECHANGED;
    }
    if st.start_time.is_some() {
        flags |= AM_SAMPLE_TIMEVALID;
    }
    if st.end_time.is_some() {
        flags |= AM_SAMPLE_STOPVALID;
    }
    let off = st.data_offset;
    let ptr = st.buf.as_mut_ptr().add(off);
    let props = AmSample2Properties {
        cb_data: cb_properties.min(std::mem::size_of::<AmSample2Properties>() as u32),
        dw_type_specific_flags: st.type_specific_flags,
        dw_sample_flags: flags,
        l_actual: st.actual_len,
        t_start: st.start_time.unwrap_or(0),
        t_stop: st.end_time.unwrap_or(0),
        dw_stream_id: st.stream_id,
        p_media_type: std::ptr::null_mut(),
        pb_buffer: ptr,
        cb_buffer: st.capacity,
    };
    let copy_len = (cb_properties as usize).min(std::mem::size_of::<AmSample2Properties>());
    std::ptr::copy_nonoverlapping(&props as *const AmSample2Properties as *const u8, pb_properties, copy_len);
    S_OK
}

unsafe extern "win64" fn sample_set_properties(
    this: *mut ComObj<MediaSampleInner>,
    cb_properties: u32,
    pb_properties: *const u8,
) -> HRESULT {
    if cb_properties == 0 {
        return S_OK;
    }
    if pb_properties.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut props = AmSample2Properties::default();
    let copy_len = (cb_properties as usize).min(std::mem::size_of::<AmSample2Properties>());
    std::ptr::copy_nonoverlapping(
        pb_properties,
        &mut props as *mut AmSample2Properties as *mut u8,
        copy_len,
    );
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if props.l_actual < 0 || props.l_actual > st.capacity {
        return VFW_E_BUFFER_OVERFLOW;
    }
    st.type_specific_flags = props.dw_type_specific_flags;
    st.actual_len = props.l_actual;
    st.stream_id = props.dw_stream_id;
    st.sync_point = (props.dw_sample_flags & AM_SAMPLE_SPLICEPOINT) != 0;
    st.preroll = (props.dw_sample_flags & AM_SAMPLE_PREROLL) != 0;
    st.discontinuity = (props.dw_sample_flags & AM_SAMPLE_DATADISCONTINUITY) != 0;
    if (props.dw_sample_flags & AM_SAMPLE_TIMEVALID) != 0 {
        st.start_time = Some(props.t_start);
        st.end_time = if (props.dw_sample_flags & AM_SAMPLE_STOPVALID) != 0 {
            Some(props.t_stop)
        } else {
            None
        };
    } else {
        st.start_time = None;
        st.end_time = None;
    }
    S_OK
}

fn sample_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 21]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sample_qi as *const () as usize,
            com_add_ref::<MediaSampleInner> as *const () as usize,
            sample_release as *const () as usize,
            sample_get_pointer as *const () as usize,
            sample_get_size as *const () as usize,
            sample_get_time as *const () as usize,
            sample_set_time as *const () as usize,
            sample_is_sync_point as *const () as usize,
            sample_set_sync_point as *const () as usize,
            sample_is_preroll as *const () as usize,
            sample_set_preroll as *const () as usize,
            sample_get_actual_data_length as *const () as usize,
            sample_set_actual_data_length as *const () as usize,
            sample_get_media_type as *const () as usize,
            sample_set_media_type as *const () as usize,
            sample_is_discontinuity as *const () as usize,
            sample_set_discontinuity as *const () as usize,
            sample_get_media_time as *const () as usize,
            sample_set_media_time as *const () as usize,
            sample_get_properties as *const () as usize,
            sample_set_properties as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// CLSID_MemoryAllocator (IMemAllocator)
// ---------------------------------------------------------------------------

struct AllocatorPool {
    props: AllocatorProperties,
    props_set: bool,
    committed: bool,
    next_id: usize,
    outstanding: VecDeque<usize>,
}

struct MemAllocatorInner {
    pool: Arc<Mutex<AllocatorPool>>,
}

unsafe extern "win64" fn alloc_qi(
    this: *mut ComObj<MemAllocatorInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMemAllocator])
}

unsafe extern "win64" fn alloc_set_properties(
    this: *mut ComObj<MemAllocatorInner>,
    p_request: *const AllocatorProperties,
    p_actual: *mut AllocatorProperties,
) -> HRESULT {
    if p_request.is_null() || p_actual.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let req = std::ptr::read_unaligned(p_request);
    if req.cb_align <= 0 {
        return VFW_E_BADALIGN;
    }
    if req.cb_prefix < 0 {
        return E_INVALIDARG;
    }
    let mut pool = ComObj::inner(this).pool.lock().unwrap_or_else(|e| e.into_inner());
    if pool.committed {
        return VFW_E_ALREADY_COMMITTED;
    }
    if !pool.outstanding.is_empty() {
        return VFW_E_BUFFERS_OUTSTANDING;
    }
    let align = req.cb_align;
    let cb_buffer = if req.cb_buffer > 0 {
        let rem = req.cb_buffer % align;
        if rem == 0 {
            req.cb_buffer
        } else {
            req.cb_buffer.saturating_add(align - rem)
        }
    } else {
        0
    };
    let actual = AllocatorProperties {
        c_buffers: req.c_buffers.max(0),
        cb_buffer,
        cb_align: align,
        cb_prefix: req.cb_prefix,
    };
    pool.props = actual;
    pool.props_set = true;
    std::ptr::write_unaligned(p_actual, actual);
    S_OK
}

unsafe extern "win64" fn alloc_get_properties(
    this: *mut ComObj<MemAllocatorInner>,
    p_props: *mut AllocatorProperties,
) -> HRESULT {
    if p_props.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let pool = ComObj::inner(this).pool.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_props, pool.props);
    S_OK
}

unsafe extern "win64" fn alloc_commit(this: *mut ComObj<MemAllocatorInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut pool = ComObj::inner(this).pool.lock().unwrap_or_else(|e| e.into_inner());
    if !pool.props_set || pool.props.c_buffers <= 0 || pool.props.cb_buffer <= 0 {
        return VFW_E_SIZEDEFAULT_OR_NOTSET;
    }
    pool.committed = true;
    S_OK
}

const VFW_E_SIZEDEFAULT_OR_NOTSET: HRESULT = VFW_E_BUFFER_NOTSET;

unsafe extern "win64" fn alloc_decommit(this: *mut ComObj<MemAllocatorInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut pool = ComObj::inner(this).pool.lock().unwrap_or_else(|e| e.into_inner());
    pool.committed = false;
    S_OK
}

unsafe extern "win64" fn alloc_get_buffer(
    this: *mut ComObj<MemAllocatorInner>,
    pp_buffer: *mut *mut c_void,
    p_start: *const i64,
    p_end: *const i64,
    _dw_flags: u32,
) -> HRESULT {
    if pp_buffer.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_buffer);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let pool_arc = Arc::clone(&ComObj::inner(this).pool);
    let (size, align, prefix, sid) = {
        let mut pool = pool_arc.lock().unwrap_or_else(|e| e.into_inner());
        if !pool.committed {
            return VFW_E_NOT_COMMITTED;
        }
        let sid = pool.next_id;
        pool.next_id = pool.next_id.wrapping_add(1);
        pool.outstanding.push_back(sid);
        (
            pool.props.cb_buffer as usize,
            pool.props.cb_align.max(1) as usize,
            pool.props.cb_prefix.max(0) as usize,
            sid,
        )
    };
    let total = size.saturating_add(prefix).saturating_add(align);
    let mut buf = vec![0u8; total.max(1)];
    let base = buf.as_mut_ptr() as usize;
    let data_addr = (base + prefix + align - 1) & !(align - 1);
    let data_offset = data_addr - base;

    let start_time = if p_start.is_null() {
        None
    } else {
        Some(std::ptr::read_unaligned(p_start))
    };
    let end_time = if p_end.is_null() {
        None
    } else {
        Some(std::ptr::read_unaligned(p_end))
    };

    let sample = ComObj::new(
        sample_vtable(),
        MediaSampleInner {
            state: Mutex::new(SampleState {
                buf,
                data_offset,
                capacity: size as i32,
                actual_len: size as i32,
                start_time,
                end_time,
                media_start: None,
                media_end: None,
                sync_point: false,
                preroll: false,
                discontinuity: false,
                media_type: None,
                type_specific_flags: 0,
                stream_id: 0,
                allocator: Some(pool_arc),
                sample_id: sid,
            }),
        },
    );
    std::ptr::write_unaligned(pp_buffer, sample as *mut c_void);
    S_OK
}

unsafe extern "win64" fn alloc_release_buffer(
    this: *mut ComObj<MemAllocatorInner>,
    p_buffer: *mut c_void,
) -> HRESULT {
    if this.is_null() || p_buffer.is_null() {
        return E_INVALIDARG;
    }
    // Check if this is one of our samples; if so, remove from outstanding tracking.
    let vtbl = std::ptr::read_unaligned(p_buffer as *const *const usize);
    if vtbl == sample_vtable() {
        let smp = p_buffer as *mut ComObj<MediaSampleInner>;
        let sid = ComObj::inner(smp).state.lock().unwrap_or_else(|e| e.into_inner()).sample_id;
        let mut pool = ComObj::inner(this).pool.lock().unwrap_or_else(|e| e.into_inner());
        pool.outstanding.retain(|&x| x != sid);
        return S_OK;
    }
    let _ = (com_call_add_ref, com_call_release);
    S_OK
}

fn mem_allocator_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            alloc_qi as *const () as usize,
            com_add_ref::<MemAllocatorInner> as *const () as usize,
            com_release::<MemAllocatorInner> as *const () as usize,
            alloc_set_properties as *const () as usize,
            alloc_get_properties as *const () as usize,
            alloc_commit as *const () as usize,
            alloc_decommit as *const () as usize,
            alloc_get_buffer as *const () as usize,
            alloc_release_buffer as *const () as usize,
        ]
    })
}

pub unsafe fn create_memory_allocator(iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    let obj = ComObj::new(
        mem_allocator_vtable(),
        MemAllocatorInner {
            pool: Arc::new(Mutex::new(AllocatorPool {
                props: AllocatorProperties::default(),
                props_set: false,
                committed: false,
                next_id: 1,
                outstanding: VecDeque::new(),
            })),
        },
    );
    let hr = alloc_qi(obj, iid, out);
    ComObj::release(obj);
    hr
}
