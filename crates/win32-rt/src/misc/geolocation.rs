// Ported from Wine 11.23 dlls/geolocation/ (LGPL-2.1-or-later)
//! `geolocation.dll`: WinRT `Windows.Devices.Geolocation.Geolocator` activation factory,
//! `IGeolocator` instance with `IWeakReferenceSource` / `IWeakReference` atomic weak-reference
//! control block.

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, guid, name_iid, read_guid,
    register_vtable_once, write_null_out, ComPtr, Guid, IID_IActivationFactory, IID_IAgileObject,
    IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::{hstring_to_rust, rust_to_hstring};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "DllCanUnloadNow"),
    (2, "DllGetActivationFactory"),
    (3, "DllGetClassObject"),
];

// ---------------------------------------------------------------------------
// Constants and IIDs (<windows.devices.geolocation.idl>, <weakreference.idl>)
// ---------------------------------------------------------------------------

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

// PositionAccuracy
pub const POSITION_ACCURACY_DEFAULT: i32 = 0;
pub const POSITION_ACCURACY_HIGH: i32 = 1;

// PositionStatus
pub const POSITION_STATUS_READY: i32 = 0;
pub const POSITION_STATUS_INITIALIZING: i32 = 1;
pub const POSITION_STATUS_NO_DATA: i32 = 2;
pub const POSITION_STATUS_DISABLED: i32 = 3;
pub const POSITION_STATUS_NOT_INITIALIZED: i32 = 4;
pub const POSITION_STATUS_NOT_AVAILABLE: i32 = 5;

pub const IID_IWeakReference: Guid = guid("00000037-0000-0000-c000-000000000046");
pub const IID_IWeakReferenceSource: Guid = guid("00000038-0000-0000-c000-000000000046");
pub const IID_IGeolocator: Guid = guid("a9c3bf62-4524-4989-8aa9-de019d2e551f");

const CLASS_GEOLOCATOR: &str = "Windows.Devices.Geolocation.Geolocator";

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static NEXT_TOKEN: AtomicI64 = AtomicI64::new(1);

fn register_iid_names() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        name_iid(IID_IWeakReference, "IWeakReference");
        name_iid(IID_IWeakReferenceSource, "IWeakReferenceSource");
        name_iid(IID_IGeolocator, "IGeolocator");
    });
}

unsafe fn write_iids_out(iids: &[Guid], count_out: *mut u32, iids_out: *mut *mut Guid) -> HRESULT {
    if count_out.is_null() || iids_out.is_null() {
        return E_POINTER;
    }
    let bytes = iids.len() * std::mem::size_of::<Guid>();
    let mem = CoTaskMemAlloc(bytes) as *mut Guid;
    if mem.is_null() {
        std::ptr::write_unaligned(count_out, 0);
        std::ptr::write_unaligned(iids_out, std::ptr::null_mut());
        return E_OUTOFMEMORY;
    }
    for (i, g) in iids.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), *g);
    }
    std::ptr::write_unaligned(count_out, iids.len() as u32);
    std::ptr::write_unaligned(iids_out, mem);
    S_OK
}

unsafe fn write_hstring_out(s: &str, out: *mut usize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(s) {
        Ok(h) => {
            std::ptr::write_unaligned(out, h);
            S_OK
        }
        Err(hr) => hr,
    }
}

// ---------------------------------------------------------------------------
// IWeakReference control block (Wine 11.23 dlls/geolocation/weakref.c)
// ---------------------------------------------------------------------------

#[repr(C)]
struct WeakRefObj {
    vtbl: *const usize,
    object: *mut c_void,
    ref_strong: AtomicU32,
    ref_weak: AtomicU32,
}

unsafe fn weak_ref_create(object: *mut c_void) -> *mut WeakRefObj {
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Box::into_raw(Box::new(WeakRefObj {
        vtbl: weak_ref_vtbl(),
        object,
        ref_strong: AtomicU32::new(1),
        ref_weak: AtomicU32::new(1),
    }))
}

