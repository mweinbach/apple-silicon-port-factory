//! Media Foundation helpers adapted from Wine 12.0-rc2, LGPL-2.1-or-later.
//! dlls/mf/main.c, Copyright 2015 Austin English.
//! dlls/mf/topology.c, Copyright 2017 Nikolay Sivov.

use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_slot, com_release, guid, qi_helper,
    register_vtable_once, write_null_out, ComObj, ComPtr, Guid,
};
use crate::misc::mfplat::{
    IID_IMFMediaTypeHandler, E_UNEXPECTED, MF_E_NOT_INITIALIZED, MF_E_NO_MORE_TYPES,
    MF_MEDIATYPE_EQUAL_FORMAT_TYPES, MF_MEDIATYPE_EQUAL_MAJOR_TYPES, MF_MT_MAJOR_TYPE,
};
use crate::types::{E_FAIL, E_INVALIDARG, E_POINTER, HRESULT, S_FALSE, S_OK};

const MF_E_UNEXPECTED: HRESULT = 0xC00D_36BBu32 as HRESULT;
pub(super) const MF_SD_PROTECTED: Guid = guid("00af2181-bdc2-423c-abca-f503593bc121");

// A simple handler has one mutable slot even when no type has been set.
// Pin a snapshot while calling external COM.
type CurrentType = Mutex<Option<Arc<ComPtr>>>;
type Handler = ComObj<CurrentType>;

unsafe fn current_type(this: *mut Handler) -> Option<Arc<ComPtr>> {
    Handler::inner(this)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

unsafe extern "win64" fn handler_qi(
    this: *mut Handler,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IMFMediaTypeHandler])
}

unsafe extern "win64" fn handler_supports(
    this: *mut Handler,
    candidate: *mut c_void,
    closest: *mut *mut c_void,
) -> HRESULT {
    write_null_out(closest);
    let Some(current) = current_type(this) else {
        return MF_E_UNEXPECTED;
    };
    if candidate.is_null() {
        return E_INVALIDARG;
    }
    // IMFMediaType::IsEqual reports partial matches as S_FALSE. A simple
    // handler requires only a matching major type and subtype.
    let mut flags = 0u32;
    let hr = com_call_slot(
        current.as_ptr(),
        35,
        candidate as u64,
        (&mut flags as *mut u32) as u64,
        0,
    );
    const REQUIRED: u32 = MF_MEDIATYPE_EQUAL_MAJOR_TYPES | MF_MEDIATYPE_EQUAL_FORMAT_TYPES;
    if hr < 0 {
        hr
    } else if flags & REQUIRED == REQUIRED {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn handler_count(_this: *mut Handler, count: *mut u32) -> HRESULT {
    if count.is_null() {
        return E_POINTER;
    }
    count.write_unaligned(1);
    S_OK
}

unsafe extern "win64" fn handler_by_index(
    this: *mut Handler,
    index: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if index != 0 {
        return MF_E_NO_MORE_TYPES;
    }
    handler_current(this, out)
}

unsafe extern "win64" fn handler_set(this: *mut Handler, media_type: *mut c_void) -> HRESULT {
    let next = ComPtr::retain(media_type).map(Arc::new);
    let previous = {
        let mut current = Handler::inner(this)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *current, next)
    };
    drop(previous);
    S_OK
}

unsafe extern "win64" fn handler_current(this: *mut Handler, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if let Some(current) = current_type(this) {
        com_call_add_ref(current.as_ptr());
        out.write_unaligned(current.as_ptr());
    } else {
        write_null_out(out);
    }
    S_OK
}

unsafe extern "win64" fn handler_major(this: *mut Handler, major: *mut Guid) -> HRESULT {
    let Some(current) = current_type(this) else {
        return MF_E_NOT_INITIALIZED;
    };
    if major.is_null() {
        return E_POINTER;
    }
    // IMFAttributes::GetGUID
    com_call_slot(
        current.as_ptr(),
        10,
        (&MF_MT_MAJOR_TYPE as *const Guid) as u64,
        major as u64,
        0,
    )
}

pub(super) unsafe fn create_simple_type_handler(out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    static VTABLE: OnceLock<[usize; 9]> = OnceLock::new();
    let vtbl = register_vtable_once(&VTABLE, || {
        [
            handler_qi as *const () as usize,
            com_add_ref::<CurrentType> as *const () as usize,
            com_release::<CurrentType> as *const () as usize,
            handler_supports as *const () as usize,
            handler_count as *const () as usize,
            handler_by_index as *const () as usize,
            handler_set as *const () as usize,
            handler_current as *const () as usize,
            handler_major as *const () as usize,
        ]
    });
    out.write_unaligned(Handler::new(vtbl, Mutex::new(None)).cast());
    S_OK
}

pub(super) unsafe fn require_protected_environment(pd: *mut c_void) -> HRESULT {
    // Include deselected streams. Bound the walk by the declared stream count
    // and propagate descriptor failures instead of assuming unprotected content.
    let mut count = 0u32;
    let hr = com_call_slot(pd, 33, (&mut count as *mut u32) as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    for index in 0..count {
        let mut selected = 0i32;
        let mut sd: *mut c_void = std::ptr::null_mut();
        let hr = com_call_slot(
            pd,
            34,
            index as u64,
            (&mut selected as *mut i32) as u64,
            (&mut sd as *mut *mut c_void) as u64,
        );
        if hr < 0 {
            return hr;
        }
        let Some(sd) = ComPtr::from_raw(sd) else {
            return E_UNEXPECTED;
        };
        let mut value = 0u32;
        if com_call_slot(
            sd.as_ptr(),
            7,
            (&MF_SD_PROTECTED as *const Guid) as u64,
            (&mut value as *mut u32) as u64,
            0,
        ) >= 0
            && value != 0
        {
            return S_OK;
        }
    }
    S_FALSE
}

// A sequencer offset is an opaque IUnknown carried in a VT_UNKNOWN PROPVARIANT.
#[repr(C)]
struct SegmentOffset {
    id: u32,
    offset: i64,
}

unsafe extern "win64" fn offset_qi(
    this: *mut ComObj<SegmentOffset>,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[])
}

fn offset_vtable() -> *const usize {
    static VTABLE: OnceLock<[usize; 3]> = OnceLock::new();
    register_vtable_once(&VTABLE, || {
        [
            offset_qi as *const () as usize,
            com_add_ref::<SegmentOffset> as *const () as usize,
            com_release::<SegmentOffset> as *const () as usize,
        ]
    })
}

pub(super) unsafe fn segment_offset(value: *const u8) -> Option<(u32, i64)> {
    if value.is_null() || value.cast::<u16>().read_unaligned() != 13 {
        return None;
    }
    let object = value.add(8).cast::<*const ComObj<SegmentOffset>>().read_unaligned();
    if object.is_null()
        || !crate::kernel32::memory::guest_io_accessible(
            object as usize, std::mem::size_of::<ComObj<SegmentOffset>>(), false,
        )
        || std::ptr::addr_of!((*object).vtbl).read_unaligned() != offset_vtable()
    {
        return None;
    }
    Some((
        std::ptr::addr_of!((*object).inner.id).read_unaligned(),
        std::ptr::addr_of!((*object).inner.offset).read_unaligned(),
    ))
}

pub(super) unsafe fn create_segment_offset(id: u32, offset: i64, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let object = ComObj::new(offset_vtable(), SegmentOffset { id, offset });
    out.cast::<u16>().write_unaligned(13); // VT_UNKNOWN
    out.add(8)
        .cast::<*mut c_void>()
        .write_unaligned(object.cast());
    S_OK
}
