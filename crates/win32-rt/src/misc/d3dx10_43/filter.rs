//! D3DX10/11FilterTexture. Read the selected source mip of each slice once,
//! then filter each freshly encoded level to produce the next. Microsoft
//! documents BOX as D3DX10_DEFAULT and LINEAR as D3DX11_DEFAULT.
//! <https://learn.microsoft.com/windows/win32/direct3d10/d3dx10filtertexture>
//! <https://learn.microsoft.com/windows/win32/direct3d11/d3dx11filtertexture>

use super::readback::{self, Api};
use super::texture::{resample, validate_filter, Blocks, Texel};
use crate::d3d11::types::{
    bind_flag, cpu_access, misc_flag, usage, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_9_1,
    D3D_FEATURE_LEVEL_9_2, D3D_FEATURE_LEVEL_9_3,
};
use crate::misc::d3d10core::D3D10_TEXTURE2D_DESC as Desc;
use crate::misc::d3dx9_43::image::*;
use crate::types::{E_INVALIDARG, E_NOTIMPL, HRESULT, S_OK};
use std::ffi::c_void;

type Object = *mut c_void;

const LINEAR: u32 = 3;
const BOX: u32 = 5;

enum Action {
    Done,
    GenerateMips,
}

// GenerateMips silently does nothing on unsupported formats and resources.
// Restrict delegation to the mandatory formats at each D3D feature level.
// <https://learn.microsoft.com/windows/win32/api/d3d11/nf-d3d11-id3d11devicecontext-generatemips>
fn auto_level(format: u32) -> Option<u32> {
    const B8G8R8X8_UNORM_SRGB: u32 = 93;
    const R11G11B10_FLOAT: u32 = 26;
    const R8G8B8A8_SNORM: u32 = 31;
    const R16G16_SNORM: u32 = 37;
    const R8G8_SNORM: u32 = 51;
    const R16_SNORM: u32 = 58;
    const R8_SNORM: u32 = 63;
    Some(match format {
        DXGI_FORMAT_R8G8B8A8_UNORM
        | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
        | DXGI_FORMAT_B5G6R5_UNORM
        | DXGI_FORMAT_B8G8R8A8_UNORM
        | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
        | DXGI_FORMAT_B8G8R8X8_UNORM
        | B8G8R8X8_UNORM_SRGB => D3D_FEATURE_LEVEL_9_1,
        DXGI_FORMAT_R16G16B16A16_FLOAT
        | DXGI_FORMAT_R16G16B16A16_UNORM
        | DXGI_FORMAT_R16G16_FLOAT
        | DXGI_FORMAT_R16G16_UNORM
        | DXGI_FORMAT_R32_FLOAT => D3D_FEATURE_LEVEL_9_2,
        DXGI_FORMAT_R32G32B32A32_FLOAT => D3D_FEATURE_LEVEL_9_3,
        DXGI_FORMAT_R16G16B16A16_SNORM
        | DXGI_FORMAT_R32G32_FLOAT
        | DXGI_FORMAT_R10G10B10A2_UNORM
        | R11G11B10_FLOAT
        | R8G8B8A8_SNORM
        | R16G16_SNORM
        | DXGI_FORMAT_R8G8_UNORM
        | R8G8_SNORM
        | DXGI_FORMAT_R16_FLOAT
        | DXGI_FORMAT_R16_UNORM
        | R16_SNORM
        | DXGI_FORMAT_R8_UNORM
        | R8_SNORM
        | DXGI_FORMAT_A8_UNORM => D3D_FEATURE_LEVEL_10_0,
        _ => return None,
    })
}

unsafe fn auto_supported(texture: Object, desc: Desc) -> Result<bool, HRESULT> {
    const REQUIRED: u32 = bind_flag::SHADER_RESOURCE | bind_flag::RENDER_TARGET;
    if desc.usage != usage::DEFAULT
        || desc.cpu_access_flags != 0
        || desc.misc_flags & misc_flag::GENERATE_MIPS == 0
        || desc.bind_flags & REQUIRED != REQUIRED
    {
        return Ok(false);
    }
    match auto_level(desc.format) {
        Some(D3D_FEATURE_LEVEL_9_1) => Ok(true),
        Some(minimum) => Ok(readback::feature_level11(texture)? >= minimum),
        None => Ok(false),
    }
}

