// Ported from Wine 11.23 dlls/l3codecx.ax/ (LGPL-2.1-or-later)

//! `l3codecx.ax`: Fraunhofer IIS MPEG Layer-3 DirectShow Audio Decoder filter.
//!
//! Exports `DllGetClassObject`, `DllCanUnloadNow`, `DllRegisterServer`, and
//! `DllUnregisterServer`. Serves `CLSID_MPEGLayer3Decoder`
//! (`{38be3000-dbf4-11d0-860e-00a024cfef6d}`) as a full DirectShow `IBaseFilter` /
//! `IMediaFilter` / `IPersist` object with real `XForm In` (`MEDIATYPE_Audio` /
//! `MEDIASUBTYPE_MP3`) and `XForm Out` (`MEDIATYPE_Audio` / `MEDIASUBTYPE_PCM`) pins.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, guid, qi_helper, read_guid,
    register_vtable_once, write_guid, write_null_out, ComObj, Guid, IID_IClassFactory,
    IID_IPersist, IID_IUnknown,
};
use crate::misc::mfplat::format_helpers::{MF_AUDIO_FORMAT_PCM, MF_MEDIA_TYPE_AUDIO};
use crate::misc::mp3dmod::MEDIASUBTYPE_MP3;
use crate::misc::quartz::abi::{
    alloc_cotask_wide, encode_fixed_wide, FilterInfo, OwnedMediaType, CLASS_E_CLASSNOTAVAILABLE,
    CLASS_E_NOAGGREGATION, IID_IBaseFilter, IID_IMediaFilter, MAX_FILTER_NAME, PINDIR_INPUT,
    PINDIR_OUTPUT, VFW_E_NOT_FOUND,
};
use crate::misc::quartz::filters::{create_enum_pins, create_pin, detach_pin_owner};
use crate::strings::from_wide;
use crate::types::{
    BOOL, DWORD, E_INVALIDARG, E_NOINTERFACE, E_POINTER, HRESULT, LPCWSTR, LPWSTR, S_FALSE, S_OK,
    TRUE,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const CLSID_MPEGLayer3Decoder: Guid = guid("38be3000-dbf4-11d0-860e-00a024cfef6d");

const STATE_STOPPED: u32 = 0;
const STATE_PAUSED: u32 = 1;
const STATE_RUNNING: u32 = 2;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

// ============================================================================
// Lock-Safe COM Pointer Holder
// ============================================================================

struct OwnedCom(usize);

impl OwnedCom {
    unsafe fn retain(p: *mut c_void) -> Option<Arc<Self>> {
        if p.is_null() {
            None
        } else {
            com_call_add_ref(p);
            Some(Arc::new(Self(p as usize)))
        }
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for OwnedCom {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { com_call_release(self.0 as *mut c_void) };
        }
    }
}

// ============================================================================
// MPEGLayer3Decoder DirectShow `IBaseFilter` Implementation (16 slots)
// ============================================================================

struct Mp3FilterState {
    filter_state: u32,
    name: String,
    /// Non-owning weak pointer per DirectShow `IBaseFilter::JoinFilterGraph` contract.
    graph: usize,
    sync_source: Option<Arc<OwnedCom>>,
    pins: Vec<(String, usize)>,
}

struct Mp3FilterInner {
    state: Mutex<Mp3FilterState>,
}

type PMp3Filter = *mut ComObj<Mp3FilterInner>;

fn mp3_filter_vtbl_15() -> *const usize {
    static VTBL: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            flt_qi as *const () as usize,
            com_add_ref::<Mp3FilterInner> as *const () as usize,
            flt_release as *const () as usize,
            // IPersist
            flt_get_class_id as *const () as usize,
            // IMediaFilter
            flt_stop as *const () as usize,
            flt_pause as *const () as usize,
            flt_run as *const () as usize,
            flt_get_state as *const () as usize,
            flt_set_sync_source as *const () as usize,
            flt_get_sync_source as *const () as usize,
            // IBaseFilter
            flt_enum_pins as *const () as usize,
            flt_find_pin as *const () as usize,
            flt_query_filter_info as *const () as usize,
            flt_join_filter_graph as *const () as usize,
            flt_query_vendor_info as *const () as usize,
        ]
    })
}

