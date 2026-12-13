// Ported from Wine 11.23 dlls/quartz/{filesource,filtermapper,passthrough,videorenderer,dsoundrender}.c (LGPL-2.1-or-later)
//! DirectShow `IBaseFilter`, `IPin`, `IEnumPins`, `IEnumFilters`, `IEnumMediaTypes`,
//! `CLSID_AsyncReader` (`IFileSourceFilter` + `IAsyncReader` with real file I/O),
//! `CLSID_FilterMapper` / `CLSID_FilterMapper2`, `CLSID_SeekingPassThru`, and standard filters.

use super::abi::*;
use super::avidec::{AviConnection, AviInput, INVALID_DIRECTION, TYPE_NOT_ACCEPTED};
use super::allocator::create_memory_allocator;
use crate::com::{
    com_add_ref, com_call_add_ref, com_call_release, com_call_slot, com_release, qi_helper,
    read_guid, register_vtable, register_vtable_once, warn_qi_failed_once, write_guid,
    write_null_out, ComObj, Guid, IID_IPersist, IID_IUnknown,
};
use crate::strings::from_wide;
use crate::types::*;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

// ---------------------------------------------------------------------------
// IEnumMediaTypes
// ---------------------------------------------------------------------------

struct EnumMediaTypesInner {
    items: Vec<OwnedMediaType>,
    index: Mutex<usize>,
}

unsafe extern "win64" fn emt_qi(
    this: *mut ComObj<EnumMediaTypesInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumMediaTypes])
}

unsafe extern "win64" fn emt_next(
    this: *mut ComObj<EnumMediaTypesInner>,
    c_types: u32,
    pp_types: *mut *mut AmMediaType,
    pc_fetched: *mut u32,
) -> HRESULT {
    if pp_types.is_null() {
        return E_POINTER;
    }
    if c_types > 1 && pc_fetched.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let mut idx = inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let mut fetched = 0u32;
    while fetched < c_types && *idx < inner.items.len() {
        match inner.items[*idx].alloc_co_task() {
            Ok(p) => {
                std::ptr::write_unaligned(pp_types.add(fetched as usize), p);
                fetched += 1;
                *idx += 1;
            }
            Err(hr) => return hr,
        }
    }
    if !pc_fetched.is_null() {
        std::ptr::write_unaligned(pc_fetched, fetched);
    }
    if fetched == c_types { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn emt_skip(this: *mut ComObj<EnumMediaTypesInner>, c: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let mut idx = inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let next = idx.saturating_add(c as usize);
    if next <= inner.items.len() {
        *idx = next;
        S_OK
    } else {
        *idx = inner.items.len();
        S_FALSE
    }
}

unsafe extern "win64" fn emt_reset(this: *mut ComObj<EnumMediaTypesInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this).index.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn emt_clone(
    this: *mut ComObj<EnumMediaTypesInner>,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_enum);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let pos = *inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let cloned = ComObj::new(
        enum_media_types_vtable(),
        EnumMediaTypesInner {
            items: inner.items.clone(),
            index: Mutex::new(pos),
        },
    );
    std::ptr::write_unaligned(pp_enum, cloned as *mut c_void);
    S_OK
}

fn enum_media_types_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            emt_qi as *const () as usize,
            com_add_ref::<EnumMediaTypesInner> as *const () as usize,
            com_release::<EnumMediaTypesInner> as *const () as usize,
            emt_next as *const () as usize,
            emt_skip as *const () as usize,
            emt_reset as *const () as usize,
            emt_clone as *const () as usize,
        ]
    })
}

pub fn create_enum_media_types(items: Vec<OwnedMediaType>) -> *mut c_void {
    ComObj::new(
        enum_media_types_vtable(),
        EnumMediaTypesInner {
            items,
            index: Mutex::new(0),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// IEnumFilters (shared by FilterGraph)
// ---------------------------------------------------------------------------

struct EnumFiltersInner {
    /// AddRef'd IBaseFilter* pointers.
    filters: Vec<usize>,
    index: Mutex<usize>,
}

impl Drop for EnumFiltersInner {
    fn drop(&mut self) {
        for ptr in self.filters.drain(..) {
            if ptr != 0 {
                unsafe { com_call_release(ptr as *mut c_void) };
            }
        }
    }
}

unsafe extern "win64" fn ef_qi(
    this: *mut ComObj<EnumFiltersInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumFilters])
}

unsafe extern "win64" fn ef_next(
    this: *mut ComObj<EnumFiltersInner>,
    c_filters: u32,
    pp_filters: *mut *mut c_void,
    pc_fetched: *mut u32,
) -> HRESULT {
    if pp_filters.is_null() {
        return E_POINTER;
    }
    if c_filters > 1 && pc_fetched.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let batch: Vec<usize> = {
        let mut idx = inner.index.lock().unwrap_or_else(|e| e.into_inner());
        let avail = inner.filters.len().saturating_sub(*idx);
        let n = (c_filters as usize).min(avail);
        let slice = inner.filters[*idx..*idx + n].to_vec();
        *idx += n;
        slice
    };
    // AddRef outside the mutex!
    for (i, &ptr) in batch.iter().enumerate() {
        if ptr != 0 {
            com_call_add_ref(ptr as *mut c_void);
        }
        std::ptr::write_unaligned(pp_filters.add(i), ptr as *mut c_void);
    }
    let fetched = batch.len() as u32;
    if !pc_fetched.is_null() {
        std::ptr::write_unaligned(pc_fetched, fetched);
    }
    if fetched == c_filters { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn ef_skip(this: *mut ComObj<EnumFiltersInner>, c: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let mut idx = inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let next = idx.saturating_add(c as usize);
    if next <= inner.filters.len() {
        *idx = next;
        S_OK
    } else {
        *idx = inner.filters.len();
        S_FALSE
    }
}

unsafe extern "win64" fn ef_reset(this: *mut ComObj<EnumFiltersInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this).index.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn ef_clone(
    this: *mut ComObj<EnumFiltersInner>,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_enum);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let pos = *inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let filters = inner.filters.clone();
    for &p in &filters {
        if p != 0 {
            com_call_add_ref(p as *mut c_void);
        }
    }
    let cloned = ComObj::new(
        enum_filters_vtable(),
        EnumFiltersInner {
            filters,
            index: Mutex::new(pos),
        },
    );
    std::ptr::write_unaligned(pp_enum, cloned as *mut c_void);
    S_OK
}

fn enum_filters_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ef_qi as *const () as usize,
            com_add_ref::<EnumFiltersInner> as *const () as usize,
            com_release::<EnumFiltersInner> as *const () as usize,
            ef_next as *const () as usize,
            ef_skip as *const () as usize,
            ef_reset as *const () as usize,
            ef_clone as *const () as usize,
        ]
    })
}

