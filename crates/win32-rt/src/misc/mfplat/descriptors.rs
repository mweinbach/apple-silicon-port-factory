//! `IMFMediaTypeHandler`, `IMFStreamDescriptor`, and `IMFPresentationDescriptor`
//! COM implementations for `mfplat.dll`.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_call_add_ref, com_call_release, com_call_slot, read_guid, register_vtable,
    warn_qi_failed_once, write_null_out, Guid, IID_IUnknown,
};
use crate::types::{
    BOOL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, FALSE, HRESULT, S_OK, TRUE,
};

use super::attributes::{fill_attr_slots, qi_attr_common, AttrHeader, AttrStore};
use super::{
    IID_IMFMediaTypeHandler, IID_IMFPresentationDescriptor, IID_IMFStreamDescriptor,
    MF_E_INVALIDMEDIATYPE, MF_E_NOT_INITIALIZED, MF_E_NO_MORE_TYPES,
    MF_MEDIATYPE_EQUAL_FORMAT_DATA, MF_MEDIATYPE_EQUAL_FORMAT_TYPES,
    MF_MEDIATYPE_EQUAL_MAJOR_TYPES,
};

// ============================================================================
// IMFMediaTypeHandler (slots 0..9)
// ============================================================================

struct MediaTypeHandlerState {
    media_types: Vec<usize>, // AddRef'd IMFMediaType*
    current_type: usize,     // AddRef'd IMFMediaType* (0 if unset)
}

#[repr(C)]
struct MediaTypeHandlerObj {
    vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<MediaTypeHandlerState>,
}

impl Drop for MediaTypeHandlerObj {
    fn drop(&mut self) {
        let st = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
        for mt in st.media_types.drain(..) {
            if mt != 0 {
                unsafe { com_call_release(mt as *mut c_void) };
            }
        }
        if st.current_type != 0 {
            let cur = st.current_type;
            st.current_type = 0;
            unsafe { com_call_release(cur as *mut c_void) };
        }
    }
}

#[inline]
unsafe fn mth_ref<'a>(this: usize) -> Option<&'a MediaTypeHandlerObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const MediaTypeHandlerObj))
    }
}

unsafe extern "win64" fn mth_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(h) = mth_ref(this) else {
        return E_INVALIDARG;
    };
    let Some(g) = read_guid(riid) else {
        return E_POINTER;
    };
    if g == IID_IUnknown || g == IID_IMFMediaTypeHandler {
        h.refs.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    warn_qi_failed_once("IMFMediaTypeHandler", &g);
    E_NOINTERFACE
}

unsafe extern "win64" fn mth_add_ref(this: usize) -> u32 {
    let Some(h) = mth_ref(this) else {
        return 0;
    };
    h.refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn mth_release(this: usize) -> u32 {
    let Some(h) = mth_ref(this) else {
        return 0;
    };
    let prev = h.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut MediaTypeHandlerObj));
        0
    } else {
        prev.saturating_sub(1)
    }
}

