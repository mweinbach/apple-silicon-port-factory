// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/{volume.c,tests/volume.c,
// d3dx_helpers.c} and include/d3dx9tex.h. Copyright (C) 2010 Christian
// Costa, 2012 Józef Kucia, 2025 Connor McAdams for CodeWeavers.
// See LICENSE-LGPL-2.1.
//! D3DX9 CPU volume loading. A source volume is completely snapshotted and
//! unlocked before locking the destination, including for overlapping boxes
//! in a single volume. Surface and volume loads share formats and filters.

use super::checked_method;
use super::dxt::{dxt_pixel, encode_dxt};
use super::image::{D3DERR_INVALIDCALL, D3DFMT_A8B8G8R8, D3DFMT_UNKNOWN, D3DXIMAGE_INFO};
use super::requirements::{Channel, MAX_LOCKED_BYTES};
use super::surface_load::{
    check, decode_file, encode_pairs, run, storage, validate_filter, Axis, FileImage, Hr, Layout,
    Name, Palette, Pixels, Region, Rgba, Span, Transfer, BOX, LINEAR, MAX_BYTES, MIRROR_U,
    MIRROR_V, MIRROR_W, NONE, POINT, SRGB, TRIANGLE,
};
use crate::misc::d3d9::{D3DLOCKED_BOX, D3DVOLUME_DESC};
use crate::types::{E_FAIL, E_NOTIMPL, E_OUTOFMEMORY, HRESULT};
use std::ffi::c_void;
use std::mem::{size_of, size_of_val};
use std::ptr::{addr_of_mut, null, null_mut};

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct D3DBOX {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
    pub front: u32,
    pub back: u32,
}
const _: () = assert!(size_of::<D3DBOX>() == 24);

unsafe fn read_box(p: *const D3DBOX) -> Hr<Option<D3DBOX>> {
    if p.is_null() {
        return Ok(None);
    }
    check(p, size_of::<D3DBOX>(), false)?;
    Ok(Some(p.read_unaligned()))
}

#[derive(Clone, Copy)]
struct Area {
    plane: Region,
    front: usize,
    depth: usize,
}

impl Area {
    fn new(raw: Option<D3DBOX>, extent: [u32; 3], source: bool) -> Hr<Self> {
        let [width, height, depth] = extent;
        let area = raw.unwrap_or(D3DBOX {
            right: width,
            bottom: height,
            back: depth,
            ..D3DBOX::default()
        });
        if area.right > width || area.bottom > height || area.back > depth {
            return Err(D3DERR_INVALIDCALL);
        }
        if area.left >= area.right || area.top >= area.bottom || area.front >= area.back {
            return Err(if source { E_FAIL } else { D3DERR_INVALIDCALL });
        }
        Ok(Self {
            plane: Region {
                x: area.left as usize,
                y: area.top as usize,
                width: (area.right - area.left) as usize,
                height: (area.bottom - area.top) as usize,
            },
            front: area.front as usize,
            depth: (area.back - area.front) as usize,
        })
    }

    fn dimensions(self) -> [usize; 3] {
        [self.plane.width, self.plane.height, self.depth]
    }
}

// Span includes the offsets into the original locked allocation. Only the
// selected row data is copied, never gaps between rows or between slices.
struct BoxSpan {
    plane: Span,
    slice: usize,
    area: Area,
    end: usize,
}

impl BoxSpan {
    fn new(layout: Layout, area: Area, pitch: usize, slice: usize, limit: usize) -> Hr<Self> {
        let limit = limit.min(MAX_LOCKED_BYTES);
        let plane = Span::new(layout, area.plane, pitch, limit)?;
        let last = area.front + area.depth - 1;
        if last != 0 && slice < plane.end {
            return Err(D3DERR_INVALIDCALL);
        }
        let end = last
            .checked_mul(slice)
            .and_then(|n| n.checked_add(plane.end))
            .filter(|&n| n <= limit)
            .ok_or(D3DERR_INVALIDCALL)?;
        Ok(Self {
            plane,
            slice,
            area,
            end,
        })
    }

    fn rows(&self) -> impl Iterator<Item = usize> + '_ {
        (self.area.front..self.area.front + self.area.depth).flat_map(move |z| {
            (0..self.plane.rows)
                .map(move |y| z * self.slice + self.plane.offset + y * self.plane.pitch)
        })
    }

    fn packed_len(&self) -> usize {
        // Each row is bounded by the pitch, and every slice by self.end.
        self.plane.row * self.plane.rows * self.area.depth
    }

    unsafe fn snapshot(&self, base: *const u8, layout: Layout) -> Hr<Source> {
        check(base, self.end, false)?;
        let mut data = storage(self.packed_len())?;
        for (offset, row) in self.rows().zip(data.chunks_exact_mut(self.plane.row)) {
            std::ptr::copy_nonoverlapping(base.add(offset), row.as_mut_ptr(), row.len());
        }
        // Stack slices vertically in a single allocation. For DXT inputs
        // each slice starts on a new block row, even for a clipped sub-box.
        Ok(Source {
            pixels: Pixels {
                layout,
                rect: self.area.plane,
                data,
                pitch: self.plane.row,
            },
            slice_height: self.plane.rows * layout.block_h,
            depth: self.area.depth,
        })
    }

    unsafe fn write(&self, base: *mut u8, data: &[u8]) -> Hr<()> {
        if data.len() != self.packed_len() {
            return Err(D3DERR_INVALIDCALL);
        }
        check(base, self.end, true)?;
        for (offset, row) in self.rows().zip(data.chunks_exact(self.plane.row)) {
            std::ptr::copy_nonoverlapping(row.as_ptr(), base.add(offset), row.len());
        }
        Ok(())
    }
}

struct Source {
    pixels: Pixels,
    slice_height: usize,
    depth: usize,
}

#[derive(Clone, Copy)]
struct Volume {
    object: *mut c_void,
    desc: D3DVOLUME_DESC,
    layout: Layout,
    area: Area,
}

impl Volume {
    fn matches(self, dims: [u32; 3], format: u32) -> bool {
        self.desc.format == format && [self.desc.width, self.desc.height, self.desc.depth] == dims
    }

    unsafe fn describe(object: *mut c_void, raw: Option<D3DBOX>, source: bool) -> Hr<Self> {
        let get = checked_method(object, 8)?;
        let mut desc = D3DVOLUME_DESC::default();
        let hr = crate::call_guest8(
            get,
            object as u64,
            addr_of_mut!(desc) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        let area = Area::new(raw, [desc.width, desc.height, desc.depth], source)?;
        let layout = Layout::get(desc.format)?;
        Ok(Self {
            object,
            desc,
            layout,
            area,
        })
    }

    unsafe fn locked<T>(
        self,
        write: bool,
        action: impl FnOnce(*mut u8, BoxSpan) -> Hr<T>,
    ) -> Hr<T> {
        let lock = checked_method(self.object, 9)?;
        let unlock = checked_method(self.object, 10)?;
        let mut mapped = D3DLOCKED_BOX {
            row_pitch: 0,
            slice_pitch: 0,
            bits: null_mut(),
        };
        // Lock the full resource so the box offsets are known, including
        // for subvolumes and compressed rows. The source is read-only.
        let flags = if write { 0 } else { 0x10 };
        let hr = crate::call_guest8(
            lock,
            self.object as u64,
            addr_of_mut!(mapped) as u64,
            0,
            flags,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return Err(hr);
        }
        let result = (|| {
            let row = usize::try_from(mapped.row_pitch).map_err(|_| D3DERR_INVALIDCALL)?;
            let slice = usize::try_from(mapped.slice_pitch).map_err(|_| D3DERR_INVALIDCALL)?;
            // A sub-box may fit within a malformed lock even when the
            // declared dimensions overlap neighboring rows or slices.
            let full_row = self.layout.row(self.desc.width as usize);
            let rows = (self.desc.height as usize).div_ceil(self.layout.block_h);
            if row < full_row || (self.desc.depth > 1 && slice < (rows - 1) * row + full_row) {
                return Err(D3DERR_INVALIDCALL);
            }
            let span = BoxSpan::new(self.layout, self.area, row, slice, MAX_LOCKED_BYTES)?;
            action(mapped.bits.cast(), span)
        })();
        let hr = crate::call_guest8(unlock, self.object as u64, 0, 0, 0, 0, 0, 0, 0) as HRESULT;
        let value = result?;
        if hr < 0 {
            Err(hr)
        } else {
            Ok(value)
        }
    }
}

fn count([width, height, depth]: [usize; 3]) -> Hr<usize> {
    width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(depth))
        .ok_or(E_OUTOFMEMORY)
}

