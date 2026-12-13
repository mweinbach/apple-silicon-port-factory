// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/{surface.c,d3dx_helpers.c,
// d3dx_helpers.h,d3dx9_private.h,tests/surface.c,tests/d3dx9_test_images.h}.
// Copyright (C) 2002 Raphael Junqueira, 2008 David Adam, 2008-2010
// Tony Wasserka, 2012 Józef Kucia, 2024-2025 Connor McAdams for
// CodeWeavers. YUV check from dlls/d3d9/tests/visual.c, Copyright
// 2005, 2007-2008 Henri Verbeet, 2007-2013 Stefan Dösinger for CodeWeavers,
// 2008 Jason Green for TransGaming. See LICENSE-LGPL-2.1.
//! CPU surface loads for caller-owned IDirect3DSurface9 interfaces. Filter
//! definitions and DXT layouts follow Microsoft Learn's Direct3D 9 docs.
//! Snapshot the source before locking the destination, including when
//! the two surfaces are the same object. No device fallback is attempted.

use super::checked_method;
use super::dxt::dxt_pixel;
use super::fill::encode;
use super::image::*;
use super::math::float_16_to_32;
use super::requirements::{blocks, Channel, Format, MAX_LOCKED_BYTES};
use crate::kernel32::{file, memory::inaccessible, module, threads::CloseHandle};
use crate::misc::d3d9::{D3DLOCKED_RECT, D3DSURFACE_DESC};
use crate::misc::windowscodecs as wic;
use crate::types::{E_FAIL, E_NOTIMPL, E_OUTOFMEMORY, HRESULT, INVALID_HANDLE_VALUE, S_OK};
use crate::user32::RECT;
use std::ffi::c_void;
use std::mem::{size_of, size_of_val};
use std::ptr::{addr_of_mut, null, null_mut};

pub(super) type Hr<T> = Result<T, HRESULT>;
pub(super) type Palette = *const [u8; 4]; // PALETTEENTRY { red, green, blue, flags }
pub(super) type Rgba = [f32; 4];

pub(super) const MAX_BYTES: usize = 256 * 1024 * 1024; // image.rs decoder limit
pub(super) const NONE: u32 = 1;
pub(super) const POINT: u32 = 2;
pub(super) const LINEAR: u32 = 3;
pub(super) const TRIANGLE: u32 = 4;
pub(super) const BOX: u32 = 5;
pub(super) const MIRROR_U: u32 = 0x1_0000;
pub(super) const MIRROR_V: u32 = 0x2_0000;
pub(super) const MIRROR_W: u32 = 0x4_0000;
pub(super) const DITHER: u32 = 0x8_0000;
pub(super) const DIFFUSION: u32 = 0x10_0000;
pub(super) const SRGB_IN: u32 = 0x20_0000;
pub(super) const SRGB_OUT: u32 = 0x40_0000;
pub(super) const SRGB: u32 = SRGB_IN | SRGB_OUT;

pub(super) fn run(f: impl FnOnce() -> Hr<()>) -> HRESULT {
    f().map_or_else(|hr| hr, |()| S_OK)
}