unsafe extern "win64" fn mth_is_media_type_supported(
    this: usize,
    p_media_type: *mut c_void,
    pp_media_type: *mut *mut c_void,
) -> HRESULT {
    if !pp_media_type.is_null() {
        write_null_out(pp_media_type);
    }
    if p_media_type.is_null() {
        return E_POINTER;
    }
    let Some(h) = mth_ref(this) else {
        return E_INVALIDARG;
    };
    let snapshot: Vec<usize> = {
        let st = h.state.lock().unwrap_or_else(|e| e.into_inner());
        for &mt in &st.media_types {
            com_call_add_ref(mt as *mut c_void);
        }
        st.media_types.clone()
    };
    const REQUIRED_EQUAL: u32 = MF_MEDIATYPE_EQUAL_MAJOR_TYPES
        | MF_MEDIATYPE_EQUAL_FORMAT_TYPES
        | MF_MEDIATYPE_EQUAL_FORMAT_DATA;
    const SUBTYPE_EQUAL: u32 = MF_MEDIATYPE_EQUAL_MAJOR_TYPES | MF_MEDIATYPE_EQUAL_FORMAT_TYPES;
    let mut supported = false;
    let mut closest: usize = 0;
    let mut closest_rank: u8 = 0;
    for &mt in &snapshot {
        let mut flags = 0u32;
        // IMFMediaType::IsEqual is vtable slot 35.
        let hr = com_call_slot(
            mt as *mut c_void,
            35,
            p_media_type as u64,
            (&mut flags as *mut u32) as u64,
            0,
        );
        if hr == S_OK || (flags & REQUIRED_EQUAL) == REQUIRED_EQUAL {
            supported = true;
            break;
        }
        let rank = if (flags & SUBTYPE_EQUAL) == SUBTYPE_EQUAL {
            2
        } else if (flags & MF_MEDIATYPE_EQUAL_MAJOR_TYPES) != 0 {
            1
        } else {
            0
        };
        if rank > closest_rank {
            closest = mt;
            closest_rank = rank;
        }
    }
    if !supported && closest != 0 && !pp_media_type.is_null() {
        com_call_add_ref(closest as *mut c_void);
        std::ptr::write_unaligned(pp_media_type, closest as *mut c_void);
    }
    for mt in snapshot {
        com_call_release(mt as *mut c_void);
    }
    if supported {
        S_OK
    } else {
        MF_E_INVALIDMEDIATYPE
    }
}

unsafe extern "win64" fn mth_get_media_type_count(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(h) = mth_ref(this) else {
        return E_INVALIDARG;
    };
    let count = h.state.lock().unwrap_or_else(|e| e.into_inner()).media_types.len() as u32;
    std::ptr::write_unaligned(out, count);
    S_OK
}

unsafe extern "win64" fn mth_get_media_type_by_index(
    this: usize,
    idx: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(h) = mth_ref(this) else {
        return E_INVALIDARG;
    };
    let mt = {
        let st = h.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(p) = st.media_types.get(idx as usize).copied() else {
            return MF_E_NO_MORE_TYPES;
        };
        com_call_add_ref(p as *mut c_void);
        p
    };
    std::ptr::write_unaligned(out, mt as *mut c_void);
    S_OK
}

unsafe extern "win64" fn mth_set_current_media_type(
    this: usize,
    p_media_type: *mut c_void,
) -> HRESULT {
    if p_media_type.is_null() {
        return E_POINTER;
    }
    let Some(h) = mth_ref(this) else {
        return E_INVALIDARG;
    };
    let check_hr = mth_is_media_type_supported(this, p_media_type, std::ptr::null_mut());
    if check_hr < 0 {
        return check_hr;
    }
    com_call_add_ref(p_media_type);
    let old = {
        let mut st = h.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.current_type, p_media_type as usize)
    };
    if old != 0 {
        com_call_release(old as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn mth_get_current_media_type(
    this: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(h) = mth_ref(this) else {
        return E_INVALIDARG;
    };
    let cur = {
        let st = h.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.current_type == 0 {
            return MF_E_NOT_INITIALIZED;
        }
        // Retain the returned media type while still holding `h.state` so a racing
        // SetCurrentMediaType cannot replace and drop the last reference before AddRef.
        com_call_add_ref(st.current_type as *mut c_void);
        st.current_type
    };
    std::ptr::write_unaligned(out, cur as *mut c_void);
    S_OK
}

unsafe extern "win64" fn mth_get_major_type(this: usize, out: *mut Guid) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(h) = mth_ref(this) else {
        return E_INVALIDARG;
    };
    let target = {
        let st = h.state.lock().unwrap_or_else(|e| e.into_inner());
        let ptr = if st.current_type != 0 {
            st.current_type
        } else {
            st.media_types.first().copied().unwrap_or(0)
        };
        if ptr != 0 {
            com_call_add_ref(ptr as *mut c_void);
        }
        ptr
    };
    if target == 0 {
        return MF_E_NOT_INITIALIZED;
    }
    // IMFMediaType::GetMajorType is vtable slot 33.
    let hr = com_call_slot(target as *mut c_void, 33, out as u64, 0, 0);
    com_call_release(target as *mut c_void);
    hr
}

fn media_type_handler_vtable() -> &'static [usize; 9] {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            mth_qi as *const () as usize,
            mth_add_ref as *const () as usize,
            mth_release as *const () as usize,
            mth_is_media_type_supported as *const () as usize,
            mth_get_media_type_count as *const () as usize,
            mth_get_media_type_by_index as *const () as usize,
            mth_set_current_media_type as *const () as usize,
            mth_get_current_media_type as *const () as usize,
            mth_get_major_type as *const () as usize,
        ])
    })
}