fn index([width, height, _]: [usize; 3], [x, y, z]: [usize; 3]) -> usize {
    (z * height + y) * width + x
}

pub(in crate::misc) fn axes(
    input: [usize; 3],
    output: [usize; 3],
    flags: u32,
    mode: u32,
) -> [Axis; 3] {
    std::array::from_fn(|i| Axis {
        src: input[i],
        dst: output[i],
        mode,
        mirror: flags & [MIRROR_U, MIRROR_V, MIRROR_W][i] != 0,
    })
}

fn filter(
    axes: [Axis; 3],
    read: impl Fn([usize; 3]) -> Rgba,
    mut write: impl FnMut([usize; 3], Rgba),
) {
    for z in 0..axes[2].dst {
        for y in 0..axes[1].dst {
            for x in 0..axes[0].dst {
                let mut sum = [0.0f64; 4];
                axes[2].taps(z, |sz, wz| {
                    axes[1].taps(y, |sy, wy| {
                        axes[0].taps(x, |sx, wx| {
                            let value = read([sx, sy, sz]);
                            let weight = f64::from(wx) * f64::from(wy) * f64::from(wz);
                            for i in 0..4 {
                                sum[i] += f64::from(value[i]) * weight;
                            }
                        });
                    });
                });
                write([x, y, z], sum.map(|n| n as f32));
            }
        }
    }
}

/// Resample validated, nonempty volumes in z-major order. Both texture
/// families use D3DX_FILTER_LINEAR or D3DX_FILTER_TRIANGLE here after
/// normalizing BOX. Point samples stay on their exact integer paths.
pub(in crate::misc) fn filter_volume(
    src: [usize; 3],
    dst: [usize; 3],
    flags: u32,
    mode: u32,
    read: impl Fn([usize; 3]) -> [f32; 4],
    write: impl FnMut([usize; 3], [f32; 4]),
) -> Result<(), HRESULT> {
    if !matches!(mode, LINEAR | TRIANGLE)
        || src
            .iter()
            .chain(&dst)
            .any(|&n| n == 0 || n > u32::MAX as usize)
    {
        return Err(D3DERR_INVALIDCALL);
    }
    let mid = std::array::from_fn(|i| src[i].min(dst[i]));
    if mid == src || mid == dst {
        filter(axes(src, dst, flags, mode), read, write);
    } else {
        // Shrink first on mixed ratios. A long strip expanded along a
        // different axis must not resample the complete strip per voxel.
        let n = count(mid)?;
        if n > MAX_BYTES / size_of::<Rgba>() {
            return Err(E_OUTOFMEMORY);
        }
        let mut tmp = Vec::new();
        tmp.try_reserve_exact(n).map_err(|_| E_OUTOFMEMORY)?;
        filter(axes(src, mid, flags, mode), read, |_, rgba| tmp.push(rgba));
        filter(axes(mid, dst, flags, mode), |p| tmp[index(mid, p)], write);
    }
    Ok(())
}

// The ordered dither changes phase between adjacent depth slices. Swap
// neighboring Bayer columns on odd slices to invert its high bit, as seen
// in the 6x6x6 -> 3x3x3 D3DXFilterTexture reference readback.
fn dither_column(x: usize, z: usize) -> usize {
    x ^ (z & 1)
}

fn resample(
    transfer: &Transfer<'_>,
    src: [usize; 3],
    slice_height: usize,
    dst: [usize; 3],
    flags: u32,
    bpp: usize,
    len: usize,
) -> Hr<Vec<u8>> {
    let mode = match flags & 7 {
        _ if src == dst => NONE,
        BOX if src.map(|n| (n / 2).max(1)) == dst => LINEAR,
        BOX => TRIANGLE,
        mode => mode,
    };
    let mut output = storage(len)?;
    let [width, height, depth] = dst;
    if mode <= POINT {
        let [u, v, w] = axes(src, dst, flags, mode);
        // D3DX_FILTER_NONE leaves uncovered destination voxels transparent
        // black. Point sampling retains exact integer colors where possible.
        for z in 0..depth {
            let sz = w.point(z);
            if sz >= src[2] {
                break;
            }
            for y in 0..height {
                let sy = v.point(y);
                if sy >= src[1] {
                    break;
                }
                for x in 0..width {
                    let sx = u.point(x);
                    if sx >= src[0] {
                        break;
                    }
                    let pixel =
                        transfer.point_pixel(sx, sy + sz * slice_height, dither_column(x, z), y);
                    let start = index(dst, [x, y, z]) * bpp;
                    output[start..start + bpp].copy_from_slice(&pixel[..bpp]);
                }
            }
        }
        return Ok(output);
    }

    let read = |[x, y, z]: [usize; 3]| transfer.sample(x, y + z * slice_height);
    let write = |point: [usize; 3], rgba| {
        let start = index(dst, point) * bpp;
        output[start..start + bpp].copy_from_slice(
            &transfer.encode(rgba, dither_column(point[0], point[2]), point[1])[..bpp],
        );
    };
    filter_volume(src, dst, flags, mode, read, write)?;
    Ok(output)
}

/// Every texel in each selected block is replaced, including a final
/// partial block where the level itself ends before the block boundary.
pub(super) fn whole_blocks(layout: Layout, rect: Region, extent: [usize; 2]) -> bool {
    layout.aligned(rect)
        && (rect.width.is_multiple_of(layout.block_w)
            || rect.x.checked_add(rect.width) == Some(extent[0]))
        && (rect.height.is_multiple_of(layout.block_h)
            || rect.y.checked_add(rect.height) == Some(extent[1]))
}

// The aligned rectangle of stored blocks may extend past the logical edge
// of the level. Clamp only at that edge when encoding the final column/row.
fn block_bytes(layout: Layout, rect: Region, depth: usize) -> Hr<usize> {
    let across = (rect.x % layout.block_w + rect.width).div_ceil(layout.block_w);
    let down = (rect.y % layout.block_h + rect.height).div_ceil(layout.block_h);
    count([across, down, depth])?
        .checked_mul(layout.unit)
        .filter(|&n| n <= MAX_LOCKED_BYTES)
        .ok_or(D3DERR_INVALIDCALL)
}

