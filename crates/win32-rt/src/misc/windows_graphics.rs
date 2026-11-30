// Ported from Wine 11.23 dlls/windows.graphics/ (LGPL-2.1-or-later)
//! windows.graphics.dll: WinRT `Windows.Graphics.Display.DisplayInformation`
//! (`IDisplayInformationStatics`, `IDisplayInformation`, `IDisplayInformation4`,
//! `IDisplayInformation5`) and `Windows.Graphics.Display.AdvancedColorInfo`
//! (`IAdvancedColorInfo`).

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
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

const RC_DISPLAY_INFORMATION: &str = "Windows.Graphics.Display.DisplayInformation";
const RC_ADVANCED_COLOR_INFO: &str = "Windows.Graphics.Display.AdvancedColorInfo";

// Exact WinRT IIDs from Wine 11.23 windows.graphics.display.idl
pub(crate) const IID_IDisplayInformationStatics: Guid =
    guid("c6a02a6c-d452-44dc-ba07-96f3c6adf9d1");
pub(crate) const IID_IDisplayInformation: Guid = guid("bed112ae-adc3-4dc9-ae65-851f4d7d4799");
pub(crate) const IID_IDisplayInformation4: Guid = guid("c972ce2f-1242-46be-b536-e1aafe9e7acf");
pub(crate) const IID_IDisplayInformation5: Guid = guid("3a5442dc-2cde-4a8d-80d1-21dc5adcc1aa");
pub(crate) const IID_IAdvancedColorInfo: Guid = guid("8797dcfb-b229-4081-ae9a-2cc85e34ad6a");

const DISPLAY_ORIENTATION_LANDSCAPE: u32 = 1;
const RESOLUTION_SCALE_100_PERCENT: i32 = 100;
const ADVANCED_COLOR_KIND_SDR: i32 = 0;

#[repr(C)]
#[derive(Clone, Copy)]
struct WinRtPoint {
    x: f32,
    y: f32,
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
// IAdvancedColorInfo
// ============================================================================

struct AdvancedColorData;
static ADV_COLOR_VTBL: OnceLock<[usize; 17]> = OnceLock::new();

unsafe extern "win64" fn aci_qi(
    this: *mut ComObj<AdvancedColorData>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IInspectable, IID_IAgileObject, IID_IAdvancedColorInfo])
}
unsafe extern "win64" fn aci_get_iids(
    _this: *mut ComObj<AdvancedColorData>,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IAdvancedColorInfo])
}
unsafe extern "win64" fn aci_get_class_name(
    _this: *mut ComObj<AdvancedColorData>,
    out: *mut usize,
) -> HRESULT {
    write_hstring(out, RC_ADVANCED_COLOR_INFO)
}
unsafe extern "win64" fn aci_get_trust_level(
    _this: *mut ComObj<AdvancedColorData>,
    out: *mut i32,
) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn aci_get_kind(
    _this: *mut ComObj<AdvancedColorData>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, ADVANCED_COLOR_KIND_SDR);
    S_OK
}
unsafe extern "win64" fn aci_get_red_primary(
    _this: *mut ComObj<AdvancedColorData>,
    out: *mut WinRtPoint,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, WinRtPoint { x: 0.64, y: 0.33 });
    S_OK
}
unsafe extern "win64" fn aci_get_green_primary(
    _this: *mut ComObj<AdvancedColorData>,
    out: *mut WinRtPoint,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, WinRtPoint { x: 0.30, y: 0.60 });
    S_OK
}
unsafe extern "win64" fn aci_get_blue_primary(
    _this: *mut ComObj<AdvancedColorData>,
    out: *mut WinRtPoint,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, WinRtPoint { x: 0.15, y: 0.06 });
    S_OK
}
unsafe extern "win64" fn aci_get_white_point(
    _this: *mut ComObj<AdvancedColorData>,
    out: *mut WinRtPoint,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, WinRtPoint { x: 0.3127, y: 0.3290 });
    S_OK
}
unsafe extern "win64" fn aci_get_max_luminance(
    _this: *mut ComObj<AdvancedColorData>,
    out: *mut f32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 270.0f32);
    S_OK
}
unsafe extern "win64" fn aci_get_min_luminance(
    _this: *mut ComObj<AdvancedColorData>,
    out: *mut f32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0.05f32);
    S_OK
}
unsafe extern "win64" fn aci_get_max_avg_luminance(
    _this: *mut ComObj<AdvancedColorData>,
    out: *mut f32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 270.0f32);
    S_OK
}
unsafe extern "win64" fn aci_get_sdr_white_level(
    _this: *mut ComObj<AdvancedColorData>,
    out: *mut f32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 80.0f32);
    S_OK
}
unsafe extern "win64" fn aci_is_hdr_metadata_supported(
    _this: *mut ComObj<AdvancedColorData>,
    _format: i32,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn aci_is_kind_available(
    _this: *mut ComObj<AdvancedColorData>,
    kind: i32,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, u8::from(kind == ADVANCED_COLOR_KIND_SDR));
    S_OK
}

