// Ported from Wine 11.23 dlls/inkobj/ and include/msinkaut.idl (LGPL-2.1-or-later)
//
// Tablet PC Ink Automation COM server (`inkobj.dll`): provides
// `CLSID_InkRecognizers` (`IInkRecognizers`) and `CLSID_InkRectangle`
// (`IInkRectangle`) and returns `CLASS_E_CLASSNOTAVAILABLE` for unimplemented
// ink classes.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, Once};

use crate::com::{Guid, IID_IClassFactory, IID_IDispatch, IID_IUnknown};
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, HRESULT, S_FALSE, S_OK,
};
use crate::Export;

pub static EXTRA_EXPORTS: &[Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

pub const CLSID_INK_RECOGNIZERS: Guid = Guid::new(
    0x9fd4_e808,
    0xf6e6,
    0x4e65,
    [0x98, 0xd3, 0xaa, 0x39, 0x05, 0x4c, 0x12, 0x55],
);
pub const IID_IINK_RECOGNIZERS: Guid = Guid::new(
    0x9ccc_4f12,
    0xb0b7,
    0x4a8b,
    [0xbf, 0x58, 0x4a, 0xec, 0xa4, 0xe8, 0xce, 0xfd],
);

pub const CLSID_INK_RECTANGLE: Guid = Guid::new(
    0x43b0_7326,
    0xaae0,
    0x4b62,
    [0xa8, 0x3d, 0x5f, 0xd7, 0x68, 0xb7, 0x35, 0x3c],
);
pub const IID_IINK_RECTANGLE: Guid = Guid::new(
    0x9794_ff82,
    0x6071,
    0x4717,
    [0x8a, 0x8b, 0x6a, 0xc7, 0xc6, 0x4a, 0x68, 0x6e],
);

const IID_IENUM_VARIANT: Guid = Guid::new(
    0x0002_0404,
    0x0000,
    0x0000,
    [0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
);

const DISP_E_UNKNOWNNAME: HRESULT = 0x8002_0006u32 as i32;
const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as i32;

static LIVE_OBJECTS: AtomicUsize = AtomicUsize::new(0);
static SERVER_LOCKS: AtomicUsize = AtomicUsize::new(0);

#[inline]
unsafe fn write_null_out<T>(ppv: *mut *mut T) {
    if !ppv.is_null() {
        std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    }
}

#[repr(transparent)]
struct SyncVtable<const N: usize>([*const c_void; N]);
unsafe impl<const N: usize> Sync for SyncVtable<N> {}

fn register_vtable_once<const N: usize>(once: &Once, vtable: &'static SyncVtable<N>) {
    once.call_once(|| {
        for &slot in &vtable.0 {
            if !slot.is_null() {
                crate::register_native_va(slot as u64, slot as usize);
            }
        }
    });
}

// ============================================================================
// Empty IEnumVARIANT (returned by IInkRecognizers::get__NewEnum)
// ============================================================================

#[repr(C)]
struct EmptyEnumVariant {
    vtable: *const SyncVtable<7>,
    refs: AtomicU32,
}

static EMPTY_ENUM_VT: SyncVtable<7> = SyncVtable([
    enum_qi as *const c_void,
    enum_add_ref as *const c_void,
    enum_release as *const c_void,
    enum_next as *const c_void,
    enum_skip as *const c_void,
    enum_reset as *const c_void,
    enum_clone as *const c_void,
]);
static EMPTY_ENUM_ONCE: Once = Once::new();

fn create_empty_enum_variant() -> *mut c_void {
    register_vtable_once(&EMPTY_ENUM_ONCE, &EMPTY_ENUM_VT);
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    Box::into_raw(Box::new(EmptyEnumVariant {
        vtable: &EMPTY_ENUM_VT,
        refs: AtomicU32::new(1),
    })) as *mut c_void
}

unsafe extern "win64" fn enum_qi(
    this: *mut EmptyEnumVariant,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let iid = std::ptr::read_unaligned(riid);
    if iid == IID_IUnknown || iid == IID_IENUM_VARIANT {
        (*this).refs.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn enum_add_ref(this: *mut EmptyEnumVariant) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn enum_release(this: *mut EmptyEnumVariant) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
        drop(Box::from_raw(this));
    }
    prev.saturating_sub(1)
}

unsafe extern "win64" fn enum_next(
    _this: *mut EmptyEnumVariant,
    celt: u32,
    _rg_var: *mut c_void,
    p_fetched: *mut u32,
) -> HRESULT {
    if !p_fetched.is_null() {
        std::ptr::write_unaligned(p_fetched, 0);
    }
    if celt == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn enum_skip(_this: *mut EmptyEnumVariant, celt: u32) -> HRESULT {
    if celt == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn enum_reset(_this: *mut EmptyEnumVariant) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn enum_clone(
    _this: *mut EmptyEnumVariant,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pp_enum, create_empty_enum_variant());
    S_OK
}

// ============================================================================
// CLSID_InkRecognizers -> IInkRecognizers (11 vtable slots)
// ============================================================================

#[repr(C)]
struct InkRecognizersObj {
    vtable: *const SyncVtable<11>,
    refs: AtomicU32,
}

static INK_RECO_VT: SyncVtable<11> = SyncVtable([
    reco_qi as *const c_void,
    reco_add_ref as *const c_void,
    reco_release as *const c_void,
    reco_get_type_info_count as *const c_void,
    reco_get_type_info as *const c_void,
    reco_get_ids_of_names as *const c_void,
    reco_invoke as *const c_void,
    reco_get_count as *const c_void,
    reco_get_new_enum as *const c_void,
    reco_get_default_recognizer as *const c_void,
    reco_item as *const c_void,
]);
static INK_RECO_ONCE: Once = Once::new();

fn create_ink_recognizers() -> *mut c_void {
    register_vtable_once(&INK_RECO_ONCE, &INK_RECO_VT);
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    Box::into_raw(Box::new(InkRecognizersObj {
        vtable: &INK_RECO_VT,
        refs: AtomicU32::new(1),
    })) as *mut c_void
}

unsafe extern "win64" fn reco_qi(
    this: *mut InkRecognizersObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let iid = std::ptr::read_unaligned(riid);
    if iid == IID_IUnknown || iid == IID_IDispatch || iid == IID_IINK_RECOGNIZERS {
        (*this).refs.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn reco_add_ref(this: *mut InkRecognizersObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn reco_release(this: *mut InkRecognizersObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
        drop(Box::from_raw(this));
    }
    prev.saturating_sub(1)
}

unsafe extern "win64" fn reco_get_type_info_count(
    _this: *mut InkRecognizersObj,
    pctinfo: *mut u32,
) -> HRESULT {
    if pctinfo.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pctinfo, 0);
    S_OK
}

unsafe extern "win64" fn reco_get_type_info(
    _this: *mut InkRecognizersObj,
    _i_tinfo: u32,
    _lcid: u32,
    pp_tinfo: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_tinfo);
    E_NOTIMPL
}

unsafe extern "win64" fn reco_get_ids_of_names(
    _this: *mut InkRecognizersObj,
    _riid: *const Guid,
    _rgsz_names: *const *const u16,
    _c_names: u32,
    _lcid: u32,
    _rg_disp_id: *mut i32,
) -> HRESULT {
    DISP_E_UNKNOWNNAME
}

unsafe extern "win64" fn reco_invoke(
    _this: *mut InkRecognizersObj,
    _disp_id: i32,
    _riid: *const Guid,
    _lcid: u32,
    _flags: u16,
    _params: *mut c_void,
    _result: *mut c_void,
    _excep_info: *mut c_void,
    _arg_err: *mut u32,
) -> HRESULT {
    DISP_E_MEMBERNOTFOUND
}

unsafe extern "win64" fn reco_get_count(
    _this: *mut InkRecognizersObj,
    p_count: *mut i32,
) -> HRESULT {
    if p_count.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_count, 0);
    S_OK
}

unsafe extern "win64" fn reco_get_new_enum(
    _this: *mut InkRecognizersObj,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pp_enum, create_empty_enum_variant());
    S_OK
}

unsafe extern "win64" fn reco_get_default_recognizer(
    _this: *mut InkRecognizersObj,
    _lcid: i32,
    pp_reco: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_reco);
    E_FAIL
}

