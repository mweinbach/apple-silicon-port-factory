//! Compute D3DX10 / D3DX11 normal maps on CPU staging surfaces. Microsoft
//! Learn specifies a 3x3 central difference with a denominator of two,
//! and biased RGB components. CHANNEL_FLAG and NORMALMAP_FLAG use the
//! same bit assignments as D3DX9. Share that kernel with the D3D9 path.
//! Both APIs document D3DERR_INVALIDCALL for invalid normal-map requests.
//! <https://learn.microsoft.com/windows/win32/direct3d10/d3dx10computenormalmap>
//! <https://learn.microsoft.com/windows/win32/direct3d11/d3dx11computenormalmap>

use super::readback::{Api, Mapping};
use super::texture::{is_srgb, surface_pitch, Blocks, Texel};
use crate::misc::d3dx9_43::{image::*, normal_map::Kernel};
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, HRESULT, S_OK};
use std::ffi::c_void;

type Object = *mut c_void;

enum HeightRows<'a> {
    Mapped(Mapping<'a>),
    Decoded(Vec<u8>, usize),
}

impl HeightRows<'_> {
    fn row(&self, y: usize) -> &[u8] {
        match self {
            Self::Mapped(plane) => plane.row(y),
            Self::Decoded(data, pitch) => &data[y * pitch..(y + 1) * pitch],
        }
    }
}

fn argument_error(hr: HRESULT) -> HRESULT {
    if hr == E_INVALIDARG {
        D3DERR_INVALIDCALL
    } else {
        hr
    }
}

unsafe fn compute(
    api: Api,
    source: Object,
    flags: u32,
    channel: u32,
    amplitude: f32,
    destination: Object,
) -> Result<(), HRESULT> {
    let name = match api {
        Api::Ten => "D3DX10ComputeNormalMap",
        Api::Eleven(context) if !context.is_null() => "D3DX11ComputeNormalMap",
        _ => return Err(D3DERR_INVALIDCALL),
    };
    if source.is_null() || destination.is_null() {
        return Err(D3DERR_INVALIDCALL);
    }
    let kernel = Kernel::new_for(name, flags, channel, amplitude)?;
    let src = api.describe(source).map_err(argument_error)?;
    let dst = if source == destination {
        src
    } else {
        api.describe(destination).map_err(argument_error)?
    };
    if (src.width, src.height, src.mip_levels, src.array_size)
        != (dst.width, dst.height, dst.mip_levels, dst.array_size)
    {
        return Err(D3DERR_INVALIDCALL);
    }
    if is_srgb(src.format)
        || !matches!(
            dst.format,
            DXGI_FORMAT_R8G8B8A8_UNORM
                | DXGI_FORMAT_B8G8R8A8_UNORM
                | DXGI_FORMAT_B8G8R8X8_UNORM
                | DXGI_FORMAT_R10G10B10A2_UNORM
                | DXGI_FORMAT_R16G16B16A16_UNORM
                | DXGI_FORMAT_B5G6R5_UNORM
                | DXGI_FORMAT_B5G5R5A1_UNORM
        )
    {
        log::warn!("{name} requires a linear height map and normalized RGB output, got DXGI formats {} and {}",src.format,dst.format);
        return Err(D3DERR_INVALIDCALL);
    }
    let blocks = Blocks::from_dxgi(src.format);
    let source_format = blocks.map_or(src.format, |codec| codec.expanded().0);
    let input = Texel::from_dxgi(source_format).map_err(|_| D3DERR_INVALIDCALL)?;
    let output = Texel::from_dxgi(dst.format).map_err(|_| D3DERR_INVALIDCALL)?;
    let mut writer = api.writer(destination, dst).map_err(argument_error)?;
    let mut reader = api.readback(source, src, src.mip_levels)?;

    // Reuse one output buffer for the full mip chain. Validate the CPU
    // transfer budget above before allocating or acquiring the first map.
    let (_, size) = surface_pitch(dst.format, dst.width, dst.height)?;
    let mut normals = Vec::new();
    normals
        .try_reserve_exact(size as usize)
        .map_err(|_| E_OUTOFMEMORY)?;
    normals.resize(size as usize, 0);
    for slice in 0..src.array_size {
        for level in 0..src.mip_levels {
            let width = (src.width >> level).max(1);
            let height = (src.height >> level).max(1);
            let (pitch, size) = surface_pitch(dst.format, width, height)?;
            let row_len = pitch as usize;
            let width = width as usize;
            let out_stride = row_len / width;
            // A block row represents up to four texel rows. Expand a
            // complete BC plane once, preserving signed height precision
            // for BC4/5 SNORM. Uncompressed heights stay in mapped memory.
            let map = if let Some(codec) = blocks {
                let packed = reader.read(slice, level)?;
                let data = codec.decode(&packed.data, width, height as usize, 1)?;
                HeightRows::Decoded(data, width * codec.expanded().1)
            } else {
                HeightRows::Mapped(reader.map(slice, level)?)
            };
            let in_stride = map.row(0).len() / width;
            kernel.render_rows(
                width,
                height as usize,
                true,
                |x, y| {
                    let start = x * in_stride;
                    input.unpack(&map.row(y)[start..start + in_stride])
                },
                |x, y, normal| {
                    let start = y * row_len + x * out_stride;
                    output.pack(normal, &mut normals[start..start + out_stride], 0.);
                },
            )?;
            // The input and output can be the same subresource. Snapshot
            // every height before requesting its exclusive write mapping.
            drop(map);
            writer.write(slice, level, &normals[..size as usize])?;
        }
    }
    Ok(())
}