pub(super) fn validate_filter(filter: u32) -> Hr<u32> {
    if filter == D3DX_DEFAULT {
        return Ok(TRIANGLE | DITHER);
    }
    if filter & !(7 | MIRROR_U | MIRROR_V | MIRROR_W | DITHER | DIFFUSION | SRGB) != 0
        || !(NONE..=BOX).contains(&(filter & 7))
    {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(filter)
}

pub(super) fn check<T>(p: *const T, bytes: usize, write: bool) -> Hr<()> {
    if p.is_null()
        || (p as usize).checked_add(bytes).is_none()
        || inaccessible(p as usize, bytes, write).is_some()
    {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(())
}

pub(super) fn storage(size: usize) -> Hr<Vec<u8>> {
    if size > MAX_BYTES {
        return Err(E_OUTOFMEMORY);
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size).map_err(|_| E_OUTOFMEMORY)?;
    bytes.resize(size, 0);
    Ok(bytes)
}

unsafe fn read_rect(ptr: *const RECT) -> Hr<Option<RECT>> {
    if ptr.is_null() {
        return Ok(None);
    }
    check(ptr, size_of::<RECT>(), false)?;
    Ok(Some(ptr.read_unaligned()))
}

#[derive(Clone, Copy)]
pub(super) struct Region {
    pub(super) x: usize,
    pub(super) y: usize,
    pub(super) width: usize,
    pub(super) height: usize,
}

impl Region {
    pub(super) fn new(r: Option<RECT>, width: u32, height: u32) -> Hr<Self> {
        if width == 0 || height == 0 || width > i32::MAX as u32 || height > i32::MAX as u32 {
            return Err(D3DERR_INVALIDCALL);
        }
        let r = r.unwrap_or(RECT::new(0, 0, width as i32, height as i32));
        if r.left < 0
            || r.top < 0
            || r.right < r.left
            || r.bottom < r.top
            || r.right as u32 > width
            || r.bottom as u32 > height
        {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(Self {
            x: r.left as usize,
            y: r.top as usize,
            width: (r.right - r.left) as usize,
            height: (r.bottom - r.top) as usize,
        })
    }

    pub(super) fn empty(self) -> bool {
        self.width == 0 || self.height == 0
    }
}

#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub(super) format: Format,
    pub(super) block_w: usize,
    pub(super) block_h: usize,
    pub(super) unit: usize,
}

impl Layout {
    pub(super) fn get(code: u32) -> Hr<Self> {
        let Some(format) = Format::layout(code) else {
            // D3DXLoadSurfaceFromMemory handles D3DFMT_UNKNOWN as
            // E_FAIL before consulting the format table. Other formats
            // without a CPU texel layout follow Wine's E_NOTIMPL path.
            log::warn!("D3DX surface or volume has no CPU layout for D3DFORMAT {code:#x}");
            return Err(E_NOTIMPL);
        };
        let (w, h) = blocks(code);
        let unit = match (w, h) {
            (4, 4) if code == D3DFMT_DXT1 => 8,
            (4, 4) => 16,
            (2, 1) => 4,
            _ => format.bytes,
        };
        Ok(Self {
            format,
            block_w: w as usize,
            block_h: h as usize,
            unit,
        })
    }

    pub(super) fn row(self, width: usize) -> usize {
        width.div_ceil(self.block_w) * self.unit
    }

    pub(super) fn aligned(self, r: Region) -> bool {
        r.x.is_multiple_of(self.block_w) && r.y.is_multiple_of(self.block_h)
    }
}

// Only the selected rows are copied. Keep row padding and neighboring
// texels intact. The span includes the original offset, even for a tiny
// subrectangle in the last row of an oversized native surface.
pub(super) struct Span {
    pub(super) offset: usize,
    pub(super) pitch: usize,
    pub(super) row: usize,
    pub(super) rows: usize,
    pub(super) end: usize,
}

impl Span {
    pub(super) fn new(layout: Layout, r: Region, pitch: usize, limit: usize) -> Hr<Self> {
        let left = r.x / layout.block_w * layout.unit;
        let top = r.y / layout.block_h;
        let end_x = layout.row(r.x + r.width);
        let end_y = (r.y + r.height).div_ceil(layout.block_h);
        if r.empty() || pitch < end_x {
            return Err(D3DERR_INVALIDCALL);
        }
        let end = pitch
            .checked_mul(end_y - 1)
            .and_then(|n| n.checked_add(end_x))
            .filter(|&n| n <= limit)
            .ok_or(D3DERR_INVALIDCALL)?;
        Ok(Self {
            offset: top * pitch + left,
            pitch,
            row: end_x - left,
            rows: end_y - top,
            end,
        })
    }

    pub(super) unsafe fn snapshot(&self, base: *const u8) -> Hr<Vec<u8>> {
        check(base, self.end, false)?;
        let mut data = storage(self.row * self.rows)?;
        for (y, row) in data.chunks_exact_mut(self.row).enumerate() {
            std::ptr::copy_nonoverlapping(
                base.add(self.offset + y * self.pitch),
                row.as_mut_ptr(),
                self.row,
            );
        }
        Ok(data)
    }

    pub(super) unsafe fn write(&self, base: *mut u8, data: &[u8]) -> Hr<()> {
        if self.row * self.rows != data.len() {
            return Err(D3DERR_INVALIDCALL);
        }
        check(base, self.end, true)?;
        for (y, row) in data.chunks_exact(self.row).enumerate() {
            std::ptr::copy_nonoverlapping(
                row.as_ptr(),
                base.add(self.offset + y * self.pitch),
                self.row,
            );
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Surface {
    object: *mut c_void,
    desc: D3DSURFACE_DESC,
    rect: Region,
    layout: Layout,
}

impl Surface {
    unsafe fn describe(object: *mut c_void, rect: Option<RECT>) -> Hr<Self> {
        let get = checked_method(object, 12)?;
        let mut desc = D3DSURFACE_DESC::default();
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
        let rect = Region::new(rect, desc.width, desc.height)?;
        let layout = Layout::get(desc.format)?;
        Ok(Self {
            object,
            desc,
            rect,
            layout,
        })
    }

    unsafe fn locked<T>(self, write: bool, action: impl FnOnce(*mut u8, Span) -> Hr<T>) -> Hr<T> {
        // Check the paired method first. Never retain borrowed guest memory
        // over a callback. Locking the entire surface makes the offset known
        // for packed and compressed formats as well as ordinary texels.
        let lock = checked_method(self.object, 13)?;
        let unlock = checked_method(self.object, 14)?;
        let mut mapped = D3DLOCKED_RECT {
            pitch: 0,
            bits: null_mut(),
        };
        let flags = if write { 0 } else { 0x10 }; // D3DLOCK_READONLY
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
            let pitch = usize::try_from(mapped.pitch).map_err(|_| D3DERR_INVALIDCALL)?;
            if pitch < self.layout.row(self.desc.width as usize) {
                return Err(D3DERR_INVALIDCALL);
            }
            let span = Span::new(self.layout, self.rect, pitch, MAX_LOCKED_BYTES)?;
            action(mapped.bits.cast(), span)
        })();
        let hr = crate::call_guest8(unlock, self.object as u64, 0, 0, 0, 0, 0, 0, 0) as HRESULT;
        if hr < 0 {
            Err(hr)
        } else {
            result
        }
    }
}

// Save and SH projection use the same validated read-only lock as
// surface-to-surface transfers. The snapshot outlives the lock.
pub(super) unsafe fn read_surface(object: *mut c_void, rect: *const RECT) -> Hr<Pixels> {
    read_surface_checked(object, rect, |_| Ok(()))
}

pub(super) unsafe fn read_surface_checked(
    object: *mut c_void,
    rect: *const RECT,
    validate: impl FnOnce(Format) -> Hr<()>,
) -> Hr<Pixels> {
    let src = Surface::describe(object, read_rect(rect)?)?;
    validate(src.layout.format)?;
    if src.desc.multi_sample_type != 0 {
        log::warn!(
            "D3DX surface read requires a resolve for multisample type {} and D3DFORMAT {:#x}",
            src.desc.multi_sample_type,
            src.desc.format
        );
        return Err(E_NOTIMPL);
    }
    if src.rect.empty() {
        return Ok(Pixels {
            layout: src.layout,
            rect: src.rect,
            pitch: src.layout.row(src.rect.width),
            data: Vec::new(),
        });
    }
    src.locked(false, |p, s| Pixels::read(src.layout, src.rect, p, s))
}

pub(super) struct Pixels {
    pub(super) layout: Layout,
    pub(super) rect: Region,
    pub(super) data: Vec<u8>,
    pub(super) pitch: usize,
}

impl Pixels {
    pub(super) unsafe fn read(
        layout: Layout,
        rect: Region,
        base: *const u8,
        span: Span,
    ) -> Hr<Self> {
        Ok(Self {
            layout,
            rect,
            pitch: span.row,
            data: span.snapshot(base)?,
        })
    }

    fn at(&self, x: usize, y: usize) -> &[u8] {
        let offset = self.pitch * y + x * self.layout.unit;
        &self.data[offset..offset + self.layout.unit]
    }
}

// A D3D9 pair consists of two little-endian 16-bit words. The packed
// RGB variants share R and B, with one independent green per pixel.
// For YUY2 and UYVY use full-range BT.601 as in Wine's D3D9 surface
// tests. A D3DFORMAT by itself does not specify video range metadata.
const RGBG: u32 = u32::from_le_bytes(*b"RGBG");
const GRGB: u32 = u32::from_le_bytes(*b"GRGB");
const YUY2: u32 = u32::from_le_bytes(*b"YUY2");
const UYVY: u32 = u32::from_le_bytes(*b"UYVY");

pub(super) fn paired_pixel(code: u32, pair: &[u8], side: usize) -> Rgba {
    let index = side * 2;
    let rgb = match code {
        RGBG => [pair[1], pair[index], pair[3]].map(f32::from),
        GRGB => [pair[0], pair[1 + index], pair[2]].map(f32::from),
        YUY2 | UYVY => {
            let first = usize::from(code == UYVY);
            let y = f32::from(pair[first + index]);
            let u = f32::from(pair[1 - first]) - 128.;
            let v = f32::from(pair[3 - first]) - 128.;
            [
                y + 1.402 * v,
                y - 0.344136 * u - 0.714136 * v,
                y + 1.772 * u,
            ]
        }
        _ => unreachable!("layout checked paired format"),
    };
    let [r, g, b] = rgb.map(|v| v.clamp(0., 255.) / 255.);
    [r, g, b, 1.]
}

// D3D9's packed formats store only one R/B or U/V value for every two
// pixels. Box-filter those channels across each pair and keep the two
// independent G or Y values. At a partial edge, retain the neighbor's
// independent byte and use the old shared value for its contribution.
pub(super) fn encode_pairs(
    layout: Layout,
    rect: Region,
    extent: [usize; 2],
    rgba: &[u8],
    prior: Option<&[u8]>,
) -> Hr<Vec<u8>> {
    let code = layout.format.code;
    if !matches!(code, RGBG | GRGB | YUY2 | UYVY)
        || rect.empty()
        || rect.x.checked_add(rect.width).is_none_or(|n| n > extent[0])
        || rect
            .y
            .checked_add(rect.height)
            .is_none_or(|n| n > extent[1])
        || rect
            .width
            .checked_mul(rect.height)
            .and_then(|n| n.checked_mul(4))
            != Some(rgba.len())
    {
        return Err(D3DERR_INVALIDCALL);
    }
    let left = rect.x % 2;
    let right = left + rect.width;
    let pitch = layout.row(right);
    let len = pitch
        .checked_mul(rect.height)
        .filter(|&n| n <= MAX_BYTES)
        .ok_or(E_OUTOFMEMORY)?;
    let needs_prior = left != 0 || (!right.is_multiple_of(2) && rect.x + rect.width < extent[0]);
    if needs_prior && prior.is_none_or(|b| b.len() != len) {
        return Err(D3DERR_INVALIDCALL);
    }
    let yuv = matches!(code, YUY2 | UYVY);
    let swap = matches!(code, GRGB | UYVY);
    let mut packed = storage(len)?;
    for (i, pair) in packed.chunks_exact_mut(4).enumerate() {
        let y = i * 4 / pitch;
        let start = i * 4 % pitch / 2;
        let pixel = |side: usize| {
            let x = start + side;
            if x < left || (x >= right && rect.x + rect.width < extent[0]) {
                let old = &prior.expect("validated prior for cropped pair")[i * 4..i * 4 + 4];
                let first = usize::from(swap);
                return [old[first + side * 2], old[1 - first], old[3 - first]].map(f32::from);
            }
            // Repeat the last texel for an odd-width level.
            let offset = (y * rect.width + (x - left).min(rect.width - 1)) * 4;
            let r = f32::from(rgba[offset]);
            let g = f32::from(rgba[offset + 1]);
            let b = f32::from(rgba[offset + 2]);
            if yuv {
                let luma = 0.299 * r + 0.587 * g + 0.114 * b;
                [luma, 128. + (b - luma) / 1.772, 128. + (r - luma) / 1.402]
            } else {
                [g, r, b]
            }
        };
        let [a, u0, v0] = pixel(0);
        let [b, u1, v1] = pixel(1);
        let [a, b, u, v] =
            [a, b, (u0 + u1) * 0.5, (v0 + v1) * 0.5].map(|n| n.round().clamp(0., 255.) as u8);
        pair.copy_from_slice(&if swap { [u, a, v, b] } else { [a, u, b, v] });
    }
    Ok(packed)
}

fn word(pixel: &[u8]) -> u128 {
    let mut bytes = [0; 16];
    bytes[..pixel.len()].copy_from_slice(pixel);
    u128::from_le_bytes(bytes)
}

fn component(format: Format, i: usize) -> Channel {
    if i == 0 {
        format.alpha
    } else {
        format.rgb
    }
}

fn field(pixel: u128, format: Format, i: usize) -> u32 {
    ((pixel >> format.shifts[i]) as u32) & (u32::MAX >> (32 - format.bits[i]))
}

pub(super) fn decode(format: Format, pixel: &[u8], palette: &[[u8; 4]; 256]) -> Rgba {
    let raw = word(pixel);
    let mut rgba = [1.; 4];
    for i in 0..4 {
        let dst = (i + 3) & 3;
        let channel = component(format, i);
        let bits = format.bits[i];
        if bits == 0 {
            if channel == Channel::Luma {
                rgba[dst] = rgba[0];
            }
            if channel == Channel::Hilo {
                rgba[dst] = (1.0_f32 - rgba[0] * rgba[0] - rgba[1] * rgba[1])
                    .max(0.)
                    .sqrt();
            }
            continue;
        }
        let v = field(raw, format, i);
        rgba[dst] = match channel {
            Channel::Float if bits == 16 => float_16_to_32(v as u16),
            Channel::Float => f32::from_bits(v),
            Channel::Index => palette[v as usize][dst] as f32 / 255.,
            Channel::Snorm | Channel::Hilo => {
                let signed = ((v << (32 - bits)) as i32) >> (32 - bits);
                (signed as f32 / ((1u32 << (bits - 1)) - 1) as f32).max(-1.)
            }
            _ => v as f32 / ((1u32 << bits) - 1) as f32,
        };
    }
    rgba
}

// Wine's integer path discards the low bits on narrowing and replicates
// the high bits on widening. For example 5-bit 0b10000 becomes 0b10000100.
fn repack(src: Format, dst: Format, pixel: &[u8]) -> [u8; 16] {
    let raw = word(pixel);
    let mut out = 0u128;
    for i in 0..4 {
        let mut remaining = dst.bits[i];
        if remaining == 0 {
            continue;
        }
        let bits = src.bits[i];
        let value = if bits == 0 {
            u32::MAX
        } else {
            field(raw, src, i)
        };
        let count = if bits == 0 { 32 } else { bits };
        let mut packed = 0u32;
        while remaining != 0 {
            let n = remaining.min(count);
            packed = (packed << n) | (value >> (count - n));
            remaining -= n;
        }
        out |= u128::from(packed) << dst.shifts[i];
    }
    out.to_le_bytes()
}

fn remap(value: f32, src: Channel, dst: Channel) -> f32 {
    match (src, dst) {
        (Channel::Snorm | Channel::Hilo, Channel::Unorm | Channel::Luma) => (value + 1.) * 0.5,
        (Channel::Unorm | Channel::Luma | Channel::Index, Channel::Snorm) => value * 2. - 1.,
        _ => value,
    }
}

// Quantize the ARGB key in the source channel precision. Unused channels
// do not participate, e.g. X8R8G8B8 has no alpha to compare.
struct Key([(u8, u8); 4]);

impl Key {
    fn new(format: Format, key: u32) -> Option<Self> {
        if key == 0 {
            return None;
        }
        let mut ranges = [(0, 255); 4];
        for (i, value) in key.to_be_bytes().into_iter().enumerate() {
            let kind = component(format, i);
            let bits = if kind == Channel::Luma {
                format.bits[1]
            } else {
                format.bits[i]
            };
            if bits == 0 {
                continue;
            }
            let signed = kind == Channel::Snorm;
            ranges[(i + 3) & 3] = if bits > 8 || (bits == 8 && !signed) {
                (value, value)
            } else {
                let count = ((1u32 << bits) - 1 - u32::from(signed)) as f32;
                let value = value as f32 / 255.;
                let q = if signed {
                    ((value - 0.5) * count).round_ties_even() / count + 0.5
                } else {
                    (value * count).round_ties_even() / count
                };
                let slop = (255. - count) / (2. * count);
                (
                    (q * 255. - slop).round_ties_even() as u8,
                    (q * 255. + slop).round_ties_even() as u8,
                )
            };
        }
        Some(Self(ranges))
    }

    fn matches(&self, format: Format, rgba: Rgba) -> bool {
        rgba.into_iter().enumerate().all(|(i, v)| {
            let (min, max) = self.0[i];
            let c = remap(v, component(format, (i + 1) & 3), Channel::Unorm);
            let byte = (c.clamp(0., 1.) * 255. + 0.5) as u8;
            (min..=max).contains(&byte)
        })
    }
}

pub(super) struct Transfer<'a> {
    src: &'a Pixels,
    input: Format,
    output: Format,
    palette: [[u8; 4]; 256],
    flags: u32,
    key: Option<Key>,
    exact_pixel: bool,
    integer_pixel: bool,
}

impl<'a> Transfer<'a> {
    pub(super) fn new(
        src: &'a Pixels,
        output: Format,
        palette: [[u8; 4]; 256],
        flags: u32,
        key: u32,
    ) -> Hr<Self> {
        if Format::color_layout(output.code).is_none() || flags & DIFFUSION != 0 {
            return Err(E_NOTIMPL);
        }
        let input = if src.layout.block_w == 2 {
            Layout::get(D3DFMT_R8G8B8)?.format
        } else if src.layout.block_w == 4 {
            let mut format = Layout::get(D3DFMT_A8B8G8R8)?.format;
            // Color keys on DXT source data use 565 precision even
            // when comparing a color after undoing premultiplication.
            format.bits = [8, 5, 6, 5];
            format
        } else {
            src.layout.format
        };
        let unorm = |f: Format| {
            f.bytes <= 4
                && matches!(f.rgb, Channel::Unorm | Channel::Empty)
                && matches!(f.alpha, Channel::Unorm | Channel::Empty)
        };
        let raw = src.layout.block_w == 1 && flags & SRGB == 0;
        Ok(Self {
            src,
            input,
            output,
            palette,
            exact_pixel: raw && input.code == output.code && key == 0,
            integer_pixel: raw && key == 0 && flags & DITHER == 0 && unorm(input) && unorm(output),
            flags,
            key: Key::new(input, key),
        })
    }

    pub(super) fn sample(&self, x: usize, y: usize) -> Rgba {
        let mut color = if self.src.layout.block_w == 2 {
            let x = x + self.src.rect.x % 2;
            paired_pixel(self.src.layout.format.code, self.src.at(x / 2, y), x % 2)
        } else if self.src.layout.block_w == 4 {
            let x = x + self.src.rect.x % 4;
            let y = y + self.src.rect.y % 4;
            dxt_pixel(
                self.src.layout.format.code,
                self.src.at(x / 4, y / 4),
                y % 4 * 4 + x % 4,
            )
        } else {
            decode(self.input, self.src.at(x, y), &self.palette)
        };
        if self.flags & SRGB_IN != 0 {
            for v in &mut color[..3] {
                *v = v.powf(2.2);
            }
        }
        if self
            .key
            .as_ref()
            .is_some_and(|key| key.matches(self.input, color))
        {
            return [0.; 4];
        }
        color
    }

    pub(super) fn encode(&self, mut color: Rgba, x: usize, y: usize) -> [u8; 16] {
        if self.flags & SRGB_OUT != 0 {
            for v in &mut color[..3] {
                *v = v.powf(1. / 2.2);
            }
        }
        // 4x4 ordered dither, less than half of one destination quantum.
        const BAYER: [u8; 16] = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
        let dither = (7.5 - BAYER[(y % 4) * 4 + x % 4] as f32) / 16.;
        for (i, c) in color.iter_mut().enumerate() {
            let index = (i + 1) & 3;
            let dst = component(self.output, index);
            *c = remap(*c, component(self.input, index), dst);
            if self.flags & DITHER != 0 && matches!(dst, Channel::Unorm | Channel::Luma) {
                let bits = self.output.bits[if dst == Channel::Luma { 1 } else { index }];
                if bits != 0 {
                    *c += dither / ((1u32 << bits) - 1) as f32;
                }
            }
        }
        encode(self.output, color)
    }
}

#[derive(Clone, Copy)]
pub(in crate::misc) struct Axis {
    pub(in crate::misc) src: usize,
    pub(in crate::misc) dst: usize,
    pub(in crate::misc) mirror: bool,
    pub(in crate::misc) mode: u32,
}

impl Axis {
    // D3DX uses a truncated fixed-point step. 4 -> 12 therefore starts
    // with four copies of source texel 0, as in Wine's 4x4 fixture.
    pub(in crate::misc) fn point(self, i: usize) -> usize {
        if self.mode == NONE || self.src == self.dst {
            i
        } else {
            ((((self.src as u64) << 32) / self.dst as u64 * i as u64) >> 32) as usize
        }
    }

    fn edge(self, k: isize) -> usize {
        let n = self.src as isize;
        if self.mirror {
            let index = k.rem_euclid(n * 2);
            index.min(2 * n - 1 - index) as usize
        } else {
            k.rem_euclid(n) as usize
        }
    }

    pub(in crate::misc) fn taps(self, i: usize, mut visit: impl FnMut(usize, f32)) {
        if self.src == 1 || self.src == self.dst {
            visit(i.min(self.src - 1), 1.);
            return;
        }
        let step = self.src as f64 / self.dst as f64;
        if self.mode == LINEAR {
            let center = (i as f64 + 0.5) * step - 0.5;
            let left = center.floor() as isize;
            let t = (center - left as f64) as f32;
            visit(self.edge(left), 1. - t);
            if t > 0. {
                visit(self.edge(left + 1), t);
            }
            return;
        }
        // Triangle reconstruction integrates each source tent over the
        // destination pixel footprint. Its antiderivative has support
        // transitions at -1, 0 and 1 relative to each source center.
        fn integral(t: f64) -> f64 {
            let t = t.clamp(-1., 1.);
            if t < 0. {
                (1. + t) * (1. + t) * 0.5
            } else {
                1. - (1. - t) * (1. - t) * 0.5
            }
        }
        let lo = i as f64 * step - 0.5;
        let hi = (i + 1) as f64 * step - 0.5;
        for k in lo.floor() as isize..=hi.ceil() as isize {
            let w = (integral(hi - k as f64) - integral(lo - k as f64)) / step;
            if w > 0. {
                visit(self.edge(k), w as f32);
            }
        }
    }
}

impl Transfer<'_> {
    pub(super) fn point_pixel(&self, sx: usize, sy: usize, x: usize, y: usize) -> [u8; 16] {
        if self.exact_pixel {
            let mut pixel = [0; 16];
            pixel[..self.output.bytes].copy_from_slice(self.src.at(sx, sy));
            return pixel;
        }
        if self.integer_pixel {
            let pixel = self.src.at(sx, sy);
            return repack(self.input, self.output, pixel);
        }
        self.encode(self.sample(sx, sy), x, y)
    }

    pub(super) fn convert(&self, dst: Region) -> Hr<Vec<u8>> {
        let width = self.src.rect.width;
        let height = self.src.rect.height;
        let mut mode = self.flags & 7;
        if dst.width == width && dst.height == height {
            mode = NONE;
        } else if mode == BOX {
            // At half resolution bilinear centers are exactly the box
            // averages. D3DX substitutes triangle for other ratios.
            mode = if dst.width == (width / 2).max(1) && dst.height == (height / 2).max(1) {
                LINEAR
            } else {
                TRIANGLE
            };
        }
        let mut axes = [
            Axis {
                src: width,
                dst: dst.width,
                mirror: self.flags & MIRROR_U != 0,
                mode,
            },
            Axis {
                src: height,
                dst: dst.height,
                mirror: self.flags & MIRROR_V != 0,
                mode,
            },
        ];
        let bytes = self.output.bytes;
        let mut data = storage(
            dst.width
                .checked_mul(dst.height)
                .and_then(|n| n.checked_mul(bytes))
                .ok_or(E_OUTOFMEMORY)?,
        )?;
        if mode <= POINT {
            for y in 0..dst.height {
                let sy = axes[1].point(y);
                if sy >= height {
                    break;
                }
                for x in 0..dst.width {
                    let sx = axes[0].point(x);
                    // FILTER_NONE leaves any uncovered part transparent black.
                    if sx >= width {
                        break;
                    }
                    let at = (y * dst.width + x) * bytes;
                    data[at..at + bytes].copy_from_slice(&self.point_pixel(sx, sy, x, y)[..bytes]);
                }
            }
            return Ok(data);
        }

        // Filter the more heavily downsampled axis first. Cache the three
        // rows a magnified triangle can touch so a transposed strip needs
        // linear work even if the same row contributes to every output.
        let flip = width * dst.height < height * dst.width;
        if flip {
            axes.swap(0, 1);
        }
        let [inner, outer] = axes;
        let xy = |u, v| if flip { (v, u) } else { (u, v) };
        let mut lines = Vec::new();
        if inner.dst > MAX_BYTES / 4 / size_of::<[f64; 4]>() {
            return Err(E_OUTOFMEMORY);
        }
        lines
            .try_reserve_exact(inner.dst * 4)
            .map_err(|_| E_OUTOFMEMORY)?;
        lines.resize(inner.dst * 4, [0_f64; 4]);
        let (line, cache) = lines.split_at_mut(inner.dst);
        let mut rows = [usize::MAX; 3];
        let mut next = 0;
        for v in 0..outer.dst {
            line.fill([0.; 4]);
            outer.taps(v, |j, wj| {
                let slot = rows.iter().position(|&r| r == j).unwrap_or_else(|| {
                    let slot = next;
                    next = (slot + 1) % rows.len();
                    rows[slot] = j;
                    for u in 0..inner.dst {
                        let mut sum = [0_f64; 4];
                        inner.taps(u, |i, wi| {
                            let (x, y) = xy(i, j);
                            let color = self.sample(x, y);
                            for k in 0..4 {
                                sum[k] += f64::from(color[k]) * f64::from(wi);
                            }
                        });
                        cache[slot * inner.dst + u] = sum;
                    }
                    slot
                });
                for (sum, c) in line.iter_mut().zip(&cache[slot * inner.dst..]) {
                    for k in 0..4 {
                        sum[k] += c[k] * f64::from(wj);
                    }
                }
            });
            for (u, &color) in line.iter().enumerate() {
                let (x, y) = xy(u, v);
                let start = (y * dst.width + x) * bytes;
                let pixel = self.encode(color.map(|v| v as f32), x, y);
                data[start..start + bytes].copy_from_slice(&pixel[..bytes]);
            }
        }
        Ok(data)
    }
}

unsafe fn load(
    dst: Surface,
    dst_palette: Palette,
    src: Pixels,
    src_palette: Palette,
    mut flags: u32,
    key: u32,
) -> Hr<()> {
    let input = src.layout.format;
    let output = dst.layout.format;
    Span::new(
        dst.layout,
        dst.rect,
        dst.layout.row(dst.desc.width as usize),
        MAX_LOCKED_BYTES,
    )?;
    let same_size = dst.rect.width == src.rect.width && dst.rect.height == src.rect.height;
    if same_size && flags & SRGB == SRGB {
        flags &= !SRGB;
    }
    let extent = [dst.desc.width as usize, dst.desc.height as usize];
    let whole = super::volume_load::whole_blocks(dst.layout, dst.rect, extent);
    let direct = output.code == input.code
        && same_size
        && key == 0
        && flags & SRGB == 0
        && (input.rgb != Channel::Index || src_palette == dst_palette)
        && src.layout.aligned(src.rect)
        && whole;
    if direct {
        return dst.locked(true, |ptr, span| span.write(ptr, &src.data));
    }
    let mut palette = [[0; 4]; 256];
    if input.rgb == Channel::Index {
        check(src_palette, size_of_val(&palette), false)?;
        palette = src_palette.cast::<[[u8; 4]; 256]>().read_unaligned();
    }
    let target = if dst.layout.block_w != 1 {
        Layout::get(D3DFMT_A8B8G8R8)?.format
    } else {
        output
    };
    let transfer = Transfer::new(&src, target, palette, flags, key).inspect_err(|&hr| {
        if hr == E_NOTIMPL {
            log::warn!(
                "D3DXLoadSurface cannot convert {:#x} to {:#x} with filter {flags:#x}",
                input.code,
                output.code
            );
        }
    })?;
    let bytes = transfer.convert(dst.rect)?;
    if dst.layout.block_w == 1 {
        return dst.locked(true, |ptr, span| span.write(ptr, &bytes));
    }
    let encode = if dst.layout.block_w == 4 {
        super::volume_load::encode_box
    } else {
        encode_pairs
    };
    if whole {
        let blocks = encode(dst.layout, dst.rect, extent, &bytes, None)?;
        return dst.locked(true, |ptr, span| span.write(ptr, &blocks));
    }
    // Avoid a second callback between reading the boundary blocks and
    // writing the newly encoded data. Preserve untouched pitch padding.
    dst.locked(true, |ptr, span| {
        let prior = span.snapshot(ptr)?;
        let blocks = encode(dst.layout, dst.rect, extent, &bytes, Some(&prior))?;
        span.write(ptr, &blocks)
    })
}

// Arguments 9 and 10 are DWORDs in separate Win64 stack slots. Preserve
// both 8-byte slots through Darwin ARM64, then discard the caller's high bits.
pub unsafe extern "win64" fn D3DXLoadSurfaceFromMemory(
    dst: *mut c_void,
    dst_palette: Palette,
    dst_rect: *const RECT,
    memory: *const c_void,
    format: u32,
    pitch: u32,
    src_palette: Palette,
    src_rect: *const RECT,
    filter: usize,
    key: usize,
) -> HRESULT {
    run(|| {
        if dst.is_null() || memory.is_null() || src_rect.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        let filter = validate_filter(filter as u32)?;
        let rect = read_rect(src_rect)?.ok_or(D3DERR_INVALIDCALL)?;
        if format == D3DFMT_UNKNOWN || rect.left >= rect.right || rect.top >= rect.bottom {
            return Err(E_FAIL);
        }
        let src = Region::new(Some(rect), i32::MAX as u32, i32::MAX as u32)?;
        let layout = Layout::get(format)?;
        let dst = Surface::describe(dst, read_rect(dst_rect)?)?;
        // Wine tests explicitly verify that a multisampled target stays
        // unchanged and the call succeeds on this entry point.
        if dst.rect.empty() || dst.desc.multi_sample_type != 0 {
            return Ok(());
        }
        let span = Span::new(layout, src, pitch as usize, MAX_BYTES)?;
        let pixels = Pixels::read(layout, src, memory.cast(), span)?;
        load(dst, dst_palette, pixels, src_palette, filter, key as u32)
    })
}

pub unsafe extern "win64" fn D3DXLoadSurfaceFromSurface(
    dst: *mut c_void,
    dst_palette: Palette,
    dst_rect: *const RECT,
    src: *mut c_void,
    src_palette: Palette,
    src_rect: *const RECT,
    filter: u32,
    key: u32,
) -> HRESULT {
    load_surface_pair(
        dst,
        dst_palette,
        dst_rect,
        src,
        src_palette,
        src_rect,
        filter,
        key,
        None,
    )
}

// D3DXFilterTexture must validate both mip descriptors before either
// level is locked. Use the same GetDesc results to validate and transfer.
pub(super) unsafe fn load_surface_pair(
    dst: *mut c_void,
    dst_palette: Palette,
    dst_rect: *const RECT,
    src: *mut c_void,
    src_palette: Palette,
    src_rect: *const RECT,
    filter: u32,
    key: u32,
    expected: Option<([u32; 2], u32)>,
) -> HRESULT {
    run(|| {
        if dst.is_null() || src.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        let filter = validate_filter(filter)?;
        let dst_rect = read_rect(dst_rect)?;
        let src = Surface::describe(src, read_rect(src_rect)?)?;
        if let Some((dims, format)) = expected {
            if [src.desc.width, src.desc.height] != dims || src.desc.format != format {
                return Err(D3DERR_INVALIDCALL);
            }
        }
        let empty = if filter == NONE { Ok(()) } else { Err(E_FAIL) };
        if src.rect.empty() {
            return empty;
        }
        let dst = Surface::describe(dst, dst_rect)?;
        if let Some((dims, format)) = expected {
            if [dst.desc.width, dst.desc.height] != dims.map(|d| (d / 2).max(1))
                || dst.desc.format != format
            {
                return Err(D3DERR_INVALIDCALL);
            }
        }
        if dst.rect.empty() {
            return empty;
        }
        if src.desc.multi_sample_type != 0 || dst.desc.multi_sample_type != 0 {
            // A surface-to-surface MSAA transfer requires StretchRect.
            // A memory upload's unchanged-target success does not apply.
            log::warn!("D3DXLoadSurfaceFromSurface requires device transfer for multisample types {} to {}",src.desc.multi_sample_type,dst.desc.multi_sample_type);
            return Err(D3DXERR_INVALIDDATA);
        }
        let pixels = src
            .locked(false, |p, s| Pixels::read(src.layout, src.rect, p, s))
            .map_err(|_| D3DXERR_INVALIDDATA)?;
        load(dst, dst_palette, pixels, src_palette, filter, key)
    })
}

pub(super) struct FileImage {
    pub(super) info: D3DXIMAGE_INFO,
    pub(super) format: u32,
    pub(super) pitch: usize,
    pub(super) slice_pitch: usize,
    pub(super) bytes: Vec<u8>,
}

fn header_word(data: &[u8], at: usize) -> Hr<u32> {
    let bytes = data.get(at..at + 4).ok_or(D3DXERR_INVALIDDATA)?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

// The CPU encoder and the decoder share the same mask convention.
// Called only for non-indexed 8-, 16-, 24- and 32-bit packed texels.
pub(super) fn color_masks(f: Format) -> [u32; 4] {
    [1, 2, 3, 0].map(|i| ((1u32 << f.bits[i]) - 1) << f.shifts[i])
}

pub(super) fn dds_format(f: Format) -> [u32; 8] {
    if blocks(f.code).0 > 1 || matches!(f.code, 36 | 110..=117) {
        // D3D9 also uses the numeric D3DFORMAT as a FourCC for 64-bit,
        // floating point and CxV8U8 formats.
        return [32, 4, f.code, 0, 0, 0, 0, 0];
    }
    let [mut r, g, mut b, a] = color_masks(f);
    let flags = match f.code {
        28 => 0x2, // ALPHA_ONLY
        D3DFMT_A8P8 => return [32, 0x21, 0, 16, 0, 0, 0, 0xff00],
        D3DFMT_P8 => return [32, 0x20, 0, 8, 0, 0, 0, 0],
        50 | 81 => 0x20000, // LUMINANCE
        51 | 52 => 0x20001,
        60 | 63 | 64 => 0x80000, // BUMPDUDV, including Q8W8V8U8
        62 => return [32, 0x40000, 0, 32, r, g, a, 0], // BUMPLUMINANCE
        67 => 0x80001,
        _ => 0x40 | u32::from(a != 0),
    };
    // The legacy D3DX9 writer reverses R and B in its 10:10:10:2
    // masks. The stored texels themselves are unchanged.
    if matches!(f.code, 31 | 35 | 67) {
        std::mem::swap(&mut r, &mut b);
    }
    [32, flags, 0, f.bytes as u32 * 8, r, g, b, a]
}

// The D3DX9 reader and writer agree on the packed legacy masks, including
// reversed 10:10:10:2 channel names. D3DX10+ interprets some of those same
// headers differently and has a separate DXGI path in image.rs.
pub(super) fn legacy_dds_format(flags: u32, fourcc: u32, bits: u32, masks: [u32; 4]) -> Hr<u32> {
    let [r, g, b, a] = masks;
    for &format in super::requirements::FORMATS {
        let [_, desc_flags, desc_fourcc, width, red, green, blue, alpha] = dds_format(format);
        // Wine's dds_pixel_format_compare tests only the masks relevant
        // to the declared flags. FourCC overrides the legacy mask flags.
        if flags & 4 != 0 {
            if desc_flags == 4 && desc_fourcc == fourcc {
                return Ok(format.code);
            }
            continue;
        }
        if flags != desc_flags || (bits != width && !(bits == 8 && format.code == D3DFMT_A8L8)) {
            continue;
        }
        if flags & 1 != 0 && a != alpha {
            continue;
        }
        let matches = match flags & !1 {
            2 => a == alpha,
            0x20 => true,
            0x40 | 0x40000 => [r, g, b] == [red, green, blue],
            0x20000 => r == red,
            0x80000 => masks == [red, green, blue, alpha],
            _ => false,
        };
        if matches {
            return Ok(format.code);
        }
    }
    Err(D3DXERR_INVALIDDATA)
}

type FileColors = Vec<[u8; 4]>;

pub(super) fn raster(
    info: D3DXIMAGE_INFO,
    format: u32,
    pitch: usize,
    bytes: Vec<u8>,
) -> Hr<FileImage> {
    let layout = Layout::get(format)?;
    if pitch < layout.row(info.Width as usize)
        || pitch.checked_mul(info.Height as usize) != Some(bytes.len())
        || bytes.len() > MAX_BYTES
    {
        return Err(D3DXERR_INVALIDDATA);
    }
    Ok(FileImage {
        info,
        format,
        pitch,
        slice_pitch: bytes.len(),
        bytes,
    })
}

fn unpack_indices(
    info: D3DXIMAGE_INFO,
    pixels: &[u8],
    stride: usize,
    bits: usize,
    colors: &[[u8; 4]],
) -> Hr<FileImage> {
    let width = info.Width as usize;
    let height = info.Height as usize;
    if !matches!(bits, 1 | 2 | 4 | 8)
        || colors.is_empty()
        || colors.len() > 1 << bits
        || stride < (width * bits).div_ceil(8)
        || stride.checked_mul(height) != Some(pixels.len())
    {
        return Err(D3DXERR_INVALIDDATA);
    }
    let mut bytes = storage(width * height * 4)?;
    for (src, dst) in pixels
        .chunks_exact(stride)
        .zip(bytes.chunks_exact_mut(width * 4))
    {
        for (x, pixel) in dst.chunks_exact_mut(4).enumerate() {
            let bit = x * bits;
            let index = (src[bit / 8] >> (8 - bits - bit % 8)) as usize & ((1 << bits) - 1);
            pixel.copy_from_slice(colors.get(index).ok_or(D3DXERR_INVALIDDATA)?);
        }
    }
    raster(info, D3DFMT_A8B8G8R8, width * 4, bytes)
}

// WIC's BMP path accepts incomplete RLE streams. D3DX must not publish
// a partially decoded image when a literal run or a delta is truncated.
fn check_rle(mut bytes: &[u8], width: usize, height: usize, bits: usize) -> Hr<()> {
    let (mut x, mut y) = (0, 0);
    loop {
        let [count, value, rest @ ..] = bytes else {
            return Err(D3DXERR_INVALIDDATA);
        };
        bytes = rest;
        match (*count, *value) {
            (0, 1) => return Ok(()),
            _ if y >= height => return Err(D3DXERR_INVALIDDATA),
            (0, 0) => {
                x = 0;
                y += 1;
            }
            (0, 2) => {
                let [dx, dy, rest @ ..] = bytes else {
                    return Err(D3DXERR_INVALIDDATA);
                };
                x += *dx as usize;
                y += *dy as usize;
                if y >= height {
                    return Err(D3DXERR_INVALIDDATA);
                }
                bytes = rest;
            }
            (0, n) => {
                x += n as usize;
                let len = (n as usize * bits).div_ceil(16) * 2;
                bytes = bytes.get(len..).ok_or(D3DXERR_INVALIDDATA)?;
            }
            (n, _) => x += n as usize,
        }
        if x > width {
            return Err(D3DXERR_INVALIDDATA);
        }
    }
}

// D3DX10 also needs the decoded pixels of indexed BMP/DIB input. Keep
// all palette bounds, compressed-run validation and row order here.
pub(in crate::misc) fn indexed_bitmap_pixels(
    data: &[u8],
    info: D3DXIMAGE_INFO,
) -> Result<Vec<u8>, HRESULT> {
    if data.len() > MAX_BYTES || !matches!(info.ImageFileFormat, D3DXIFF_BMP | D3DXIFF_DIB) {
        return Err(D3DXERR_INVALIDDATA);
    }
    let parsed = parse_image_info(data)?.to_d3dx9()?;
    if (parsed.ImageFileFormat, parsed.Width, parsed.Height)
        != (info.ImageFileFormat, info.Width, info.Height)
        || parsed.Width as usize * parsed.Height as usize * 4 > MAX_BYTES
    {
        return Err(D3DXERR_INVALIDDATA);
    }
    let start = if parsed.ImageFileFormat == D3DXIFF_BMP {
        14
    } else {
        0
    };
    let offset = if header_word(data, start)? == 12 {
        8
    } else {
        12
    };
    if !matches!(header_word(data, start + offset)? >> 16, 1 | 4 | 8) {
        return Err(D3DXERR_INVALIDDATA);
    }
    Ok(decode_bitmap(data, parsed)?.0.bytes)
}

fn decode_bitmap(data: &[u8], mut info: D3DXIMAGE_INFO) -> Hr<(FileImage, FileColors)> {
    let start = if info.ImageFileFormat == D3DXIFF_BMP {
        14
    } else {
        0
    };
    let size = header_word(data, start)? as usize;
    if !matches!(size, 12 | 40 | 52 | 56 | 108 | 124) || start + size > data.len() {
        return Err(D3DXERR_INVALIDDATA);
    }
    let core = size == 12;
    let fields = header_word(data, start + if core { 8 } else { 12 })?;
    let bits = (fields >> 16) as usize;
    if fields as u16 != 1 {
        return Err(D3DXERR_INVALIDDATA);
    }
    let compression = if core {
        0
    } else {
        header_word(data, start + 16)?
    };
    let used = if core {
        0
    } else {
        header_word(data, start + 32)? as usize
    };
    let top_down = !core && (header_word(data, start + 8)? as i32) < 0;
    let width = info.Width as usize;
    let height = info.Height as usize;
    let mut earliest = start + size;
    if compression == 3 && size == 40 {
        earliest += 12; // three trailing DWORD masks for BITMAPINFOHEADER
    }
    if bits <= 8 {
        let n = if used == 0 { 1 << bits } else { used };
        if n > 1 << bits {
            return Err(D3DXERR_INVALIDDATA);
        }
        earliest += n * if core { 3 } else { 4 };
    } else {
        earliest += used * 4;
    }
    let offset = if start == 0 {
        earliest
    } else {
        header_word(data, 10)? as usize
    };
    if offset < earliest || offset > data.len() {
        return Err(D3DXERR_INVALIDDATA);
    }
    let source = &data[offset..];
    if bits <= 8 {
        match (compression, bits) {
            (0, 1 | 4 | 8) if source.len() >= (width * bits).div_ceil(32) * 4 * height => {}
            (1, 8) | (2, 4) if !top_down => check_rle(source, width, height, bits)?,
            _ => return Err(D3DXERR_INVALIDDATA),
        }
        // The WIC decoder accepts BMP. Prefix a raw DIB with the missing
        // file header and use its validated palette and scan-line layout.
        let mut bmp;
        let encoded = if start == 0 {
            bmp = storage(14 + data.len())?;
            bmp[..2].copy_from_slice(b"BM");
            bmp[2..6].copy_from_slice(&((14 + data.len()) as u32).to_le_bytes());
            bmp[10..14].copy_from_slice(&((14 + offset) as u32).to_le_bytes());
            bmp[14..].copy_from_slice(data);
            &bmp[..]
        } else {
            data
        };
        let frame = wic::decode_bmp(encoded)
            .map_err(|_| D3DXERR_INVALIDDATA)?
            .frames
            .into_iter()
            .next()
            .ok_or(D3DXERR_INVALIDDATA)?;
        if frame.width != info.Width || frame.height != info.Height || frame.bpp as usize != bits {
            return Err(D3DXERR_INVALIDDATA);
        }
        let palette = frame
            .palette
            .into_iter()
            .map(|color| {
                let [b, g, r, a] = color.to_le_bytes();
                [r, g, b, a]
            })
            .collect::<FileColors>();
        let image = unpack_indices(info, &frame.pixels, frame.stride as usize, bits, &palette)?;
        return Ok((image, palette));
    }
    let row = width * bits / 8;
    let pitch = row.next_multiple_of(4);
    let raw = source.get(..pitch * height).ok_or(D3DXERR_INVALIDDATA)?;
    let mut bytes = storage(row * height)?;
    for (y, dst) in bytes.chunks_exact_mut(row).enumerate() {
        let offset = if top_down { y } else { height - 1 - y } * pitch;
        dst.copy_from_slice(&raw[offset..offset + row]);
    }
    info.Format = match (compression, bits) {
        (0, 16) => D3DFMT_X1R5G5B5,
        (0, 24) => D3DFMT_R8G8B8,
        (0, 32) => {
            // In a BI_RGB bitmap all-zero reserved bytes usually indicate
            // XRGB. If one pixel has alpha, retain zeros in the others.
            if bytes.chunks_exact(4).any(|p| p[3] != 0) {
                D3DFMT_A8R8G8B8
            } else {
                D3DFMT_X8R8G8B8
            }
        }
        (3, 16 | 32) => {
            bitmap_mask_format(&data[start..], bits as u16).ok_or(D3DXERR_INVALIDDATA)?
        }
        _ => return Err(D3DXERR_INVALIDDATA),
    };
    Ok((raster(info, info.Format, row, bytes)?, Vec::new()))
}

// Require complete chunks, a single IHDR, and a valid palette/transparency
// table before WIC inflates the image. In particular, do not turn a missing
// tRNS entry into a new palette index.
fn check_png(data: &[u8]) -> Hr<()> {
    let depth = data[24];
    let color = data[25];
    let mut pos = 8;
    let mut palette = 0;
    let mut trns = false;
    let mut pixels = false;
    while pos + 12 <= data.len() {
        let size = header_word(data, pos)?.swap_bytes() as usize;
        let next = pos + 12 + size;
        if next > data.len() {
            return Err(D3DXERR_INVALIDDATA);
        }
        let kind = &data[pos + 4..pos + 8];
        match kind {
            b"IHDR" if pos == 8 && size == 13 => {}
            b"PLTE"
                if !pixels && palette == 0 && size > 0 && size.is_multiple_of(3) && size <= 768 =>
            {
                palette = size / 3;
                if color == 3 && (depth > 8 || palette > 1 << depth) {
                    return Err(D3DXERR_INVALIDDATA);
                }
            }
            b"tRNS" => {
                if trns
                    || pixels
                    || !match color {
                        0 => size == 2,
                        2 => size == 6,
                        3 => size > 0 && size <= palette,
                        _ => false,
                    }
                {
                    return Err(D3DXERR_INVALIDDATA);
                }
                trns = true;
            }
            b"IDAT" if color != 3 || palette != 0 => pixels = true,
            b"IEND" if pixels && size == 0 => return Ok(()),
            _ if !kind[0].is_ascii_lowercase() => return Err(D3DXERR_INVALIDDATA),
            _ => {}
        }
        pos = next;
    }
    Err(D3DXERR_INVALIDDATA)
}

fn decode_png(data: &[u8], mut info: D3DXIMAGE_INFO) -> Hr<(FileImage, FileColors)> {
    check_png(data)?;
    let frame = wic::decode_png(data)
        .map_err(|_| D3DXERR_INVALIDDATA)?
        .frames
        .into_iter()
        .next()
        .ok_or(D3DXERR_INVALIDDATA)?;
    let pitch = frame.stride as usize;
    if frame.width != info.Width
        || frame.height != info.Height
        || pitch.checked_mul(info.Height as usize) != Some(frame.pixels.len())
    {
        return Err(D3DXERR_INVALIDDATA);
    }
    let mut colors = Vec::new();
    let image = match frame.bpp {
        1 | 2 | 4 | 8 => {
            // The WIC path expands a grayscale tRNS into its own palette.
            // Only actual indexed PNGs return PALETTEENTRYs to the caller.
            let mut palette = frame
                .palette
                .into_iter()
                .map(|color| {
                    let [b, g, r, a] = color.to_le_bytes();
                    [r, g, b, a]
                })
                .collect::<FileColors>();
            if palette.is_empty() {
                if data[25] != 0 {
                    return Err(D3DXERR_INVALIDDATA);
                }
                let n = 1usize << frame.bpp;
                palette.extend((0..n).map(|i| {
                    let c = (i * 255 / (n - 1)) as u8;
                    [c, c, c, 255]
                }));
            }
            let image = unpack_indices(info, &frame.pixels, pitch, frame.bpp as usize, &palette)?;
            if data[25] == 3 {
                colors = palette;
            }
            image
        }
        16 if data[25] == 0 => raster(info, D3DFMT_L16, pitch, frame.pixels)?,
        24 if frame.pixel_format == wic::GUID_WICPixelFormat24bppBGR => {
            raster(info, D3DFMT_R8G8B8, pitch, frame.pixels)?
        }
        32 if frame.pixel_format == wic::GUID_WICPixelFormat32bppBGRA => {
            raster(info, D3DFMT_A8R8G8B8, pitch, frame.pixels)?
        }
        48 if data[25] == 2 && pitch == info.Width as usize * 6 => {
            let row = info.Width as usize * 8;
            let mut bytes = storage(row * info.Height as usize)?;
            for (rgb, rgba) in frame.pixels.chunks_exact(6).zip(bytes.chunks_exact_mut(8)) {
                rgba[..6].copy_from_slice(rgb);
                rgba[6..].fill(255);
            }
            info.Format = D3DFMT_A16B16G16R16;
            raster(info, D3DFMT_A16B16G16R16, row, bytes)?
        }
        64 if frame.pixel_format == wic::GUID_WICPixelFormat64bppRGBA => {
            info.Format = D3DFMT_A16B16G16R16;
            raster(info, D3DFMT_A16B16G16R16, pitch, frame.pixels)?
        }
        _ => return Err(D3DXERR_INVALIDDATA),
    };
    Ok((image, colors))
}

// Keep native D3D9 precision and channel masks for true-color TGA.
// The display-oriented RGBA path would lose palette indices and the
// distinction between 15-bit color and 16-bit color plus alpha.
fn decode_tga(data: &[u8], info: D3DXIMAGE_INFO) -> Hr<(FileImage, FileColors)> {
    let width = info.Width as usize;
    let height = info.Height as usize;
    let descriptor = data[17];
    if descriptor & 0xc0 != 0 {
        log::warn!("D3DXLoadSurface requires noninterleaved TGA data, descriptor {descriptor:#x}");
        return Err(D3DXERR_INVALIDDATA);
    }
    let first = u16::from_le_bytes([data[3], data[4]]) as usize;
    let count = u16::from_le_bytes([data[5], data[6]]) as usize;
    let entry = (data[7] as usize).div_ceil(8);
    let start = 18 + data[0] as usize;
    let offset = start + count * entry;
    let mut input = data.get(offset..).ok_or(D3DXERR_INVALIDDATA)?;
    let indexed = info.Format == D3DFMT_P8;
    let mut colors = Vec::new();
    if indexed {
        let code = match data[7] {
            15 => D3DFMT_X1R5G5B5,
            16 => D3DFMT_A1R5G5B5,
            24 => D3DFMT_R8G8B8,
            32 => D3DFMT_A8R8G8B8,
            _ => return Err(D3DXERR_INVALIDDATA),
        };
        let src = Layout::get(code)?.format;
        let dst = Layout::get(D3DFMT_A8B8G8R8)?.format;
        colors.resize(first, [255; 4]);
        for color in data[start..offset].chunks_exact(entry) {
            let [r, g, b, a, ..] = repack(src, dst, color);
            colors.push([r, g, b, a]);
        }
    }
    let unit = Layout::get(info.Format)?.unit;
    let pitch = width * unit;
    let rle = data[2] & 8 != 0;
    let minimum = if rle {
        width.div_ceil(128) * (1 + unit)
    } else {
        pitch
    };
    if minimum * height > input.len() {
        return Err(D3DXERR_INVALIDDATA);
    }
    let mut bytes = storage(pitch * height)?;
    for y in 0..height {
        let dy = if descriptor & 0x20 != 0 {
            y
        } else {
            height - 1 - y
        };
        let row = &mut bytes[dy * pitch..(dy + 1) * pitch];
        let mut x = 0;
        while x < width {
            let (n, repeat) = if rle {
                let (&tag, rest) = input.split_first().ok_or(D3DXERR_INVALIDDATA)?;
                input = rest;
                ((tag & 0x7f) as usize + 1, tag & 0x80 != 0)
            } else {
                (width, false)
            };
            // Wine d3dx_image_tga_rle_decode_row requires every packet
            // to stay inside the declared row, even for raw literals.
            if n > width - x {
                return Err(D3DXERR_INVALIDDATA);
            }
            let length = if repeat { unit } else { unit * n };
            let (src, rest) = input.split_at_checked(length).ok_or(D3DXERR_INVALIDDATA)?;
            input = rest;
            for i in 0..n {
                let from = if repeat { 0 } else { i * unit };
                let dx = if descriptor & 0x10 != 0 {
                    width - 1 - (x + i)
                } else {
                    x + i
                };
                row[dx * unit..(dx + 1) * unit].copy_from_slice(&src[from..from + unit]);
            }
            x += n;
        }
    }
    let image = if indexed {
        // Native D3DX fills unused TGA palette slots with opaque white
        // (test_tga_color_map_half_32bpp_expected in Wine's surface.c).
        colors.resize(256, [255; 4]);
        unpack_indices(info, &bytes, pitch, 8, &colors)?
    } else {
        raster(info, info.Format, pitch, bytes)?
    };
    Ok((image, colors))
}

// A legacy DDS stores one PALETTEENTRY[256] before the first mip. A8P8
// overrides the entry alpha with its per-texel high byte. Expand each
// slice independently so callers can sample without a borrowed palette.
pub(super) fn expand_dds_palette(image: &mut FileImage, colors: &[[u8; 4]]) -> Hr<()> {
    let unit = match image.format {
        D3DFMT_P8 => 1,
        D3DFMT_A8P8 => 2,
        _ => return Err(D3DXERR_INVALIDDATA),
    };
    let width = image.info.Width as usize;
    let height = image.info.Height as usize;
    let depth = image.info.Depth as usize;
    if colors.len() != 256
        || width == 0
        || height == 0
        || depth == 0
        || image.pitch < width * unit
        || image.pitch.checked_mul(height) != Some(image.slice_pitch)
        || image.slice_pitch.checked_mul(depth) != Some(image.bytes.len())
    {
        return Err(D3DXERR_INVALIDDATA);
    }
    let pitch = width * 4;
    let size = height
        .checked_mul(depth)
        .and_then(|rows| rows.checked_mul(pitch))
        .ok_or(D3DXERR_INVALIDDATA)?;
    let mut rgba = storage(size)?;
    for (src, dst) in image
        .bytes
        .chunks_exact(image.pitch)
        .zip(rgba.chunks_exact_mut(pitch))
    {
        for (pixel, color) in src.chunks_exact(unit).zip(dst.chunks_exact_mut(4)) {
            color.copy_from_slice(&colors[pixel[0] as usize]);
            if unit == 2 {
                color[3] = pixel[1];
            }
        }
    }
    image.format = D3DFMT_A8B8G8R8;
    image.pitch = pitch;
    image.slice_pitch = pitch * height;
    image.bytes = rgba;
    Ok(())
}

pub(super) fn decode_file(data: &[u8]) -> Hr<FileImage> {
    decode_file_with_palette(data).map(|(image, _)| image)
}

pub(super) fn decode_file_with_palette(data: &[u8]) -> Hr<(FileImage, FileColors)> {
    if data.len() > MAX_BYTES {
        return Err(D3DXERR_INVALIDDATA);
    }

    let parsed = parse_d3d9_image_info(data)?;
    let info = parsed.to_d3dx9()?;
    if parsed.container == ImageContainer::Dds {
        // D3DX uses the first face and top mip only. Keep the original
        // D3D9 texels here rather than round-tripping through a DXGI
        // conversion, which would lose e.g. X bits and 16-bit luminance.
        let layout = Layout::get(info.Format)?;
        let flags = header_word(data, 8)?;
        let pitch = layout.row(info.Width as usize);
        let pitch = if flags & 8 != 0 && layout.block_w == 1 {
            let reported = header_word(data, 20)? as usize;
            if reported < pitch {
                return Err(D3DXERR_INVALIDDATA);
            }
            reported
        } else {
            pitch
        };
        let slice_pitch = pitch
            .checked_mul((info.Height as usize).div_ceil(layout.block_h))
            .ok_or(D3DXERR_INVALIDDATA)?;
        let size = slice_pitch
            .checked_mul(info.Depth as usize)
            .filter(|&n| n <= MAX_BYTES)
            .ok_or(D3DXERR_INVALIDDATA)?;
        let start = parsed.dds_data_offset;
        let raw = data.get(start..start + size).ok_or(D3DXERR_INVALIDDATA)?;
        let mut bytes = storage(size)?;
        bytes.copy_from_slice(raw);
        let mut image = FileImage {
            info,
            format: info.Format,
            pitch,
            slice_pitch,
            bytes,
        };
        let mut colors = Vec::new();
        if matches!(info.Format, D3DFMT_P8 | D3DFMT_A8P8) {
            let palette = data.get(128..1152).ok_or(D3DXERR_INVALIDDATA)?;
            colors.extend(palette.chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]]));
            expand_dds_palette(&mut image, &colors)?;
        }
        return Ok((image, colors));
    }
    if u64::from(info.Width) * u64::from(info.Height) * 4 > MAX_BYTES as u64 {
        return Err(D3DXERR_INVALIDDATA);
    }
    match parsed.container {
        ImageContainer::Bmp | ImageContainer::Dib => return decode_bitmap(data, info),
        ImageContainer::Png => return decode_png(data, info),
        ImageContainer::Tga => return decode_tga(data, info),
        ImageContainer::Hdr | ImageContainer::Pfm | ImageContainer::Ppm => {
            return Ok((super::radiance::decode(data, info)?, Vec::new()));
        }
        _ => {}
    }
    let decoded = decode_image_to_texture(data, 0, 0, 1, DXGI_FORMAT_R8G8B8A8_UNORM, true)?;
    let sub = decoded
        .subresources
        .into_iter()
        .next()
        .ok_or(D3DXERR_INVALIDDATA)?;
    if decoded.dxgi_format != DXGI_FORMAT_R8G8B8A8_UNORM
        || decoded.width != info.Width
        || decoded.height != info.Height
        || decoded.depth != 1
        || sub.row_pitch != info.Width * 4
        || sub.slice_pitch != info.Width * info.Height * 4
        || sub.data.len() != sub.slice_pitch as usize
    {
        return Err(D3DXERR_INVALIDDATA);
    }
    Ok((
        raster(info, D3DFMT_A8B8G8R8, sub.row_pitch as usize, sub.data)?,
        Vec::new(),
    ))
}