unsafe fn filter(api: Api, texture: Object, source: u32, filter: u32) -> Result<Action, HRESULT> {
    if texture.is_null() || matches!(api,Api::Eleven(c) if c.is_null()) {
        return Err(E_INVALIDARG);
    }
    let flags = match (api, filter) {
        (Api::Ten, D3DX_DEFAULT) => BOX,
        _ => validate_filter(filter).map_err(|hr| {
            if hr == D3DERR_INVALIDCALL {
                E_INVALIDARG
            } else {
                hr
            }
        })?,
    };
    let desc = api.describe_resource(texture)?;
    if source >= desc.mip_levels
        || desc.format == DXGI_FORMAT_UNKNOWN
        || desc.usage > usage::STAGING
        || desc.sample_desc.count == 0
        || (desc.sample_desc.count == 1 && desc.sample_desc.quality != 0)
    {
        return Err(E_INVALIDARG);
    }
    if desc.sample_desc.count != 1 {
        log::warn!("D3DX10/11FilterTexture requires resolved multisample data");
        return Err(E_NOTIMPL);
    }
    if source + 1 == desc.mip_levels {
        return Ok(Action::Done);
    }

    // The existing full-resource SRV can only start at mip zero. There
    // is no way to pass explicit kernel or color flags to GenerateMips.
    if matches!(api, Api::Eleven(_))
        && source == 0
        && matches!(filter, LINEAR | D3DX_DEFAULT)
        && auto_supported(texture, desc)?
    {
        return Ok(Action::GenerateMips);
    }

    const READ_WRITE: u32 = cpu_access::READ | cpu_access::WRITE;
    if desc.usage != usage::STAGING || desc.cpu_access_flags != READ_WRITE {
        log::warn!("D3DX10/11FilterTexture needs read/write staging access for DXGI {}, source {source}, filter {filter:#x}, usage {}, access {:#x}", desc.format, desc.usage, desc.cpu_access_flags);
        return Err(E_NOTIMPL);
    }
    // Reject unsupported codecs before acquiring a map, even if the
    // format has a known storage size (for example BC7).
    if Blocks::from_dxgi(desc.format).is_none() {
        Texel::from_dxgi(desc.format)?;
    }
    let info = D3DX10_IMAGE_INFO {
        Width: desc.width,
        Height: desc.height,
        Depth: 1,
        ArraySize: desc.array_size,
        MipLevels: desc.mip_levels,
        MiscFlags: desc.misc_flags,
        Format: desc.format,
        ResourceDimension: D3D11_RESOURCE_DIMENSION_TEXTURE2D,
        ..Default::default()
    };
    let mut writer = api.writer(texture, desc)?;
    let mut reader = api.readback(texture, desc, source + 1)?;
    for slice in 0..desc.array_size {
        let mut prior = reader.read(slice, source)?;
        for level in source + 1..desc.mip_levels {
            prior = resample(&prior, &info, level - 1, &info, level, flags)?;
            writer.write(slice, level, &prior.data)?;
        }
    }
    Ok(Action::Done)
}

pub(super) unsafe fn filter10(texture: Object, src_level: u32, flags: u32) -> HRESULT {
    filter(Api::Ten, texture, src_level, flags)
        .err()
        .unwrap_or(S_OK)
}

// None authorizes the wrapper to issue its checked full-view GenerateMips
// call. Every CPU operation and every error has a definitive HRESULT.
pub(in crate::misc) unsafe fn filter11(
    context: Object,
    texture: Object,
    src_level: u32,
    flags: u32,
) -> Option<HRESULT> {
    match filter(Api::Eleven(context), texture, src_level, flags) {
        Ok(Action::Done) => Some(S_OK),
        Ok(Action::GenerateMips) => None,
        Err(hr) => Some(hr),
    }
}

#[cfg(test)]
mod tests {
    use super::super::readback::tests::Texture;
    use super::*;
    use crate::types::{E_FAIL, E_OUTOFMEMORY};
    use std::ptr::{addr_of_mut, null_mut};

