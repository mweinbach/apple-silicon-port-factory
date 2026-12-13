//! D3DX10/11 DDS metadata and pixel expansion. Format mappings and test
//! expectations adapted from Wine 12.0-rc2 dlls/d3dx10_43/texture.c,
//! dlls/d3dx11_43/{texture.c,tests/d3dx11.c} and dlls/d3dx9_36/d3dx_helpers.c.
//! Copyright 2020 Ziqing Hui, 2016 Andrey Gusev, 2016 Nikolay Sivov for
//! CodeWeavers, 2025 Connor McAdams. LGPL-2.1-or-later.
//!
//! Keep this separate from D3DX9. Legacy 565, indexed and luminance files
//! expand to RGB channels, but DX10 headers preserve the native DXGI format.

use super::*;

#[derive(Clone, Copy)]
enum Storage {
    Native,
    Masked(Texel, usize),
    Indexed(usize),
}

pub(super) struct Header {
    pub(super) info: D3DX10_IMAGE_INFO,
    start: usize,
    storage: Storage,
}

fn legacy_format(data: &[u8], flags: u32, fourcc: u32) -> Result<(u32, Storage)> {
    const RGBA: u32 = DXGI_FORMAT_R8G8B8A8_UNORM;
    if flags & 4 != 0 {
        let format = match &fourcc.to_le_bytes() {
            b"DXT1" => DXGI_FORMAT_BC1_UNORM,
            b"DXT2" | b"DXT3" => DXGI_FORMAT_BC2_UNORM,
            b"DXT4" | b"DXT5" => DXGI_FORMAT_BC3_UNORM,
            b"BC4U" => DXGI_FORMAT_BC4_UNORM,
            b"BC4S" => DXGI_FORMAT_BC4_SNORM,
            b"BC5U" | b"ATI2" => DXGI_FORMAT_BC5_UNORM,
            b"BC5S" => DXGI_FORMAT_BC5_SNORM,
            b"RGBG" => 68, // DXGI_FORMAT_R8G8_B8G8_UNORM
            b"GRGB" => 69, // DXGI_FORMAT_G8R8_G8B8_UNORM
            _ => match fourcc {
                36 => DXGI_FORMAT_R16G16B16A16_UNORM,
                110 => DXGI_FORMAT_R16G16B16A16_SNORM,
                111 => DXGI_FORMAT_R16_FLOAT,
                112 => DXGI_FORMAT_R16G16_FLOAT,
                113 => DXGI_FORMAT_R16G16B16A16_FLOAT,
                114 => DXGI_FORMAT_R32_FLOAT,
                115 => DXGI_FORMAT_R32G32_FLOAT,
                116 => DXGI_FORMAT_R32G32B32A32_FLOAT,
                _ => return Err(E_FAIL),
            },
        };
        return Ok((format, Storage::Native));
    }

    // Only fields selected by the flags participate in matching. Some
    // writers leave all unused masks and the FourCC filled with garbage.
    let word = |offset| le_u32(data, offset).ok_or(E_FAIL);
    let bits = word(88)?;
    let [r, g, b, a] = [word(92)?, word(96)?, word(100)?, word(104)?];
    let masked = |format, masks: [u32; 4]| {
        Ok((
            format,
            Storage::Masked(Texel::Unorm(masks.map(u64::from)), bits as usize / 8),
        ))
    };
    match (flags, bits) {
        (2, 8) if a == 0xff => Ok((DXGI_FORMAT_A8_UNORM, Storage::Native)),
        (0x20, 8) => Ok((RGBA, Storage::Indexed(1))),
        (0x21, 16) if a == 0xff00 => Ok((RGBA, Storage::Indexed(2))),
        (0x20000, 8) if r == 0xff => masked(RGBA, [r, r, r, 0]),
        (0x20000, 16) if r == 0xffff => masked(DXGI_FORMAT_R16G16B16A16_UNORM, [r, r, r, 0]),
        (0x20001, 8) if r == 0xf && a == 0xf0 => masked(RGBA, [r, r, r, a]),
        (0x20001, 16) if r == 0xff && a == 0xff00 => masked(RGBA, [r, r, r, a]),
        (0x40 | 0x41, _) => {
            let alpha = if flags & 1 == 0 {
                0
            } else if a == 0 {
                return Err(E_FAIL);
            } else {
                a
            };
            let masks = [r, g, b, alpha];
            match (bits, masks) {
                (32, [0xff, 0xff00, 0xff0000, 0xff000000]) => Ok((RGBA, Storage::Native)),
                (32, [0xffff, 0xffff0000, 0, 0]) => Ok((DXGI_FORMAT_R16G16_UNORM, Storage::Native)),
                (32, [0x3ff, 0xffc00, 0x3ff00000, 0xc0000000]) => {
                    Ok((DXGI_FORMAT_R10G10B10A2_UNORM, Storage::Native))
                }
                (32, [0x3ff00000, 0xffc00, 0x3ff, 0xc0000000]) => {
                    masked(DXGI_FORMAT_R10G10B10A2_UNORM, masks)
                }
                (32, [0xff, 0xff00, 0xff0000, 0])
                | (32, [0xff0000, 0xff00, 0xff, 0 | 0xff000000])
                | (24, [0xff0000, 0xff00, 0xff, 0])
                | (16, [0xf800, 0x7e0, 0x1f, 0])
                | (16, [0x7c00, 0x3e0, 0x1f, 0 | 0x8000])
                | (16, [0xf00, 0xf0, 0xf, 0 | 0xf000])
                | (16, [0xe0, 0x1c, 3, 0xff00])
                | (8, [0xe0, 0x1c, 3, 0]) => masked(RGBA, masks),
                _ => Err(E_FAIL),
            }
        }
        _ => Err(E_FAIL),
    }
}

