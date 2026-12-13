//! Storage layout and NO3D capability checks. Format IDs are WineD3D's
//! private enum from Wine 12 include/wine/wined3d.h, not DXGI_FORMAT.
//! See dlls/wined3d/{directx,utils}.c (LGPL-2.1-or-later).
use super::*;

pub(super) const BGRA: u32 = 118;
pub(super) const BGRX: u32 = 119;
pub(super) const RGBA: u32 = 58;
pub(super) const RGB565: u32 = 116;
pub(super) const P8: u32 = 10;
pub(super) const A8: u32 = 95;
pub(super) const NV12: u32 = u32::from_le_bytes(*b"NV12");
pub(super) const YV12: u32 = u32::from_le_bytes(*b"YV12");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Layout {
    pub bw: u32,
    pub bh: u32,
    pub bytes: u32,
    pub planar: bool,
    pub yv12: bool,
}

impl Layout {
    pub fn pitches(self, w: u32, h: u32, align: u32) -> Option<(u32, u32)> {
        if !align.is_power_of_two() {
            return None;
        }
        let row = w
            .div_ceil(self.bw)
            .checked_mul(self.bytes)?
            .checked_add(align - 1)?
            & !(align - 1);
        let mut size = row.checked_mul(h.div_ceil(self.bh))?;
        if self.planar {
            size = size.checked_add(size / 2)?;
        }
        Some((row, size))
    }
}

pub(super) fn layout(format: u32) -> Option<Layout> {
    let (bw, bh, bytes) = match format {
        1 => (1, 1, 3),
        4 | 10 | 11 | 13 | 90..=95 | 100 | NV12 | YV12 => (1, 1, 1),
        2 | 3 | 5 | 6 | 9 | 12 | 14 | 21 | 23 | 26 | 28 | 78..=89 | 116 | 117 => (1, 1, 2),
        7 | 8 | 15..=20 | 22 | 24 | 25 | 27 | 51..=77 | 97 | 118..=123 => (1, 1, 4),
        29..=32 => (1, 1, 16),
        33..=36 => (1, 1, 12),
        37..=50 => (1, 1, 8),
        98 | 99 => (2, 1, 4),
        101..=103 | 110..=112 => (4, 4, 8),
        104..=109 | 113..=115 | 124..=129 => (4, 4, 16),
        _ => match &format.to_le_bytes() {
            b"DXT1" | b"ATI1" => (4, 4, 8),
            b"DXT2" | b"DXT3" | b"DXT4" | b"DXT5" | b"ATI2" => (4, 4, 16),
            b"UYVY" | b"YUY2" | b"RGBG" | b"GRGB" => (2, 1, 4),
            b"NVHU" | b"NVHS" | b" R16" | b"AL16" => (1, 1, 2),
            b"INTZ" | b"NULL" => (1, 1, 4),
            b"MET1" => (1, 1, 1),
            _ => return None,
        },
    };
    Some(Layout {
        bw,
        bh,
        bytes,
        planar: matches!(format, 100 | NV12 | YV12),
        yv12: format == YV12,
    })
}

pub(super) fn blit_format(format: u32) -> bool {
    matches!(
        format,
        2..=8 | P8 | 39 | 52 | RGBA | 65 | A8 | RGB565 | 117 | BGRA | BGRX
    )
}

pub unsafe extern "win64" fn wined3d_calculate_format_pitch(
    adapter: usize,
    format: u32,
    width: u32,
) -> u32 {
    if !is::<Adapter>(adapter) {
        return 0;
    }
    layout(format)
        .and_then(|l| l.pitches(width, 1, 1))
        .map_or(0, |p| p.0)
}

pub unsafe extern "win64" fn wined3d_check_depth_stencil_match(
    adapter: usize,
    device_type: u32,
    _display: u32,
    target: u32,
    depth: u32,
) -> i32 {
    if !is::<Adapter>(adapter) || !(1..=4).contains(&device_type) || target == 0 || depth == 0 {
        return INVALID;
    }
    // The CPU backend exposes no hardware depth/stencil targets.
    NOT_AVAILABLE
}

pub unsafe extern "win64" fn wined3d_check_device_format(
    root: usize,
    adapter: usize,
    device_type: u32,
    _display: u32,
    usage: u32,
    bind: u32,
    kind: u32,
    format: u32,
) -> i32 {
    if !owns_adapter(root, adapter) || !(1..=4).contains(&device_type) || kind > 4 {
        return INVALID;
    }
    if layout(format).is_none() {
        return NOT_AVAILABLE;
    }
    match kind {
        3 if blit_format(format) && bind == 0 && usage == 0 => S_OK,
        1 if usage & !0x200 == 0 && bind & !3 == 0 => S_OK,
        0 | 2 | 4 if bind == 0 && usage == 0 => S_OK,
        _ => NOT_AVAILABLE,
    }
}

pub unsafe extern "win64" fn wined3d_check_device_format_conversion(
    out: usize,
    device_type: u32,
    source: u32,
    dest: u32,
) -> i32 {
    if !is::<Output>(out) || !(1..=4).contains(&device_type) {
        return INVALID;
    }
    if blit_format(source)
        && blit_format(dest)
        && !matches!(dest, P8 | A8)
        && (source == dest || (color_format(source) && color_format(dest)))
    {
        S_OK
    } else {
        NOT_AVAILABLE
    }
}

pub(super) fn color_format(format: u32) -> bool {
    matches!(format, BGRA | BGRX | RGBA | 7 | RGB565 | 2 | 117 | 3 | 6)
}

pub unsafe extern "win64" fn wined3d_check_device_multisample_type(
    adapter: usize,
    _device_type: u32,
    format: u32,
    _windowed: i32,
    samples: i32,
    quality: usize,
) -> i32 {
    if !is::<Adapter>(adapter)
        || format == 0
        || samples < 0
        || (quality != 0 && !output::<u32>(quality))
    {
        return INVALID;
    }
    if samples != 0 || layout(format).is_none() {
        return NOT_AVAILABLE;
    }
    write(quality, 1u32);
    S_OK
}

pub unsafe extern "win64" fn wined3d_check_device_type(
    root: usize,
    out: usize,
    device_type: u32,
    display: u32,
    backbuffer: u32,
    windowed: i32,
) -> i32 {
    if !owns_adapter(root, wined3d_output_get_adapter(out)) || !(1..=4).contains(&device_type) {
        return INVALID;
    }
    if !matches!(display, BGRX | RGB565 | 2 | 52) {
        return NOT_AVAILABLE;
    }
    if windowed == 0 && wined3d_output_get_mode_count(out, display, 0, 1) == 0 {
        return NOT_AVAILABLE;
    }
    let bb = if windowed != 0 && backbuffer == 0 {
        display
    } else {
        backbuffer
    };
    // CheckDeviceType requires render target support, unlike a plain surface.
    wined3d_check_device_format(
        root,
        wined3d_output_get_adapter(out),
        device_type,
        display,
        0,
        0x20,
        3,
        bb,
    )
}
