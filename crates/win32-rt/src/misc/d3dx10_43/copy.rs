//! D3DX10LoadTextureFromTexture. Selection, validation and in-place
//! traversal follow Wine 12.0-rc2 dlls/d3dx10_43/{texture.c,tests/d3dx10.c}.
//! Copyright 2020 Ziqing Hui and 2016 Nikolay Sivov for CodeWeavers.
//! LGPL-2.1-or-later.
//!
//! Only the caller's COM interfaces are used. The destination must be a
//! CPU-writable Texture2D. No copy command is submitted for an output that
//! cannot be mapped and checked.

use super::readback::Api;
use super::texture::{
    is_block_compressed, is_srgb, resample, surface_pitch, validate_filter, Blocks, Texel, LIMIT,
    SRGB_IN, SRGB_OUT,
};
use crate::d3d11::types::{cpu_access, usage, D3D11_BOX as Box3};
use crate::kernel32::memory::inaccessible;
use crate::misc::d3d10core::D3D10_TEXTURE2D_DESC as Desc;
use crate::misc::d3dx11_43::D3DX11_TEXTURE_LOAD_INFO as LoadInfo;
use crate::misc::d3dx9_43::image::*;
use crate::types::{E_FAIL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, HRESULT, S_OK};
use std::ffi::c_void;

type Object = *mut c_void;
type Hr<T> = Result<T, HRESULT>;

// D3DX10Tex.h and D3DX11Tex.h use the same six-UINT box and the
// same load record (two pointers and eight UINTs) on Windows x64.
const _: () = {
    assert!(size_of::<Box3>() == 24);
    assert!(size_of::<LoadInfo>() == 48);
    assert!(std::mem::offset_of!(LoadInfo, SrcFirstMip) == 16);
    assert!(std::mem::offset_of!(LoadInfo, MipFilter) == 44);
};

unsafe fn optional<T: Copy>(ptr: *const T) -> Hr<Option<T>> {
    if ptr.is_null() {
        return Ok(None);
    }
    if inaccessible(ptr as usize, size_of::<T>(), false).is_some() {
        return Err(E_INVALIDARG);
    }
    Ok(Some(ptr.read_unaligned()))
}