pub(super) fn parse(api: Api, bytes: &[u8]) -> Result<Header> {
    let word = |offset| le_u32(bytes, offset).ok_or(E_FAIL);
    if bytes.len() < 128 || !bytes.starts_with(b"DDS ") || word(4)? != 124 || word(76)? != 32 {
        return Err(E_FAIL);
    }
    let volume = word(8)? & 0x800000 != 0; // DDSD_DEPTH, independent of DDSCAPS2_VOLUME
    let mut info = D3DX10_IMAGE_INFO {
        Width: word(16)?,
        Height: word(12)?,
        Depth: if volume { word(24)?.max(1) } else { 1 },
        ArraySize: 1,
        MipLevels: word(28)?.max(1),
        MiscFlags: 0,
        Format: DXGI_FORMAT_UNKNOWN,
        ResourceDimension: D3D11_RESOURCE_DIMENSION_TEXTURE2D,
        ImageFileFormat: D3DX10_IFF_DDS,
    };
    if info.Width == 0
        || info.Height == 0
        || info.Width.max(info.Height).max(info.Depth) > 32768
        || info.MipLevels > max_mip_levels(info.Width, info.Height, info.Depth)
    {
        return Err(E_FAIL);
    }
    let flags = word(80)?;
    let fourcc = word(84)?;
    let (start, storage) = if flags & 4 != 0 && fourcc == u32::from_le_bytes(*b"DX10") {
        let format = word(128)?;
        // No nonzero miscFlags2 (alpha mode) is accepted by D3DX.
        if word(144)? != 0
            || !matches!(format, 1..=84 | 87..=99)
            || (matches!(api, Api::D3D10) && format >= 94)
        {
            return Err(E_FAIL);
        }
        info.Format = format;
        info.ResourceDimension = word(132)?;
        info.MiscFlags = word(136)? & CUBE;
        info.ArraySize = word(140)?.max(1);
        if info.MiscFlags != 0 {
            info.ArraySize = info.ArraySize.checked_mul(6).ok_or(E_FAIL)?;
        }
        if info.ArraySize > 2048 {
            return Err(E_FAIL);
        }
        (148, Storage::Native)
    } else {
        let caps = word(112)?;
        if volume {
            info.ResourceDimension = D3D11_RESOURCE_DIMENSION_TEXTURE3D;
        } else if caps & 0x200 != 0 {
            if caps & 0xfc00 != 0xfc00 {
                return Err(E_FAIL);
            }
            info.ArraySize = 6;
            info.MiscFlags = CUBE;
        }
        let (format, storage) = legacy_format(bytes, flags, fourcc)?;
        info.Format = format;
        (128, storage)
    };
    Ok(Header {
        info,
        start,
        storage,
    })
}