/// Takes ownership of already-AddRef'd `IBaseFilter*` pointers.
pub fn create_enum_filters(filters: Vec<usize>) -> *mut c_void {
    ComObj::new(
        enum_filters_vtable(),
        EnumFiltersInner {
            filters,
            index: Mutex::new(0),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// IEnumPins
// ---------------------------------------------------------------------------

struct EnumPinsInner {
    pins: Vec<usize>, // AddRef'd IPin*
    index: Mutex<usize>,
}

impl Drop for EnumPinsInner {
    fn drop(&mut self) {
        for p in self.pins.drain(..) {
            if p != 0 {
                unsafe { com_call_release(p as *mut c_void) };
            }
        }
    }
}

unsafe extern "win64" fn ep_qi(
    this: *mut ComObj<EnumPinsInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumPins])
}

unsafe extern "win64" fn ep_next(
    this: *mut ComObj<EnumPinsInner>,
    c_pins: u32,
    pp_pins: *mut *mut c_void,
    pc_fetched: *mut u32,
) -> HRESULT {
    if pp_pins.is_null() {
        return E_POINTER;
    }
    if c_pins > 1 && pc_fetched.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let batch: Vec<usize> = {
        let mut idx = inner.index.lock().unwrap_or_else(|e| e.into_inner());
        let avail = inner.pins.len().saturating_sub(*idx);
        let n = (c_pins as usize).min(avail);
        let s = inner.pins[*idx..*idx + n].to_vec();
        *idx += n;
        s
    };
    for (i, &ptr) in batch.iter().enumerate() {
        if ptr != 0 {
            com_call_add_ref(ptr as *mut c_void);
        }
        std::ptr::write_unaligned(pp_pins.add(i), ptr as *mut c_void);
    }
    let fetched = batch.len() as u32;
    if !pc_fetched.is_null() {
        std::ptr::write_unaligned(pc_fetched, fetched);
    }
    if fetched == c_pins { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn ep_skip(this: *mut ComObj<EnumPinsInner>, c: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let mut idx = inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let next = idx.saturating_add(c as usize);
    if next <= inner.pins.len() {
        *idx = next;
        S_OK
    } else {
        *idx = inner.pins.len();
        S_FALSE
    }
}

unsafe extern "win64" fn ep_reset(this: *mut ComObj<EnumPinsInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this).index.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn ep_clone(
    this: *mut ComObj<EnumPinsInner>,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_enum);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let pos = *inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let pins = inner.pins.clone();
    for &p in &pins {
        if p != 0 {
            com_call_add_ref(p as *mut c_void);
        }
    }
    let cloned = ComObj::new(
        enum_pins_vtable(),
        EnumPinsInner {
            pins,
            index: Mutex::new(pos),
        },
    );
    std::ptr::write_unaligned(pp_enum, cloned as *mut c_void);
    S_OK
}

fn enum_pins_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ep_qi as *const () as usize,
            com_add_ref::<EnumPinsInner> as *const () as usize,
            com_release::<EnumPinsInner> as *const () as usize,
            ep_next as *const () as usize,
            ep_skip as *const () as usize,
            ep_reset as *const () as usize,
            ep_clone as *const () as usize,
        ]
    })
}

