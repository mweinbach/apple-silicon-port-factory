//! D3DX10Core.h device helpers. Feature-level selection follows Wine 12.0-rc2
//! dlls/d3dx10_43/d3dx10_43_main.c (Owen Rudge for CodeWeavers, 2010,
//! LGPL-2.1-or-later). Both calls use this runtime's D3D10.1 SDK version.

use super::texture::{overlap, writable};
use crate::com::{com_call_release, write_null_out};
use crate::dxgi::swapchain::SwapChainDesc;
use crate::kernel32::memory::inaccessible;
use crate::misc::d3d10_1::{D3D10CreateDevice1, D3D10CreateDeviceAndSwapChain1};
use crate::misc::d3d10core::{D3D10_1_SDK_VERSION, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1};
use crate::misc::d3dx9_43::checked_method;
use crate::types::{E_INVALIDARG, HRESULT};
use std::ffi::c_void;
use std::ptr::null_mut;

type Object = *mut c_void;

fn best_level(mut create: impl FnMut(u32) -> HRESULT) -> HRESULT {
    let hr = create(D3D_FEATURE_LEVEL_10_1);
    if hr < 0 {
        create(D3D_FEATURE_LEVEL_10_0)
    } else {
        hr
    }
}

unsafe fn valid_adapter(adapter: Object) -> bool {
    adapter.is_null() || (checked_method(adapter, 1).is_ok() && checked_method(adapter, 2).is_ok())
}

pub unsafe extern "win64" fn D3DX10CreateDevice(
    adapter: Object,
    driver_type: u32,
    software: Object,
    flags: u32,
    out: *mut Object,
) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    write_null_out(out);
    if !valid_adapter(adapter) {
        return E_INVALIDARG;
    }
    let mut device = null_mut();
    let hr = best_level(|level| {
        D3D10CreateDevice1(
            adapter,
            driver_type,
            software,
            flags,
            level,
            D3D10_1_SDK_VERSION,
            &mut device,
        )
    });
    if hr >= 0 {
        if !writable(out) {
            com_call_release(device);
            return E_INVALIDARG;
        }
        out.write_unaligned(device);
    }
    hr
}

pub unsafe extern "win64" fn D3DX10CreateDeviceAndSwapChain(
    adapter: Object,
    driver_type: u32,
    software: Object,
    flags: u32,
    desc: *const SwapChainDesc,
    out_chain: *mut Object,
    out_device: *mut Object,
) -> HRESULT {
    if !writable(out_chain) || !writable(out_device) || overlap(out_chain, out_device) {
        return E_INVALIDARG;
    }
    write_null_out(out_chain);
    write_null_out(out_device);
    if desc.is_null()
        || inaccessible(desc as usize, std::mem::size_of::<SwapChainDesc>(), false).is_some()
        || !valid_adapter(adapter)
    {
        return E_INVALIDARG;
    }
    let snapshot = desc.read_unaligned();
    let mut chain = null_mut();
    let mut device = null_mut();
    let hr = best_level(|level| {
        D3D10CreateDeviceAndSwapChain1(
            adapter,
            driver_type,
            software,
            flags,
            level,
            D3D10_1_SDK_VERSION,
            &snapshot,
            &mut chain,
            &mut device,
        )
    });
    if hr >= 0 {
        if !writable(out_chain) || !writable(out_device) {
            com_call_release(chain);
            com_call_release(device);
            return E_INVALIDARG;
        }
        out_chain.write_unaligned(chain);
        out_device.write_unaligned(device);
    }
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::d3d10core::{device_feature_level, D3D10_DRIVER_TYPE_HARDWARE};
    use crate::types::{E_FAIL, S_OK};

    #[test]
    fn device_preference_is_10_1_then_10_0_only_on_failure() {
        let mut seen = Vec::new();
        for fail in [false, true] {
            seen.clear();
            assert_eq!(
                best_level(|level| {
                    seen.push(level);
                    if fail && seen.len() == 1 {
                        E_FAIL
                    } else {
                        S_OK
                    }
                }),
                S_OK
            );
            assert_eq!(seen, [0xa100, 0xa000][..if fail { 2 } else { 1 }]);
        }
    }

    #[test]
    fn device_output_checks_and_legacy_sdk_range() {
        for sdk in 33..=43 {
            let dll = format!("d3dx10_{sdk}.dll");
            for name in ["D3DX10CreateDevice", "D3DX10CreateDeviceAndSwapChain"] {
                assert_eq!(
                    crate::lookup(&dll, name).is_some(),
                    sdk >= 35,
                    "{dll}!{name}"
                );
            }
        }
        unsafe {
            let mut output = [0xadu8; 10];
            let out = output.as_mut_ptr().add(1).cast::<Object>();
            assert_eq!(
                D3DX10CreateDevice(null_mut(), u32::MAX, null_mut(), 0, out),
                E_INVALIDARG
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!((output[0], output[9]), (0xad, 0xad));
            let mut other = usize::MAX as Object;
            assert_eq!(
                D3DX10CreateDeviceAndSwapChain(
                    null_mut(),
                    0,
                    null_mut(),
                    0,
                    std::ptr::null(),
                    &mut other,
                    out
                ),
                E_INVALIDARG
            );
            assert!(other.is_null());
            assert_eq!(
                D3DX10CreateDeviceAndSwapChain(
                    null_mut(),
                    0,
                    null_mut(),
                    0,
                    std::ptr::null(),
                    out,
                    out
                ),
                E_INVALIDARG
            );
            if d3d12_metal::metal::device().is_some() {
                assert_eq!(
                    D3DX10CreateDevice(null_mut(), D3D10_DRIVER_TYPE_HARDWARE, null_mut(), 0, out),
                    S_OK
                );
                let dev = out.read_unaligned();
                assert_eq!(device_feature_level(dev), Some(D3D_FEATURE_LEVEL_10_1));
                com_call_release(dev);
            }
        }
    }
}