unsafe fn create_advanced_color_info() -> *mut c_void {
    let vtbl = register_vtable_once(&ADV_COLOR_VTBL, || {
        [
            aci_qi as *const () as usize,
            com_add_ref::<AdvancedColorData> as *const () as usize,
            com_release::<AdvancedColorData> as *const () as usize,
            aci_get_iids as *const () as usize,
            aci_get_class_name as *const () as usize,
            aci_get_trust_level as *const () as usize,
            aci_get_kind as *const () as usize,
            aci_get_red_primary as *const () as usize,
            aci_get_green_primary as *const () as usize,
            aci_get_blue_primary as *const () as usize,
            aci_get_white_point as *const () as usize,
            aci_get_max_luminance as *const () as usize,
            aci_get_min_luminance as *const () as usize,
            aci_get_max_avg_luminance as *const () as usize,
            aci_get_sdr_white_level as *const () as usize,
            aci_is_hdr_metadata_supported as *const () as usize,
            aci_is_kind_available as *const () as usize,
        ]
    });
    ComObj::new(vtbl, AdvancedColorData) as *mut c_void
}

// ============================================================================
// DisplayInformation (IDisplayInformation + IDisplayInformation4 + IDisplayInformation5)
// ============================================================================

#[repr(C)]
struct DisplayInfoObj {
    vtbl_d1: *const usize,
    vtbl_d4: *const usize,
    vtbl_d5: *const usize,
    refcount: AtomicU32,
    events: EventRegistry,
}

static DI1_VTBL: OnceLock<[usize; 22]> = OnceLock::new();
static DI4_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static DI5_VTBL: OnceLock<[usize; 9]> = OnceLock::new();