pub fn create_enum_pins(pins: Vec<usize>) -> *mut c_void {
    ComObj::new(
        enum_pins_vtable(),
        EnumPinsInner {
            pins,
            index: Mutex::new(0),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// Generic IPin (and optional IAsyncReader on AsyncReader's output pin)
// ---------------------------------------------------------------------------

struct AsyncFileData {
    host_path: Option<PathBuf>,
    win_path: String,
    media_type: OwnedMediaType,
    flushing: bool,
    pending_requests: VecDeque<(usize, usize)>, // (IMediaSample*, dwUser)
}

struct PinState {
    owner_filter: usize, // non-owning IBaseFilter* (cleared on owner drop)
    name: String,
    dir: u32,
    connected_to: usize, // AddRef'd peer IPin*
    media_type: Option<OwnedMediaType>,
    preferred_types: Vec<OwnedMediaType>,
    avi_connection: Option<AviConnection>,
    flushing: bool,
    async_file: Option<Arc<Mutex<AsyncFileData>>>,
}

impl PinState {
    fn take_avi_input(&self) -> Option<Arc<AviInput>> {
        if self.dir != PINDIR_INPUT {
            return None;
        }
        self.avi_connection.as_ref()?.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

impl Drop for PinState {
    fn drop(&mut self) {
        drop(self.take_avi_input());
        if self.connected_to != 0 {
            unsafe { com_call_release(self.connected_to as *mut c_void) };
            self.connected_to = 0;
        }
    }
}

#[repr(C)]
struct PinObj {
    vtbl_pin: *const usize,
    vtbl_async_reader: *const usize,
    refs: AtomicU32,
    state: Mutex<PinState>,
}

const PIN_OFF_ASYNC: usize = std::mem::offset_of!(PinObj, vtbl_async_reader);

#[inline]
unsafe fn pin_from_off<'a>(this: usize, off: usize) -> Option<&'a PinObj> {
    if this < off || this - off == 0 {
        None
    } else {
        Some(&*((this - off) as *const PinObj))
    }
}

unsafe fn pin_qi_inner(obj: &PinObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let base = obj as *const PinObj as usize;
    if iid == IID_IUnknown || iid == IID_IPin {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, base as *mut c_void);
        return S_OK;
    }
    if iid == IID_IAsyncReader {
        let has_async = obj.state.lock().unwrap_or_else(|e| e.into_inner()).async_file.is_some();
        if has_async {
            obj.refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, (base + PIN_OFF_ASYNC) as *mut c_void);
            return S_OK;
        }
    }
    warn_qi_failed_once("QuartzPin", &iid);
    E_NOINTERFACE
}

unsafe fn pin_release_inner(base_ptr: *mut PinObj) -> u32 {
    if base_ptr.is_null() {
        return 0;
    }
    let prev = (*base_ptr).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let peer = (*base_ptr)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .connected_to;
        (*base_ptr)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .connected_to = 0;
        if peer != 0 {
            com_call_release(peer as *mut c_void);
        }
        drop(Box::from_raw(base_ptr));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn pin_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = pin_from_off(this, 0) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    pin_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn pin_add_ref(this: usize) -> u32 {
    let Some(obj) = pin_from_off(this, 0) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn pin_release(this: usize) -> u32 {
    pin_release_inner(this as *mut PinObj)
}

unsafe extern "win64" fn pin_connect(
    this: usize,
    p_receive_pin: *mut c_void,
    pmt: *const AmMediaType,
) -> HRESULT {
    if p_receive_pin.is_null() {
        return E_POINTER;
    }
    let Some(obj) = pin_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let (avi, preferred) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.connected_to != 0 {
            return VFW_E_ALREADY_CONNECTED;
        }
        if st.avi_connection.is_some() && st.dir != PINDIR_OUTPUT {
            return INVALID_DIRECTION;
        }
        (st.avi_connection.clone(), st.preferred_types.first().cloned())
    };
    let requested = OwnedMediaType::read_from(pmt);
    if !pmt.is_null() && requested.is_none() {
        return VFW_E_INVALIDMEDIATYPE;
    }
    if let Some(connection) = avi {
        let current = connection.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(input) = current else { return VFW_E_NO_ACCEPTABLE_TYPES; };
        // Querying VCM and calling ReceiveConnection can reenter both pins.
        // Take a reference to the current codec and release all pin locks first.
        if let Some(mt) = requested.as_ref().filter(|mt| mt.majortype != Guid::ZERO
            && mt.subtype != Guid::ZERO && mt.formattype != Guid::ZERO) {
            if !input.accepts(mt) {
                return TYPE_NOT_ACCEPTED;
            }
            return connect_media_type(obj, this, p_receive_pin, mt.clone());
        }
        for mt in input.formats() {
            if let Some(hint) = &requested {
                if (hint.majortype != Guid::ZERO && hint.majortype != mt.majortype)
                    || (hint.subtype != Guid::ZERO && hint.subtype != mt.subtype)
                    || (hint.formattype != Guid::ZERO && hint.formattype != mt.formattype) {
                    continue;
                }
            }
            if input.accepts(&mt) {
                let hr = connect_media_type(obj, this, p_receive_pin, mt);
                if hr != TYPE_NOT_ACCEPTED && hr != VFW_E_NO_ACCEPTABLE_TYPES && hr != S_FALSE {
                    return hr;
                }
            }
        }
        return VFW_E_NO_ACCEPTABLE_TYPES;
    }
    connect_media_type(obj, this, p_receive_pin, requested.or(preferred).unwrap_or_default())
}

unsafe fn connect_media_type(
    obj: &PinObj,
    this: usize,
    p_receive_pin: *mut c_void,
    mt: OwnedMediaType,
) -> HRESULT {
    let mut wire = AmMediaType::default();
    if mt.write_to(&mut wire) < 0 {
        return E_OUTOFMEMORY;
    }
    // IPin::ReceiveConnection = slot 4
    let hr = com_call_slot(
        p_receive_pin,
        4,
        this as u64,
        (&wire as *const AmMediaType) as u64,
        0,
    );
    if !wire.pb_format.is_null() {
        crate::misc::ole32::CoTaskMemFree(wire.pb_format as *mut c_void);
    }
    if hr != S_OK {
        return hr;
    }
    com_call_add_ref(p_receive_pin);
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.connected_to != 0 {
        drop(st);
        com_call_release(p_receive_pin);
        return VFW_E_ALREADY_CONNECTED;
    }
    st.connected_to = p_receive_pin as usize;
    st.media_type = Some(mt);
    S_OK
}

unsafe extern "win64" fn pin_receive_connection(
    this: usize,
    p_connector: *mut c_void,
    pmt: *const AmMediaType,
) -> HRESULT {
    if p_connector.is_null() || pmt.is_null() {
        return E_POINTER;
    }
    let Some(obj) = pin_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let Some(mt) = OwnedMediaType::read_from(pmt) else {
        return VFW_E_INVALIDMEDIATYPE;
    };
    let avi = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.connected_to != 0 {
            return VFW_E_ALREADY_CONNECTED;
        }
        if st.avi_connection.is_some() && st.dir != PINDIR_INPUT {
            return INVALID_DIRECTION;
        }
        st.avi_connection.clone()
    };
    let opened = if let Some(connection) = avi {
        let Some(input) = AviInput::open(&mt) else { return TYPE_NOT_ACCEPTED; };
        Some((connection, Arc::new(input)))
    } else {
        None
    };
    com_call_add_ref(p_connector);
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.connected_to != 0 {
        drop(st);
        com_call_release(p_connector);
        return VFW_E_ALREADY_CONNECTED;
    }
    if let Some((connection, input)) = opened {
        *connection.lock().unwrap_or_else(|e| e.into_inner()) = Some(input);
    }
    st.connected_to = p_connector as usize;
    st.media_type = Some(mt);
    S_OK
}

unsafe extern "win64" fn pin_disconnect(this: usize) -> HRESULT {
    let Some(obj) = pin_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let (old, avi_input) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.media_type = None;
        (std::mem::replace(&mut st.connected_to, 0), st.take_avi_input())
    };
    drop(avi_input);
    if old != 0 {
        com_call_release(old as *mut c_void);
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn pin_connected_to(this: usize, pp_pin: *mut *mut c_void) -> HRESULT {
    if pp_pin.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_pin);
    let Some(obj) = pin_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let peer = obj.state.lock().unwrap_or_else(|e| e.into_inner()).connected_to;
    if peer == 0 {
        return VFW_E_NOT_CONNECTED;
    }
    com_call_add_ref(peer as *mut c_void);
    std::ptr::write_unaligned(pp_pin, peer as *mut c_void);
    S_OK
}

unsafe extern "win64" fn pin_connection_media_type(
    this: usize,
    pmt: *mut AmMediaType,
) -> HRESULT {
    if pmt.is_null() {
        return E_POINTER;
    }
    let Some(obj) = pin_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let mt_opt = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.connected_to == 0 {
            return VFW_E_NOT_CONNECTED;
        }
        st.media_type.clone()
    };
    match mt_opt {
        Some(mt) => mt.write_to(pmt),
        None => VFW_E_NOT_CONNECTED,
    }
}

unsafe extern "win64" fn pin_query_pin_info(this: usize, p_info: *mut PinInfo) -> HRESULT {
    if p_info.is_null() {
        return E_POINTER;
    }
    let Some(obj) = pin_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let (owner, dir, name) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (st.owner_filter, st.dir, st.name.clone())
    };
    if owner != 0 {
        com_call_add_ref(owner as *mut c_void);
    }
    let info = PinInfo {
        p_filter: owner as *mut c_void,
        dir,
        ach_name: encode_fixed_wide::<MAX_PIN_NAME>(&name),
    };
    std::ptr::write_unaligned(p_info, info);
    S_OK
}

unsafe extern "win64" fn pin_query_direction(this: usize, p_dir: *mut u32) -> HRESULT {
    if p_dir.is_null() {
        return E_POINTER;
    }
    let Some(obj) = pin_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let dir = obj.state.lock().unwrap_or_else(|e| e.into_inner()).dir;
    std::ptr::write_unaligned(p_dir, dir);
    S_OK
}

unsafe extern "win64" fn pin_query_id(this: usize, p_id: *mut *mut u16) -> HRESULT {
    if p_id.is_null() {
        return E_POINTER;
    }
    write_null_out(p_id);
    let Some(obj) = pin_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let name = obj.state.lock().unwrap_or_else(|e| e.into_inner()).name.clone();
    let ptr = alloc_cotask_wide(&name);
    if ptr.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(p_id, ptr);
    S_OK
}

unsafe extern "win64" fn pin_query_accept(this: usize, pmt: *const AmMediaType) -> HRESULT {
    if pmt.is_null() {
        return E_POINTER;
    }
    let Some(obj) = pin_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let connection = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.avi_connection.clone().filter(|_| st.dir == PINDIR_OUTPUT)
    };
    if let Some(connection) = connection {
        let current = connection.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(input) = current else { return S_FALSE; };
        let Some(mt) = OwnedMediaType::read_from(pmt) else { return S_FALSE; };
        if !input.accepts(&mt) {
            return S_FALSE;
        }
    }
    S_OK
}

unsafe extern "win64" fn pin_enum_media_types(
    this: usize,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_enum);
    let Some(obj) = pin_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let (connection, mut items) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (st.avi_connection.clone().filter(|_| st.dir == PINDIR_OUTPUT), st.preferred_types.clone())
    };
    if let Some(connection) = connection {
        let current = connection.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(input) = current {
            items = input.formats();
        }
    }
    std::ptr::write_unaligned(pp_enum, create_enum_media_types(items));
    S_OK
}

