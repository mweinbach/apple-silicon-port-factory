// Ported from Wine 11.23 dlls/windows.ui/ (LGPL-2.1-or-later)
//! windows.ui.dll: WinRT `Windows.UI.ViewManagement` (`UISettings`, `AccessibilitySettings`,
//! `UIViewSettings`, `InputPane`) and `Windows.UI.Core.CoreWindow`, plus `IWeakReferenceSource` /
//! `IWeakReference` and Wine 11.23 `windows.ui.spec` exports.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_release, guid, qi_helper,
    read_guid, register_vtable_once, write_null_out, ComObj, Guid, IID_IActivationFactory,
    IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::{hstring_to_rust, rust_to_hstring};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

const RC_UI_SETTINGS: &str = "Windows.UI.ViewManagement.UISettings";
const RC_ACCESSIBILITY_SETTINGS: &str = "Windows.UI.ViewManagement.AccessibilitySettings";
const RC_UI_VIEW_SETTINGS: &str = "Windows.UI.ViewManagement.UIViewSettings";
const RC_INPUT_PANE: &str = "Windows.UI.ViewManagement.InputPane";
const RC_CORE_WINDOW: &str = "Windows.UI.Core.CoreWindow";

// Exact WinRT IIDs from Wine 11.23 IDLs
const IID_IWeakReference: Guid = guid("00000037-0000-0000-c000-000000000046");
const IID_IWeakReferenceSource: Guid = guid("00000038-0000-0000-c000-000000000046");

pub(crate) const IID_IUISettings: Guid = guid("85361600-1c63-4627-bcb1-3a89e0bc9c55");
pub(crate) const IID_IUISettings2: Guid = guid("bad82401-2721-44f9-bb91-2bb228be442f");
pub(crate) const IID_IUISettings3: Guid = guid("03021be4-5254-4781-8194-5168f7d06d7b");
pub(crate) const IID_IUISettings4: Guid = guid("52bb3002-919b-4d6b-9b78-8dd66ff4b93b");
pub(crate) const IID_IUISettings5: Guid = guid("5349d588-0cb5-5f05-bd34-706b3231f0bd");
pub(crate) const IID_IAccessibilitySettings: Guid = guid("fe0e8147-c4c0-4562-b962-1327b52ad5b9");
pub(crate) const IID_IUIViewSettingsStatics: Guid = guid("595c97a5-f8f6-41cf-b0fb-aacdb81fd5f6");
pub(crate) const IID_IUIViewSettingsInterop: Guid = guid("3694dbf9-8f68-44be-8ff5-195c98ede8a6");
pub(crate) const IID_IUIViewSettings: Guid = guid("c63657f6-8850-470d-88f8-455e16ea2c26");
pub(crate) const IID_IInputPaneStatics: Guid = guid("95f4af3a-ef47-424a-9741-fd2815eba2bd");
pub(crate) const IID_IInputPaneStatics2: Guid = guid("1b63529b-d9ec-4531-8445-71bab9fb828e");
pub(crate) const IID_IInputPaneInterop: Guid = guid("75cf2c57-9195-4931-8332-f0b409e916af");
pub(crate) const IID_IInputPane: Guid = guid("640ada70-06f3-4c87-a678-9829c9127c28");
pub(crate) const IID_IInputPane2: Guid = guid("8a6b3f26-7090-4793-944c-c3f2cde26276");
pub(crate) const IID_ICoreWindowStatic: Guid = guid("4d239005-3c2a-41b1-9022-536bb9cf93b1");

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WinRtColor {
    pub a: u8,
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WinRtSize {
    width: f32,
    height: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WinRtRect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

// Default Windows 10 Blue AccentPalette from Wine uisettings.c (RGB packed in low 24 bits)
pub(crate) const ACCENT_PALETTE: [u32; 7] = [
    0x00ff_d8a6,
    0x00ed_b976,
    0x00e3_9c42,
    0x00d7_7800,
    0x009e_5a00,
    0x0075_4200,
    0x0042_2600,
];

fn color_from_rgb_dword(c: u32) -> WinRtColor {
    WinRtColor {
        a: 0xFF,
        r: (c & 0xFF) as u8,
        g: ((c >> 8) & 0xFF) as u8,
        b: ((c >> 16) & 0xFF) as u8,
    }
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
// Weak Reference Control Block & IWeakReference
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

static WEAK_REF_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

unsafe extern "win64" fn weak_ref_qi(
    this: *mut ComObj<WeakRefData>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IAgileObject, IID_IWeakReference])
}
unsafe extern "win64" fn weak_ref_resolve(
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
    let vtbl = register_vtable_once(&WEAK_REF_VTBL, || {
        [
            weak_ref_qi as *const () as usize,
            com_add_ref::<WeakRefData> as *const () as usize,
            com_release::<WeakRefData> as *const () as usize,
            weak_ref_resolve as *const () as usize,
        ]
    });
    ComObj::new(vtbl, WeakRefData { ctrl }) as *mut c_void
}

// ============================================================================
// UISettings (IUISettings, IUISettings2..5, IWeakReferenceSource)
// ============================================================================

#[repr(C)]
struct UISettingsObj {
    vtbl_1: *const usize,
    vtbl_2: *const usize,
    vtbl_3: *const usize,
    vtbl_4: *const usize,
    vtbl_5: *const usize,
    vtbl_weak: *const usize,
    ctrl: Arc<WeakControl>,
    events: EventRegistry,
}

static UIS1_VTBL: OnceLock<[usize; 19]> = OnceLock::new();
static UIS2_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static UIS3_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static UIS4_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static UIS5_VTBL: OnceLock<[usize; 9]> = OnceLock::new();
static UIS_WEAK_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

impl UISettingsObj {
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
            || iid == IID_IUISettings
        {
            std::ptr::addr_of_mut!((*this).vtbl_1) as *mut c_void
        } else if iid == IID_IUISettings2 {
            std::ptr::addr_of_mut!((*this).vtbl_2) as *mut c_void
        } else if iid == IID_IUISettings3 {
            std::ptr::addr_of_mut!((*this).vtbl_3) as *mut c_void
        } else if iid == IID_IUISettings4 {
            std::ptr::addr_of_mut!((*this).vtbl_4) as *mut c_void
        } else if iid == IID_IUISettings5 {
            std::ptr::addr_of_mut!((*this).vtbl_5) as *mut c_void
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

macro_rules! uis_iunk {
    ($slot:expr, $qi:ident, $ar:ident, $rel:ident) => {
        unsafe extern "win64" fn $qi(
            this: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            UISettingsObj::qi_impl(UISettingsObj::from_slot(this, $slot), riid, ppv)
        }
        unsafe extern "win64" fn $ar(this: *mut c_void) -> u32 {
            UISettingsObj::add_ref_impl(UISettingsObj::from_slot(this, $slot))
        }
        unsafe extern "win64" fn $rel(this: *mut c_void) -> u32 {
            UISettingsObj::release_impl(UISettingsObj::from_slot(this, $slot))
        }
    };
}

uis_iunk!(0, uis1_qi, uis1_add_ref, uis1_release);
uis_iunk!(1, uis2_qi, uis2_add_ref, uis2_release);
uis_iunk!(2, uis3_qi, uis3_add_ref, uis3_release);
uis_iunk!(3, uis4_qi, uis4_add_ref, uis4_release);
uis_iunk!(4, uis5_qi, uis5_add_ref, uis5_release);
uis_iunk!(5, uis_weak_qi, uis_weak_add_ref, uis_weak_release);

unsafe extern "win64" fn uis_get_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(
        count,
        iids,
        &[IID_IUISettings, IID_IUISettings2, IID_IUISettings3, IID_IUISettings4, IID_IUISettings5],
    )
}
unsafe extern "win64" fn uis_get_class_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_UI_SETTINGS)
}
unsafe extern "win64" fn uis_get_trust_level(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}

