// Ported from Wine 11.23 dlls/windows.ui.xaml/ (LGPL-2.1-or-later)
//! windows.ui.xaml.dll: WinRT `Windows.UI.ColorHelper` (`IColorHelperStatics`),
//! plus all Wine 11.23 `windows.ui.xaml.spec` exports (`CreateString`, `DeleteString`,
//! `GetStringLen`, `GetStringRawBuffer` forwarded to `combase`, and XAML diagnostics/presenter
//! entry points returning honest `E_NOTIMPL`).

use crate::com::{
    com_call_qi, guid, read_guid, register_vtable_once, write_null_out, Guid,
    IID_IActivationFactory, IID_IAgileObject, IID_IInspectable, IID_IUnknown,
};
use crate::misc::combase::{
    hstring_to_rust, rust_to_hstring, WindowsCreateString, WindowsDeleteString,
    WindowsGetStringLen, WindowsGetStringRawBuffer,
};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::misc::windows_ui::WinRtColor;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

const RC_COLOR_HELPER: &str = "Windows.UI.ColorHelper";

// Exact WinRT IID from Wine 11.23 windows.ui.idl
pub(crate) const IID_IColorHelperStatics: Guid = guid("8504dbea-fb6a-4144-a6c2-33499c9284f5");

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

// ============================================================================
// ColorHelper Activation Factory (IActivationFactory + IColorHelperStatics)
// ============================================================================

#[repr(C)]
struct ColorHelperFactoryObj {
    vtbl_fac: *const usize,
    vtbl_stat: *const usize,
    refcount: AtomicU32,
}

static CH_FAC_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static CH_STAT_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static CH_SINGLETON: OnceLock<usize> = OnceLock::new();

impl ColorHelperFactoryObj {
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
        } else if iid == IID_IColorHelperStatics {
            std::ptr::addr_of_mut!((*this).vtbl_stat) as *mut c_void
        } else {
            return E_NOINTERFACE;
        };
        (*this).refcount.fetch_add(1, Ordering::Relaxed);
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    }
}

unsafe extern "win64" fn ch_fac_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ColorHelperFactoryObj::qi_impl(ColorHelperFactoryObj::from_slot(this, 0), riid, ppv)
}
unsafe extern "win64" fn ch_fac_ar(this: *mut c_void) -> u32 {
    (*ColorHelperFactoryObj::from_slot(this, 0)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn ch_fac_rel(this: *mut c_void) -> u32 {
    (*ColorHelperFactoryObj::from_slot(this, 0))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn ch_stat_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ColorHelperFactoryObj::qi_impl(ColorHelperFactoryObj::from_slot(this, 1), riid, ppv)
}
unsafe extern "win64" fn ch_stat_ar(this: *mut c_void) -> u32 {
    (*ColorHelperFactoryObj::from_slot(this, 1)).refcount.fetch_add(1, Ordering::Relaxed) + 1
}
unsafe extern "win64" fn ch_stat_rel(this: *mut c_void) -> u32 {
    (*ColorHelperFactoryObj::from_slot(this, 1))
        .refcount
        .fetch_sub(1, Ordering::AcqRel)
        .saturating_sub(1)
        .max(1)
}
unsafe extern "win64" fn ch_get_iids(
    _this: *mut c_void,
    count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    write_iids(count, iids, &[IID_IActivationFactory, IID_IColorHelperStatics])
}
unsafe extern "win64" fn ch_get_class_name(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, RC_COLOR_HELPER)
}
unsafe extern "win64" fn ch_get_trust_level(_this: *mut c_void, out: *mut i32) -> HRESULT {
    write_trust_level(out)
}
unsafe extern "win64" fn ch_activate(_this: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    if !out.is_null() {
        write_null_out(out);
    }
    E_NOTIMPL
}
unsafe extern "win64" fn ch_from_argb(
    _this: *mut c_void,
    a: u8,
    r: u8,
    g: u8,
    b: u8,
    out: *mut WinRtColor,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, WinRtColor { a, r, g, b });
    S_OK
}

