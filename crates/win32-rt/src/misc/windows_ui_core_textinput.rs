// Ported from Wine 11.23 dlls/windows.ui.core.textinput/ (LGPL-2.1-or-later)
//! windows.ui.core.textinput.dll: WinRT `Windows.UI.ViewManagement.Core.CoreInputView`
//! (`ICoreInputViewStatics`, `ICoreInputView`..`ICoreInputView4`, `IWeakReferenceSource`,
//! empty `IVectorView<CoreInputViewOcclusion*>`) and
//! `Windows.UI.Text.Core.CoreTextServicesManager` (`ICoreTextServicesManagerStatics`,
//! `ICoreTextServicesManager`, `ICoreTextEditContext`).

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_release, guid, qi_helper,
    read_guid, register_vtable_once, write_null_out, ComObj, Guid, IID_IActivationFactory,
    IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::{hstring_to_rust, rust_to_hstring};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::misc::windows_globalization::{create_language, system_locale_tag};
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const E_BOUNDS: HRESULT = 0x8000_000Bu32 as i32;

const RC_CORE_INPUT_VIEW: &str = "Windows.UI.ViewManagement.Core.CoreInputView";
const RC_CORE_TEXT_SERVICES_MANAGER: &str = "Windows.UI.Text.Core.CoreTextServicesManager";
const RC_CORE_TEXT_EDIT_CONTEXT: &str = "Windows.UI.Text.Core.CoreTextEditContext";

// Exact WinRT IIDs from Wine 11.23 IDLs
const IID_IWeakReference: Guid = guid("00000037-0000-0000-c000-000000000046");
const IID_IWeakReferenceSource: Guid = guid("00000038-0000-0000-c000-000000000046");

pub(crate) const IID_ICoreInputViewStatics: Guid = guid("7d9b97cd-edbe-49cf-a54f-337de052907f");
pub(crate) const IID_ICoreInputView: Guid = guid("c770cd7a-7001-4c32-bf94-25c1f554cbf1");
pub(crate) const IID_ICoreInputView2: Guid = guid("0ed726c1-e09a-4ae8-aedf-dfa4857d1a01");
pub(crate) const IID_ICoreInputView3: Guid = guid("bc941653-3ab9-4849-8f58-46e7f0353cfc");
pub(crate) const IID_ICoreInputView4: Guid = guid("002863d6-d9ef-57eb-8cef-77f6ce1b7ee7");

pub(crate) const IID_ICoreTextServicesManagerStatics: Guid =
    guid("1520a388-e2cf-4d65-aeb9-b32d86fe39b9");
pub(crate) const IID_ICoreTextServicesManager: Guid = guid("c2507d83-6e0a-4a8a-bdf8-1948874854ba");
pub(crate) const IID_ICoreTextEditContext: Guid = guid("bf6608af-4041-47c3-b263-a918eb5eaef2");

// Parameterized IIDs (UUIDv5) for CoreInputViewOcclusion collections
const IID_IVectorView_Occlusion: Guid = guid("e0963578-a246-5680-86d1-27519423e212");
const IID_IIterable_Occlusion: Guid = guid("0a11958b-63da-5566-913a-180550dad26a");
const IID_IIterator_Occlusion: Guid = guid("5bb57354-4f40-5ef3-a5d1-6a6049f905a1");

#[repr(C)]
#[derive(Clone, Copy)]
struct WinRtRect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

unsafe fn write_iids(out_count: *mut u32, out_iids: *mut *mut Guid, list: &[Guid]) -> HRESULT {
    if out_count.is_null() || out_iids.is_null() {
        return E_INVALIDARG;
    }
    let bytes = list.len() * std::mem::size_of::<Guid>();
    let buf = if bytes == 0 {
        std::ptr::null_mut()
    } else {
        let p = CoTaskMemAlloc(bytes);
        if p.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::copy_nonoverlapping(list.as_ptr() as *const u8, p as *mut u8, bytes);
        p as *mut Guid
    };
    std::ptr::write_unaligned(out_count, list.len() as u32);
    std::ptr::write_unaligned(out_iids, buf);
    S_OK
}