unsafe extern "win64" fn weak_ref_qi(
    this: *mut WeakRefObj,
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
    if iid == IID_IUnknown || iid == IID_IWeakReference {
        weak_ref_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn weak_ref_add_ref(this: *mut WeakRefObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).ref_weak.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn weak_ref_release(this: *mut WeakRefObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).ref_weak.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn weak_ref_resolve(
    this: *mut WeakRefObj,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if this.is_null() {
        return E_INVALIDARG;
    }
    // Atomically increment strong refcount only if currently > 0.
    let mut cur = (*this).ref_strong.load(Ordering::Acquire);
    loop {
        if cur == 0 {
            return S_OK;
        }
        match (*this).ref_strong.compare_exchange_weak(
            cur,
            cur + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => break,
            Err(next) => cur = next,
        }
    }
    let obj = (*this).object;
    let hr = com_call_qi(obj, riid, out);
    com_call_release(obj);
    hr
}

fn weak_ref_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            weak_ref_qi as *const () as usize,
            weak_ref_add_ref as *const () as usize,
            weak_ref_release as *const () as usize,
            weak_ref_resolve as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Geolocator instance (IGeolocator + IWeakReferenceSource)
// ---------------------------------------------------------------------------

struct GeolocatorState {
    desired_accuracy: i32,
    movement_threshold: f64,
    report_interval: u32,
    pos_handlers: Vec<(i64, ComPtr)>,
    status_handlers: Vec<(i64, ComPtr)>,
}

#[repr(C)]
struct GeolocatorObj {
    geo_vtbl: *const usize,
    weak_src_vtbl: *const usize,
    weak_ref: *mut WeakRefObj,
    state: Mutex<GeolocatorState>,
}

impl GeolocatorObj {
    unsafe fn from_weak_src(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, weak_src_vtbl);
        (iface as *mut u8).sub(off) as *mut Self
    }
}

unsafe extern "win64" fn geo_qi(
    this: *mut GeolocatorObj,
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
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IGeolocator
    {
        geo_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    if iid == IID_IWeakReferenceSource {
        geo_add_ref(this);
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).weak_src_vtbl) as *mut c_void,
        );
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn geo_add_ref(this: *mut GeolocatorObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*(*this).weak_ref)
        .ref_strong
        .fetch_add(1, Ordering::AcqRel)
        + 1
}

unsafe extern "win64" fn geo_release(this: *mut GeolocatorObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*(*this).weak_ref)
        .ref_strong
        .fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let (pos_h, status_h) = {
            let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
            (
                std::mem::take(&mut st.pos_handlers),
                std::mem::take(&mut st.status_handlers),
            )
        };
        drop(pos_h);
        drop(status_h);
        let weak = (*this).weak_ref;
        weak_ref_release(weak);
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn geo_get_iids(
    this: *mut GeolocatorObj,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(&[IID_IGeolocator], count_out, iids_out)
}

unsafe extern "win64" fn geo_get_runtime_class_name(
    this: *mut GeolocatorObj,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_GEOLOCATOR, class_name)
}