#[derive(Clone, Copy)]
pub(super) enum Name {
    Ansi(*const u8),
    Wide(*const u16),
}

unsafe fn check_string<T: Copy + Default + PartialEq>(ptr: *const T) -> Hr<()> {
    // Check each new guest page and any split WCHAR before traversing it.
    let mut end = 0usize;
    for i in 0..32768 {
        let p = ptr.wrapping_add(i);
        let addr = p as usize;
        if addr.checked_add(size_of::<T>()).is_none_or(|n| n > end) {
            let bytes = (4096 - (addr & 4095)).max(size_of::<T>());
            check(p, bytes, false)?;
            end = addr + bytes;
        }
        if p.read_unaligned() == T::default() {
            return Ok(());
        }
    }
    Err(D3DXERR_INVALIDDATA)
}

fn bounded_file_size(size: i64, max: usize) -> Hr<usize> {
    usize::try_from(size)
        .ok()
        .filter(|&n| (1..=max.min(MAX_BYTES)).contains(&n))
        .ok_or(D3DXERR_INVALIDDATA)
}

impl Name {
    fn address(self) -> usize {
        match self {
            Self::Ansi(p) => p as usize,
            Self::Wide(p) => p as usize,
        }
    }

    pub(super) unsafe fn check(self) -> Hr<()> {
        match self {
            Self::Ansi(p) => check_string(p),
            Self::Wide(p) => check_string(p),
        }
    }

