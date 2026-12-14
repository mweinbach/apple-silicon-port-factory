//! Wine 12.0-rc2 dlls/d3dx10_37/ (LGPL-2.1-or-later).
//! Shared names are listed in port_manifest::d3dx_forwards.

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[(1, "D3DX10CreateReduction")];

mod reduction168;
// @exports D3DX10CreateReduction
pub use reduction168::D3DX10CreateReduction;

pub use super::d3dx10_43::shader::legacy::{
    D3DX10CreateEffectFromFileA, D3DX10CreateEffectFromFileW, D3DX10CreateEffectFromMemory,
    D3DX10CreateEffectFromResourceA, D3DX10CreateEffectFromResourceW,
};
// @exports D3DX10CreateEffectFromFileA D3DX10CreateEffectFromFileW D3DX10CreateEffectFromMemory
// @exports D3DX10CreateEffectFromResourceA D3DX10CreateEffectFromResourceW

// @exports D3DX10DisassembleEffect
pub use super::d3d10::D3D10DisassembleEffect as D3DX10DisassembleEffect;

pub extern "win64" fn D3DX10CheckVersion(d3d: u32, sdk: u32) -> crate::types::BOOL {
    i32::from(d3d == 29 && sdk == 37)
}

// @exports D3DX10DisassembleShader D3DX10ReflectShader
pub use super::d3dx10_39::{D3DX10DisassembleShader, D3DX10ReflectShader};

// August 2007 SDK D3DX10core.h declares UINT WINAPI (ID3D10Device *).
// Microsoft’s June 2010 redistributable includes all five x64 versions
// (33–37). Each reports D3D10 as 1000 without reading the device, including
// SDK 37 at RVA 0x1c4d8. This is independent of ID3D10Device1 feature levels.
#[inline(never)]
pub extern "win64" fn D3DX10GetDriverLevel(_device: *mut std::ffi::c_void) -> u32 {
    1000
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn driver_level_is_the_d3d_generation_only_through_sdk_37() {
        assert_eq!(D3DX10GetDriverLevel(std::ptr::null_mut()), 1000);
        let mut ignored = 0xdeadbeefu32;
        assert_eq!(
            D3DX10GetDriverLevel(std::ptr::addr_of_mut!(ignored).cast()),
            1000
        );
        assert_eq!(ignored, 0xdeadbeef);
        for sdk in 33..=43 {
            let target = crate::lookup(&format!("d3dx10_{sdk}.dll"), "D3DX10GetDriverLevel");
            assert_eq!(target.is_some(), sdk <= 37, "SDK {sdk}");
            if let Some(address) = target {
                let get_level: extern "win64" fn(*mut std::ffi::c_void) -> u32 =
                    unsafe { std::mem::transmute(address) };
                assert_eq!(get_level(std::ptr::null_mut()), 1000, "SDK {sdk}");
            }
        }
    }
}