unsafe extern "win64" fn reco_item(
    _this: *mut InkRecognizersObj,
    _index: i32,
    pp_reco: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_reco);
    E_INVALIDARG
}

// ============================================================================
// CLSID_InkRectangle -> IInkRectangle (19 vtable slots: IUnknown 3 + IDispatch 4 + 12)
// ============================================================================

#[repr(C)]
struct InkRectangleObj {
    vtable: *const SyncVtable<19>,
    refs: AtomicU32,
    rect: Mutex<RECT>,
}

static INK_RECT_VT: SyncVtable<19> = SyncVtable([
    rect_qi as *const c_void,
    rect_add_ref as *const c_void,
    rect_release as *const c_void,
    rect_get_type_info_count as *const c_void,
    rect_get_type_info as *const c_void,
    rect_get_ids_of_names as *const c_void,
    rect_invoke as *const c_void,
    rect_get_top as *const c_void,
    rect_put_top as *const c_void,
    rect_get_left as *const c_void,
    rect_put_left as *const c_void,
    rect_get_bottom as *const c_void,
    rect_put_bottom as *const c_void,
    rect_get_right as *const c_void,
    rect_put_right as *const c_void,
    rect_get_data as *const c_void,
    rect_put_data as *const c_void,
    rect_get_rectangle as *const c_void,
    rect_set_rectangle as *const c_void,
]);
static INK_RECT_ONCE: Once = Once::new();

