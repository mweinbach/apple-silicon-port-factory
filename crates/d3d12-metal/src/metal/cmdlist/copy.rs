//! Copy, blit, mipmap generation, multisample resolve, query timestamps,
//! occlusion queries, and counter resolution commands.

use super::opts::{barrier_masks, legacy_barriers, timestamp_granularity};
use super::state::{note_frag_resolve_dst, Encoder, FullWhy, StageSync, STAGE_BLIT};
use super::CommandList;
use crate::metal::encstats as stats;
use crate::metal::passtiming as pt;
use crate::metal::resource::{MtlBuffer, MtlTexture, Resource};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::Message;
use objc2_metal::*;

/// One side of `CopyTextureRegion` (`D3D12_TEXTURE_COPY_LOCATION`).
#[derive(Clone, Copy)]
pub enum CopyLoc<'a> {
    Subresource(&'a Resource, u32),
    Footprint(&'a Resource, crate::layout::PlacedFootprint),
}

/// `D3D12_BOX`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CopyBox {
    pub left: u32,
    pub top: u32,
    pub front: u32,
    pub right: u32,
    pub bottom: u32,
    pub back: u32,
}

/// (mip, slice, plane) of a subresource index.
pub fn split_subresource(r: &Resource, s: u32) -> (u32, u32, u32) {
    let mips = r.desc.mip_levels();
    let arr = r.desc.array_size();
    (s % mips, (s / mips) % arr, s / (mips * arr))
}

pub(crate) fn plane_option(tex: &MtlTexture, plane: u32) -> MTLBlitOption {
    match (tex.pixelFormat(), plane) {
        (MTLPixelFormat::Depth32Float_Stencil8, 0) => MTLBlitOption::DepthFromDepthStencil,
        (MTLPixelFormat::Depth32Float_Stencil8, _) => MTLBlitOption::StencilFromDepthStencil,
        _ => MTLBlitOption::None,
    }
}

/// True when Metal allows creating a `newTextureViewWithPixelFormat(dst)` from a
/// texture with pixel format `src` (assuming `MTLTextureUsage::PixelFormatView` is set).
///
/// Metal forbids views between compressed and uncompressed formats (e.g.
/// `BC6H_RGBUfloat` <-> `RGBA32Uint`), between depth/stencil and color formats,
/// and between distinct compressed families. Those copies are routed through a
/// staging-buffer blit instead so D3D12 block-compatible copies work faithfully
/// without triggering Metal texture-view assertions.
pub(crate) fn metal_pixel_format_view_compatible(a: MTLPixelFormat, b: MTLPixelFormat) -> bool {
    if a == b {
        return true;
    }
    let srgb_pair = matches!(
        (a, b),
        (MTLPixelFormat::RGBA8Unorm, MTLPixelFormat::RGBA8Unorm_sRGB)
            | (MTLPixelFormat::RGBA8Unorm_sRGB, MTLPixelFormat::RGBA8Unorm)
            | (MTLPixelFormat::BGRA8Unorm, MTLPixelFormat::BGRA8Unorm_sRGB)
            | (MTLPixelFormat::BGRA8Unorm_sRGB, MTLPixelFormat::BGRA8Unorm)
            | (MTLPixelFormat::BC1_RGBA, MTLPixelFormat::BC1_RGBA_sRGB)
            | (MTLPixelFormat::BC1_RGBA_sRGB, MTLPixelFormat::BC1_RGBA)
            | (MTLPixelFormat::BC2_RGBA, MTLPixelFormat::BC2_RGBA_sRGB)
            | (MTLPixelFormat::BC2_RGBA_sRGB, MTLPixelFormat::BC2_RGBA)
            | (MTLPixelFormat::BC3_RGBA, MTLPixelFormat::BC3_RGBA_sRGB)
            | (MTLPixelFormat::BC3_RGBA_sRGB, MTLPixelFormat::BC3_RGBA)
            | (MTLPixelFormat::BC7_RGBAUnorm, MTLPixelFormat::BC7_RGBAUnorm_sRGB)
            | (MTLPixelFormat::BC7_RGBAUnorm_sRGB, MTLPixelFormat::BC7_RGBAUnorm)
    );
    if srgb_pair {
        return true;
    }
    fn uncompressed_color_bytes(pf: MTLPixelFormat) -> Option<u32> {
        use MTLPixelFormat as P;
        Some(match pf {
            P::A8Unorm | P::R8Unorm | P::R8Snorm | P::R8Uint | P::R8Sint => 1,
            P::R16Unorm
            | P::R16Snorm
            | P::R16Uint
            | P::R16Sint
            | P::R16Float
            | P::RG8Unorm
            | P::RG8Snorm
            | P::RG8Uint
            | P::RG8Sint
            | P::B5G6R5Unorm
            | P::BGR5A1Unorm => 2,
            P::R32Uint
            | P::R32Sint
            | P::R32Float
            | P::RG16Unorm
            | P::RG16Snorm
            | P::RG16Uint
            | P::RG16Sint
            | P::RG16Float
            | P::RGBA8Unorm
            | P::RGBA8Unorm_sRGB
            | P::RGBA8Snorm
            | P::RGBA8Uint
            | P::RGBA8Sint
            | P::BGRA8Unorm
            | P::BGRA8Unorm_sRGB
            | P::RGB10A2Unorm
            | P::RGB10A2Uint
            | P::RG11B10Float
            | P::RGB9E5Float => 4,
            P::RG32Uint
            | P::RG32Sint
            | P::RG32Float
            | P::RGBA16Unorm
            | P::RGBA16Snorm
            | P::RGBA16Uint
            | P::RGBA16Sint
            | P::RGBA16Float => 8,
            P::RGBA32Uint | P::RGBA32Sint | P::RGBA32Float => 16,
            _ => return None,
        })
    }
    match (uncompressed_color_bytes(a), uncompressed_color_bytes(b)) {
        (Some(ba), Some(bb)) => ba == bb,
        _ => false,
    }
}

/// Return `(src_tex, dst_tex)` with matching `MTLPixelFormat` when a direct
/// Metal texture-to-texture copy is valid (identical formats, or a safe
/// `PixelFormatView` cast supported by Metal without validation errors).
/// Returns `Ok(None)` when the copy must be routed through a staging buffer
/// (e.g. BC <-> uncompressed block copies, depth <-> color, or textures lacking
/// `MTLTextureUsage::PixelFormatView`).
fn try_matching_copy_textures(
    sr: &Resource,
    dr: &Resource,
) -> Result<Option<(Retained<MtlTexture>, Retained<MtlTexture>)>, String> {
    let st = sr.texture().ok_or("copy source is not a texture")?;
    let dt = dr.texture().ok_or("copy destination is not a texture")?;
    let sf = st.pixelFormat();
    let df = dt.pixelFormat();
    if sf == df {
        return Ok(Some((st.retain(), dt.retain())));
    }
    if !metal_pixel_format_view_compatible(sf, df) {
        return Ok(None);
    }
    if dt.usage().contains(MTLTextureUsage::PixelFormatView) {
        if let Some(dv) = dr.texture_view(
            sf,
            dt.textureType(),
            (0, dt.mipmapLevelCount() as u32),
            (0, dr.desc.array_size()),
        ) {
            return Ok(Some((st.retain(), dv)));
        }
    }
    if st.usage().contains(MTLTextureUsage::PixelFormatView) {
        if let Some(sv) = sr.texture_view(
            df,
            st.textureType(),
            (0, st.mipmapLevelCount() as u32),
            (0, sr.desc.array_size()),
        ) {
            return Ok(Some((sv, dt.retain())));
        }
    }
    Ok(None)
}

/// Element/block layout `(block_w, block_h, bytes_per_block)` of a single texture plane.
fn copy_plane_layout(r: &Resource, tex: &MtlTexture, plane: u32) -> (u32, u32, usize) {
    if tex.pixelFormat() == MTLPixelFormat::Depth32Float_Stencil8 {
        return (1, 1, if plane == 0 { 4 } else { 1 });
    }
    let fi = crate::format::info(crate::layout::plane_format(r.desc.Format, plane));
    (fi.block_w.max(1), fi.block_h.max(1), fi.bytes.max(1) as usize)
}

/// Compute Metal-valid staging-buffer copy geometry for a texture-to-texture copy
/// between possibly distinct block sizes (e.g. `BC6H_UF16` 4x4 16B blocks <->
/// `R32G32B32A32_UINT` 1x1 16B texels).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StagedCopyPlan {
    src_size: [u32; 3],
    dst_size: [u32; 3],
    row_pitch: usize,
    img_pitch: usize,
    total_bytes: usize,
}

#[allow(clippy::too_many_arguments)]
fn plan_staged_texture_copy(
    src_mip_dims: [u32; 3],
    src_block: (u32, u32, usize),
    src_origin: [u32; 3],
    src_box_end: [u32; 3],
    dst_mip_dims: [u32; 3],
    dst_block: (u32, u32, usize),
    dst_origin: [u32; 3],
) -> Result<Option<StagedCopyPlan>, String> {
    let (sbw, sbh, sbpe) = src_block;
    let (dbw, dbh, dbpe) = dst_block;
    if sbpe != dbpe {
        return Err(format!(
            "incompatible texture copy block byte sizes ({sbpe}B vs {dbpe}B)"
        ));
    }
    if src_origin[0] % sbw != 0 || src_origin[1] % sbh != 0 {
        return Err(format!(
            "misaligned copy source origin ({}, {}) for block {}x{}",
            src_origin[0], src_origin[1], sbw, sbh
        ));
    }
    if dst_origin[0] % dbw != 0 || dst_origin[1] % dbh != 0 {
        return Err(format!(
            "misaligned copy destination origin ({}, {}) for block {}x{}",
            dst_origin[0], dst_origin[1], dbw, dbh
        ));
    }
    if src_box_end[0] <= src_origin[0]
        || src_box_end[1] <= src_origin[1]
        || src_box_end[2] <= src_origin[2]
        || src_origin[0] >= src_mip_dims[0]
        || src_origin[1] >= src_mip_dims[1]
        || src_origin[2] >= src_mip_dims[2]
        || dst_origin[0] >= dst_mip_dims[0]
        || dst_origin[1] >= dst_mip_dims[1]
        || dst_origin[2] >= dst_mip_dims[2]
    {
        return Ok(None);
    }
    // For BC sub-4x4 mips (e.g. 2x2 or 1x1), D3D12 allows srcBox.right/bottom to
    // round up to the block multiple (4), so clamp against the block-padded mip size.
    let src_max_w = src_mip_dims[0].next_multiple_of(sbw);
    let src_max_h = src_mip_dims[1].next_multiple_of(sbh);
    let src_req_w = src_box_end[0].min(src_max_w).saturating_sub(src_origin[0]);
    let src_req_h = src_box_end[1].min(src_max_h).saturating_sub(src_origin[1]);
    let src_blocks_w = src_req_w.div_ceil(sbw);
    let src_blocks_h = src_req_h.div_ceil(sbh);
    let dst_avail_blocks_w = dst_mip_dims[0].saturating_sub(dst_origin[0]).div_ceil(dbw);
    let dst_avail_blocks_h = dst_mip_dims[1].saturating_sub(dst_origin[1]).div_ceil(dbh);
    let blocks_w = src_blocks_w.min(dst_avail_blocks_w);
    let blocks_h = src_blocks_h.min(dst_avail_blocks_h);
    let depth = src_box_end[2]
        .min(src_mip_dims[2])
        .saturating_sub(src_origin[2])
        .min(dst_mip_dims[2].saturating_sub(dst_origin[2]));
    if blocks_w == 0 || blocks_h == 0 || depth == 0 {
        return Ok(None);
    }
    // Metal requires compressed copy sizes to be block-aligned UNLESS reaching the
    // right/bottom edge of the mip level, in which case the exact remaining mip
    // dimension (e.g. 2x2 or 1x1) must be used.
    let src_w = blocks_w.saturating_mul(sbw).min(src_mip_dims[0] - src_origin[0]);
    let src_h = blocks_h.saturating_mul(sbh).min(src_mip_dims[1] - src_origin[1]);
    let dst_w = blocks_w.saturating_mul(dbw).min(dst_mip_dims[0] - dst_origin[0]);
    let dst_h = blocks_h.saturating_mul(dbh).min(dst_mip_dims[1] - dst_origin[1]);
    let row_pitch = (blocks_w as usize)
        .checked_mul(sbpe)
        .and_then(|n| n.checked_next_multiple_of(256))
        .ok_or("copy staging row pitch overflow")?;
    let img_pitch = row_pitch
        .checked_mul(blocks_h as usize)
        .ok_or("copy staging image pitch overflow")?;
    let total_bytes = img_pitch
        .checked_mul(depth as usize)
        .ok_or("copy staging buffer size overflow")?;
    Ok(Some(StagedCopyPlan {
        src_size: [src_w, src_h, depth],
        dst_size: [dst_w, dst_h, depth],
        row_pitch,
        img_pitch,
        total_bytes,
    }))
}