unsafe extern "win64" fn pin_query_internal_connections(
    this: usize,
    _ap_pin: *mut *mut c_void,
    _n_pin: *mut u32,
) -> HRESULT {
    if this == 0 {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn pin_end_of_stream(this: usize) -> HRESULT {
    if this == 0 {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn pin_begin_flush(this: usize) -> HRESULT {
    let Some(obj) = pin_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).flushing = true;
    S_OK
}

unsafe extern "win64" fn pin_end_flush(this: usize) -> HRESULT {
    let Some(obj) = pin_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).flushing = false;
    S_OK
}

unsafe extern "win64" fn pin_new_segment_impl(
    this: usize,
    _t_start: i64,
    _t_stop: i64,
    _d_rate: f64,
) -> HRESULT {
    if this == 0 {
        return E_INVALIDARG;
    }
    S_OK
}
crate::win64_bridge!(fn pin_new_segment_impl(usize, i64, i64, f64) -> HRESULT);

// --- IAsyncReader (secondary interface on AsyncReader's output pin) ---

unsafe extern "win64" fn async_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = pin_from_off(this, PIN_OFF_ASYNC) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    pin_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn async_add_ref(this: usize) -> u32 {
    let Some(obj) = pin_from_off(this, PIN_OFF_ASYNC) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn async_release(this: usize) -> u32 {
    if this < PIN_OFF_ASYNC {
        return 0;
    }
    pin_release_inner((this - PIN_OFF_ASYNC) as *mut PinObj)
}

unsafe extern "win64" fn async_request_allocator(
    this: usize,
    p_preferred: *mut c_void,
    p_props: *const AllocatorProperties,
    pp_actual: *mut *mut c_void,
) -> HRESULT {
    if pp_actual.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_actual);
    let Some(_) = pin_from_off(this, PIN_OFF_ASYNC) else {
        return E_INVALIDARG;
    };
    let mut req = if p_props.is_null() {
        AllocatorProperties {
            c_buffers: 4,
            cb_buffer: 65_536,
            cb_align: 1,
            cb_prefix: 0,
        }
    } else {
        std::ptr::read_unaligned(p_props)
    };
    if req.c_buffers <= 0 {
        req.c_buffers = 4;
    }
    if req.cb_buffer <= 0 {
        req.cb_buffer = 65_536;
    }
    if req.cb_align <= 0 {
        req.cb_align = 1;
    }
    let mut actual_props = AllocatorProperties::default();
    if !p_preferred.is_null() {
        // IMemAllocator::SetProperties = slot 3
        let hr = com_call_slot(
            p_preferred,
            3,
            (&req as *const AllocatorProperties) as u64,
            (&mut actual_props as *mut AllocatorProperties) as u64,
            0,
        );
        if hr >= 0 {
            com_call_add_ref(p_preferred);
            std::ptr::write_unaligned(pp_actual, p_preferred);
            return S_OK;
        }
    }
    let mut alloc: *mut c_void = std::ptr::null_mut();
    let hr = create_memory_allocator(&IID_IMemAllocator, &mut alloc);
    if hr < 0 {
        return hr;
    }
    let set_hr = com_call_slot(
        alloc,
        3,
        (&req as *const AllocatorProperties) as u64,
        (&mut actual_props as *mut AllocatorProperties) as u64,
        0,
    );
    if set_hr < 0 {
        com_call_release(alloc);
        return set_hr;
    }
    std::ptr::write_unaligned(pp_actual, alloc);
    S_OK
}

unsafe fn async_read_into_buffer(
    host_path: &PathBuf,
    pos: i64,
    len: i32,
    dst: *mut u8,
) -> Result<usize, HRESULT> {
    if pos < 0 || len < 0 {
        return Err(E_INVALIDARG);
    }
    if len == 0 {
        return Ok(0);
    }
    let mut f = std::fs::File::open(host_path).map_err(|_| E_FAIL)?;
    let total = f.metadata().map(|m| m.len()).unwrap_or(0);
    if (pos as u64) >= total {
        return Ok(0);
    }
    f.seek(SeekFrom::Start(pos as u64)).map_err(|_| E_FAIL)?;
    let to_read = (len as usize).min((total - pos as u64) as usize);
    let mut tmp = vec![0u8; to_read];
    let mut got = 0usize;
    while got < to_read {
        match f.read(&mut tmp[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(_) => return Err(E_FAIL),
        }
    }
    if got > 0 {
        std::ptr::copy_nonoverlapping(tmp.as_ptr(), dst, got);
    }
    Ok(got)
}

unsafe extern "win64" fn async_request(
    this: usize,
    p_sample: *mut c_void,
    dw_user: usize,
) -> HRESULT {
    if p_sample.is_null() {
        return E_POINTER;
    }
    let Some(obj) = pin_from_off(this, PIN_OFF_ASYNC) else {
        return E_INVALIDARG;
    };
    let file_arc = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.async_file.clone()
    };
    let Some(file_arc) = file_arc else {
        return VFW_E_NOT_CONNECTED;
    };
    {
        let f = file_arc.lock().unwrap_or_else(|e| e.into_inner());
        if f.flushing {
            return VFW_E_WRONG_STATE;
        }
    }
    let hr = async_sync_read_aligned(this, p_sample);
    if hr < 0 {
        return hr;
    }
    com_call_add_ref(p_sample);
    let mut f = file_arc.lock().unwrap_or_else(|e| e.into_inner());
    f.pending_requests.push_back((p_sample as usize, dw_user));
    S_OK
}

unsafe extern "win64" fn async_wait_for_next(
    this: usize,
    _dw_timeout: u32,
    pp_sample: *mut *mut c_void,
    pdw_user: *mut usize,
) -> HRESULT {
    if pp_sample.is_null() || pdw_user.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_sample);
    std::ptr::write_unaligned(pdw_user, 0);
    let Some(obj) = pin_from_off(this, PIN_OFF_ASYNC) else {
        return E_INVALIDARG;
    };
    let file_arc = obj.state.lock().unwrap_or_else(|e| e.into_inner()).async_file.clone();
    let Some(file_arc) = file_arc else {
        return VFW_E_WRONG_STATE;
    };
    let item = file_arc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pending_requests
        .pop_front();
    match item {
        Some((sample, user)) => {
            std::ptr::write_unaligned(pp_sample, sample as *mut c_void);
            std::ptr::write_unaligned(pdw_user, user);
            S_OK
        }
        None => VFW_E_TIMEOUT,
    }
}

unsafe extern "win64" fn async_sync_read_aligned(
    this: usize,
    p_sample: *mut c_void,
) -> HRESULT {
    if p_sample.is_null() {
        return E_POINTER;
    }
    let Some(obj) = pin_from_off(this, PIN_OFF_ASYNC) else {
        return E_INVALIDARG;
    };
    let host_path = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ref fa) = st.async_file else {
            return E_FAIL;
        };
        let p = fa.lock().unwrap_or_else(|e| e.into_inner()).host_path.clone();
        p
    };
    let Some(host_path) = host_path else {
        return VFW_E_NOT_FOUND;
    };
    let mut start_units: i64 = 0;
    let mut stop_units: i64 = 0;
    // IMediaSample::GetTime = slot 5
    let hr = com_call_slot(
        p_sample,
        5,
        (&mut start_units as *mut i64) as u64,
        (&mut stop_units as *mut i64) as u64,
        0,
    );
    if hr < 0 {
        return hr;
    }
    // DirectShow IAsyncReader timestamps are byte offsets * 10_000_000 (UNITS).
    let start_byte = start_units / 10_000_000;
    let stop_byte = stop_units / 10_000_000;
    let req_len = (stop_byte - start_byte).max(0) as i32;
    let mut buf_ptr: *mut u8 = std::ptr::null_mut();
    // IMediaSample::GetPointer = slot 3
    let hr = com_call_slot(p_sample, 3, (&mut buf_ptr as *mut *mut u8) as u64, 0, 0);
    if hr < 0 || buf_ptr.is_null() {
        return E_FAIL;
    }
    match async_read_into_buffer(&host_path, start_byte, req_len, buf_ptr) {
        Ok(got) => {
            // IMediaSample::SetActualDataLength = slot 12
            let _ = com_call_slot(p_sample, 12, got as u64, 0, 0);
            if got < req_len as usize {
                S_FALSE
            } else {
                S_OK
            }
        }
        Err(e) => e,
    }
}

unsafe extern "win64" fn async_sync_read(
    this: usize,
    ll_position: i64,
    l_length: i32,
    p_buffer: *mut u8,
) -> HRESULT {
    if p_buffer.is_null() {
        return E_POINTER;
    }
    let Some(obj) = pin_from_off(this, PIN_OFF_ASYNC) else {
        return E_INVALIDARG;
    };
    let host_path = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ref fa) = st.async_file else {
            return E_FAIL;
        };
        let p = fa.lock().unwrap_or_else(|e| e.into_inner()).host_path.clone();
        p
    };
    let Some(host_path) = host_path else {
        return VFW_E_NOT_FOUND;
    };
    match async_read_into_buffer(&host_path, ll_position, l_length, p_buffer) {
        Ok(got) => {
            if got < l_length.max(0) as usize {
                S_FALSE
            } else {
                S_OK
            }
        }
        Err(e) => e,
    }
}