pub(super) unsafe fn compute10(
    source: Object,
    flags: u32,
    channel: u32,
    amplitude: f32,
    destination: Object,
) -> HRESULT {
    compute(Api::Ten, source, flags, channel, amplitude, destination)
        .err()
        .unwrap_or(S_OK)
}

pub(in crate::misc) unsafe fn compute11(
    context: Object,
    source: Object,
    flags: u32,
    channel: u32,
    amplitude: f32,
    destination: Object,
) -> HRESULT {
    compute(
        Api::Eleven(context),
        source,
        flags,
        channel,
        amplitude,
        destination,
    )
    .err()
    .unwrap_or(S_OK)
}

#[cfg(test)]
mod tests {
    use super::super::readback::tests::Texture;
    use super::*;
    use crate::d3d11::types::cpu_access;
    use crate::types::E_FAIL;
    use std::ptr::{addr_of_mut, null_mut};
    impl Texture {
        fn call(&self, dst: &Texture, flags: u32, channel: u32, amp: f32) -> HRESULT {
            let src = std::ptr::from_ref(self) as u64;
            let target = std::ptr::from_ref(dst) as u64;
            let mut ctx = self.table;
            let mut xmm = [7_f32.to_bits() as u128; 4];
            let bits = amp.to_bits();
            let (dll, name, args) = if self.eleven {
                (
                    "d3dx11_43.dll",
                    "D3DX11ComputeNormalMap",
                    [
                        addr_of_mut!(ctx) as u64,
                        src,
                        flags as u64,
                        channel as u64,
                        bits as u64,
                        target,
                    ],
                )
            } else {
                xmm[3] = bits as u128;
                (
                    "d3dx10_43.dll",
                    "D3DX10ComputeNormalMap",
                    [src, flags as u64, channel as u64, 0, target, 0],
                )
            };
            let entry = crate::lookup(dll, name).unwrap() as usize;
            let [a, b, c, d, e, f] = args;
            let (hr, _) = unsafe { crate::call_guest8_xmm(entry, a, b, c, d, e, f, 0, 0, xmm) };
            assert!(self.active.get().is_none() && dst.active.get().is_none());
            hr as HRESULT
        }
    }

    #[test]
    fn amplitude_uses_xmm3_or_argument_five_on_the_stack_and_writes_pitched_mips() {
        for eleven in [false, true] {
            let mut src = Texture::new(eleven, DXGI_FORMAT_R32_FLOAT, cpu_access::READ);
            src.fill(|sub, x, _| (if sub == 0 { x as f32 * 0.5 } else { 0. }).to_le_bytes());
            let dst = Texture::new(eleven, DXGI_FORMAT_R8G8B8A8_UNORM, cpu_access::WRITE);
            assert_eq!(src.call(&dst, 0, 1, 2.), S_OK);
            assert_eq!(
                (src.reads.get(), src.writes.get(), src.unlocks.get()),
                (15, 0, 4)
            );
            assert_eq!(
                (dst.reads.get(), dst.writes.get(), dst.unlocks.get()),
                (0, 15, 4)
            );
            for sub in 0..4 {
                let data = dst.plane(sub);
                assert_eq!(data[0], 0xcc);
                for row in data[1..].chunks_exact(dst.pitch[sub] as usize) {
                    if sub == 0 {
                        assert_eq!(
                            &row[..12],
                            &[185, 128, 242, 255, 37, 128, 218, 255, 185, 128, 242, 255]
                        );
                    } else {
                        for pixel in row.chunks_exact(4) {
                            assert_eq!(pixel, &[128, 128, 255, 255]);
                        }
                    }
                    assert_eq!(&row[row.len() - 3..], &[0xcc; 3]);
                }
            }
            assert_eq!(src.call(&dst, 0x90000, 1, 2.), S_OK);
            assert_eq!(&dst.plane(0)[1..9], &[185, 128, 13, 255, 218, 128, 37, 255]);
        }
    }