unsafe extern "win64" fn uis1_get_hand_preference(_this: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 1);
    S_OK
}
unsafe extern "win64" fn uis1_get_cursor_size(_this: *mut c_void, out: *mut WinRtSize) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, WinRtSize { width: 32.0, height: 32.0 });
    S_OK
}
unsafe extern "win64" fn uis1_get_scrollbar_size(
    _this: *mut c_void,
    out: *mut WinRtSize,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, WinRtSize { width: 17.0, height: 17.0 });
    S_OK
}
unsafe extern "win64" fn uis1_get_message_duration(_this: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 5);
    S_OK
}
unsafe extern "win64" fn uis1_get_animations_enabled(_this: *mut c_void, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 1);
    S_OK
}
unsafe extern "win64" fn uis1_get_caret_browsing(_this: *mut c_void, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn uis1_get_caret_blink_rate(_this: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 530);
    S_OK
}
unsafe extern "win64" fn uis1_get_caret_width(_this: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 1);
    S_OK
}
unsafe extern "win64" fn uis1_get_double_click_time(_this: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 500);
    S_OK
}
unsafe extern "win64" fn uis1_get_mouse_hover_time(_this: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 400);
    S_OK
}
unsafe extern "win64" fn uis1_ui_element_color(
    _this: *mut c_void,
    element: i32,
    out: *mut WinRtColor,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let color = match element {
        0 => WinRtColor { a: 255, r: 153, g: 180, b: 209 },
        1 => WinRtColor { a: 255, r: 0, g: 0, b: 0 },
        2 => WinRtColor { a: 255, r: 240, g: 240, b: 240 },
        3 => WinRtColor { a: 255, r: 0, g: 0, b: 0 },
        4 => WinRtColor { a: 255, r: 0, g: 0, b: 0 },
        5 => WinRtColor { a: 255, r: 109, g: 109, b: 109 },
        6 => WinRtColor { a: 255, r: 0, g: 120, b: 215 },
        7 => WinRtColor { a: 255, r: 255, g: 255, b: 255 },
        8 => WinRtColor { a: 255, r: 0, g: 102, b: 204 },
        9 => WinRtColor { a: 255, r: 191, g: 205, b: 219 },
        10 => WinRtColor { a: 255, r: 0, g: 0, b: 0 },
        11 => WinRtColor { a: 255, r: 255, g: 255, b: 255 },
        12 => WinRtColor { a: 255, r: 0, g: 0, b: 0 },
        1000 => color_from_rgb_dword(ACCENT_PALETTE[3]),
        1001 => WinRtColor { a: 255, r: 0, g: 0, b: 0 },
        1002 => WinRtColor { a: 255, r: 102, g: 102, b: 102 },
        1003 => WinRtColor { a: 255, r: 153, g: 153, b: 153 },
        1004 => WinRtColor { a: 255, r: 255, g: 255, b: 255 },
        1010 | 1011 => WinRtColor { a: 255, r: 255, g: 255, b: 255 },
        _ => WinRtColor { a: 0, r: 0, g: 0, b: 0 },
    };
    std::ptr::write_unaligned(out, color);
    S_OK
}

unsafe extern "win64" fn uis2_get_text_scale_factor(_this: *mut c_void, out: *mut f64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 1.0f64);
    S_OK
}
unsafe extern "win64" fn uis2_add_event(
    this: *mut c_void,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    (*UISettingsObj::from_slot(this, 1)).events.add(handler, token)
}
unsafe extern "win64" fn uis2_remove_event(this: *mut c_void, token: i64) -> HRESULT {
    (*UISettingsObj::from_slot(this, 1)).events.remove(token)
}