impl CommandList {
    /// `CopyBufferRegion`.
    pub fn copy_buffer(
        &mut self,
        dst: &Resource,
        dst_off: u64,
        src: &Resource,
        src_off: u64,
        n: u64,
    ) -> Result<(), String> {
        let (Some(d), Some(s)) = (dst.buffer(), src.buffer()) else {
            return Err("CopyBufferRegion on a non-buffer".into());
        };
        if n == 0 {
            return Ok(());
        }
        self.placed_access(dst);
        dst.register_ptr();
        self.placed_access(src);
        src.register_ptr();
        if d.storageMode() != MTLStorageMode::Shared && dst.cpu_ptr().is_none() {
            if let Some(bytes) = src.cpu_bytes(src_off, n as usize) {
                dst.record_cpu_copy(dst_off, &bytes);
            }
        }
        let touch = [dst as *const Resource as usize, src as *const Resource as usize];
        self.note_gpu_readback_write(dst);
        self.flush_clears_for(&touch)?;
        let e = self.compute_blit_touch(&touch).ok_or("compute encoder")?;
        self.pt_note_util(pt::synth::COPY_BLIT, 0);
        unsafe {
            e.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                s,
                src_off as usize,
                d,
                dst_off as usize,
                n as usize,
            )
        };
        self.note_stage_ran(MTLStages::Blit);
        Ok(())
    }

    /// Write a single 32-bit value into `dst` at 4-byte-aligned `dst_off` on the
    /// GPU timeline using the command allocator's transient upload ring.
    pub fn write_buffer_u32(
        &mut self,
        dst: &Resource,
        dst_off: u64,
        value: u32,
    ) -> Result<(), String> {
        let Some(d) = dst.buffer() else {
            return Err("write_buffer_u32 on a non-buffer".into());
        };
        if dst_off & 3 != 0 || dst_off.saturating_add(4) > dst.desc.Width {
            return Err(format!(
                "write_buffer_u32: offset {dst_off}+4 out of bounds ({})",
                dst.desc.Width
            ));
        }
        let ring = self.ring.clone().ok_or("command list is not open")?;
        let (src_buf, src_off) = {
            let mut r = ring.lock().unwrap();
            let (b, off) = r.alloc_buffer(4, 4)?;
            unsafe {
                std::ptr::copy_nonoverlapping(
                    value.to_le_bytes().as_ptr(),
                    (b.contents().as_ptr() as *mut u8).add(off),
                    4,
                );
            }
            (b, off)
        };
        self.placed_access(dst);
        dst.register_ptr();
        dst.mark_gpu_used();
        let touch = [dst as *const Resource as usize];
        self.disc_unmark(touch[0]);
        self.note_gpu_readback_write(dst);
        self.flush_clears_for(&touch)?;
        let e = self.compute_blit_touch(&touch).ok_or("compute encoder")?;
        self.pt_note_util(pt::synth::COPY_BLIT, 0);
        unsafe {
            e.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                &src_buf,
                src_off,
                d,
                dst_off as usize,
                4,
            )
        };
        self.note_stage_ran(MTLStages::Blit);
        self.produced(MTLStages::Blit, MTLStages::All);
        Ok(())
    }

    /// `CopyTextureRegion`: footprint↔texture and texture↔texture copies.
    pub fn copy_texture_region(
        &mut self,
        dst: CopyLoc,
        dst_xyz: [u32; 3],
        src: CopyLoc,
        bx: Option<CopyBox>,
    ) -> Result<(), String> {
        let (CopyLoc::Subresource(d, _) | CopyLoc::Footprint(d, _)) = dst;
        let (CopyLoc::Subresource(s, _) | CopyLoc::Footprint(s, _)) = src;
        self.placed_access(d);
        d.register_ptr();
        self.placed_access(s);
        s.register_ptr();
        let touch = [d as *const Resource as usize, s as *const Resource as usize];
        self.disc_unmark(touch[0]);
        if matches!(dst, CopyLoc::Footprint(..)) {
            self.note_gpu_readback_write(d);
        }
        self.flush_clears_for(&touch)?;
        let e = self.compute_blit_touch(&touch).ok_or("compute encoder")?;
        self.pt_note_util(pt::synth::COPY_BLIT, 0);
        let need_produced = !self.ib_tight_active()
            || (d.desc.Flags & crate::types::resource_flags::ALLOW_SIMULTANEOUS_ACCESS != 0);
        let o = |x: u32, y: u32, z: u32| MTLOrigin { x: x as usize, y: y as usize, z: z as usize };
        match (src, dst) {
            (CopyLoc::Footprint(b, fp), CopyLoc::Subresource(t, s)) => {
                let buf = b.buffer().ok_or("footprint source is not a buffer")?;
                let tex = t.texture().ok_or("copy destination is not a texture")?;
                let (mip, slice, plane) = split_subresource(t, s);
                let plane_fmt = crate::layout::plane_format(t.desc.Format, plane);
                let plane_fi = crate::format::info(plane_fmt);
                let fi = if fp.format != 0 { crate::format::info(fp.format) } else { plane_fi };
                let (bw, bh) = (fi.block_w.max(1), fi.block_h.max(1));
                let bpe = plane_fi.bytes.max(fi.bytes).max(1) as u64;
                let b0 = bx.unwrap_or(CopyBox {
                    left: 0,
                    top: 0,
                    front: 0,
                    right: fp.width,
                    bottom: fp.height,
                    back: fp.depth,
                });
                if b0.right <= b0.left || b0.bottom <= b0.top || b0.back <= b0.front {
                    return Ok(());
                }
                let rows = fp.height.div_ceil(bh) as u64;
                let image = fp.row_pitch as u64 * rows;
                let off = fp.offset
                    + b0.front as u64 * image
                    + (b0.top / bh) as u64 * fp.row_pitch as u64
                    + (b0.left / bw) as u64 * bpe;
                let mw = (tex.width() >> mip).max(1) as u32;
                let mh = (tex.height() >> mip).max(1) as u32;
                let is_3d = tex.textureType() == MTLTextureType::Type3D;
                let is_1d = matches!(
                    tex.textureType(),
                    MTLTextureType::Type1D | MTLTextureType::Type1DArray
                );
                let md = if is_3d {
                    (tex.depth() >> mip).max(1) as u32
                } else {
                    1
                };
                let w = (b0.right - b0.left).min(mw.saturating_sub(dst_xyz[0]));
                let h = (b0.bottom - b0.top).min(mh.saturating_sub(dst_xyz[1]));
                let d = (b0.back - b0.front).min(md.saturating_sub(dst_xyz[2]));
                if w == 0 || h == 0 || d == 0 {
                    return Ok(());
                }
                let copy_rows = h.div_ceil(bh) as u64;
                let (src_bpr, src_bpi) = if is_1d {
                    (0usize, 0usize)
                } else if !is_3d {
                    // For 2D/2DArray/Cube textures Metal ignores `sourceBytesPerImage`
                    // (and recommends 0); passing 0 prevents false validation errors when
                    // an upload buffer is tightly sized to `GetCopyableFootprints`'s
                    // unpadded final row.
                    (fp.row_pitch as usize, 0usize)
                } else {
                    let bpi = if d <= 1 { fp.row_pitch as u64 * copy_rows } else { image };
                    (fp.row_pitch as usize, bpi as usize)
                };
                unsafe {
                    e.copyFromBuffer_sourceOffset_sourceBytesPerRow_sourceBytesPerImage_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin_options(
                        buf,
                        off as usize,
                        src_bpr,
                        src_bpi,
                        MTLSize { width: w as usize, height: h as usize, depth: d as usize },
                        tex,
                        slice as usize,
                        mip as usize,
                        o(dst_xyz[0], dst_xyz[1], dst_xyz[2]),
                        plane_option(tex, plane),
                    )
                };
            }
            (CopyLoc::Subresource(t, s), CopyLoc::Footprint(b, fp)) => {
                let buf = b.buffer().ok_or("footprint destination is not a buffer")?;
                let tex = t.texture().ok_or("copy source is not a texture")?;
                let (mip, slice, plane) = split_subresource(t, s);
                let plane_fmt = crate::layout::plane_format(t.desc.Format, plane);
                let plane_fi = crate::format::info(plane_fmt);
                let fi = if fp.format != 0 { crate::format::info(fp.format) } else { plane_fi };
                let (bw, bh) = (fi.block_w.max(1), fi.block_h.max(1));
                let bpe = plane_fi.bytes.max(fi.bytes).max(1) as u64;
                let mw = (tex.width() >> mip).max(1) as u32;
                let mh = (tex.height() >> mip).max(1) as u32;
                let is_3d = tex.textureType() == MTLTextureType::Type3D;
                let is_1d = matches!(
                    tex.textureType(),
                    MTLTextureType::Type1D | MTLTextureType::Type1DArray
                );
                let md = if is_3d {
                    (tex.depth() >> mip).max(1) as u32
                } else {
                    1
                };
                let b0 = bx.unwrap_or(CopyBox {
                    left: 0,
                    top: 0,
                    front: 0,
                    right: mw,
                    bottom: mh,
                    back: md,
                });
                if b0.right <= b0.left || b0.bottom <= b0.top || b0.back <= b0.front {
                    return Ok(());
                }
                let rows = fp.height.div_ceil(bh) as u64;
                let image = fp.row_pitch as u64 * rows;
                let off = fp.offset
                    + dst_xyz[2] as u64 * image
                    + (dst_xyz[1] / bh) as u64 * fp.row_pitch as u64
                    + (dst_xyz[0] / bw) as u64 * bpe;
                let w = b0.right.min(mw).saturating_sub(b0.left);
                let h = b0.bottom.min(mh).saturating_sub(b0.top);
                let d = b0.back.min(md).saturating_sub(b0.front);
                if w == 0 || h == 0 || d == 0 {
                    return Ok(());
                }
                let copy_rows = h.div_ceil(bh) as u64;
                let (dst_bpr, dst_bpi) = if is_1d {
                    (0usize, 0usize)
                } else if !is_3d {
                    (fp.row_pitch as usize, 0usize)
                } else {
                    let bpi = if d <= 1 { fp.row_pitch as u64 * copy_rows } else { image };
                    (fp.row_pitch as usize, bpi as usize)
                };
                unsafe {
                    e.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage_options(
                        tex,
                        slice as usize,
                        mip as usize,
                        o(b0.left, b0.top, b0.front),
                        MTLSize { width: w as usize, height: h as usize, depth: d as usize },
                        buf,
                        off as usize,
                        dst_bpr,
                        dst_bpi,
                        plane_option(tex, plane),
                    )
                };
            }
            (CopyLoc::Subresource(st, ss), CopyLoc::Subresource(dt, ds)) => {
                let stex = st.texture().ok_or("copy source is not a texture")?;
                let dtex = dt.texture().ok_or("copy destination is not a texture")?;
                let (smip, sslice, splane) = split_subresource(st, ss);
                let (dmip, dslice, dplane) = split_subresource(dt, ds);
                let mw = (stex.width() >> smip).max(1) as u32;
                let mh = (stex.height() >> smip).max(1) as u32;
                let md = if stex.textureType() == MTLTextureType::Type3D {
                    (stex.depth() >> smip).max(1) as u32
                } else {
                    1
                };
                let dmw = (dtex.width() >> dmip).max(1) as u32;
                let dmh = (dtex.height() >> dmip).max(1) as u32;
                let dmd = if dtex.textureType() == MTLTextureType::Type3D {
                    (dtex.depth() >> dmip).max(1) as u32
                } else {
                    1
                };
                let b0 = bx.unwrap_or(CopyBox {
                    left: 0,
                    top: 0,
                    front: 0,
                    right: mw,
                    bottom: mh,
                    back: md,
                });
                if b0.right <= b0.left || b0.bottom <= b0.top || b0.back <= b0.front {
                    return Ok(());
                }
                let force_staged = stex.pixelFormat() == MTLPixelFormat::Depth32Float_Stencil8
                    || dtex.pixelFormat() == MTLPixelFormat::Depth32Float_Stencil8;
                let direct = if force_staged {
                    None
                } else {
                    try_matching_copy_textures(st, dt)?
                };
                if let Some((sv, dv)) = direct {
                    let s_block = copy_plane_layout(st, stex, splane);
                    let src_max_w = mw.next_multiple_of(s_block.0);
                    let src_max_h = mh.next_multiple_of(s_block.1);
                    let req_w = b0.right.min(src_max_w).saturating_sub(b0.left);
                    let req_h = b0.bottom.min(src_max_h).saturating_sub(b0.top);
                    let w = req_w
                        .min(mw.saturating_sub(b0.left))
                        .min(dmw.saturating_sub(dst_xyz[0]));
                    let h = req_h
                        .min(mh.saturating_sub(b0.top))
                        .min(dmh.saturating_sub(dst_xyz[1]));
                    let d = b0
                        .back
                        .min(md)
                        .saturating_sub(b0.front)
                        .min(dmd.saturating_sub(dst_xyz[2]));
                    if w == 0 || h == 0 || d == 0 {
                        return Ok(());
                    }
                    unsafe {
                        e.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                            &sv,
                            sslice as usize,
                            smip as usize,
                            o(b0.left, b0.top, b0.front),
                            MTLSize { width: w as usize, height: h as usize, depth: d as usize },
                            &dv,
                            dslice as usize,
                            dmip as usize,
                            o(dst_xyz[0], dst_xyz[1], dst_xyz[2]),
                        )
                    };
                } else {
                    self.encode_staged_subresource_copy(
                        &e,
                        st,
                        stex,
                        smip,
                        sslice,
                        splane,
                        [b0.left, b0.top, b0.front],
                        [b0.right, b0.bottom, b0.back],
                        dt,
                        dtex,
                        dmip,
                        dslice,
                        dplane,
                        dst_xyz,
                    )?;
                }
            }
            (CopyLoc::Footprint(..), CopyLoc::Footprint(..)) => {
                return Err("footprint to footprint copy".into());
            }
        }
        self.note_stage_ran(MTLStages::Blit);
        if need_produced {
            self.produced(MTLStages::Blit, MTLStages::All);
        } else if touch[0] != 0 && !self.ib.ib_blit_dst.contains(&touch[0]) {
            self.ib.ib_blit_dst.push(touch[0]);
        }
        Ok(())
    }

    /// Encode a staging-buffer texture-to-texture copy for subresource copies
    /// that Metal cannot execute directly via `copyFromTexture:toTexture:`
    /// (e.g. BC compressed <-> uncompressed block-compatible copies, depth/stencil
    /// single-plane copies, or textures lacking `MTLTextureUsage::PixelFormatView`).
    #[allow(clippy::too_many_arguments)]
    fn encode_staged_subresource_copy(
        &mut self,
        e: &ProtocolObject<dyn MTL4ComputeCommandEncoder>,
        st: &Resource,
        stex: &MtlTexture,
        smip: u32,
        sslice: u32,
        splane: u32,
        src_origin: [u32; 3],
        src_box_end: [u32; 3],
        dt: &Resource,
        dtex: &MtlTexture,
        dmip: u32,
        dslice: u32,
        dplane: u32,
        dst_origin: [u32; 3],
    ) -> Result<(), String> {
        if stex.sampleCount() > 1 || dtex.sampleCount() > 1 {
            return Err(format!(
                "staged texture copy unsupported for multisampled textures ({:?} -> {:?})",
                stex.pixelFormat(),
                dtex.pixelFormat()
            ));
        }
        let src_mip_dims = [
            (stex.width() >> smip).max(1) as u32,
            (stex.height() >> smip).max(1) as u32,
            if stex.textureType() == MTLTextureType::Type3D {
                (stex.depth() >> smip).max(1) as u32
            } else {
                1
            },
        ];
        let dst_mip_dims = [
            (dtex.width() >> dmip).max(1) as u32,
            (dtex.height() >> dmip).max(1) as u32,
            if dtex.textureType() == MTLTextureType::Type3D {
                (dtex.depth() >> dmip).max(1) as u32
            } else {
                1
            },
        ];
        let src_block = copy_plane_layout(st, stex, splane);
        let dst_block = copy_plane_layout(dt, dtex, dplane);
        let Some(plan) = plan_staged_texture_copy(
            src_mip_dims,
            src_block,
            src_origin,
            src_box_end,
            dst_mip_dims,
            dst_block,
            dst_origin,
        )? else {
            return Ok(());
        };
        let ring = self.ring.clone().ok_or("command list is not open")?;
        let (tmp_buf, tmp_off) = ring.lock().unwrap().alloc_buffer(plan.total_bytes, 256)?;
        let src_1d = matches!(stex.textureType(), MTLTextureType::Type1D | MTLTextureType::Type1DArray);
        let dst_1d = matches!(dtex.textureType(), MTLTextureType::Type1D | MTLTextureType::Type1DArray);
        let (src_bpr, src_bpi) = if src_1d { (0, 0) } else { (plan.row_pitch, plan.img_pitch) };
        let (dst_bpr, dst_bpi) = if dst_1d { (0, 0) } else { (plan.row_pitch, plan.img_pitch) };
        let o = |p: [u32; 3]| MTLOrigin { x: p[0] as usize, y: p[1] as usize, z: p[2] as usize };
        unsafe {
            e.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage_options(
                stex,
                sslice as usize,
                smip as usize,
                o(src_origin),
                MTLSize {
                    width: plan.src_size[0] as usize,
                    height: plan.src_size[1] as usize,
                    depth: plan.src_size[2] as usize,
                },
                &tmp_buf,
                tmp_off,
                src_bpr,
                src_bpi,
                plane_option(stex, splane),
            );
            e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
                MTLStages::Blit,
                MTLStages::Blit,
                MTL4VisibilityOptions::Device,
            );
            e.copyFromBuffer_sourceOffset_sourceBytesPerRow_sourceBytesPerImage_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin_options(
                &tmp_buf,
                tmp_off,
                dst_bpr,
                dst_bpi,
                MTLSize {
                    width: plan.dst_size[0] as usize,
                    height: plan.dst_size[1] as usize,
                    depth: plan.dst_size[2] as usize,
                },
                dtex,
                dslice as usize,
                dmip as usize,
                o(dst_origin),
                plane_option(dtex, dplane),
            );
        }
        Ok(())
    }

    /// `CopyResource`: whole-resource copy (buffers or all subresources).
    pub fn copy_resource(&mut self, dst: &Resource, src: &Resource) -> Result<(), String> {
        self.placed_access(dst);
        dst.register_ptr();
        self.placed_access(src);
        src.register_ptr();
        let touch = [dst as *const Resource as usize, src as *const Resource as usize];
        self.disc_unmark(touch[0]);
        self.flush_clears_for(&touch)?;
        let need_produced = !self.ib_tight_active()
            || (dst.desc.Flags & crate::types::resource_flags::ALLOW_SIMULTANEOUS_ACCESS != 0);
        if let (Some(d), Some(s)) = (dst.buffer(), src.buffer()) {
            let n = d.length().min(s.length());
            self.note_gpu_readback_write(dst);
            if dst.cpu_ptr().is_none() {
                if let Some(bytes) = src.cpu_bytes(0, n) {
                    dst.record_cpu_copy(0, &bytes);
                }
            }
            let e = self.compute_blit_touch(&touch).ok_or("compute encoder")?;
            self.pt_note_util(pt::synth::COPY_BLIT, 0);
            unsafe {
                e.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(s, 0, d, 0, n)
            };
            self.note_stage_ran(MTLStages::Blit);
            if need_produced {
                self.produced(MTLStages::Blit, MTLStages::All);
            } else if touch[0] != 0 && !self.ib.ib_blit_dst.contains(&touch[0]) {
                self.ib.ib_blit_dst.push(touch[0]);
            }
            return Ok(());
        }
        let (Some(stex), Some(dtex)) = (src.texture(), dst.texture()) else {
            return Err("CopyResource between a buffer and a texture".into());
        };
        let e = self.compute_blit_touch(&touch).ok_or("compute encoder")?;
        self.pt_note_util(pt::synth::COPY_BLIT, 0);
        if let Some((sv, dv)) = try_matching_copy_textures(src, dst)? {
            unsafe { e.copyFromTexture_toTexture(&sv, &dv) };
            if self.kind == super::ListType::Direct && self.predication.is_none() {
                if let Some(plan) = &mut self.native_checks {
                    plan.copied_depth(src, dst);
                }
            }
        } else {
            let mips = src.desc.mip_levels().min(dst.desc.mip_levels());
            let slices = src.desc.array_size().min(dst.desc.array_size());
            let s_planes = crate::format::info(src.desc.Format).planes.max(1);
            let d_planes = crate::format::info(dst.desc.Format).planes.max(1);
            if s_planes != d_planes {
                return Err(format!(
                    "CopyResource: incompatible plane counts ({s_planes} vs {d_planes}) for {:?} -> {:?}",
                    stex.pixelFormat(),
                    dtex.pixelFormat()
                ));
            }
            for plane in 0..s_planes {
                for slice in 0..slices {
                    for mip in 0..mips {
                        let mw = (stex.width() >> mip).max(1) as u32;
                        let mh = (stex.height() >> mip).max(1) as u32;
                        let md = if stex.textureType() == MTLTextureType::Type3D {
                            (stex.depth() >> mip).max(1) as u32
                        } else {
                            1
                        };
                        self.encode_staged_subresource_copy(
                            &e,
                            src,
                            stex,
                            mip,
                            slice,
                            plane,
                            [0, 0, 0],
                            [mw, mh, md],
                            dst,
                            dtex,
                            mip,
                            slice,
                            plane,
                            [0, 0, 0],
                        )?;
                    }
                }
            }
        }
        self.note_stage_ran(MTLStages::Blit);
        if need_produced {
            self.produced(MTLStages::Blit, MTLStages::All);
        } else if touch[0] != 0 && !self.ib.ib_blit_dst.contains(&touch[0]) {
            self.ib.ib_blit_dst.push(touch[0]);
        }
        Ok(())
    }

    /// Generate a mipmap chain on the GPU via Metal 4 `generateMipmapsForTexture:`.
    pub fn generate_mips(
        &mut self,
        r: &Resource,
        view_dxgi: u32,
        most_detailed_mip: u32,
        mip_levels: u32,
        first_slice: u32,
        slice_count: u32,
    ) -> Result<(), String> {
        self.flush_icb_prepass_if_pending();
        self.placed_access(r);
        r.register_ptr();
        r.mark_gpu_used();
        let rk = r as *const Resource as usize;
        self.disc_unmark(rk);
        self.flush_clears_for(&[rk])?;

        let t = r.texture().ok_or("generate_mips: resource is not a texture")?;
        if t.sampleCount() > 1 {
            return Err("generate_mips: multisampled texture not supported".into());
        }
        let total_mips = r.desc.mip_levels();
        if most_detailed_mip >= total_mips {
            return Ok(());
        }
        let mips = if mip_levels == 0 || mip_levels == u32::MAX {
            total_mips - most_detailed_mip
        } else {
            mip_levels.min(total_mips - most_detailed_mip)
        };
        if mips <= 1 {
            return Ok(());
        }

        let eff_dxgi = if view_dxgi != 0 { view_dxgi } else { r.desc.Format };
        let fi = crate::format::info(eff_dxgi);
        if fi.is_depth_stencil()
            || fi.block_w > 1
            || fi.block_h > 1
            || matches!(fi.num, crate::format::Num::Uint | crate::format::Num::Sint)
        {
            return Err(format!("generate_mips: unsupported format {}", fi.name));
        }
        let fmt = crate::format::view_format(eff_dxgi, r.mtl_format);
        if fmt == MTLPixelFormat::Invalid {
            return Err(format!("generate_mips: invalid Metal format for {}", fi.name));
        }

        let ty = t.textureType();
        let slices = match ty {
            MTLTextureType::Type1DArray
            | MTLTextureType::Type2DArray
            | MTLTextureType::TypeCube
            | MTLTextureType::TypeCubeArray => {
                let total_slices = r.desc.array_size();
                if first_slice >= total_slices {
                    return Ok(());
                }
                let sc = if slice_count == 0 || slice_count == u32::MAX {
                    total_slices - first_slice
                } else {
                    slice_count.min(total_slices - first_slice)
                };
                if sc == 0 {
                    return Ok(());
                }
                (first_slice, sc)
            }
            MTLTextureType::Type1D | MTLTextureType::Type2D | MTLTextureType::Type3D => (0, 1),
            other => {
                return Err(format!("generate_mips: unsupported Metal texture type {other:?}"));
            }
        };

        let view = r
            .texture_view(fmt, ty, (most_detailed_mip, mips), slices)
            .ok_or("generate_mips: texture view creation failed")?;
        if view.mipmapLevelCount() <= 1 {
            return Ok(());
        }

        let touch = [rk];
        let e = self.compute_blit_touch(&touch).ok_or("compute encoder")?;
        self.pt_note_util(pt::synth::COPY_BLIT, 0);
        unsafe { e.generateMipmapsForTexture(&view) };
        self.note_stage_ran(MTLStages::Blit);
        self.produced(MTLStages::Blit, MTLStages::All);
        Ok(())
    }

    /// `ResolveSubresource(dst, dst_sub, src, src_sub, format)`: an empty
    /// render pass that loads the multisampled `src` and stores with
    /// `MultisampleResolve` (average) into `dst`, both viewed as `format`.
    pub fn resolve_subresource(
        &mut self,
        dst: &Resource,
        dst_sub: u32,
        src: &Resource,
        src_sub: u32,
        dxgi: u32,
    ) -> Result<(), String> {
        self.flush_icb_prepass_if_pending();
        self.placed_access(dst);
        dst.register_ptr();
        self.placed_access(src);
        src.register_ptr();
        dst.mark_gpu_used();
        src.mark_gpu_used();
        self.disc_unmark(dst as *const Resource as usize);
        note_frag_resolve_dst(dst as *const Resource as usize);
        let (st, dt) = (
            src.texture().ok_or("resolve source is not a texture")?,
            dst.texture().ok_or("resolve destination is not a texture")?,
        );
        if st.sampleCount() <= 1 {
            return Err("resolve source is not multisampled".into());
        }
        let fi = crate::format::info(dxgi);
        if matches!(fi.num, crate::format::Num::Uint | crate::format::Num::Sint)
            || fi.planes > 1
            || crate::format::info(src.desc.Format).is_depth_stencil()
        {
            return Err(format!(
                "resolve of format {} (D3D12 requires a float/norm color format)",
                fi.name
            ));
        }
        let (sm, ss, _) = split_subresource(src, src_sub);
        let (dm, ds, _) = split_subresource(dst, dst_sub);
        let sv = src
            .texture_view(
                crate::format::view_format(dxgi, src.mtl_format),
                st.textureType(),
                (0, st.mipmapLevelCount() as u32),
                (0, src.desc.array_size()),
            )
            .ok_or("resolve source view")?;
        let dv = dst
            .texture_view(
                crate::format::view_format(dxgi, dst.mtl_format),
                dt.textureType(),
                (0, dt.mipmapLevelCount() as u32),
                (0, dst.desc.array_size()),
            )
            .ok_or("resolve destination view")?;
        let rp = MTL4RenderPassDescriptor::new();
        let ca = unsafe { rp.colorAttachments().objectAtIndexedSubscript(0) };
        ca.setTexture(Some(&sv));
        ca.setLevel(sm as usize);
        ca.setSlice(ss as usize);
        ca.setLoadAction(MTLLoadAction::Load);
        ca.setStoreAction(MTLStoreAction::MultisampleResolve);
        ca.setResolveTexture(Some(&dv));
        ca.setResolveLevel(dm as usize);
        if dv.textureType() == MTLTextureType::Type3D {
            ca.setResolveDepthPlane(ds as usize);
        } else {
            ca.setResolveSlice(ds as usize);
        }
        let targets = [src as *const Resource as usize, dst as *const Resource as usize];
        self.flush_clears(&stats::c::cf_resolve, |p| targets.contains(&p.view.resource))?;
        stats::inc(&stats::c::util_pass);
        self.util_render_pass(&rp, &targets, pt::kind::UTIL)
            .ok_or("render encoder")?;
        if let Some(m) = self.pt_cur() {
            (m.w, m.h) = ((dt.width() >> dm).max(1) as u32, (dt.height() >> dm).max(1) as u32);
            m.record_contributor(
                pt::synth_contrib_id(pt::synth::RESOLVE),
                pt::synth::RESOLVE,
                0,
                0,
                0,
            );
        }
        self.end_encoder();
        Ok(())
    }

    /// Remove `index` from any tracked `(heap_ptr, lo, hi)` range previously read by
    /// `resolveCounterHeap` (`MTLStages::Blit`) in this command list, returning `true`
    /// if `(heap_ptr, index)` had an outstanding resolve read.
    fn consume_resolved_ts_slot(&mut self, heap_ptr: usize, index: usize) -> bool {
        let mut hit = false;
        let mut split_tail: Vec<(usize, usize, usize)> = Vec::new();
        self.bar.ts_resolved_slots.retain_mut(|(hp, lo, hi)| {
            if *hp != heap_ptr || index < *lo || index >= *hi {
                return true;
            }
            hit = true;
            if index == *lo && index + 1 == *hi {
                false
            } else if index == *lo {
                *lo += 1;
                true
            } else if index + 1 == *hi {
                *hi -= 1;
                true
            } else {
                split_tail.push((*hp, index + 1, *hi));
                *hi = index;
                true
            }
        });
        self.bar.ts_resolved_slots.extend(split_tail);
        hit
    }

    /// Write a GPU timestamp at the current point of the list.
    pub(crate) fn timestamp_into(&mut self, h: &crate::metal::query::MtlCounterHeap, index: usize) {
        self.bar.has_gpu_work = true;
        if !self.icb.icb_segs.is_empty() {
            self.flush_draw_batch(true);
        }
        // Apple AGX silently drops the 5th+ `writeTimestampWithGranularity` call inside a
        // single encoder (and drops timestamps inside an empty compute encoder) to 0.
        // Reserve 2 slots for `passtiming` (open + close) when active; overflow safely
        // closes the encoder and uses command-buffer-level `writeTimestampIntoHeap`, which
        // has no per-encoder cap.
        //
        // Under stage-masked barriers, also close any open encoder when reusing a counter-
        // heap slot previously read by `resolveCounterHeap` (`MTLStages::Blit`) in this
        // list: encoder-level `writeTimestampWithGranularity` only waits for preceding
        // draws/dispatches in that encoder, whereas `MTL4CommandBuffer::writeTimestampIntoHeap`
        // waits for all prior commands in the command buffer (including the Blit resolve
        // and the just-closed encoder) before overwriting the slot.
        let h_ptr = h as *const crate::metal::query::MtlCounterHeap as usize;
        let reused_resolved_slot = !legacy_barriers()
            && barrier_masks()
            && self.consume_resolved_ts_slot(h_ptr, index);
        let max_enc_ts: u8 = if self.pt.is_some() { 2 } else { 4 };
        let must_close = reused_resolved_slot
            || match &self.enc {
                Encoder::Render(_) => self.enc_ts_count >= max_enc_ts,
                Encoder::Compute(_) => self.enc_ts_count >= max_enc_ts || self.bar.enc_ran_stages.is_empty(),
                Encoder::None => false,
            };
        if must_close {
            self.end_encoder();
        }
        unsafe {
            match &self.enc {
                Encoder::Render(e) => {
                    e.writeTimestampWithGranularity_afterStage_intoHeap_atIndex(
                        timestamp_granularity(),
                        MTLRenderStages::Fragment,
                        h,
                        index,
                    );
                    self.enc_ts_count = self.enc_ts_count.saturating_add(1);
                }
                Encoder::Compute(e) => {
                    e.writeTimestampWithGranularity_intoHeap_atIndex(timestamp_granularity(), h, index);
                    self.enc_ts_count = self.enc_ts_count.saturating_add(1);
                }
                Encoder::None => {
                    self.cb.writeTimestampIntoHeap_atIndex(h, index);
                    self.bar.ts_cb_written = true;
                }
            }
        }
    }

    /// Emit a lightweight barrier-only compute encoder (`after -> Blit`, then
    /// `Blit -> Blit` queue-wide) before a command-buffer-level `resolveCounterHeap`
    /// without invoking pass-timing (`pt_open`) or disturbing `ListStart` compute/
    /// graphics stage-sync state.
    fn emit_pre_resolve_blit_barrier(&mut self, after: MTLStages) {
        if after.is_empty() {
            return;
        }
        if let Some(e) = self.cb.computeCommandEncoder() {
            e.barrierAfterQueueStages_beforeStages_visibilityOptions(
                after,
                MTLStages::Blit,
                MTL4VisibilityOptions::Device,
            );
            e.barrierAfterStages_beforeQueueStages_visibilityOptions(
                MTLStages::Blit,
                MTLStages::Blit,
                MTL4VisibilityOptions::Device,
            );
            e.endEncoding();
        }
    }

    /// Resolve counter heap entries into GPU memory (outside any encoder);
    /// `resolveCounterHeap` executes in `MTLStages::Blit`, so under stage-masked
    /// barriers we synchronize with `Blit` instead of forcing an `All -> All`
    /// (`FullWhy::Internal`) queue drain.
    pub(crate) fn resolve_counters(
        &mut self,
        h: &crate::metal::query::MtlCounterHeap,
        range: objc2_foundation::NSRange,
        dst: MTL4BufferRange,
        dst_res_id: usize,
        dst_is_readback: bool,
    ) {
        self.bar.has_gpu_work = true;
        stats::inc(&stats::c::q_resolve);
        let masked = !legacy_barriers() && barrier_masks();
        if masked {
            // If a Compute encoder is currently open and copied into a DEFAULT buffer in
            // Blit without timestamp-close sync, release its Blit writes before closing.
            if !dst_is_readback
                && self.enc_ts_count == 0
                && self.bar.enc_ran_stages.contains(MTLStages::Blit)
            {
                if let Encoder::Compute(e) = &self.enc {
                    e.barrierAfterStages_beforeQueueStages_visibilityOptions(
                        MTLStages::Blit,
                        MTLStages::Blit,
                        MTL4VisibilityOptions::Device,
                    );
                }
            }
            // Closing any open encoder flushes its `had_ts` (`All -> Blit`),
            // `enc_wrote_readback` (`Blit -> Blit`), and deferred `rp_write_split`.
            self.end_encoder();

            let dst_lo = dst.bufferAddress;
            let dst_hi = dst_lo.saturating_add(dst.length);
            let dst_aliased =
                dst_res_id != 0 && unsafe { (*(dst_res_id as *const Resource)).may_alias_placed() };
            let ts_ranges_overlap = dst_aliased
                || self
                    .bar
                    .ts_resolve_ranges
                    .iter()
                    .any(|&(lo, hi)| dst_lo < hi && lo < dst_hi);
            let has_blit_pend = self.bar.pend_before.intersects(MTLStages::Blit)
                || !self.bar.split_pend.blit_after.is_empty();
            let only_disjoint_ts_resolve = has_blit_pend
                && self.bar.split_pend.blit_from_ts_resolve_only
                && !ts_ranges_overlap;
            let non_list_full_barrier =
                self.bar.needs_barrier && self.bar.full_why != FullWhy::ListStart;
            let list_start_pending = (self.bar.needs_barrier
                && self.bar.full_why == FullWhy::ListStart)
                || !self.bar.list_sync_compute.is_empty();

            let mut pre_after = MTLStages::empty();
            if non_list_full_barrier || self.bar.ts_cb_written {
                pre_after = MTLStages::All;
            } else if dst_is_readback {
                // D3D12 READBACK buffers are permanently COPY_DEST (Blit-only): prior
                // timestamp encoders already emitted queue-wide `All -> Blit` on close,
                // and prior `Copy*` encoders touching READBACK buffers emitted `Blit -> Blit`
                // on close. Sync `Blit -> Blit` once on the first resolve of this list
                // (preserving cross-list WAW ordering independently of command-list
                // recording vs submission order without stalling render/compute stages)
                // and whenever same-list destination ranges overlap.
                if !self.bar.ts_blit_list_synced || ts_ranges_overlap {
                    pre_after |= MTLStages::Blit;
                }
            } else {
                if list_start_pending {
                    pre_after |= self
                        .explicit_list_start_blit_after(&[dst_res_id])
                        .unwrap_or(MTLStages::All);
                }
                if !self.bar.ts_blit_list_synced {
                    pre_after |= MTLStages::Blit;
                }
                if has_blit_pend && !only_disjoint_ts_resolve {
                    if !self.bar.split_pend.blit_after.is_empty() {
                        pre_after |= self.bar.split_pend.blit_after;
                    } else if self.bar.pend_before.intersects(MTLStages::Blit) {
                        pre_after |= self.bar.pend_after;
                    }
                }
                if ts_ranges_overlap {
                    pre_after |= MTLStages::Blit;
                }
            }

            let synced_blit_queue = !pre_after.is_empty();
            if synced_blit_queue {
                self.emit_pre_resolve_blit_barrier(pre_after);
                if pre_after.contains(MTLStages::Blit) {
                    self.bar.ts_blit_list_synced = true;
                }
                if pre_after == MTLStages::All {
                    self.bar.ts_cb_written = false;
                }
                self.bar.ts_resolve_ranges.clear();
                if !dst_is_readback && !only_disjoint_ts_resolve {
                    self.bar.split_pend.blit_after = MTLStages::empty();
                    self.bar.split_pend.blit_req = [0; 7];
                    self.bar.split_pend.blit_from_ts_resolve_only = false;
                    self.sync_legacy_from_split();
                }
            }

            unsafe {
                self.cb
                    .resolveCounterHeap_withRange_intoBuffer_waitFence_updateFence(
                        h, range, dst, None, None,
                    )
            };
            let h_ptr = h as *const crate::metal::query::MtlCounterHeap as usize;
            self.bar
                .ts_resolved_slots
                .push((h_ptr, range.location, range.location + range.length));
            self.bar.stage_sync[STAGE_BLIT] = StageSync::default();
            self.bar.stage_gen[STAGE_BLIT] = self.bar.stage_gen[STAGE_BLIT].wrapping_add(1);
            let keep_ts_only =
                (!dst_is_readback && synced_blit_queue) || !has_blit_pend || only_disjoint_ts_resolve;
            self.add_pend(MTLStages::Blit, MTLStages::Blit);
            if keep_ts_only {
                self.bar.split_pend.blit_from_ts_resolve_only = true;
                if !only_disjoint_ts_resolve {
                    self.bar.ts_resolve_ranges.clear();
                }
                self.bar.ts_resolve_ranges.push((dst_lo, dst_hi));
            } else if dst_is_readback {
                self.bar.ts_resolve_ranges.push((dst_lo, dst_hi));
            }
            if dst_res_id != 0 {
                if !self.bar.list_start_blit_tainted.contains(&dst_res_id) {
                    self.bar.list_start_blit_tainted.push(dst_res_id);
                }
                if self.ib_tight_active() {
                    self.ib_add_obl_tight(dst_res_id, MTLStages::Blit, MTLStages::Blit);
                } else {
                    self.ib_note(dst_res_id);
                }
            }
            return;
        }
        self.end_encoder();
        unsafe {
            self.cb
                .resolveCounterHeap_withRange_intoBuffer_waitFence_updateFence(
                    h, range, dst, None, None,
                )
        };
        self.need_full(FullWhy::Internal);
    }

    /// Record a GPU write targeting `dst`. When `dst` is a `READBACK` buffer, mark
    /// it permanently GPU-written (so later staged timestamp resolves stay on the GPU
    /// path) and, if any deferred CPU timestamp resolve previously targeted `dst`,
    /// materialize same-list entries onto the GPU and schedule a pre-commit drain for
    /// any in-flight earlier command buffers (preventing WAW races).
    #[inline]
    pub(crate) fn note_gpu_readback_write(&mut self, dst: &Resource) {
        if dst.heap.Type != crate::types::heap_type::READBACK {
            return;
        }
        let prev = dst.ts_rb_flags.fetch_or(
            crate::metal::resource::TS_RB_GPU_WRITTEN,
            std::sync::atomic::Ordering::SeqCst,
        );
        if prev & crate::metal::resource::TS_RB_CPU_TS_DST != 0 {
            if let Some(b) = dst.buffer() {
                let ptr = b as *const MtlBuffer as usize;
                if !self.pending_cpu_ts.is_empty()
                    && self
                        .pending_cpu_ts
                        .iter()
                        .any(|e| Retained::as_ptr(&e.dst_buf) as usize == ptr)
                {
                    self.flush_cpu_ts_to_gpu();
                }
                if !self.cpu_ts_drain_bufs.contains(&ptr) {
                    self.cpu_ts_drain_bufs.push(ptr);
                }
            }
        }
    }

    /// Guard a GPU `copy_timestamp_buffer` read of `heap.timestamp_buffer` against
    /// any prior deferred CPU timestamp resolves targeting the same backing buffer.
    #[inline]
    pub(crate) fn note_gpu_ts_backing_read(&mut self, heap: &crate::metal::query::QueryHeap) {
        if !heap.cpu_ts_backing.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        if let Some(b) = &heap.timestamp_buffer {
            let ptr = Retained::as_ptr(b) as usize;
            if !self.pending_cpu_ts.is_empty()
                && self
                    .pending_cpu_ts
                    .iter()
                    .any(|e| Retained::as_ptr(&e.backing_buf) as usize == ptr)
            {
                self.flush_cpu_ts_to_gpu();
            }
            if !self.cpu_ts_drain_bufs.contains(&ptr) {
                self.cpu_ts_drain_bufs.push(ptr);
            }
        }
    }

    /// Materialize all deferred CPU-resolved staged timestamps recorded so far on
    /// this command list onto the GPU Blit timeline (rare fallback triggered by
    /// scratch-lease wraparound under pool exhaustion or a conflicting same-list
    /// GPU readback write / backing-buffer read).
    pub(crate) fn flush_cpu_ts_to_gpu(&mut self) {
        let entries = std::mem::take(&mut self.pending_cpu_ts);
        if entries.is_empty() {
            return;
        }
        let masked = !legacy_barriers() && barrier_masks();
        if masked {
            self.end_encoder();
        } else {
            match &self.enc {
                Encoder::Render(e) => {
                    e.barrierAfterStages_beforeQueueStages_visibilityOptions(
                        MTLStages::All,
                        MTLStages::Blit,
                        MTL4VisibilityOptions::Device,
                    );
                }
                Encoder::Compute(e) => {
                    self.bar.ts_buf_blit_read = false;
                    e.barrierAfterStages_beforeQueueStages_visibilityOptions(
                        MTLStages::All,
                        MTLStages::Blit,
                        MTL4VisibilityOptions::Device,
                    );
                }
                Encoder::None => {}
            }
            self.end_encoder();
        }
        self.bar.has_gpu_work = true;
        if masked
            && (self.bar.ts_cb_written || !self.bar.ts_blit_list_synced || self.bar.ts_buf_resolved)
        {
            let pre_after = if self.bar.ts_cb_written {
                MTLStages::All
            } else {
                MTLStages::Blit
            };
            self.emit_pre_resolve_blit_barrier(pre_after);
            self.bar.ts_blit_list_synced = true;
            if pre_after == MTLStages::All {
                self.bar.ts_cb_written = false;
            }
        }
        let mut seen_ranges: Vec<(u64, u64)> = Vec::with_capacity(entries.len() * 2);
        for entry in &entries {
            let heap = entry.lease.heap_retained();
            let range = objc2_foundation::NSRange::new(entry.scratch_slot as usize, 1);
            if entry.write_backing {
                let va = entry.backing_buf.gpuAddress() + entry.backing_off as u64;
                if masked && seen_ranges.iter().any(|&(lo, hi)| va < hi && lo < va + 8) {
                    self.emit_pre_resolve_blit_barrier(MTLStages::Blit);
                    seen_ranges.clear();
                }
                seen_ranges.push((va, va + 8));
                let dst = MTL4BufferRange { bufferAddress: va, length: 8 };
                stats::inc(&stats::c::q_resolve);
                unsafe {
                    self.cb
                        .resolveCounterHeap_withRange_intoBuffer_waitFence_updateFence(
                            &heap, range, dst, None, None,
                        );
                }
            }
            let dst_va = entry.dst_buf.gpuAddress() + entry.dst_off as u64;
            if masked && seen_ranges.iter().any(|&(lo, hi)| dst_va < hi && lo < dst_va + 8) {
                self.emit_pre_resolve_blit_barrier(MTLStages::Blit);
                seen_ranges.clear();
            }
            seen_ranges.push((dst_va, dst_va + 8));
            let dst = MTL4BufferRange { bufferAddress: dst_va, length: 8 };
            stats::inc(&stats::c::q_resolve);
            unsafe {
                self.cb
                    .resolveCounterHeap_withRange_intoBuffer_waitFence_updateFence(
                        &heap, range, dst, None, None,
                    );
            }
            if masked {
                self.bar.ts_resolved_slots.push((
                    entry.lease.heap_ptr(),
                    entry.scratch_slot as usize,
                    entry.scratch_slot as usize + 1,
                ));
            }
        }
        if masked {
            let had_non_ts_blit = !self.bar.split_pend.blit_after.is_empty()
                && !self.bar.split_pend.blit_from_ts_resolve_only;
            self.bar.ts_buf_resolved = true;
            self.bar.stage_sync[STAGE_BLIT] = StageSync::default();
            self.bar.stage_gen[STAGE_BLIT] = self.bar.stage_gen[STAGE_BLIT].wrapping_add(1);
            self.add_pend(MTLStages::Blit, MTLStages::Blit);
            if !had_non_ts_blit {
                self.bar.split_pend.blit_from_ts_resolve_only = true;
            }
        } else {
            self.need_full(FullWhy::Internal);
        }
        if let Some(keep) = &self.ts_scratch_keep {
            let mut k = keep.lock().unwrap();
            for entry in entries {
                k.push(entry.lease);
            }
        }
    }

    /// Flush all pending staged GPU timestamps from this command list's
    /// exclusively-leased scratch `MTL4CounterHeap` slice into their `QueryHeap`
    /// backing `MTLBuffer`s. Under stage-masked barriers, `ts_scratch_cursor`
    /// continues advancing monotonically instead of rewinding to 0 so subsequent
    /// mid-list writes use disjoint scratch slots without racing this Blit resolve.
    pub(crate) fn flush_staged_timestamps(&mut self) {
        let masked = !legacy_barriers() && barrier_masks();
        if self.pending_staged_ts.is_empty() {
            if !masked {
                self.ts_scratch_cursor = 0;
            }
            return;
        }
        let Some(lease_heap) = self.ts_scratch_lease.as_ref().map(|l| l.heap_retained()) else {
            self.pending_staged_ts.clear();
            self.ts_scratch_cursor = 0;
            return;
        };
        // Ensure any in-flight encoder work writing timestamps (or reading a timestamp
        // backing buffer in Blit) completes before `resolveCounterHeap` (MTLStages::Blit).
        if masked {
            self.end_encoder();
        } else {
            match &self.enc {
                Encoder::Render(e) => {
                    e.barrierAfterStages_beforeQueueStages_visibilityOptions(
                        MTLStages::All,
                        MTLStages::Blit,
                        MTL4VisibilityOptions::Device,
                    );
                }
                Encoder::Compute(e) => {
                    self.bar.ts_buf_blit_read = false;
                    e.barrierAfterStages_beforeQueueStages_visibilityOptions(
                        MTLStages::All,
                        MTLStages::Blit,
                        MTL4VisibilityOptions::Device,
                    );
                }
                Encoder::None => {}
            }
            self.end_encoder();
        }
        self.bar.has_gpu_work = true;
        let pending = std::mem::take(&mut self.pending_staged_ts);
        if !pending.is_empty() {
            for p in &pending {
                let bp = Retained::as_ptr(&p._dst_buf) as usize;
                if p.heap_cpu_ts_backing.load(std::sync::atomic::Ordering::Acquire)
                    && !self.cpu_ts_drain_bufs.contains(&bp)
                {
                    self.cpu_ts_drain_bufs.push(bp);
                }
                if !self.pending_cpu_ts.is_empty() {
                    let off = p.query_index as usize * 8;
                    for e in &mut self.pending_cpu_ts {
                        if Retained::as_ptr(&e.backing_buf) as usize == bp && e.backing_off == off {
                            e.write_backing = false;
                        }
                    }
                }
            }
        }
        if !masked {
            self.ts_scratch_cursor = 0;
        }
        if masked
            && (self.bar.ts_cb_written || !self.bar.ts_blit_list_synced || self.bar.ts_buf_resolved)
        {
            let pre_after = if self.bar.ts_cb_written {
                MTLStages::All
            } else {
                MTLStages::Blit
            };
            self.emit_pre_resolve_blit_barrier(pre_after);
            self.bar.ts_blit_list_synced = true;
            if pre_after == MTLStages::All {
                self.bar.ts_cb_written = false;
            }
        }
        let lease_heap_ptr = &*lease_heap as *const crate::metal::query::MtlCounterHeap as usize;
        let mut i = 0;
        while i < pending.len() {
            let first = &pending[i];
            let mut run_len = 1usize;
            while i + run_len < pending.len() {
                let next = &pending[i + run_len];
                if next.scratch_slot as usize == first.scratch_slot as usize + run_len
                    && next.dst_gpu_va == first.dst_gpu_va + (run_len as u64) * 8
                {
                    run_len += 1;
                } else {
                    break;
                }
            }
            let range = objc2_foundation::NSRange::new(first.scratch_slot as usize, run_len);
            let dst = MTL4BufferRange {
                bufferAddress: first.dst_gpu_va,
                length: (run_len as u64) * 8,
            };
            stats::inc(&stats::c::q_resolve);
            unsafe {
                self.cb
                    .resolveCounterHeap_withRange_intoBuffer_waitFence_updateFence(
                        &lease_heap, range, dst, None, None,
                    );
            }
            if masked {
                self.bar.ts_resolved_slots.push((
                    lease_heap_ptr,
                    first.scratch_slot as usize,
                    first.scratch_slot as usize + run_len,
                ));
            }
            i += run_len;
        }
        if masked {
            let had_non_ts_blit = !self.bar.split_pend.blit_after.is_empty()
                && !self.bar.split_pend.blit_from_ts_resolve_only;
            self.bar.ts_buf_resolved = true;
            self.bar.stage_sync[STAGE_BLIT] = StageSync::default();
            self.bar.stage_gen[STAGE_BLIT] = self.bar.stage_gen[STAGE_BLIT].wrapping_add(1);
            self.add_pend(MTLStages::Blit, MTLStages::Blit);
            if !had_non_ts_blit {
                self.bar.split_pend.blit_from_ts_resolve_only = true;
            }
        } else {
            self.need_full(FullWhy::Internal);
        }
    }

    /// Arm (`Some`, resetting its slot) or disarm (`None`) the occlusion query that
    /// render passes count into.
    ///
    /// Under stage-masked barriers, consecutive occlusion queries on the same
    /// `visibilityResultBuffer` reuse the open `MTLVisibilityResultType::Reset`
    /// render pass without closing the encoder, running a `fillBuffer` compute pass,
    /// or emitting a `FullWhy::Internal` (`All -> All`) barrier. If a query closes
    /// with zero draws and no render pass opened for it, a Blit-scoped `fillBuffer`
    /// zeroes that single 8-byte slot with stage-masked `Blit -> Fragment | Blit`.
    pub(crate) fn set_occlusion(
        &mut self,
        o: Option<crate::metal::query::ActiveOcclusion>,
    ) -> Result<(), String> {
        let masked = !legacy_barriers() && barrier_masks();
        match o {
            Some(q) => {
                stats::inc(&stats::c::occl_begin);
                crate::metal::pipeline::note_frag_buf_write();
                if masked {
                    if !self.icb.icb_segs.is_empty() {
                        self.flush_draw_batch(true);
                    }
                    let q_buf_ptr = &*q.buffer as *const MtlBuffer as usize;
                    let mode = if q.binary {
                        MTLVisibilityResultMode::Boolean
                    } else {
                        MTLVisibilityResultMode::Counting
                    };
                    let had_blit_read = self.bar.vis_buf_blit_read.contains(&q_buf_ptr);
                    let had_cs_read = self.bar.vis_buf_cs_read.contains(&q_buf_ptr);
                    let slot_previously_written =
                        self.bar.vis_buf_written.contains(&(q_buf_ptr, q.index));
                    // Reuse the open `Reset` render pass when it already has this visibility
                    // buffer attached, targets have not changed, no resolve read intervened, and
                    // this query slot has neither been written in an earlier pass nor used in
                    // the current pass (reusing a slot written in an earlier pass on another
                    // target requires closing and emitting `Fragment -> Fragment` sync).
                    if !had_blit_read
                        && !had_cs_read
                        && !slot_previously_written
                        && self.enc_vis_buf == Some(q_buf_ptr)
                        && self.enc_vis_reset
                        && !self.gfx.had_target_rebind
                        && !self.enc_vis_used_indices.contains(&q.index)
                    {
                        if let Encoder::Render(e) = &self.enc {
                            unsafe { e.setVisibilityResultMode_offset(mode, q.index as usize * 8) };
                            self.enc_vis_used_indices.push(q.index);
                            if !self.bar.vis_buf_written.contains(&(q_buf_ptr, q.index)) {
                                self.bar.vis_buf_written.push((q_buf_ptr, q.index));
                            }
                            self.occl_drew = true;
                            self.occlusion = Some(q);
                            return Ok(());
                        }
                    }
                    // Otherwise open a new render pass on the next draw with `Reset`.
                    if matches!(self.enc, Encoder::Render(_)) {
                        self.end_encoder();
                    }
                    // Preserve `vis_buf_{blit,cs}_read` until either a render pass actually opens
                    // and consumes `Blit|Dispatch -> PRE_RASTER | Fragment`, or a 0-draw `EndQuery`
                    // consumes it with a `Blit|Dispatch -> Blit` barrier before zero-filling the slot.
                    // Wait before `PRE_RASTER | Fragment` (not `Fragment` alone) so the next
                    // render pass's `MTLVisibilityResultType::Reset` prologue cannot race an
                    // earlier pass's `Fragment` write or `ResolveQueryData`'s read.
                    if had_blit_read {
                        self.add_pend(
                            MTLStages::Blit,
                            super::state::PRE_RASTER | MTLStages::Fragment,
                        );
                    }
                    if had_cs_read {
                        self.add_pend(
                            MTLStages::Dispatch,
                            super::state::PRE_RASTER | MTLStages::Fragment,
                        );
                    }
                    if slot_previously_written {
                        self.add_pend(
                            MTLStages::Fragment,
                            super::state::PRE_RASTER | MTLStages::Fragment,
                        );
                    }
                    self.occl_drew = false;
                    self.occlusion = Some(q);
                    return Ok(());
                }
                // Legacy barrier mode: close render pass, zero via Blit, arm full barrier.
                if !self.icb.icb_segs.is_empty() {
                    self.flush_draw_batch(false);
                }
                if let Encoder::Render(_) = self.enc {
                    self.end_encoder();
                }
                let e = self.compute().ok_or("compute encoder")?;
                self.pt_note_util(pt::synth::FILL_OCCL, 0);
                unsafe {
                    e.fillBuffer_range_value(
                        &q.buffer,
                        objc2_foundation::NSRange::new(q.index as usize * 8, 8),
                        0,
                    )
                };
                self.note_stage_ran(MTLStages::Blit);
                self.need_full(FullWhy::Internal);
                self.occl_drew = true;
                self.occlusion = Some(q);
            }
            None => {
                if !self.icb.icb_segs.is_empty() {
                    self.flush_draw_batch(true);
                }
                let prev = self.occlusion.take();
                let drew = std::mem::replace(&mut self.occl_drew, false);
                if self.enc_vis_buf.is_some() {
                    if let Encoder::Render(e) = &self.enc {
                        // Pass the ended query's own offset rather than 0: in a
                        // `MTLVisibilityResultType::Reset` pass, AGX zeroes whatever offset
                        // is touched by `setVisibilityResultMode:offset:`, so passing 0 would
                        // clobber slot 0 whenever any non-zero slot ends.
                        let off = prev.as_ref().map_or(0, |q| q.index as usize * 8);
                        unsafe {
                            e.setVisibilityResultMode_offset(MTLVisibilityResultMode::Disabled, off)
                        };
                    }
                } else if masked && !drew {
                    // `BeginQuery..EndQuery` completed with zero draws and no render pass ever
                    // opened for it: zero the 8-byte slot in `Blit` with stage-masked sync.
                    if let Some(prev_q) = prev {
                        let q_buf_ptr = &*prev_q.buffer as *const MtlBuffer as usize;
                        if self.bar.vis_buf_written.contains(&(q_buf_ptr, prev_q.index)) {
                            self.add_pend(MTLStages::Fragment, MTLStages::Blit);
                        }
                        if self.bar.vis_buf_blit_read.contains(&q_buf_ptr) {
                            self.bar.vis_buf_blit_read.retain(|&p| p != q_buf_ptr);
                            self.add_pend(MTLStages::Blit, MTLStages::Blit);
                            if matches!(self.enc, Encoder::Compute(_)) {
                                if self.ib_tight_active() {
                                    self.ib_add_obl_tight(0, MTLStages::Blit, MTLStages::Blit);
                                } else {
                                    self.ib_note(0);
                                }
                            }
                        }
                        if self.bar.vis_buf_cs_read.contains(&q_buf_ptr) {
                            self.bar.vis_buf_cs_read.retain(|&p| p != q_buf_ptr);
                            self.add_pend(MTLStages::Dispatch, MTLStages::Blit);
                            if matches!(self.enc, Encoder::Compute(_)) {
                                if self.ib_tight_active() {
                                    self.ib_add_obl_tight(0, MTLStages::Dispatch, MTLStages::Blit);
                                } else {
                                    self.ib_note(0);
                                }
                            }
                        }
                        let e = self.compute_blit_touch(&[]).ok_or("compute encoder")?;
                        self.pt_note_util(pt::synth::FILL_OCCL, 0);
                        unsafe {
                            e.fillBuffer_range_value(
                                &prev_q.buffer,
                                objc2_foundation::NSRange::new(prev_q.index as usize * 8, 8),
                                0,
                            )
                        };
                        self.note_stage_ran(MTLStages::Blit);
                        if self.ib_tight_active() {
                            self.ib_add_obl_tight(0, MTLStages::Blit, MTLStages::Blit);
                        } else {
                            self.ib_note(0);
                        }
                        self.add_pend(MTLStages::Blit, MTLStages::Fragment | MTLStages::Blit);
                    }
                }
            }
        }
        Ok(())
    }

    fn copy_query_buffer(
        &mut self,
        src: &MtlBuffer,
        src_off: u64,
        dst: &Resource,
        dst_off: u64,
        n: u64,
        is_vis: bool,
    ) -> Result<(), String> {
        if n == 0 {
            return Ok(());
        }
        let d = dst.buffer().ok_or("resolve destination is not a buffer")?;
        self.placed_access(dst);
        dst.register_ptr();
        self.note_gpu_readback_write(dst);
        let dst_id = dst as *const Resource as usize;
        let src_ptr = src as *const MtlBuffer as usize;
        if !legacy_barriers() && barrier_masks() {
            self.flush_clears_for(&[dst_id])?;
            if matches!(self.enc, Encoder::Render(_)) {
                self.end_encoder();
            }
            self.add_pend(MTLStages::Fragment | MTLStages::Blit, MTLStages::Blit);
            // Include `0` alongside `dst_id` because `src` is a query backing `MtlBuffer`
            // (not a tracked `Resource`) written by `Fragment` or `Blit`, potentially in an
            // earlier list; this prevents destination-only list-start `READBACK` narrowing from
            // dropping cross-list synchronization.
            let e = self.compute_blit_touch(&[dst_id, 0]).ok_or("compute encoder")?;
            self.pt_note_util(pt::synth::COPY_BLIT, 0);
            unsafe {
                e.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                    src,
                    src_off as usize,
                    d,
                    dst_off as usize,
                    n as usize,
                )
            };
            self.note_stage_ran(MTLStages::Blit);
            if is_vis {
                if !self.bar.vis_buf_blit_read.contains(&src_ptr) {
                    self.bar.vis_buf_blit_read.push(src_ptr);
                }
            } else {
                self.bar.ts_buf_blit_read = true;
            }
            return Ok(());
        }
        self.end_encoder();
        self.need_full(FullWhy::Internal);
        let e = self.compute().ok_or("compute encoder")?;
        self.pt_note_util(pt::synth::COPY_BLIT, 0);
        unsafe {
            e.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                src,
                src_off as usize,
                d,
                dst_off as usize,
                n as usize,
            )
        };
        self.note_stage_ran(MTLStages::Blit);
        if !is_vis {
            self.bar.ts_buf_blit_read = true;
        }
        Ok(())
    }

    /// Buffer copy ordered after render-pass visibility results (`ResolveQueryData(OCCLUSION)`).
    pub(crate) fn copy_after_render(
        &mut self,
        src: &MtlBuffer,
        src_off: u64,
        dst: &Resource,
        dst_off: u64,
        n: u64,
    ) -> Result<(), String> {
        self.copy_query_buffer(src, src_off, dst, dst_off, n, true)
    }

    /// Buffer copy from a staged timestamp backing buffer (`ResolveQueryData(TIMESTAMP)`).
    pub(crate) fn copy_timestamp_buffer(
        &mut self,
        src: &MtlBuffer,
        src_off: u64,
        dst: &Resource,
        dst_off: u64,
        n: u64,
    ) -> Result<(), String> {
        self.copy_query_buffer(src, src_off, dst, dst_off, n, false)
    }

    /// Encode a GPU Blit write of one pipeline-statistics query record (`EndQuery(PIPELINE_STATISTICS*)`)
    /// from the allocator's upload ring into the query heap's backing buffer on the command buffer timeline.
    pub(crate) fn write_pipeline_stats_slot(
        &mut self,
        dst_buf: &MtlBuffer,
        dst_off: u64,
        bytes: &[u8],
    ) -> Result<(), String> {
        if bytes.is_empty() {
            return Ok(());
        }
        let ring = self.ring.clone().ok_or("command list is not open")?;
        let (src_buf, src_off) = {
            let mut r = ring.lock().unwrap();
            let (buf, off) = r.alloc_buffer(bytes.len(), 8)?;
            unsafe {
                std::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    (buf.contents().as_ptr() as *mut u8).add(off),
                    bytes.len(),
                );
            }
            (buf, off)
        };
        if !legacy_barriers() && barrier_masks() {
            if matches!(self.enc, Encoder::Render(_)) {
                self.end_encoder();
            }
            if std::mem::replace(&mut self.bar.ts_buf_blit_read, false) {
                self.add_pend(MTLStages::Blit, MTLStages::Blit);
                if matches!(self.enc, Encoder::Compute(_)) {
                    if self.ib_tight_active() {
                        self.ib_add_obl_tight(0, MTLStages::Blit, MTLStages::Blit);
                    } else {
                        self.ib_note(0);
                    }
                }
            }
            let e = self.compute_blit_touch(&[0]).ok_or("compute encoder")?;
            self.pt_note_util(pt::synth::COPY_BLIT, 0);
            unsafe {
                e.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                    &src_buf,
                    src_off,
                    dst_buf,
                    dst_off as usize,
                    bytes.len(),
                )
            };
            self.note_stage_ran(MTLStages::Blit);
            if self.ib_tight_active() {
                self.ib_add_obl_tight(0, MTLStages::Blit, MTLStages::Blit);
            } else {
                self.ib_note(0);
            }
            self.add_pend(MTLStages::Blit, MTLStages::Blit);
            return Ok(());
        }
        self.end_encoder();
        self.need_full(FullWhy::Internal);
        let e = self.compute().ok_or("compute encoder")?;
        self.pt_note_util(pt::synth::COPY_BLIT, 0);
        unsafe {
            e.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                &src_buf,
                src_off,
                dst_buf,
                dst_off as usize,
                bytes.len(),
            )
        };
        self.note_stage_ran(MTLStages::Blit);
        Ok(())
    }

    /// Buffer copy from a pipeline-statistics backing buffer (`ResolveQueryData(PIPELINE_STATISTICS*)`).
    pub(crate) fn copy_pipeline_stats_buffer(
        &mut self,
        src: &MtlBuffer,
        src_off: u64,
        dst: &Resource,
        dst_off: u64,
        n: u64,
    ) -> Result<(), String> {
        self.copy_query_buffer(src, src_off, dst, dst_off, n, false)
    }

    /// Resolve binary occlusion slots (`ResolveQueryData(BINARY_OCCLUSION)`), normalizing
    /// each 64-bit visibility slot on the GPU to strictly `0u64` or `1u64`.
    pub(crate) fn resolve_binary_after_render(
        &mut self,
        src: &MtlBuffer,
        src_off: u64,
        dst: &Resource,
        dst_off: u64,
        count: u32,
    ) -> Result<(), String> {
        if count == 0 {
            return Ok(());
        }
        if dst_off % 4 != 0 {
            return Err(format!(
                "binary occlusion resolve destination offset {dst_off} must be at least 4-byte aligned"
            ));
        }
        let d = dst.buffer().ok_or("resolve destination is not a buffer")?;
        self.placed_access(dst);
        dst.register_ptr();
        dst.mark_gpu_used();
        self.note_gpu_readback_write(dst);
        let dst_id = dst as *const Resource as usize;
        let src_ptr = src as *const MtlBuffer as usize;
        self.flush_clears_for(&[dst_id])?;
        let p = crate::metal::clear::BinaryOcclResolveParams {
            src: src.gpuAddress() + src_off,
            dst: d.gpuAddress() + dst_off,
            count,
            _pad: 0,
        };
        // Include `0` alongside `dst_id` because `src` is a visibility-result `MtlBuffer`
        // (not a tracked `Resource`) written by `Fragment`/`Blit`, potentially in an earlier list.
        self.util_dispatch_with(
            "port_resolve_binary_occl",
            None,
            None,
            crate::metal::clear::bytes_of(&p),
            [count, 1, 1],
            &[dst_id, 0],
            true,
        )?;
        if !legacy_barriers() && barrier_masks() {
            // Ensure subsequent render-pass `Reset` or 0-draw `fillBuffer` on `src` waits on this
            // compute read, even when `opt_cs_to_ps_overlap` narrows `util_dispatch_with`'s post-sync.
            self.add_pend(
                MTLStages::Dispatch,
                super::state::PRE_RASTER | MTLStages::Fragment | MTLStages::Blit,
            );
            if !self.bar.vis_buf_cs_read.contains(&src_ptr) {
                self.bar.vis_buf_cs_read.push(src_ptr);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_staged_texture_copy_handles_bc_sub_mips_and_rejects_invalid() {
        assert!(!metal_pixel_format_view_compatible(
            MTLPixelFormat::BC6H_RGBUfloat,
            MTLPixelFormat::RGBA32Uint
        ));
        assert!(!metal_pixel_format_view_compatible(
            MTLPixelFormat::Depth32Float,
            MTLPixelFormat::R32Float
        ));
        assert!(metal_pixel_format_view_compatible(
            MTLPixelFormat::RGBA8Unorm,
            MTLPixelFormat::RGBA8Unorm_sRGB
        ));

        // RGBA32Uint (64x64, 1x1x16B) -> BC6H_UF16 (256x256, 4x4x16B)
        let p = plan_staged_texture_copy(
            [64, 64, 1],
            (1, 1, 16),
            [0, 0, 0],
            [64, 64, 1],
            [256, 256, 1],
            (4, 4, 16),
            [0, 0, 0],
        )
        .unwrap()
        .unwrap();
        assert_eq!(p.src_size, [64, 64, 1]);
        assert_eq!(p.dst_size, [256, 256, 1]);
        assert_eq!(p.row_pitch, 1024);
        assert_eq!(p.img_pitch, 65536);

        // BC6H_UF16 (256x256) -> RGBA32Uint (64x64)
        let p_rev = plan_staged_texture_copy(
            [256, 256, 1],
            (4, 4, 16),
            [16, 8, 0],
            [48, 40, 1],
            [64, 64, 1],
            (1, 1, 16),
            [4, 2, 0],
        )
        .unwrap()
        .unwrap();
        assert_eq!(p_rev.src_size, [32, 32, 1]);
        assert_eq!(p_rev.dst_size, [8, 8, 1]);

        // Sub-4x4 BC mip (2x2) <-> 1x1 RGBA32Uint (both directions, including D3D12 block-rounded srcBox=4)
        let p_sub = plan_staged_texture_copy(
            [1, 1, 1],
            (1, 1, 16),
            [0, 0, 0],
            [1, 1, 1],
            [2, 2, 1],
            (4, 4, 16),
            [0, 0, 0],
        )
        .unwrap()
        .unwrap();
        assert_eq!(p_sub.src_size, [1, 1, 1]);
        assert_eq!(p_sub.dst_size, [2, 2, 1]);

        let p_sub_rev = plan_staged_texture_copy(
            [2, 2, 1],
            (4, 4, 16),
            [0, 0, 0],
            [4, 4, 1],
            [1, 1, 1],
            (1, 1, 16),
            [0, 0, 0],
        )
        .unwrap()
        .unwrap();
        assert_eq!(p_sub_rev.src_size, [2, 2, 1]);
        assert_eq!(p_sub_rev.dst_size, [1, 1, 1]);

        // Misaligned BC origin and mismatched block byte sizes must error cleanly.
        assert!(plan_staged_texture_copy(
            [64, 64, 1],
            (4, 4, 16),
            [2, 0, 0],
            [16, 16, 1],
            [16, 16, 1],
            (1, 1, 16),
            [0, 0, 0],
        )
        .is_err());
        assert!(plan_staged_texture_copy(
            [16, 16, 1],
            (1, 1, 16),
            [0, 0, 0],
            [16, 16, 1],
            [64, 64, 1],
            (4, 4, 8),
            [0, 0, 0],
        )
        .is_err());
    }

    #[test]
    fn copy_texture_region_bc_uncompressed_and_non_view_roundtrip_on_gpu() {
        use crate::layout::PlacedFootprint;
        use crate::metal::cmdlist::CommandAllocator;
        use crate::metal::queue::{ListType, Queue};
        use crate::types::{dim, heap_type, HeapProperties, ResourceDesc};

        if crate::metal::device().is_none() {
            return;
        }
        let q = Queue::new(ListType::Direct, "copy bc roundtrip test").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut list = CommandList::new(ListType::Direct).unwrap();

        let mk_tex = |w: u64, h: u32, mips: u16, fmt: u32| {
            Resource::new_committed_default(
                &ResourceDesc {
                    Dimension: dim::TEXTURE2D,
                    Width: w,
                    Height: h,
                    DepthOrArraySize: 1,
                    MipLevels: mips,
                    Format: fmt,
                    SampleCount: 1,
                    ..Default::default()
                },
                &HeapProperties { Type: heap_type::DEFAULT, ..Default::default() },
                "bc-copy-tex",
            )
            .unwrap()
        };
        let mk_buf = |ty: u32, bytes: u64| {
            Resource::new_committed_default(
                &ResourceDesc {
                    Dimension: dim::BUFFER,
                    Width: bytes,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleCount: 1,
                    Layout: 1,
                    ..Default::default()
                },
                &HeapProperties { Type: ty, ..Default::default() },
                "bc-copy-buf",
            )
            .unwrap()
        };

        // 1) 128-bit blocks: R32G32B32A32_UINT (4x4 mip0, 1x1 mip2) <-> BC6H_UF16 (16x16 mip0, 2x2 mip3)
        // Neither texture has MTLTextureUsage::PixelFormatView.
        let src_u32x4 = mk_tex(4, 4, 3, 3); // DXGI_FORMAT_R32G32B32A32_UINT
        let bc6h = mk_tex(16, 16, 4, 95); // DXGI_FORMAT_BC6H_UF16 (mip3 = 2x2 sub-block!)
        let dst_u32x4 = mk_tex(4, 4, 3, 3);

        let up_bc6 = mk_buf(heap_type::UPLOAD, 4096);
        let rb_bc6 = mk_buf(heap_type::READBACK, 4096);
        // Fill 4x4 texels (row_pitch=256) at offset 0 and 1x1 texel at offset 2048.
        let mut expected_mip0 = [[0u32; 4]; 16];
        unsafe {
            let base = up_bc6.cpu_ptr().unwrap() as *mut u8;
            for y in 0..4usize {
                for x in 0..4usize {
                    let v = [
                        0x1000_0000u32 | ((y as u32) << 8) | x as u32,
                        0x2000_0000u32 | ((x as u32) << 8) | y as u32,
                        0x3000_0000u32 ^ ((y * 4 + x) as u32),
                        0x4000_0000u32 + (y * 4 + x) as u32,
                    ];
                    expected_mip0[y * 4 + x] = v;
                    std::ptr::copy_nonoverlapping(
                        v.as_ptr() as *const u8,
                        base.add(y * 256 + x * 16),
                        16,
                    );
                }
            }
            let sub_val = [0xDEAD_BEEFu32, 0xCAFE_BABE, 0x1234_5678, 0x9ABC_DEF0];
            std::ptr::copy_nonoverlapping(sub_val.as_ptr() as *const u8, base.add(2048), 16);
        }

        // 2) 64-bit blocks: R32G32_UINT (4x4) <-> BC1_UNORM (16x16)
        let src_u32x2 = mk_tex(4, 4, 1, 17); // DXGI_FORMAT_R32G32_UINT
        let bc1 = mk_tex(16, 16, 1, 71); // DXGI_FORMAT_BC1_UNORM
        let dst_u32x2 = mk_tex(4, 4, 1, 17);
        let up_bc1 = mk_buf(heap_type::UPLOAD, 2048);
        let rb_bc1 = mk_buf(heap_type::READBACK, 2048);
        unsafe {
            let base = up_bc1.cpu_ptr().unwrap() as *mut u8;
            for y in 0..4usize {
                for x in 0..4usize {
                    let v = [0x5500_0000u32 + (y * 4 + x) as u32, 0xAA00_0000u32 ^ (y * 4 + x) as u32];
                    std::ptr::copy_nonoverlapping(v.as_ptr() as *const u8, base.add(y * 256 + x * 8), 8);
                }
            }
        }

        // 3) Cross-format uncompressed CopyResource without PixelFormatView: RGBA8_UNORM -> RGBA8_UINT
        let rgba_unorm = mk_tex(8, 8, 1, 28); // DXGI_FORMAT_R8G8B8A8_UNORM
        let rgba_uint = mk_tex(8, 8, 1, 30); // DXGI_FORMAT_R8G8B8A8_UINT
        let up_rgba = mk_buf(heap_type::UPLOAD, 4096);
        let rb_rgba = mk_buf(heap_type::READBACK, 4096);
        unsafe {
            let base = up_rgba.cpu_ptr().unwrap() as *mut u8;
            for y in 0..8usize {
                for x in 0..8usize {
                    let px = [x as u8 * 17, y as u8 * 29, (x ^ y) as u8 * 13, 0xA5];
                    std::ptr::copy_nonoverlapping(px.as_ptr(), base.add(y * 256 + x * 4), 4);
                }
            }
        }

        let fp4x4_16 = PlacedFootprint { offset: 0, format: 3, width: 4, height: 4, depth: 1, row_pitch: 256, _pad: 0 };
        let fp1x1_16 = PlacedFootprint { offset: 2048, format: 3, width: 1, height: 1, depth: 1, row_pitch: 256, _pad: 0 };
        let fp4x4_8 = PlacedFootprint { offset: 0, format: 17, width: 4, height: 4, depth: 1, row_pitch: 256, _pad: 0 };
        let fp8x8_4 = PlacedFootprint { offset: 0, format: 28, width: 8, height: 8, depth: 1, row_pitch: 256, _pad: 0 };

        list.begin(&alloc).unwrap();
        // Upload -> src_u32x4 (mip0 4x4, mip2 1x1)
        list.copy_texture_region(CopyLoc::Subresource(&src_u32x4, 0), [0, 0, 0], CopyLoc::Footprint(&up_bc6, fp4x4_16), None).unwrap();
        list.copy_texture_region(CopyLoc::Subresource(&src_u32x4, 2), [0, 0, 0], CopyLoc::Footprint(&up_bc6, fp1x1_16), None).unwrap();
        // Copy src_u32x4 -> BC6H_UF16 (mip0 full + sub-mip3 2x2!)
        list.copy_texture_region(CopyLoc::Subresource(&bc6h, 0), [0, 0, 0], CopyLoc::Subresource(&src_u32x4, 0), None).unwrap();
        list.copy_texture_region(CopyLoc::Subresource(&bc6h, 3), [0, 0, 0], CopyLoc::Subresource(&src_u32x4, 2), None).unwrap();
        // Copy BC6H_UF16 -> dst_u32x4 (mip0 full + sub-mip3 2x2 -> mip2 1x1!)
        list.copy_texture_region(CopyLoc::Subresource(&dst_u32x4, 0), [0, 0, 0], CopyLoc::Subresource(&bc6h, 0), None).unwrap();
        list.copy_texture_region(
            CopyLoc::Subresource(&dst_u32x4, 2),
            [0, 0, 0],
            CopyLoc::Subresource(&bc6h, 3),
            Some(CopyBox { left: 0, top: 0, front: 0, right: 4, bottom: 4, back: 1 }),
        )
        .unwrap();
        // Read back dst_u32x4 -> rb_bc6
        list.copy_texture_region(CopyLoc::Footprint(&rb_bc6, fp4x4_16), [0, 0, 0], CopyLoc::Subresource(&dst_u32x4, 0), None).unwrap();
        list.copy_texture_region(CopyLoc::Footprint(&rb_bc6, fp1x1_16), [0, 0, 0], CopyLoc::Subresource(&dst_u32x4, 2), None).unwrap();

        // BC1 64-bit round-trip
        list.copy_texture_region(CopyLoc::Subresource(&src_u32x2, 0), [0, 0, 0], CopyLoc::Footprint(&up_bc1, fp4x4_8), None).unwrap();
        list.copy_texture_region(CopyLoc::Subresource(&bc1, 0), [0, 0, 0], CopyLoc::Subresource(&src_u32x2, 0), None).unwrap();
        list.copy_texture_region(CopyLoc::Subresource(&dst_u32x2, 0), [0, 0, 0], CopyLoc::Subresource(&bc1, 0), None).unwrap();
        list.copy_texture_region(CopyLoc::Footprint(&rb_bc1, fp4x4_8), [0, 0, 0], CopyLoc::Subresource(&dst_u32x2, 0), None).unwrap();

        // Cross-format RGBA8_UNORM -> RGBA8_UINT CopyResource without PixelFormatView
        list.copy_texture_region(CopyLoc::Subresource(&rgba_unorm, 0), [0, 0, 0], CopyLoc::Footprint(&up_rgba, fp8x8_4), None).unwrap();
        list.copy_resource(&rgba_uint, &rgba_unorm).unwrap();
        list.copy_texture_region(CopyLoc::Footprint(&rb_rgba, PlacedFootprint { format: 30, ..fp8x8_4 }), [0, 0, 0], CopyLoc::Subresource(&rgba_uint, 0), None).unwrap();

        list.close().unwrap();
        let _ = q.execute_command_lists(&mut [&mut list]);
        q.wait_idle();

        unsafe {
            let base = rb_bc6.cpu_ptr().unwrap() as *const u8;
            for y in 0..4usize {
                for x in 0..4usize {
                    let mut got = [0u32; 4];
                    std::ptr::copy_nonoverlapping(base.add(y * 256 + x * 16), got.as_mut_ptr() as *mut u8, 16);
                    assert_eq!(got, expected_mip0[y * 4 + x], "BC6H mip0 block ({x},{y}) mismatch");
                }
            }
            let mut got_sub = [0u32; 4];
            std::ptr::copy_nonoverlapping(base.add(2048), got_sub.as_mut_ptr() as *mut u8, 16);
            assert_eq!(got_sub, [0xDEAD_BEEF, 0xCAFE_BABE, 0x1234_5678, 0x9ABC_DEF0], "BC6H 2x2 sub-block mip mismatch");

            let base1 = rb_bc1.cpu_ptr().unwrap() as *const u8;
            for y in 0..4usize {
                for x in 0..4usize {
                    let mut got = [0u32; 2];
                    std::ptr::copy_nonoverlapping(base1.add(y * 256 + x * 8), got.as_mut_ptr() as *mut u8, 8);
                    assert_eq!(
                        got,
                        [0x5500_0000u32 + (y * 4 + x) as u32, 0xAA00_0000u32 ^ (y * 4 + x) as u32],
                        "BC1 block ({x},{y}) mismatch"
                    );
                }
            }

            let base_r = rb_rgba.cpu_ptr().unwrap() as *const u8;
            for y in 0..8usize {
                for x in 0..8usize {
                    let mut px = [0u8; 4];
                    std::ptr::copy_nonoverlapping(base_r.add(y * 256 + x * 4), px.as_mut_ptr(), 4);
                    assert_eq!(px, [x as u8 * 17, y as u8 * 29, (x ^ y) as u8 * 13, 0xA5], "RGBA8 CopyResource ({x},{y}) mismatch");
                }
            }
        }
    }

    /// Regression test for tight `GetCopyableFootprints` BC uploads/readbacks (unpadded last row),
    /// `fp.format == 0` block-size fallback, D3D 1D copies, and typeless BC format views
    /// (`BC4_TYPELESS -> BC4_SNORM`, `BC5_TYPELESS -> BC5_SNORM`, `BC6H_TYPELESS -> BC6H_SF16`,
    /// `BC7_TYPELESS -> BC7_UNORM_SRGB`) under `MTL_DEBUG_LAYER=1`.
    #[test]
    fn tight_bc_and_1d_copy_texture_region_and_typeless_bc_views_on_gpu() {
        use crate::layout::copyable_footprints;
        use crate::metal::cmdlist::CommandAllocator;
        use crate::metal::queue::{ListType, Queue};
        use crate::metal::resource::Resource;
        use crate::types::{dim, heap_type, HeapProperties, ResourceDesc};

        if crate::metal::device().is_none() {
            return;
        }
        let mk_buf = |ht: u32, size: u64| {
            let mut hp = HeapProperties::default();
            hp.Type = ht;
            let d = ResourceDesc {
                Dimension: dim::BUFFER,
                Width: size,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleCount: 1,
                Layout: 1,
                ..Default::default()
            };
            Resource::new_committed(&d, &hp, MTLTextureUsage::empty(), "tight_bc_buf").unwrap()
        };
        let mk_tex2d = |w: u64, h: u32, mips: u16, fmt: u32| {
            let mut hp = HeapProperties::default();
            hp.Type = heap_type::DEFAULT;
            let d = ResourceDesc {
                Dimension: dim::TEXTURE2D,
                Width: w,
                Height: h,
                DepthOrArraySize: 1,
                MipLevels: mips,
                Format: fmt,
                SampleCount: 1,
                ..Default::default()
            };
            Resource::new_committed(&d, &hp, MTLTextureUsage::empty(), "tight_bc_tex").unwrap()
        };

        let q = Queue::new(ListType::Direct, "tight_bc_q").unwrap();
        let alloc = CommandAllocator::new(ListType::Direct).unwrap();
        let mut list = CommandList::new(ListType::Direct).unwrap();

        // 1) Tightly-sized `GetCopyableFootprints` round-trip for BC1 (8 B/block),
        //    BC4 (8 B/block), BC5 (16 B/block), BC6H (16 B/block), and BC7 (16 B/block),
        //    including non-multiple-of-4 sub-mips (12x12 -> 6x6 -> 3x3 -> 1x1) where
        //    the final row is unpadded (< row_pitch) AND `fp.format == 0` fallback.
        let bc_formats = [71u32, 80, 83, 95, 98]; // BC1_UNORM, BC4_UNORM, BC5_UNORM, BC6H_UF16, BC7_UNORM
        for (fi_idx, &fmt) in bc_formats.iter().enumerate() {
            let tex = mk_tex2d(12, 12, 4, fmt);
            let (layouts, total_bytes) = copyable_footprints(&tex.desc, 0, 4, 0).unwrap();
            let up = mk_buf(heap_type::UPLOAD, total_bytes);
            let rb = mk_buf(heap_type::READBACK, total_bytes);
            let mut expected = vec![0u8; total_bytes as usize];
            for (mip, lay) in layouts.iter().enumerate() {
                for row in 0..lay.num_rows as usize {
                    let row_off = lay.footprint.offset as usize + row * lay.footprint.row_pitch as usize;
                    for b in 0..lay.row_size as usize {
                        expected[row_off + b] = ((fi_idx * 37 + mip * 19 + row * 13 + b * 7 + 1) & 0xFF) as u8;
                    }
                }
            }
            unsafe {
                std::ptr::copy_nonoverlapping(expected.as_ptr(), up.cpu_ptr().unwrap() as *mut u8, total_bytes as usize);
            }

            list.begin(&alloc).unwrap();
            for (mip, lay) in layouts.iter().enumerate() {
                let mut fp_up = lay.footprint;
                if mip % 2 == 1 {
                    // Exercise `fp.format == 0` block-size fallback on odd mips.
                    fp_up.format = 0;
                }
                list.copy_texture_region(
                    CopyLoc::Subresource(&tex, mip as u32),
                    [0, 0, 0],
                    CopyLoc::Footprint(&up, fp_up),
                    None,
                )
                .unwrap();
            }
            for (mip, lay) in layouts.iter().enumerate() {
                let mut fp_rb = lay.footprint;
                if mip % 2 == 1 {
                    fp_rb.format = 0;
                }
                list.copy_texture_region(
                    CopyLoc::Footprint(&rb, fp_rb),
                    [0, 0, 0],
                    CopyLoc::Subresource(&tex, mip as u32),
                    None,
                )
                .unwrap();
            }
            list.close().unwrap();
            let _ = q.execute_command_lists(&mut [&mut list]);
            q.wait_idle();
            alloc.reset();

            unsafe {
                let got_ptr = rb.cpu_ptr().unwrap() as *const u8;
                for (mip, lay) in layouts.iter().enumerate() {
                    for row in 0..lay.num_rows as usize {
                        let row_off = lay.footprint.offset as usize + row * lay.footprint.row_pitch as usize;
                        let got = std::slice::from_raw_parts(got_ptr.add(row_off), lay.row_size as usize);
                        let exp = &expected[row_off..row_off + lay.row_size as usize];
                        assert_eq!(got, exp, "BC fmt {fmt} mip {mip} row {row} mismatch");
                    }
                }
            }
        }

        // 2) Typeless BC textures allow signed/unsigned/float/sRGB views under `MTL_DEBUG_LAYER=1`.
        let typeless_views = [
            (79u32, MTLPixelFormat::BC4_RSnorm),    // BC4_TYPELESS -> BC4_SNORM
            (82u32, MTLPixelFormat::BC5_RGSnorm),   // BC5_TYPELESS -> BC5_SNORM
            (94u32, MTLPixelFormat::BC6H_RGBFloat), // BC6H_TYPELESS -> BC6H_SF16
            (97u32, MTLPixelFormat::BC7_RGBAUnorm_sRGB), // BC7_TYPELESS -> BC7_UNORM_SRGB
        ];
        for (typeless_dxgi, view_mtl) in typeless_views {
            let t = mk_tex2d(8, 8, 1, typeless_dxgi);
            let v = t.texture_view(view_mtl, MTLTextureType::Type2D, (0, 1), (0, 1));
            assert!(
                v.is_some(),
                "typeless BC format {typeless_dxgi} must create view {view_mtl:?} cleanly"
            );
        }

        // 3) D3D 1D tight copy round-trip through one-row Metal storage.
        let mut hp_def = HeapProperties::default();
        hp_def.Type = heap_type::DEFAULT;
        let tex1d = Resource::new_committed(
            &ResourceDesc {
                Dimension: dim::TEXTURE1D,
                Width: 16,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: 28, // R8G8B8A8_UNORM
                SampleCount: 1,
                ..Default::default()
            },
            &hp_def,
            MTLTextureUsage::empty(),
            "tight_1d_tex",
        )
        .unwrap();
        let (lays1d, total1d) = copyable_footprints(&tex1d.desc, 0, 1, 0).unwrap();
        let up1d = mk_buf(heap_type::UPLOAD, total1d);
        let rb1d = mk_buf(heap_type::READBACK, total1d);
        let exp1d: Vec<u8> = (0..total1d as usize).map(|i| (i * 5 + 3) as u8).collect();
        unsafe {
            std::ptr::copy_nonoverlapping(exp1d.as_ptr(), up1d.cpu_ptr().unwrap() as *mut u8, total1d as usize);
        }
        list.begin(&alloc).unwrap();
        list.copy_texture_region(
            CopyLoc::Subresource(&tex1d, 0),
            [0, 0, 0],
            CopyLoc::Footprint(&up1d, lays1d[0].footprint),
            None,
        )
        .unwrap();
        list.copy_texture_region(
            CopyLoc::Footprint(&rb1d, lays1d[0].footprint),
            [0, 0, 0],
            CopyLoc::Subresource(&tex1d, 0),
            None,
        )
        .unwrap();
        list.close().unwrap();
        let _ = q.execute_command_lists(&mut [&mut list]);
        q.wait_idle();
        alloc.reset();
        unsafe {
            let got1d = std::slice::from_raw_parts(rb1d.cpu_ptr().unwrap() as *const u8, total1d as usize);
            assert_eq!(got1d, exp1d.as_slice(), "D3D 1D tight CopyTextureRegion mismatch");
        }
    }
}