    const BOTH: u32 = cpu_access::READ | cpu_access::WRITE;

    impl Texture {
        fn filter(&self, source: u32, flags: u32) -> Option<HRESULT> {
            let tex = std::ptr::from_ref(self).cast_mut().cast();
            let mut ctx = self.table;
            let result = unsafe {
                if self.eleven {
                    filter11(addr_of_mut!(ctx).cast(), tex, source, flags)
                } else {
                    Some(filter10(tex, source, flags))
                }
            };
            assert!(self.active.get().is_none());
            result
        }
    }

    #[test]
    fn recursive_mips_preserve_pitched_rows_and_isolate_array_slices() {
        for eleven in [false, true] {
            let mut tex = Texture::fixture(eleven, 28, BOTH, 4, 3);
            tex.fill(|sub, x, y| [x as u8 * 40, y as u8 * 20, sub as u8 * 15, 255]);
            let original = tex.plane(0);
            assert_eq!(tex.filter(0, D3DX_DEFAULT), Some(S_OK));
            assert_eq!(tex.plane(0), original);
            assert_eq!(tex.reads.get(), 0b001001);
            assert_eq!(tex.writes.get(), 0b110110);
            assert_eq!(tex.unlocks.get(), 6);
            assert_eq!(tex.device_queries.get(), 0);
            for base in [0, 3] {
                let z = base as u8 * 15;
                assert_eq!(
                    tex.plane(base + 1),
                    [
                        0xcc, 20, 10, z, 255, 100, 10, z, 255, 0xcc, 0xcc, 0xcc, 20, 50, z, 255,
                        100, 50, z, 255, 0xcc, 0xcc, 0xcc
                    ]
                );
                assert_eq!(
                    tex.plane(base + 2),
                    [0xcc, 60, 30, z, 255, 0xcc, 0xcc, 0xcc]
                );
            }
        }
    }

    #[test]
    fn selected_source_and_filter_control_data_and_last_level_needs_no_map() {
        for eleven in [false, true] {
            let mut tex = Texture::fixture(eleven, 28, BOTH, 4, 3);
            tex.fill(|sub, x, y| [(x & 1) as u8 * 100, y as u8 * 50, sub as u8, 255]);
            let original = tex.plane(1);
            assert_eq!(tex.filter(2, LINEAR), Some(S_OK));
            assert_eq!(tex.unlocks.get(), 0);
            assert_eq!(tex.filter(1, 1), Some(S_OK));
            assert_eq!(tex.reads.get(), 0b010010);
            assert_eq!(tex.writes.get(), 0b100100);
            assert_eq!(tex.plane(1), original);
            assert_eq!(&tex.plane(2)[1..5], &[0, 0, 1, 255]);
            assert_eq!(&tex.plane(5)[1..5], &[0, 0, 4, 255]);
            assert_eq!(tex.filter(1, BOX), Some(S_OK));
            assert_eq!(&tex.plane(2)[1..5], &[50, 25, 1, 255]);
        }
    }

    #[test]
    fn bc1_mip_tail_decodes_and_reencodes_even_below_block_extent() {
        use crate::misc::d3dx9_43::dxt::dxt_pixel;
        for eleven in [false, true] {
            let mut tex = Texture::fixture(eleven, DXGI_FORMAT_BC1_UNORM, BOTH, 4, 3);
            for sub in [0, 3] {
                tex.planes.get_mut()[sub][1..9].copy_from_slice(&[0, 0xf8, 0, 0, 0, 0, 0, 0]);
            }
            assert_eq!(tex.filter(0, LINEAR), Some(S_OK));
            for sub in [1, 2, 4, 5] {
                let bytes = tex.plane(sub);
                assert_eq!(dxt_pixel(D3DFMT_DXT1, &bytes[1..9], 0), [1., 0., 0., 1.]);
                assert_eq!(bytes[0], 0xcc);
                assert_eq!(&bytes[9..], &[0xcc; 3]);
            }
        }
    }