    pub(super) unsafe fn file(self) -> Hr<Vec<u8>> {
        self.file_limited(MAX_BYTES)
    }

    // X-file callers have a smaller allocation budget. Check it before
    // allocating the buffer or reading any guest file data.
    pub(super) unsafe fn file_limited(self, max: usize) -> Hr<Vec<u8>> {
        if self.address() == 0 {
            return Err(D3DERR_INVALIDCALL);
        }
        self.check()?;
        // Use the Win32 virtual filesystem for both spellings. Do not
        // fall back to interpreting a failed Windows path as a host path.
        const READ: u32 = 0x8000_0000;
        const SHARE_READ: u32 = 1;
        const OPEN_EXISTING: u32 = 3;
        let handle = match self {
            Self::Ansi(p) => file::CreateFileA(
                p,
                READ,
                SHARE_READ,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            ),
            Self::Wide(p) => file::CreateFileW(
                p,
                READ,
                SHARE_READ,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            ),
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return Err(D3DXERR_INVALIDDATA);
        }
        let result = (|| {
            let mut size = 0;
            if file::GetFileSizeEx(handle, &mut size) == 0 {
                return Err(D3DXERR_INVALIDDATA);
            }
            let mut bytes = storage(bounded_file_size(size, max)?)?;
            let mut remaining = bytes.as_mut_slice();
            while !remaining.is_empty() {
                let mut n = 0;
                if file::ReadFile(
                    handle,
                    remaining.as_mut_ptr().cast(),
                    remaining.len() as u32,
                    &mut n,
                    null_mut(),
                ) == 0
                    || n == 0
                    || n as usize > remaining.len()
                {
                    return Err(D3DXERR_INVALIDDATA);
                }
                remaining = &mut remaining[n as usize..];
            }
            Ok(bytes)
        })();
        CloseHandle(handle);
        result
    }