/// Compress a tightly packed RGBA8 rectangle into one plane of DXT blocks.
/// For partial writes, prior contains just the intersecting blocks in row
/// order with no pitch padding. Wine d3dx_helpers.c recompresses these
/// blocks with the uncovered texels decoded from the original contents.
pub(super) fn encode_box(
    layout: Layout,
    rect: Region,
    extent: [usize; 2],
    rgba: &[u8],
    prior: Option<&[u8]>,
) -> Hr<Vec<u8>> {
    if layout.block_w != 4
        || layout.block_h != 4
        || rect.empty()
        || rect.x.checked_add(rect.width).is_none_or(|n| n > extent[0])
        || rect
            .y
            .checked_add(rect.height)
            .is_none_or(|n| n > extent[1])
        || rgba.len() > MAX_LOCKED_BYTES
        || count([rect.width, rect.height, 4])? != rgba.len()
    {
        return Err(D3DERR_INVALIDCALL);
    }
    let length = block_bytes(layout, rect, 1)?;
    let code = layout.format.code;
    if whole_blocks(layout, rect, extent) {
        return encode_dxt(code, rect.width, rect.height, rgba);
    }
    let blocks = prior
        .filter(|b| b.len() == length)
        .ok_or(D3DERR_INVALIDCALL)?;
    let left = rect.x % 4;
    let top = rect.y % 4;
    let right = left + rect.width;
    let bottom = top + rect.height;
    let width = right.next_multiple_of(4).min(extent[0] - (rect.x - left));
    let height = bottom.next_multiple_of(4).min(extent[1] - (rect.y - top));
    let bytes = count([width, height, 4])?;
    if bytes > MAX_LOCKED_BYTES {
        return Err(E_OUTOFMEMORY);
    }
    let mut pixels = storage(bytes)?;
    for (y, row) in pixels.chunks_exact_mut(width * 4).enumerate() {
        let covered = (top..bottom).contains(&y);
        if covered {
            let start = (y - top) * rect.width * 4;
            row[left * 4..right * 4].copy_from_slice(&rgba[start..start + rect.width * 4]);
        }
        // Decode only the boundary strips. Interior rows have at most
        // three original texels at either end, independent of their width.
        let untouched = if covered { 0..left } else { 0..right };
        for x in untouched.chain(right..width) {
            let offset = (y / 4 * width.div_ceil(4) + x / 4) * layout.unit;
            let color = dxt_pixel(
                code,
                &blocks[offset..offset + layout.unit],
                (y % 4) * 4 + x % 4,
            );
            row[x * 4..x * 4 + 4].copy_from_slice(&color.map(|c| (c * 255.0 + 0.5) as u8));
        }
    }
    encode_dxt(code, width, height, &pixels)
}

// Stage all slices before the first write, including on allocation errors.
// An unaligned destination is snapshotted and updated under the same lock.
unsafe fn store_blocks(dst: Volume, rgba: &[u8]) -> Hr<()> {
    let rect = dst.area.plane;
    let extent = [dst.desc.width as usize, dst.desc.height as usize];
    let bytes = block_bytes(dst.layout, rect, dst.area.depth)?;
    let slice = bytes / dst.area.depth;
    let colors = count([rect.width, rect.height, 4])?;
    let encode = |prior: Option<&[u8]>| -> Hr<Vec<u8>> {
        if colors.checked_mul(dst.area.depth) != Some(rgba.len())
            || prior.is_some_and(|b| b.len() != bytes)
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut result = Vec::new();
        result.try_reserve_exact(bytes).map_err(|_| E_OUTOFMEMORY)?;
        for (z, plane) in rgba.chunks_exact(colors).enumerate() {
            let original = prior.map(|b| &b[z * slice..(z + 1) * slice]);
            let blocks = match dst.layout.block_w {
                2 => encode_pairs(dst.layout, rect, extent, plane, original)?,
                4 => encode_box(dst.layout, rect, extent, plane, original)?,
                _ => return Err(D3DERR_INVALIDCALL),
            };
            if blocks.len() != slice {
                return Err(D3DERR_INVALIDCALL);
            }
            result.extend_from_slice(&blocks);
        }
        Ok(result)
    };
    if whole_blocks(dst.layout, rect, extent) {
        let data = encode(None)?;
        dst.locked(true, |base, span| span.write(base, &data))
    } else {
        dst.locked(true, |base, span| {
            let prior = span.snapshot(base, dst.layout)?;
            let data = encode(Some(&prior.pixels.data))?;
            span.write(base, &data)
        })
    }
}

unsafe fn load(
    dst: Volume,
    dst_palette: Palette,
    src: Source,
    src_palette: Palette,
    mut flags: u32,
    key: u32,
) -> Hr<()> {
    let layout = src.pixels.layout;
    let input = layout.format;
    let output = dst.layout.format;
    let dimensions = [src.pixels.rect.width, src.pixels.rect.height, src.depth];
    let target = dst.area.dimensions();
    let rect = dst.area.plane;
    let same_size = dimensions == target;
    if same_size && flags & SRGB == SRGB {
        flags &= !SRGB;
    }
    let direct = input.code == output.code
        && same_size
        && key == 0
        && flags & SRGB == 0
        && (input.rgb != Channel::Index || src_palette == dst_palette)
        && layout.aligned(src.pixels.rect)
        && whole_blocks(
            dst.layout,
            rect,
            [dst.desc.width as usize, dst.desc.height as usize],
        );
    let bytes = if direct {
        src.pixels.data
    } else {
        let mut palette = [[0; 4]; 256];
        if input.rgb == Channel::Index {
            check(src_palette, size_of_val(&palette), false)?;
            palette = src_palette.cast::<[[u8; 4]; 256]>().read_unaligned();
        }
        let blocked = dst.layout.block_w > 1;
        let target_format = if blocked {
            Layout::get(D3DFMT_A8B8G8R8)?.format
        } else {
            output
        };
        let transfer = Transfer::new(&src.pixels, target_format, palette, flags, key).inspect_err(|&hr| {
            if hr==E_NOTIMPL {
                log::warn!(
                    "D3DXLoadVolume conversion unavailable for {:#x} to {:#x} with filter {flags:#x}",
                    input.code, output.code
                );
            }
        })?;
        let len = count(target)?
            .checked_mul(target_format.bytes)
            .filter(|&n| n <= MAX_LOCKED_BYTES)
            .ok_or(D3DERR_INVALIDCALL)?;
        let pixels = if dimensions[2] == 1 && target[2] == 1 {
            transfer.convert(rect)?
        } else {
            resample(
                &transfer,
                dimensions,
                src.slice_height,
                target,
                flags,
                target_format.bytes,
                len,
            )?
        };
        if blocked {
            return store_blocks(dst, &pixels);
        }
        pixels
    };
    dst.locked(true, |base, span| span.write(base, &bytes))
}

// The two DWORDs after src_box are in separate 8-byte Win64 stack slots.
// Use full slots on Darwin ARM64 and narrow the values on entry.
pub unsafe extern "win64" fn D3DXLoadVolumeFromMemory(
    dst: *mut c_void,
    dst_palette: Palette,
    dst_box: *const D3DBOX,
    memory: *const c_void,
    format: u32,
    row_pitch: u32,
    slice_pitch: u32,
    src_palette: Palette,
    src_box: *const D3DBOX,
    filter: usize,
    key: usize,
) -> HRESULT {
    run(|| {
        if dst.is_null() || memory.is_null() || src_box.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        if format == D3DFMT_UNKNOWN {
            return Err(E_FAIL);
        }
        let area = Area::new(read_box(src_box)?, [u32::MAX; 3], true)?;
        let flags = validate_filter(filter as u32)?;
        let layout = Layout::get(format)?;
        let dst = Volume::describe(dst, read_box(dst_box)?, false)?;
        let span = BoxSpan::new(
            layout,
            area,
            row_pitch as usize,
            slice_pitch as usize,
            MAX_LOCKED_BYTES,
        )?;
        let src = span.snapshot(memory.cast(), layout)?;
        load(dst, dst_palette, src, src_palette, flags, key as u32)
    })
}