unsafe extern "win64" fn async_length(
    this: usize,
    p_total: *mut i64,
    p_available: *mut i64,
) -> HRESULT {
    if p_total.is_null() || p_available.is_null() {
        return E_POINTER;
    }
    let Some(obj) = pin_from_off(this, PIN_OFF_ASYNC) else {
        return E_INVALIDARG;
    };
    let host_path = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ref fa) = st.async_file else {
            return E_FAIL;
        };
        let p = fa.lock().unwrap_or_else(|e| e.into_inner()).host_path.clone();
        p
    };
    let Some(host_path) = host_path else {
        std::ptr::write_unaligned(p_total, 0);
        std::ptr::write_unaligned(p_available, 0);
        return VFW_E_NOT_FOUND;
    };
    let len = std::fs::metadata(&host_path).map(|m| m.len() as i64).unwrap_or(0);
    std::ptr::write_unaligned(p_total, len);
    std::ptr::write_unaligned(p_available, len);
    S_OK
}

unsafe extern "win64" fn async_begin_flush(this: usize) -> HRESULT {
    let Some(obj) = pin_from_off(this, PIN_OFF_ASYNC) else {
        return E_INVALIDARG;
    };
    let file_arc = obj.state.lock().unwrap_or_else(|e| e.into_inner()).async_file.clone();
    if let Some(fa) = file_arc {
        let drained: Vec<usize> = {
            let mut g = fa.lock().unwrap_or_else(|e| e.into_inner());
            g.flushing = true;
            g.pending_requests.drain(..).map(|(s, _)| s).collect()
        };
        for s in drained {
            if s != 0 {
                com_call_release(s as *mut c_void);
            }
        }
    }
    S_OK
}

unsafe extern "win64" fn async_end_flush(this: usize) -> HRESULT {
    let Some(obj) = pin_from_off(this, PIN_OFF_ASYNC) else {
        return E_INVALIDARG;
    };
    let file_arc = obj.state.lock().unwrap_or_else(|e| e.into_inner()).async_file.clone();
    if let Some(fa) = file_arc {
        fa.lock().unwrap_or_else(|e| e.into_inner()).flushing = false;
    }
    S_OK
}

fn pin_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pin_qi as *const () as usize,
            pin_add_ref as *const () as usize,
            pin_release as *const () as usize,
            pin_connect as *const () as usize,
            pin_receive_connection as *const () as usize,
            pin_disconnect as *const () as usize,
            pin_connected_to as *const () as usize,
            pin_connection_media_type as *const () as usize,
            pin_query_pin_info as *const () as usize,
            pin_query_direction as *const () as usize,
            pin_query_id as *const () as usize,
            pin_query_accept as *const () as usize,
            pin_enum_media_types as *const () as usize,
            pin_query_internal_connections as *const () as usize,
            pin_end_of_stream as *const () as usize,
            pin_begin_flush as *const () as usize,
            pin_end_flush as *const () as usize,
            crate::bridge_entry!(pin_new_segment_impl) as usize,
        ]
    })
}

fn async_reader_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            async_qi as *const () as usize,
            async_add_ref as *const () as usize,
            async_release as *const () as usize,
            async_request_allocator as *const () as usize,
            async_request as *const () as usize,
            async_wait_for_next as *const () as usize,
            async_sync_read_aligned as *const () as usize,
            async_sync_read as *const () as usize,
            async_length as *const () as usize,
            async_begin_flush as *const () as usize,
            async_end_flush as *const () as usize,
        ]
    })
}

pub fn create_pin(
    owner_filter: usize,
    name: &str,
    dir: u32,
    preferred_types: Vec<OwnedMediaType>,
) -> *mut c_void {
    Box::into_raw(Box::new(PinObj {
        vtbl_pin: pin_vtable(),
        vtbl_async_reader: async_reader_vtable(),
        refs: AtomicU32::new(1),
        state: Mutex::new(PinState {
            owner_filter,
            name: name.to_string(),
            dir,
            connected_to: 0,
            media_type: None,
            preferred_types,
            avi_connection: None,
            flushing: false,
            async_file: None,
        }),
    })) as *mut c_void
}

/// Clear the non-owning `owner_filter` back-pointer on a `PinObj` before its
/// owning filter is freed, preventing use-after-free in `IPin::QueryPinInfo`.
pub(crate) unsafe fn detach_pin_owner(pin: usize) {
    if pin != 0 {
        let vtbl = std::ptr::read_unaligned(pin as *const *const usize);
        if vtbl == pin_vtable() {
            let pin_obj = &*(pin as *const PinObj);
            pin_obj.state.lock().unwrap_or_else(|e| e.into_inner()).owner_filter = 0;
        }
    }
}

// ---------------------------------------------------------------------------
// Generic DirectShow BaseFilter + AsyncReader (IFileSourceFilter)
// ---------------------------------------------------------------------------

struct FilterStateData {
    clsid: Guid,
    name: String,
    vendor: String,
    state: i32,
    graph: usize, // non-owning IFilterGraph* per DirectShow COM rules
    clock: usize, // AddRef'd IReferenceClock*
    pins: Vec<(String, usize)>, // AddRef'd IPin*
    async_file: Option<Arc<Mutex<AsyncFileData>>>,
}

#[repr(C)]
struct BaseFilterObj {
    vtbl_filter: *const usize,
    vtbl_file_source: *const usize,
    vtbl_misc_flags: *const usize,
    refs: AtomicU32,
    misc_flags: u32,
    state: Mutex<FilterStateData>,
}

const FLT_OFF_FILE_SRC: usize = std::mem::offset_of!(BaseFilterObj, vtbl_file_source);
const FLT_OFF_MISC: usize = std::mem::offset_of!(BaseFilterObj, vtbl_misc_flags);

#[inline]
unsafe fn filter_from_off<'a>(this: usize, off: usize) -> Option<&'a BaseFilterObj> {
    if this < off || this - off == 0 {
        None
    } else {
        Some(&*((this - off) as *const BaseFilterObj))
    }
}

unsafe fn filter_qi_inner(obj: &BaseFilterObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let base = obj as *const BaseFilterObj as usize;
    if iid == IID_IUnknown || iid == IID_IPersist || iid == IID_IMediaFilter || iid == IID_IBaseFilter
    {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, base as *mut c_void);
        return S_OK;
    }
    if iid == IID_IFileSourceFilter {
        let has_fs = obj.state.lock().unwrap_or_else(|e| e.into_inner()).async_file.is_some();
        if has_fs {
            obj.refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, (base + FLT_OFF_FILE_SRC) as *mut c_void);
            return S_OK;
        }
    }
    if iid == IID_IAMFilterMiscFlags && obj.misc_flags != 0 {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + FLT_OFF_MISC) as *mut c_void);
        return S_OK;
    }
    warn_qi_failed_once("QuartzBaseFilter", &iid);
    E_NOINTERFACE
}