unsafe extern "win64" fn geo_get_trust_level(
    this: *mut GeolocatorObj,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn geo_get_desired_accuracy(
    this: *mut GeolocatorObj,
    value: *mut i32,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(value, st.desired_accuracy);
    S_OK
}

unsafe extern "win64" fn geo_put_desired_accuracy(
    this: *mut GeolocatorObj,
    value: i32,
) -> HRESULT {
    if this.is_null() || (value != POSITION_ACCURACY_DEFAULT && value != POSITION_ACCURACY_HIGH) {
        return E_INVALIDARG;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.desired_accuracy = value;
    S_OK
}

unsafe extern "win64" fn geo_get_movement_threshold(
    this: *mut GeolocatorObj,
    value: *mut f64,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(value, st.movement_threshold);
    S_OK
}

unsafe extern "win64" fn geo_put_movement_threshold(this: *mut c_void, value: f64) -> HRESULT {
    if this.is_null() || !value.is_finite() || value < 0.0 {
        return E_INVALIDARG;
    }
    let obj = this as *mut GeolocatorObj;
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.movement_threshold = value;
    S_OK
}
crate::win64_bridge!(fn geo_put_movement_threshold(*mut c_void, f64) -> HRESULT);

unsafe extern "win64" fn geo_get_report_interval(
    this: *mut GeolocatorObj,
    value: *mut u32,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(value, st.report_interval);
    S_OK
}

unsafe extern "win64" fn geo_put_report_interval(
    this: *mut GeolocatorObj,
    value: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.report_interval = value;
    S_OK
}

unsafe extern "win64" fn geo_get_location_status(
    this: *mut GeolocatorObj,
    value: *mut i32,
) -> HRESULT {
    if value.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(value, POSITION_STATUS_NOT_AVAILABLE);
    S_OK
}

unsafe extern "win64" fn geo_get_geoposition_async(
    _this: *mut GeolocatorObj,
    value: *mut *mut c_void,
) -> HRESULT {
    write_null_out(value);
    E_NOTIMPL
}

unsafe extern "win64" fn geo_get_geoposition_async_with_age_and_timeout(
    _this: *mut GeolocatorObj,
    _max_age: i64,
    _timeout: i64,
    value: *mut *mut c_void,
) -> HRESULT {
    write_null_out(value);
    E_NOTIMPL
}

unsafe extern "win64" fn geo_add_position_changed(
    this: *mut GeolocatorObj,
    handler: *mut c_void,
    token_out: *mut i64,
) -> HRESULT {
    if token_out.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let retained = ComPtr::retain(handler);
    let tok = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    if let Some(cp) = retained {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.pos_handlers.push((tok, cp));
    }
    std::ptr::write_unaligned(token_out, tok);
    S_OK
}

unsafe extern "win64" fn geo_remove_position_changed(
    this: *mut GeolocatorObj,
    token: i64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let removed = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.pos_handlers
            .iter()
            .position(|(t, _)| *t == token)
            .map(|idx| st.pos_handlers.remove(idx).1)
    };
    drop(removed);
    S_OK
}

unsafe extern "win64" fn geo_add_status_changed(
    this: *mut GeolocatorObj,
    handler: *mut c_void,
    token_out: *mut i64,
) -> HRESULT {
    if token_out.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let retained = ComPtr::retain(handler);
    let tok = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    if let Some(cp) = retained {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.status_handlers.push((tok, cp));
    }
    std::ptr::write_unaligned(token_out, tok);
    S_OK
}

unsafe extern "win64" fn geo_remove_status_changed(
    this: *mut GeolocatorObj,
    token: i64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let removed = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.status_handlers
            .iter()
            .position(|(t, _)| *t == token)
            .map(|idx| st.status_handlers.remove(idx).1)
    };
    drop(removed);
    S_OK
}

unsafe extern "win64" fn weak_src_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if iface.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    geo_qi(GeolocatorObj::from_weak_src(iface), riid, ppv)
}

unsafe extern "win64" fn weak_src_add_ref(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    geo_add_ref(GeolocatorObj::from_weak_src(iface))
}

unsafe extern "win64" fn weak_src_release(iface: *mut c_void) -> u32 {
    if iface.is_null() {
        return 0;
    }
    geo_release(GeolocatorObj::from_weak_src(iface))
}

unsafe extern "win64" fn weak_src_get_weak_reference(
    iface: *mut c_void,
    out_weak: *mut *mut c_void,
) -> HRESULT {
    if out_weak.is_null() {
        return E_POINTER;
    }
    write_null_out(out_weak);
    if iface.is_null() {
        return E_INVALIDARG;
    }
    let this = GeolocatorObj::from_weak_src(iface);
    let weak = (*this).weak_ref as *mut c_void;
    com_call_add_ref(weak);
    std::ptr::write_unaligned(out_weak, weak);
    S_OK
}

