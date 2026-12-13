// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/{texture.c,tests/texture.c,
// util.c,d3dx_helpers.c,d3dx_helpers.h}. Copyright (C) 2009 Tony Wasserka,
// 2010 Christian Costa, 2010 Owen Rudge and Matteo Bruni for CodeWeavers,
// 2025 Connor McAdams for CodeWeavers. See LICENSE-LGPL-2.1.
//! D3DX9 texture requirements. The supplied device and its parent IDirect3D9
//! provide capability and format answers. Only Create* calls allocate a
//! texture, through that same device's COM method.

use super::checked_method;
use super::image::{
    D3DFMT_A16B16G16R16, D3DFMT_A4R4G4B4, D3DFMT_A8L8, D3DFMT_A8R8G8B8, D3DFMT_DXT1, D3DFMT_DXT2,
    D3DFMT_DXT3, D3DFMT_DXT4, D3DFMT_DXT5, D3DFMT_L16, D3DFMT_L8, D3DFMT_R8G8B8, D3DFMT_X8R8G8B8,
};
use super::{D3DERR_INVALIDCALL, HRESULT, S_OK};
use crate::kernel32::memory::inaccessible;
use crate::misc::d3d9::{
    D3DCAPS9, D3DDEVICE_CREATION_PARAMETERS, D3DDISPLAYMODE, D3DERR_NOTAVAILABLE,
    D3DRTYPE_CUBETEXTURE, D3DRTYPE_TEXTURE, D3DRTYPE_VOLUMETEXTURE, D3DSURFACE_DESC,
    D3DVOLUME_DESC,
};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{addr_of_mut, null_mut};

// d3d9/device.rs new_surface_raw and new_volume_raw cap allocations
// independently of their advertised pitch and dimensions. A writable
// VM region alone cannot establish that the allocation spans more bytes.
pub(super) const MAX_LOCKED_BYTES: usize = 64 * 1024 * 1024;

const DEFAULT: u32 = u32::MAX;
const POW2: u32 = 0x2;
const SQUAREONLY: u32 = 0x20;
const CUBEMAP: u32 = 0x800;
const VOLUMEMAP: u32 = 0x2000;
const MIPVOLUMEMAP: u32 = 0x8000;
const MIPCUBEMAP: u32 = 0x10000;
const CUBEMAP_POW2: u32 = 0x20000;
const VOLUMEMAP_POW2: u32 = 0x40000;
const AUTOGENMIPMAP: u32 = 0x400;
const BUFFER_USAGE: u32 = 0x8 | 0x20 | 0x40 | 0x80 | 0x100;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Channel {
    Empty,
    Unorm,
    Snorm,
    Float,
    Luma,
    Index,
    Hilo,
}

#[derive(Clone, Copy)]
pub(super) struct Format {
    pub(super) code: u32,
    pub(super) bits: [u8; 4],
    pub(super) shifts: [u8; 4],
    pub(super) bytes: usize,
    pub(super) alpha: Channel,
    pub(super) rgb: Channel,
}

const fn fmt(
    code: u32,
    bits: [u8; 4],
    shifts: [u8; 4],
    bytes: usize,
    alpha: Channel,
    rgb: Channel,
) -> Format {
    Format {
        code,
        bits,
        shifts,
        bytes,
        alpha,
        rgb,
    }
}

const RGBG: u32 = u32::from_le_bytes(*b"RGBG");
const GRGB: u32 = u32::from_le_bytes(*b"GRGB");
const UYVY: u32 = u32::from_le_bytes(*b"UYVY");
const YUY2: u32 = u32::from_le_bytes(*b"YUY2");
const A4L4: u32 = 52;
const V8U8: u32 = 60;
const X8L8V8U8: u32 = 62;
const CXV8U8: u32 = 117;

