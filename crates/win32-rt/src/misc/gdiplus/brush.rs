//! GDI+ brush ownership and per-draw coordinate conversion. Based on
//! Wine 12.0-rc2 dlls/gdiplus/{brush,graphics,pen}.c. Copyright (C) 2007
//! Google (Evan Stade), 2003-2004, 2007 Novell, Inc. (Ravindra) and the Wine
//! authors. SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::misc::gdi32::guest_buffer;

#[derive(Clone)]
pub(super) enum GpBrushObj {
    Solid(u32),
    Hatch(line::Hatch),
    Texture(texture::Texture),
    Gradient(gradient::Gradient),
    Line(line::Line),
}

pub(super) unsafe fn insert_brush(value: GpBrushObj, out: *mut *mut c_void) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let h = NEXT_BRUSH.fetch_add(8, Ordering::Relaxed);
    brushes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(h, value);
    out.write_unaligned(h as *mut c_void);
    STATUS_OK
}

pub(super) fn snapshot_brush(h: *mut c_void) -> Result<GpBrushObj, GpStatus> {
    if !is_initialized() {
        return Err(STATUS_GDIPLUS_NOT_INITIALIZED);
    }
    brushes()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(h as usize))
        .cloned()
        .ok_or(STATUS_INVALID_PARAMETER)
}

// Resolve state and validate transforms before acquiring a destination pixel
// buffer. This snapshot may be used for paths, pens, text and rectangular fills.
pub(super) struct Sampler<'a> {
    brush: &'a GpBrushObj,
    inverse: [f32; 6],
    origin: (i32, i32),
    nearest: bool,
    half: bool,
    filtered: Option<sampling::Filter<'a>>,
}

impl GpBrushObj {
    pub(super) fn kind(&self) -> u32 {
        match self {
            Self::Solid(_) => 0,
            Self::Hatch(_) => 1,
            Self::Texture(_) => 2,
            Self::Gradient(_) => 3,
            Self::Line(_) => 4,
        }
    }

    pub(super) fn sampler(&self, g: &GpGraphicsObj) -> Result<Sampler<'_>, GpStatus> {
        let transformed = match self {
            Self::Line(b) => Some(b.is_invertible()),
            Self::Texture(b) => Some(b.is_invertible()),
            Self::Gradient(b) => Some(b.is_invertible()),
            Self::Hatch(_) | Self::Solid(_) => None,
        };
        let mut inverse = g.device_transform();
        if let Some(valid) = transformed {
            if !valid || !matrix_invert_arr(&mut inverse) || !inverse.iter().all(|v| v.is_finite())
            {
                return Err(STATUS_INVALID_PARAMETER);
            }
        }
        let filtered = match self {
            Self::Texture(texture) if matches!(g.interpolation_mode, 4 | 6 | 7) => {
                Some(texture.filter(&mut inverse, g.interpolation_mode)?)
            }
            _ => None,
        };
        Ok(Sampler {
            brush: self,
            filtered,
            inverse,
            origin: g.origin,
            nearest: g.interpolation_mode == INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            half: matches!(g.pixel_offset, 2 | 4),
        })
    }
}

impl Sampler<'_> {
    pub(super) fn at(&self, x: i32, y: i32) -> u32 {
        match self.brush {
            GpBrushObj::Solid(color) => *color,
            GpBrushObj::Hatch(b) => b.sample(
                (x.wrapping_sub(self.origin.0) & 7) as f32,
                (y.wrapping_sub(self.origin.1) & 7) as f32,
            ),
            GpBrushObj::Line(b) => {
                let (x, y) = matrix_transform_pt(&self.inverse, x as f32, y as f32);
                b.sample(x, y)
            }
            GpBrushObj::Gradient(b) => {
                let (x, y) = matrix_transform_pt(&self.inverse, x as f32, y as f32);
                b.sample(x, y)
            }
            GpBrushObj::Texture(b) => {
                let (x, y) = matrix_transform_pt(&self.inverse, x as f32, y as f32);
                match &self.filtered {
                    Some(filter) => filter.at(x + 0.5, y + 0.5),
                    None => b.sample(x, y, self.nearest, self.half),
                }
            }
        }
    }
}
