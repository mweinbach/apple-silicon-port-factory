//! D3DX10/11 texture saves to ID3D10Blob and guest-local files. The D3DX10 entry is a stub in
//! Wine 12.0-rc2. Use the Microsoft D3DX10Tex.h / D3DX11tex.h signatures
//! and the DDS_HEADER and DDS_HEADER_DXT10 file layouts. All readback is
//! through the caller's COM interfaces. No native graphics backend access.

use super::readback::{Api, Reader};
use super::texture::{is_block_compressed, surface_pitch, writable, Blocks, Texel, LIMIT};
use crate::d3d12::blob;
use crate::misc::d3d10core::D3D10_TEXTURE2D_DESC as Desc;
use crate::misc::d3dx9_43::image::*;
use crate::misc::windowscodecs as wic;
use crate::types::{E_FAIL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, HRESULT, S_OK};
use std::ffi::c_void;
use std::ptr::null_mut;

type Object = *mut c_void;
type Hr<T> = Result<T, HRESULT>;

fn allocate(bytes: usize) -> Hr<Vec<u8>> {
    if bytes > LIMIT {
        return Err(E_OUTOFMEMORY);
    }
    let mut v = Vec::new();
    v.try_reserve_exact(bytes).map_err(|_| E_OUTOFMEMORY)?;
    Ok(v)
}

unsafe fn describe(api: Api, texture: Object) -> Hr<Desc> {
    let desc = api.describe_resource(texture)?;
    if matches!(api, Api::Ten) && desc.format >= 94 {
        return Err(E_INVALIDARG);
    }
    if desc.sample_desc.count > 1 {
        log::warn!("D3DX10/11 texture save requires resolved multisample data");
        return Err(E_NOTIMPL);
    }
    Ok(desc)
}

fn pitch(desc: Desc, mip: u32) -> Hr<(u32, u32)> {
    surface_pitch(
        desc.format,
        (desc.width >> mip).max(1),
        (desc.height >> mip).max(1),
    )
}

// Copy only the useful bytes in each mapped row. The last mapped row need
// not have any backing storage for trailing alignment padding.
unsafe fn append(
    reader: &mut Reader,
    desc: Desc,
    slice: u32,
    mip: u32,
    bytes: &mut Vec<u8>,
) -> Hr<()> {
    let (stride, size) = pitch(desc, mip)?;
    let view = reader.map(slice, mip)?;
    if bytes.capacity() - bytes.len() < size as usize
        || view.rows() * stride as usize != size as usize
    {
        return Err(E_FAIL);
    }
    for y in 0..view.rows() {
        let row = view.row(y);
        if row.len() != stride as usize {
            return Err(E_FAIL);
        }
        bytes.extend_from_slice(row);
    }
    Ok(())
}