fn create_ink_rectangle() -> *mut c_void {
    register_vtable_once(&INK_RECT_ONCE, &INK_RECT_VT);
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    Box::into_raw(Box::new(InkRectangleObj {
        vtable: &INK_RECT_VT,
        refs: AtomicU32::new(1),
        rect: Mutex::new(RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        }),
    })) as *mut c_void
}

unsafe extern "win64" fn rect_qi(
    this: *mut InkRectangleObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let iid = std::ptr::read_unaligned(riid);
    if iid == IID_IUnknown || iid == IID_IDispatch || iid == IID_IINK_RECTANGLE {
        (*this).refs.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn rect_add_ref(this: *mut InkRectangleObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn rect_release(this: *mut InkRectangleObj) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
        drop(Box::from_raw(this));
    }
    prev.saturating_sub(1)
}

unsafe extern "win64" fn rect_get_type_info_count(
    _this: *mut InkRectangleObj,
    pctinfo: *mut u32,
) -> HRESULT {
    if pctinfo.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pctinfo, 0);
    S_OK
}

unsafe extern "win64" fn rect_get_type_info(
    _this: *mut InkRectangleObj,
    _i_tinfo: u32,
    _lcid: u32,
    pp_tinfo: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_tinfo);
    E_NOTIMPL
}

unsafe extern "win64" fn rect_get_ids_of_names(
    _this: *mut InkRectangleObj,
    _riid: *const Guid,
    _rgsz_names: *const *const u16,
    _c_names: u32,
    _lcid: u32,
    _rg_disp_id: *mut i32,
) -> HRESULT {
    DISP_E_UNKNOWNNAME
}

unsafe extern "win64" fn rect_invoke(
    _this: *mut InkRectangleObj,
    _disp_id: i32,
    _riid: *const Guid,
    _lcid: u32,
    _flags: u16,
    _params: *mut c_void,
    _result: *mut c_void,
    _excep_info: *mut c_void,
    _arg_err: *mut u32,
) -> HRESULT {
    DISP_E_MEMBERNOTFOUND
}