    #[test]
    fn blue_channel_in_place_uses_original_height_for_occlusion() {
        for eleven in [false, true] {
            let mut src = Texture::new(eleven, 28, cpu_access::READ | cpu_access::WRITE);
            src.fill(|_, x, y| [67, 89, if (x, y) == (1, 1) { 0 } else { 255 }, 255]);
            assert_eq!(src.call(&src, 0x100000, 2, 1.), S_OK);
            assert_eq!(src.unlocks.get(), 8);
            assert_eq!(&src.plane(0)[20..24], &[128, 128, 255, 75]);
            assert_eq!(&src.plane(1)[1..5], &[128, 128, 255, 255]);
        }
    }

    #[test]
    fn packed_destinations_retain_row_padding_and_channel_order() {
        let mut src = Texture::new(false, 28, cpu_access::READ);
        src.fill(|_, _, _| [60, 80, 120, 255]);
        let ten = (512u32 | (512 << 10) | (1023 << 20) | (3 << 30)).to_le_bytes();
        for (format, expected) in [
            (11, &[0, 128, 0, 128, 255, 255, 255, 255][..]),
            (24, &ten[..]),
            (85, &[0x1f, 0x84]),
            (86, &[0x1f, 0xc2]),
            (87, &[255, 128, 128, 255]),
            (88, &[255, 128, 128, 255]),
        ] {
            let dst = Texture::new(false, format, cpu_access::WRITE);
            assert_eq!(src.call(&dst, 0, 16, 1.), S_OK);
            let row = dst.plane(1);
            assert_eq!(&row[1..1 + expected.len()], expected, "{format}");
            assert_eq!(&row[1 + expected.len()..], &[0xcc; 3]);
        }
    }

    #[test]
    fn block_heights_match_float_samples_for_each_mip_and_signed_endpoint() {
        // One block per mip. The two left columns have height zero
        // (-1 for SNORM), the right two have height one. BC5 reads G
        // while R is constant, catching swapped scalar streams.
        for eleven in [false, true] {
            for format in [71, 74, 77, 80, 81, 83, 84] {
                let signed = matches!(format, 81 | 84);
                let channel = if matches!(format, 83 | 84) { 4 } else { 1 };
                let mut block = [0u8; 16];
                if format <= 77 {
                    let start = if format == 71 { 0 } else { 8 };
                    block[start..start + 8].copy_from_slice(&[0, 0xf8, 0, 0, 5, 5, 5, 5]);
                } else {
                    let start = if channel == 1 { 0 } else { 8 };
                    let endpoints = if signed { 0x817fu64 } else { 0x00ff };
                    let values = (0..4).fold(endpoints, |v, i| v | (9u64 << (16 + 12 * i)));
                    block[start..start + 8].copy_from_slice(&values.to_le_bytes());
                }
                let mut bc = Texture::fixture(eleven, format, cpu_access::READ, 4, 3);
                for data in bc.planes.get_mut() {
                    let n = data.len() - 4;
                    data[1..n + 1].copy_from_slice(&block[..n]);
                }
                let mut linear =
                    Texture::fixture(eleven, DXGI_FORMAT_R32_FLOAT, cpu_access::READ, 4, 3);
                linear.fill(|_, x, _| {
                    (if x >= 2 {
                        1f32
                    } else if signed {
                        -1.
                    } else {
                        0.
                    })
                    .to_le_bytes()
                });
                let expected = Texture::fixture(eleven, 28, cpu_access::WRITE, 4, 3);
                let actual = Texture::fixture(eleven, 28, cpu_access::WRITE, 4, 3);
                assert_eq!(linear.call(&expected, 0, 1, 1.), S_OK);
                assert_eq!(bc.call(&actual, 0, channel, 1.), S_OK);
                for level in 0..6 {
                    assert_eq!(
                        actual.plane(level),
                        expected.plane(level),
                        "DXGI {format} subresource {level}"
                    );
                }
                assert_eq!(bc.unlocks.get(), 6);
            }
        }
    }