unsafe fn dds(api: Api, texture: Object, desc: Desc) -> Hr<Vec<u8>> {
    let cube = desc.misc_flags & D3D11_RESOURCE_MISC_TEXTURECUBE;
    let arrays = if cube != 0 {
        desc.array_size / 6
    } else {
        desc.array_size
    };
    let compressed = is_block_compressed(desc.format);
    let (row, slice_bytes) = pitch(desc, 0)?;
    // These two packed formats are valid only through legacy masks in
    // D3DX10/11. A legacy DDS cannot represent multiple arrays.
    let packed = match desc.format {
        DXGI_FORMAT_B5G6R5_UNORM => Some([0x40, 0, 16, 0xf800, 0x7e0, 0x1f, 0]),
        DXGI_FORMAT_B5G5R5A1_UNORM => Some([0x41, 0, 16, 0x7c00, 0x3e0, 0x1f, 0x8000]),
        _ => None,
    };
    if packed.is_some() && arrays != 1 {
        log::warn!("D3DX10/11 cannot serialize an array with a legacy packed DDS header");
        return Err(E_NOTIMPL);
    }
    let header_size = if packed.is_some() { 128 } else { 148 };
    let mut total = header_size;
    for mip in 0..desc.mip_levels {
        let (_, size) = pitch(desc, mip)?;
        total = (size as usize)
            .checked_mul(desc.array_size as usize)
            .and_then(|n| n.checked_add(total))
            .ok_or(E_OUTOFMEMORY)?;
    }
    let mut bytes = allocate(total)?;
    bytes.resize(header_size, 0);
    bytes[..4].copy_from_slice(b"DDS ");
    let mut set = |off: usize, n: u32| bytes[off..off + 4].copy_from_slice(&n.to_le_bytes());
    let mut flags = 0x1007 | if compressed { 0x80000 } else { 8 };
    let mut caps = 0x1000;
    if desc.mip_levels > 1 {
        flags |= 0x20000;
        caps |= 0x400000;
    }
    if desc.mip_levels > 1 || desc.array_size > 1 {
        caps |= 8;
    }
    set(4, 124);
    set(8, flags);
    set(12, desc.height);
    set(16, desc.width);
    set(20, if compressed { slice_bytes } else { row });
    set(28, desc.mip_levels);
    set(76, 32);
    set(108, caps);
    if cube != 0 {
        set(112, 0xfe00);
    }
    if let Some(fields) = packed {
        for (i, n) in fields.into_iter().enumerate() {
            set(80 + 4 * i, n);
        }
    } else {
        set(80, 4);
        set(84, u32::from_le_bytes(*b"DX10"));
        set(128, desc.format);
        set(132, D3D11_RESOURCE_DIMENSION_TEXTURE2D);
        set(136, cube);
        set(140, arrays);
        // miscFlags2 must remain zero for D3DX10/11 readers.
    }

    let mut reader = api.readback(texture, desc, desc.mip_levels)?;
    for slice in 0..desc.array_size {
        for mip in 0..desc.mip_levels {
            append(&mut reader, desc, slice, mip, &mut bytes)?;
        }
    }
    if bytes.len() != total {
        return Err(E_FAIL);
    }
    Ok(bytes)
}

unsafe fn raster(api: Api, texture: Object, desc: Desc, format: u32) -> Hr<Vec<u8>> {
    if desc.array_size != 1 {
        log::warn!("D3DX10/11 texture arrays and cubemaps require DDS output");
        return Err(E_NOTIMPL);
    }
    let (width, height) = (desc.width, desc.height);
    let (row, size) = pitch(desc, 0)?;
    let blocks = Blocks::from_dxgi(desc.format);
    let (input, step) = if let Some(blocks) = blocks {
        let (format, stride) = blocks.expanded();
        (Texel::from_dxgi(format)?, stride)
    } else {
        (Texel::from_dxgi(desc.format)?, (row / width) as usize)
    };
    let (output, guid, stride) = if format == D3DX10_IFF_PNG
        && matches!(
            desc.format,
            DXGI_FORMAT_R16_UNORM | DXGI_FORMAT_R16G16_UNORM | DXGI_FORMAT_R16G16B16A16_UNORM
        ) {
        (
            Texel::from_dxgi(DXGI_FORMAT_R16G16B16A16_UNORM)?,
            wic::GUID_WICPixelFormat64bppRGBA,
            width * 8,
        )
    } else {
        (
            Texel::from_dxgi(DXGI_FORMAT_B8G8R8A8_UNORM)?,
            wic::GUID_WICPixelFormat32bppBGRA,
            width * 4,
        )
    };
    let len = stride as usize * height as usize;
    let mut pixels = allocate(len)?;
    let mut source = allocate(size as usize)?;
    {
        let mut reader = api.readback(texture, desc, 1)?;
        append(&mut reader, desc, 0, 0, &mut source)?;
    }
    if let Some(codec) = blocks {
        source = codec.decode(&source, width as usize, height as usize, 1)?;
    }
    if source.len() != width as usize * height as usize * step {
        return Err(E_FAIL);
    }
    pixels.resize(len, 0);
    for (src, dst) in source
        .chunks_exact(step)
        .zip(pixels.chunks_exact_mut((stride / width) as usize))
    {
        output.pack(input.unpack(src), dst, 0.);
    }
    drop(source);
    match format {
        D3DX10_IFF_BMP => wic::encode_bmp(width, height, &guid, stride, &pixels, &[], 96., 96.),
        D3DX10_IFF_PNG => wic::encode_png(width, height, &guid, stride, &pixels, &[], 96., 96.),
        D3DX10_IFF_JPG => wic::encode_jpeg(width, height, &guid, stride, &pixels),
        D3DX10_IFF_TIFF | D3DX10_IFF_GIF => {
            // The shared ImageIO encoder expects straight RGBA8.
            for pixel in pixels.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
            crate::misc::gdiplus::encode_rgba8(width, height, pixels, format == D3DX10_IFF_GIF)
                .ok_or(E_FAIL)
        }
        _ => Err(E_INVALIDARG),
    }
}