unsafe fn write_hstring(out: *mut usize, text: &str) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    match rust_to_hstring(text) {
        Ok(hs) => {
            std::ptr::write_unaligned(out, hs);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe fn write_trust_level(out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

struct EventRegistry {
    next_token: AtomicI64,
    handlers: Mutex<HashMap<i64, usize>>,
}

impl EventRegistry {
    fn new() -> Self {
        Self { next_token: AtomicI64::new(1), handlers: Mutex::new(HashMap::new()) }
    }
    unsafe fn add(&self, handler: *mut c_void, out_token: *mut i64) -> HRESULT {
        if out_token.is_null() {
            return E_POINTER;
        }
        if handler.is_null() {
            return E_INVALIDARG;
        }
        com_call_add_ref(handler);
        let tok = self.next_token.fetch_add(1, Ordering::Relaxed);
        {
            let mut guard = self.handlers.lock().unwrap();
            guard.insert(tok, handler as usize);
        }
        std::ptr::write_unaligned(out_token, tok);
        S_OK
    }
    unsafe fn remove(&self, token: i64) -> HRESULT {
        let removed = {
            let mut guard = self.handlers.lock().unwrap();
            guard.remove(&token)
        };
        if let Some(p) = removed {
            if p != 0 {
                com_call_release(p as *mut c_void);
            }
        }
        S_OK
    }
}

impl Drop for EventRegistry {
    fn drop(&mut self) {
        let mut to_release = Vec::new();
        if let Ok(mut guard) = self.handlers.lock() {
            for (_, v) in guard.drain() {
                if v != 0 {
                    to_release.push(v as *mut c_void);
                }
            }
        }
        for p in to_release {
            unsafe { com_call_release(p) };
        }
    }
}

// ============================================================================
// Weak Reference Support
// ============================================================================

struct WeakControl {
    strong: AtomicU32,
    target_ptr: usize,
}

impl WeakControl {
    fn try_upgrade(&self) -> bool {
        let mut cur = self.strong.load(Ordering::Acquire);
        while cur != 0 {
            match self.strong.compare_exchange_weak(
                cur,
                cur + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(next) => cur = next,
            }
        }
        false
    }
}

struct WeakRefData {
    ctrl: Arc<WeakControl>,
}

static WR_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

unsafe extern "win64" fn wr_qi(
    this: *mut ComObj<WeakRefData>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IAgileObject, IID_IWeakReference])
}
unsafe extern "win64" fn wr_resolve(
    this: *mut ComObj<WeakRefData>,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let ctrl = &ComObj::inner(this).ctrl;
    if !ctrl.try_upgrade() {
        return S_OK;
    }
    let target = ctrl.target_ptr as *mut c_void;
    let hr = com_call_qi(target, &iid, out);
    com_call_release(target);
    hr
}

unsafe fn create_weak_ref(ctrl: Arc<WeakControl>) -> *mut c_void {
    let vtbl = register_vtable_once(&WR_VTBL, || {
        [
            wr_qi as *const () as usize,
            com_add_ref::<WeakRefData> as *const () as usize,
            com_release::<WeakRefData> as *const () as usize,
            wr_resolve as *const () as usize,
        ]
    });
    ComObj::new(vtbl, WeakRefData { ctrl }) as *mut c_void
}

// ============================================================================
// Empty IVectorView<CoreInputViewOcclusion*> / IIterable / IIterator
// ============================================================================

struct EmptyOccIter;
static OCC_ITER_VTBL: OnceLock<[usize; 10]> = OnceLock::new();

unsafe extern "win64" fn occ_iter_qi(
    this: *mut ComObj<EmptyOccIter>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IAgileObject, IID_IIterator_Occlusion])
}
unsafe extern "win64" fn occ_iter_iids(
    _this: *mut ComObj<EmptyOccIter>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IIterator_Occlusion])
}
unsafe extern "win64" fn occ_iter_name(
    _this: *mut ComObj<EmptyOccIter>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, "Windows.Foundation.Collections.IIterator`1<CoreInputViewOcclusion>")
}
unsafe extern "win64" fn occ_iter_trust(
    _this: *mut ComObj<EmptyOccIter>,
    out: *mut i32,
) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn occ_iter_cur(
    _this: *mut ComObj<EmptyOccIter>,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_BOUNDS
}
unsafe extern "win64" fn occ_iter_bool_false(
    _this: *mut ComObj<EmptyOccIter>,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn occ_iter_get_many(
    _this: *mut ComObj<EmptyOccIter>,
    _cap: u32,
    _items: *mut *mut c_void,
    out: *mut u32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

unsafe fn create_empty_occ_iter() -> *mut c_void {
    let vtbl = register_vtable_once(&OCC_ITER_VTBL, || {
        [
            occ_iter_qi as *const () as usize,
            com_add_ref::<EmptyOccIter> as *const () as usize,
            com_release::<EmptyOccIter> as *const () as usize,
            occ_iter_iids as *const () as usize,
            occ_iter_name as *const () as usize,
            occ_iter_trust as *const () as usize,
            occ_iter_cur as *const () as usize,
            occ_iter_bool_false as *const () as usize,
            occ_iter_bool_false as *const () as usize,
            occ_iter_get_many as *const () as usize,
        ]
    });
    ComObj::new(vtbl, EmptyOccIter) as *mut c_void
}

#[repr(C)]
struct EmptyOccVecObj {
    vtbl_vec: *const usize,
    vtbl_iter: *const usize,
    refcount: AtomicU32,
}

static OCC_VEC_VTBL: OnceLock<[usize; 10]> = OnceLock::new();
static OCC_ITERABLE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

impl EmptyOccVecObj {
    unsafe fn from_slot(this: *mut c_void, slot: usize) -> *mut Self {
        (this as *mut u8).sub(slot * std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_IVectorView_Occlusion
        {
            std::ptr::addr_of_mut!((*this).vtbl_vec) as *mut c_void
        } else if iid == IID_IIterable_Occlusion {
            std::ptr::addr_of_mut!((*this).vtbl_iter) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
    unsafe fn release_impl(this: *mut Self) -> u32 {
        let prev = (*this).refcount.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }
}

unsafe extern "win64" fn occ_vec_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    EmptyOccVecObj::qi_impl(EmptyOccVecObj::from_slot(this, 0), riid, ppv)
}
unsafe extern "win64" fn occ_vec_ar(this: *mut c_void) -> u32 {
    (*EmptyOccVecObj::from_slot(this, 0)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn occ_vec_rel(this: *mut c_void) -> u32 {
    EmptyOccVecObj::release_impl(EmptyOccVecObj::from_slot(this, 0))
}
unsafe extern "win64" fn occ_vec_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IVectorView_Occlusion, IID_IIterable_Occlusion])
}
unsafe extern "win64" fn occ_vec_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, "Windows.Foundation.Collections.IVectorView`1<CoreInputViewOcclusion>")
}
unsafe extern "win64" fn occ_vec_trust(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn occ_vec_get_at(
    _this: *mut c_void,
    _idx: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_BOUNDS
}
unsafe extern "win64" fn occ_vec_get_size(_this: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn occ_vec_index_of(
    _this: *mut c_void,
    _val: *mut c_void,
    idx: *mut u32,
    found: *mut u8,
) -> HRESULT {
    if !idx.is_null() {
        std::ptr::write_unaligned(idx, 0);
    }
    if !found.is_null() {
        std::ptr::write_unaligned(found, 0);
    }
    S_OK
}
unsafe extern "win64" fn occ_vec_get_many(
    _this: *mut c_void,
    _start: u32,
    _cap: u32,
    _items: *mut *mut c_void,
    out: *mut u32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

unsafe extern "win64" fn occ_iterable_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    EmptyOccVecObj::qi_impl(EmptyOccVecObj::from_slot(this, 1), riid, ppv)
}
unsafe extern "win64" fn occ_iterable_ar(this: *mut c_void) -> u32 {
    (*EmptyOccVecObj::from_slot(this, 1)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn occ_iterable_rel(this: *mut c_void) -> u32 {
    EmptyOccVecObj::release_impl(EmptyOccVecObj::from_slot(this, 1))
}
unsafe extern "win64" fn occ_iterable_first(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_empty_occ_iter());
    S_OK
}

unsafe fn create_empty_occ_vec() -> *mut c_void {
    let vtbl_vec = register_vtable_once(&OCC_VEC_VTBL, || {
        [
            occ_vec_qi as *const () as usize,
            occ_vec_ar as *const () as usize,
            occ_vec_rel as *const () as usize,
            occ_vec_iids as *const () as usize,
            occ_vec_name as *const () as usize,
            occ_vec_trust as *const () as usize,
            occ_vec_get_at as *const () as usize,
            occ_vec_get_size as *const () as usize,
            occ_vec_index_of as *const () as usize,
            occ_vec_get_many as *const () as usize,
        ]
    });
    let vtbl_iter = register_vtable_once(&OCC_ITERABLE_VTBL, || {
        [
            occ_iterable_qi as *const () as usize,
            occ_iterable_ar as *const () as usize,
            occ_iterable_rel as *const () as usize,
            occ_vec_iids as *const () as usize,
            occ_vec_name as *const () as usize,
            occ_vec_trust as *const () as usize,
            occ_iterable_first as *const () as usize,
        ]
    });
    Box::into_raw(Box::new(EmptyOccVecObj {
        vtbl_vec,
        vtbl_iter,
        refcount: AtomicU32::new(1),
    })) as *mut c_void
}

// ============================================================================
// CoreInputView (ICoreInputView..ICoreInputView4 + IWeakReferenceSource)
// ============================================================================

#[repr(C)]
struct CoreInputViewObj {
    vtbl_1: *const usize,
    vtbl_2: *const usize,
    vtbl_3: *const usize,
    vtbl_4: *const usize,
    vtbl_weak: *const usize,
    ctrl: Arc<WeakControl>,
    events: EventRegistry,
}

static CIV1_VTBL: OnceLock<[usize; 11]> = OnceLock::new();
static CIV2_VTBL: OnceLock<[usize; 11]> = OnceLock::new();
static CIV3_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static CIV4_VTBL: OnceLock<[usize; 10]> = OnceLock::new();
static CIV_WEAK_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

impl CoreInputViewObj {
    unsafe fn from_slot(this: *mut c_void, slot: usize) -> *mut Self {
        (this as *mut u8).sub(slot * std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn add_ref_impl(this: *mut Self) -> u32 {
        (&(*this).ctrl).strong.fetch_add(1, Ordering::Relaxed) + 1
    }
    unsafe fn release_impl(this: *mut Self) -> u32 {
        let prev = (&(*this).ctrl).strong.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            drop(Box::from_raw(this));
            0
        } else {
            prev - 1
        }
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_ICoreInputView
        {
            std::ptr::addr_of_mut!((*this).vtbl_1) as *mut c_void
        } else if iid == IID_ICoreInputView2 {
            std::ptr::addr_of_mut!((*this).vtbl_2) as *mut c_void
        } else if iid == IID_ICoreInputView3 {
            std::ptr::addr_of_mut!((*this).vtbl_3) as *mut c_void
        } else if iid == IID_ICoreInputView4 {
            std::ptr::addr_of_mut!((*this).vtbl_4) as *mut c_void
        } else if iid == IID_IWeakReferenceSource {
            std::ptr::addr_of_mut!((*this).vtbl_weak) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        Self::add_ref_impl(this);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

macro_rules! civ_iunk {
    ($slot:expr, $qi:ident, $ar:ident, $rel:ident) => {
        unsafe extern "win64" fn $qi(
            this: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            CoreInputViewObj::qi_impl(CoreInputViewObj::from_slot(this, $slot), riid, ppv)
        }
        unsafe extern "win64" fn $ar(this: *mut c_void) -> u32 {
            CoreInputViewObj::add_ref_impl(CoreInputViewObj::from_slot(this, $slot))
        }
        unsafe extern "win64" fn $rel(this: *mut c_void) -> u32 {
            CoreInputViewObj::release_impl(CoreInputViewObj::from_slot(this, $slot))
        }
    };
}

civ_iunk!(0, civ1_qi, civ1_ar, civ1_rel);
civ_iunk!(1, civ2_qi, civ2_ar, civ2_rel);
civ_iunk!(2, civ3_qi, civ3_ar, civ3_rel);
civ_iunk!(3, civ4_qi, civ4_ar, civ4_rel);
civ_iunk!(4, civ_weak_qi, civ_weak_ar, civ_weak_rel);

unsafe extern "win64" fn civ_get_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(
        count,
        iids,
        &[IID_ICoreInputView, IID_ICoreInputView2, IID_ICoreInputView3, IID_ICoreInputView4],
    )
}
unsafe extern "win64" fn civ_get_class_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_CORE_INPUT_VIEW)
}
unsafe extern "win64" fn civ_get_trust_level(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}

unsafe extern "win64" fn civ1_add_event(
    this: *mut c_void,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    (*CoreInputViewObj::from_slot(this, 0)).events.add(handler, token)
}
unsafe extern "win64" fn civ1_remove_event(this: *mut c_void, token: i64) -> HRESULT {
    (*CoreInputViewObj::from_slot(this, 0)).events.remove(token)
}
unsafe extern "win64" fn civ1_get_occlusions(
    _this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_empty_occ_vec());
    S_OK
}
unsafe extern "win64" fn civ_bool_true(_this: *mut c_void, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 1);
    S_OK
}
unsafe extern "win64" fn civ_bool_false(_this: *mut c_void, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

unsafe extern "win64" fn civ2_add_event(
    this: *mut c_void,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    (*CoreInputViewObj::from_slot(this, 1)).events.add(handler, token)
}
unsafe extern "win64" fn civ2_remove_event(this: *mut c_void, token: i64) -> HRESULT {
    (*CoreInputViewObj::from_slot(this, 1)).events.remove(token)
}
// Rect is 16 bytes -> Win64 passes by hidden pointer (*const WinRtRect)
unsafe extern "win64" fn civ2_try_transfer_xy_focus(
    _this: *mut c_void,
    _origin: *const WinRtRect,
    _direction: i32,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

unsafe extern "win64" fn civ3_try_show_with_kind(
    _this: *mut c_void,
    _kind: i32,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

unsafe extern "win64" fn civ4_add_event(
    this: *mut c_void,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    (*CoreInputViewObj::from_slot(this, 3)).events.add(handler, token)
}
unsafe extern "win64" fn civ4_remove_event(this: *mut c_void, token: i64) -> HRESULT {
    (*CoreInputViewObj::from_slot(this, 3)).events.remove(token)
}

unsafe extern "win64" fn civ_get_weak_reference(
    this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = &*CoreInputViewObj::from_slot(this, 4);
    std::ptr::write_unaligned(out, create_weak_ref(Arc::clone(&obj.ctrl)));
    S_OK
}

unsafe fn create_core_input_view() -> *mut c_void {
    let v1 = register_vtable_once(&CIV1_VTBL, || {
        [
            civ1_qi as *const () as usize,
            civ1_ar as *const () as usize,
            civ1_rel as *const () as usize,
            civ_get_iids as *const () as usize,
            civ_get_class_name as *const () as usize,
            civ_get_trust_level as *const () as usize,
            civ1_add_event as *const () as usize,
            civ1_remove_event as *const () as usize,
            civ1_get_occlusions as *const () as usize,
            civ_bool_false as *const () as usize,
            civ_bool_true as *const () as usize,
        ]
    });
    let v2 = register_vtable_once(&CIV2_VTBL, || {
        [
            civ2_qi as *const () as usize,
            civ2_ar as *const () as usize,
            civ2_rel as *const () as usize,
            civ_get_iids as *const () as usize,
            civ_get_class_name as *const () as usize,
            civ_get_trust_level as *const () as usize,
            civ2_add_event as *const () as usize,
            civ2_remove_event as *const () as usize,
            civ2_add_event as *const () as usize,
            civ2_remove_event as *const () as usize,
            civ2_try_transfer_xy_focus as *const () as usize,
        ]
    });
    let v3 = register_vtable_once(&CIV3_VTBL, || {
        [
            civ3_qi as *const () as usize,
            civ3_ar as *const () as usize,
            civ3_rel as *const () as usize,
            civ_get_iids as *const () as usize,
            civ_get_class_name as *const () as usize,
            civ_get_trust_level as *const () as usize,
            civ_bool_false as *const () as usize,
            civ3_try_show_with_kind as *const () as usize,
            civ_bool_true as *const () as usize,
        ]
    });
    let v4 = register_vtable_once(&CIV4_VTBL, || {
        [
            civ4_qi as *const () as usize,
            civ4_ar as *const () as usize,
            civ4_rel as *const () as usize,
            civ_get_iids as *const () as usize,
            civ_get_class_name as *const () as usize,
            civ_get_trust_level as *const () as usize,
            civ4_add_event as *const () as usize,
            civ4_remove_event as *const () as usize,
            civ4_add_event as *const () as usize,
            civ4_remove_event as *const () as usize,
        ]
    });
    let vw = register_vtable_once(&CIV_WEAK_VTBL, || {
        [
            civ_weak_qi as *const () as usize,
            civ_weak_ar as *const () as usize,
            civ_weak_rel as *const () as usize,
            civ_get_weak_reference as *const () as usize,
        ]
    });

    let raw = Box::into_raw(Box::new(CoreInputViewObj {
        vtbl_1: v1,
        vtbl_2: v2,
        vtbl_3: v3,
        vtbl_4: v4,
        vtbl_weak: vw,
        ctrl: Arc::new(WeakControl { strong: AtomicU32::new(1), target_ptr: 0 }),
        events: EventRegistry::new(),
    }));
    (*raw).ctrl = Arc::new(WeakControl { strong: AtomicU32::new(1), target_ptr: raw as usize });
    raw as *mut c_void
}

// ============================================================================
// CoreTextEditContext (ICoreTextEditContext)
// ============================================================================

struct EditContextData {
    name: Mutex<String>,
    input_scope: AtomicI32,
    is_read_only: AtomicBool,
    display_policy: AtomicI32,
    events: EventRegistry,
}

static EDIT_CTX_VTBL: OnceLock<[usize; 37]> = OnceLock::new();

unsafe extern "win64" fn ec_qi(
    this: *mut ComObj<EditContextData>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IAgileObject, IID_ICoreTextEditContext])
}
unsafe extern "win64" fn ec_iids(
    _this: *mut ComObj<EditContextData>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_ICoreTextEditContext])
}
unsafe extern "win64" fn ec_class_name(
    _this: *mut ComObj<EditContextData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, RC_CORE_TEXT_EDIT_CONTEXT)
}
unsafe extern "win64" fn ec_trust(_this: *mut ComObj<EditContextData>, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn ec_get_name(
    this: *mut ComObj<EditContextData>,
    out: *mut usize,
) -> HRESULT {
    let s = ComObj::inner(this).name.lock().unwrap().clone();
    write_hstring(out, &s)
}
unsafe extern "win64" fn ec_put_name(this: *mut ComObj<EditContextData>, val: usize) -> HRESULT {
    *ComObj::inner(this).name.lock().unwrap() = hstring_to_rust(val);
    S_OK
}
unsafe extern "win64" fn ec_get_scope(
    this: *mut ComObj<EditContextData>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).input_scope.load(Ordering::Relaxed));
    S_OK
}
unsafe extern "win64" fn ec_put_scope(this: *mut ComObj<EditContextData>, val: i32) -> HRESULT {
    ComObj::inner(this).input_scope.store(val, Ordering::Relaxed);
    S_OK
}
unsafe extern "win64" fn ec_get_ro(this: *mut ComObj<EditContextData>, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(
        out,
        u8::from(ComObj::inner(this).is_read_only.load(Ordering::Relaxed)),
    );
    S_OK
}
unsafe extern "win64" fn ec_put_ro(this: *mut ComObj<EditContextData>, val: u8) -> HRESULT {
    ComObj::inner(this).is_read_only.store(val != 0, Ordering::Relaxed);
    S_OK
}
unsafe extern "win64" fn ec_get_policy(
    this: *mut ComObj<EditContextData>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).display_policy.load(Ordering::Relaxed));
    S_OK
}
unsafe extern "win64" fn ec_put_policy(this: *mut ComObj<EditContextData>, val: i32) -> HRESULT {
    ComObj::inner(this).display_policy.store(val, Ordering::Relaxed);
    S_OK
}
unsafe extern "win64" fn ec_add_event(
    this: *mut ComObj<EditContextData>,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    ComObj::inner(this).events.add(handler, token)
}
unsafe extern "win64" fn ec_remove_event(
    this: *mut ComObj<EditContextData>,
    token: i64,
) -> HRESULT {
    ComObj::inner(this).events.remove(token)
}
unsafe extern "win64" fn ec_notify_noop(_this: *mut ComObj<EditContextData>) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn ec_notify_text_changed(
    _this: *mut ComObj<EditContextData>,
    _modified_range: u64,
    _new_length: i32,
    _new_selection: u64,
) -> HRESULT {
    S_OK
}
unsafe extern "win64" fn ec_notify_selection_changed(
    _this: *mut ComObj<EditContextData>,
    _selection: u64,
) -> HRESULT {
    S_OK
}