    #[test]
    fn nonfinite_amplitude_or_height_never_maps_the_destination() {
        for eleven in [false, true] {
            let mut src = Texture::new(eleven, DXGI_FORMAT_R32_FLOAT, cpu_access::READ);
            src.fill(|_, _, _| f32::NAN.to_le_bytes());
            let dst = Texture::new(eleven, DXGI_FORMAT_R8G8B8A8_UNORM, cpu_access::WRITE);
            assert_eq!(src.call(&dst, 0, 1, f32::INFINITY), D3DERR_INVALIDCALL);
            assert_eq!(src.reads.get(), 0);
            assert_eq!(src.call(&dst, 0, 1, 1.), D3DERR_INVALIDCALL);
            assert_eq!((src.unlocks.get(), dst.writes.get()), (1, 0));
        }
    }

    #[test]
    fn invalid_options_and_mapping_failures_release_locks_without_overwriting_data() {
        for eleven in [false, true] {
            let mut src = Texture::new(eleven, 28, cpu_access::READ);
            src.fill(|_, _, _| [8, 16, 24, 32]);
            let mut dst = Texture::new(eleven, 28, cpu_access::WRITE);
            assert_eq!(src.call(&dst, 0, 3, 1.), D3DERR_INVALIDCALL);
            assert_eq!(src.call(&dst, 1, 1, 1.), D3DERR_INVALIDCALL);
            dst.desc.width = 2;
            assert_eq!(src.call(&dst, 0, 1, 1.), D3DERR_INVALIDCALL);
            dst.desc.width = 3;
            dst.desc.cpu_access_flags = 0;
            assert_eq!(src.call(&dst, 0, 1, 1.), D3DERR_INVALIDCALL);
            dst.desc.cpu_access_flags = cpu_access::WRITE;
            dst.desc.format = DXGI_FORMAT_R16G16B16A16_FLOAT;
            assert_eq!(src.call(&dst, 0, 1, 1.), D3DERR_INVALIDCALL);
            dst.desc.format = 28;
            src.desc.format = DXGI_FORMAT_R8G8B8A8_UNORM_SRGB;
            assert_eq!(src.call(&dst, 0, 1, 1.), D3DERR_INVALIDCALL);
            src.desc.format = DXGI_FORMAT_BC7_UNORM;
            assert_eq!(src.call(&dst, 0, 1, 1.), D3DERR_INVALIDCALL);
            src.desc.format = 28;
            assert_eq!(src.reads.get(), 0);
            src.fail.set(true);
            assert_eq!(src.call(&dst, 0, 1, 1.), E_OUTOFMEMORY);
            src.fail.set(false);
            dst.fail.set(true);
            assert_eq!(src.call(&dst, 0, 1, 1.), E_OUTOFMEMORY);
            assert_eq!((src.unlocks.get(), dst.unlocks.get()), (1, 0));
            dst.fail.set(false);
            dst.bad_pitch.set(true);
            assert_eq!(src.call(&dst, 0, 1, 1.), E_FAIL);
            assert_eq!((src.unlocks.get(), dst.unlocks.get()), (2, 1));
            src.bad_pitch.set(true);
            assert_eq!(src.call(&dst, 0, 1, 1.), E_FAIL);
            assert_eq!((src.unlocks.get(), dst.unlocks.get()), (3, 1));
            src.bad_pitch.set(false);
            src.slots[if eleven { 15 } else { 11 }] = 0;
            assert_eq!(src.call(&dst, 0, 1, 1.), E_INVALIDARG);
            assert_eq!(src.unlocks.get(), 3);
            assert!(dst.plane(0).iter().all(|&v| v == 0xcc));
            assert_eq!(
                unsafe { compute10(null_mut(), 0, 1, 1., null_mut()) },
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                unsafe { compute11(null_mut(), null_mut(), 0, 1, 1., null_mut()) },
                D3DERR_INVALIDCALL
            );
        }
    }
}