unsafe extern "win64" fn uis3_get_color_value(
    _this: *mut c_void,
    color_type: i32,
    out: *mut WinRtColor,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let c = match color_type {
        0 => WinRtColor { a: 255, r: 255, g: 255, b: 255 },
        1 => WinRtColor { a: 255, r: 0, g: 0, b: 0 },
        2 => color_from_rgb_dword(ACCENT_PALETTE[6]),
        3 => color_from_rgb_dword(ACCENT_PALETTE[5]),
        4 => color_from_rgb_dword(ACCENT_PALETTE[4]),
        5 => color_from_rgb_dword(ACCENT_PALETTE[3]),
        6 => color_from_rgb_dword(ACCENT_PALETTE[2]),
        7 => color_from_rgb_dword(ACCENT_PALETTE[1]),
        8 => color_from_rgb_dword(ACCENT_PALETTE[0]),
        9 => WinRtColor { a: 255, r: 215, g: 95, b: 0 },
        _ => return E_INVALIDARG,
    };
    std::ptr::write_unaligned(out, c);
    S_OK
}
unsafe extern "win64" fn uis3_add_event(
    this: *mut c_void,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    (*UISettingsObj::from_slot(this, 2)).events.add(handler, token)
}
unsafe extern "win64" fn uis3_remove_event(this: *mut c_void, token: i64) -> HRESULT {
    (*UISettingsObj::from_slot(this, 2)).events.remove(token)
}

unsafe extern "win64" fn uis4_get_advanced_effects(_this: *mut c_void, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 1);
    S_OK
}
unsafe extern "win64" fn uis4_add_event(
    this: *mut c_void,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    (*UISettingsObj::from_slot(this, 3)).events.add(handler, token)
}
unsafe extern "win64" fn uis4_remove_event(this: *mut c_void, token: i64) -> HRESULT {
    (*UISettingsObj::from_slot(this, 3)).events.remove(token)
}

unsafe extern "win64" fn uis5_get_auto_hide_scrollbars(
    _this: *mut c_void,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn uis5_add_event(
    this: *mut c_void,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    (*UISettingsObj::from_slot(this, 4)).events.add(handler, token)
}
unsafe extern "win64" fn uis5_remove_event(this: *mut c_void, token: i64) -> HRESULT {
    (*UISettingsObj::from_slot(this, 4)).events.remove(token)
}

unsafe extern "win64" fn uis_get_weak_reference(
    this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let obj = &*UISettingsObj::from_slot(this, 5);
    std::ptr::write_unaligned(out, create_weak_ref(Arc::clone(&obj.ctrl)));
    S_OK
}

unsafe fn create_ui_settings() -> *mut c_void {
    let vtbl_1 = register_vtable_once(&UIS1_VTBL, || {
        [
            uis1_qi as *const () as usize,
            uis1_add_ref as *const () as usize,
            uis1_release as *const () as usize,
            uis_get_iids as *const () as usize,
            uis_get_class_name as *const () as usize,
            uis_get_trust_level as *const () as usize,
            uis1_get_hand_preference as *const () as usize,
            uis1_get_cursor_size as *const () as usize,
            uis1_get_scrollbar_size as *const () as usize,
            uis1_get_scrollbar_size as *const () as usize,
            uis1_get_scrollbar_size as *const () as usize,
            uis1_get_message_duration as *const () as usize,
            uis1_get_animations_enabled as *const () as usize,
            uis1_get_caret_browsing as *const () as usize,
            uis1_get_caret_blink_rate as *const () as usize,
            uis1_get_caret_width as *const () as usize,
            uis1_get_double_click_time as *const () as usize,
            uis1_get_mouse_hover_time as *const () as usize,
            uis1_ui_element_color as *const () as usize,
        ]
    });
    let vtbl_2 = register_vtable_once(&UIS2_VTBL, || {
        [
            uis2_qi as *const () as usize,
            uis2_add_ref as *const () as usize,
            uis2_release as *const () as usize,
            uis_get_iids as *const () as usize,
            uis_get_class_name as *const () as usize,
            uis_get_trust_level as *const () as usize,
            uis2_get_text_scale_factor as *const () as usize,
            uis2_add_event as *const () as usize,
            uis2_remove_event as *const () as usize,
        ]
    });
    let vtbl_3 = register_vtable_once(&UIS3_VTBL, || {
        [
            uis3_qi as *const () as usize,
            uis3_add_ref as *const () as usize,
            uis3_release as *const () as usize,
            uis_get_iids as *const () as usize,
            uis_get_class_name as *const () as usize,
            uis_get_trust_level as *const () as usize,
            uis3_get_color_value as *const () as usize,
            uis3_add_event as *const () as usize,
            uis3_remove_event as *const () as usize,
        ]
    });
    let vtbl_4 = register_vtable_once(&UIS4_VTBL, || {
        [
            uis4_qi as *const () as usize,
            uis4_add_ref as *const () as usize,
            uis4_release as *const () as usize,
            uis_get_iids as *const () as usize,
            uis_get_class_name as *const () as usize,
            uis_get_trust_level as *const () as usize,
            uis4_get_advanced_effects as *const () as usize,
            uis4_add_event as *const () as usize,
            uis4_remove_event as *const () as usize,
        ]
    });
    let vtbl_5 = register_vtable_once(&UIS5_VTBL, || {
        [
            uis5_qi as *const () as usize,
            uis5_add_ref as *const () as usize,
            uis5_release as *const () as usize,
            uis_get_iids as *const () as usize,
            uis_get_class_name as *const () as usize,
            uis_get_trust_level as *const () as usize,
            uis5_get_auto_hide_scrollbars as *const () as usize,
            uis5_add_event as *const () as usize,
            uis5_remove_event as *const () as usize,
        ]
    });
    let vtbl_weak = register_vtable_once(&UIS_WEAK_VTBL, || {
        [
            uis_weak_qi as *const () as usize,
            uis_weak_add_ref as *const () as usize,
            uis_weak_release as *const () as usize,
            uis_get_weak_reference as *const () as usize,
        ]
    });

    let raw = Box::into_raw(Box::new(UISettingsObj {
        vtbl_1,
        vtbl_2,
        vtbl_3,
        vtbl_4,
        vtbl_5,
        vtbl_weak,
        ctrl: Arc::new(WeakControl { strong: AtomicU32::new(1), target_ptr: 0 }),
        events: EventRegistry::new(),
    }));
    (*raw).ctrl = Arc::new(WeakControl { strong: AtomicU32::new(1), target_ptr: raw as usize });
    raw as *mut c_void
}

// ============================================================================
// AccessibilitySettings (IAccessibilitySettings)
// ============================================================================

struct AccSettingsData {
    events: EventRegistry,
}

static ACC_VTBL: OnceLock<[usize; 10]> = OnceLock::new();

unsafe extern "win64" fn acc_qi(
    this: *mut ComObj<AccSettingsData>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IAgileObject, IID_IAccessibilitySettings])
}
unsafe extern "win64" fn acc_get_iids(
    _this: *mut ComObj<AccSettingsData>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IAccessibilitySettings])
}
unsafe extern "win64" fn acc_get_class_name(
    _this: *mut ComObj<AccSettingsData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, RC_ACCESSIBILITY_SETTINGS)
}
unsafe extern "win64" fn acc_get_trust_level(
    _this: *mut ComObj<AccSettingsData>,
    out: *mut i32,
) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn acc_get_high_contrast(
    _this: *mut ComObj<AccSettingsData>,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn acc_get_high_contrast_scheme(
    _this: *mut ComObj<AccSettingsData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, "")
}
unsafe extern "win64" fn acc_add_changed(
    this: *mut ComObj<AccSettingsData>,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    ComObj::inner(this).events.add(handler, token)
}
unsafe extern "win64" fn acc_remove_changed(
    this: *mut ComObj<AccSettingsData>,
    token: i64,
) -> HRESULT {
    ComObj::inner(this).events.remove(token)
}