// d3dx_helpers.c format order, excluding internal and DXGI-only entries.
// Ties go to the first supported format. Channel order is A, R, G, B.
use Channel::*;
#[rustfmt::skip]
pub(super) const FORMATS: &[Format] = &[
    fmt(20,          [ 0, 8, 8, 8], [ 0,16, 8, 0],  3, Empty, Unorm), // R8G8B8
    fmt(21,          [ 8, 8, 8, 8], [24,16, 8, 0],  4, Unorm, Unorm), // A8R8G8B8
    fmt(22,          [ 0, 8, 8, 8], [ 0,16, 8, 0],  4, Empty, Unorm), // X8R8G8B8
    fmt(32,          [ 8, 8, 8, 8], [24, 0, 8,16],  4, Unorm, Unorm), // A8B8G8R8
    fmt(33,          [ 0, 8, 8, 8], [ 0, 0, 8,16],  4, Empty, Unorm), // X8B8G8R8
    fmt(23,          [ 0, 5, 6, 5], [ 0,11, 5, 0],  2, Empty, Unorm), // R5G6B5
    fmt(24,          [ 0, 5, 5, 5], [ 0,10, 5, 0],  2, Empty, Unorm), // X1R5G5B5
    fmt(25,          [ 1, 5, 5, 5], [15,10, 5, 0],  2, Unorm, Unorm), // A1R5G5B5
    fmt(27,          [ 0, 3, 3, 2], [ 0, 5, 2, 0],  1, Empty, Unorm), // R3G3B2
    fmt(29,          [ 8, 3, 3, 2], [ 8, 5, 2, 0],  2, Unorm, Unorm), // A8R3G3B2
    fmt(26,          [ 4, 4, 4, 4], [12, 8, 4, 0],  2, Unorm, Unorm), // A4R4G4B4
    fmt(30,          [ 0, 4, 4, 4], [ 0, 8, 4, 0],  2, Empty, Unorm), // X4R4G4B4
    fmt(35,          [ 2,10,10,10], [30,20,10, 0],  4, Unorm, Unorm), // A2R10G10B10
    fmt(31,          [ 2,10,10,10], [30, 0,10,20],  4, Unorm, Unorm), // A2B10G10R10
    fmt(36,          [16,16,16,16], [48, 0,16,32],  8, Unorm, Unorm), // A16B16G16R16
    fmt(34,          [ 0,16,16, 0], [ 0, 0,16, 0],  4, Empty, Unorm), // G16R16
    fmt(28,          [ 8, 0, 0, 0], [ 0, 0, 0, 0],  1, Unorm, Empty), // A8
    fmt(51,          [ 8, 8, 0, 0], [ 8, 0, 0, 0],  2, Unorm, Luma), // A8L8
    fmt(A4L4,        [ 4, 4, 0, 0], [ 4, 0, 0, 0],  1, Unorm, Luma),
    fmt(50,          [ 0, 8, 0, 0], [ 0, 0, 0, 0],  1, Empty, Luma), // L8
    fmt(81,          [ 0,16, 0, 0], [ 0, 0, 0, 0],  2, Empty, Luma), // L16
    fmt(D3DFMT_DXT1, [ 0, 0, 0, 0], [ 0, 0, 0, 0],  1, Unorm, Unorm),
    fmt(D3DFMT_DXT2, [ 0, 0, 0, 0], [ 0, 0, 0, 0],  1, Unorm, Unorm),
    fmt(D3DFMT_DXT3, [ 0, 0, 0, 0], [ 0, 0, 0, 0],  1, Unorm, Unorm),
    fmt(D3DFMT_DXT4, [ 0, 0, 0, 0], [ 0, 0, 0, 0],  1, Unorm, Unorm),
    fmt(D3DFMT_DXT5, [ 0, 0, 0, 0], [ 0, 0, 0, 0],  1, Unorm, Unorm),
    fmt(111,         [ 0,16, 0, 0], [ 0, 0, 0, 0],  2, Empty, Float), // R16F
    fmt(112,         [ 0,16,16, 0], [ 0, 0,16, 0],  4, Empty, Float), // G16R16F
    fmt(113,         [16,16,16,16], [48, 0,16,32],  8, Float, Float), // A16B16G16R16F
    fmt(114,         [ 0,32, 0, 0], [ 0, 0, 0, 0],  4, Empty, Float), // R32F
    fmt(115,         [ 0,32,32, 0], [ 0, 0,32, 0],  8, Empty, Float), // G32R32F
    fmt(116,         [32,32,32,32], [96, 0,32,64], 16, Float, Float), // A32B32G32R32F
    fmt(41,          [ 8, 8, 8, 8], [ 0, 0, 0, 0],  1, Index, Index), // P8
    fmt(40,          [ 8, 8, 8, 8], [ 8, 0, 0, 0],  2, Unorm, Index), // A8P8
    fmt(63,          [ 8, 8, 8, 8], [24, 0, 8,16],  4, Snorm, Snorm), // Q8W8V8U8
    fmt(110,         [16,16,16,16], [48, 0,16,32],  8, Snorm, Snorm), // Q16W16V16U16
    fmt(V8U8,        [ 0, 8, 8, 0], [ 0, 0, 8, 0],  2, Empty, Snorm),
    fmt(CXV8U8,      [ 0, 8, 8, 0], [ 0, 0, 8, 0],  2, Empty, Hilo),
    fmt(64,          [ 0,16,16, 0], [ 0, 0,16, 0],  4, Empty, Snorm), // V16U16
    fmt(X8L8V8U8,    [ 8, 8, 8, 0], [16, 0, 8, 0],  4, Unorm, Snorm),
    fmt(67,          [ 2,10,10,10], [30, 0,10,20],  4, Unorm, Snorm), // A2W10V10U10
    fmt(RGBG,        [ 0, 0, 0, 0], [ 0, 0, 0, 0],  2, Empty, Unorm),
    fmt(GRGB,        [ 0, 0, 0, 0], [ 0, 0, 0, 0],  2, Empty, Unorm),
    fmt(UYVY,        [ 0, 0, 0, 0], [ 0, 0, 0, 0],  1, Empty, Unorm),
    fmt(YUY2,        [ 0, 0, 0, 0], [ 0, 0, 0, 0],  1, Empty, Unorm),
];

pub(super) fn blocks(code: u32) -> (u32, u32) {
    match code {
        D3DFMT_DXT1 | D3DFMT_DXT2 | D3DFMT_DXT3 | D3DFMT_DXT4 | D3DFMT_DXT5 => (4, 4),
        RGBG | GRGB | UYVY | YUY2 => (2, 1),
        _ => (1, 1),
    }
}

fn replacement(code: u32) -> u32 {
    match code {
        D3DFMT_L8 => D3DFMT_X8R8G8B8,
        D3DFMT_A8L8 | D3DFMT_DXT1 | D3DFMT_DXT2 | D3DFMT_DXT3 | D3DFMT_DXT4 | D3DFMT_DXT5 => {
            D3DFMT_A8R8G8B8
        }
        A4L4 => D3DFMT_A4R4G4B4,
        D3DFMT_L16 => D3DFMT_A16B16G16R16,
        CXV8U8 => X8L8V8U8,
        _ => code,
    }
}

impl Format {
    pub(super) fn layout(code: u32) -> Option<Self> {
        FORMATS.iter().copied().find(|f| f.code == code)
    }

    pub(super) fn color_layout(code: u32) -> Option<Self> {
        let format = Self::layout(code)?;
        // Palette, block, compound-pixel and CxV8U8 outputs need different
        // encoders. Only expose independent, writable color texels.
        (blocks(code) == (1, 1) && !matches!(format.rgb, Index | Hilo)).then_some(format)
    }

    fn channels(self) -> i32 {
        self.bits.iter().filter(|&&bits| bits != 0).count() as i32
    }

    fn score(self, target: Format) -> Option<i32> {
        let extra = self.channels() - target.channels();
        if extra < 0 || (self.code == D3DFMT_R8G8B8 && target.code != D3DFMT_R8G8B8) {
            return None;
        }
        let compatible = |a, b| a == Empty || b == Empty || a == b;
        let matched = compatible(self.alpha, target.alpha)
            && compatible(self.rgb, target.rgb)
            && (self.alpha == target.alpha || self.rgb == target.rgb)
            && blocks(self.code) == blocks(target.code);
        let mut score = 512 * i32::from(matched) - 32 * extra;
        for (i, (actual, ideal)) in self.bits.into_iter().zip(target.bits).enumerate() {
            let diff = i32::from(actual) - i32::from(ideal);
            let cost = if diff < 0 { -8 * diff } else { diff };
            score -= if i == 0 { cost } else { 2 * cost };
        }
        Some(score)
    }
}