unsafe extern "win64" fn rect_get_top(this: *mut InkRectangleObj, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let r = (*this).rect.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(out, r.top);
    S_OK
}

unsafe extern "win64" fn rect_put_top(this: *mut InkRectangleObj, v: i32) -> HRESULT {
    (*this).rect.lock().unwrap_or_else(|e| e.into_inner()).top = v;
    S_OK
}

unsafe extern "win64" fn rect_get_left(this: *mut InkRectangleObj, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let r = (*this).rect.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(out, r.left);
    S_OK
}

unsafe extern "win64" fn rect_put_left(this: *mut InkRectangleObj, v: i32) -> HRESULT {
    (*this).rect.lock().unwrap_or_else(|e| e.into_inner()).left = v;
    S_OK
}

unsafe extern "win64" fn rect_get_bottom(this: *mut InkRectangleObj, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let r = (*this).rect.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(out, r.bottom);
    S_OK
}

unsafe extern "win64" fn rect_put_bottom(this: *mut InkRectangleObj, v: i32) -> HRESULT {
    (*this).rect.lock().unwrap_or_else(|e| e.into_inner()).bottom = v;
    S_OK
}

unsafe extern "win64" fn rect_get_right(this: *mut InkRectangleObj, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let r = (*this).rect.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(out, r.right);
    S_OK
}

unsafe extern "win64" fn rect_put_right(this: *mut InkRectangleObj, v: i32) -> HRESULT {
    (*this).rect.lock().unwrap_or_else(|e| e.into_inner()).right = v;
    S_OK
}

unsafe extern "win64" fn rect_get_data(this: *mut InkRectangleObj, out: *mut RECT) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let r = *(*this).rect.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(out, r);
    S_OK
}

// Note: RECT is 16 bytes, passed by hidden pointer on Win64 ABI.
unsafe extern "win64" fn rect_put_data(this: *mut InkRectangleObj, val: *const RECT) -> HRESULT {
    if val.is_null() {
        return E_INVALIDARG;
    }
    let r = std::ptr::read_unaligned(val);
    *(*this).rect.lock().unwrap_or_else(|e| e.into_inner()) = r;
    S_OK
}

unsafe extern "win64" fn rect_get_rectangle(
    this: *mut InkRectangleObj,
    top: *mut i32,
    left: *mut i32,
    bottom: *mut i32,
    right: *mut i32,
) -> HRESULT {
    if top.is_null() || left.is_null() || bottom.is_null() || right.is_null() {
        return E_POINTER;
    }
    let r = *(*this).rect.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(top, r.top);
    std::ptr::write_unaligned(left, r.left);
    std::ptr::write_unaligned(bottom, r.bottom);
    std::ptr::write_unaligned(right, r.right);
    S_OK
}

unsafe extern "win64" fn rect_set_rectangle(
    this: *mut InkRectangleObj,
    top: i32,
    left: i32,
    bottom: i32,
    right: i32,
) -> HRESULT {
    let mut r = (*this).rect.lock().unwrap_or_else(|e| e.into_inner());
    r.top = top;
    r.left = left;
    r.bottom = bottom;
    r.right = right;
    S_OK
}

// ============================================================================
// Class factory & DLL entry points
// ============================================================================

#[derive(Clone, Copy)]
enum InkClass {
    Recognizers,
    Rectangle,
}

#[repr(C)]
struct InkClassFactory {
    vtable: *const SyncVtable<5>,
    refs: AtomicU32,
    kind: InkClass,
}

static CF_VT: SyncVtable<5> = SyncVtable([
    cf_qi as *const c_void,
    cf_add_ref as *const c_void,
    cf_release as *const c_void,
    cf_create_instance as *const c_void,
    cf_lock_server as *const c_void,
]);
static CF_ONCE: Once = Once::new();