unsafe fn create_accessibility_settings() -> *mut c_void {
    let vtbl = register_vtable_once(&ACC_VTBL, || {
        [
            acc_qi as *const () as usize,
            com_add_ref::<AccSettingsData> as *const () as usize,
            com_release::<AccSettingsData> as *const () as usize,
            acc_get_iids as *const () as usize,
            acc_get_class_name as *const () as usize,
            acc_get_trust_level as *const () as usize,
            acc_get_high_contrast as *const () as usize,
            acc_get_high_contrast_scheme as *const () as usize,
            acc_add_changed as *const () as usize,
            acc_remove_changed as *const () as usize,
        ]
    });
    ComObj::new(vtbl, AccSettingsData { events: EventRegistry::new() }) as *mut c_void
}

// ============================================================================
// UIViewSettings (IUIViewSettings + Statics + Interop)
// ============================================================================

struct UIViewSettingsData;
static UIVS_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

unsafe extern "win64" fn uivs_qi(
    this: *mut ComObj<UIViewSettingsData>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IAgileObject, IID_IUIViewSettings])
}
unsafe extern "win64" fn uivs_get_iids(
    _this: *mut ComObj<UIViewSettingsData>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IUIViewSettings])
}
unsafe extern "win64" fn uivs_get_class_name(
    _this: *mut ComObj<UIViewSettingsData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, RC_UI_VIEW_SETTINGS)
}
unsafe extern "win64" fn uivs_get_trust_level(
    _this: *mut ComObj<UIViewSettingsData>,
    out: *mut i32,
) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn uivs_get_interaction_mode(
    _this: *mut ComObj<UIViewSettingsData>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

unsafe fn create_ui_view_settings() -> *mut c_void {
    let vtbl = register_vtable_once(&UIVS_VTBL, || {
        [
            uivs_qi as *const () as usize,
            com_add_ref::<UIViewSettingsData> as *const () as usize,
            com_release::<UIViewSettingsData> as *const () as usize,
            uivs_get_iids as *const () as usize,
            uivs_get_class_name as *const () as usize,
            uivs_get_trust_level as *const () as usize,
            uivs_get_interaction_mode as *const () as usize,
        ]
    });
    ComObj::new(vtbl, UIViewSettingsData) as *mut c_void
}

// ============================================================================
// InputPane (IInputPane + IInputPane2)
// ============================================================================

#[repr(C)]
struct InputPaneObj {
    vtbl_1: *const usize,
    vtbl_2: *const usize,
    refcount: AtomicU32,
    events: EventRegistry,
}

static IP1_VTBL: OnceLock<[usize; 11]> = OnceLock::new();
static IP2_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

impl InputPaneObj {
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
            || iid == IID_IInputPane
        {
            std::ptr::addr_of_mut!((*this).vtbl_1) as *mut c_void
        } else if iid == IID_IInputPane2 {
            std::ptr::addr_of_mut!((*this).vtbl_2) as *mut c_void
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

unsafe extern "win64" fn ip1_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    InputPaneObj::qi_impl(InputPaneObj::from_slot(this, 0), riid, ppv)
}
unsafe extern "win64" fn ip1_add_ref(this: *mut c_void) -> u32 {
    (*InputPaneObj::from_slot(this, 0)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn ip1_release(this: *mut c_void) -> u32 {
    InputPaneObj::release_impl(InputPaneObj::from_slot(this, 0))
}
unsafe extern "win64" fn ip_get_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IInputPane, IID_IInputPane2])
}
unsafe extern "win64" fn ip_get_class_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_INPUT_PANE)
}
unsafe extern "win64" fn ip_get_trust_level(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn ip1_add_event(
    this: *mut c_void,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    (*InputPaneObj::from_slot(this, 0)).events.add(handler, token)
}
unsafe extern "win64" fn ip1_remove_event(this: *mut c_void, token: i64) -> HRESULT {
    (*InputPaneObj::from_slot(this, 0)).events.remove(token)
}
unsafe extern "win64" fn ip1_get_occluded_rect(_this: *mut c_void, out: *mut WinRtRect) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, WinRtRect { x: 0.0, y: 0.0, width: 0.0, height: 0.0 });
    S_OK
}