fn choose_format(requested: u32, mut supported: impl FnMut(u32) -> bool) -> Result<u32, HRESULT> {
    let requested = if matches!(requested, 0 | DEFAULT) {
        D3DFMT_A8R8G8B8
    } else {
        requested
    };
    if supported(requested) {
        return Ok(requested);
    }
    // Wine's check for CxV8U8 prefers V8U8 when the luminance variant
    // is absent. The normal three-channel eligibility check would skip it.
    if requested == CXV8U8 {
        for code in [X8L8V8U8, V8U8] {
            if supported(code) {
                return Ok(code);
            }
        }
    }
    let target =
        Format::layout(replacement(requested)).unwrap_or(fmt(0, [0; 4], [0; 4], 0, Empty, Empty));
    let mut best = None;
    for &candidate in FORMATS {
        let Some(score) = candidate.score(target) else {
            continue;
        };
        if supported(candidate.code) && best.is_none_or(|(s, _)| score > s) {
            best = Some((score, candidate.code));
        }
    }
    best.map(|(_, code)| code).ok_or(D3DERR_NOTAVAILABLE)
}

// Integer/pointer COM calls. The Win64 ABI only uses the low DWORD of the
// return value for HRESULT. Do not keep references into guest objects.
unsafe fn query(device: *mut c_void, slot: usize, a: u64, b: u64) -> Result<(), HRESULT> {
    let entry = checked_method(device, slot)?;
    let hr = crate::call_guest8(entry, device as u64, a, b, 0, 0, 0, 0, 0) as HRESULT;
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

pub(super) unsafe fn device_caps(device: *mut c_void) -> Result<D3DCAPS9, HRESULT> {
    let mut caps = D3DCAPS9::default();
    query(device, 7, addr_of_mut!(caps) as u64, 0).map_err(|_| D3DERR_INVALIDCALL)?;
    Ok(caps)
}

pub(super) unsafe fn driver_level(device: *mut c_void) -> u32 {
    let Ok(caps) = device_caps(device) else {
        return 0;
    };
    // Microsoft, "Working with Earlier Drivers (Direct3D 9)" specifies
    // D3DDEVCAPS2_STREAMOFFSET as the discriminator for a D3D9 driver.
    if caps.dev_caps2 & 1 != 0 {
        return 900;
    }
    // DRAWPRIMITIVES2EX identifies a *minimum* of DX7. Neither it nor the
    // absence of STREAMOFFSET distinguishes DX7 drivers from DX8 drivers.
    log::warn!(
        "D3DXGetDriverLevel cannot identify a legacy driver without D3DDEVCAPS2_STREAMOFFSET (DevCaps2={:#x})",
        caps.dev_caps2
    );
    0
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub(super) enum Kind {
    Texture = D3DRTYPE_TEXTURE,
    Volume = D3DRTYPE_VOLUMETEXTURE,
    Cube = D3DRTYPE_CUBETEXTURE,
}

// GetSurfaceLevel/GetCubeMapSurface/GetVolumeLevel each return one
// reference. Keep that reference until the last operation on the object.
pub(super) struct Level {
    object: *mut c_void,
    release: usize,
}

impl Level {
    pub(super) fn object(&self) -> *mut c_void {
        self.object
    }
}

impl Drop for Level {
    fn drop(&mut self) {
        unsafe { crate::call_guest8(self.release, self.object as u64, 0, 0, 0, 0, 0, 0, 0) };
    }
}

/// Invoke a checked slot-18 getter on the corresponding texture.
pub(super) unsafe fn acquire_level(
    getter: usize,
    texture: *mut c_void,
    kind: Kind,
    face: u32,
    index: u32,
) -> Result<Level, HRESULT> {
    let mut object = null_mut::<c_void>();
    let out = addr_of_mut!(object) as u64;
    let (a, b, c) = match kind {
        Kind::Cube if face < 6 => (face as u64, index as u64, out),
        Kind::Texture | Kind::Volume if face == 0 => (index as u64, out, 0),
        _ => return Err(D3DERR_INVALIDCALL),
    };
    let hr = crate::call_guest8(getter, texture as u64, a, b, c, 0, 0, 0, 0) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    let release = checked_method(object, 2)?;
    Ok(Level { object, release })
}

pub(super) unsafe fn level_count(texture: *mut c_void) -> Result<u32, HRESULT> {
    let method = checked_method(texture, 13)?;
    let levels = crate::call_guest8(method, texture as u64, 0, 0, 0, 0, 0, 0, 0) as u32;
    // The longest possible mip chain for UINT dimensions has 32 levels.
    if levels == 0 || levels > u32::BITS {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(levels)
}

pub(super) unsafe fn describe_level(
    texture: *mut c_void,
    kind: Kind,
    source: u32,
) -> Result<([u32; 3], u32), HRESULT> {
    let get = checked_method(texture, 17)?;
    let mut vol = D3DVOLUME_DESC::default();
    let mut surf = D3DSURFACE_DESC::default();
    let output = if kind == Kind::Volume {
        addr_of_mut!(vol) as u64
    } else {
        addr_of_mut!(surf) as u64
    };
    let hr =
        crate::call_guest8(get, texture as u64, source as u64, output, 0, 0, 0, 0, 0) as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    let dims = if kind == Kind::Volume {
        [vol.width, vol.height, vol.depth]
    } else {
        [surf.width, surf.height, 1]
    };
    if dims.contains(&0) || (kind == Kind::Cube && surf.width != surf.height) {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok((
        dims,
        if kind == Kind::Volume {
            vol.format
        } else {
            surf.format
        },
    ))
}

unsafe fn format_and_caps(
    device: *mut c_void,
    kind: Kind,
    usage: u32,
    format: u32,
) -> Result<(u32, D3DCAPS9), HRESULT> {
    let mut parent = null_mut::<c_void>();
    query(device, 6, addr_of_mut!(parent) as u64, 0)?; // GetDirect3D adds a reference.
    let release = checked_method(parent, 2)?;
    let result = (|| {
        let mut params = D3DDEVICE_CREATION_PARAMETERS {
            adapter_ordinal: 0,
            device_type: 0,
            focus_window: null_mut(),
            behavior_flags: 0,
        };
        let mut mode = D3DDISPLAYMODE::default();
        query(device, 9, addr_of_mut!(params) as u64, 0)?;
        query(device, 8, 0, addr_of_mut!(mode) as u64)?;
        let check = checked_method(parent, 10)?;
        let chosen = choose_format(format, |candidate| {
            let hr = crate::call_guest8(
                check,
                parent as u64,
                params.adapter_ordinal as u64,
                params.device_type as u64,
                mode.format as u64,
                usage as u64,
                kind as u64,
                candidate as u64,
                0,
            ) as HRESULT;
            hr >= 0
        })?;
        Ok((chosen, device_caps(device)?))
    })();
    crate::call_guest8(release, parent as u64, 0, 0, 0, 0, 0, 0, 0);
    result
}

fn round_pow2(n: u32) -> u32 {
    n.checked_next_power_of_two().unwrap_or(u32::MAX)
}

fn fit_axis(n: u32, block: u32, pow2: bool, limit: u32) -> u32 {
    // Saturate at the largest DWORD before applying device limits. Rounding
    // near D3DX_DEFAULT must not wrap a large dimension to zero.
    let aligned = n.checked_next_multiple_of(block).unwrap_or(u32::MAX);
    (if pow2 { round_pow2(aligned) } else { aligned }).min(limit)
}

// Keep omitted dimensions distinct from zero and D3DX_DEFAULT. A missing
// dimension can affect the other dimension and the maximum mip count.
fn fit(
    kind: Kind,
    dims: [Option<u32>; 3],
    levels: u32,
    usage: u32,
    format: u32,
    caps: &D3DCAPS9,
) -> Result<[u32; 5], HRESULT> {
    let tc = caps.texture_caps;
    let [width, height, depth] = dims;
    let missing = if kind == Kind::Volume { DEFAULT } else { 1 };
    let mut w = width.unwrap_or(missing).max(1);
    let mut h = height.unwrap_or(missing).max(1);
    let mut d = 1;
    if kind == Kind::Cube {
        let mut edge = match width {
            None | Some(0 | DEFAULT) => 256,
            Some(n) => n,
        };
        if tc & CUBEMAP_POW2 != 0 {
            edge = round_pow2(edge);
        }
        (w, h) = (edge, edge);
    } else {
        match (w, h) {
            (DEFAULT, DEFAULT) => (w, h) = (256, 256),
            (DEFAULT, _) => w = if height.is_some() { h } else { 256 },
            (_, DEFAULT) => h = if width.is_some() { w } else { 256 },
            _ => {}
        }
    }
    let (bw, bh) = blocks(format);
    w = fit_axis(w, bw, tc & POW2 != 0, caps.max_texture_width);
    h = fit_axis(h, bh, tc & POW2 != 0, caps.max_texture_height);
    if kind == Kind::Cube || tc & SQUAREONLY != 0 {
        let edge = w
            .max(h)
            .min(caps.max_texture_width)
            .min(caps.max_texture_height);
        (w, h) = (edge, edge);
    }
    if kind == Kind::Volume {
        d = match depth {
            None | Some(0 | DEFAULT) => 1,
            Some(n) => n,
        };
        let limit = caps.max_volume_extent;
        [w, h, d] = [w, h, d].map(|n| fit_axis(n, 1, tc & VOLUMEMAP_POW2 != 0, limit));
    }
    if w == 0 || h == 0 || d == 0 {
        return Err(D3DERR_NOTAVAILABLE);
    }
    let levels = if (kind == Kind::Cube && tc & MIPCUBEMAP == 0)
        || (kind == Kind::Volume && tc & MIPVOLUMEMAP == 0)
    {
        1
    } else if usage & AUTOGENMIPMAP != 0 {
        if levels > 1 {
            0
        } else {
            levels
        }
    } else {
        let max_levels = if kind == Kind::Texture && width.is_none() && height.is_none() {
            9 // 256x256
        } else {
            u32::BITS - w.max(h).max(d).leading_zeros()
        };
        if levels == 0 {
            max_levels
        } else {
            levels.min(max_levels)
        }
    };
    Ok([w, h, d, levels, format])
}

pub(super) unsafe fn requirements(
    device: *mut c_void,
    kind: Kind,
    values: [Option<u32>; 5],
    usage: u32,
    pool: u32,
) -> Result<[u32; 5], HRESULT> {
    let [width, height, depth, levels, format] = values;
    let usage = if usage == DEFAULT { 0 } else { usage };
    if device.is_null() || usage & BUFFER_USAGE != 0 || pool > 3 {
        return Err(D3DERR_INVALIDCALL);
    }
    if kind != Kind::Texture {
        let required = if kind == Kind::Cube {
            CUBEMAP
        } else {
            VOLUMEMAP
        };
        if device_caps(device)?.texture_caps & required == 0 {
            return Err(D3DERR_NOTAVAILABLE);
        }
    }
    let (format, caps) = format_and_caps(device, kind, usage, format.unwrap_or(0))?;
    fit(
        kind,
        [width, height, depth],
        levels.unwrap_or(0),
        usage,
        format,
        &caps,
    )
}

unsafe fn check(
    device: *mut c_void,
    kind: Kind,
    fields: [*mut u32; 5],
    usage: u32,
    pool: u32,
) -> HRESULT {
    let mut values = [None; 5];
    for (field, value) in fields.into_iter().zip(&mut values) {
        if !field.is_null() {
            if inaccessible(field as usize, 4, false).is_some()
                || inaccessible(field as usize, 4, true).is_some()
            {
                return D3DERR_INVALIDCALL;
            }
            *value = Some(field.read_unaligned());
        }
    }
    let result = match requirements(device, kind, values, usage, pool) {
        Ok(result) => result,
        Err(hr) => return hr,
    };
    // The callbacks can re-enter the runtime. Recheck all destinations
    // before publishing any values.
    if fields
        .iter()
        .any(|&field| !field.is_null() && inaccessible(field as usize, 4, true).is_some())
    {
        return D3DERR_INVALIDCALL;
    }
    for (field, value) in fields.into_iter().zip(result) {
        if !field.is_null() {
            field.write_unaligned(value);
        }
    }
    S_OK
}

pub(super) unsafe fn check_texture(
    device: *mut c_void,
    width: *mut u32,
    height: *mut u32,
    levels: *mut u32,
    usage: u32,
    format: *mut u32,
    pool: u32,
) -> HRESULT {
    check(
        device,
        Kind::Texture,
        [width, height, null_mut(), levels, format],
        usage,
        pool,
    )
}

pub(super) unsafe fn check_volume(
    device: *mut c_void,
    width: *mut u32,
    height: *mut u32,
    depth: *mut u32,
    levels: *mut u32,
    usage: u32,
    format: *mut u32,
    pool: u32,
) -> HRESULT {
    check(
        device,
        Kind::Volume,
        [width, height, depth, levels, format],
        usage,
        pool,
    )
}

pub(super) unsafe fn check_cube(
    device: *mut c_void,
    size: *mut u32,
    levels: *mut u32,
    usage: u32,
    format: *mut u32,
    pool: u32,
) -> HRESULT {
    check(
        device,
        Kind::Cube,
        [size, null_mut(), null_mut(), levels, format],
        usage,
        pool,
    )
}

unsafe fn create(
    device: *mut c_void,
    kind: Kind,
    values: [u32; 5],
    usage: u32,
    pool: u32,
    out: *mut *mut c_void,
) -> Result<HRESULT, HRESULT> {
    if !writable_output(out) {
        return Err(D3DERR_INVALIDCALL);
    }
    let prepared = requirements(device, kind, values.map(Some), usage, pool)?;
    create_prepared(device, kind, prepared, usage, pool, out)
}

fn writable_output(out: *mut *mut c_void) -> bool {
    !out.is_null() && inaccessible(out as usize, size_of::<*mut c_void>(), true).is_none()
}

// An embedder with only an eight-slot dispatcher cannot supply the
// trailing pSharedHandle for two of the create methods. A missing call
// must remain distinguishable from a completed call returning D3D_OK.
fn creation_status(kind: Kind, result: Option<u64>) -> Result<HRESULT, HRESULT> {
    let Some(result) = result else {
        let (api, arity) = match kind {
            Kind::Texture => ("D3DXCreateTexture", 9),
            Kind::Cube => ("D3DXCreateCubeTexture", 8),
            Kind::Volume => ("D3DXCreateVolumeTexture", 10),
        };
        log::warn!("{api} cannot dispatch a {arity}-slot IDirect3DDevice9 callback");
        return Err(D3DERR_NOTAVAILABLE);
    };
    let hr = result as HRESULT;
    if hr < 0 {
        Err(hr)
    } else {
        Ok(hr)
    }
}

/// Callers have resolved the dimensions and format via requirements().
/// Dispatch those values without issuing a second round of guest queries
/// that could invalidate size or exact-format checks.
pub(super) unsafe fn create_prepared(
    device: *mut c_void,
    kind: Kind,
    values: [u32; 5],
    usage: u32,
    pool: u32,
    out: *mut *mut c_void,
) -> Result<HRESULT, HRESULT> {
    if !writable_output(out) {
        return Err(D3DERR_INVALIDCALL);
    }
    let [width, height, depth, levels, format] = values.map(u64::from);
    let this = device as u64;
    let mut texture = null_mut::<c_void>();
    let output = addr_of_mut!(texture) as u64;
    let usage = usage as u64;
    let pool = pool as u64;
    // The final slot is always an explicit NULL pSharedHandle, including on
    // the 9- and 10-argument calls that exceed the ordinary dispatcher.
    let result = match kind {
        Kind::Texture => crate::call_guest9(
            checked_method(device, 23)?,
            [this, width, height, levels, usage, format, pool, output, 0],
        ),
        Kind::Volume => crate::call_guest10(
            checked_method(device, 24)?,
            [
                this, width, height, depth, levels, usage, format, pool, output, 0,
            ],
        ),
        Kind::Cube => Some(crate::call_guest8(
            checked_method(device, 25)?,
            this,
            width,
            levels,
            usage,
            format,
            pool,
            output,
            0,
        )),
    };
    let hr = creation_status(kind, result)?;
    if texture.is_null() {
        return Err(D3DERR_INVALIDCALL);
    }
    if !writable_output(out) {
        let release = checked_method(texture, 2)?;
        crate::call_guest8(release, texture as u64, 0, 0, 0, 0, 0, 0, 0);
        return Err(D3DERR_INVALIDCALL);
    }
    out.write_unaligned(texture);
    Ok(hr)
}

pub(super) unsafe fn create_texture(
    device: *mut c_void,
    width: u32,
    height: u32,
    levels: u32,
    usage: u32,
    format: u32,
    pool: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    create(
        device,
        Kind::Texture,
        [width, height, 1, levels, format],
        usage,
        pool,
        out,
    )
    .unwrap_or_else(|hr| hr)
}

pub(super) unsafe fn create_volume(
    device: *mut c_void,
    width: u32,
    height: u32,
    depth: u32,
    levels: u32,
    usage: u32,
    format: u32,
    pool: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    create(
        device,
        Kind::Volume,
        [width, height, depth, levels, format],
        usage,
        pool,
        out,
    )
    .unwrap_or_else(|hr| hr)
}

pub(super) unsafe fn create_cube(
    device: *mut c_void,
    size: u32,
    levels: u32,
    usage: u32,
    format: u32,
    pool: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    create(
        device,
        Kind::Cube,
        [size, size, 1, levels, format],
        usage,
        pool,
        out,
    )
    .unwrap_or_else(|hr| hr)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::E_FAIL;

    #[test]
    fn format_selection_observes_channel_costs_replacements_and_stable_ties() {
        let select = |code, enabled: &[u32]| choose_format(code, |f| enabled.contains(&f));
        for f in FORMATS {
            assert_eq!(select(f.code, &[f.code]), Ok(f.code));
        }
        assert_eq!(select(0, &[21, 22]), Ok(21));
        assert_eq!(select(DEFAULT, &[32, 22]), Ok(32));
        assert_eq!(select(20, &[21, 22, 33]), Ok(22));
        assert_eq!(select(27, &[23, 24, 21]), Ok(24));
        assert_eq!(select(27, &[23, 20]), Ok(23));
        assert_eq!(select(29, &[21, 26]), Ok(21));
        assert_eq!(select(41, &[21, 22]), Ok(21));
        assert_eq!(select(D3DFMT_L8, &[21, 22]), Ok(22));
        assert_eq!(select(D3DFMT_L16, &[21, 35, 36]), Ok(36));
        assert_eq!(select(D3DFMT_L16, &[21, 35, 31]), Ok(35));
        assert_eq!(select(A4L4, &[21, 26]), Ok(26));
        assert_eq!(select(CXV8U8, &[X8L8V8U8, V8U8]), Ok(X8L8V8U8));
        assert_eq!(select(CXV8U8, &[21, V8U8]), Ok(V8U8));
        assert_eq!(select(D3DFMT_DXT5, &[21, 22]), Ok(21));
        assert_eq!(select(21, &[22, 20]), Err(D3DERR_NOTAVAILABLE));
        assert_eq!(select(21, &[]), Err(D3DERR_NOTAVAILABLE));
    }

    fn capabilities() -> D3DCAPS9 {
        D3DCAPS9 {
            texture_caps: CUBEMAP | VOLUMEMAP | MIPCUBEMAP | MIPVOLUMEMAP,
            max_texture_width: 4096,
            max_texture_height: 2048,
            max_volume_extent: 512,
            dev_caps2: 1,
            max_streams: 16,
            ..D3DCAPS9::default()
        }
    }

    #[test]
    fn dimensions_apply_block_and_power_of_two_alignment_before_caps_and_mips() {
        let mut caps = capabilities();
        for (w, h, fmt, expected) in [
            (DEFAULT, DEFAULT, 21, [256, 256, 1, 9, 21]),
            (DEFAULT, 63, 21, [63, 63, 1, 6, 21]),
            (0, DEFAULT, 21, [1, 1, 1, 1, 21]),
            (64, 63, 21, [64, 63, 1, 7, 21]),
            (284, 137, 21, [284, 137, 1, 9, 21]),
            (2, 9, D3DFMT_DXT1, [4, 12, 1, 4, D3DFMT_DXT1]),
            (5, 9, RGBG, [6, 9, 1, 4, RGBG]),
            (
                DEFAULT - 1,
                DEFAULT - 2,
                D3DFMT_DXT5,
                [4096, 2048, 1, 13, D3DFMT_DXT5],
            ),
        ] {
            let dims = [Some(w), Some(h), None];
            assert_eq!(fit(Kind::Texture, dims, 20, 0, fmt, &caps), Ok(expected));
        }
        for (levels, expected) in [(0, 0), (1, 1), (2, 0), (DEFAULT, 0)] {
            let result = fit(Kind::Texture, [None; 3], levels, AUTOGENMIPMAP, 21, &caps).unwrap();
            assert_eq!(result[3], expected);
        }
        caps.texture_caps |= POW2 | SQUAREONLY;
        let result = fit(
            Kind::Texture,
            [Some(2), Some(9), None],
            0,
            0,
            D3DFMT_DXT5,
            &caps,
        );
        assert_eq!(result, Ok([16, 16, 1, 5, D3DFMT_DXT5]));
        caps.texture_caps = CUBEMAP | CUBEMAP_POW2 | VOLUMEMAP | VOLUMEMAP_POW2;
        assert_eq!(
            fit(Kind::Cube, [Some(284), None, None], 9, 0, 21, &caps),
            Ok([512, 512, 1, 1, 21])
        );
        let dims = [Some(284), Some(143), Some(55)];
        assert_eq!(
            fit(Kind::Volume, dims, 20, 0, 21, &caps),
            Ok([512, 256, 64, 1, 21])
        );
        caps.texture_caps |= MIPVOLUMEMAP;
        assert_eq!(
            fit(Kind::Volume, dims, 20, 0, 21, &caps),
            Ok([512, 256, 64, 10, 21])
        );
        let dims = [Some(3), Some(1), Some(DEFAULT - 1)];
        assert_eq!(
            fit(Kind::Volume, dims, 20, 0, 21, &caps),
            Ok([4, 1, 512, 10, 21])
        );
        assert_eq!(
            fit(Kind::Volume, [None; 3], 0, 0, 21, &caps),
            Ok([256, 256, 1, 9, 21])
        );
        caps.max_volume_extent = 0;
        assert_eq!(
            fit(Kind::Volume, dims, 1, 0, 21, &caps),
            Err(D3DERR_NOTAVAILABLE)
        );
    }

    // Separate caller-owned device and IDirect3D9 objects. Track the
    // AddRef/Release pair and record the actual slots passed by the shim.
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Parent {
        vt: *const usize,
        accepted: [u32; 3],
        last: [u64; 6],
        checked: usize,
        refs: i32,
        released: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Device {
        vt: *const usize,
        parent: *mut Parent,
        caps: D3DCAPS9,
        fail: usize,
        empty: bool,
        created: [u64; 9],
    }

    unsafe extern "win64" fn release(
        this: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let obj = this as *mut Parent;
        let mut state = obj.read_unaligned();
        state.refs -= 1;
        state.released += 1;
        obj.write_unaligned(state);
        state.refs as u64
    }

    unsafe extern "win64" fn check_format(
        this: u64,
        adapter: u64,
        dev_type: u64,
        display: u64,
        usage: u64,
        kind: u64,
        format: u64,
        _: u64,
    ) -> u64 {
        let obj = this as *mut Parent;
        let mut state = obj.read_unaligned();
        state.checked += 1;
        state.last = [adapter, dev_type, display, usage, kind, format];
        obj.write_unaligned(state);
        if state.accepted.contains(&(format as u32)) {
            0
        } else {
            D3DERR_NOTAVAILABLE as u32 as u64
        }
    }

    unsafe extern "win64" fn method<const SLOT: usize>(
        this: u64,
        a: u64,
        b: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let state = (this as *const Device).read_unaligned();
        if SLOT == state.fail {
            return E_FAIL as u32 as u64;
        }
        match SLOT {
            6 => {
                let mut parent = state.parent.read_unaligned();
                parent.refs += 1;
                state.parent.write_unaligned(parent);
                (a as *mut *mut Parent).write_unaligned(state.parent);
            }
            7 => (a as *mut D3DCAPS9).write_unaligned(state.caps),
            8 if a == 0 => (b as *mut D3DDISPLAYMODE).write_unaligned(D3DDISPLAYMODE {
                format: 22,
                ..D3DDISPLAYMODE::default()
            }),
            9 => (a as *mut D3DDEVICE_CREATION_PARAMETERS).write_unaligned(
                D3DDEVICE_CREATION_PARAMETERS {
                    adapter_ordinal: 7,
                    device_type: 2,
                    focus_window: null_mut(),
                    behavior_flags: 0,
                },
            ),
            _ => return E_FAIL as u64,
        }
        0
    }

    unsafe fn created(this: u64, output: u64, args: [u64; 9]) -> u64 {
        let obj = this as *mut Device;
        let mut state = obj.read_unaligned();
        state.created = args;
        obj.write_unaligned(state);
        if args[0] == state.fail as u64 || output == 0 {
            return E_FAIL as u32 as u64;
        }
        if !state.empty {
            (output as *mut *mut c_void).write_unaligned(this as *mut c_void);
        }
        0
    }

    unsafe extern "win64" fn texture(
        this: u64,
        w: u64,
        h: u64,
        l: u64,
        u: u64,
        f: u64,
        p: u64,
        out: u64,
        shared: u64,
    ) -> u64 {
        created(this, out, [23, w, h, 1, l, u, f, p, shared])
    }

    unsafe extern "win64" fn volume(
        this: u64,
        w: u64,
        h: u64,
        d: u64,
        l: u64,
        u: u64,
        f: u64,
        p: u64,
        out: u64,
        shared: u64,
    ) -> u64 {
        created(this, out, [24, w, h, d, l, u, f, p, shared])
    }

    unsafe extern "win64" fn cube(
        this: u64,
        s: u64,
        l: u64,
        u: u64,
        f: u64,
        p: u64,
        out: u64,
        shared: u64,
    ) -> u64 {
        created(this, out, [25, s, s, 1, l, u, f, p, shared])
    }

    fn fixture(test: impl FnOnce(*mut c_void, *mut Parent)) {
        let mut methods = [0; 11];
        methods[2] = release as *const () as usize;
        methods[10] = check_format as *const () as usize;
        let methods = crate::com::register_vtable(methods);
        let mut parent = Parent {
            vt: methods.as_ptr(),
            accepted: [21, 22, D3DFMT_DXT1],
            ..Parent::default()
        };
        let mut slots = [0; 26];
        slots[6] = method::<6> as *const () as usize;
        slots[7] = method::<7> as *const () as usize;
        slots[8] = method::<8> as *const () as usize;
        slots[9] = method::<9> as *const () as usize;
        slots[23] = texture as *const () as usize;
        slots[24] = volume as *const () as usize;
        slots[25] = cube as *const () as usize;
        let slots = crate::com::register_vtable(slots);
        let mut bytes = [0xabu8; size_of::<Device>() + 2];
        let dev = bytes.as_mut_ptr().wrapping_add(1).cast::<Device>();
        unsafe {
            dev.write_unaligned(Device {
                vt: slots.as_ptr(),
                parent: addr_of_mut!(parent),
                caps: capabilities(),
                ..Device::default()
            });
        }
        test(dev.cast(), addr_of_mut!(parent));
        assert_eq!(parent.refs, 0);
        assert_eq!((bytes[0], bytes[bytes.len() - 1]), (0xab, 0xab));
    }

    #[test]
    fn checks_resolve_optional_unaligned_fields_through_device_and_adapter() {
        fixture(|device, parent| unsafe {
            let n = null_mut();
            assert_eq!(driver_level(device), 900);
            assert_eq!(check_texture(device, n, n, n, DEFAULT, n, 0), S_OK);
            assert_eq!(parent.read_unaligned().last, [7, 2, 22, 0, 3, 21]);
            let mut bytes = [0xceu8; 22];
            let w = bytes.as_mut_ptr().add(1).cast::<u32>();
            let (h, d, l, f) = (w.add(1), w.add(2), w.add(3), w.add(4));
            let values = w.cast::<[u32; 5]>();
            values.write_unaligned([2, 9, 77, 0, D3DFMT_DXT1]);
            assert_eq!(check_texture(device, w, h, l, 1, f, 1), S_OK);
            assert_eq!(values.read_unaligned(), [4, 12, 77, 4, D3DFMT_DXT1]);
            assert_eq!(
                parent.read_unaligned().last,
                [7, 2, 22, 1, 3, D3DFMT_DXT1 as u64]
            );
            values.write_unaligned([2, 2, 77, 0, D3DFMT_DXT5]);
            assert_eq!(check_texture(device, w, h, l, 0, f, 0), S_OK);
            assert_eq!(values.read_unaligned(), [2, 2, 77, 2, 21]);
            assert!(parent.read_unaligned().checked > 4);
            l.write_unaligned(0);
            assert_eq!(check_texture(device, n, n, l, 0, n, 2), S_OK);
            assert_eq!(l.read_unaligned(), 9);
            values.write_unaligned([0, 0, 0, 0, DEFAULT]);
            assert_eq!(check_cube(device, w, l, 0, f, 3), S_OK);
            assert_eq!(values.read_unaligned(), [256, 0, 0, 9, 21]);
            assert_eq!(parent.read_unaligned().last, [7, 2, 22, 0, 5, 21]);
            values.write_unaligned([DEFAULT, 64, 511, 11, 21]);
            assert_eq!(check_volume(device, w, h, d, l, 0, f, 0), S_OK);
            assert_eq!(values.read_unaligned(), [64, 64, 511, 9, 21]);
            assert_eq!(parent.read_unaligned().last, [7, 2, 22, 0, 4, 21]);
            assert_eq!(parent.read_unaligned().released, 6);
            assert_eq!((bytes[0], bytes[21]), (0xce, 0xce));
        });
    }

    #[test]
    fn driver_level_requires_stream_offset_instead_of_guessing_from_unrelated_caps() {
        fixture(|device, _| unsafe {
            let dev = device.cast::<Device>();
            let mut state = dev.read_unaligned();
            for (caps, level) in [(0, 0), (2, 0), (0xffff_fffe, 0), (1, 900), (3, 900)] {
                state.caps.dev_caps2 = caps;
                dev.write_unaligned(state);
                assert_eq!(driver_level(device), level);
            }
            state.fail = 7;
            dev.write_unaligned(state);
            assert_eq!(driver_level(device), 0);
        });
    }

    #[test]
    fn errors_preserve_outputs_and_balance_acquired_references() {
        fixture(|device, parent| unsafe {
            let n = null_mut();
            let dev = device.cast::<Device>();
            let mut w = DEFAULT;
            let mut f = D3DFMT_A8R8G8B8;
            assert_eq!(driver_level(null_mut()), 0);
            assert_eq!(
                check_texture(null_mut(), n, n, n, 0, n, 0),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                check_texture(device, usize::MAX as *mut _, n, n, 0, n, 0),
                D3DERR_INVALIDCALL
            );
            for usage in [8, 32, 64, 128, 256] {
                assert_eq!(
                    check_texture(device, &mut w, n, n, usage, n, 0),
                    D3DERR_INVALIDCALL
                );
            }
            assert_eq!(
                check_texture(device, &mut w, n, n, 0, n, 4),
                D3DERR_INVALIDCALL
            );
            let mut state = dev.read_unaligned();
            state.caps.texture_caps = 0;
            state.caps.dev_caps2 = 0;
            dev.write_unaligned(state);
            assert_eq!(driver_level(device), 0);
            assert_eq!(check_cube(device, &mut w, n, 0, n, 0), D3DERR_NOTAVAILABLE);
            assert_eq!(
                check_volume(device, &mut w, n, n, n, 0, n, 0),
                D3DERR_NOTAVAILABLE
            );
            assert_eq!(parent.read_unaligned().released, 0);
            for (slot, expected) in [
                (6, E_FAIL),
                (9, E_FAIL),
                (8, E_FAIL),
                (7, D3DERR_INVALIDCALL),
            ] {
                state.fail = slot;
                dev.write_unaligned(state);
                assert_eq!(check_texture(device, &mut w, n, n, 0, &mut f, 0), expected);
                assert_eq!(parent.read_unaligned().refs, 0);
            }
            assert_eq!(driver_level(device), 0);
            state.fail = 0;
            dev.write_unaligned(state);
            let mut provider = parent.read_unaligned();
            provider.accepted = [0; 3];
            parent.write_unaligned(provider);
            assert_eq!(
                check_texture(device, &mut w, n, n, 0, &mut f, 0),
                D3DERR_NOTAVAILABLE
            );
            assert_eq!(parent.read_unaligned().released, 4);
            assert_eq!((w, f), (DEFAULT, D3DFMT_A8R8G8B8));
        });
    }

    #[test]
    fn missing_wide_callbacks_do_not_masquerade_as_successful_texture_creation() {
        for kind in [Kind::Texture, Kind::Volume] {
            assert_eq!(creation_status(kind, None), Err(D3DERR_NOTAVAILABLE));
            assert_eq!(creation_status(kind, Some(0xffff_ffff_0000_0000)), Ok(S_OK));
            assert_eq!(
                creation_status(kind, Some(E_FAIL as u32 as u64)),
                Err(E_FAIL)
            );
        }
    }

    #[test]
    fn creation_passes_all_device_slots_including_explicit_null_shared_handle() {
        fixture(|device, parent| unsafe {
            let dev = device.cast::<Device>();
            let mut bytes = [0xccu8; 10];
            let out = bytes.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                create_texture(device, 2, 9, 0, 1, D3DFMT_DXT1, 2, out),
                S_OK
            );
            assert_eq!(out.read_unaligned(), device);
            assert_eq!(
                dev.read_unaligned().created,
                [23, 4, 12, 1, 4, 1, D3DFMT_DXT1 as u64, 2, 0]
            );
            out.write_unaligned(null_mut());
            assert_eq!(
                create_volume(device, DEFAULT, 17, 55, 99, 0, 20, 3, out),
                S_OK
            );
            assert_eq!(out.read_unaligned(), device);
            assert_eq!(
                dev.read_unaligned().created,
                [24, 17, 17, 55, 6, 0, 22, 3, 0]
            );
            out.write_unaligned(null_mut());
            assert_eq!(
                create_cube(device, 63, 3, AUTOGENMIPMAP, DEFAULT, 1, out),
                S_OK
            );
            assert_eq!(out.read_unaligned(), device);
            assert_eq!(
                dev.read_unaligned().created,
                [25, 63, 63, 1, 0, AUTOGENMIPMAP as u64, 21, 1, 0]
            );
            assert_eq!(parent.read_unaligned().released, 3);
            assert_eq!((bytes[0], bytes[9]), (0xcc, 0xcc));
        });
    }

    #[test]
    fn creation_requires_writable_output_and_propagates_callback_failures() {
        fixture(|device, parent| unsafe {
            let dev = device.cast::<Device>();
            let mut out = device;
            assert_eq!(
                create_texture(device, 1, 1, 1, 0, 21, 1, null_mut()),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                create_volume(device, 1, 1, 1, 1, 0, 21, 1, usize::MAX as *mut _),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                create_cube(device, 1, 1, 8, 21, 1, &mut out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(parent.read_unaligned().released, 0);
            let mut state = dev.read_unaligned();
            state.fail = 24;
            dev.write_unaligned(state);
            assert_eq!(
                create_volume(device, 1, 1, 1, 1, 0, 21, 1, &mut out),
                E_FAIL
            );
            state.fail = 0;
            state.empty = true;
            dev.write_unaligned(state);
            assert_eq!(
                create_cube(device, 1, 1, 0, 21, 1, &mut out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(out, device);
            assert_eq!(parent.read_unaligned().released, 2);
        });
    }
}