unsafe fn filter_release_inner(base_ptr: *mut BaseFilterObj) -> u32 {
    if base_ptr.is_null() {
        return 0;
    }
    let prev = (*base_ptr).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let (clock, pins) = {
            let mut st = (*base_ptr).state.lock().unwrap_or_else(|e| e.into_inner());
            let c = std::mem::replace(&mut st.clock, 0);
            let p: Vec<usize> = st.pins.drain(..).map(|(_, ptr)| ptr).collect();
            (c, p)
        };
        if clock != 0 {
            com_call_release(clock as *mut c_void);
        }
        for p in pins {
            if p != 0 {
                detach_pin_owner(p);
                com_call_release(p as *mut c_void);
            }
        }
        drop(Box::from_raw(base_ptr));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn flt_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = filter_from_off(this, 0) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    filter_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn flt_add_ref(this: usize) -> u32 {
    let Some(obj) = filter_from_off(this, 0) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn flt_release(this: usize) -> u32 {
    filter_release_inner(this as *mut BaseFilterObj)
}

unsafe extern "win64" fn flt_get_class_id(this: usize, p_clsid: *mut Guid) -> HRESULT {
    if p_clsid.is_null() {
        return E_POINTER;
    }
    let Some(obj) = filter_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let clsid = obj.state.lock().unwrap_or_else(|e| e.into_inner()).clsid;
    write_guid(p_clsid, clsid);
    S_OK
}

unsafe extern "win64" fn flt_stop(this: usize) -> HRESULT {
    let Some(obj) = filter_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).state = STATE_STOPPED;
    S_OK
}

unsafe extern "win64" fn flt_pause(this: usize) -> HRESULT {
    let Some(obj) = filter_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).state = STATE_PAUSED;
    S_OK
}

unsafe extern "win64" fn flt_run(this: usize, _t_start: i64) -> HRESULT {
    let Some(obj) = filter_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).state = STATE_RUNNING;
    S_OK
}

unsafe extern "win64" fn flt_get_state(
    this: usize,
    _ms_timeout: u32,
    p_state: *mut i32,
) -> HRESULT {
    if p_state.is_null() {
        return E_POINTER;
    }
    let Some(obj) = filter_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner()).state;
    std::ptr::write_unaligned(p_state, st);
    S_OK
}

unsafe extern "win64" fn flt_set_sync_source(this: usize, p_clock: *mut c_void) -> HRESULT {
    let Some(obj) = filter_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    if !p_clock.is_null() {
        com_call_add_ref(p_clock);
    }
    let old = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.clock, p_clock as usize)
    };
    if old != 0 {
        com_call_release(old as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn flt_get_sync_source(
    this: usize,
    pp_clock: *mut *mut c_void,
) -> HRESULT {
    if pp_clock.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_clock);
    let Some(obj) = filter_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let clk = obj.state.lock().unwrap_or_else(|e| e.into_inner()).clock;
    if clk != 0 {
        com_call_add_ref(clk as *mut c_void);
        std::ptr::write_unaligned(pp_clock, clk as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn flt_enum_pins(this: usize, pp_enum: *mut *mut c_void) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_enum);
    let Some(obj) = filter_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let pins: Vec<usize> = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pins
        .iter()
        .map(|(_, p)| *p)
        .collect();
    for &p in &pins {
        if p != 0 {
            com_call_add_ref(p as *mut c_void);
        }
    }
    std::ptr::write_unaligned(pp_enum, create_enum_pins(pins));
    S_OK
}

unsafe extern "win64" fn flt_find_pin(
    this: usize,
    id: LPCWSTR,
    pp_pin: *mut *mut c_void,
) -> HRESULT {
    if pp_pin.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_pin);
    if id.is_null() {
        return E_POINTER;
    }
    let Some(obj) = filter_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let want = from_wide(id);
    let found = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.pins
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(&want))
            .map(|(_, p)| *p)
    };
    if let Some(p) = found {
        com_call_add_ref(p as *mut c_void);
        std::ptr::write_unaligned(pp_pin, p as *mut c_void);
        S_OK
    } else {
        VFW_E_NOT_FOUND
    }
}

unsafe extern "win64" fn flt_query_filter_info(this: usize, p_info: *mut FilterInfo) -> HRESULT {
    if p_info.is_null() {
        return E_POINTER;
    }
    let Some(obj) = filter_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let (name, graph) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (st.name.clone(), st.graph)
    };
    if graph != 0 {
        com_call_add_ref(graph as *mut c_void);
    }
    let info = FilterInfo {
        ach_name: encode_fixed_wide::<MAX_FILTER_NAME>(&name),
        p_graph: graph as *mut c_void,
    };
    std::ptr::write_unaligned(p_info, info);
    S_OK
}

unsafe extern "win64" fn flt_join_filter_graph(
    this: usize,
    p_graph: *mut c_void,
    p_name: LPCWSTR,
) -> HRESULT {
    let Some(obj) = filter_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.graph = p_graph as usize;
    st.name = if p_name.is_null() {
        String::new()
    } else {
        from_wide(p_name)
    };
    S_OK
}

unsafe extern "win64" fn flt_query_vendor_info(
    this: usize,
    p_vendor_info: *mut *mut u16,
) -> HRESULT {
    if p_vendor_info.is_null() {
        return E_POINTER;
    }
    write_null_out(p_vendor_info);
    let Some(obj) = filter_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let vendor = obj.state.lock().unwrap_or_else(|e| e.into_inner()).vendor.clone();
    let ptr = alloc_cotask_wide(&vendor);
    if ptr.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(p_vendor_info, ptr);
    S_OK
}

// --- IFileSourceFilter (on AsyncReader) ---