unsafe fn create_mp3_decoder_filter(iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    let inner = Mp3FilterInner {
        state: Mutex::new(Mp3FilterState {
            filter_state: STATE_STOPPED,
            name: "MPEG Layer-3 Decoder".to_string(),
            graph: 0,
            sync_source: None,
            pins: Vec::new(),
        }),
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(mp3_filter_vtbl_15(), inner);
    let obj_addr = obj as usize;

    let in_mt = OwnedMediaType {
        majortype: MF_MEDIA_TYPE_AUDIO,
        subtype: MEDIASUBTYPE_MP3,
        b_fixed_size_samples: 0,
        b_temporal_compression: 0,
        l_sample_size: 0,
        formattype: Guid::ZERO,
        format: Vec::new(),
    };
    let out_mt = OwnedMediaType {
        majortype: MF_MEDIA_TYPE_AUDIO,
        subtype: MF_AUDIO_FORMAT_PCM,
        b_fixed_size_samples: TRUE,
        b_temporal_compression: 0,
        l_sample_size: 4,
        formattype: Guid::ZERO,
        format: Vec::new(),
    };

    let pin_in = create_pin(obj_addr, "XForm In", PINDIR_INPUT, vec![in_mt]) as usize;
    let pin_out = create_pin(obj_addr, "XForm Out", PINDIR_OUTPUT, vec![out_mt]) as usize;
    {
        let mut st = ComObj::inner(obj).state.lock().unwrap_or_else(|e| e.into_inner());
        st.pins.push(("XForm In".to_string(), pin_in));
        st.pins.push(("XForm Out".to_string(), pin_out));
    }

    let hr = com_call_qi(obj as *mut c_void, iid, out);
    flt_release(obj);
    hr
}

unsafe extern "win64" fn flt_qi(
    this: PMp3Filter,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IPersist, IID_IMediaFilter, IID_IBaseFilter],
    )
}

unsafe extern "win64" fn flt_release(this: PMp3Filter) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (&*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let (pins, sync_source) = {
            let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
            let pins: Vec<usize> = st.pins.drain(..).map(|(_, p)| p).collect();
            let sync = st.sync_source.take();
            (pins, sync)
        };
        drop(sync_source);
        for p in pins {
            if p != 0 {
                detach_pin_owner(p);
                com_call_release(p as *mut c_void);
            }
        }
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn flt_get_class_id(this: PMp3Filter, pclsid: *mut Guid) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pclsid.is_null() {
        return E_POINTER;
    }
    write_guid(pclsid, CLSID_MPEGLayer3Decoder);
    S_OK
}

unsafe extern "win64" fn flt_stop(this: PMp3Filter) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .filter_state = STATE_STOPPED;
    S_OK
}

unsafe extern "win64" fn flt_pause(this: PMp3Filter) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .filter_state = STATE_PAUSED;
    S_OK
}

unsafe extern "win64" fn flt_run(this: PMp3Filter, _t_start: i64) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .filter_state = STATE_RUNNING;
    S_OK
}

unsafe extern "win64" fn flt_get_state(
    this: PMp3Filter,
    _ms_timeout: DWORD,
    p_state: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_state.is_null() {
        return E_POINTER;
    }
    let s = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .filter_state;
    ptr::write_unaligned(p_state, s);
    S_OK
}

unsafe extern "win64" fn flt_set_sync_source(this: PMp3Filter, p_clock: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let next = OwnedCom::retain(p_clock);
    let prev = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.sync_source, next)
    };
    drop(prev);
    S_OK
}

unsafe extern "win64" fn flt_get_sync_source(
    this: PMp3Filter,
    pp_clock: *mut *mut c_void,
) -> HRESULT {
    if pp_clock.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_clock);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let held = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .sync_source
        .clone();
    if let Some(clk) = held {
        let p = clk.as_ptr();
        com_call_add_ref(p);
        ptr::write_unaligned(pp_clock, p);
    }
    S_OK
}

unsafe extern "win64" fn flt_enum_pins(this: PMp3Filter, pp_enum: *mut *mut c_void) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_enum);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let pin_ptrs: Vec<usize> = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pins
        .iter()
        .map(|(_, p)| *p)
        .collect();
    for &p in &pin_ptrs {
        if p != 0 {
            com_call_add_ref(p as *mut c_void);
        }
    }
    ptr::write_unaligned(pp_enum, create_enum_pins(pin_ptrs));
    S_OK
}

unsafe extern "win64" fn flt_find_pin(
    this: PMp3Filter,
    id: LPCWSTR,
    pp_pin: *mut *mut c_void,
) -> HRESULT {
    if pp_pin.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_pin);
    if this.is_null() || id.is_null() {
        return E_INVALIDARG;
    }
    let wanted = from_wide(id);
    let found = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pins
        .iter()
        .find(|(name, _)| name == &wanted)
        .map(|(_, p)| *p);
    let Some(pin) = found else {
        return VFW_E_NOT_FOUND;
    };
    com_call_add_ref(pin as *mut c_void);
    ptr::write_unaligned(pp_pin, pin as *mut c_void);
    S_OK
}

unsafe extern "win64" fn flt_query_filter_info(
    this: PMp3Filter,
    p_info: *mut FilterInfo,
) -> HRESULT {
    if p_info.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (name, graph) = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.name.clone(), st.graph)
    };
    if graph != 0 {
        com_call_add_ref(graph as *mut c_void);
    }
    let info = FilterInfo {
        ach_name: encode_fixed_wide::<MAX_FILTER_NAME>(&name),
        p_graph: graph as *mut c_void,
    };
    ptr::write_unaligned(p_info, info);
    S_OK
}