impl Header {
    pub(super) fn converted(&self) -> bool {
        !matches!(self.storage, Storage::Native)
    }

    // check_shape has already bounded the expanded size. Verify the on-disk
    // span independently because masks and palettes have smaller pixels.
    pub(super) fn decode(&self, bytes: &[u8]) -> Result<Vec<DecodedSubresource>> {
        let mut input = bytes.get(self.start..).ok_or(E_FAIL)?;
        let palette = if matches!(self.storage, Storage::Indexed(_)) {
            let (palette, pixels) = input.split_at_checked(1024).ok_or(E_FAIL)?;
            input = pixels;
            palette
        } else {
            &[]
        };
        let mut subs = Vec::with_capacity((self.info.ArraySize * self.info.MipLevels) as usize);
        for _ in 0..self.info.ArraySize {
            for level in 0..self.info.MipLevels {
                let (row_pitch, slice_pitch, size) = layout(&self.info, level)?;
                let data = match self.storage {
                    Storage::Native => {
                        let (src, tail) = input.split_at_checked(size).ok_or(E_FAIL)?;
                        input = tail;
                        src.to_vec()
                    }
                    Storage::Masked(_, step) | Storage::Indexed(step) => {
                        let (w, h, d) = extent(&self.info, level);
                        let pixels = w as usize * h as usize * d as usize;
                        let (src, tail) = input.split_at_checked(pixels * step).ok_or(E_FAIL)?;
                        input = tail;
                        let mut data = vec![0; size];
                        let output = Texel::from_dxgi(self.info.Format)?;
                        for (pixel, dst) in src
                            .chunks_exact(step)
                            .zip(data.chunks_exact_mut(size / pixels))
                        {
                            if let Storage::Masked(input, _) = self.storage {
                                output.pack(input.unpack(pixel), dst, 0.);
                            } else {
                                let off = usize::from(pixel[0]) * 4;
                                dst.copy_from_slice(&palette[off..off + 4]);
                                if step == 2 {
                                    dst[3] = pixel[1];
                                }
                            }
                        }
                        data
                    }
                };
                subs.push(DecodedSubresource {
                    data,
                    row_pitch,
                    slice_pitch,
                });
            }
        }
        Ok(subs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(flags: u32, bits: u32, masks: [u32; 4]) -> Vec<u8> {
        let mut bytes = vec![0; 128];
        bytes[..4].copy_from_slice(b"DDS ");
        for (off, n) in [
            (4, 124),
            (8, 0x1007),
            (12, 1),
            (16, 1),
            (28, 1),
            (76, 32),
            (80, flags),
            (88, bits),
            (92, masks[0]),
            (96, masks[1]),
            (100, masks[2]),
            (104, masks[3]),
        ] {
            bytes[off..off + 4].copy_from_slice(&n.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn depth_flag_overrides_legacy_caps_and_rejects_partial_cube_faces() {
        let mut data = header(0x40, 16, [0xf800, 0x7e0, 31, 0]);
        data[24..28].copy_from_slice(&4u32.to_le_bytes());
        data[112..116].copy_from_slice(&0x200000u32.to_le_bytes());
        let flat = parse(Api::D3D11, &data).unwrap().info;
        assert_eq!((flat.Depth, flat.ResourceDimension), (1, 3));
        data[112..116].copy_from_slice(&0x600u32.to_le_bytes());
        assert!(parse(Api::D3D11, &data).is_err());
        data[112..116].copy_from_slice(&0xfe00u32.to_le_bytes());
        let cube = parse(Api::D3D10, &data).unwrap().info;
        assert_eq!((cube.ArraySize, cube.MiscFlags), (6, CUBE));
        data[10] |= 0x80;
        for depth in [4u32, 0] {
            data[24..28].copy_from_slice(&depth.to_le_bytes());
            let vol = parse(Api::D3D10, &data).unwrap().info;
            assert_eq!(
                (
                    vol.Depth,
                    vol.ResourceDimension,
                    vol.ArraySize,
                    vol.MiscFlags
                ),
                (depth.max(1), 4, 1, 0)
            );
        }
    }

    #[test]
    fn legacy_masks_expand_luminance_and_ignore_unselected_fields() {
        for (flags, bits, masks, source, expected) in [
            (
                0x40,
                16,
                [0xf800, 0x7e0, 31, u32::MAX],
                &[0x1f, 0xf8][..],
                &[255, 0, 255, 255][..],
            ),
            (0x40, 8, [0xe0, 0x1c, 3, 0], &[0x1c], &[0, 255, 0, 255]),
            (
                0x41,
                16,
                [0xf00, 0xf0, 15, 0xf000],
                &[0x10, 0x8f],
                &[255, 17, 0, 136],
            ),
            (0x20001, 8, [15, 0, 0, 0xf0], &[0x8a], &[170, 170, 170, 136]),
            (
                0x20000,
                16,
                [0xffff, 0, 0, 0],
                &[48, 1],
                &[48, 1, 48, 1, 48, 1, 255, 255],
            ),
        ] {
            let mut data = header(flags, bits, masks);
            let image = parse(Api::D3D11, &data).unwrap();
            assert!(image.decode(&data).is_err());
            data.extend_from_slice(source);
            assert_eq!(image.decode(&data).unwrap()[0].data, expected);
        }
        let unknown = header(0x40, 32, [0xff, 0xff, 0xff, 0]);
        assert!(parse(Api::D3D10, &unknown).is_err());
    }

    #[test]
    fn palette_entries_and_per_pixel_alpha_preserve_mip_order() {
        let mut data = header(0x21, 16, [0, 0, 0, 0xff00]);
        data[16] = 2;
        data[28] = 2;
        data.resize(128 + 1024, 0);
        data[128..136].copy_from_slice(&[1, 2, 3, 4, 100, 110, 120, 130]);
        let image = parse(Api::D3D10, &data).unwrap();
        assert_eq!((image.info.MipLevels, image.info.Format), (2, 28));
        data.extend_from_slice(&[0, 255, 1, 30, 1, 55]);
        let levels = image.decode(&data).unwrap();
        assert_eq!(levels[0].data, [1, 2, 3, 255, 100, 110, 120, 30]);
        assert_eq!(levels[1].data, [100, 110, 120, 55]);
        data.pop();
        assert!(image.decode(&data).is_err());
    }

    #[test]
    fn dx10_header_format_and_alpha_mode_depend_on_api_generation() {
        let mut data = header(4, 0, [0; 4]);
        data[84..88].copy_from_slice(b"DX10");
        data.resize(148, 0);
        data[128] = 98;
        data[132] = 3;
        data[140] = 1;
        assert!(parse(Api::D3D10, &data).is_err());
        assert_eq!(
            parse(Api::D3D11, &data).unwrap().info.Format,
            DXGI_FORMAT_BC7_UNORM
        );
        data[144] = 1;
        assert!(parse(Api::D3D11, &data).is_err());
        data[144] = 0;
        data[128] = 85;
        assert!(parse(Api::D3D11, &data).is_err());
        data[128] = 28;
        data[132..136].copy_from_slice(&500u32.to_le_bytes());
        let info = parse(Api::D3D11, &data).unwrap().info;
        assert_eq!(info.ResourceDimension, 500);
        assert_eq!(check_shape(Api::D3D11, &info), Err(E_FAIL));
        assert!(parse(Api::D3D11, &data[..147]).is_err());
    }
}