    pub(super) unsafe fn resource_types(self, module: *mut c_void, types: &[usize]) -> Hr<Vec<u8>> {
        self.resource_types_limited(module, types, MAX_BYTES)
    }

    pub(super) unsafe fn resource_types_limited(
        self,
        module: *mut c_void,
        types: &[usize],
        max: usize,
    ) -> Hr<Vec<u8>> {
        if self.address() == 0 || max == 0 {
            return Err(D3DXERR_INVALIDDATA);
        }
        let wide = matches!(self, Self::Wide(_));
        types
            .iter()
            .find_map(|&ty| {
                module::resource_bytes(module, ty, self.address(), wide, max.min(MAX_BYTES))
            })
            .ok_or(D3DXERR_INVALIDDATA)
    }
}

unsafe fn image_pixels(image: &FileImage, rect: Option<RECT>) -> Hr<Pixels> {
    let src = Region::new(rect, image.info.Width, image.info.Height)?;
    let layout = Layout::get(image.format)?;
    let limit = image.slice_pitch.min(image.bytes.len());
    let span = Span::new(layout, src, image.pitch, limit)?;
    Pixels::read(layout, src, image.bytes.as_ptr(), span)
}

// Texture factories must never treat an unexpected destination shape
// or a non-writable multisampled level as a successful initialization.
pub(super) unsafe fn load_decoded(
    dst: *mut c_void,
    image: &FileImage,
    filter: u32,
    key: u32,
    expected: ([u32; 2], u32),
) -> Hr<()> {
    let filter = validate_filter(filter)?;
    let dst = Surface::describe(dst, None)?;
    if dst.desc.multi_sample_type != 0
        || [dst.desc.width, dst.desc.height] != expected.0
        || dst.desc.format != expected.1
    {
        return Err(D3DERR_INVALIDCALL);
    }
    let pixels = image_pixels(image, None)?;
    load(dst, null(), pixels, null(), filter, key)
}

pub(super) enum FileSource {
    Memory(*const c_void, u32),
    File(Name),
    Resource(*mut c_void, Name),
}

impl FileSource {
    // Finish parsing inside the borrow. File and resource storage can
    // then be dropped before a COM callback or an aliased output write.
    unsafe fn with_bytes<T>(self, parse: impl FnOnce(&[u8]) -> Hr<T>) -> Hr<T> {
        match self {
            Self::Memory(ptr, n) => {
                if ptr.is_null() || n == 0 {
                    return Err(D3DERR_INVALIDCALL);
                }
                if n as usize > MAX_BYTES {
                    return Err(D3DXERR_INVALIDDATA);
                }
                check(ptr, n as usize, false)?;
                parse(std::slice::from_raw_parts(ptr.cast::<u8>(), n as usize))
            }
            Self::File(name) => parse(&name.file()?),
            Self::Resource(module, name) => {
                // RT_RCDATA takes priority over RT_BITMAP (a DIB).
                let bytes = name.resource_types(module, &[10, 2])?;
                if bytes.is_empty() {
                    return Err(D3DERR_INVALIDCALL);
                }
                parse(&bytes)
            }
        }
    }
}

pub(super) unsafe fn image_info(source: FileSource, info: *mut D3DXIMAGE_INFO) -> HRESULT {
    run(|| {
        let parsed = source.with_bytes(|data| {
            // Wine's D3DXGetImageInfoFromFileInMemory tests require a
            // nonempty source but skip format validation for a null out.
            if info.is_null() {
                return Ok(None);
            }
            check(info, size_of::<D3DXIMAGE_INFO>(), true)?;
            parse_d3d9_image_info(data)?.to_d3dx9().map(Some)
        })?;
        if let Some(value) = parsed {
            info.write_unaligned(value);
        }
        Ok(())
    })
}