fn geo_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 19]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            geo_qi as *const () as usize,
            geo_add_ref as *const () as usize,
            geo_release as *const () as usize,
            geo_get_iids as *const () as usize,
            geo_get_runtime_class_name as *const () as usize,
            geo_get_trust_level as *const () as usize,
            geo_get_desired_accuracy as *const () as usize,
            geo_put_desired_accuracy as *const () as usize,
            geo_get_movement_threshold as *const () as usize,
            crate::bridge_entry!(geo_put_movement_threshold) as usize,
            geo_get_report_interval as *const () as usize,
            geo_put_report_interval as *const () as usize,
            geo_get_location_status as *const () as usize,
            geo_get_geoposition_async as *const () as usize,
            geo_get_geoposition_async_with_age_and_timeout as *const () as usize,
            geo_add_position_changed as *const () as usize,
            geo_remove_position_changed as *const () as usize,
            geo_add_status_changed as *const () as usize,
            geo_remove_status_changed as *const () as usize,
        ]
    })
}

fn weak_src_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            weak_src_qi as *const () as usize,
            weak_src_add_ref as *const () as usize,
            weak_src_release as *const () as usize,
            weak_src_get_weak_reference as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Geolocator Activation Factory
// ---------------------------------------------------------------------------

#[repr(C)]
struct GeolocatorFactory {
    vtbl: *const usize,
    refs: AtomicU32,
}