unsafe extern "win64" fn cf_qi(
    this: *mut InkClassFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let iid = std::ptr::read_unaligned(riid);
    if iid == IID_IUnknown || iid == IID_IClassFactory {
        (*this).refs.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        return S_OK;
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn cf_add_ref(this: *mut InkClassFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "win64" fn cf_release(this: *mut InkClassFactory) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
        drop(Box::from_raw(this));
    }
    prev.saturating_sub(1)
}

unsafe extern "win64" fn cf_create_instance(
    this: *mut InkClassFactory,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if this.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    match (*this).kind {
        InkClass::Recognizers => {
            let obj = create_ink_recognizers() as *mut InkRecognizersObj;
            let hr = reco_qi(obj, riid, ppv);
            reco_release(obj);
            hr
        }
        InkClass::Rectangle => {
            let obj = create_ink_rectangle() as *mut InkRectangleObj;
            let hr = rect_qi(obj, riid, ppv);
            rect_release(obj);
            hr
        }
    }
}

unsafe extern "win64" fn cf_lock_server(_this: *mut InkClassFactory, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::Relaxed);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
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
    if rclsid.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let clsid = std::ptr::read_unaligned(rclsid);
    let kind = if clsid == CLSID_INK_RECOGNIZERS {
        InkClass::Recognizers
    } else if clsid == CLSID_INK_RECTANGLE {
        InkClass::Rectangle
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    register_vtable_once(&CF_ONCE, &CF_VT);
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let cf = Box::into_raw(Box::new(InkClassFactory {
        vtable: &CF_VT,
        refs: AtomicU32::new(1),
        kind,
    }));
    let hr = cf_qi(cf, riid, ppv);
    cf_release(cf);
    hr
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

    #[test]
    fn ink_recognizers_and_rectangle_com_lifecycle() {
        unsafe {
            // Unknown CLSID returns CLASS_E_CLASSNOTAVAILABLE
            let unknown = Guid::new(1, 2, 3, [4; 8]);
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&unknown, &IID_IClassFactory, &mut cf),
                CLASS_E_CLASSNOTAVAILABLE
            );

            // CLSID_InkRecognizers
            assert_eq!(
                DllGetClassObject(&CLSID_INK_RECOGNIZERS, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert_eq!(DllCanUnloadNow(), S_FALSE);
            let mut recos: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(
                    cf as *mut InkClassFactory,
                    std::ptr::null_mut(),
                    &IID_IINK_RECOGNIZERS,
                    &mut recos
                ),
                S_OK
            );
            let mut count: i32 = -1;
            assert_eq!(reco_get_count(recos as *mut InkRecognizersObj, &mut count), S_OK);
            assert_eq!(count, 0);
            let mut en: *mut c_void = std::ptr::null_mut();
            assert_eq!(reco_get_new_enum(recos as *mut InkRecognizersObj, &mut en), S_OK);
            assert!(!en.is_null());
            let mut fetched: u32 = 99;
            assert_eq!(
                enum_next(en as *mut EmptyEnumVariant, 1, std::ptr::null_mut(), &mut fetched),
                S_FALSE
            );
            assert_eq!(fetched, 0);
            enum_release(en as *mut EmptyEnumVariant);
            reco_release(recos as *mut InkRecognizersObj);
            cf_release(cf as *mut InkClassFactory);

            // CLSID_InkRectangle
            assert_eq!(
                DllGetClassObject(&CLSID_INK_RECTANGLE, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut r_obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(
                    cf as *mut InkClassFactory,
                    std::ptr::null_mut(),
                    &IID_IINK_RECTANGLE,
                    &mut r_obj
                ),
                S_OK
            );
            let r_ptr = r_obj as *mut InkRectangleObj;
            assert_eq!(rect_set_rectangle(r_ptr, 10, 20, 300, 400), S_OK);
            let (mut t, mut l, mut b, mut r) = (0, 0, 0, 0);
            assert_eq!(rect_get_rectangle(r_ptr, &mut t, &mut l, &mut b, &mut r), S_OK);
            assert_eq!((t, l, b, r), (10, 20, 300, 400));
            rect_release(r_ptr);
            cf_release(cf as *mut InkClassFactory);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