unsafe fn load_image(
    dst: *mut c_void,
    dst_palette: Palette,
    dst_rect: *const RECT,
    source: FileSource,
    src_rect: *const RECT,
    filter: u32,
    key: u32,
    info: *mut D3DXIMAGE_INFO,
) -> HRESULT {
    run(|| {
        if dst.is_null() {
            return Err(D3DERR_INVALIDCALL);
        }
        let (image, filter) = source.with_bytes(|data| {
            let filter = validate_filter(filter)?;
            if !info.is_null() {
                check(info, size_of::<D3DXIMAGE_INFO>(), true)?;
            }
            let image = decode_file(data).map_err(|_| D3DXERR_INVALIDDATA)?;
            Ok((image, filter))
        })?;
        let transfer = (|| {
            let pixels = image_pixels(&image, read_rect(src_rect)?)?;
            let dst = Surface::describe(dst, read_rect(dst_rect)?)?;
            if dst.rect.empty() || dst.desc.multi_sample_type != 0 {
                return Ok(());
            }
            load(dst, dst_palette, pixels, null(), filter, key)
        })();
        transfer.map_err(|_| D3DXERR_INVALIDDATA)?;
        // Successful transfer includes UnlockRect. A failed file load does
        // not publish provisional metadata, even if parsing succeeded.
        if !info.is_null() {
            check(info, size_of::<D3DXIMAGE_INFO>(), true)?;
            info.write_unaligned(image.info);
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn D3DXLoadSurfaceFromFileInMemory(
    dst: *mut c_void,
    dst_palette: Palette,
    dst_rect: *const RECT,
    data: *const c_void,
    size: u32,
    src_rect: *const RECT,
    filter: u32,
    key: u32,
    info: *mut D3DXIMAGE_INFO,
) -> HRESULT {
    load_image(
        dst,
        dst_palette,
        dst_rect,
        FileSource::Memory(data, size),
        src_rect,
        filter,
        key,
        info,
    )
}

pub unsafe extern "win64" fn D3DXLoadSurfaceFromFileA(
    dst: *mut c_void,
    dst_palette: Palette,
    dst_rect: *const RECT,
    name: *const u8,
    src_rect: *const RECT,
    filter: u32,
    key: u32,
    info: *mut D3DXIMAGE_INFO,
) -> HRESULT {
    load_image(
        dst,
        dst_palette,
        dst_rect,
        FileSource::File(Name::Ansi(name)),
        src_rect,
        filter,
        key,
        info,
    )
}

pub unsafe extern "win64" fn D3DXLoadSurfaceFromFileW(
    dst: *mut c_void,
    dst_palette: Palette,
    dst_rect: *const RECT,
    name: *const u16,
    src_rect: *const RECT,
    filter: u32,
    key: u32,
    info: *mut D3DXIMAGE_INFO,
) -> HRESULT {
    load_image(
        dst,
        dst_palette,
        dst_rect,
        FileSource::File(Name::Wide(name)),
        src_rect,
        filter,
        key,
        info,
    )
}

pub unsafe extern "win64" fn D3DXLoadSurfaceFromResourceA(
    dst: *mut c_void,
    dst_palette: Palette,
    dst_rect: *const RECT,
    module: *mut c_void,
    name: *const u8,
    src_rect: *const RECT,
    filter: u32,
    key: u32,
    info: *mut D3DXIMAGE_INFO,
) -> HRESULT {
    load_image(
        dst,
        dst_palette,
        dst_rect,
        FileSource::Resource(module, Name::Ansi(name)),
        src_rect,
        filter,
        key,
        info,
    )
}

pub unsafe extern "win64" fn D3DXLoadSurfaceFromResourceW(
    dst: *mut c_void,
    dst_palette: Palette,
    dst_rect: *const RECT,
    module: *mut c_void,
    name: *const u16,
    src_rect: *const RECT,
    filter: u32,
    key: u32,
    info: *mut D3DXIMAGE_INFO,
) -> HRESULT {
    load_image(
        dst,
        dst_palette,
        dst_rect,
        FileSource::Resource(module, Name::Wide(name)),
        src_rect,
        filter,
        key,
        info,
    )
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::com::register_vtable;
    use std::cell::Cell;

    // Only GetDesc, LockRect and UnlockRect are available. A nested lock,
    // unknown flags or a device fallback cannot accidentally pass.
    #[repr(C)]
    pub(in super::super) struct Fake {
        table: *const usize,
        desc: D3DSURFACE_DESC,
        bits: *mut u8,
        pitch: i32,
        pub(in super::super) desc_hr: HRESULT,
        pub(in super::super) lock_hr: HRESULT,
        pub(in super::super) unlock_hr: HRESULT,
        pub(in super::super) writes: Cell<u32>,
        pub(in super::super) reads: Cell<u32>,
        pub(in super::super) unlocks: Cell<u32>,
        locked: Cell<bool>,
    }

    unsafe extern "win64" fn describe(this: *const Fake, out: *mut D3DSURFACE_DESC) -> HRESULT {
        let s = &*this;
        if s.desc_hr >= 0 {
            out.write_unaligned(s.desc);
        }
        s.desc_hr
    }

    unsafe extern "win64" fn lock(
        this: *const Fake,
        out: *mut D3DLOCKED_RECT,
        rect: *const RECT,
        flags: u32,
    ) -> HRESULT {
        let s = &*this;
        if !rect.is_null() || s.locked.get() {
            return E_FAIL;
        }
        match flags {
            0 => s.writes.set(s.writes.get() + 1),
            0x10 => s.reads.set(s.reads.get() + 1),
            _ => return E_FAIL,
        }
        if s.lock_hr >= 0 {
            s.locked.set(true);
            out.write_unaligned(D3DLOCKED_RECT {
                pitch: s.pitch,
                bits: s.bits.cast(),
            });
        }
        s.lock_hr
    }

    unsafe extern "win64" fn unlock(this: *const Fake) -> HRESULT {
        let s = &*this;
        if !s.locked.replace(false) {
            return E_FAIL;
        }
        s.unlocks.set(s.unlocks.get() + 1);
        s.unlock_hr
    }

    impl Fake {
        pub(in super::super) fn new(
            width: u32,
            height: u32,
            format: u32,
            bytes: &mut [u8],
            pitch: i32,
        ) -> Self {
            static VTABLE: std::sync::OnceLock<[usize; 17]> = std::sync::OnceLock::new();
            let table = VTABLE.get_or_init(|| {
                let mut t = [0; 17];
                t[12] = describe as *const () as usize;
                t[13] = lock as *const () as usize;
                t[14] = unlock as *const () as usize;
                register_vtable(t)
            });
            Self {
                table: table.as_ptr(),
                desc: D3DSURFACE_DESC {
                    format,
                    width,
                    height,
                    res_type: 1,
                    ..Default::default()
                },
                bits: bytes.as_mut_ptr(),
                pitch,
                desc_hr: S_OK,
                lock_hr: S_OK,
                unlock_hr: S_OK,
                writes: Cell::new(0),
                reads: Cell::new(0),
                unlocks: Cell::new(0),
                locked: Cell::new(false),
            }
        }

        pub(in super::super) fn object(&self) -> *mut c_void {
            (self as *const Self).cast_mut().cast()
        }

        unsafe fn memory(
            &self,
            bytes: &[u8],
            format: u32,
            pitch: u32,
            r: &RECT,
            flags: u32,
        ) -> HRESULT {
            D3DXLoadSurfaceFromMemory(
                self.object(),
                null(),
                null(),
                bytes.as_ptr().cast(),
                format,
                pitch,
                null(),
                r,
                flags as usize,
                0,
            )
        }

        unsafe fn file(&self, bytes: &[u8], r: *const RECT, info: *mut D3DXIMAGE_INFO) -> HRESULT {
            D3DXLoadSurfaceFromFileInMemory(
                self.object(),
                null(),
                null(),
                bytes.as_ptr().cast(),
                bytes.len() as u32,
                r,
                D3DX_DEFAULT,
                0,
                info,
            )
        }
    }

    #[test]
    fn dispatch_memory_uses_two_stack_slots_and_respects_both_rectangles() {
        let names = [
            (
                "D3DXLoadSurfaceFromMemory",
                D3DXLoadSurfaceFromMemory as *const (),
            ),
            (
                "D3DXLoadSurfaceFromSurface",
                D3DXLoadSurfaceFromSurface as *const (),
            ),
            (
                "D3DXLoadSurfaceFromFileInMemory",
                D3DXLoadSurfaceFromFileInMemory as *const (),
            ),
            (
                "D3DXLoadSurfaceFromFileA",
                D3DXLoadSurfaceFromFileA as *const (),
            ),
            (
                "D3DXLoadSurfaceFromFileW",
                D3DXLoadSurfaceFromFileW as *const (),
            ),
            (
                "D3DXLoadSurfaceFromResourceA",
                D3DXLoadSurfaceFromResourceA as *const (),
            ),
            (
                "D3DXLoadSurfaceFromResourceW",
                D3DXLoadSurfaceFromResourceW as *const (),
            ),
        ];
        for v in 24..=43 {
            let dll = format!("d3dx9_{v}.dll");
            for (name, address) in names {
                assert_eq!(crate::lookup(&dll, name), Some(address), "{dll}!{name}");
            }
        }

        unsafe {
            type Memory = unsafe extern "win64" fn(
                *mut c_void,
                Palette,
                *const RECT,
                *const c_void,
                u32,
                u32,
                Palette,
                *const RECT,
                usize,
                usize,
            ) -> HRESULT;
            let call: Memory = std::mem::transmute(
                crate::lookup("d3dx9_24", "D3DXLoadSurfaceFromMemory").unwrap(),
            );
            let mut bytes = [0xdb; 79];
            let dst = Fake::new(4, 4, 21, &mut bytes[1..], 19);
            let mut src = [0xad; 44];
            let mut expected = bytes;
            let colors = [0xff11_2233u32, 0x8011_2233, 0xffa0_b0c0, 0x0044_5566];
            for (i, c) in colors.into_iter().enumerate() {
                let p = 1 + 14 * (1 + i / 2) + 4 * (1 + i % 2);
                src[p..p + 4].copy_from_slice(&c.to_le_bytes());
                let p = 1 + 19 * (1 + i / 2) + 4 * (1 + i % 2);
                expected[p..p + 4].copy_from_slice(&if i == 0 { 0u32 } else { c }.to_le_bytes());
            }
            let mut unaligned = [0u8; 17];
            let rect = unaligned.as_mut_ptr().add(1).cast::<RECT>();
            rect.write_unaligned(RECT::new(1, 1, 3, 3));
            assert_eq!(
                call(
                    dst.object(),
                    null(),
                    rect,
                    src.as_ptr().add(1).cast(),
                    21,
                    14,
                    null(),
                    rect,
                    0xfeed_face_0000_0001,
                    0xcafe_babe_ff11_2233
                ),
                S_OK
            );
            assert_eq!(bytes, expected);
            assert_eq!(
                (dst.reads.get(), dst.writes.get(), dst.unlocks.get()),
                (0, 1, 1)
            );
        }
    }

    #[test]
    fn copy_within_one_surface_unlocks_before_writing_and_preserves_padding() {
        unsafe {
            let mut bytes = [1, 2, 3, 4, 99, 5, 6, 7, 8, 99];
            let dst = Fake::new(4, 2, D3DFMT_L8, &mut bytes, 5);
            let copy = |dst_rect: &RECT, src_rect: &RECT, flags| {
                D3DXLoadSurfaceFromSurface(
                    dst.object(),
                    null(),
                    dst_rect,
                    dst.object(),
                    null(),
                    src_rect,
                    flags,
                    0,
                )
            };
            let left = RECT::new(0, 0, 3, 2);
            let right = RECT::new(1, 0, 4, 2);
            assert_eq!(copy(&right, &left, D3DX_DEFAULT), S_OK);
            assert_eq!(bytes, [1, 1, 2, 3, 99, 5, 5, 6, 7, 99]);
            assert_eq!(
                (dst.reads.get(), dst.writes.get(), dst.unlocks.get()),
                (1, 1, 2)
            );
            let empty = RECT::new(0, 0, 0, 2);
            assert_eq!(copy(&empty, &left, NONE), S_OK);
            assert_eq!(copy(&right, &empty, POINT), E_FAIL);
            assert_eq!(
                copy(&right, &RECT::new(0, 0, 5, 1), NONE),
                D3DERR_INVALIDCALL
            );
            assert_eq!(copy(&right, &left, 0), D3DERR_INVALIDCALL);
            assert_eq!(dst.unlocks.get(), 2);
            assert_eq!(
                dst.memory(&[13, 14], D3DFMT_L8, 2, &RECT::new(0, 0, 2, 1), NONE),
                S_OK
            );
            assert_eq!(bytes, [13, 14, 0, 0, 99, 0, 0, 0, 0, 99]);
        }
    }

    #[test]
    fn unsupported_transfers_avoid_opening_or_mutating_either_surface() {
        unsafe {
            let mut bytes = [0xa5; 16];
            let mut input = [0x13; 16];
            let mut dst = Fake::new(2, 2, D3DFMT_A8R8G8B8, &mut bytes, 8);
            let mut src = Fake::new(2, 2, D3DFMT_A8R8G8B8, &mut input, 8);
            let r = RECT::new(0, 0, 2, 2);
            for format in [75, u32::from_le_bytes(*b"XXXX")] {
                assert_eq!(dst.memory(&input, format, 8, &r, NONE), E_NOTIMPL);
            }
            assert_eq!(
                dst.memory(&input, D3DFMT_R5G6B5, 4, &r, NONE | DIFFUSION),
                E_NOTIMPL
            );
            for format in [D3DFMT_P8, D3DFMT_A8P8, 117] {
                dst.desc.format = format;
                assert_eq!(dst.memory(&input, D3DFMT_A8R8G8B8, 8, &r, POINT), E_NOTIMPL);
            }
            dst.desc.format = D3DFMT_A8R8G8B8;
            for (a, b) in [(2, 0), (0, 4), (4, 4)] {
                src.desc.multi_sample_type = a;
                dst.desc.multi_sample_type = b;
                assert_eq!(
                    D3DXLoadSurfaceFromSurface(
                        dst.object(),
                        null(),
                        null(),
                        src.object(),
                        null(),
                        null(),
                        NONE,
                        0
                    ),
                    D3DXERR_INVALIDDATA
                );
                let object = if a != 0 { src.object() } else { dst.object() };
                assert!(matches!(read_surface(object, null()), Err(E_NOTIMPL)));
            }
            for surface in [&src, &dst] {
                assert_eq!(
                    (
                        surface.writes.get(),
                        surface.reads.get(),
                        surface.unlocks.get()
                    ),
                    (0, 0, 0)
                );
            }
            assert_eq!(bytes, [0xa5; 16]);
            assert_eq!(input, [0x13; 16]);
        }
    }

    #[test]
    fn invalid_input_and_lock_failures_leave_no_open_lock() {
        unsafe {
            let mut bytes = [0xa5; 24];
            let mut dst = Fake::new(2, 2, 21, &mut bytes, 8);
            let r = RECT::new(0, 0, 2, 2);
            let src = [222; 16];
            let transfer = |s: &Fake| s.memory(&src, 21, 8, &r, NONE);
            assert_eq!(dst.memory(&src, 0, 8, &r, NONE), E_FAIL);
            assert_eq!(dst.memory(&src, 21, 3, &r, NONE), D3DERR_INVALIDCALL);
            assert_eq!(
                dst.memory(&src, 21, 8, &RECT::new(1, 0, 1, 2), NONE),
                E_FAIL
            );
            assert_eq!(dst.memory(&src, 21, 8, &r, 0x8000), D3DERR_INVALIDCALL);
            assert_eq!(dst.memory(&src, 21, 8, &r, 6), D3DERR_INVALIDCALL);
            assert_eq!(
                dst.memory(&src, 21, 8, &RECT::new(-1, 0, 1, 1), NONE),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXLoadSurfaceFromMemory(
                    dst.object(),
                    null(),
                    null(),
                    null(),
                    21,
                    8,
                    null(),
                    &r,
                    1,
                    0
                ),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXLoadSurfaceFromMemory(
                    dst.object(),
                    null(),
                    null(),
                    src.as_ptr().cast(),
                    21,
                    8,
                    null(),
                    null(),
                    1,
                    0
                ),
                D3DERR_INVALIDCALL
            );
            dst.desc.multi_sample_type = 2;
            assert_eq!(transfer(&dst), S_OK);
            dst.desc.multi_sample_type = 0;
            dst.desc_hr = E_FAIL;
            assert_eq!(transfer(&dst), E_FAIL);
            assert_eq!(dst.writes.get(), 0);
            dst.desc_hr = S_OK;
            dst.lock_hr = E_FAIL;
            assert_eq!(transfer(&dst), E_FAIL);
            assert_eq!(dst.unlocks.get(), 0);
            dst.lock_hr = S_OK;
            for pitch in [-1, 7, MAX_LOCKED_BYTES as i32] {
                dst.pitch = pitch;
                assert_eq!(transfer(&dst), D3DERR_INVALIDCALL);
            }
            assert_eq!(dst.unlocks.get(), 3);
            assert_eq!(bytes, [0xa5; 24]);
            dst.pitch = 8;
            dst.unlock_hr = E_FAIL;
            assert_eq!(
                D3DXLoadSurfaceFromSurface(
                    dst.object(),
                    null(),
                    null(),
                    dst.object(),
                    null(),
                    null(),
                    NONE,
                    0
                ),
                D3DXERR_INVALIDDATA
            );
            assert_eq!(bytes, [0xa5; 24]);
            assert_eq!(transfer(&dst), E_FAIL);
            assert_eq!(dst.unlocks.get(), 5);
            assert!(!dst.locked.get());
        }
    }

    #[test]
    fn filters_match_sampled_ramps_mirror_boundaries_and_gamma() {
        unsafe {
            // Reduced from the Wine 6x6 -> 3x3 grayscale filter fixtures.
            let mut ramp = [0u8; 6 * 6 * 4];
            for (i, color) in ramp.chunks_mut(4).enumerate() {
                color.fill((i % 6 * 12 + i / 6 * 40).min(255) as u8);
            }
            let mut bytes = [0; 36];
            let dst = Fake::new(3, 3, 21, &mut bytes, 12);
            let r = RECT::new(0, 0, 6, 6);
            for (flags, reference) in [
                (POINT, [0, 24, 48, 80, 104, 128, 160, 184, 208]),
                (LINEAR, [26, 50, 74, 106, 130, 154, 186, 210, 233]),
                (BOX, [26, 50, 74, 106, 130, 154, 186, 210, 233]),
                (TRIANGLE, [45, 65, 84, 111, 130, 150, 175, 195, 214]),
                (D3DX_DEFAULT, [46, 65, 85, 110, 130, 149, 176, 195, 214]),
            ] {
                assert_eq!(dst.memory(&ramp, 21, 24, &r, flags), S_OK);
                for (p, v) in bytes.chunks_exact(4).zip(reference) {
                    assert_eq!(p, [v; 4]);
                }
            }

            let mut line = [0; 4];
            let dst = Fake::new(4, 1, D3DFMT_L8, &mut line, 4);
            let two = RECT::new(0, 0, 2, 1);
            assert_eq!(dst.memory(&[0, 255], 50, 2, &two, LINEAR), S_OK);
            assert_eq!(line, [64, 64, 191, 191]);
            assert_eq!(dst.memory(&[0, 255], 50, 2, &two, LINEAR | MIRROR_U), S_OK);
            assert_eq!(line, [0, 64, 191, 255]);
            assert_eq!(dst.memory(&[128, 0], 50, 2, &two, POINT | SRGB_IN), S_OK);
            assert_eq!(line, [56, 56, 0, 0]);
            assert_eq!(dst.memory(&[128, 0], 50, 2, &two, POINT | SRGB_OUT), S_OK);
            assert_eq!(line, [186, 186, 0, 0]);

            let mut strip = [0u8; 4096];
            let dst = Fake::new(1, 4096, 50, &mut strip, 1);
            assert_eq!(
                dst.memory(&[99; 4096], 50, 4096, &RECT::new(0, 0, 4096, 1), TRIANGLE),
                S_OK
            );
            assert_eq!(strip, [99; 4096]);
        }
    }

    #[test]
    fn indexed_and_signed_input_and_half_float_output_preserve_their_ranges() {
        unsafe {
            let mut bytes = [0; 8];
            let dst = Fake::new(2, 1, D3DFMT_A8R8G8B8, &mut bytes, 8);
            let r = RECT::new(0, 0, 2, 1);
            let mut palette = [[0u8; 4]; 256];
            palette[5] = [0x33, 0x22, 0x11, 0xbb];
            palette[6] = [0x66, 0x55, 0x44, 0xcc];
            let indexed = |data: &[u8], format, key| {
                D3DXLoadSurfaceFromMemory(
                    dst.object(),
                    null(),
                    null(),
                    data.as_ptr().cast(),
                    format,
                    data.len() as u32,
                    palette.as_ptr(),
                    &r,
                    NONE as usize,
                    key,
                )
            };
            assert_eq!(indexed(&[5, 6], 41, 0xcc66_5544), S_OK);
            assert_eq!(bytes, [0x11, 0x22, 0x33, 0xbb, 0, 0, 0, 0]);
            assert_eq!(indexed(&[5, 1, 6, 2], 40, 0), S_OK);
            assert_eq!(bytes, [0x11, 0x22, 0x33, 1, 0x44, 0x55, 0x66, 2]);
            assert_eq!(dst.memory(&[5, 6], 41, 2, &r, NONE), D3DERR_INVALIDCALL);
            assert_eq!(
                dst.memory(&[0, 0xf8, 0x1f, 0], D3DFMT_R5G6B5, 4, &r, NONE),
                S_OK
            );
            assert_eq!(bytes, [0, 0, 255, 255, 255, 0, 0, 255]);
            assert_eq!(dst.memory(&[0x80, 0, 0x7f, 0x81], 60, 4, &r, NONE), S_OK);
            assert_eq!(bytes, [255, 128, 0, 255, 255, 0, 255, 255]);
            let dst = Fake::new(2, 1, D3DFMT_G16R16F, &mut bytes, 8);
            assert_eq!(dst.memory(&[0x80, 0, 0x7f, 0x81], 60, 4, &r, NONE), S_OK);
            assert_eq!(bytes, [0, 0xbc, 0, 0, 0, 0x3c, 0, 0xbc]);
        }
    }

    #[test]
    fn dxt_blocks_crop_decode_and_apply_keys_after_unpremultiplication() {
        unsafe {
            let mut out = [0x89; 16];
            let dst = Fake::new(4, 1, 21, &mut out, 16);
            let mut blocks = [0u8; 16];
            // Read the second row of the second DXT1 block. Palette indices
            // 0,1,2,3 refer to black, white, mid-gray and transparent.
            blocks[10..12].copy_from_slice(&[255; 2]);
            blocks[13] = 0xe4;
            let r = RECT::new(4, 1, 8, 2);
            assert_eq!(dst.memory(&blocks, D3DFMT_DXT1, 16, &r, NONE), S_OK);
            assert_eq!(
                out,
                [0, 0, 0, 255, 255, 255, 255, 255, 128, 128, 128, 255, 0, 0, 0, 0]
            );
            let premul = [
                0x22u8, 0xcc, 0x86, 0xc6, 0xe6, 0x86, 0xc6, 0xe6, 0x10, 0x84, 0x10, 0x84, 0, 0, 0,
                0,
            ];
            let r = RECT::new(0, 0, 4, 1);
            assert_eq!(
                D3DXLoadSurfaceFromMemory(
                    dst.object(),
                    null(),
                    null(),
                    premul.as_ptr().cast(),
                    D3DFMT_DXT4,
                    16,
                    null(),
                    &r,
                    NONE as usize,
                    0x44fb_fdfb
                ),
                S_OK
            );
            assert_eq!(
                out,
                [0, 0, 0, 0, 255, 255, 255, 0x22, 0, 0, 0, 0, 255, 255, 255, 0x66]
            );
            let dst = Fake::new(4, 4, D3DFMT_DXT4, &mut out, 16);
            let full = RECT::new(0, 0, 4, 4);
            assert_eq!(dst.memory(&premul, D3DFMT_DXT4, 16, &full, NONE), S_OK);
            assert_eq!(out, premul);
            assert_eq!(dst.memory(&[0x42; 64], 21, 16, &full, NONE), S_OK);
            for p in 0..16 {
                let [r, g, b, a] = dxt_pixel(D3DFMT_DXT4, &out, p);
                assert_eq!((a * 255.).round(), 66.);
                for c in [r, g, b] {
                    assert!((c * 255. - 66.).abs() < 16.);
                }
            }
        }
    }

    #[test]
    fn cropped_compressed_writes_preserve_edges_and_padding_in_one_lock() {
        unsafe {
            let black = [0u8; 8]; // opaque 565 black
            let mut bytes = [0x73; 36];
            bytes[..8].copy_from_slice(&black);
            let dst = Fake::new(8, 8, D3DFMT_DXT1, &mut bytes, 18);
            let white = [255u8; 16];
            assert_eq!(
                D3DXLoadSurfaceFromMemory(
                    dst.object(),
                    null(),
                    &RECT::new(1, 1, 3, 3),
                    white.as_ptr().cast(),
                    D3DFMT_A8B8G8R8,
                    8,
                    null(),
                    &RECT::new(0, 0, 2, 2),
                    NONE as usize,
                    0
                ),
                S_OK
            );
            assert_eq!(
                (dst.reads.get(), dst.writes.get(), dst.unlocks.get()),
                (0, 1, 1)
            );
            for i in 0..16 {
                let level = if matches!(i, 5 | 6 | 9 | 10) { 1. } else { 0. };
                assert_eq!(
                    dxt_pixel(D3DFMT_DXT1, &bytes[..8], i),
                    [level, level, level, 1.]
                );
            }
            assert!(bytes[8..].iter().all(|&b| b == 0x73));
        }
    }

    #[test]
    fn pair_encoding_preserves_the_other_green_or_luma_and_repeats_the_odd_edge() {
        unsafe {
            let mut out = [0x72; 10];
            let src = [10, 20, 30, 255, 40, 50, 60, 255, 80, 90, 100, 255];
            for (code, expected) in [
                (RGBG, [20, 25, 50, 45, 90, 80, 90, 100]),
                (GRGB, [25, 20, 45, 50, 80, 90, 100, 90]),
                (YUY2, [18, 135, 48, 122, 88, 135, 88, 122]),
                (UYVY, [135, 18, 122, 48, 135, 88, 122, 88]),
            ] {
                let dst = Fake::new(3, 1, code, &mut out, 10);
                assert_eq!(
                    dst.memory(&src, D3DFMT_A8B8G8R8, 12, &RECT::new(0, 0, 3, 1), NONE),
                    S_OK
                );
                assert_eq!(&out[..8], &expected);
                let white = [255u8; 4];
                assert_eq!(
                    D3DXLoadSurfaceFromMemory(
                        dst.object(),
                        null(),
                        &RECT::new(1, 0, 2, 1),
                        white.as_ptr().cast(),
                        D3DFMT_A8B8G8R8,
                        4,
                        null(),
                        &RECT::new(0, 0, 1, 1),
                        NONE as usize,
                        0
                    ),
                    S_OK
                );
                let offset = usize::from(matches!(code, GRGB | UYVY));
                assert_eq!(out[offset], expected[offset]);
                assert_eq!(out[offset + 2], 255);
                assert_eq!(&out[4..8], &expected[4..8]);
                assert_eq!(&out[8..], &[0x72; 2]);
                assert_eq!(
                    (dst.reads.get(), dst.writes.get(), dst.unlocks.get()),
                    (0, 2, 2)
                );
            }
        }
        let r = Region::new(Some(RECT::new(1, 0, 2, 1)), 3, 1).unwrap();
        let layout = Layout::get(GRGB).unwrap();
        for prior in [None, Some(&[0; 3][..])] {
            assert_eq!(
                encode_pairs(layout, r, [3, 1], &[0; 4], prior),
                Err(D3DERR_INVALIDCALL)
            );
        }
    }

    fn bmp() -> [u8; 70] {
        let mut data = [0; 70];
        data[..2].copy_from_slice(b"BM");
        for (offset, value) in [
            (2, 70u32),
            (10, 54),
            (14, 40),
            (18, 2),
            (22, 2),
            (26, 0x0018_0001),
            (34, 16),
        ] {
            data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        // Two bottom-up BGR rows with nonzero padding.
        data[54..].copy_from_slice(&[7, 8, 9, 10, 11, 12, 99, 99, 1, 2, 3, 4, 5, 6, 99, 99]);
        data
    }

    #[test]
    fn file_and_resource_limits_are_checked_before_allocating() {
        const CAP: usize = 64 * 1024 * 1024;
        assert_eq!(bounded_file_size(CAP as i64, CAP), Ok(CAP));
        assert_eq!(
            bounded_file_size(MAX_BYTES as i64, usize::MAX),
            Ok(MAX_BYTES)
        );
        for (size, max) in [
            (-1, CAP),
            (0, CAP),
            (1, 0),
            (CAP as i64 + 1, CAP),
            (MAX_BYTES as i64 + 1, usize::MAX),
            (i64::MAX, CAP),
        ] {
            assert_eq!(bounded_file_size(size, max), Err(D3DXERR_INVALIDDATA));
        }
        for name in [Name::Ansi(null()), Name::Wide(null())] {
            unsafe {
                assert_eq!(name.file_limited(CAP), Err(D3DERR_INVALIDCALL));
                assert_eq!(
                    name.resource_types_limited(null_mut(), &[10], CAP),
                    Err(D3DXERR_INVALIDDATA)
                );
            }
        }
        let id = Name::Wide(std::ptr::without_provenance(7));
        assert_eq!(
            unsafe { id.resource_types_limited(null_mut(), &[10], 0) },
            Err(D3DXERR_INVALIDDATA)
        );
    }

    #[test]
    fn metadata_checks_names_ranges_and_nullable_unaligned_outputs() {
        use FileSource::{File, Memory, Resource};
        unsafe {
            let data = bmp();
            let source = || Memory(data.as_ptr().cast(), data.len() as u32);
            let mut result = [0xacu8; 30];
            let out = result.as_mut_ptr().add(1).cast::<D3DXIMAGE_INFO>();
            let short = b"XYZ";
            let invalid = || Memory(short.as_ptr().cast(), short.len() as u32);
            assert_eq!(image_info(invalid(), null_mut()), S_OK);
            assert_eq!(image_info(invalid(), out), D3DXERR_INVALIDDATA);
            assert_eq!(
                image_info(Memory(null(), 1), null_mut()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                image_info(Memory(data.as_ptr().cast(), 0), null_mut()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                image_info(Memory(data.as_ptr().cast(), MAX_BYTES as u32 + 1), out),
                D3DXERR_INVALIDDATA
            );
            assert_eq!(
                image_info(Memory(std::ptr::without_provenance(usize::MAX), 1), out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                image_info(source(), std::ptr::without_provenance_mut(usize::MAX)),
                D3DERR_INVALIDCALL
            );
            for name in [Name::Ansi(null()), Name::Wide(null())] {
                assert_eq!(image_info(File(name), out), D3DERR_INVALIDCALL);
                assert_eq!(
                    image_info(Resource(null_mut(), name), out),
                    D3DXERR_INVALIDDATA
                );
            }
            assert_eq!(result, [0xac; 30]);
            assert_eq!(image_info(source(), out), S_OK);
            assert_eq!((result[0], result[29]), (0xac, 0xac));
            let value = out.read_unaligned();
            assert_eq!(
                (
                    value.Width,
                    value.Height,
                    value.Format,
                    value.ImageFileFormat
                ),
                (2, 2, D3DFMT_R8G8B8, D3DXIFF_BMP)
            );

            // A metadata request can overwrite the caller's input only
            // after the complete header has been parsed.
            let mut alias = data;
            let out = alias.as_mut_ptr().add(1).cast::<D3DXIMAGE_INFO>();
            assert_eq!(
                image_info(Memory(alias.as_ptr().cast(), alias.len() as u32), out),
                S_OK
            );
            assert_eq!(out.read_unaligned().ImageFileFormat, D3DXIFF_BMP);
        }
    }

    #[test]
    fn file_decoding_crops_bottom_up_rows_and_commits_metadata_after_unlock() {
        unsafe {
            let mut bytes = [0xcd; 8];
            let mut dst = Fake::new(1, 2, 21, &mut bytes, 4);
            let mut meta = [0xaa; 30];
            let info = meta.as_mut_ptr().add(1).cast::<D3DXIMAGE_INFO>();
            let r = RECT::new(1, 0, 2, 2);
            let data = bmp();
            assert_eq!(dst.file(&data[..69], &r, info), D3DXERR_INVALIDDATA);
            assert_eq!(dst.file(&[], &r, info), D3DERR_INVALIDCALL);
            assert_eq!(
                dst.file(&data, &RECT::new(2, 0, 3, 2), info),
                D3DXERR_INVALIDDATA
            );
            assert_eq!(bytes, [0xcd; 8]);
            dst.unlock_hr = E_FAIL;
            assert_eq!(dst.file(&data, &r, info), D3DXERR_INVALIDDATA);
            assert_eq!(meta, [0xaa; 30]);
            dst.unlock_hr = S_OK;
            assert_eq!(dst.file(&data, &r, info), S_OK);
            let meta_info = info.read_unaligned();
            assert_eq!(
                [
                    meta_info.Width,
                    meta_info.Height,
                    meta_info.Depth,
                    meta_info.MipLevels,
                    meta_info.Format,
                    meta_info.ResourceType,
                    meta_info.ImageFileFormat
                ],
                [2, 2, 1, 1, D3DFMT_R8G8B8, D3DRTYPE_TEXTURE, D3DXIFF_BMP]
            );
            assert_eq!((meta[0], meta[29]), (0xaa, 0xaa));
            assert_eq!(bytes, [4, 5, 6, 255, 10, 11, 12, 255]);
            assert_eq!(dst.file(&data[14..], &r, info), S_OK);
            assert_eq!(info.read_unaligned().ImageFileFormat, D3DXIFF_DIB);
            assert_eq!(
                D3DXLoadSurfaceFromFileA(
                    dst.object(),
                    null(),
                    null(),
                    null(),
                    null(),
                    NONE,
                    0,
                    info
                ),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXLoadSurfaceFromFileW(
                    dst.object(),
                    null(),
                    null(),
                    null(),
                    null(),
                    NONE,
                    0,
                    info
                ),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DXLoadSurfaceFromResourceA(
                    dst.object(),
                    null(),
                    null(),
                    null_mut(),
                    null(),
                    null(),
                    NONE,
                    0,
                    info
                ),
                D3DXERR_INVALIDDATA
            );
            assert_eq!(
                D3DXLoadSurfaceFromResourceW(
                    dst.object(),
                    null(),
                    null(),
                    null_mut(),
                    null(),
                    null(),
                    NONE,
                    0,
                    info
                ),
                D3DXERR_INVALIDDATA
            );
        }
    }

    #[test]
    fn dds_preserves_top_level_packed_data_and_rejects_truncation() {
        let mut data = [0u8; 136];
        data[..4].copy_from_slice(b"DDS ");
        for (offset, value) in [
            (4, 124u32),
            (8, 0x100f),
            (12, 2),
            (16, 2),
            (20, 4),
            (76, 32),
            (80, 0x40),
            (88, 16),
            (92, 0xf800),
            (96, 0x07e0),
            (100, 0x001f),
            (108, 0x1000),
        ] {
            data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        data[128..].copy_from_slice(&[0, 0xf8, 0xe0, 7, 0x1f, 0, 0x34, 0x12]);
        let mut bytes = [0; 8];
        let dst = Fake::new(2, 2, D3DFMT_R5G6B5, &mut bytes, 4);
        let mut info = D3DXIMAGE_INFO::default();
        unsafe {
            assert_eq!(
                dst.file(&data[..135], null(), &mut info),
                D3DXERR_INVALIDDATA
            );
            assert_eq!(dst.file(&data, null(), &mut info), S_OK);
        }
        assert_eq!(bytes, data[128..]);
        assert_eq!(
            (info.ImageFileFormat, info.Format),
            (D3DXIFF_DDS, D3DFMT_R5G6B5)
        );
    }
    #[test]
    fn decoded_upload_uses_matching_descriptors_and_bounded_storage() {
        let mut bytes = [0xaa; 16];
        let mut target = Fake::new(2, 2, D3DFMT_A8R8G8B8, &mut bytes, 8);
        let mut image = decode_file(&bmp()).unwrap();
        unsafe {
            for dims in [([2, 1], D3DFMT_A8R8G8B8), ([2, 2], D3DFMT_X8R8G8B8)] {
                assert_eq!(
                    load_decoded(target.object(), &image, NONE, 0, dims),
                    Err(D3DERR_INVALIDCALL)
                );
            }
            let expected = ([2, 2], D3DFMT_A8R8G8B8);
            target.desc.multi_sample_type = 4;
            assert_eq!(
                load_decoded(target.object(), &image, NONE, 0, expected),
                Err(D3DERR_INVALIDCALL)
            );
            target.desc.multi_sample_type = 0;
            let last = image.bytes.pop().unwrap();
            assert!(load_decoded(target.object(), &image, NONE, 0, expected).is_err());
            assert_eq!(target.writes.get(), 0);
            image.bytes.push(last);
            assert_eq!(
                load_decoded(target.object(), &image, NONE, 0, expected),
                Ok(())
            );
        }
        assert_eq!(target.writes.get(), 1);
        assert_eq!(&bytes[..4], &[1, 2, 3, 255]);
    }

    #[test]
    fn indexed_tga_rebases_color_maps_and_decodes_oriented_rle_per_row() {
        // A two-entry 32-bit color map starting at index 3 follows a
        // one-byte image ID. Bottom-right is the first encoded texel.
        let mut tga = vec![
            1, 1, 9, 3, 0, 2, 0, 32, 0, 0, 0, 0, 3, 0, 2, 0, 8, 0x10, 0x23,
        ];
        tga.extend_from_slice(&[3, 2, 1, 4, 7, 6, 5, 8, 0x82, 4, 2, 3, 3, 4]);
        let (image, colors) = decode_file_with_palette(&tga).unwrap();
        assert_eq!(image.info.Format, D3DFMT_P8);
        assert_eq!(&colors[3..5], &[[1, 2, 3, 4], [5, 6, 7, 8]]);
        assert_eq!(
            image.bytes,
            [5, 6, 7, 8, 1, 2, 3, 4, 1, 2, 3, 4, 5, 6, 7, 8, 5, 6, 7, 8, 5, 6, 7, 8]
        );
        assert!(decode_file(&tga[..tga.len() - 1]).is_err());
        assert_eq!(colors.len(), 256);
        for index in [2, 5, 255] {
            let mut unused = tga.clone();
            unused[28] = index;
            let image = decode_file(&unused).unwrap();
            assert_eq!(&image.bytes[12..], &[255; 12]);
        }
        for (pos, value) in [(27, 0x83), (3, 255), (29, 3), (17, 0xc0)] {
            let mut bad = tga.clone();
            bad[pos] = value;
            assert!(matches!(decode_file(&bad), Err(D3DXERR_INVALIDDATA)));
        }
        let mut raw = vec![
            0, 1, 1, 0, 0, 1, 0, 15, 0, 0, 0, 0, 1, 0, 1, 0, 8, 0x20, 0, 0x7c, 0,
        ];
        assert_eq!(decode_file(&raw).unwrap().bytes, [255, 0, 0, 255]);
        raw[7] = 16;
        assert_eq!(decode_file(&raw).unwrap().bytes, [255, 0, 0, 0]);
        raw[7] = 24;
        raw[18..].copy_from_slice(&[2, 4, 6]);
        raw.push(0);
        assert_eq!(decode_file(&raw).unwrap().bytes, [6, 4, 2, 255]);
    }

    #[test]
    fn truecolor_tga_preserves_native_words_and_rejects_cross_row_runs() {
        let mut image = vec![0, 0, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 2, 0, 15, 0x30];
        image.extend_from_slice(&[1, 1, 2, 3, 4, 0x81, 5, 6]);
        let decoded = decode_file(&image).unwrap();
        assert_eq!(decoded.format, D3DFMT_X1R5G5B5);
        assert_eq!(decoded.bytes, [3, 4, 1, 2, 5, 6, 5, 6]);
        image[18] = 0x82;
        assert!(decode_file(&image).is_err());
        image[18] = 2;
        assert!(decode_file(&image).is_err());
    }

    #[test]
    fn indexed_dib_checks_packed_rows_palette_bounds_and_run_lengths() {
        fn dib(width: u32, bits: u32, compression: u32, encoded: &[u8]) -> Vec<u8> {
            let mut image = vec![0; 40];
            for (off, val) in [
                (0, 40),
                (4, width),
                (8, 1),
                (12, (bits << 16) | 1),
                (16, compression),
                (32, 2),
            ] {
                image[off..off + 4].copy_from_slice(&val.to_le_bytes());
            }
            image.extend_from_slice(&[3, 2, 1, 0, 6, 5, 4, 0]);
            image.extend_from_slice(encoded);
            image
        }
        let expected = [4, 5, 6, 255, 1, 2, 3, 255, 4, 5, 6, 255];
        for data in [
            dib(3, 1, 0, &[0xa0, 0, 0, 0]),
            dib(3, 4, 0, &[0x10, 0x10, 0, 0]),
            dib(3, 8, 0, &[1, 0, 1, 0]),
            dib(3, 4, 2, &[3, 0x10, 0, 1]),
            dib(3, 8, 1, &[0, 3, 1, 0, 1, 0, 0, 0, 0, 1]),
        ] {
            let (image, colors) = decode_file_with_palette(&data).unwrap();
            assert_eq!(image.info.Format, D3DFMT_P8);
            assert_eq!(colors, [[1, 2, 3, 255], [4, 5, 6, 255]]);
            assert_eq!(image.bytes, expected);
            assert_eq!(indexed_bitmap_pixels(&data, image.info).unwrap(), expected);
            let mut invalid = image.info;
            invalid.Width += 1;
            assert_eq!(
                indexed_bitmap_pixels(&data, invalid),
                Err(D3DXERR_INVALIDDATA)
            );
            assert!(decode_file(&data[..data.len() - 1]).is_err());
        }
        for data in [
            dib(3, 8, 0, &[0, 1, 2, 0]),
            dib(3, 4, 0, &[0x02, 0x10, 0, 0]),
            dib(3, 8, 1, &[4, 0, 0, 1]),
            dib(3, 4, 2, &[0, 2, 1, 1, 0, 1]),
            dib(3, 8, 1, &[0, 3, 1, 0, 1]),
        ] {
            assert!(matches!(decode_file(&data), Err(D3DXERR_INVALIDDATA)));
        }
        let plain = bmp();
        let info = parse_image_info(&plain).unwrap().to_d3dx9().unwrap();
        assert_eq!(
            indexed_bitmap_pixels(&plain, info),
            Err(D3DXERR_INVALIDDATA)
        );
        let core = [
            12, 0, 0, 0, 3, 0, 1, 0, 1, 0, 1, 0, 3, 2, 1, 6, 5, 4, 0xa0, 0, 0, 0,
        ];
        assert_eq!(decode_file(&core).unwrap().bytes, expected);
    }

    #[test]
    fn indexed_png_rejects_incomplete_chunks_and_retains_palette_alpha() {
        let data = wic::encode_png(
            3,
            1,
            &wic::GUID_WICPixelFormat8bppIndexed,
            3,
            &[1, 0, 1],
            &[0xff010203, 0x44040506],
            96.,
            96.,
        )
        .unwrap();
        let (image, palette) = decode_file_with_palette(&data).unwrap();
        assert_eq!(image.info.Format, D3DFMT_P8);
        assert_eq!(palette, [[1, 2, 3, 255], [4, 5, 6, 0x44]]);
        assert_eq!(&image.bytes, &[4, 5, 6, 0x44, 1, 2, 3, 255, 4, 5, 6, 0x44]);
        for n in 0..data.len() {
            assert!(decode_file(&data[..n]).is_err(), "accepted {n} bytes");
        }
    }

    #[test]
    fn paired_rgb_and_yuv_handle_odd_crops_and_shared_chroma() {
        for (code, src, expected) in [
            (
                RGBG,
                [10, 11, 12, 13, 14, 15, 16, 17],
                [11, 12, 13, 255, 15, 14, 17, 255],
            ),
            (
                GRGB,
                [11, 10, 13, 12, 15, 14, 17, 16],
                [11, 12, 13, 255, 15, 14, 17, 255],
            ),
            (
                YUY2,
                [11, 128, 99, 128, 211, 128, 217, 128],
                [99, 99, 99, 255, 211, 211, 211, 255],
            ),
            (
                UYVY,
                [128, 11, 128, 99, 128, 211, 128, 217],
                [99, 99, 99, 255, 211, 211, 211, 255],
            ),
        ] {
            unsafe {
                let mut bytes = [0xccu8; 8];
                let target = Fake::new(2, 1, D3DFMT_A8B8G8R8, &mut bytes, 8);
                let rect = RECT::new(1, 0, 3, 1);
                assert_eq!(target.memory(&src, code, 8, &rect, NONE), S_OK);
                assert_eq!(bytes, expected);
                let key = u32::from_be_bytes([255, expected[0], expected[1], expected[2]]);
                assert_eq!(
                    D3DXLoadSurfaceFromMemory(
                        target.object(),
                        null(),
                        null(),
                        src.as_ptr().cast(),
                        code,
                        8,
                        null(),
                        &rect,
                        NONE as usize,
                        key as usize
                    ),
                    S_OK
                );
                assert_eq!(&bytes[..4], &[0; 4]);
                assert_eq!(&bytes[4..], &expected[4..]);
                assert_eq!(
                    target.memory(&src, code, 7, &rect, NONE),
                    D3DERR_INVALIDCALL
                );
            }
        }
        for side in [0, 1] {
            let red = paired_pixel(UYVY, &0x4cff4c54u32.to_le_bytes(), side);
            assert!(red[0] > 0.99 && red[1] < 0.01 && red[2] < 0.01);
        }
    }
}