unsafe extern "win64" fn ip2_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    InputPaneObj::qi_impl(InputPaneObj::from_slot(this, 1), riid, ppv)
}
unsafe extern "win64" fn ip2_add_ref(this: *mut c_void) -> u32 {
    (*InputPaneObj::from_slot(this, 1)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn ip2_release(this: *mut c_void) -> u32 {
    InputPaneObj::release_impl(InputPaneObj::from_slot(this, 1))
}
unsafe extern "win64" fn ip2_try_show(_this: *mut c_void, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn ip2_try_hide(_this: *mut c_void, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 1);
    S_OK
}

unsafe fn create_input_pane() -> *mut c_void {
    let vtbl_1 = register_vtable_once(&IP1_VTBL, || {
        [
            ip1_qi as *const () as usize,
            ip1_add_ref as *const () as usize,
            ip1_release as *const () as usize,
            ip_get_iids as *const () as usize,
            ip_get_class_name as *const () as usize,
            ip_get_trust_level as *const () as usize,
            ip1_add_event as *const () as usize,
            ip1_remove_event as *const () as usize,
            ip1_add_event as *const () as usize,
            ip1_remove_event as *const () as usize,
            ip1_get_occluded_rect as *const () as usize,
        ]
    });
    let vtbl_2 = register_vtable_once(&IP2_VTBL, || {
        [
            ip2_qi as *const () as usize,
            ip2_add_ref as *const () as usize,
            ip2_release as *const () as usize,
            ip_get_iids as *const () as usize,
            ip_get_class_name as *const () as usize,
            ip_get_trust_level as *const () as usize,
            ip2_try_show as *const () as usize,
            ip2_try_hide as *const () as usize,
        ]
    });
    Box::into_raw(Box::new(InputPaneObj {
        vtbl_1,
        vtbl_2,
        refcount: AtomicU32::new(1),
        events: EventRegistry::new(),
    })) as *mut c_void
}

// ============================================================================
// Activation Factories (UISettings, AccessibilitySettings, UIViewSettings, InputPane, CoreWindow)
// ============================================================================

struct SimpleFactoryData {
    class_name: &'static str,
    activate: unsafe fn() -> *mut c_void,
}

static SIMPLE_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static UIS_FAC_SINGLETON: OnceLock<usize> = OnceLock::new();
static ACC_FAC_SINGLETON: OnceLock<usize> = OnceLock::new();

unsafe extern "win64" fn sfac_qi(
    this: *mut ComObj<SimpleFactoryData>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IAgileObject, IID_IActivationFactory])
}
unsafe extern "win64" fn sfac_release(this: *mut ComObj<SimpleFactoryData>) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    prev.saturating_sub(1).max(1)
}
unsafe extern "win64" fn sfac_get_iids(
    _this: *mut ComObj<SimpleFactoryData>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IActivationFactory])
}
unsafe extern "win64" fn sfac_get_class_name(
    this: *mut ComObj<SimpleFactoryData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, ComObj::inner(this).class_name)
}
unsafe extern "win64" fn sfac_get_trust_level(
    _this: *mut ComObj<SimpleFactoryData>,
    out: *mut i32,
) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn sfac_activate(
    this: *mut ComObj<SimpleFactoryData>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, (ComObj::inner(this).activate)());
    S_OK
}

fn simple_factory_vtbl() -> *const usize {
    register_vtable_once(&SIMPLE_FAC_VTBL, || {
        [
            sfac_qi as *const () as usize,
            com_add_ref::<SimpleFactoryData> as *const () as usize,
            sfac_release as *const () as usize,
            sfac_get_iids as *const () as usize,
            sfac_get_class_name as *const () as usize,
            sfac_get_trust_level as *const () as usize,
            sfac_activate as *const () as usize,
        ]
    })
}

fn uisettings_factory() -> *mut c_void {
    *UIS_FAC_SINGLETON.get_or_init(|| {
        ComObj::new(
            simple_factory_vtbl(),
            SimpleFactoryData { class_name: RC_UI_SETTINGS, activate: create_ui_settings },
        ) as usize
    }) as *mut c_void
}

fn accessibility_factory() -> *mut c_void {
    *ACC_FAC_SINGLETON.get_or_init(|| {
        ComObj::new(
            simple_factory_vtbl(),
            SimpleFactoryData {
                class_name: RC_ACCESSIBILITY_SETTINGS,
                activate: create_accessibility_settings,
            },
        ) as usize
    }) as *mut c_void
}

// UIViewSettings Factory
#[repr(C)]
struct UIVSFactoryObj {
    vtbl_fac: *const usize,
    vtbl_stat: *const usize,
    vtbl_interop: *const usize,
    refcount: AtomicU32,
}

static UIVS_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static UIVS_STAT_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static UIVS_INTEROP_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static UIVS_SINGLETON: OnceLock<usize> = OnceLock::new();