pub(crate) unsafe fn create_media_type_handler_with_current(
    media_types: Vec<usize>,
    current_type: usize,
) -> *mut c_void {
    let obj = Box::new(MediaTypeHandlerObj {
        vtbl: media_type_handler_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        state: Mutex::new(MediaTypeHandlerState {
            media_types,
            current_type,
        }),
    });
    Box::into_raw(obj) as *mut c_void
}

unsafe fn create_media_type_handler(media_types: Vec<usize>) -> *mut c_void {
    create_media_type_handler_with_current(media_types, 0)
}

// ============================================================================
// IMFStreamDescriptor (inherits IMFAttributes, slots 33..35)
// ============================================================================

#[repr(C)]
struct StreamDescriptorObj {
    hdr: AttrHeader,
    stream_id: u32,
    handler: usize, // AddRef'd IMFMediaTypeHandler*
}

impl Drop for StreamDescriptorObj {
    fn drop(&mut self) {
        if self.handler != 0 {
            let h = self.handler;
            self.handler = 0;
            unsafe { com_call_release(h as *mut c_void) };
        }
    }
}

#[inline]
unsafe fn sd_ref<'a>(this: usize) -> Option<&'a StreamDescriptorObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const StreamDescriptorObj))
    }
}

unsafe extern "win64" fn sd_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_attr_common(this, riid, ppv, Some(IID_IMFStreamDescriptor))
}

unsafe extern "win64" fn sd_get_stream_identifier(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(sd) = sd_ref(this) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(out, sd.stream_id);
    S_OK
}

unsafe extern "win64" fn sd_get_media_type_handler(
    this: usize,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(sd) = sd_ref(this) else {
        return E_INVALIDARG;
    };
    com_call_add_ref(sd.handler as *mut c_void);
    std::ptr::write_unaligned(out, sd.handler as *mut c_void);
    S_OK
}

pub(super) fn stream_desc_vtable() -> &'static [usize; 35] {
    static VTBL: OnceLock<[usize; 35]> = OnceLock::new();
    VTBL.get_or_init(|| {
        let base = fill_attr_slots::<StreamDescriptorObj>(sd_qi as *const () as usize);
        let mut full = [0usize; 35];
        full[..33].copy_from_slice(&base);
        full[33] = sd_get_stream_identifier as *const () as usize;
        full[34] = sd_get_media_type_handler as *const () as usize;
        register_vtable(full)
    })
}

pub(super) unsafe fn create_stream_descriptor(
    dw_stream_identifier: u32,
    c_media_types: u32,
    ap_media_types: *const *mut c_void,
    pp_descriptor: *mut *mut c_void,
) -> HRESULT {
    if pp_descriptor.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_descriptor);
    if c_media_types == 0 || ap_media_types.is_null() {
        return E_INVALIDARG;
    }
    let count = c_media_types as usize;
    let mut retained = Vec::with_capacity(count);
    for i in 0..count {
        let mt = std::ptr::read_unaligned(ap_media_types.add(i));
        if mt.is_null() {
            for prev in retained {
                com_call_release(prev as *mut c_void);
            }
            return E_INVALIDARG;
        }
        com_call_add_ref(mt);
        retained.push(mt as usize);
    }
    let handler = create_media_type_handler(retained);
    let obj = Box::new(StreamDescriptorObj {
        hdr: AttrHeader {
            vtbl: stream_desc_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(4),
        },
        stream_id: dw_stream_identifier,
        handler: handler as usize,
    });
    std::ptr::write_unaligned(pp_descriptor, super::attributes::publish_attribute(obj, stream_desc_vtable()));
    S_OK
}