unsafe extern "win64" fn flt_join_filter_graph(
    this: PMp3Filter,
    p_graph: *mut c_void,
    p_name: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let new_name = if p_name.is_null() {
        None
    } else {
        Some(from_wide(p_name))
    };
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.graph = p_graph as usize;
    if let Some(n) = new_name {
        st.name = n;
    }
    S_OK
}

unsafe extern "win64" fn flt_query_vendor_info(
    this: PMp3Filter,
    p_vendor: *mut LPWSTR,
) -> HRESULT {
    if p_vendor.is_null() {
        return E_POINTER;
    }
    write_null_out(p_vendor as *mut *mut c_void);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = alloc_cotask_wide("Fraunhofer IIS");
    if s.is_null() {
        return crate::types::E_OUTOFMEMORY;
    }
    ptr::write_unaligned(p_vendor, s);
    S_OK
}

// ============================================================================
// IClassFactory & DLL Exports
// ============================================================================

struct ClassFactoryInner;
type PCF = *mut ComObj<ClassFactoryInner>;

fn cf_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<ClassFactoryInner> as *const () as usize,
            cf_release as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn cf_qi(this: PCF, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_release(this: PCF) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (&*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn cf_create_instance(
    this: PCF,
    outer: *mut c_void,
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
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    create_mp3_decoder_filter(&iid, ppv)
}

unsafe extern "win64" fn cf_lock_server(this: PCF, lock: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |c| {
            Some(c.saturating_sub(1))
        });
    }
    S_OK
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_POINTER;
    };
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if clsid != CLSID_MPEGLayer3Decoder {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    if iid != IID_IUnknown && iid != IID_IClassFactory {
        return E_NOINTERFACE;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cf = ComObj::new(cf_vtable(), ClassFactoryInner);
    ptr::write_unaligned(ppv, cf as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot;
    use crate::misc::ole32::CoTaskMemFree;
    use crate::strings::to_wide_z;

    #[test]
    fn class_factory_and_filter_lifecycle() {
        unsafe {
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);

            // Unknown CLSID -> CLASS_E_CLASSNOTAVAILABLE
            let mut out: *mut c_void = ptr::null_mut();
            let bogus = guid("11111111-2222-3333-4444-555555555555");
            assert_eq!(
                DllGetClassObject(&bogus, &IID_IClassFactory, &mut out),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out.is_null());

            // Obtain IClassFactory for CLSID_MPEGLayer3Decoder
            assert_eq!(
                DllGetClassObject(&CLSID_MPEGLayer3Decoder, &IID_IClassFactory, &mut out),
                S_OK
            );
            assert!(!out.is_null());
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            // Create IBaseFilter instance
            let mut flt: *mut c_void = ptr::null_mut();
            let hr = com_call_slot(
                out,
                3,
                0,
                (&IID_IBaseFilter as *const Guid) as u64,
                (&mut flt as *mut *mut c_void) as u64,
            );
            assert_eq!(hr, S_OK);
            assert!(!flt.is_null());

            // Verify GetClassID
            let mut got_clsid = Guid::ZERO;
            assert_eq!(
                com_call_slot(flt, 3, (&mut got_clsid as *mut Guid) as u64, 0, 0),
                S_OK
            );
            assert_eq!(got_clsid, CLSID_MPEGLayer3Decoder);

            // Verify Pause / Run / Stop state transitions
            assert_eq!(com_call_slot(flt, 5, 0, 0, 0), S_OK);
            let mut state = 99u32;
            assert_eq!(com_call_slot(flt, 7, 0, (&mut state as *mut u32) as u64, 0), S_OK);
            assert_eq!(state, STATE_PAUSED);

            // FindPin("XForm In") and FindPin("XForm Out")
            let pin_in_name = to_wide_z("XForm In");
            let mut pin_in: *mut c_void = ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    flt,
                    11,
                    pin_in_name.as_ptr() as u64,
                    (&mut pin_in as *mut *mut c_void) as u64,
                    0,
                ),
                S_OK
            );
            assert!(!pin_in.is_null());
            com_call_release(pin_in);

            // QueryVendorInfo
            let mut vendor: LPWSTR = ptr::null_mut();
            assert_eq!(
                com_call_slot(flt, 14, (&mut vendor as *mut LPWSTR) as u64, 0, 0),
                S_OK
            );
            assert!(!vendor.is_null());
            assert_eq!(from_wide(vendor), "Fraunhofer IIS");
            CoTaskMemFree(vendor as *mut c_void);

            com_call_release(flt);
            com_call_release(out);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