impl UIVSFactoryObj {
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
        } else if iid == IID_IUIViewSettingsStatics {
            std::ptr::addr_of_mut!((*this).vtbl_stat) as *mut c_void
        } else if iid == IID_IUIViewSettingsInterop {
            std::ptr::addr_of_mut!((*this).vtbl_interop) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

macro_rules! uivs_f_iunk {
    ($slot:expr, $qi:ident, $ar:ident, $rel:ident) => {
        unsafe extern "win64" fn $qi(
            this: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            UIVSFactoryObj::qi_impl(UIVSFactoryObj::from_slot(this, $slot), riid, ppv)
        }
        unsafe extern "win64" fn $ar(this: *mut c_void) -> u32 {
            (*UIVSFactoryObj::from_slot(this, $slot)).refcount.fetch_add(1, Ordering::Relaxed) + 1
        }
        unsafe extern "win64" fn $rel(this: *mut c_void) -> u32 {
            (*UIVSFactoryObj::from_slot(this, $slot))
                .refcount
                .fetch_sub(1, Ordering::AcqRel)
                .saturating_sub(1)
                .max(1)
        }
    };
}
uivs_f_iunk!(0, uivsf_fac_qi, uivsf_fac_ar, uivsf_fac_rel);
uivs_f_iunk!(1, uivsf_stat_qi, uivsf_stat_ar, uivsf_stat_rel);
uivs_f_iunk!(2, uivsf_int_qi, uivsf_int_ar, uivsf_int_rel);

unsafe extern "win64" fn uivsf_get_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(
        count,
        iids,
        &[IID_IActivationFactory, IID_IUIViewSettingsStatics, IID_IUIViewSettingsInterop],
    )
}
unsafe extern "win64" fn uivsf_get_class_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_UI_VIEW_SETTINGS)
}
unsafe extern "win64" fn uivsf_get_trust_level(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn uivsf_activate(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn uivsf_get_for_current_view(
    _this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_ui_view_settings());
    S_OK
}
unsafe extern "win64" fn uivsf_get_for_window(
    _this: *mut c_void,
    _hwnd: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let obj = create_ui_view_settings();
    let hr = com_call_qi(obj, &iid, ppv);
    com_call_release(obj);
    hr
}

fn uiviewsettings_factory() -> *mut c_void {
    *UIVS_SINGLETON.get_or_init(|| {
        let vf = register_vtable_once(&UIVS_FAC_VTBL, || {
            [
                uivsf_fac_qi as *const () as usize,
                uivsf_fac_ar as *const () as usize,
                uivsf_fac_rel as *const () as usize,
                uivsf_get_iids as *const () as usize,
                uivsf_get_class_name as *const () as usize,
                uivsf_get_trust_level as *const () as usize,
                uivsf_activate as *const () as usize,
            ]
        });
        let vs = register_vtable_once(&UIVS_STAT_VTBL, || {
            [
                uivsf_stat_qi as *const () as usize,
                uivsf_stat_ar as *const () as usize,
                uivsf_stat_rel as *const () as usize,
                uivsf_get_iids as *const () as usize,
                uivsf_get_class_name as *const () as usize,
                uivsf_get_trust_level as *const () as usize,
                uivsf_get_for_current_view as *const () as usize,
            ]
        });
        let vi = register_vtable_once(&UIVS_INTEROP_VTBL, || {
            [
                uivsf_int_qi as *const () as usize,
                uivsf_int_ar as *const () as usize,
                uivsf_int_rel as *const () as usize,
                uivsf_get_iids as *const () as usize,
                uivsf_get_class_name as *const () as usize,
                uivsf_get_trust_level as *const () as usize,
                uivsf_get_for_window as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(UIVSFactoryObj {
            vtbl_fac: vf,
            vtbl_stat: vs,
            vtbl_interop: vi,
            refcount: AtomicU32::new(1),
        })) as usize
    }) as *mut c_void
}

// InputPane Factory
#[repr(C)]
struct InputPaneFactoryObj {
    vtbl_fac: *const usize,
    vtbl_s1: *const usize,
    vtbl_s2: *const usize,
    vtbl_interop: *const usize,
    refcount: AtomicU32,
}

static IPF_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static IPF_S1_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static IPF_S2_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static IPF_INT_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static IPF_SINGLETON: OnceLock<usize> = OnceLock::new();

impl InputPaneFactoryObj {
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
        } else if iid == IID_IInputPaneStatics {
            std::ptr::addr_of_mut!((*this).vtbl_s1) as *mut c_void
        } else if iid == IID_IInputPaneStatics2 {
            std::ptr::addr_of_mut!((*this).vtbl_s2) as *mut c_void
        } else if iid == IID_IInputPaneInterop {
            std::ptr::addr_of_mut!((*this).vtbl_interop) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

macro_rules! ipf_iunk {
    ($slot:expr, $qi:ident, $ar:ident, $rel:ident) => {
        unsafe extern "win64" fn $qi(
            this: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            InputPaneFactoryObj::qi_impl(InputPaneFactoryObj::from_slot(this, $slot), riid, ppv)
        }
        unsafe extern "win64" fn $ar(this: *mut c_void) -> u32 {
            (*InputPaneFactoryObj::from_slot(this, $slot)).refcount.fetch_add(1, Ordering::Relaxed)
                + 1
        }
        unsafe extern "win64" fn $rel(this: *mut c_void) -> u32 {
            (*InputPaneFactoryObj::from_slot(this, $slot))
                .refcount
                .fetch_sub(1, Ordering::AcqRel)
                .saturating_sub(1)
                .max(1)
        }
    };
}
ipf_iunk!(0, ipf_fac_qi, ipf_fac_ar, ipf_fac_rel);
ipf_iunk!(1, ipf_s1_qi, ipf_s1_ar, ipf_s1_rel);
ipf_iunk!(2, ipf_s2_qi, ipf_s2_ar, ipf_s2_rel);
ipf_iunk!(3, ipf_int_qi, ipf_int_ar, ipf_int_rel);

unsafe extern "win64" fn ipf_get_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(
        count,
        iids,
        &[IID_IActivationFactory, IID_IInputPaneStatics, IID_IInputPaneStatics2, IID_IInputPaneInterop],
    )
}
unsafe extern "win64" fn ipf_get_class_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_INPUT_PANE)
}
unsafe extern "win64" fn ipf_get_trust_level(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn ipf_activate(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn ipf_get_for_current_view(
    _this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_input_pane());
    S_OK
}
unsafe extern "win64" fn ipf_get_for_ui_context(
    _this: *mut c_void,
    _ctx: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_input_pane());
    S_OK
}
unsafe extern "win64" fn ipf_get_for_window(
    _this: *mut c_void,
    _hwnd: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let pane = create_input_pane();
    let hr = com_call_qi(pane, &iid, ppv);
    com_call_release(pane);
    hr
}

fn inputpane_factory() -> *mut c_void {
    *IPF_SINGLETON.get_or_init(|| {
        let vf = register_vtable_once(&IPF_FAC_VTBL, || {
            [
                ipf_fac_qi as *const () as usize,
                ipf_fac_ar as *const () as usize,
                ipf_fac_rel as *const () as usize,
                ipf_get_iids as *const () as usize,
                ipf_get_class_name as *const () as usize,
                ipf_get_trust_level as *const () as usize,
                ipf_activate as *const () as usize,
            ]
        });
        let vs1 = register_vtable_once(&IPF_S1_VTBL, || {
            [
                ipf_s1_qi as *const () as usize,
                ipf_s1_ar as *const () as usize,
                ipf_s1_rel as *const () as usize,
                ipf_get_iids as *const () as usize,
                ipf_get_class_name as *const () as usize,
                ipf_get_trust_level as *const () as usize,
                ipf_get_for_current_view as *const () as usize,
            ]
        });
        let vs2 = register_vtable_once(&IPF_S2_VTBL, || {
            [
                ipf_s2_qi as *const () as usize,
                ipf_s2_ar as *const () as usize,
                ipf_s2_rel as *const () as usize,
                ipf_get_iids as *const () as usize,
                ipf_get_class_name as *const () as usize,
                ipf_get_trust_level as *const () as usize,
                ipf_get_for_ui_context as *const () as usize,
            ]
        });
        let vi = register_vtable_once(&IPF_INT_VTBL, || {
            [
                ipf_int_qi as *const () as usize,
                ipf_int_ar as *const () as usize,
                ipf_int_rel as *const () as usize,
                ipf_get_iids as *const () as usize,
                ipf_get_class_name as *const () as usize,
                ipf_get_trust_level as *const () as usize,
                ipf_get_for_window as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(InputPaneFactoryObj {
            vtbl_fac: vf,
            vtbl_s1: vs1,
            vtbl_s2: vs2,
            vtbl_interop: vi,
            refcount: AtomicU32::new(1),
        })) as usize
    }) as *mut c_void
}

// CoreWindow Factory
#[repr(C)]
struct CoreWindowFactoryObj {
    vtbl_fac: *const usize,
    vtbl_stat: *const usize,
    refcount: AtomicU32,
}

static CWF_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static CWF_STAT_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static CWF_SINGLETON: OnceLock<usize> = OnceLock::new();

impl CoreWindowFactoryObj {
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
        } else if iid == IID_ICoreWindowStatic {
            std::ptr::addr_of_mut!((*this).vtbl_stat) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

unsafe extern "win64" fn cwf_fac_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    CoreWindowFactoryObj::qi_impl(CoreWindowFactoryObj::from_slot(this, 0), riid, ppv)
}
unsafe extern "win64" fn cwf_fac_ar(this: *mut c_void) -> u32 {
    (*CoreWindowFactoryObj::from_slot(this, 0)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn cwf_fac_rel(this: *mut c_void) -> u32 {
    (*CoreWindowFactoryObj::from_slot(this, 0))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn cwf_stat_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    CoreWindowFactoryObj::qi_impl(CoreWindowFactoryObj::from_slot(this, 1), riid, ppv)
}
unsafe extern "win64" fn cwf_stat_ar(this: *mut c_void) -> u32 {
    (*CoreWindowFactoryObj::from_slot(this, 1)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn cwf_stat_rel(this: *mut c_void) -> u32 {
    (*CoreWindowFactoryObj::from_slot(this, 1))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn cwf_get_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IActivationFactory, IID_ICoreWindowStatic])
}
unsafe extern "win64" fn cwf_get_class_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_CORE_WINDOW)
}
unsafe extern "win64" fn cwf_get_trust_level(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn cwf_activate(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn cwf_get_for_current_thread(
    _this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    S_OK
}

fn corewindow_factory() -> *mut c_void {
    *CWF_SINGLETON.get_or_init(|| {
        let vf = register_vtable_once(&CWF_FAC_VTBL, || {
            [
                cwf_fac_qi as *const () as usize,
                cwf_fac_ar as *const () as usize,
                cwf_fac_rel as *const () as usize,
                cwf_get_iids as *const () as usize,
                cwf_get_class_name as *const () as usize,
                cwf_get_trust_level as *const () as usize,
                cwf_activate as *const () as usize,
            ]
        });
        let vs = register_vtable_once(&CWF_STAT_VTBL, || {
            [
                cwf_stat_qi as *const () as usize,
                cwf_stat_ar as *const () as usize,
                cwf_stat_rel as *const () as usize,
                cwf_get_iids as *const () as usize,
                cwf_get_class_name as *const () as usize,
                cwf_get_trust_level as *const () as usize,
                cwf_get_for_current_thread as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(CoreWindowFactoryObj {
            vtbl_fac: vf,
            vtbl_stat: vs,
            refcount: AtomicU32::new(1),
        })) as usize
    }) as *mut c_void
}

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> Option<HRESULT> {
    match class_name {
        RC_UI_SETTINGS => Some(com_call_qi(uisettings_factory(), riid, ppv)),
        RC_ACCESSIBILITY_SETTINGS => Some(com_call_qi(accessibility_factory(), riid, ppv)),
        RC_UI_VIEW_SETTINGS => Some(com_call_qi(uiviewsettings_factory(), riid, ppv)),
        RC_INPUT_PANE => Some(com_call_qi(inputpane_factory(), riid, ppv)),
        RC_CORE_WINDOW => Some(com_call_qi(corewindow_factory(), riid, ppv)),
        _ => None,
    }
}

// ============================================================================
// DLL Exports (matching Wine 11.23 windows.ui.spec)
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

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn CreateControlInput(
    _riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    E_NOTIMPL
}

pub unsafe extern "win64" fn CreateControlInputEx(
    _p_core_window: *mut c_void,
    _riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    E_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot;
    use crate::misc::combase::WindowsDeleteString;

    #[test]
    fn uisettings_colors_scale_and_weak_ref() {
        unsafe {
            let cls = rust_to_hstring(RC_UI_SETTINGS).unwrap();
            let mut fac = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            WindowsDeleteString(cls);

            let mut inst: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(fac, 6, &mut inst as *mut _ as u64, 0, 0), S_OK);
            assert!(!inst.is_null());

            // IUISettings3::GetColorValue (slot 6)
            let mut uis3 = std::ptr::null_mut();
            assert_eq!(com_call_qi(inst, &IID_IUISettings3, &mut uis3), S_OK);

            let mut bg = WinRtColor { a: 0, r: 0, g: 0, b: 0 };
            assert_eq!(com_call_slot(uis3, 6, 0, &mut bg as *mut _ as u64, 0), S_OK);
            assert_eq!(bg, WinRtColor { a: 255, r: 255, g: 255, b: 255 });

            let mut accent = WinRtColor { a: 0, r: 0, g: 0, b: 0 };
            assert_eq!(com_call_slot(uis3, 6, 5, &mut accent as *mut _ as u64, 0), S_OK);
            assert_eq!(accent, WinRtColor { a: 255, r: 0, g: 120, b: 215 });

            // IUISettings2::get_TextScaleFactor (slot 6)
            let mut uis2 = std::ptr::null_mut();
            assert_eq!(com_call_qi(inst, &IID_IUISettings2, &mut uis2), S_OK);
            let mut scale = 0.0f64;
            assert_eq!(com_call_slot(uis2, 6, &mut scale as *mut _ as u64, 0, 0), S_OK);
            assert!((scale - 1.0).abs() < 1e-9);

            // IWeakReferenceSource -> IWeakReference::Resolve
            let mut wrs = std::ptr::null_mut();
            assert_eq!(com_call_qi(inst, &IID_IWeakReferenceSource, &mut wrs), S_OK);
            let mut wr = std::ptr::null_mut();
            assert_eq!(com_call_slot(wrs, 3, &mut wr as *mut _ as u64, 0, 0), S_OK);
            let mut resolved: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    wr,
                    3,
                    &IID_IUISettings as *const Guid as u64,
                    &mut resolved as *mut _ as u64,
                    0,
                ),
                S_OK
            );
            assert!(!resolved.is_null());

            com_call_release(resolved);
            com_call_release(wr);
            com_call_release(wrs);
            com_call_release(uis2);
            com_call_release(uis3);
            com_call_release(inst);
            com_call_release(fac);
        }
    }

    #[test]
    fn uiviewsettings_inputpane_and_corewindow() {
        unsafe {
            let cls = rust_to_hstring(RC_UI_VIEW_SETTINGS).unwrap();
            let mut fac = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            WindowsDeleteString(cls);
            let mut interop = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_IUIViewSettingsInterop, &mut interop), S_OK);
            let mut vs = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    interop,
                    6,
                    0x1000,
                    &IID_IUIViewSettings as *const Guid as u64,
                    &mut vs as *mut _ as u64,
                ),
                S_OK
            );
            let mut mode = 99i32;
            assert_eq!(com_call_slot(vs, 6, &mut mode as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(mode, 0);
            com_call_release(vs);
            com_call_release(interop);
            com_call_release(fac);

            // CoreWindow::GetForCurrentThread -> S_OK + NULL
            let cw_cls = rust_to_hstring(RC_CORE_WINDOW).unwrap();
            let mut cw_fac = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cw_cls, &mut cw_fac), S_OK);
            WindowsDeleteString(cw_cls);
            let mut cw_stat = std::ptr::null_mut();
            assert_eq!(com_call_qi(cw_fac, &IID_ICoreWindowStatic, &mut cw_stat), S_OK);
            let mut cw = 1usize as *mut c_void;
            assert_eq!(com_call_slot(cw_stat, 6, &mut cw as *mut _ as u64, 0, 0), S_OK);
            assert!(cw.is_null());
            com_call_release(cw_stat);
            com_call_release(cw_fac);
        }
    }

    #[test]
    fn exports_present_in_windows_ui_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "windows_ui.dll")
            .expect("windows_ui.dll missing");
        for sym in [
            "DllCanUnloadNow",
            "DllGetActivationFactory",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
            "CreateControlInput",
            "CreateControlInputEx",
        ] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
    }
}