pub(super) unsafe fn protect_stream_descriptor_media_types(
    sd: *mut c_void,
    major: &Guid,
    subtype: &Guid,
) -> HRESULT {
    use super::attributes::{media_type_vtable, pin_attribute, wrap_media_type};
    let Some(descriptor) = pin_attribute(sd, stream_desc_vtable()) else {
        return E_INVALIDARG;
    };
    let handler = (*descriptor.as_ptr().cast::<StreamDescriptorObj>()).handler;
    let Some(h) = mth_ref(handler) else { return E_INVALIDARG };
    // Pin only native media types. No foreign AddRef/Release under state.
    let mut snapshot = Vec::new();
    {
        let st = h.state.lock().unwrap_or_else(|e| e.into_inner());
        for &p in &st.media_types {
            let Some(mt) = pin_attribute(p as *mut c_void, media_type_vtable()) else {
                return E_INVALIDARG;
            };
            snapshot.push(mt);
        }
    }
    let mut replacements = Vec::with_capacity(snapshot.len());
    for mt in &snapshot {
        let mut out = std::ptr::null_mut();
        let hr = wrap_media_type(mt.as_ptr(), major, subtype, &mut out);
        if hr < 0 {
            return hr;
        }
        let Some(wrapper) = crate::com::ComPtr::from_raw(out) else { return E_POINTER };
        replacements.push(wrapper);
    }
    let old = {
        let mut st = h.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.media_types.iter().copied().eq(snapshot.iter().map(|mt| mt.as_ptr() as usize)) {
            return crate::types::E_FAIL;
        }
        let new = replacements.into_iter().map(|p| p.into_raw() as usize).collect();
        std::mem::replace(&mut st.media_types, new)
    };
    for p in old {
        com_call_release(p as *mut c_void);
    }
    S_OK
}

// ============================================================================
// IMFPresentationDescriptor (inherits IMFAttributes, slots 33..38)
// ============================================================================

#[repr(C)]
struct PresentationDescriptorObj {
    hdr: AttrHeader,
    /// `(AddRef'd IMFStreamDescriptor*, selected)`
    streams: Mutex<Vec<(usize, bool)>>,
}

impl Drop for PresentationDescriptorObj {
    fn drop(&mut self) {
        let streams = self.streams.get_mut().unwrap_or_else(|e| e.into_inner());
        for (sd, _) in streams.drain(..) {
            if sd != 0 {
                unsafe { com_call_release(sd as *mut c_void) };
            }
        }
    }
}

#[inline]
unsafe fn pd_ref<'a>(this: usize) -> Option<&'a PresentationDescriptorObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const PresentationDescriptorObj))
    }
}

unsafe extern "win64" fn pd_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_attr_common(this, riid, ppv, Some(IID_IMFPresentationDescriptor))
}

unsafe extern "win64" fn pd_get_stream_descriptor_count(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(pd) = pd_ref(this) else {
        return E_INVALIDARG;
    };
    let count = pd.streams.lock().unwrap_or_else(|e| e.into_inner()).len() as u32;
    std::ptr::write_unaligned(out, count);
    S_OK
}

unsafe extern "win64" fn pd_get_stream_descriptor_by_index(
    this: usize,
    idx: u32,
    pf_selected: *mut BOOL,
    pp_descriptor: *mut *mut c_void,
) -> HRESULT {
    if !pp_descriptor.is_null() {
        write_null_out(pp_descriptor);
    }
    if pf_selected.is_null() || pp_descriptor.is_null() {
        return E_POINTER;
    }
    let Some(pd) = pd_ref(this) else {
        return E_INVALIDARG;
    };
    let (sd, selected) = {
        let list = pd.streams.lock().unwrap_or_else(|e| e.into_inner());
        let Some(&(sd, sel)) = list.get(idx as usize) else {
            return E_INVALIDARG;
        };
        com_call_add_ref(sd as *mut c_void);
        (sd, sel)
    };
    std::ptr::write_unaligned(pf_selected, if selected { TRUE } else { FALSE });
    std::ptr::write_unaligned(pp_descriptor, sd as *mut c_void);
    S_OK
}