unsafe fn create_edit_context() -> *mut c_void {
    let vtbl = register_vtable_once(&EDIT_CTX_VTBL, || {
        [
            ec_qi as *const () as usize,
            com_add_ref::<EditContextData> as *const () as usize,
            com_release::<EditContextData> as *const () as usize,
            ec_iids as *const () as usize,
            ec_class_name as *const () as usize,
            ec_trust as *const () as usize,
            ec_get_name as *const () as usize,
            ec_put_name as *const () as usize,
            ec_get_scope as *const () as usize,
            ec_put_scope as *const () as usize,
            ec_get_ro as *const () as usize,
            ec_put_ro as *const () as usize,
            ec_get_policy as *const () as usize,
            ec_put_policy as *const () as usize,
            ec_add_event as *const () as usize,
            ec_remove_event as *const () as usize,
            ec_add_event as *const () as usize,
            ec_remove_event as *const () as usize,
            ec_add_event as *const () as usize,
            ec_remove_event as *const () as usize,
            ec_add_event as *const () as usize,
            ec_remove_event as *const () as usize,
            ec_add_event as *const () as usize,
            ec_remove_event as *const () as usize,
            ec_add_event as *const () as usize,
            ec_remove_event as *const () as usize,
            ec_add_event as *const () as usize,
            ec_remove_event as *const () as usize,
            ec_add_event as *const () as usize,
            ec_remove_event as *const () as usize,
            ec_add_event as *const () as usize,
            ec_remove_event as *const () as usize,
            ec_notify_noop as *const () as usize,
            ec_notify_noop as *const () as usize,
            ec_notify_text_changed as *const () as usize,
            ec_notify_selection_changed as *const () as usize,
            ec_notify_noop as *const () as usize,
        ]
    });
    ComObj::new(
        vtbl,
        EditContextData {
            name: Mutex::new(String::new()),
            input_scope: AtomicI32::new(0),
            is_read_only: AtomicBool::new(false),
            display_policy: AtomicI32::new(0),
            events: EventRegistry::new(),
        },
    ) as *mut c_void
}