unsafe fn save(api: Api, texture: Object, format: u32, out: *mut Object, flags: u32) -> Hr<()> {
    if !writable(out) || flags & !1 != 0 {
        return Err(E_INVALIDARG);
    }
    if flags == 1 {
        // Never replace a caller-owned blob when STF_USEINPUTBLOB is set.
        log::warn!("D3DX10/11 texture save cannot reuse a caller-provided blob");
        return Err(E_NOTIMPL);
    }
    out.write_unaligned(null_mut());
    if texture.is_null() || matches!(api, Api::Eleven(context) if context.is_null()) {
        return Err(E_INVALIDARG);
    }
    let bytes = match format {
        D3DX10_IFF_DDS => dds(api, texture, describe(api, texture)?)?,
        D3DX10_IFF_BMP | D3DX10_IFF_PNG | D3DX10_IFF_JPG | D3DX10_IFF_TIFF | D3DX10_IFF_GIF => {
            raster(api, texture, describe(api, texture)?, format)?
        }
        D3DX10_IFF_WMP => {
            log::warn!("D3DX10/11 texture save has no encoder for format {format}");
            return Err(E_NOTIMPL);
        }
        _ => return Err(E_INVALIDARG),
    };
    if bytes.len() > LIMIT {
        return Err(E_OUTOFMEMORY);
    }
    // Map, Unmap and staging release all run caller callbacks.
    if !writable(out) {
        return Err(E_INVALIDARG);
    }
    out.write_unaligned(blob::new(bytes));
    Ok(())
}

pub unsafe extern "win64" fn D3DX10SaveTextureToMemory(
    texture: Object,
    format: u32,
    out: *mut Object,
    flags: u32,
) -> HRESULT {
    save(Api::Ten, texture, format, out, flags)
        .err()
        .unwrap_or(S_OK)
}

pub unsafe extern "win64" fn D3DX11SaveTextureToMemory(
    context: Object,
    texture: Object,
    format: u32,
    out: *mut Object,
    flags: u32,
) -> HRESULT {
    save(Api::Eleven(context), texture, format, out, flags)
        .err()
        .unwrap_or(S_OK)
}