unsafe extern "win64" fn fs_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = filter_from_off(this, FLT_OFF_FILE_SRC) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    filter_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn fs_add_ref(this: usize) -> u32 {
    let Some(obj) = filter_from_off(this, FLT_OFF_FILE_SRC) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn fs_release(this: usize) -> u32 {
    if this < FLT_OFF_FILE_SRC {
        return 0;
    }
    filter_release_inner((this - FLT_OFF_FILE_SRC) as *mut BaseFilterObj)
}

unsafe extern "win64" fn fs_load(
    this: usize,
    psz_file_name: LPCWSTR,
    pmt: *const AmMediaType,
) -> HRESULT {
    if psz_file_name.is_null() {
        return E_POINTER;
    }
    let Some(obj) = filter_from_off(this, FLT_OFF_FILE_SRC) else {
        return E_INVALIDARG;
    };
    let win_path = from_wide(psz_file_name);
    if win_path.is_empty() {
        return E_INVALIDARG;
    }
    let Some(host_path) = crate::path::to_host(&win_path) else {
        return VFW_E_NOT_FOUND;
    };
    if !host_path.is_file() {
        return VFW_E_NOT_FOUND;
    }
    let supplied = OwnedMediaType::read_from(pmt);
    if !pmt.is_null() && supplied.is_none() {
        return VFW_E_INVALIDMEDIATYPE;
    }
    let mut mt = supplied.unwrap_or_else(|| OwnedMediaType {
        majortype: MEDIATYPE_Stream,
        subtype: Guid::ZERO,
        b_fixed_size_samples: TRUE,
        b_temporal_compression: FALSE,
        l_sample_size: 1,
        formattype: Guid::ZERO,
        format: Vec::new(),
    });
    if mt.subtype == Guid::ZERO {
        if let Some(probe) = probe_media_file(&host_path) {
            if probe.is_avi {
                mt.subtype = MEDIASUBTYPE_Avi;
            } else if probe.is_wave {
                mt.subtype = MEDIASUBTYPE_WAVE;
            }
        }
    }
    let file_arc = obj.state.lock().unwrap_or_else(|e| e.into_inner()).async_file.clone();
    if let Some(fa) = file_arc {
        let mut g = fa.lock().unwrap_or_else(|e| e.into_inner());
        g.host_path = Some(host_path);
        g.win_path = win_path;
        g.media_type = mt.clone();
    }
    // Update output pin's preferred media type.
    let pins: Vec<usize> = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pins
        .iter()
        .map(|(_, p)| *p)
        .collect();
    if let Some(&pin_ptr) = pins.first() {
        let vtbl = std::ptr::read_unaligned(pin_ptr as *const *const usize);
        if vtbl == pin_vtable() {
            let pin = &*(pin_ptr as *const PinObj);
            pin.state.lock().unwrap_or_else(|e| e.into_inner()).preferred_types = vec![mt];
        }
    }
    S_OK
}

unsafe extern "win64" fn fs_get_cur_file(
    this: usize,
    ppsz_file_name: *mut *mut u16,
    pmt: *mut AmMediaType,
) -> HRESULT {
    if ppsz_file_name.is_null() {
        return E_POINTER;
    }
    write_null_out(ppsz_file_name);
    let Some(obj) = filter_from_off(this, FLT_OFF_FILE_SRC) else {
        return E_INVALIDARG;
    };
    let file_arc = obj.state.lock().unwrap_or_else(|e| e.into_inner()).async_file.clone();
    let Some(fa) = file_arc else {
        return E_FAIL;
    };
    let (win_path, mt) = {
        let g = fa.lock().unwrap_or_else(|e| e.into_inner());
        if g.host_path.is_none() {
            return S_OK;
        }
        (g.win_path.clone(), g.media_type.clone())
    };
    let ptr = alloc_cotask_wide(&win_path);
    if ptr.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(ppsz_file_name, ptr);
    if !pmt.is_null() {
        let hr = mt.write_to(pmt);
        if hr < 0 {
            return hr;
        }
    }
    S_OK
}

// --- IAMFilterMiscFlags ---

unsafe extern "win64" fn misc_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = filter_from_off(this, FLT_OFF_MISC) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    filter_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn misc_add_ref(this: usize) -> u32 {
    let Some(obj) = filter_from_off(this, FLT_OFF_MISC) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn misc_release(this: usize) -> u32 {
    if this < FLT_OFF_MISC {
        return 0;
    }
    filter_release_inner((this - FLT_OFF_MISC) as *mut BaseFilterObj)
}

unsafe extern "win64" fn misc_get_flags(this: usize) -> u32 {
    let Some(obj) = filter_from_off(this, FLT_OFF_MISC) else {
        return 0;
    };
    obj.misc_flags
}

fn base_filter_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            flt_qi as *const () as usize,
            flt_add_ref as *const () as usize,
            flt_release as *const () as usize,
            flt_get_class_id as *const () as usize,
            flt_stop as *const () as usize,
            flt_pause as *const () as usize,
            flt_run as *const () as usize,
            flt_get_state as *const () as usize,
            flt_set_sync_source as *const () as usize,
            flt_get_sync_source as *const () as usize,
            flt_enum_pins as *const () as usize,
            flt_find_pin as *const () as usize,
            flt_query_filter_info as *const () as usize,
            flt_join_filter_graph as *const () as usize,
            flt_query_vendor_info as *const () as usize,
        ]
    })
}

fn file_source_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            fs_qi as *const () as usize,
            fs_add_ref as *const () as usize,
            fs_release as *const () as usize,
            fs_load as *const () as usize,
            fs_get_cur_file as *const () as usize,
        ]
    })
}

fn misc_flags_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            misc_qi as *const () as usize,
            misc_add_ref as *const () as usize,
            misc_release as *const () as usize,
            misc_get_flags as *const () as usize,
        ]
    })
}

pub unsafe fn create_async_reader(iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    let file_arc = Arc::new(Mutex::new(AsyncFileData {
        host_path: None,
        win_path: String::new(),
        media_type: OwnedMediaType {
            majortype: MEDIATYPE_Stream,
            subtype: Guid::ZERO,
            b_fixed_size_samples: TRUE,
            b_temporal_compression: FALSE,
            l_sample_size: 1,
            formattype: Guid::ZERO,
            format: Vec::new(),
        },
        flushing: false,
        pending_requests: VecDeque::new(),
    }));
    let obj = Box::into_raw(Box::new(BaseFilterObj {
        vtbl_filter: base_filter_vtable(),
        vtbl_file_source: file_source_vtable(),
        vtbl_misc_flags: misc_flags_vtable(),
        refs: AtomicU32::new(1),
        misc_flags: 0x0000_0002, // AM_FILTER_MISC_FLAGS_IS_SOURCE
        state: Mutex::new(FilterStateData {
            clsid: CLSID_AsyncReader,
            name: String::from("File Source (Async.)"),
            vendor: String::from("Microsoft Corporation"),
            state: STATE_STOPPED,
            graph: 0,
            clock: 0,
            pins: Vec::new(),
            async_file: Some(Arc::clone(&file_arc)),
        }),
    }));
    let pin = Box::into_raw(Box::new(PinObj {
        vtbl_pin: pin_vtable(),
        vtbl_async_reader: async_reader_vtable(),
        refs: AtomicU32::new(1),
        state: Mutex::new(PinState {
            owner_filter: obj as usize,
            name: String::from("Output"),
            dir: PINDIR_OUTPUT,
            connected_to: 0,
            media_type: None,
            preferred_types: vec![OwnedMediaType {
                majortype: MEDIATYPE_Stream,
                ..Default::default()
            }],
            avi_connection: None,
            flushing: false,
            async_file: Some(file_arc),
        }),
    })) as usize;
    (*obj)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pins
        .push((String::from("Output"), pin));

    let hr = filter_qi_inner(&*obj, iid, out);
    filter_release_inner(obj);
    hr
}

pub unsafe fn create_standard_filter(
    clsid: Guid,
    name: &str,
    pin_specs: &[(&str, u32)],
    misc_flags: u32,
    iid: &Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let obj = Box::into_raw(Box::new(BaseFilterObj {
        vtbl_filter: base_filter_vtable(),
        vtbl_file_source: file_source_vtable(),
        vtbl_misc_flags: misc_flags_vtable(),
        refs: AtomicU32::new(1),
        misc_flags,
        state: Mutex::new(FilterStateData {
            clsid,
            name: name.to_string(),
            vendor: String::from("Microsoft Corporation"),
            state: STATE_STOPPED,
            graph: 0,
            clock: 0,
            pins: Vec::new(),
            async_file: None,
        }),
    }));
    {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        let avi_connection = (clsid == CLSID_AVIDec).then(AviConnection::default);
        for &(pname, pdir) in pin_specs {
            let pin = create_pin(obj as usize, pname, pdir, Vec::new()) as usize;
            if let Some(connection) = &avi_connection {
                let pin_obj = &*(pin as *const PinObj);
                pin_obj.state.lock().unwrap_or_else(|e| e.into_inner()).avi_connection =
                    Some(connection.clone());
            }
            st.pins.push((pname.to_string(), pin));
        }
    }
    let hr = filter_qi_inner(&*obj, iid, out);
    filter_release_inner(obj);
    hr
}

// ---------------------------------------------------------------------------
// CLSID_FilterMapper / CLSID_FilterMapper2
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct RegisteredFilterEntry {
    clsid: Guid,
    category: Guid,
    name: String,
    merit: u32,
}

static FILTER_MAPPER_DB: LazyLock<Mutex<Vec<RegisteredFilterEntry>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

#[repr(C)]
struct FilterMapperObj {
    vtbl_fm2: *const usize,
    vtbl_fm1: *const usize,
    refs: AtomicU32,
}

const FM_OFF_1: usize = std::mem::offset_of!(FilterMapperObj, vtbl_fm1);

unsafe fn fm_qi_inner(obj: &FilterMapperObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let base = obj as *const FilterMapperObj as usize;
    if iid == IID_IUnknown || iid == IID_IFilterMapper2 {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, base as *mut c_void);
        S_OK
    } else if iid == IID_IFilterMapper {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + FM_OFF_1) as *mut c_void);
        S_OK
    } else {
        warn_qi_failed_once("QuartzFilterMapper", &iid);
        E_NOINTERFACE
    }
}