// ============================================================================
// CoreTextServicesManager (ICoreTextServicesManager)
// ============================================================================

struct ServicesMgrData {
    events: EventRegistry,
}

static SVC_MGR_VTBL: OnceLock<[usize; 10]> = OnceLock::new();

unsafe extern "win64" fn sm_qi(
    this: *mut ComObj<ServicesMgrData>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IInspectable, IID_IAgileObject, IID_ICoreTextServicesManager],
    )
}
unsafe extern "win64" fn sm_iids(
    _this: *mut ComObj<ServicesMgrData>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_ICoreTextServicesManager])
}
unsafe extern "win64" fn sm_class_name(
    _this: *mut ComObj<ServicesMgrData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, RC_CORE_TEXT_SERVICES_MANAGER)
}
unsafe extern "win64" fn sm_trust(_this: *mut ComObj<ServicesMgrData>, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn sm_get_input_language(
    _this: *mut ComObj<ServicesMgrData>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let tag = system_locale_tag();
    std::ptr::write_unaligned(out, create_language(&tag));
    S_OK
}
unsafe extern "win64" fn sm_add_lang_changed(
    this: *mut ComObj<ServicesMgrData>,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    ComObj::inner(this).events.add(handler, token)
}
unsafe extern "win64" fn sm_remove_lang_changed(
    this: *mut ComObj<ServicesMgrData>,
    token: i64,
) -> HRESULT {
    ComObj::inner(this).events.remove(token)
}
unsafe extern "win64" fn sm_create_edit_context(
    _this: *mut ComObj<ServicesMgrData>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_edit_context());
    S_OK
}