// Capture the guest filename before invoking Map or other arbitrary caller
// code. Resolve the local target again after encoding, before any truncation.
unsafe fn save_file<T: crate::misc::dbghelp::paths_local::Unit>(
    api: Api,
    texture: Object,
    format: u32,
    name: *const T,
) -> HRESULT {
    use crate::misc::dbghelp::paths_local::{absolute_local, local_file};
    use crate::types::err;
    if name.is_null() || texture.is_null() || matches!(api, Api::Eleven(ctx) if ctx.is_null()) {
        return E_INVALIDARG;
    }
    let Ok(full) = T::input(name).and_then(|s| absolute_local(&s)) else {
        return E_INVALIDARG;
    };
    let mut encoded = null_mut();
    if let Err(hr) = save(api, texture, format, &mut encoded, 0) {
        return hr;
    }
    let dest = crate::strings::to_wide_z(&full);
    let hr = match local_file(&full) {
        Ok(_) => crate::misc::d3dcompiler_47::D3DWriteBlobToFile(encoded, dest.as_ptr(), 1),
        Err(err::ERROR_FILE_NOT_FOUND) => {
            crate::misc::d3dcompiler_47::D3DWriteBlobToFile(encoded, dest.as_ptr(), 0)
        }
        Err(err) => (0x8007_0000u32 | (err & 0xffff)) as HRESULT,
    };
    crate::com::com_call_release(encoded);
    hr
}

pub unsafe extern "win64" fn D3DX10SaveTextureToFileA(
    texture: Object,
    format: u32,
    name: *const u8,
) -> HRESULT {
    save_file(Api::Ten, texture, format, name)
}

pub unsafe extern "win64" fn D3DX10SaveTextureToFileW(
    texture: Object,
    format: u32,
    name: *const u16,
) -> HRESULT {
    save_file(Api::Ten, texture, format, name)
}

pub unsafe extern "win64" fn D3DX11SaveTextureToFileA(
    context: Object,
    texture: Object,
    format: u32,
    name: *const u8,
) -> HRESULT {
    save_file(Api::Eleven(context), texture, format, name)
}