unsafe extern "win64" fn geo_fac_qi(
    this: *mut GeolocatorFactory,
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
    if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IAgileObject
        || iid == IID_IActivationFactory
    {
        geo_fac_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn geo_fac_add_ref(this: *mut GeolocatorFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn geo_fac_release(this: *mut GeolocatorFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn geo_fac_get_iids(
    this: *mut GeolocatorFactory,
    count_out: *mut u32,
    iids_out: *mut *mut Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_iids_out(&[IID_IActivationFactory], count_out, iids_out)
}

unsafe extern "win64" fn geo_fac_get_runtime_class_name(
    this: *mut GeolocatorFactory,
    class_name: *mut usize,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_hstring_out(CLASS_GEOLOCATOR, class_name)
}

unsafe extern "win64" fn geo_fac_get_trust_level(
    this: *mut GeolocatorFactory,
    trust_level: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if trust_level.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

unsafe extern "win64" fn geo_fac_activate_instance(
    _this: *mut GeolocatorFactory,
    instance: *mut *mut c_void,
) -> HRESULT {
    if instance.is_null() {
        return E_POINTER;
    }
    write_null_out(instance);
    LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = Box::into_raw(Box::new(GeolocatorObj {
        geo_vtbl: geo_vtbl(),
        weak_src_vtbl: weak_src_vtbl(),
        weak_ref: std::ptr::null_mut(),
        state: Mutex::new(GeolocatorState {
            desired_accuracy: POSITION_ACCURACY_DEFAULT,
            movement_threshold: 0.0,
            report_interval: 0,
            pos_handlers: Vec::new(),
            status_handlers: Vec::new(),
        }),
    }));
    (*obj).weak_ref = weak_ref_create(obj as *mut c_void);
    std::ptr::write_unaligned(instance, obj as *mut c_void);
    S_OK
}

fn geo_fac_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            geo_fac_qi as *const () as usize,
            geo_fac_add_ref as *const () as usize,
            geo_fac_release as *const () as usize,
            geo_fac_get_iids as *const () as usize,
            geo_fac_get_runtime_class_name as *const () as usize,
            geo_fac_get_trust_level as *const () as usize,
            geo_fac_activate_instance as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported geolocation.dll entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    register_iid_names();
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    if hstring_to_rust(class_id) == CLASS_GEOLOCATOR {
        LIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = Box::into_raw(Box::new(GeolocatorFactory {
            vtbl: geo_fac_vtbl(),
            refs: AtomicU32::new(1),
        }));
        std::ptr::write_unaligned(factory, obj as *mut c_void);
        return S_OK;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot};
    use crate::misc::combase::{rust_to_hstring, WindowsDeleteString};

    #[test]
    fn geolocator_weak_reference_and_properties() {
        unsafe {
            let cname = rust_to_hstring(CLASS_GEOLOCATOR).unwrap();
            let mut factory: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cname, &mut factory), S_OK);
            WindowsDeleteString(cname);

            let mut inst: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(factory, 6, &mut inst as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            let mut geo: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(inst, &IID_IGeolocator, &mut geo), S_OK);
            assert_eq!(inst, geo);
            com_call_release(inst);

            // Properties round-trip
            assert_eq!(
                com_call_slot(geo, 7, POSITION_ACCURACY_HIGH as u64, 0, 0),
                S_OK
            );
            let mut acc: i32 = 0;
            assert_eq!(
                com_call_slot(geo, 6, &mut acc as *mut i32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(acc, POSITION_ACCURACY_HIGH);

            assert_eq!(geo_put_movement_threshold(geo, 12.5), S_OK);
            let mut thresh: f64 = 0.0;
            assert_eq!(
                com_call_slot(geo, 8, &mut thresh as *mut f64 as u64, 0, 0),
                S_OK
            );
            assert!((thresh - 12.5).abs() < 1e-9);

            let mut status: i32 = 0;
            assert_eq!(
                com_call_slot(geo, 12, &mut status as *mut i32 as u64, 0, 0),
                S_OK
            );
            assert_eq!(status, POSITION_STATUS_NOT_AVAILABLE);

            // IWeakReferenceSource / IWeakReference lifecycle (matching Wine geolocator.c)
            let mut wsrc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(geo, &IID_IWeakReferenceSource, &mut wsrc),
                S_OK
            );
            let mut wref: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(wsrc, 3, &mut wref as *mut *mut c_void as u64, 0, 0),
                S_OK
            );
            com_call_release(wsrc);

            // Resolve while alive returns same Geolocator pointer
            let mut resolved: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    wref,
                    3,
                    &IID_IGeolocator as *const Guid as u64,
                    &mut resolved as *mut *mut c_void as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(resolved, geo);
            com_call_release(resolved);

            // Resolve unsupported IID while alive returns E_NOINTERFACE
            let mut bad: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    wref,
                    3,
                    &IID_IWeakReference as *const Guid as u64,
                    &mut bad as *mut *mut c_void as u64,
                    0,
                ),
                E_NOINTERFACE
            );
            assert!(bad.is_null());

            // Release last strong ref -> Resolve now returns S_OK + NULL!
            com_call_release(geo);
            let mut after_drop: *mut c_void = 0x1234 as *mut c_void;
            assert_eq!(
                com_call_slot(
                    wref,
                    3,
                    &IID_IGeolocator as *const Guid as u64,
                    &mut after_drop as *mut *mut c_void as u64,
                    0,
                ),
                S_OK
            );
            assert!(after_drop.is_null());

            com_call_release(wref);
            com_call_release(factory);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn exports_present_in_geolocation_table() {
        for name in [
            "DllCanUnloadNow",
            "DllGetActivationFactory",
            "DllGetClassObject",
        ] {
            assert!(
                crate::lookup("geolocation.dll", name).is_some(),
                "missing geolocation.dll export {name}"
            );
        }
        assert!(ORDINALS
            .iter()
            .any(|&(ord, nm)| ord == 1 && nm == "DllCanUnloadNow"));
        assert!(ORDINALS
            .iter()
            .any(|&(ord, nm)| ord == 2 && nm == "DllGetActivationFactory"));
        assert!(ORDINALS
            .iter()
            .any(|&(ord, nm)| ord == 3 && nm == "DllGetClassObject"));
    }
}
