// Ported from Wine 11.23 dlls/windowscodecsext/ (LGPL-2.1-or-later)
//! `windowscodecsext.dll`: Windows Imaging Component Extensions (`WICCreateColorTransform_Proxy`,
//! `IWICColorTransform_Initialize_Proxy`, `DllGetClassObject`), backed by `windowscodecs.dll`.

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::{
    com_call_release, com_call_slot, com_call_slot_raw, write_null_out, Guid,
    IID_IWICImagingFactory,
};
use crate::types::*;
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

// Exact vtable slot indices in windowscodecs.rs:
// IWICImagingFactory::CreateColorTransformer = slot 16
// IWICColorTransform::Initialize             = slot 8
const IWICIMAGINGFACTORY_CREATE_COLOR_TRANSFORMER: usize = 16;
const IWICCOLORTRANSFORM_INITIALIZE: usize = 8;

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn WICCreateColorTransform_Proxy(
    pp_ct: *mut *mut c_void,
) -> HRESULT {
    if pp_ct.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_ct);
    let mut factory: *mut c_void = std::ptr::null_mut();
    let iid_bytes = IID_IWICImagingFactory.to_bytes();
    let hr = crate::misc::windowscodecs::create_imaging_factory(&iid_bytes, &mut factory);
    if hr < 0 || factory.is_null() {
        return if hr < 0 { hr } else { E_FAIL };
    }
    let hr2 = com_call_slot(
        factory,
        IWICIMAGINGFACTORY_CREATE_COLOR_TRANSFORMER,
        pp_ct as u64,
        0,
        0,
    );
    com_call_release(factory);
    hr2
}

pub unsafe extern "win64" fn IWICColorTransform_Initialize_Proxy(
    iface: *mut c_void,
    p_bitmap_source: *mut c_void,
    p_ctx_source: *mut c_void,
    p_ctx_dest: *mut c_void,
    pixel_fmt_dest: *const Guid,
) -> HRESULT {
    if iface.is_null() {
        return E_INVALIDARG;
    }
    com_call_slot_raw(
        iface,
        IWICCOLORTRANSFORM_INITIALIZE,
        &[
            p_bitmap_source as u64,
            p_ctx_source as u64,
            p_ctx_dest as u64,
            pixel_fmt_dest as u64,
        ],
    )
    .map(|r| r as HRESULT)
    .unwrap_or(E_FAIL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::guid;

    const GUID_WICPixelFormat32bppBGRA: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc90f");
    const GUID_WICPixelFormat24bppRGB: Guid = guid("6fddc324-4e03-4bfe-b185-3d77768dc90d");

    #[test]
    fn exports_present_in_windowscodecsext_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "windowscodecsext.dll")
            .expect("windowscodecsext.dll registered");
        for sym in [
            "DllGetClassObject",
            "WICCreateColorTransform_Proxy",
            "IWICColorTransform_Initialize_Proxy",
        ] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
    }

    #[test]
    fn create_and_initialize_color_transform_proxy() {
        unsafe {
            assert_eq!(WICCreateColorTransform_Proxy(std::ptr::null_mut()), E_INVALIDARG);
            assert_eq!(
                IWICColorTransform_Initialize_Proxy(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                ),
                E_INVALIDARG
            );

            let mut ct: *mut c_void = std::ptr::null_mut();
            assert_eq!(WICCreateColorTransform_Proxy(&mut ct), S_OK);
            assert!(!ct.is_null());

            // Create a 2x2 BGRA bitmap via windowscodecs factory and initialize color transform to 24bppRGB
            let mut fac: *mut c_void = std::ptr::null_mut();
            let iid_bytes = IID_IWICImagingFactory.to_bytes();
            assert_eq!(crate::misc::windowscodecs::create_imaging_factory(&iid_bytes, &mut fac), S_OK);
            let mut bmp: *mut c_void = std::ptr::null_mut();
            // IWICImagingFactory::CreateBitmap = slot 17 (w, h, fmt, opt, pp)
            assert_eq!(
                com_call_slot_raw(
                    fac,
                    17,
                    &[2, 2, &GUID_WICPixelFormat32bppBGRA as *const Guid as u64, 2, &mut bmp as *mut _ as u64]
                ),
                Some(S_OK as u64)
            );
            assert!(!bmp.is_null());

            assert_eq!(
                IWICColorTransform_Initialize_Proxy(
                    ct,
                    bmp,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &GUID_WICPixelFormat24bppRGB,
                ),
                S_OK
            );

            // Verify transformed pixel format & size
            let (mut w, mut h) = (0u32, 0u32);
            assert_eq!(com_call_slot(ct, 3, &mut w as *mut _ as u64, &mut h as *mut _ as u64, 0), S_OK);
            assert_eq!((w, h), (2, 2));
            let mut fmt = Guid::ZERO;
            assert_eq!(com_call_slot(ct, 4, &mut fmt as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(fmt, GUID_WICPixelFormat24bppRGB);

            com_call_release(bmp);
            com_call_release(fac);
            com_call_release(ct);

            // Unknown CLSID -> CLASS_E_CLASSNOTAVAILABLE
            let mut out: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&Guid::ZERO, &Guid::ZERO, &mut out), CLASS_E_CLASSNOTAVAILABLE);
            assert!(out.is_null());
        }
    }
}
