// Ported from Wine 11.23 dlls/d3d10_1/ (LGPL-2.1-or-later)
//! d3d10_1.dll: Direct3D 10.1 entry points (`D3D10CreateDevice1`,
//! `D3D10CreateDeviceAndSwapChain1`, plus forwarded `d3d10.dll` shader, blob,
//! effect, and stateblock exports).

use crate::com::write_null_out;
use crate::dxgi::swapchain::SwapChainDesc;
use crate::misc::d3d10;
use crate::misc::d3d10core::{self, D3D10_1_SDK_VERSION};
use crate::types::*;
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "D3D10CompileEffectFromMemory",
        ptr: crate::Ptr(d3d10::D3D10CompileEffectFromMemory as *const ()),
    },
    crate::Export {
        name: "D3D10CompileShader",
        ptr: crate::Ptr(d3d10::D3D10CompileShader as *const ()),
    },
    crate::Export {
        name: "D3D10CreateBlob",
        ptr: crate::Ptr(d3d10::D3D10CreateBlob as *const ()),
    },
    crate::Export {
        name: "D3D10CreateEffectFromMemory",
        ptr: crate::Ptr(d3d10::D3D10CreateEffectFromMemory as *const ()),
    },
    crate::Export {
        name: "D3D10CreateEffectPoolFromMemory",
        ptr: crate::Ptr(d3d10::D3D10CreateEffectPoolFromMemory as *const ()),
    },
    crate::Export {
        name: "D3D10CreateStateBlock",
        ptr: crate::Ptr(d3d10::D3D10CreateStateBlock as *const ()),
    },
    crate::Export {
        name: "D3D10DisassembleEffect",
        ptr: crate::Ptr(d3d10::D3D10DisassembleEffect as *const ()),
    },
    crate::Export {
        name: "D3D10DisassembleShader",
        ptr: crate::Ptr(d3d10::D3D10DisassembleShader as *const ()),
    },
    crate::Export {
        name: "D3D10GetGeometryShaderProfile",
        ptr: crate::Ptr(d3d10::D3D10GetGeometryShaderProfile as *const ()),
    },
    crate::Export {
        name: "D3D10GetInputAndOutputSignatureBlob",
        ptr: crate::Ptr(d3d10::D3D10GetInputAndOutputSignatureBlob as *const ()),
    },
    crate::Export {
        name: "D3D10GetInputSignatureBlob",
        ptr: crate::Ptr(d3d10::D3D10GetInputSignatureBlob as *const ()),
    },
    crate::Export {
        name: "D3D10GetOutputSignatureBlob",
        ptr: crate::Ptr(d3d10::D3D10GetOutputSignatureBlob as *const ()),
    },
    crate::Export {
        name: "D3D10GetPixelShaderProfile",
        ptr: crate::Ptr(d3d10::D3D10GetPixelShaderProfile as *const ()),
    },
    crate::Export {
        name: "D3D10GetShaderDebugInfo",
        ptr: crate::Ptr(d3d10::D3D10GetShaderDebugInfo as *const ()),
    },
    crate::Export {
        name: "D3D10GetVersion",
        ptr: crate::Ptr(d3d10::D3D10GetVersion as *const ()),
    },
    crate::Export {
        name: "D3D10GetVertexShaderProfile",
        ptr: crate::Ptr(d3d10::D3D10GetVertexShaderProfile as *const ()),
    },
    crate::Export {
        name: "D3D10PreprocessShader",
        ptr: crate::Ptr(d3d10::D3D10PreprocessShader as *const ()),
    },
    crate::Export {
        name: "D3D10ReflectShader",
        ptr: crate::Ptr(d3d10::D3D10ReflectShader as *const ()),
    },
    crate::Export {
        name: "D3D10RegisterLayers",
        ptr: crate::Ptr(d3d10::D3D10RegisterLayers as *const ()),
    },
    crate::Export {
        name: "D3D10StateBlockMaskDifference",
        ptr: crate::Ptr(d3d10::D3D10StateBlockMaskDifference as *const ()),
    },
    crate::Export {
        name: "D3D10StateBlockMaskDisableAll",
        ptr: crate::Ptr(d3d10::D3D10StateBlockMaskDisableAll as *const ()),
    },
    crate::Export {
        name: "D3D10StateBlockMaskDisableCapture",
        ptr: crate::Ptr(d3d10::D3D10StateBlockMaskDisableCapture as *const ()),
    },
    crate::Export {
        name: "D3D10StateBlockMaskEnableAll",
        ptr: crate::Ptr(d3d10::D3D10StateBlockMaskEnableAll as *const ()),
    },
    crate::Export {
        name: "D3D10StateBlockMaskEnableCapture",
        ptr: crate::Ptr(d3d10::D3D10StateBlockMaskEnableCapture as *const ()),
    },
    crate::Export {
        name: "D3D10StateBlockMaskGetSetting",
        ptr: crate::Ptr(d3d10::D3D10StateBlockMaskGetSetting as *const ()),
    },
    crate::Export {
        name: "D3D10StateBlockMaskIntersect",
        ptr: crate::Ptr(d3d10::D3D10StateBlockMaskIntersect as *const ()),
    },
    crate::Export {
        name: "D3D10StateBlockMaskUnion",
        ptr: crate::Ptr(d3d10::D3D10StateBlockMaskUnion as *const ()),
    },
];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Exported Win64 Functions (`d3d10_1.dll`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn RevertToOldImplementation() -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn D3D10CreateDevice1(
    adapter: *mut c_void,
    driver_type: u32,
    swrast: *mut c_void,
    flags: u32,
    hardware_level: u32,
    sdk_version: u32,
    out_device: *mut *mut c_void,
) -> HRESULT {
    d3d10core::register_names();
    write_null_out(out_device);
    if sdk_version != D3D10_1_SDK_VERSION {
        return E_INVALIDARG;
    }
    if !d3d10core::is_valid_d3d10_feature_level(hardware_level) {
        return E_INVALIDARG;
    }
    if out_device.is_null() {
        return E_INVALIDARG;
    }
    d3d10core::create_d3d10_device_and_swapchain(
        adapter,
        driver_type,
        swrast,
        flags,
        hardware_level,
        std::ptr::null(),
        std::ptr::null_mut(),
        out_device,
    )
}

pub unsafe extern "win64" fn D3D10CreateDeviceAndSwapChain1(
    adapter: *mut c_void,
    driver_type: u32,
    swrast: *mut c_void,
    flags: u32,
    hardware_level: u32,
    sdk_version: u32,
    swapchain_desc: *const SwapChainDesc,
    out_swapchain: *mut *mut c_void,
    out_device: *mut *mut c_void,
) -> HRESULT {
    d3d10core::register_names();
    write_null_out(out_swapchain);
    write_null_out(out_device);
    if sdk_version != D3D10_1_SDK_VERSION {
        return E_INVALIDARG;
    }
    if !d3d10core::is_valid_d3d10_feature_level(hardware_level) {
        return E_INVALIDARG;
    }
    d3d10core::create_d3d10_device_and_swapchain(
        adapter,
        driver_type,
        swrast,
        flags,
        hardware_level,
        swapchain_desc,
        out_swapchain,
        out_device,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;
    use crate::misc::d3d10core::{
        D3D10_BLEND_DESC1, D3D10_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_9_3,
    };

    #[test]
    fn d3d10_1_exports_registered() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name.eq_ignore_ascii_case("d3d10_1.dll"))
            .expect("d3d10_1.dll missing");
        for name in [
            "D3D10CreateDevice1",
            "D3D10CreateDeviceAndSwapChain1",
            "D3D10CreateBlob",
            "D3D10CompileShader",
            "D3D10CreateStateBlock",
            "D3D10StateBlockMaskEnableAll",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == name),
                "d3d10_1.dll missing export {name}"
            );
        }
    }

    #[test]
    fn create_device1_and_swapchain1_flow() {
        unsafe {
            let mut dev: *mut c_void = std::ptr::null_mut();
            // Reject wrong SDK version and unknown feature level
            assert_eq!(
                D3D10CreateDevice1(
                    std::ptr::null_mut(),
                    D3D10_DRIVER_TYPE_HARDWARE,
                    std::ptr::null_mut(),
                    0,
                    D3D_FEATURE_LEVEL_10_1,
                    29,
                    &mut dev,
                ),
                E_INVALIDARG
            );
            assert_eq!(
                D3D10CreateDevice1(
                    std::ptr::null_mut(),
                    D3D10_DRIVER_TYPE_HARDWARE,
                    std::ptr::null_mut(),
                    0,
                    0xB000, // 11_0 not valid for D3D10.1
                    D3D10_1_SDK_VERSION,
                    &mut dev,
                ),
                E_INVALIDARG
            );

            // Create FL 10_1 device + swapchain
            if d3d12_metal::metal::device().is_none() {
                return;
            }
            let sc_desc = SwapChainDesc {
                width: 800,
                height: 600,
                format: 28,
                sample_count: 1,
                buffer_count: 2,
                windowed: TRUE,
                ..Default::default()
            };
            let mut sc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                D3D10CreateDeviceAndSwapChain1(
                    std::ptr::null_mut(),
                    D3D10_DRIVER_TYPE_HARDWARE,
                    std::ptr::null_mut(),
                    0,
                    D3D_FEATURE_LEVEL_10_1,
                    D3D10_1_SDK_VERSION,
                    &sc_desc,
                    &mut sc,
                    &mut dev,
                ),
                S_OK
            );
            assert!(!sc.is_null() && !dev.is_null());

            // Check profile reflects 4_1 on FL 10_1
            assert_eq!(
                crate::strings::from_ansi(d3d10::D3D10GetPixelShaderProfile(dev)),
                "ps_4_1"
            );

            // CreateBlendState1 (slot 99) and GetFeatureLevel (slot 100)
            let vt = *(dev as *const *const usize);
            let create_bs1: unsafe extern "win64" fn(
                *mut c_void,
                *const D3D10_BLEND_DESC1,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(*vt.add(99));
            let get_fl: unsafe extern "win64" fn(*mut c_void) -> u32 =
                std::mem::transmute(*vt.add(100));
            assert_eq!(get_fl(dev), D3D_FEATURE_LEVEL_10_1);

            let mut bd = D3D10_BLEND_DESC1::default();
            bd.independent_blend_enable = TRUE;
            bd.render_target[0].render_target_write_mask = 0x0F;
            let mut bs: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_bs1(dev, &bd, &mut bs), S_OK);
            assert!(!bs.is_null());

            assert_eq!(com_call_release(bs), 0);
            assert_eq!(com_call_release(sc), 0);
            assert_eq!(com_call_release(dev), 0);

            // Also works for FL 9_3
            assert_eq!(
                D3D10CreateDevice1(
                    std::ptr::null_mut(),
                    D3D10_DRIVER_TYPE_HARDWARE,
                    std::ptr::null_mut(),
                    0,
                    D3D_FEATURE_LEVEL_9_3,
                    D3D10_1_SDK_VERSION,
                    &mut dev,
                ),
                S_OK
            );
            assert_eq!(get_fl(dev), D3D_FEATURE_LEVEL_9_3);
            assert_eq!(com_call_release(dev), 0);
        }
    }
}