pub unsafe extern "win64" fn D3DX11SaveTextureToFileW(
    context: Object,
    texture: Object,
    format: u32,
    name: *const u16,
) -> HRESULT {
    save_file(Api::Eleven(context), texture, format, name)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::com::{com_call_release, register_vtable_once};
    use crate::d3d11::types::{cpu_access, map_type, usage, D3D11_MAPPED_SUBRESOURCE};
    use crate::misc::d3d10core::{D3D10_MAPPED_TEXTURE2D, DXGI_SAMPLE_DESC};
    use crate::strings::le_u32;
    use std::sync::OnceLock;

    #[repr(C)]
    pub struct Texture {
        table: *const usize,
        pub desc: Desc,
        dimension: u32,
        pub planes: Vec<(u32, Vec<u8>)>,
        mapped: Option<u32>,
        pub log: Vec<u32>,
        pub map_error: HRESULT,
    }

    impl Texture {
        pub fn new(eleven: bool, w: u32, h: u32, fmt: u32, slices: u32, levels: u32) -> Self {
            static V10: OnceLock<[usize; 13]> = OnceLock::new();
            static V11: OnceLock<[usize; 13]> = OnceLock::new();
            let table = register_vtable_once(if eleven { &V11 } else { &V10 }, || {
                let mut v = [0; 13];
                v[7] = get_type as *const () as usize;
                if eleven {
                    v[10] = get_desc as *const () as usize;
                } else {
                    v[10] = map10 as *const () as usize;
                    v[11] = unmap as *const () as usize;
                    v[12] = get_desc as *const () as usize;
                }
                v
            });
            let desc = Desc {
                width: w,
                height: h,
                format: fmt,
                array_size: slices,
                mip_levels: levels,
                usage: usage::STAGING,
                cpu_access_flags: cpu_access::READ,
                sample_desc: DXGI_SAMPLE_DESC {
                    count: 1,
                    quality: 0,
                },
                ..Desc::default()
            };
            let mut planes = Vec::new();
            for i in 0..slices * levels {
                let (stride, size) = pitch(desc, i % levels).unwrap();
                let mut bytes = Vec::new();
                for row in 0..size / stride {
                    if row > 0 {
                        bytes.extend([0xab; 3]);
                    }
                    bytes.extend(vec![i as u8 + 1; stride as usize]);
                }
                planes.push((stride + 3, bytes));
            }
            Self {
                table,
                desc,
                dimension: 3,
                planes,
                mapped: None,
                log: Vec::new(),
                map_error: S_OK,
            }
        }

        fn capture(&mut self, eleven: bool, format: u32) -> Hr<Vec<u8>> {
            static CTX: OnceLock<[usize; 16]> = OnceLock::new();
            let mut table = register_vtable_once(&CTX, || {
                let mut t = [0; 16];
                t[14] = map11 as *const () as usize;
                t[15] = unmap11 as *const () as usize;
                t
            });
            let texture = std::ptr::from_mut(self).cast();
            let mut result = [0xcau8; 10];
            unsafe {
                let ptr = result.as_mut_ptr().add(1).cast::<Object>();
                let hr = if eleven {
                    D3DX11SaveTextureToMemory(
                        std::ptr::from_mut(&mut table).cast(),
                        texture,
                        format,
                        ptr,
                        0,
                    )
                } else {
                    D3DX10SaveTextureToMemory(texture, format, ptr, 0)
                };
                assert_eq!((result[0], result[9]), (0xca, 0xca));
                assert!(self.mapped.is_none());
                let blob = ptr.read_unaligned();
                if hr < 0 {
                    assert!(blob.is_null());
                    return Err(hr);
                }
                assert!(!blob.is_null());
                let bytes = (*blob.cast::<crate::d3d12::com::Obj<blob::Blob>>())
                    .inner
                    .0
                    .clone();
                assert_eq!(com_call_release(blob), 0);
                Ok(bytes)
            }
        }
    }

    unsafe extern "win64" fn get_type(obj: Object, out: *mut u32) {
        out.write_unaligned((*obj.cast::<Texture>()).dimension);
    }

    unsafe extern "win64" fn get_desc(obj: Object, out: *mut Desc) {
        out.write_unaligned((*obj.cast::<Texture>()).desc);
    }

    unsafe extern "win64" fn map10(
        obj: Object,
        sub: u32,
        how: u32,
        flags: u32,
        out: *mut D3D10_MAPPED_TEXTURE2D,
    ) -> HRESULT {
        let tex = &mut *obj.cast::<Texture>();
        if tex.map_error < 0 {
            return tex.map_error;
        }
        let access = match how {
            map_type::READ => cpu_access::READ,
            map_type::WRITE => cpu_access::WRITE,
            map_type::READ_WRITE => cpu_access::READ | cpu_access::WRITE,
            _ => return E_INVALIDARG,
        };
        if tex.desc.cpu_access_flags & access != access || flags != 0 || tex.mapped.is_some() {
            return E_INVALIDARG;
        }
        let Some((pitch, plane)) = tex.planes.get_mut(sub as usize) else {
            return E_INVALIDARG;
        };
        tex.log.push(sub);
        tex.mapped = Some(sub);
        out.write_unaligned(D3D10_MAPPED_TEXTURE2D {
            data: plane.as_mut_ptr().cast(),
            row_pitch: *pitch,
        });
        S_OK
    }

    unsafe extern "win64" fn unmap(obj: Object, sub: u32) {
        let tex = &mut *obj.cast::<Texture>();
        if tex.mapped == Some(sub) {
            tex.log.push(!sub);
            tex.mapped = None;
        }
    }

    unsafe extern "win64" fn map11(
        _ctx: Object,
        texture: Object,
        sub: u32,
        how: u32,
        flags: u32,
        out: *mut D3D11_MAPPED_SUBRESOURCE,
    ) -> HRESULT {
        let mut rect = D3D10_MAPPED_TEXTURE2D {
            data: null_mut(),
            row_pitch: 0,
        };
        let hr = map10(texture, sub, how, flags, &mut rect);
        if hr >= 0 {
            out.write_unaligned(D3D11_MAPPED_SUBRESOURCE {
                pData: rect.data,
                RowPitch: rect.row_pitch,
                DepthPitch: 0,
            });
        }
        hr
    }

    unsafe extern "win64" fn unmap11(_ctx: Object, texture: Object, sub: u32) {
        unmap(texture, sub);
    }

    #[test]
    fn memory_dds_preserves_cube_array_mips_and_strips_row_padding() {
        for eleven in [false, true] {
            let mut tex = Texture::new(eleven, 8, 8, DXGI_FORMAT_BC1_UNORM, 12, 3);
            tex.desc.misc_flags = D3D11_RESOURCE_MISC_TEXTURECUBE;
            let dds = tex.capture(eleven, D3DX10_IFF_DDS).unwrap();
            let word = |off| le_u32(&dds, off).unwrap();
            assert_eq!(&dds[..4], b"DDS ");
            assert_eq!(
                (word(4), word(8), word(20), word(28)),
                (124, 0xa1007, 32, 3)
            );
            assert_eq!((word(108), word(112)), (0x401008, 0xfe00));
            assert_eq!(&dds[84..88], b"DX10");
            assert_eq!(
                (word(128), word(132), word(136), word(140), word(144)),
                (71, 3, 4, 2, 0)
            );
            assert_eq!(dds.len(), 148 + 12 * (32 + 8 + 8));
            let mut payload = &dds[148..];
            for i in 0..36u32 {
                let n = if i % 3 == 0 { 32 } else { 8 };
                assert_eq!(&payload[..n], vec![i as u8 + 1; n]);
                payload = &payload[n..];
                let pos = i as usize * 2;
                assert_eq!(&tex.log[pos..pos + 2], &[i, !i]);
            }
            let info = parse_image_info(&dds).unwrap();
            assert_eq!((info.width, info.array_size, info.mip_levels), (8, 12, 3));
        }
    }

    #[test]
    fn memory_dds_legacy_masks_and_bc_bitmap_pixels() {
        let mut tex = Texture::new(false, 2, 1, DXGI_FORMAT_B5G6R5_UNORM, 1, 1);
        tex.planes[0].1.copy_from_slice(&[0xe0, 0x07, 0x00, 0xf8]);
        let bytes = tex.capture(false, D3DX10_IFF_DDS).unwrap();
        assert_eq!(bytes.len(), 132);
        assert_eq!(&bytes[128..], &[0xe0, 0x07, 0x00, 0xf8]);
        for (i, n) in [0x40, 0, 16, 0xf800, 0x7e0, 0x1f, 0]
            .into_iter()
            .enumerate()
        {
            assert_eq!(le_u32(&bytes, 80 + i * 4), Some(n));
        }
        tex.desc.array_size = 2;
        assert_eq!(tex.capture(false, D3DX10_IFF_DDS), Err(E_NOTIMPL));
        tex.desc.format = DXGI_FORMAT_BC7_UNORM;
        assert_eq!(tex.capture(false, D3DX10_IFF_DDS), Err(E_INVALIDARG));
        assert_eq!(tex.log, [0, !0]);

        let mut tex = Texture::new(true, 3, 2, DXGI_FORMAT_BC1_UNORM, 1, 1);
        // All texels select color 0, which is red in RGB565.
        tex.planes[0]
            .1
            .copy_from_slice(&[0, 0xf8, 0, 0, 0, 0, 0, 0]);
        let bmp = tex.capture(true, D3DX10_IFF_BMP).unwrap();
        let off = le_u32(&bmp, 10).unwrap() as usize;
        assert_eq!(&bmp[off..], [0, 0, 255, 255].repeat(6));
        assert_eq!(tex.log, [0, !0]);
    }

    #[test]
    fn memory_raster_encoders_keep_orientation_channels_and_precision() {
        let mut tex = Texture::new(false, 2, 2, DXGI_FORMAT_R8G8B8A8_UNORM, 1, 2);
        tex.planes[0].1.copy_from_slice(&[
            1, 2, 3, 4, 5, 6, 7, 8, 0xcd, 0xcd, 0xcd, 9, 10, 11, 12, 13, 14, 15, 16,
        ]);
        let bmp = tex.capture(false, D3DX10_IFF_BMP).unwrap();
        let pixels = le_u32(&bmp, 10).unwrap() as usize;
        assert_eq!(&bmp[..2], b"BM");
        assert_eq!(
            &bmp[pixels..],
            &[11, 10, 9, 12, 15, 14, 13, 16, 3, 2, 1, 4, 7, 6, 5, 8]
        );
        assert_eq!(tex.log, [0, !0]);
        let png = tex.capture(false, D3DX10_IFF_PNG).unwrap();
        assert_eq!(&png[24..26], &[8, 6]);
        let decoded = wic::decode_png(&png).unwrap();
        assert_eq!(
            decoded.frames[0].pixels,
            [3, 2, 1, 4, 7, 6, 5, 8, 11, 10, 9, 12, 15, 14, 13, 16]
        );
        let jpg = tex.capture(false, D3DX10_IFF_JPG).unwrap();
        let info = parse_image_info(&jpg).unwrap();
        assert_eq!(
            (info.width, info.height, info.container),
            (2, 2, ImageContainer::Jpg)
        );

        let mut tex16 = Texture::new(true, 1, 1, DXGI_FORMAT_R16G16B16A16_UNORM, 1, 1);
        tex16.planes[0].1.copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        let png = tex16.capture(true, D3DX10_IFF_PNG).unwrap();
        assert_eq!(&png[24..26], &[16, 6]);
        let decoded = wic::decode_png(&png).unwrap();
        assert_eq!(decoded.frames[0].pixels, [1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn gif_and_tiff_saves_roundtrip_real_top_level_colors() {
        let expected = [
            255u8, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        for (eleven, format, container) in [
            (false, D3DX10_IFF_TIFF, ImageContainer::Tiff),
            (true, D3DX10_IFF_GIF, ImageContainer::Gif),
        ] {
            let mut tex = Texture::new(eleven, 2, 2, DXGI_FORMAT_R8G8B8A8_UNORM, 1, 2);
            tex.planes[0].1[..8].copy_from_slice(&expected[..8]);
            tex.planes[0].1[11..].copy_from_slice(&expected[8..]);
            let data = tex.capture(eleven, format).unwrap();
            let info = parse_image_info(&data).unwrap();
            assert_eq!((info.width, info.height, info.container), (2, 2, container));
            let decoded =
                decode_image_to_texture(&data, 2, 2, 1, DXGI_FORMAT_R8G8B8A8_UNORM, true).unwrap();
            assert_eq!(decoded.subresources[0].data, expected);
            assert_eq!(tex.log, [0, !0]);
        }
    }

    #[test]
    fn memory_save_failures_balance_map_only_on_success() {
        const DENIED: HRESULT = 0x8007_0005u32 as i32;
        let mut tex = Texture::new(true, 2, 2, DXGI_FORMAT_R8G8B8A8_UNORM, 1, 1);
        tex.map_error = DENIED;
        assert_eq!(tex.capture(true, D3DX10_IFF_DDS), Err(DENIED));
        assert!(tex.log.is_empty());
        tex.map_error = S_OK;
        tex.planes[0].0 = 7;
        assert_eq!(tex.capture(true, D3DX10_IFF_DDS), Err(E_FAIL));
        assert_eq!(tex.log, [0, !0]);
        tex.dimension = 4;
        assert_eq!(tex.capture(true, D3DX10_IFF_DDS), Err(E_NOTIMPL));
        tex.dimension = 3;
        tex.desc.array_size = 2;
        assert_eq!(tex.capture(true, D3DX10_IFF_PNG), Err(E_NOTIMPL));
        assert_eq!(tex.capture(true, D3DX10_IFF_WMP), Err(E_NOTIMPL));
        tex.desc.array_size = 2048;
        tex.desc.width = 4096;
        tex.desc.height = 4096;
        assert_eq!(tex.capture(true, D3DX10_IFF_DDS), Err(E_OUTOFMEMORY));
        assert_eq!(tex.log, [0, !0]);
        unsafe {
            let obj = std::ptr::from_mut(&mut tex).cast();
            let mut existing = obj;
            assert_eq!(
                D3DX10SaveTextureToMemory(obj, D3DX10_IFF_BMP, &mut existing, 1),
                E_NOTIMPL
            );
            assert_eq!(existing, obj);
            assert_eq!(
                D3DX11SaveTextureToMemory(null_mut(), obj, D3DX10_IFF_DDS, &mut existing, 0),
                E_INVALIDARG
            );
            assert!(existing.is_null());
            assert_eq!(
                D3DX10SaveTextureToMemory(obj, D3DX10_IFF_DDS, usize::MAX as _, 0),
                E_INVALIDARG
            );
        }
    }

    #[test]
    fn file_save_matches_encoded_bytes_and_rejects_failed_readback_or_links() {
        let root = std::env::temp_dir().join(format!(
            "d3dx_files_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\TextureDest", &root);
        let mut tex = Texture::new(false, 2, 2, DXGI_FORMAT_R8G8B8A8_UNORM, 1, 1);
        let expected = tex.capture(false, D3DX10_IFF_DDS).unwrap();
        let obj = std::ptr::from_mut(&mut tex).cast();
        let target = root.join("test.dds");
        let name = c"Q:\\TextureDest\\test.dds".as_ptr().cast();
        let wide = crate::strings::to_wide_z(r"Q:\TextureDest\test.dds");
        let mut odd = vec![0xadu8; 1];
        odd.extend(wide.iter().copied().flat_map(u16::to_le_bytes));
        unsafe {
            assert_eq!(D3DX10SaveTextureToFileA(obj, D3DX10_IFF_DDS, name), S_OK);
            assert_eq!(std::fs::read(&target).unwrap(), expected);
            tex.map_error = E_FAIL;
            assert_eq!(
                D3DX10SaveTextureToFileW(obj, D3DX10_IFF_BMP, wide.as_ptr()),
                E_FAIL
            );
            assert_eq!(std::fs::read(&target).unwrap(), expected);
            tex.map_error = S_OK;
            assert_eq!(
                D3DX10SaveTextureToFileW(obj, D3DX10_IFF_BMP, odd.as_ptr().add(1).cast()),
                S_OK
            );
            let bytes = std::fs::read(&target).unwrap();
            assert_eq!(bytes, tex.capture(false, D3DX10_IFF_BMP).unwrap());
            std::os::unix::fs::symlink(&target, root.join("link.dds")).unwrap();
            let link = c"Q:\\TextureDest\\link.dds".as_ptr().cast();
            assert!(D3DX10SaveTextureToFileA(obj, D3DX10_IFF_DDS, link) < 0);
            assert_eq!(std::fs::read(&target).unwrap(), bytes);
            assert_eq!(
                D3DX11SaveTextureToFileW(null_mut(), obj, D3DX10_IFF_DDS, wide.as_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                D3DX10SaveTextureToFileA(obj, D3DX10_IFF_DDS, usize::MAX as _),
                E_INVALIDARG
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn memory_save_exports_have_win64_signatures() {
        let ten: unsafe extern "win64" fn(Object, u32, *mut Object, u32) -> HRESULT =
            D3DX10SaveTextureToMemory;
        let eleven: unsafe extern "win64" fn(Object, Object, u32, *mut Object, u32) -> HRESULT =
            D3DX11SaveTextureToMemory;
        assert_eq!(
            crate::lookup("d3dx10_43.dll", "D3DX10SaveTextureToMemory"),
            Some(ten as *const ())
        );
        assert_eq!(
            crate::lookup("d3dx11_43.dll", "D3DX11SaveTextureToMemory"),
            Some(eleven as *const ())
        );
    }
}