unsafe extern "win64" fn pd_select_stream(this: usize, idx: u32) -> HRESULT {
    let Some(pd) = pd_ref(this) else {
        return E_INVALIDARG;
    };
    let mut list = pd.streams.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = list.get_mut(idx as usize) else {
        return E_INVALIDARG;
    };
    entry.1 = true;
    S_OK
}

unsafe extern "win64" fn pd_deselect_stream(this: usize, idx: u32) -> HRESULT {
    let Some(pd) = pd_ref(this) else {
        return E_INVALIDARG;
    };
    let mut list = pd.streams.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = list.get_mut(idx as usize) else {
        return E_INVALIDARG;
    };
    entry.1 = false;
    S_OK
}

unsafe extern "win64" fn pd_clone(
    this: usize,
    pp_presentation_descriptor: *mut *mut c_void,
) -> HRESULT {
    if pp_presentation_descriptor.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_presentation_descriptor);
    let Some(pd) = pd_ref(this) else {
        return E_INVALIDARG;
    };
    let cloned_streams: Vec<(usize, bool)> = {
        let list = pd.streams.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::with_capacity(list.len());
        for &(sd, sel) in list.iter() {
            com_call_add_ref(sd as *mut c_void);
            out.push((sd, sel));
        }
        out
    };
    let obj = Box::new(PresentationDescriptorObj {
        hdr: AttrHeader {
            vtbl: pres_desc_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(4),
        },
        streams: Mutex::new(cloned_streams),
    });
    let raw = Box::into_raw(obj) as *mut c_void;
    // Copy all IMFAttributes items via IMFAttributes::CopyAllItems (slot 32).
    let hr = com_call_slot(this as *mut c_void, 32, raw as u64, 0, 0);
    if hr < 0 {
        com_call_release(raw);
        return hr;
    }
    std::ptr::write_unaligned(pp_presentation_descriptor, raw);
    S_OK
}

pub(super) fn pres_desc_vtable() -> &'static [usize; 38] {
    static VTBL: OnceLock<[usize; 38]> = OnceLock::new();
    VTBL.get_or_init(|| {
        let base = fill_attr_slots::<PresentationDescriptorObj>(pd_qi as *const () as usize);
        let mut full = [0usize; 38];
        full[..33].copy_from_slice(&base);
        full[33] = pd_get_stream_descriptor_count as *const () as usize;
        full[34] = pd_get_stream_descriptor_by_index as *const () as usize;
        full[35] = pd_select_stream as *const () as usize;
        full[36] = pd_deselect_stream as *const () as usize;
        full[37] = pd_clone as *const () as usize;
        register_vtable(full)
    })
}

pub(super) unsafe fn create_presentation_descriptor(
    c_stream_descriptors: u32,
    ap_stream_descriptors: *const *mut c_void,
    pp_presentation_descriptor: *mut *mut c_void,
) -> HRESULT {
    if pp_presentation_descriptor.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_presentation_descriptor);
    let count = c_stream_descriptors as usize;
    if count > 0 && ap_stream_descriptors.is_null() {
        return E_INVALIDARG;
    }
    let mut streams = Vec::with_capacity(count);
    for i in 0..count {
        let sd = std::ptr::read_unaligned(ap_stream_descriptors.add(i));
        if sd.is_null() {
            for (prev, _) in streams {
                com_call_release(prev as *mut c_void);
            }
            return E_INVALIDARG;
        }
        com_call_add_ref(sd);
        // Per Microsoft Learn, streams start deselected until SelectStream is called.
        streams.push((sd as usize, false));
    }
    let obj = Box::new(PresentationDescriptorObj {
        hdr: AttrHeader {
            vtbl: pres_desc_vtable().as_ptr(),
            refs: AtomicU32::new(1),
            attrs: AttrStore::new(4),
        },
        streams: Mutex::new(streams),
    });
    std::ptr::write_unaligned(pp_presentation_descriptor, Box::into_raw(obj) as *mut c_void);
    S_OK
}