    #[test]
    fn malformed_descriptors_filters_and_maps_never_report_success() {
        for eleven in [false, true] {
            let mut tex = Texture::fixture(eleven, 28, BOTH, 4, 3);
            let original = tex.plane(1);
            assert_eq!(tex.filter(3, LINEAR), Some(E_INVALIDARG));
            assert_eq!(tex.filter(0, 6), Some(E_INVALIDARG));
            assert_eq!(tex.filter(0, 0x10_0003), Some(E_NOTIMPL));
            tex.dimension = D3D11_RESOURCE_DIMENSION_TEXTURE3D;
            assert_eq!(tex.filter(0, LINEAR), Some(E_NOTIMPL));
            tex.dimension = D3D11_RESOURCE_DIMENSION_TEXTURE2D;
            tex.desc.width = 0;
            assert_eq!(tex.filter(0, LINEAR), Some(E_INVALIDARG));
            tex.desc.width = 4;
            tex.desc.cpu_access_flags = cpu_access::READ;
            assert_eq!(tex.filter(0, LINEAR), Some(E_NOTIMPL));
            tex.desc.cpu_access_flags = BOTH;
            tex.desc.format = DXGI_FORMAT_BC7_UNORM;
            assert_eq!(tex.filter(0, LINEAR), Some(E_NOTIMPL));
            tex.desc.format = 28;
            tex.desc.sample_desc.count = 4;
            assert_eq!(tex.filter(0, LINEAR), Some(E_NOTIMPL));
            tex.desc.sample_desc.count = 1;
            assert_eq!(tex.unlocks.get(), 0);
            tex.bad_pitch.set(true);
            assert_eq!(tex.filter(0, LINEAR), Some(E_FAIL));
            assert_eq!(tex.unlocks.get(), 1);
            tex.bad_pitch.set(false);
            tex.fail_sub = Some(1);
            assert_eq!(tex.filter(0, LINEAR), Some(E_OUTOFMEMORY));
            assert_eq!(tex.unlocks.get(), 2);
            assert_eq!(tex.writes.get(), 0);
            assert_eq!(tex.plane(1), original);
            tex.slots[7] = 0;
            assert_eq!(tex.filter(0, LINEAR), Some(E_INVALIDARG));
        }
        unsafe {
            assert_eq!(filter10(null_mut(), 0, LINEAR), E_INVALIDARG);
            assert_eq!(
                filter11(null_mut(), null_mut(), 0, LINEAR),
                Some(E_INVALIDARG)
            );
        }
    }

    #[test]
    fn hardware_delegation_requires_full_linear_view_and_supported_feature_level() {
        let mut tex = Texture::fixture(true, 28, 0, 4, 3);
        tex.desc.usage = usage::DEFAULT;
        tex.desc.misc_flags = misc_flag::GENERATE_MIPS;
        tex.desc.bind_flags = bind_flag::SHADER_RESOURCE;
        assert_eq!(tex.filter(0, LINEAR), Some(E_NOTIMPL));
        tex.desc.bind_flags |= bind_flag::RENDER_TARGET;
        assert_eq!(tex.filter(0, LINEAR), None);
        assert_eq!(tex.filter(0, D3DX_DEFAULT), None);
        assert_eq!(tex.filter(1, LINEAR), Some(E_NOTIMPL));
        assert_eq!(tex.filter(0, BOX), Some(E_NOTIMPL));
        assert_eq!(tex.filter(0, LINEAR | 0x20_0000), Some(E_NOTIMPL));
        tex.desc.format = DXGI_FORMAT_BC1_UNORM;
        assert_eq!(tex.filter(0, LINEAR), Some(E_NOTIMPL));
        assert_eq!(tex.device_queries.get(), 0);
        tex.desc.format = DXGI_FORMAT_R32G32B32A32_FLOAT;
        tex.feature = D3D_FEATURE_LEVEL_9_2;
        assert_eq!(tex.filter(0, LINEAR), Some(E_NOTIMPL));
        tex.feature = D3D_FEATURE_LEVEL_9_3;
        assert_eq!(tex.filter(0, LINEAR), None);
        tex.slots[37] = 0;
        assert_eq!(tex.filter(0, LINEAR), Some(E_INVALIDARG));
        assert_eq!(tex.device_queries.get(), 3);
        assert_eq!(tex.releases.get(), 3);
        assert_eq!(tex.unlocks.get(), 0);
    }
}