unsafe fn create_services_manager() -> *mut c_void {
    let vtbl = register_vtable_once(&SVC_MGR_VTBL, || {
        [
            sm_qi as *const () as usize,
            com_add_ref::<ServicesMgrData> as *const () as usize,
            com_release::<ServicesMgrData> as *const () as usize,
            sm_iids as *const () as usize,
            sm_class_name as *const () as usize,
            sm_trust as *const () as usize,
            sm_get_input_language as *const () as usize,
            sm_add_lang_changed as *const () as usize,
            sm_remove_lang_changed as *const () as usize,
            sm_create_edit_context as *const () as usize,
        ]
    });
    ComObj::new(vtbl, ServicesMgrData { events: EventRegistry::new() }) as *mut c_void
}

// ============================================================================
// Activation Factories (CoreInputView, CoreTextServicesManager)
// ============================================================================

#[repr(C)]
struct StaticsFactoryObj {
    vtbl_fac: *const usize,
    vtbl_stat: *const usize,
    refcount: AtomicU32,
    class_name: &'static str,
    statics_iid: Guid,
    get_current: unsafe fn() -> *mut c_void,
}

static SF_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static SF_STAT_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static CIV_FAC_SINGLETON: OnceLock<usize> = OnceLock::new();
static CTSM_FAC_SINGLETON: OnceLock<usize> = OnceLock::new();