fn color_helper_factory() -> *mut c_void {
    *CH_SINGLETON.get_or_init(|| {
        let vf = register_vtable_once(&CH_FAC_VTBL, || {
            [
                ch_fac_qi as *const () as usize,
                ch_fac_ar as *const () as usize,
                ch_fac_rel as *const () as usize,
                ch_get_iids as *const () as usize,
                ch_get_class_name as *const () as usize,
                ch_get_trust_level as *const () as usize,
                ch_activate as *const () as usize,
            ]
        });
        let vs = register_vtable_once(&CH_STAT_VTBL, || {
            [
                ch_stat_qi as *const () as usize,
                ch_stat_ar as *const () as usize,
                ch_stat_rel as *const () as usize,
                ch_get_iids as *const () as usize,
                ch_get_class_name as *const () as usize,
                ch_get_trust_level as *const () as usize,
                ch_from_argb as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(ColorHelperFactoryObj {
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
    if class_name == RC_COLOR_HELPER {
        Some(com_call_qi(color_helper_factory(), riid, ppv))
    } else {
        None
    }
}

// ============================================================================
// DLL Exports (matching Wine 11.23 windows.ui.xaml.spec)
// ============================================================================

pub unsafe extern "win64" fn CreateString(
    source_string: LPCWSTR,
    length: u32,
    out: *mut usize,
) -> HRESULT {
    WindowsCreateString(source_string, length, out)
}

pub unsafe extern "win64" fn DeleteString(string: usize) -> HRESULT {
    WindowsDeleteString(string)
}

pub unsafe extern "win64" fn GetStringLen(string: usize) -> u32 {
    WindowsGetStringLen(string)
}

pub unsafe extern "win64" fn GetStringRawBuffer(string: usize, length: *mut u32) -> LPCWSTR {
    WindowsGetStringRawBuffer(string, length)
}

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

pub unsafe extern "win64" fn DllMain(
    _hinst: usize,
    _reason: u32,
    _reserved: *mut c_void,
) -> BOOL {
    1
}

pub unsafe extern "win64" fn CreateXamlUIPresenter(
    _p_host: *mut c_void,
    pp_presenter: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_presenter);
    E_NOTIMPL
}

pub unsafe extern "win64" fn DisableDeferredInvoke() -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn GetDependencyObjectAddress(_obj: *mut c_void) -> usize {
    0
}

pub unsafe extern "win64" fn GetErrorContextIndex() -> u32 {
    0
}

pub unsafe extern "win64" fn GetGlobalModuleParams(_out: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn InitializeXamlDiagnosticsEx(
    _end_point_name: LPCWSTR,
    _pid: u32,
    _wsz_dll_xaml_diagnostics: LPCWSTR,
    _wsz_tap_dll_name: LPCWSTR,
    _tap_clsid: *const u8,
    _wsz_initialization_data: LPCWSTR,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn OverrideXamlMetadataProvider(_provider: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn OverrideXamlResourcePropertyBag(_bag: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot_raw};

    #[test]
    fn color_helper_from_argb_and_string_exports() {
        unsafe {
            let cls = rust_to_hstring(RC_COLOR_HELPER).unwrap();
            let mut fac = std::ptr::null_mut();
            assert_eq!(DllGetActivationFactory(cls, &mut fac), S_OK);
            WindowsDeleteString(cls);

            let mut statics = std::ptr::null_mut();
            assert_eq!(com_call_qi(fac, &IID_IColorHelperStatics, &mut statics), S_OK);
            let mut color = WinRtColor { a: 0, r: 0, g: 0, b: 0 };
            let hr = com_call_slot_raw(
                statics,
                6,
                &[0xFF, 0x12, 0x34, 0x56, &mut color as *mut _ as u64],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            assert_eq!(color, WinRtColor { a: 0xFF, r: 0x12, g: 0x34, b: 0x56 });

            com_call_release(statics);
            com_call_release(fac);

            let utf16: Vec<u16> = "Xaml".encode_utf16().collect();
            let mut hs = 0usize;
            assert_eq!(CreateString(utf16.as_ptr(), utf16.len() as u32, &mut hs), S_OK);
            assert_eq!(GetStringLen(hs), 4);
            let mut len = 0u32;
            let raw = GetStringRawBuffer(hs, &mut len);
            assert_eq!(len, 4);
            assert!(!raw.is_null());
            assert_eq!(DeleteString(hs), S_OK);
        }
    }

    #[test]
    fn exports_present_in_windows_ui_xaml_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "windows_ui_xaml.dll")
            .expect("windows_ui_xaml.dll missing");
        for sym in [
            "CreateString",
            "CreateXamlUIPresenter",
            "DeleteString",
            "DisableDeferredInvoke",
            "DllCanUnloadNow",
            "DllGetActivationFactory",
            "DllGetClassObject",
            "DllMain",
            "GetDependencyObjectAddress",
            "GetErrorContextIndex",
            "GetGlobalModuleParams",
            "GetStringLen",
            "GetStringRawBuffer",
            "InitializeXamlDiagnosticsEx",
            "OverrideXamlMetadataProvider",
            "OverrideXamlResourcePropertyBag",
        ] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
    }
}