unsafe fn fm_release_inner(base_ptr: *mut FilterMapperObj) -> u32 {
    if base_ptr.is_null() {
        return 0;
    }
    let prev = (*base_ptr).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(base_ptr));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn fm2_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this == 0 {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    fm_qi_inner(&*(this as *const FilterMapperObj), riid, ppv)
}

unsafe extern "win64" fn fm2_add_ref(this: usize) -> u32 {
    if this == 0 {
        return 0;
    }
    (*(this as *const FilterMapperObj)).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn fm2_release(this: usize) -> u32 {
    fm_release_inner(this as *mut FilterMapperObj)
}

unsafe extern "win64" fn fm2_create_category(
    this: usize,
    clsid_cat: *const Guid,
    _merit: u32,
    _desc: LPCWSTR,
) -> HRESULT {
    if this == 0 || clsid_cat.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn fm2_unregister_filter(
    this: usize,
    pclsid_cat: *const Guid,
    _sz_inst: LPCWSTR,
    filter: *const Guid,
) -> HRESULT {
    if this == 0 || filter.is_null() {
        return E_INVALIDARG;
    }
    let f = std::ptr::read_unaligned(filter);
    let cat = read_guid(pclsid_cat);
    let mut db = FILTER_MAPPER_DB.lock().unwrap_or_else(|e| e.into_inner());
    db.retain(|e| !(e.clsid == f && cat.map_or(true, |c| e.category == c)));
    S_OK
}

unsafe extern "win64" fn fm2_register_filter(
    this: usize,
    clsid_filter: *const Guid,
    name: LPCWSTR,
    _pp_moniker: *mut *mut c_void,
    pclsid_cat: *const Guid,
    _sz_inst: LPCWSTR,
    _prf2: *const c_void,
) -> HRESULT {
    if this == 0 || clsid_filter.is_null() {
        return E_INVALIDARG;
    }
    let clsid = std::ptr::read_unaligned(clsid_filter);
    let category = read_guid(pclsid_cat).unwrap_or(Guid::ZERO);
    let fname = if name.is_null() {
        String::new()
    } else {
        from_wide(name)
    };
    let mut db = FILTER_MAPPER_DB.lock().unwrap_or_else(|e| e.into_inner());
    db.retain(|e| !(e.clsid == clsid && e.category == category));
    db.push(RegisteredFilterEntry {
        clsid,
        category,
        name: fname,
        merit: 0x0060_0000,
    });
    S_OK
}

unsafe extern "win64" fn fm2_enum_matching_filters(
    this: usize,
    pp_enum: *mut *mut c_void,
    _dw_flags: u32,
    _exact: BOOL,
    merit: u32,
    _in_needed: BOOL,
    _c_in: u32,
    _p_in: *const Guid,
    _med_in: *const c_void,
    _cat_in: *const Guid,
    _render: BOOL,
    _out_needed: BOOL,
    _c_out: u32,
    _p_out: *const Guid,
    _med_out: *const c_void,
    _cat_out: *const Guid,
) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_enum);
    if this == 0 {
        return E_INVALIDARG;
    }
    let matched: Vec<(Guid, Guid, String)> = {
        let db = FILTER_MAPPER_DB.lock().unwrap_or_else(|e| e.into_inner());
        db.iter()
            .filter(|e| e.merit >= merit)
            .map(|e| (e.category, e.clsid, e.name.clone()))
            .collect()
    };
    let enumerator = if matched.is_empty() {
        crate::misc::devenum::create_empty_enum_moniker()
    } else {
        crate::misc::devenum::create_filter_enum_moniker(&matched)
    };
    std::ptr::write_unaligned(pp_enum, enumerator);
    S_OK
}

unsafe extern "win64" fn fm1_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this < FM_OFF_1 || this - FM_OFF_1 == 0 {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    fm_qi_inner(&*((this - FM_OFF_1) as *const FilterMapperObj), riid, ppv)
}

unsafe extern "win64" fn fm1_add_ref(this: usize) -> u32 {
    if this < FM_OFF_1 || this - FM_OFF_1 == 0 {
        return 0;
    }
    (*((this - FM_OFF_1) as *const FilterMapperObj))
        .refs
        .fetch_add(1, Ordering::AcqRel)
        + 1
}

unsafe extern "win64" fn fm1_release(this: usize) -> u32 {
    if this < FM_OFF_1 {
        return 0;
    }
    fm_release_inner((this - FM_OFF_1) as *mut FilterMapperObj)
}

unsafe extern "win64" fn fm1_ok_stub(this: usize) -> HRESULT {
    if this == 0 {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn fm1_enum_matching(
    this: usize,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_enum);
    if this == 0 {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

fn fm2_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            fm2_qi as *const () as usize,
            fm2_add_ref as *const () as usize,
            fm2_release as *const () as usize,
            fm2_create_category as *const () as usize,
            fm2_unregister_filter as *const () as usize,
            fm2_register_filter as *const () as usize,
            fm2_enum_matching_filters as *const () as usize,
        ]
    })
}

fn fm1_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            fm1_qi as *const () as usize,
            fm1_add_ref as *const () as usize,
            fm1_release as *const () as usize,
            fm1_ok_stub as *const () as usize,
            fm1_ok_stub as *const () as usize,
            fm1_ok_stub as *const () as usize,
            fm1_ok_stub as *const () as usize,
            fm1_ok_stub as *const () as usize,
            fm1_ok_stub as *const () as usize,
            fm1_ok_stub as *const () as usize,
            fm1_enum_matching as *const () as usize,
        ]
    })
}

pub unsafe fn create_filter_mapper(iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    let obj = Box::into_raw(Box::new(FilterMapperObj {
        vtbl_fm2: fm2_vtable(),
        vtbl_fm1: fm1_vtable(),
        refs: AtomicU32::new(1),
    }));
    let hr = fm_qi_inner(&*obj, iid, out);
    fm_release_inner(obj);
    hr
}

// ---------------------------------------------------------------------------
// CLSID_SeekingPassThru
// ---------------------------------------------------------------------------

struct SeekingPassThruState {
    initialized: bool,
    support_rendering: bool,
    pin: usize, // non-owning IPin*
}

#[repr(C)]
struct SeekingPassThruObj {
    vtbl_passthru: *const usize,
    refs: AtomicU32,
    state: Mutex<SeekingPassThruState>,
}

unsafe extern "win64" fn spt_qi(
    this: *mut SeekingPassThruObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_ISeekingPassThru {
        (*this).refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        warn_qi_failed_once("SeekingPassThru", &iid);
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn spt_add_ref(this: *mut SeekingPassThruObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn spt_release(this: *mut SeekingPassThruObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn spt_init(
    this: *mut SeekingPassThruObj,
    b_support_rendering: BOOL,
    p_pin: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.initialized {
        return E_FAIL;
    }
    st.initialized = true;
    st.support_rendering = b_support_rendering != 0;
    st.pin = p_pin as usize;
    S_OK
}

fn spt_vtable() -> &'static [usize; 4] {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            spt_qi as *const () as usize,
            spt_add_ref as *const () as usize,
            spt_release as *const () as usize,
            spt_init as *const () as usize,
        ])
    })
}

pub unsafe fn create_seeking_passthru(iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    let obj = Box::into_raw(Box::new(SeekingPassThruObj {
        vtbl_passthru: spt_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        state: Mutex::new(SeekingPassThruState {
            initialized: false,
            support_rendering: false,
            pin: 0,
        }),
    }));
    let hr = spt_qi(obj, iid, out);
    spt_release(obj);
    hr
}