impl StaticsFactoryObj {
    unsafe fn from_slot(this: *mut c_void, slot: usize) -> *mut Self {
        (this as *mut u8).sub(slot * std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        let iface = if iid == IID_IUnknown
            || iid == IID_IInspectable
            || iid == IID_IAgileObject
            || iid == IID_IActivationFactory
        {
            std::ptr::addr_of_mut!((*this).vtbl_fac) as *mut c_void
        } else if iid == (*this).statics_iid {
            std::ptr::addr_of_mut!((*this).vtbl_stat) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

unsafe extern "win64" fn sf_fac_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    StaticsFactoryObj::qi_impl(StaticsFactoryObj::from_slot(this, 0), riid, ppv)
}
unsafe extern "win64" fn sf_fac_ar(this: *mut c_void) -> u32 {
    (*StaticsFactoryObj::from_slot(this, 0)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn sf_fac_rel(this: *mut c_void) -> u32 {
    (*StaticsFactoryObj::from_slot(this, 0))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn sf_fac_iids(
    this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    let obj = &*StaticsFactoryObj::from_slot(this, 0);
    write_iids(count, iids, &[IID_IActivationFactory, obj.statics_iid])
}
unsafe extern "win64" fn sf_fac_name(this: *mut c_void, out: *mut usize) -> HRESULT {
    let obj = &*StaticsFactoryObj::from_slot(this, 0);
    write_hstring(out, obj.class_name)
}
unsafe extern "win64" fn sf_trust(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn sf_activate(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn sf_stat_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    StaticsFactoryObj::qi_impl(StaticsFactoryObj::from_slot(this, 1), riid, ppv)
}
unsafe extern "win64" fn sf_stat_ar(this: *mut c_void) -> u32 {
    (*StaticsFactoryObj::from_slot(this, 1)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn sf_stat_rel(this: *mut c_void) -> u32 {
    (*StaticsFactoryObj::from_slot(this, 1))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn sf_stat_iids(
    this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    let obj = &*StaticsFactoryObj::from_slot(this, 1);
    write_iids(count, iids, &[IID_IActivationFactory, obj.statics_iid])
}
unsafe extern "win64" fn sf_stat_name(this: *mut c_void, out: *mut usize) -> HRESULT {
    let obj = &*StaticsFactoryObj::from_slot(this, 1);
    write_hstring(out, obj.class_name)
}
unsafe extern "win64" fn sf_get_for_current_view(
    this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = &*StaticsFactoryObj::from_slot(this, 1);
    std::ptr::write_unaligned(out, (obj.get_current)());
    S_OK
}

fn sf_vtbls() -> (*const usize, *const usize) {
    let vf = register_vtable_once(&SF_FAC_VTBL, || {
        [
            sf_fac_qi as *const () as usize,
            sf_fac_ar as *const () as usize,
            sf_fac_rel as *const () as usize,
            sf_fac_iids as *const () as usize,
            sf_fac_name as *const () as usize,
            sf_trust as *const () as usize,
            sf_activate as *const () as usize,
        ]
    });
    let vs = register_vtable_once(&SF_STAT_VTBL, || {
        [
            sf_stat_qi as *const () as usize,
            sf_stat_ar as *const () as usize,
            sf_stat_rel as *const () as usize,
            sf_stat_iids as *const () as usize,
            sf_stat_name as *const () as usize,
            sf_trust as *const () as usize,
            sf_get_for_current_view as *const () as usize,
        ]
    });
    (vf, vs)
}

fn core_input_view_factory() -> *mut c_void {
    *CIV_FAC_SINGLETON.get_or_init(|| {
        let (vf, vs) = sf_vtbls();
        Box::into_raw(Box::new(StaticsFactoryObj {
            vtbl_fac: vf,
            vtbl_stat: vs,
            refcount: AtomicU32::new(1),
            class_name: RC_CORE_INPUT_VIEW,
            statics_iid: IID_ICoreInputViewStatics,
            get_current: create_core_input_view,
        })) as usize
    }) as *mut c_void
}

fn core_text_services_factory() -> *mut c_void {
    *CTSM_FAC_SINGLETON.get_or_init(|| {
        let (vf, vs) = sf_vtbls();
        Box::into_raw(Box::new(StaticsFactoryObj {
            vtbl_fac: vf,
            vtbl_stat: vs,
            refcount: AtomicU32::new(1),
            class_name: RC_CORE_TEXT_SERVICES_MANAGER,
            statics_iid: IID_ICoreTextServicesManagerStatics,
            get_current: create_services_manager,
        })) as usize
    }) as *mut c_void
}

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> Option<HRESULT> {
    match class_name {
        RC_CORE_INPUT_VIEW => Some(com_call_qi(core_input_view_factory(), riid, ppv)),
        RC_CORE_TEXT_SERVICES_MANAGER => Some(com_call_qi(core_text_services_factory(), riid, ppv)),
        _ => None,
    }
}

// ============================================================================
// DLL Exports (matching Wine 11.23 windows.ui.core.textinput.spec)
// ============================================================================

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

pub unsafe extern "win64" fn DllGetActivationFactory(
    activatable_class_id: usize,
    factory: *mut *mut c_void,
) -> HRESULT {
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    let name = hstring_to_rust(activatable_class_id);
    try_get_activation_factory(&name, &IID_IActivationFactory, factory)
        .unwrap_or(CLASS_E_CLASSNOTAVAILABLE)
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const u8,
    _riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot;
    use crate::misc::combase::WindowsDeleteString;

    #[test]
    fn core_input_view_occlusions_and_interfaces() {
        unsafe {
            let cls = rust_to_hstring(RC_CORE_INPUT_VIEW).unwrap();
            let mut fac = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            WindowsDeleteString(cls);

            let mut statics = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_ICoreInputViewStatics, &mut statics), S_OK);
            let mut civ = std::ptr::null_mut();
            assert_eq!(com_call_slot(statics, 6, &mut civ as *mut _ as u64, 0, 0), S_OK);

            // GetCoreInputViewOcclusions (slot 8) -> empty IVectorView
            let mut occ = std::ptr::null_mut();
            assert_eq!(com_call_slot(civ, 8, &mut occ as *mut _ as u64, 0, 0), S_OK);
            let mut sz = 99u32;
            assert_eq!(com_call_slot(occ, 7, &mut sz as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(sz, 0);

            let mut civ3 = std::ptr::null_mut();
            assert_eq!(com_call_qi(civ, &IID_ICoreInputView3, &mut civ3), S_OK);
            let mut civ4 = std::ptr::null_mut();
            assert_eq!(com_call_qi(civ, &IID_ICoreInputView4, &mut civ4), S_OK);

            com_call_release(civ4);
            com_call_release(civ3);
            com_call_release(occ);
            com_call_release(civ);
            com_call_release(statics);
            com_call_release(fac);
        }
    }

    #[test]
    fn core_text_services_manager_and_edit_context() {
        unsafe {
            let cls = rust_to_hstring(RC_CORE_TEXT_SERVICES_MANAGER).unwrap();
            let mut fac = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            WindowsDeleteString(cls);

            let mut statics = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_ICoreTextServicesManagerStatics, &mut statics), S_OK);
            let mut mgr = std::ptr::null_mut();
            assert_eq!(com_call_slot(statics, 6, &mut mgr as *mut _ as u64, 0, 0), S_OK);

            // get_InputLanguage (slot 6) -> real ILanguage
            let mut lang: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(mgr, 6, &mut lang as *mut _ as u64, 0, 0), S_OK);
            assert!(!lang.is_null());

            // CreateEditContext (slot 9) -> set/get Name
            let mut ctx = std::ptr::null_mut();
            assert_eq!(com_call_slot(mgr, 9, &mut ctx as *mut _ as u64, 0, 0), S_OK);
            let nm = rust_to_hstring("SearchBox").unwrap();
            assert_eq!(com_call_slot(ctx, 7, nm as u64, 0, 0), S_OK);
            WindowsDeleteString(nm);
            let mut got = 0usize;
            assert_eq!(com_call_slot(ctx, 6, &mut got as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(hstring_to_rust(got), "SearchBox");
            WindowsDeleteString(got);

            com_call_release(ctx);
            com_call_release(lang);
            com_call_release(mgr);
            com_call_release(statics);
            com_call_release(fac);
        }
    }

    #[test]
    fn exports_present_in_windows_ui_core_textinput_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "windows_ui_core_textinput.dll")
            .expect("windows_ui_core_textinput.dll missing");
        for sym in ["DllCanUnloadNow", "DllGetActivationFactory", "DllGetClassObject"] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
    }
}