impl DisplayInfoObj {
    unsafe fn from_d1(this: *mut c_void) -> *mut Self {
        this as *mut Self
    }
    unsafe fn from_d4(this: *mut c_void) -> *mut Self {
        (this as *mut u8).sub(std::mem::offset_of!(Self, vtbl_d4)) as *mut Self
    }
    unsafe fn from_d5(this: *mut c_void) -> *mut Self {
        (this as *mut u8).sub(std::mem::offset_of!(Self, vtbl_d5)) as *mut Self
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
            || iid == IID_IDisplayInformation
        {
            std::ptr::addr_of_mut!((*this).vtbl_d1) as *mut c_void
        } else if iid == IID_IDisplayInformation4 {
            std::ptr::addr_of_mut!((*this).vtbl_d4) as *mut c_void
        } else if iid == IID_IDisplayInformation5 {
            std::ptr::addr_of_mut!((*this).vtbl_d5) as *mut c_void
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

unsafe extern "win64" fn di1_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    DisplayInfoObj::qi_impl(DisplayInfoObj::from_d1(this), riid, ppv)
}
unsafe extern "win64" fn di1_add_ref(this: *mut c_void) -> u32 {
    (*DisplayInfoObj::from_d1(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn di1_release(this: *mut c_void) -> u32 {
    DisplayInfoObj::release_impl(DisplayInfoObj::from_d1(this))
}
unsafe extern "win64" fn di_get_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(
        count,
        iids,
        &[IID_IDisplayInformation, IID_IDisplayInformation4, IID_IDisplayInformation5],
    )
}
unsafe extern "win64" fn di_get_class_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_DISPLAY_INFORMATION)
}
unsafe extern "win64" fn di_get_trust_level(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn di_get_orientation(_this: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, DISPLAY_ORIENTATION_LANDSCAPE);
    S_OK
}
unsafe extern "win64" fn di_add_event(
    this: *mut c_void,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    (*DisplayInfoObj::from_d1(this)).events.add(handler, token)
}
unsafe extern "win64" fn di_remove_event(this: *mut c_void, token: i64) -> HRESULT {
    (*DisplayInfoObj::from_d1(this)).events.remove(token)
}
unsafe extern "win64" fn di_get_resolution_scale(_this: *mut c_void, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, RESOLUTION_SCALE_100_PERCENT);
    S_OK
}
unsafe extern "win64" fn di_get_dpi(_this: *mut c_void, out: *mut f32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 96.0f32);
    S_OK
}
unsafe extern "win64" fn di_get_stereo_enabled(_this: *mut c_void, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn di_get_color_profile_async(
    _this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn di4_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    DisplayInfoObj::qi_impl(DisplayInfoObj::from_d4(this), riid, ppv)
}
unsafe extern "win64" fn di4_add_ref(this: *mut c_void) -> u32 {
    (*DisplayInfoObj::from_d4(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn di4_release(this: *mut c_void) -> u32 {
    DisplayInfoObj::release_impl(DisplayInfoObj::from_d4(this))
}
unsafe extern "win64" fn di4_get_screen_width(_this: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 1920);
    S_OK
}
unsafe extern "win64" fn di4_get_screen_height(_this: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 1080);
    S_OK
}

unsafe extern "win64" fn di5_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    DisplayInfoObj::qi_impl(DisplayInfoObj::from_d5(this), riid, ppv)
}
unsafe extern "win64" fn di5_add_ref(this: *mut c_void) -> u32 {
    (*DisplayInfoObj::from_d5(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn di5_release(this: *mut c_void) -> u32 {
    DisplayInfoObj::release_impl(DisplayInfoObj::from_d5(this))
}
unsafe extern "win64" fn di5_get_advanced_color_info(
    _this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_advanced_color_info());
    S_OK
}
unsafe extern "win64" fn di5_add_color_changed(
    this: *mut c_void,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    (*DisplayInfoObj::from_d5(this)).events.add(handler, token)
}
unsafe extern "win64" fn di5_remove_color_changed(this: *mut c_void, token: i64) -> HRESULT {
    (*DisplayInfoObj::from_d5(this)).events.remove(token)
}

unsafe fn create_display_info() -> *mut c_void {
    let vtbl_d1 = register_vtable_once(&DI1_VTBL, || {
        [
            di1_qi as *const () as usize,
            di1_add_ref as *const () as usize,
            di1_release as *const () as usize,
            di_get_iids as *const () as usize,
            di_get_class_name as *const () as usize,
            di_get_trust_level as *const () as usize,
            di_get_orientation as *const () as usize,
            di_get_orientation as *const () as usize,
            di_add_event as *const () as usize,
            di_remove_event as *const () as usize,
            di_get_resolution_scale as *const () as usize,
            di_get_dpi as *const () as usize,
            di_get_dpi as *const () as usize,
            di_get_dpi as *const () as usize,
            di_add_event as *const () as usize,
            di_remove_event as *const () as usize,
            di_get_stereo_enabled as *const () as usize,
            di_add_event as *const () as usize,
            di_remove_event as *const () as usize,
            di_get_color_profile_async as *const () as usize,
            di_add_event as *const () as usize,
            di_remove_event as *const () as usize,
        ]
    });
    let vtbl_d4 = register_vtable_once(&DI4_VTBL, || {
        [
            di4_qi as *const () as usize,
            di4_add_ref as *const () as usize,
            di4_release as *const () as usize,
            di_get_iids as *const () as usize,
            di_get_class_name as *const () as usize,
            di_get_trust_level as *const () as usize,
            di4_get_screen_width as *const () as usize,
            di4_get_screen_height as *const () as usize,
        ]
    });
    let vtbl_d5 = register_vtable_once(&DI5_VTBL, || {
        [
            di5_qi as *const () as usize,
            di5_add_ref as *const () as usize,
            di5_release as *const () as usize,
            di_get_iids as *const () as usize,
            di_get_class_name as *const () as usize,
            di_get_trust_level as *const () as usize,
            di5_get_advanced_color_info as *const () as usize,
            di5_add_color_changed as *const () as usize,
            di5_remove_color_changed as *const () as usize,
        ]
    });
    Box::into_raw(Box::new(DisplayInfoObj {
        vtbl_d1,
        vtbl_d4,
        vtbl_d5,
        refcount: AtomicU32::new(1),
        events: EventRegistry::new(),
    })) as *mut c_void
}

// ============================================================================
// DisplayInformation Activation Factory (IActivationFactory + IDisplayInformationStatics)
// ============================================================================

#[repr(C)]
struct DisplayInfoFactory {
    vtbl_factory: *const usize,
    vtbl_statics: *const usize,
    refcount: AtomicU32,
    auto_rotation: AtomicU32,
    events: EventRegistry,
}

static DI_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static DI_STAT_VTBL: OnceLock<[usize; 11]> = OnceLock::new();
static DI_SINGLETON: OnceLock<usize> = OnceLock::new();

impl DisplayInfoFactory {
    unsafe fn from_fac(this: *mut c_void) -> *mut Self {
        this as *mut Self
    }
    unsafe fn from_stat(this: *mut c_void) -> *mut Self {
        (this as *mut u8).sub(std::mem::offset_of!(Self, vtbl_statics)) as *mut Self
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
            std::ptr::addr_of_mut!((*this).vtbl_factory) as *mut c_void
        } else if iid == IID_IDisplayInformationStatics {
            std::ptr::addr_of_mut!((*this).vtbl_statics) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

unsafe extern "win64" fn dif_fac_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    DisplayInfoFactory::qi_impl(DisplayInfoFactory::from_fac(this), riid, ppv)
}
unsafe extern "win64" fn dif_fac_add_ref(this: *mut c_void) -> u32 {
    (*DisplayInfoFactory::from_fac(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn dif_fac_release(this: *mut c_void) -> u32 {
    (*DisplayInfoFactory::from_fac(this))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn dif_get_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IActivationFactory, IID_IDisplayInformationStatics])
}
unsafe extern "win64" fn dif_get_class_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_DISPLAY_INFORMATION)
}
unsafe extern "win64" fn dif_get_trust_level(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn dif_activate(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn dif_stat_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    DisplayInfoFactory::qi_impl(DisplayInfoFactory::from_stat(this), riid, ppv)
}
unsafe extern "win64" fn dif_stat_add_ref(this: *mut c_void) -> u32 {
    (*DisplayInfoFactory::from_stat(this)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn dif_stat_release(this: *mut c_void) -> u32 {
    (*DisplayInfoFactory::from_stat(this))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn dif_get_for_current_view(
    _this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, create_display_info());
    S_OK
}
unsafe extern "win64" fn dif_get_auto_rotation(this: *mut c_void, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let val = (*DisplayInfoFactory::from_stat(this)).auto_rotation.load(Ordering::Relaxed);
    std::ptr::write_unaligned(out, val);
    S_OK
}
unsafe extern "win64" fn dif_put_auto_rotation(this: *mut c_void, value: u32) -> HRESULT {
    (*DisplayInfoFactory::from_stat(this)).auto_rotation.store(value, Ordering::Relaxed);
    S_OK
}
unsafe extern "win64" fn dif_add_invalidated(
    this: *mut c_void,
    handler: *mut c_void,
    token: *mut i64,
) -> HRESULT {
    (*DisplayInfoFactory::from_stat(this)).events.add(handler, token)
}
unsafe extern "win64" fn dif_remove_invalidated(this: *mut c_void, token: i64) -> HRESULT {
    (*DisplayInfoFactory::from_stat(this)).events.remove(token)
}

fn display_info_factory_instance() -> *mut c_void {
    *DI_SINGLETON.get_or_init(|| {
        let vtbl_f = register_vtable_once(&DI_FAC_VTBL, || {
            [
                dif_fac_qi as *const () as usize,
                dif_fac_add_ref as *const () as usize,
                dif_fac_release as *const () as usize,
                dif_get_iids as *const () as usize,
                dif_get_class_name as *const () as usize,
                dif_get_trust_level as *const () as usize,
                dif_activate as *const () as usize,
            ]
        });
        let vtbl_s = register_vtable_once(&DI_STAT_VTBL, || {
            [
                dif_stat_qi as *const () as usize,
                dif_stat_add_ref as *const () as usize,
                dif_stat_release as *const () as usize,
                dif_get_iids as *const () as usize,
                dif_get_class_name as *const () as usize,
                dif_get_trust_level as *const () as usize,
                dif_get_for_current_view as *const () as usize,
                dif_get_auto_rotation as *const () as usize,
                dif_put_auto_rotation as *const () as usize,
                dif_add_invalidated as *const () as usize,
                dif_remove_invalidated as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(DisplayInfoFactory {
            vtbl_factory: vtbl_f,
            vtbl_statics: vtbl_s,
            refcount: AtomicU32::new(1),
            auto_rotation: AtomicU32::new(0),
            events: EventRegistry::new(),
        })) as usize
    }) as *mut c_void
}

pub(crate) unsafe fn try_get_activation_factory(
    class_name: &str,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> Option<HRESULT> {
    if class_name == RC_DISPLAY_INFORMATION {
        Some(com_call_qi(display_info_factory_instance(), riid, ppv))
    } else {
        None
    }
}

// ============================================================================
// DLL Exports (matching Wine 11.23 windows.graphics.spec)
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
    fn display_information_dpi_scale_and_advanced_color() {
        unsafe {
            let cls = rust_to_hstring(RC_DISPLAY_INFORMATION).unwrap();
            let mut fac = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            WindowsDeleteString(cls);

            let mut statics = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_IDisplayInformationStatics, &mut statics), S_OK);

            // put/get_AutoRotationPreferences (slots 8 and 7)
            assert_eq!(com_call_slot(statics, 8, 5, 0, 0), S_OK);
            let mut rot = 0u32;
            assert_eq!(com_call_slot(statics, 7, &mut rot as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(rot, 5);

            // GetForCurrentView (slot 6)
            let mut info = std::ptr::null_mut();
            assert_eq!(com_call_slot(statics, 6, &mut info as *mut _ as u64, 0, 0), S_OK);

            let mut scale = 0i32;
            assert_eq!(com_call_slot(info, 10, &mut scale as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(scale, 100);

            let mut dpi = 0.0f32;
            assert_eq!(com_call_slot(info, 11, &mut dpi as *mut _ as u64, 0, 0), S_OK);
            assert!((dpi - 96.0).abs() < 1e-4);

            // IDisplayInformation5::GetAdvancedColorInfo (slot 6)
            let mut info5 = std::ptr::null_mut();
            assert_eq!(com_call_qi(info, &IID_IDisplayInformation5, &mut info5), S_OK);
            let mut aci = std::ptr::null_mut();
            assert_eq!(com_call_slot(info5, 6, &mut aci as *mut _ as u64, 0, 0), S_OK);

            let mut kind = 99i32;
            assert_eq!(com_call_slot(aci, 6, &mut kind as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(kind, ADVANCED_COLOR_KIND_SDR);

            let mut sdr_nits = 0.0f32;
            assert_eq!(com_call_slot(aci, 14, &mut sdr_nits as *mut _ as u64, 0, 0), S_OK);
            assert!((sdr_nits - 80.0).abs() < 1e-4);

            com_call_release(aci);
            com_call_release(info5);
            com_call_release(info);
            com_call_release(statics);
            com_call_release(fac);
        }
    }

    #[test]
    fn exports_present_in_windows_graphics_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "windows_graphics.dll")
            .expect("windows_graphics.dll missing");
        for sym in ["DllCanUnloadNow", "DllGetActivationFactory", "DllGetClassObject"] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
    }
}