pub unsafe extern "win64" fn D3DXLoadVolumeFromVolume(
    dst: *mut c_void,
    dst_palette: Palette,
    dst_box: *const D3DBOX,
    src: *mut c_void,
    src_palette: Palette,
    src_box: *const D3DBOX,
    filter: u32,
    key: u32,
) -> HRESULT {
    load_volume_pair(
        dst,
        dst_palette,
        dst_box,
        src,
        src_palette,
        src_box,
        filter,
        key,
        None,
    )
}

pub(super) unsafe fn load_volume_pair(
    dst: *mut c_void,
    dst_palette: Palette,
    dst_box: *const D3DBOX,
    src: *mut c_void,
    src_palette: Palette,
    src_box: *const D3DBOX,
    filter: u32,
    key: u32,
    expected: Option<([u32; 3], u32)>,
) -> HRESULT {
    run(|| {
        if dst.is_null() || src.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        let flags = validate_filter(filter)?;
        let target = read_box(dst_box)?;
        let source = Volume::describe(src, read_box(src_box)?, true)?;
        let dst = Volume::describe(dst, target, false)?;
        if let Some((dims, format)) = expected {
            if !source.matches(dims, format) || !dst.matches(dims.map(|n| (n / 2).max(1)), format) {
                return Err(D3DERR_INVALIDCALL);
            }
        }
        let pixels = source.locked(false, |base, span| span.snapshot(base, source.layout))?;
        load(dst, dst_palette, pixels, src_palette, flags, key)
    })
}

unsafe fn image_pixels(image: &FileImage, source: Option<D3DBOX>) -> Hr<Source> {
    let metadata = image.info;
    let area = Area::new(
        source,
        [metadata.Width, metadata.Height, metadata.Depth],
        true,
    )?;
    let layout = Layout::get(image.format)?;
    let span = BoxSpan::new(
        layout,
        area,
        image.pitch,
        image.slice_pitch,
        image.bytes.len(),
    )?;
    span.snapshot(image.bytes.as_ptr(), layout)
}

pub(super) unsafe fn load_decoded(
    dst: *mut c_void,
    image: &FileImage,
    filter: u32,
    key: u32,
    expected: Option<([u32; 3], u32)>,
) -> Hr<()> {
    let flags = validate_filter(filter)?;
    let pixels = image_pixels(image, None)?;
    let dst = Volume::describe(dst, None, false)?;
    if expected.is_some_and(|(dims, format)| !dst.matches(dims, format)) {
        return Err(D3DERR_INVALIDCALL);
    }
    load(dst, null(), pixels, null(), flags, key)
}

enum FileSource {
    Memory(*const c_void, u32),
    Path(Name),
    Resource(*mut c_void, Name),
}