unsafe fn selection(ptr: *const Box3) -> Hr<Option<Box3>> {
    let selected = optional(ptr)?;
    if selected.is_some_and(|b| b.left > b.right || b.top > b.bottom || b.front > b.back) {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(selected)
}

#[derive(Clone, Copy)]
struct Area {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

impl Area {
    // The incoming box is relative to the first selected mip. Equal
    // endpoints select one texel. Clamp first, before adding one to an
    // endpoint that might have been UINT_MAX.
    fn new(desc: Desc, level: u32, selected: Option<Box3>) -> Self {
        let width = (desc.width >> level).max(1);
        let height = (desc.height >> level).max(1);
        let Some(b) = selected else {
            return Self {
                x: 0,
                y: 0,
                width,
                height,
            };
        };
        let x = b.left.min(width - 1);
        let y = b.top.min(height - 1);
        Self {
            x,
            y,
            width: b.right.min(width).max(x + 1) - x,
            height: b.bottom.min(height).max(y + 1) - y,
        }
    }

    fn next(self, desc: Desc, level: u32) -> Self {
        Self::new(
            desc,
            level,
            Some(Box3 {
                left: self.x / 2,
                top: self.y / 2,
                front: 0,
                right: (self.x + self.width) / 2,
                bottom: (self.y + self.height) / 2,
                back: 1,
            }),
        )
    }

    fn image(self, format: u32) -> D3DX10_IMAGE_INFO {
        D3DX10_IMAGE_INFO {
            Width: self.width,
            Height: self.height,
            Depth: 1,
            ArraySize: 1,
            MipLevels: 1,
            Format: format,
            ResourceDimension: D3D11_RESOURCE_DIMENSION_TEXTURE2D,
            ..Default::default()
        }
    }

    fn offset(self, format: u32) -> Hr<(usize, usize)> {
        let x = if self.x == 0 {
            0
        } else {
            surface_pitch(format, self.x, 1)?.0
        };
        let y = if is_block_compressed(format) {
            self.y / 4
        } else {
            self.y
        };
        Ok((x as usize, y as usize))
    }

    // A compressed write may cover a partial block only at the edge of
    // the texture. Otherwise recompression would also change neighbors.
    fn aligned(self, desc: Desc, level: u32) -> bool {
        let (bw, bh) = if is_block_compressed(desc.format) {
            (4, 4)
        } else if desc.format == 66 {
            (8, 1)
        } else if matches!(desc.format, 68 | 69) {
            (2, 1)
        } else {
            return true;
        };
        self.x % bw == 0
            && self.y % bh == 0
            && (self.width % bw == 0 || self.x + self.width == (desc.width >> level).max(1))
            && (self.height % bh == 0 || self.y + self.height == (desc.height >> level).max(1))
    }

    fn crop(self, mut plane: DecodedSubresource, format: u32) -> Hr<DecodedSubresource> {
        let (x, y) = self.offset(format)?;
        let (row, size) = surface_pitch(format, self.width, self.height)?;
        let (stride, bytes) = (plane.row_pitch as usize, row as usize);
        if x + bytes > stride || size as usize > plane.data.len() {
            return Err(E_FAIL);
        }
        if x != 0 || y != 0 || stride != bytes {
            for i in 0..(size / row) as usize {
                let start = (y + i) * stride + x;
                if start + bytes > plane.data.len() {
                    return Err(E_FAIL);
                }
                plane.data.copy_within(start..start + bytes, i * bytes);
            }
        }
        plane.data.truncate(size as usize);
        plane.row_pitch = row;
        plane.slice_pitch = size;
        Ok(plane)
    }
}

struct Step {
    source: Area,
    destination: Area,
    // None generates this mip from the previous destination area.
    level: Option<u32>,
    filter: u32,
    expand: bool,
}

impl Step {
    fn raw_copy(&self, src: u32, dst: u32) -> bool {
        src == dst
            && self.source.width == self.destination.width
            && self.source.height == self.destination.height
            && !self.expand
            && (self.filter & SRGB_IN != 0) == (self.filter & SRGB_OUT != 0)
    }

    fn validate(&self, src: Desc, dst: Desc, mip: u32) -> Hr<()> {
        if !self.destination.aligned(dst, mip) {
            log::warn!("D3DX10LoadTextureFromTexture cannot update part of a packed block");
            return Err(E_NOTIMPL);
        }
        let src_format = if self.level.is_some() {
            src.format
        } else {
            dst.format
        };
        if self.raw_copy(src_format, dst.format) {
            return Ok(());
        }
        for format in [src_format, dst.format] {
            if Blocks::from_dxgi(format).is_none() {
                Texel::from_dxgi(format)?;
            }
        }
        Ok(())
    }

    fn convert(
        &self,
        mut plane: DecodedSubresource,
        src: Desc,
        dst: Desc,
    ) -> Hr<DecodedSubresource> {
        let mut format = src.format;
        if let Some(level) = self.level {
            if self.expand {
                // An unaligned compressed source box needs actual texels,
                // not the adjacent unused pixels in the same block.
                let codec = Blocks::from_dxgi(format).ok_or(E_NOTIMPL)?;
                let w = (src.width >> level).max(1);
                let h = (src.height >> level).max(1);
                plane.data = codec.decode(&plane.data, w as usize, h as usize, 1)?;
                let (expanded, stride) = codec.expanded();
                plane.row_pitch = w * stride as u32;
                plane.slice_pitch = plane.row_pitch * h;
                format = if is_srgb(format) {
                    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
                } else {
                    expanded
                };
            }
            plane = self.source.crop(plane, format)?;
        } else {
            format = dst.format;
        }
        if self.raw_copy(format, dst.format) {
            Ok(plane)
        } else {
            resample(
                &plane,
                &self.source.image(format),
                0,
                &self.destination.image(dst.format),
                0,
                self.filter,
            )
        }
    }
}

fn count(requested: u32, available: u32) -> u32 {
    if requested == 0 {
        available
    } else {
        requested.min(available)
    }
}

unsafe fn transfer(source: Object, input: *const c_void, target: Object) -> Hr<()> {
    if source.is_null() || target.is_null() {
        return Err(D3DERR_INVALIDCALL);
    }
    // Snapshot both records before invoking any foreign method. Zero
    // requests the available count and default linear filter, as does
    // D3DX10_DEFAULT.
    let info = optional(input.cast::<LoadInfo>())?.unwrap_or_else(|| std::mem::zeroed());
    let src_box = selection(info.pSrcBox)?;
    let dst_box = selection(info.pDstBox)?;
    if source == target
        && info.SrcFirstMip == info.DstFirstMip
        && info.SrcFirstElement == info.DstFirstElement
    {
        return Err(D3DERR_INVALIDCALL);
    }

    let api = Api::Ten;
    let src = api.describe_resource(source)?;
    let dst = if source == target {
        src
    } else {
        api.describe_resource(target)?
    };
    if dst.usage == usage::IMMUTABLE {
        return Err(D3DERR_INVALIDCALL);
    }
    if info.DstFirstMip >= dst.mip_levels
        || info.SrcFirstElement >= src.array_size
        || info.DstFirstElement >= dst.array_size
    {
        // An empty selection does not validate unused filter flags.
        return Ok(());
    }
    let first = info.SrcFirstMip.min(src.mip_levels - 1);
    let slices = count(
        info.NumElements,
        (src.array_size - info.SrcFirstElement).min(dst.array_size - info.DstFirstElement),
    );
    let levels = count(info.NumMips, dst.mip_levels - info.DstFirstMip);
    let supplied = (src.mip_levels - first).min(levels);
    let filter = validate_filter(info.Filter)?;
    let mip_filter = if levels > supplied {
        validate_filter(info.MipFilter)?
    } else {
        1
    };
    if src.format >= 94 || dst.format >= 94 {
        return Err(E_INVALIDARG);
    }
    if src.sample_desc.count > 1 || dst.sample_desc.count > 1 {
        log::warn!("D3DX10LoadTextureFromTexture requires resolved 2D textures");
        return Err(E_NOTIMPL);
    }
    if dst.usage != usage::STAGING || dst.cpu_access_flags & cpu_access::WRITE == 0 {
        log::warn!("D3DX10LoadTextureFromTexture requires a CPU-writable staging destination");
        return Err(E_NOTIMPL);
    }
    let mut from = Area::new(src, first, src_box);
    let mut to = Area::new(dst, info.DstFirstMip, dst_box);
    let mut steps = Vec::with_capacity(levels as usize);
    let (mut input_budget, mut output_budget) = (LIMIT, LIMIT);
    // Reject malformed or unsupported lower levels before mutating the
    // first destination. The descriptor limits cap this list at 14 mips.
    for index in 0..levels {
        let mip = info.DstFirstMip + index;
        let level = (index < supplied).then_some(first + index);
        let expand = level.is_some_and(|n| !from.aligned(src, n));
        let step = Step {
            source: from,
            destination: to,
            level,
            filter: if level.is_some() { filter } else { mip_filter },
            expand,
        };
        step.validate(src, dst, mip)?;
        if let Some(n) = level {
            let (_, size) = surface_pitch(
                src.format,
                (src.width >> n).max(1),
                (src.height >> n).max(1),
            )?;
            input_budget = input_budget
                .checked_sub(size as usize * slices as usize)
                .ok_or(E_OUTOFMEMORY)?;
        }
        let (_, size) = surface_pitch(dst.format, to.width, to.height)?;
        output_budget = output_budget
            .checked_sub(size as usize * slices as usize)
            .ok_or(E_OUTOFMEMORY)?;
        steps.push(step);
        from = if index + 1 < supplied {
            from.next(src, first + index + 1)
        } else {
            to
        };
        to = to.next(dst, mip + 1);
    }

    let mut writer = api.writer(target, dst)?;
    let mut reader = api.readback(source, src, first + supplied)?;
    // The iteration order matters for a texture copied into itself. A
    // later read intentionally observes an earlier successful write.
    for slice in 0..slices {
        let mut previous = None;
        for (i, step) in steps.iter().enumerate() {
            let plane = match step.level {
                Some(level) => reader.read(info.SrcFirstElement + slice, level)?,
                None => previous.take().ok_or(E_FAIL)?,
            };
            let converted = step.convert(plane, src, dst)?;
            let (x, y) = step.destination.offset(dst.format)?;
            writer.write_region(
                info.DstFirstElement + slice,
                info.DstFirstMip + i as u32,
                x,
                y,
                converted.row_pitch as usize,
                &converted.data,
            )?;
            previous = Some(converted);
        }
    }
    Ok(())
}

pub(super) unsafe fn load(source: Object, input: *const c_void, target: Object) -> HRESULT {
    transfer(source, input, target).err().unwrap_or(S_OK)
}

#[cfg(test)]
mod tests {
    use super::super::{save::tests::Texture, D3DX10LoadTextureFromTexture};
    use super::*;
    use std::ptr::{from_mut, null, null_mut};

    fn object(t: &mut Texture) -> Object {
        from_mut(t).cast()
    }

    fn run(src: Object, info: &LoadInfo, dst: Object) -> HRESULT {
        let mut bytes = [0xccu8; size_of::<LoadInfo>() + 2];
        unsafe {
            let ptr = bytes.as_mut_ptr().add(1).cast::<LoadInfo>();
            ptr.write_unaligned(*info);
            let before = bytes;
            let hr = D3DX10LoadTextureFromTexture(src, ptr.cast(), dst);
            assert_eq!(bytes, before);
            hr
        }
    }

    fn options() -> LoadInfo {
        LoadInfo {
            pSrcBox: null_mut(),
            pDstBox: null_mut(),
            SrcFirstMip: 0,
            DstFirstMip: 0,
            NumMips: D3DX_DEFAULT,
            SrcFirstElement: 0,
            DstFirstElement: 0,
            NumElements: D3DX_DEFAULT,
            Filter: D3DX_DEFAULT,
            MipFilter: D3DX_DEFAULT,
        }
    }

    #[test]
    fn staging_copy_converts_padded_arrays_and_filters_missing_mips() {
        let mut src = Texture::new(false, 2, 2, DXGI_FORMAT_R8G8B8A8_UNORM, 2, 1);
        let mut dst = Texture::new(false, 2, 2, DXGI_FORMAT_B8G8R8A8_UNORM, 2, 2);
        dst.desc.cpu_access_flags = cpu_access::WRITE;
        src.planes[0].1.copy_from_slice(&[
            255, 0, 0, 255, 0, 255, 0, 255, 88, 99, 77, 0, 0, 255, 255, 255, 255, 255, 255,
        ]);
        src.planes[1].1.fill(0x3a);
        unsafe {
            assert_eq!(
                D3DX10LoadTextureFromTexture(object(&mut src), null(), object(&mut dst)),
                S_OK
            );
        }
        assert_eq!(src.log, [0, !0, 1, !1]);
        assert_eq!(dst.log, [0, !0, 1, !1, 2, !2, 3, !3]);
        assert_eq!(
            dst.planes[0].1,
            [
                0, 0, 255, 255, 0, 255, 0, 255, 0xab, 0xab, 0xab, 255, 0, 0, 255, 255, 255, 255,
                255,
            ]
        );
        assert_eq!(dst.planes[1].1, [128, 128, 128, 255]);
        assert_eq!(&dst.planes[2].1[..8], &[0x3a; 8]);
        assert_eq!(&dst.planes[2].1[8..11], &[0xab; 3]);
        assert_eq!(&dst.planes[2].1[11..], &[0x3a; 8]);
        assert_eq!(dst.planes[3].1, [0x3a; 4]);
    }

    #[test]
    fn unaligned_boxes_select_mip_and_slice_without_touching_neighbors() {
        let mut src = Texture::new(false, 4, 4, DXGI_FORMAT_R8_UNORM, 2, 2);
        let mut dst = Texture::new(false, 4, 4, DXGI_FORMAT_R8_UNORM, 3, 2);
        dst.desc.cpu_access_flags |= cpu_access::WRITE;
        src.planes[3]
            .1
            .copy_from_slice(&[10, 20, 88, 88, 88, 30, 40]);
        let mut src_bytes = [0u8; 25];
        let mut dst_bytes = [0u8; 25];
        let mut info = options();
        unsafe {
            info.pSrcBox = src_bytes.as_mut_ptr().add(1).cast::<Box3>();
            info.pSrcBox.write_unaligned(Box3 {
                left: 1,
                top: 0,
                front: 0,
                right: 2,
                bottom: 2,
                back: 1,
            });
            info.pDstBox = dst_bytes.as_mut_ptr().add(1).cast::<Box3>();
            info.pDstBox.write_unaligned(Box3 {
                left: 2,
                top: 1,
                front: 0,
                right: 3,
                bottom: 3,
                back: 1,
            });
        }
        info.SrcFirstElement = 1;
        info.DstFirstElement = 1;
        info.SrcFirstMip = 1;
        info.NumMips = 1;
        info.NumElements = 0;
        info.MipFilter = 9; // No missing level, so ignored.
        let before = dst.planes.clone();
        assert_eq!(run(object(&mut src), &info, object(&mut dst)), S_OK);
        let mut expected = before;
        expected[2].1[7 + 2] = 20;
        expected[2].1[14 + 2] = 40;
        assert_eq!(dst.planes, expected);
        assert_eq!(src.log, [3, !3]);
        assert_eq!(dst.log, [2, !2]);
        // Collapsed boxes select one pixel. No unsigned wrap at UINT_MAX.
        unsafe {
            info.pSrcBox.write_unaligned(Box3 {
                left: u32::MAX,
                top: u32::MAX,
                front: 0,
                right: u32::MAX,
                bottom: u32::MAX,
                back: 0,
            });
            info.pDstBox.write_unaligned(Box3::default());
        }
        info.SrcFirstMip = u32::MAX;
        info.DstFirstMip = 1;
        assert_eq!(run(object(&mut src), &info, object(&mut dst)), S_OK);
        expected[3].1[0] = 40;
        assert_eq!(dst.planes, expected);
    }

    #[test]
    fn same_texture_observes_prior_copies_after_each_unmap() {
        let mut tex = Texture::new(false, 8, 8, DXGI_FORMAT_R8_UNORM, 1, 4);
        tex.desc.cpu_access_flags |= cpu_access::WRITE;
        let ptr = object(&mut tex);
        let mut info = options();
        assert_eq!(run(ptr, &info, ptr), D3DERR_INVALIDCALL);
        info.DstFirstMip = 1;
        info.Filter = 1;
        info.MipFilter = 9;
        info.NumMips = 0;
        assert_eq!(run(ptr, &info, ptr), S_OK);
        assert_eq!(tex.log, [0, !0, 1, !1, 1, !1, 2, !2, 2, !2, 3, !3]);
        assert_eq!(tex.planes[3].1, [1]);
        tex.log.clear();
        tex.planes[3].1[0] = 0x6e;
        info.SrcFirstMip = 3;
        info.DstFirstMip = 0;
        info.Filter = 2;
        info.MipFilter = 2;
        assert_eq!(run(ptr, &info, ptr), S_OK);
        assert_eq!(tex.log, [3, !3, 0, !0, 1, !1, 2, !2, 3, !3]);
        for (level, (stride, pixels)) in tex.planes.iter().enumerate() {
            let edge = 8 >> level;
            for row in pixels.chunks(*stride as usize) {
                assert!(row[..edge].iter().all(|&b| b == 0x6e));
                assert!(row[edge..].iter().all(|&b| b == 0xab));
            }
        }
    }

    #[test]
    fn compressed_boxes_decode_across_edges_and_preserve_whole_block_bytes() {
        let mut src = Texture::new(false, 8, 4, DXGI_FORMAT_BC1_UNORM, 1, 1);
        src.planes[0]
            .1
            .copy_from_slice(&[0, 0xf8, 0, 0, 0, 0, 0, 0, 0x1f, 0, 0, 0, 0, 0, 0, 0]);
        let mut dst = Texture::new(false, 2, 1, DXGI_FORMAT_R8G8B8A8_UNORM, 1, 1);
        dst.desc.cpu_access_flags = cpu_access::WRITE;
        let mut selected = Box3 {
            left: 3,
            top: 2,
            front: 0,
            right: 5,
            bottom: 3,
            back: 1,
        };
        let mut info = options();
        info.pSrcBox = from_mut(&mut selected);
        assert_eq!(run(object(&mut src), &info, object(&mut dst)), S_OK);
        assert_eq!(dst.planes[0].1, [255, 0, 0, 255, 0, 0, 255, 255]);

        let mut dst = Texture::new(false, 8, 4, DXGI_FORMAT_BC1_UNORM, 1, 1);
        dst.desc.cpu_access_flags |= cpu_access::WRITE;
        info.pSrcBox = null_mut();
        info.pDstBox = from_mut(&mut selected);
        assert_eq!(run(object(&mut src), &info, object(&mut dst)), E_NOTIMPL);
        assert!(dst.log.is_empty());
        let mut first = Box3 {
            left: 0,
            top: 0,
            front: 0,
            right: 4,
            bottom: 4,
            back: 1,
        };
        let mut second = Box3 {
            left: 4,
            top: 0,
            front: 0,
            right: 8,
            bottom: 4,
            back: 1,
        };
        info.pSrcBox = from_mut(&mut first);
        info.pDstBox = from_mut(&mut second);
        src.planes[0].1[..8].copy_from_slice(&[0xa9, 0xb7, 0, 3, 0, 1, 8, 7]);
        assert_eq!(run(object(&mut src), &info, object(&mut dst)), S_OK);
        assert_eq!(&dst.planes[0].1[..8], &[1; 8]);
        assert_eq!(&dst.planes[0].1[8..], &src.planes[0].1[..8]);
    }

    #[test]
    fn copy_validation_precedes_maps_and_keeps_callback_failures() {
        let mut src = Texture::new(false, 2, 2, DXGI_FORMAT_R8_UNORM, 1, 1);
        let mut dst = Texture::new(false, 2, 2, DXGI_FORMAT_R8_UNORM, 1, 2);
        dst.desc.cpu_access_flags = cpu_access::WRITE;
        let mut info = options();
        let (a, b) = (object(&mut src), object(&mut dst));
        assert_eq!(run(null_mut(), &info, b), D3DERR_INVALIDCALL);
        assert_eq!(run(a, &info, null_mut()), D3DERR_INVALIDCALL);
        unsafe {
            assert_eq!(
                D3DX10LoadTextureFromTexture(a, usize::MAX as _, b),
                E_INVALIDARG
            );
        }
        info.pSrcBox = usize::MAX as _;
        assert_eq!(run(a, &info, b), E_INVALIDARG);
        info.pSrcBox = null_mut();
        let mut reversed = Box3 {
            left: 1,
            ..Default::default()
        };
        info.pDstBox = from_mut(&mut reversed);
        assert_eq!(run(a, &info, b), D3DERR_INVALIDCALL);
        info.pDstBox = null_mut();
        info.Filter = 9;
        info.DstFirstMip = 2;
        assert_eq!(run(a, &info, b), S_OK);
        info.DstFirstMip = 0;
        info.DstFirstElement = 1;
        assert_eq!(run(a, &info, b), S_OK);
        info.DstFirstElement = 0;
        assert_eq!(run(a, &info, b), D3DERR_INVALIDCALL);
        info.Filter = 0;
        info.MipFilter = 9;
        assert_eq!(run(a, &info, b), D3DERR_INVALIDCALL);
        info.MipFilter = 0;
        dst.desc.usage = usage::IMMUTABLE;
        assert_eq!(run(a, &info, b), D3DERR_INVALIDCALL);
        dst.desc.usage = usage::DEFAULT;
        assert_eq!(run(a, &info, b), E_NOTIMPL);
        dst.desc.usage = usage::STAGING;
        assert!(src.log.is_empty() && dst.log.is_empty());

        const DENIED: HRESULT = 0x8007_0005u32 as i32;
        let before = dst.planes.clone();
        src.map_error = DENIED;
        assert_eq!(run(a, &info, b), DENIED);
        assert!(src.log.is_empty() && dst.log.is_empty());
        src.map_error = S_OK;
        dst.map_error = DENIED;
        assert_eq!(run(a, &info, b), DENIED);
        assert_eq!(src.log, [0, !0]);
        assert!(dst.log.is_empty());
        assert_eq!(dst.planes, before);
        dst.map_error = S_OK;
        dst.planes[0].0 = 1;
        assert_eq!(run(a, &info, b), E_FAIL);
        assert_eq!(dst.log, [0, !0]);
        assert_eq!(dst.planes[0].1, before[0].1);
    }

    #[test]
    fn registered_copy_export() {
        let export: unsafe extern "win64" fn(Object, *const c_void, Object) -> HRESULT =
            D3DX10LoadTextureFromTexture;
        assert_eq!(
            crate::lookup("d3dx10_43.dll", "D3DX10LoadTextureFromTexture"),
            Some(export as *const ())
        );
    }
}