unsafe fn load_image(
    dst: *mut c_void,
    dst_palette: Palette,
    dst_box: *const D3DBOX,
    source: FileSource,
    src_box: *const D3DBOX,
    filter: u32,
    key: u32,
    info: *mut D3DXIMAGE_INFO,
) -> HRESULT {
    run(|| {
        if dst.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        let flags = validate_filter(filter)?;
        if !info.is_null() {
            check(info, size_of::<D3DXIMAGE_INFO>(), true)?;
        }
        let image = match source {
            FileSource::Memory(data, size) => {
                if size == 0 || data.is_null() {
                    return Err(D3DERR_INVALIDCALL);
                }
                if size as usize > MAX_BYTES {
                    return Err(super::image::D3DXERR_INVALIDDATA);
                }
                check(data, size as usize, false)?;
                decode_file(std::slice::from_raw_parts(data.cast(), size as usize))?
            }
            FileSource::Path(name) => decode_file(&name.file()?)?,
            // Microsoft D3DXLoadVolumeFromResource specifies RT_BITMAP.
            FileSource::Resource(module, name) => decode_file(&name.resource_types(module, &[2])?)?,
        };
        let metadata = image.info;
        if src_box.is_null() && dst_box.is_null() && dst_palette.is_null() {
            load_decoded(dst, &image, flags, key, None)?;
        } else {
            let pixels = image_pixels(&image, read_box(src_box)?)?;
            let dst = Volume::describe(dst, read_box(dst_box)?, false)?;
            load(dst, dst_palette, pixels, null(), flags, key)?;
        }
        if !info.is_null() {
            check(info, size_of::<D3DXIMAGE_INFO>(), true)?;
            info.write_unaligned(metadata);
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn D3DXLoadVolumeFromFileInMemory(
    dst: *mut c_void,
    dst_palette: Palette,
    dst_box: *const D3DBOX,
    data: *const c_void,
    size: u32,
    src_box: *const D3DBOX,
    filter: u32,
    key: u32,
    info: *mut D3DXIMAGE_INFO,
) -> HRESULT {
    load_image(
        dst,
        dst_palette,
        dst_box,
        FileSource::Memory(data, size),
        src_box,
        filter,
        key,
        info,
    )
}

pub unsafe extern "win64" fn D3DXLoadVolumeFromFileA(
    dst: *mut c_void,
    dst_palette: Palette,
    dst_box: *const D3DBOX,
    name: *const u8,
    src_box: *const D3DBOX,
    filter: u32,
    key: u32,
    info: *mut D3DXIMAGE_INFO,
) -> HRESULT {
    load_image(
        dst,
        dst_palette,
        dst_box,
        FileSource::Path(Name::Ansi(name)),
        src_box,
        filter,
        key,
        info,
    )
}

pub unsafe extern "win64" fn D3DXLoadVolumeFromFileW(
    dst: *mut c_void,
    dst_palette: Palette,
    dst_box: *const D3DBOX,
    name: *const u16,
    src_box: *const D3DBOX,
    filter: u32,
    key: u32,
    info: *mut D3DXIMAGE_INFO,
) -> HRESULT {
    load_image(
        dst,
        dst_palette,
        dst_box,
        FileSource::Path(Name::Wide(name)),
        src_box,
        filter,
        key,
        info,
    )
}

pub unsafe extern "win64" fn D3DXLoadVolumeFromResourceA(
    dst: *mut c_void,
    dst_palette: Palette,
    dst_box: *const D3DBOX,
    module: *mut c_void,
    name: *const u8,
    src_box: *const D3DBOX,
    filter: u32,
    key: u32,
    info: *mut D3DXIMAGE_INFO,
) -> HRESULT {
    load_image(
        dst,
        dst_palette,
        dst_box,
        FileSource::Resource(module, Name::Ansi(name)),
        src_box,
        filter,
        key,
        info,
    )
}

pub unsafe extern "win64" fn D3DXLoadVolumeFromResourceW(
    dst: *mut c_void,
    dst_palette: Palette,
    dst_box: *const D3DBOX,
    module: *mut c_void,
    name: *const u16,
    src_box: *const D3DBOX,
    filter: u32,
    key: u32,
    info: *mut D3DXIMAGE_INFO,
) -> HRESULT {
    load_image(
        dst,
        dst_palette,
        dst_box,
        FileSource::Resource(module, Name::Wide(name)),
        src_box,
        filter,
        key,
        info,
    )
}

/// Snapshot the selected volume without retaining any borrowed lock.
/// Each plane occupies exactly pixels.data.len() / depth bytes. A clipped
/// compressed plane includes the blocks intersecting its 2D region.
pub(super) unsafe fn read_volume(volume: *mut c_void, bbox: *const D3DBOX) -> Hr<(Pixels, usize)> {
    // Save calls use INVALIDCALL for an empty box, including a source box.
    let src = Volume::describe(volume, read_box(bbox)?, false)?;
    let data = src.locked(false, |base, span| span.snapshot(base, src.layout))?;
    Ok((data.pixels, data.depth))
}

pub unsafe extern "win64" fn D3DXSaveVolumeToFileInMemory(
    out: *mut *mut c_void,
    file_format: u32,
    volume: *mut c_void,
    palette: Palette,
    bbox: *const D3DBOX,
) -> HRESULT {
    use super::surface_save::{save_pixels, validate_file_format};
    run(|| {
        if volume.is_null() || file_format > super::image::D3DXIFF_PFM {
            return Err(D3DERR_INVALIDCALL);
        }
        check(out, size_of::<*mut c_void>(), true)?;
        out.write_unaligned(null_mut());
        validate_file_format(file_format)?;
        let (pixels, depth) = read_volume(volume, bbox)?;
        save_pixels(out, file_format, pixels, depth, palette)
    })
}

#[cfg(test)]
mod tests {
    use super::super::image::{
        D3DFMT_A8, D3DFMT_A8R8G8B8, D3DFMT_DXT1, D3DFMT_R5G6B5, D3DRTYPE_VOLUMETEXTURE,
        D3DXERR_INVALIDDATA, D3DXIFF_DDS, D3DX_DEFAULT,
    };
    use super::*;
    use crate::types::{E_NOTIMPL, S_OK};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Mock {
        table: *const usize,
        desc: D3DVOLUME_DESC,
        data: *mut u8,
        pitch: [i32; 2],
        reads: u32,
        writes: u32,
        unlocks: u32,
        fail: usize,
    }

    unsafe extern "win64" fn method<const SLOT: usize>(
        this: u64,
        a: u64,
        b: u64,
        flags: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let p = this as *mut Mock;
        let mut m = p.read_unaligned();
        if SLOT == m.fail && SLOT != 10 {
            return E_FAIL as u32 as u64;
        }
        match SLOT {
            8 => (a as *mut D3DVOLUME_DESC).write_unaligned(m.desc),
            9 => {
                if b != 0 || m.reads + m.writes != m.unlocks {
                    return E_FAIL as u32 as u64;
                }
                match flags {
                    0 => m.writes += 1,
                    0x10 => m.reads += 1,
                    _ => return E_FAIL as u32 as u64,
                }
                (a as *mut D3DLOCKED_BOX).write_unaligned(D3DLOCKED_BOX {
                    bits: m.data.cast(),
                    row_pitch: m.pitch[0],
                    slice_pitch: m.pitch[1],
                });
            }
            10 => m.unlocks += 1,
            _ => return E_FAIL as u32 as u64,
        }
        p.write_unaligned(m);
        if SLOT == m.fail {
            E_FAIL as u32 as u64
        } else {
            0
        }
    }

    fn bounds([right, bottom, back]: [u32; 3]) -> D3DBOX {
        D3DBOX {
            right,
            bottom,
            back,
            ..D3DBOX::default()
        }
    }

    impl Mock {
        fn new(data: &mut [u8], format: u32, dims: [u32; 3], pitch: [i32; 2]) -> Self {
            static TABLE: std::sync::OnceLock<[usize; 11]> = std::sync::OnceLock::new();
            let table = TABLE.get_or_init(|| {
                let mut slots = [0; 11];
                slots[8] = method::<8> as *const () as usize;
                slots[9] = method::<9> as *const () as usize;
                slots[10] = method::<10> as *const () as usize;
                crate::com::register_vtable(slots)
            });
            Self {
                table: table.as_ptr(),
                desc: D3DVOLUME_DESC {
                    format,
                    width: dims[0],
                    height: dims[1],
                    depth: dims[2],
                    ..D3DVOLUME_DESC::default()
                },
                data: data.as_mut_ptr(),
                pitch,
                reads: 0,
                writes: 0,
                unlocks: 0,
                fail: 0,
            }
        }

        fn ptr(&mut self) -> *mut c_void {
            (self as *mut Self).cast()
        }

        unsafe fn load(
            &mut self,
            bytes: &[u8],
            format: u32,
            dims: [u32; 3],
            filter: u32,
            key: u32,
        ) -> HRESULT {
            let layout = Layout::get(format).unwrap();
            let row = layout.row(dims[0] as usize) as u32;
            let slice = row * dims[1].div_ceil(layout.block_h as u32);
            assert!(bytes.len() >= (slice * dims[2]) as usize);
            D3DXLoadVolumeFromMemory(
                self.ptr(),
                null(),
                null(),
                bytes.as_ptr().cast(),
                format,
                row,
                slice,
                null(),
                &bounds(dims),
                filter as usize,
                key as usize,
            )
        }
    }

    #[test]
    fn unaligned_boxes_and_odd_row_and_slice_pitches_preserve_neighbors() {
        unsafe {
            let src = (0..50u8).collect::<Vec<_>>();
            let mut out = [0xcd; 61];
            let mut dst = Mock::new(&mut out[1..], D3DFMT_A8, [4, 3, 3], [5, 19]);
            let area = D3DBOX {
                left: 1,
                top: 1,
                front: 1,
                ..bounds([3, 3, 3])
            };
            let mut raw = [0u8; 25];
            let unaligned = raw.as_mut_ptr().add(1).cast::<D3DBOX>();
            unaligned.write_unaligned(area);
            let hr = D3DXLoadVolumeFromMemory(
                dst.ptr(),
                null(),
                unaligned,
                src.as_ptr().add(1).cast(),
                D3DFMT_A8,
                4,
                13,
                null(),
                unaligned,
                0xface_1234_0000_0001,
                0xbaad_f00d_0000_0000,
            );
            assert_eq!(hr, S_OK);
            let mut expected = [0xcd; 61];
            for z in 1..3 {
                for y in 1..3 {
                    for x in 1..3 {
                        expected[1 + z * 19 + y * 5 + x] = src[1 + z * 13 + y * 4 + x];
                    }
                }
            }
            assert_eq!(out, expected);
            assert_eq!((dst.reads, dst.writes, dst.unlocks), (0, 1, 1));
        }
    }

    #[test]
    fn depth_sampling_honors_none_point_linear_box_and_triangle() {
        unsafe {
            let mut out = [0xcc; 4];
            let mut dst = Mock::new(&mut out, D3DFMT_A8, [1, 1, 4], [1, 1]);
            for (filter, expected) in [
                (NONE, [0, 255, 0, 0]),
                (POINT, [0, 0, 255, 255]),
                (LINEAR, [64, 64, 191, 191]),
                (LINEAR | MIRROR_W, [0, 64, 191, 255]),
            ] {
                assert_eq!(dst.load(&[0, 255], D3DFMT_A8, [1, 1, 2], filter, 0), S_OK);
                assert_eq!(out, expected, "filter {filter:#x}");
            }
            // Shrink horizontally while expanding in depth.
            assert_eq!(
                dst.load(&[81; 96], D3DFMT_A8, [48, 1, 2], TRIANGLE, 0),
                S_OK
            );
            assert_eq!(out, [81; 4]);
            dst.desc.depth = 1;
            let cube = [0, 32, 64, 96, 128, 160, 192, 224];
            assert_eq!(dst.load(&cube, D3DFMT_A8, [2, 2, 2], BOX, 0), S_OK);
            assert_eq!(out, [112, 81, 81, 81]);
        }
    }

    #[test]
    fn mixed_filter_ratios_shrink_first_and_reject_invalid_extents() {
        use std::cell::Cell;
        let reads = Cell::new(0);
        let mut values = Vec::new();
        filter_volume(
            [64, 1, 2],
            [1, 8, 2],
            0,
            TRIANGLE,
            |[x, _, z]| {
                reads.set(reads.get() + 1);
                [x as f32, z as f32, 1., 1.]
            },
            |p, v| values.push((p, v)),
        )
        .unwrap();
        assert_eq!(values.len(), 16);
        assert!(reads.get() <= 2 * 66);
        for (i, (p, v)) in values.into_iter().enumerate() {
            assert_eq!(p, [0, i % 8, i / 8]);
            assert_eq!(v, [31.5, (i / 8) as f32, 1., 1.]);
        }
        for (src, dst, mode) in [
            ([1, 2, 0], [1; 3], LINEAR),
            ([1; 3], [0, 2, 1], TRIANGLE),
            ([1; 3], [1; 3], POINT),
        ] {
            assert_eq!(
                filter_volume(src, dst, 0, mode, |_| unreachable!(), |_, _| unreachable!()),
                Err(D3DERR_INVALIDCALL)
            );
        }
    }

    #[test]
    fn ordered_dither_alternates_phase_between_adjacent_slices() {
        unsafe {
            let mut output = [0xcc; 3];
            let mut dst = Mock::new(&mut output, D3DFMT_A8, [1, 1, 3], [1, 1]);
            let input = [110, 111, 110, 111, 110, 111];
            assert_eq!(
                dst.load(
                    &input,
                    D3DFMT_A8,
                    [2, 1, 3],
                    TRIANGLE | super::super::surface_load::DITHER,
                    0
                ),
                S_OK
            );
            assert_eq!(output, [111, 110, 111]);
        }
    }

    #[test]
    fn same_volume_is_snapshotted_before_the_destination_lock() {
        unsafe {
            let mut out = [23, 34, 45, 56, 67];
            let mut dst = Mock::new(&mut out, D3DFMT_A8, [1, 1, 5], [1, 1]);
            let area = D3DBOX {
                front: 1,
                ..bounds([1, 1, 5])
            };
            let object = dst.ptr();
            let hr = D3DXLoadVolumeFromVolume(
                object,
                null(),
                &area,
                object,
                null(),
                &bounds([1, 1, 4]),
                D3DX_DEFAULT,
                0,
            );
            assert_eq!(hr, S_OK);
            assert_eq!(out, [23, 23, 34, 45, 56]);
            assert_eq!((dst.reads, dst.writes, dst.unlocks), (1, 1, 2));
            dst.fail = 10;
            let hr =
                D3DXLoadVolumeFromVolume(object, null(), null(), object, null(), null(), NONE, 0);
            assert_eq!(hr, E_FAIL);
            assert_eq!((dst.reads, dst.writes, dst.unlocks), (2, 1, 3));
        }
    }

    #[test]
    fn color_key_565_and_clipped_dxt_planes_are_converted_independently() {
        unsafe {
            let mut out = [0xcd; 8];
            let mut dst = Mock::new(&mut out, D3DFMT_A8R8G8B8, [1, 1, 2], [4, 4]);
            let colors = [0, 0xf8, 0xe0, 7];
            let hr = dst.load(&colors, D3DFMT_R5G6B5, [1, 1, 2], NONE, 0xffff_0000);
            assert_eq!(hr, S_OK);
            assert_eq!(out, [0, 0, 0, 0, 0, 255, 0, 255]);
            let mut blocks = [0u8; 16];
            blocks[..2].copy_from_slice(&colors[..2]);
            blocks[8..10].copy_from_slice(&colors[2..]);
            let area = D3DBOX {
                left: 2,
                top: 1,
                ..bounds([3, 2, 2])
            };
            let hr = D3DXLoadVolumeFromMemory(
                dst.ptr(),
                null(),
                null(),
                blocks.as_ptr().cast(),
                D3DFMT_DXT1,
                8,
                8,
                null(),
                &area,
                NONE as usize,
                0,
            );
            assert_eq!(hr, S_OK);
            assert_eq!(out, [0, 0, 255, 255, 0, 255, 0, 255]);
            let mut copied = [0xcc; 16];
            let mut dst = Mock::new(&mut copied, D3DFMT_DXT1, [4, 4, 2], [8, 8]);
            assert_eq!(dst.load(&blocks, D3DFMT_DXT1, [4, 4, 2], NONE, 0), S_OK);
            assert_eq!(copied, blocks);
            assert_eq!(dst.load(&out, D3DFMT_A8R8G8B8, [1, 1, 2], POINT, 0), S_OK);
            assert_eq!((dst.writes, dst.unlocks), (2, 2));
            for (block, expected) in copied
                .chunks_exact(8)
                .zip([[1., 0., 0., 1.], [0., 1., 0., 1.]])
            {
                for texel in 0..16 {
                    assert_eq!(dxt_pixel(D3DFMT_DXT1, block, texel), expected);
                }
            }
        }
    }

    #[test]
    fn keyed_and_padded_dxt_volumes_roundtrip_across_final_edge_blocks() {
        unsafe {
            let colors = [0u8, 0, 255, 255, 0, 255, 0, 255];
            for format in [*b"DXT1", *b"DXT2", *b"DXT3", *b"DXT4", *b"DXT5"].map(u32::from_le_bytes)
            {
                let unit = Layout::get(format).unwrap().unit;
                let row = 2 * unit + 1;
                let slice = 2 * row + 2;
                let mut blocks = vec![0xcd; 2 * slice];
                let dims = [6, 5, 2];
                let mut dst = Mock::new(&mut blocks, format, dims, [row as i32, slice as i32]);
                assert_eq!(
                    dst.load(&colors, D3DFMT_A8R8G8B8, [1, 1, 2], POINT, 0xffff0000),
                    S_OK
                );
                assert_eq!((dst.writes, dst.unlocks), (1, 1));
                for plane in blocks.chunks_exact(slice) {
                    assert_eq!(plane[row - 1], 0xcd);
                    assert_eq!(&plane[2 * row - 1..], &[0xcd; 3]);
                }
                let mut bytes = [0xcd; 240];
                let mut decoded = Mock::new(&mut bytes, D3DFMT_A8R8G8B8, dims, [24, 120]);
                assert_eq!(
                    D3DXLoadVolumeFromVolume(
                        decoded.ptr(),
                        null(),
                        null(),
                        dst.ptr(),
                        null(),
                        null(),
                        NONE,
                        0
                    ),
                    0
                );
                assert_eq!((dst.reads, dst.unlocks), (1, 2));
                assert_eq!(&bytes[..120], &[0; 120]);
                assert!(bytes[120..].chunks_exact(4).all(|v| v == [0, 255, 0, 255]));
            }
        }
    }

    #[test]
    fn partial_dxt_writes_retain_border_texels_and_neighboring_blocks() {
        unsafe {
            let colors = [0u8, 0, 255, 255, 0, 255, 0, 255];
            let mut blocks = [0; 104];
            let mut dst = Mock::new(&mut blocks, D3DFMT_DXT1, [9, 6, 2], [25, 52]);
            for z in 0..2 {
                for y in 0..2 {
                    let start = z * 52 + y * 25 + 16;
                    blocks[start..start + 9].fill(0xcc);
                }
            }
            let area = D3DBOX {
                left: 2,
                top: 1,
                ..bounds([7, 5, 2])
            };
            assert_eq!(
                D3DXLoadVolumeFromMemory(
                    dst.ptr(),
                    null(),
                    &area,
                    colors.as_ptr().cast(),
                    D3DFMT_A8R8G8B8,
                    4,
                    4,
                    null(),
                    &bounds([1, 1, 2]),
                    POINT as usize,
                    0
                ),
                S_OK
            );
            assert_eq!((dst.reads, dst.writes, dst.unlocks), (0, 1, 1));
            for z in 0..2 {
                for y in 0..6 {
                    let start = z * 52 + y / 4 * 25;
                    assert_eq!(&blocks[start + 16..start + 25], &[0xcc; 9]);
                    for x in 0..8 {
                        let offset = start + x / 4 * 8;
                        let texel =
                            dxt_pixel(D3DFMT_DXT1, &blocks[offset..offset + 8], y % 4 * 4 + x % 4);
                        let expected = if !(2..7).contains(&x) || !(1..5).contains(&y) {
                            [0., 0., 0., 1.]
                        } else if z == 0 {
                            [1., 0., 0., 1.]
                        } else {
                            [0., 1., 0., 1.]
                        };
                        assert_eq!(texel, expected, "({x},{y},{z})");
                    }
                }
            }
        }
    }

    #[test]
    fn unsupported_output_and_dither_modes_leave_volume_untouched() {
        unsafe {
            use super::super::surface_load::DIFFUSION;
            let mut bytes = [0xcd; 16];
            for (code, flags) in [
                (40, POINT),
                (117, NONE),
                (41, POINT),
                (D3DFMT_A8, POINT | DIFFUSION),
            ] {
                let mut dst = Mock::new(&mut bytes, code, [1, 1, 2], [8, 8]);
                assert_eq!(
                    dst.load(&[0; 8], D3DFMT_A8R8G8B8, [1, 1, 2], flags, 0),
                    E_NOTIMPL
                );
                assert_eq!((dst.writes, dst.unlocks), (0, 0));
            }
            assert_eq!(bytes, [0xcd; 16]);
            let layout = Layout::get(D3DFMT_DXT1).unwrap();
            let r = Region {
                x: 1,
                y: 0,
                width: 1,
                height: 1,
            };
            for prior in [None, Some(&[0; 7][..]), Some(&[0; 9][..])] {
                assert_eq!(
                    encode_box(layout, r, [4, 4], &[0; 4], prior),
                    Err(D3DERR_INVALIDCALL)
                );
            }
        }
    }

    #[test]
    fn paired_rgb_and_yuv_output_handle_odd_widths_and_partial_depth_slices() {
        unsafe {
            let colors = [0u8, 0, 0, 255, 255, 255, 255, 255];
            for code in [*b"RGBG", *b"GRGB", *b"YUY2", *b"UYVY"].map(u32::from_le_bytes) {
                let mut pairs = [0xcd; 20];
                let mut dst = Mock::new(&mut pairs, code, [3, 1, 2], [9, 10]);
                assert_eq!(
                    dst.load(&colors, D3DFMT_A8R8G8B8, [1, 1, 2], POINT, 0),
                    S_OK
                );
                assert_eq!(&pairs[8..10], &[0xcd; 2]);
                assert_eq!(&pairs[18..], &[0xcd; 2]);
                let mut readback = [0; 24];
                let mut result = Mock::new(&mut readback, D3DFMT_A8R8G8B8, [3, 1, 2], [12, 12]);
                assert_eq!(
                    D3DXLoadVolumeFromVolume(
                        result.ptr(),
                        null(),
                        null(),
                        dst.ptr(),
                        null(),
                        null(),
                        NONE,
                        0
                    ),
                    S_OK
                );
                assert_eq!(
                    readback,
                    [
                        0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255, 255, 255, 255,
                        255, 255, 255, 255, 255, 255
                    ]
                );
                let area = D3DBOX {
                    left: 1,
                    front: 1,
                    ..bounds([2, 1, 2])
                };
                let before = pairs;
                assert_eq!(
                    D3DXLoadVolumeFromMemory(
                        dst.ptr(),
                        null(),
                        &area,
                        colors.as_ptr().cast(),
                        D3DFMT_A8R8G8B8,
                        4,
                        4,
                        null(),
                        &bounds([1, 1, 1]),
                        NONE as usize,
                        0
                    ),
                    S_OK
                );
                assert_eq!(&pairs[..10], &before[..10]);
                assert_eq!(&pairs[14..], &before[14..]);
                let first = 10 + usize::from(matches!(&code.to_le_bytes(), b"GRGB" | b"UYVY"));
                assert_eq!((pairs[first], pairs[first + 2]), (255, 0));
                assert_eq!((dst.reads, dst.writes, dst.unlocks), (1, 2, 3));
            }
        }
    }

    #[test]
    fn odd_origin_rgbg_input_uses_each_slices_matching_green() {
        unsafe {
            let pairs = [1u8, 2, 3, 4, 5, 6, 7, 8];
            let source = D3DBOX {
                left: 1,
                ..bounds([2, 1, 2])
            };
            let mut bytes = [0; 8];
            let mut dst = Mock::new(&mut bytes, D3DFMT_A8R8G8B8, [1, 1, 2], [4, 4]);
            assert_eq!(
                D3DXLoadVolumeFromMemory(
                    dst.ptr(),
                    null(),
                    null(),
                    pairs.as_ptr().cast(),
                    u32::from_le_bytes(*b"RGBG"),
                    4,
                    4,
                    null(),
                    &source,
                    NONE as usize,
                    0
                ),
                S_OK
            );
            assert_eq!(bytes, [4, 3, 2, 255, 8, 7, 6, 255]);
        }
    }

    #[test]
    fn bad_boxes_strides_and_failed_callbacks_never_leak_a_lock() {
        unsafe {
            let mut out = [0xcc; 4];
            let mut dst = Mock::new(&mut out, D3DFMT_A8, [2, 1, 2], [2, 2]);
            let input = [1, 2, 3, 4u8];
            let area = bounds([2, 1, 2]);
            let empty = D3DBOX::default();
            let load =
                |dst: &mut Mock, target: *const D3DBOX, src: *const D3DBOX, format, row, slice| {
                    D3DXLoadVolumeFromMemory(
                        dst.ptr(),
                        null(),
                        target,
                        input.as_ptr().cast(),
                        format,
                        row,
                        slice,
                        null(),
                        src,
                        NONE as usize,
                        0,
                    )
                };
            assert_eq!(
                load(&mut dst, null(), null(), D3DFMT_A8, 2, 2),
                D3DERR_INVALIDCALL
            );
            assert_eq!(load(&mut dst, null(), &empty, D3DFMT_A8, 2, 2), E_FAIL);
            assert_eq!(load(&mut dst, null(), &area, D3DFMT_UNKNOWN, 2, 2), E_FAIL);
            assert_eq!(
                load(&mut dst, &empty, &area, D3DFMT_A8, 2, 2),
                D3DERR_INVALIDCALL
            );
            for (row, slice) in [(1, 2), (2, 1), (2, u32::MAX)] {
                assert_eq!(
                    load(&mut dst, null(), &area, D3DFMT_A8, row, slice),
                    D3DERR_INVALIDCALL
                );
            }
            for slot in [8, 9] {
                dst.fail = slot;
                assert_eq!(dst.load(&input, D3DFMT_A8, [2, 1, 2], NONE, 0), E_FAIL);
            }
            assert_eq!((dst.writes, dst.unlocks), (0, 0));
            dst.fail = 10;
            for pitch in [[-1, 2], [1, 2], [2, 1], [2, i32::MAX]] {
                dst.pitch = pitch;
                assert_eq!(
                    dst.load(&input, D3DFMT_A8, [2, 1, 2], NONE, 0),
                    D3DERR_INVALIDCALL
                );
            }
            assert_eq!((dst.writes, dst.unlocks), (4, 4));
            assert_eq!(out, [0xcc; 4]);
            dst.pitch = [2, 2];
            assert_eq!(dst.load(&input, D3DFMT_A8, [2, 1, 2], NONE, 0), E_FAIL);
            assert_eq!(out, input);
            assert_eq!((dst.writes, dst.unlocks), (5, 5));
        }
    }

    #[test]
    fn dds_volume_metadata_is_only_published_after_a_successful_unlock() {
        unsafe {
            let mut bytes = [0u8; 136];
            bytes[..4].copy_from_slice(b"DDS ");
            for (i, word) in [
                (4, 124u32),
                (8, 0x80_100f),
                (12, 1),
                (16, 1),
                (20, 4),
                (24, 2),
                (28, 1),
                (76, 32),
                (80, 0x41),
                (88, 32),
                (92, 0xff0000),
                (96, 0xff00),
                (100, 0xff),
                (104, 0xff00_0000),
                (108, 0x1008),
                (112, 0x20_0000),
                (128, 0xff12_3456),
                (132, 0xffab_cdef),
            ] {
                bytes[i..i + 4].copy_from_slice(&word.to_le_bytes());
            }
            let mut out = [0u8; 8];
            let mut dst = Mock::new(&mut out, D3DFMT_A8R8G8B8, [1, 1, 2], [4, 4]);
            let mut info = [0xccu8; 1 + size_of::<D3DXIMAGE_INFO>()];
            let p = info.as_mut_ptr().add(1).cast::<D3DXIMAGE_INFO>();
            let load = |dst: &mut Mock, size, src| {
                D3DXLoadVolumeFromFileInMemory(
                    dst.ptr(),
                    null(),
                    null(),
                    bytes.as_ptr().cast(),
                    size,
                    src,
                    NONE,
                    0,
                    p,
                )
            };
            assert_eq!(load(&mut dst, 135, null()), D3DXERR_INVALIDDATA);
            assert_eq!(load(&mut dst, 136, &bounds([1, 1, 3])), D3DERR_INVALIDCALL);
            dst.fail = 10;
            assert_eq!(load(&mut dst, 136, null()), E_FAIL);
            assert!(info.iter().all(|&b| b == 0xcc));
            dst.fail = 0;
            assert_eq!(load(&mut dst, 136, null()), S_OK);
            assert_eq!(&out, &bytes[128..]);
            let got = p.read_unaligned();
            assert_eq!(info[0], 0xcc);
            assert_eq!(
                (got.Width, got.Height, got.Depth, got.MipLevels),
                (1, 1, 2, 1)
            );
            assert_eq!(
                (got.Format, got.ResourceType, got.ImageFileFormat),
                (D3DFMT_A8R8G8B8, D3DRTYPE_VOLUMETEXTURE, D3DXIFF_DDS)
            );
        }
    }

    unsafe fn consume_blob(object: *mut c_void) -> Vec<u8> {
        assert!(!object.is_null());
        let data = crate::com::com_call_slot_raw(object, 3, &[]).unwrap() as *const u8;
        let len = crate::com::com_call_slot_raw(object, 4, &[]).unwrap() as usize;
        assert!(!data.is_null() && len < 512);
        let bytes = std::slice::from_raw_parts(data, len).to_vec();
        assert_eq!(crate::com::com_call_release(object), 0);
        bytes
    }

    #[test]
    fn save_to_memory_compacts_dds_boxes_and_uses_only_the_first_slice_for_tga() {
        use super::super::image::{D3DRTYPE_TEXTURE, D3DXIFF_TGA};
        unsafe {
            let mut source = [0xccu8; 40];
            let front = [1, 2, 3, 255, 4, 5, 6, 255];
            let back = [7, 8, 9, 255, 10, 11, 12, 255];
            source[5..13].copy_from_slice(&front);
            source[22..30].copy_from_slice(&back);
            let mut volume = Mock::new(&mut source[1..], D3DFMT_A8R8G8B8, [3, 1, 2], [14, 17]);
            let mut area = D3DBOX {
                left: 1,
                ..bounds([3, 1, 2])
            };
            let mut raw = [0xa5; 1 + size_of::<*mut c_void>()];
            let out = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
            for (file, first) in [
                (D3DXIFF_DDS, 0),
                (D3DXIFF_DDS, 1),
                (D3DXIFF_TGA, 0),
                (D3DXIFF_TGA, 1),
            ] {
                area.front = first;
                let hr = D3DXSaveVolumeToFileInMemory(out, file, volume.ptr(), null(), &area);
                assert_eq!(hr, S_OK);
                let bytes = consume_blob(out.read_unaligned());
                assert_eq!(raw[0], 0xa5);
                if file == D3DXIFF_DDS {
                    let image = decode_file(&bytes).unwrap();
                    assert_eq!(
                        (image.info.Width, image.info.Height, image.info.Depth),
                        (2, 1, 2 - first)
                    );
                    assert_eq!(
                        (image.info.MipLevels, image.info.Format),
                        (1, D3DFMT_A8R8G8B8)
                    );
                    if first == 0 {
                        assert_eq!(image.info.ResourceType, D3DRTYPE_VOLUMETEXTURE);
                        assert_eq!(image.bytes, [front, back].concat());
                    } else {
                        assert_eq!(image.info.ResourceType, D3DRTYPE_TEXTURE);
                        assert_eq!(image.bytes, back);
                    }
                } else {
                    assert_eq!(&bytes[12..18], &[2, 0, 1, 0, 32, 0x28]);
                    assert_eq!(&bytes[18..], if first == 0 { &front } else { &back });
                }
            }
            assert_eq!((volume.reads, volume.writes, volume.unlocks), (4, 0, 4));
        }
    }

    #[test]
    fn save_to_memory_clears_output_for_box_and_lock_failures() {
        unsafe {
            let mut source = [0x77u8; 4];
            let mut volume = Mock::new(&mut source, D3DFMT_A8R8G8B8, [1, 1, 1], [4, 4]);
            let mut out = source.as_mut_ptr().cast::<c_void>();
            let save =
                |volume: &mut Mock, file: u32, area: *const D3DBOX, out: *mut *mut c_void| {
                    D3DXSaveVolumeToFileInMemory(out, file, volume.ptr(), null(), area)
                };
            assert_eq!(
                save(&mut volume, u32::MAX, null(), &mut out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(out, source.as_mut_ptr().cast());
            assert_eq!(
                save(&mut volume, D3DXIFF_DDS, &D3DBOX::default(), &mut out),
                D3DERR_INVALIDCALL
            );
            assert!(out.is_null());
            assert_eq!(volume.reads, 0);
            out = source.as_mut_ptr().cast();
            volume.fail = 10;
            assert_eq!(save(&mut volume, D3DXIFF_DDS, null(), &mut out), E_FAIL);
            assert!(out.is_null());
            assert_eq!((volume.reads, volume.unlocks), (1, 1));
        }
    }
}
