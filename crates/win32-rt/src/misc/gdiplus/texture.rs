//! Texture brushes, cached bitmaps and thumbnails adapted from Wine 12.0-rc2
//! dlls/gdiplus/{brush,image,graphics}.c and include/gdiplusflat.h.
//! Copyright (C) 2003-2004, 2007 Novell, Inc. (Ravindra),
//! 2007 Google (Evan Stade), 2012, 2016 Dmitry Timoshkov and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::gdi32::guest_buffer;

type Handle = *mut c_void;

// A texture or cache owns the pixels even when the source is an external,
// bottom-up scan0 buffer. Read it once per row, never once per drawn pixel.
struct Snapshot {
    width: u32,
    height: u32,
    xres: f32,
    yres: f32,
    format: PixelFormat,
    raw_format: [u8; 16],
    flags: u32,
    pixels: Vec<u32>,
    palette: palette::Palette,
    // Retain the original indices for GetTextureImage. Matching by color would
    // collapse distinct indices that share an entry.
    indices: Option<Vec<u8>>,
}

pub(super) fn zero_bytes(len: usize) -> Result<Vec<u8>, GpStatus> {
    if len > MAX_OWNED_BYTES {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    bytes.resize(len, 0);
    Ok(bytes)
}

impl Snapshot {
    fn read(image: Handle, area: Option<GpRectF>, keep_indices: bool) -> Result<Self, GpStatus> {
        let entry = get_image(image).ok_or(STATUS_INVALID_PARAMETER)?;
        let src = entry.lock().unwrap_or_else(|e| e.into_inner());
        if src.lock_state.is_some() {
            return Err(STATUS_OBJECT_BUSY);
        }
        let GpRectF {
            x,
            y,
            width,
            height,
        } = area.unwrap_or(GpRectF {
            x: 0.0,
            y: 0.0,
            width: src.width as f32,
            height: src.height as f32,
        });
        // CloneBitmapArea checks the original bounds, then rounds each component.
        // Validate again since rounding both x and width up can cross the edge.
        if ![x, y, width, height]
            .iter()
            .all(|n| n.is_finite() && *n >= 0.0)
            || x + width > src.width as f32
            || y + height > src.height as f32
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let [left, top, width, height] = [x, y, width, height].map(|n| n.round() as u32);
        let right = left
            .checked_add(width)
            .filter(|&v| v <= src.width)
            .ok_or(STATUS_INVALID_PARAMETER)?;
        let bottom = top
            .checked_add(height)
            .filter(|&v| v <= src.height)
            .ok_or(STATUS_INVALID_PARAMETER)?;
        if width == 0 || height == 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let count = (width as usize)
            .checked_mul(height as usize)
            .filter(|&n| n <= MAX_OWNED_BYTES / 4)
            .ok_or(STATUS_OUT_OF_MEMORY)?;
        let bpp = pixel_format_bpp(src.format).ok_or(STATUS_INVALID_PARAMETER)?;
        let row_size = min_row_bytes(right, bpp).ok_or(STATUS_OUT_OF_MEMORY)?;
        let mut row = zero_bytes(row_size)?;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(count)
            .map_err(|_| STATUS_OUT_OF_MEMORY)?;
        let mut indices = if keep_indices && indexed::is_indexed(src.format) {
            let mut values = Vec::new();
            values
                .try_reserve_exact(count)
                .map_err(|_| STATUS_OUT_OF_MEMORY)?;
            Some(values)
        } else {
            None
        };
        for sy in top..bottom {
            if !read_scanline(&src, sy, row_size, &mut row) {
                return Err(STATUS_GENERIC_ERROR);
            }
            for sx in left..right {
                if let Some(values) = &mut indices {
                    values.push(
                        indexed::get(src.format, &row, sx as usize).ok_or(STATUS_GENERIC_ERROR)?,
                    );
                }
                pixels
                    .push(decode_image_pixel(&src, &row, sx as usize).ok_or(STATUS_GENERIC_ERROR)?);
            }
        }
        Ok(Self {
            width,
            height,
            xres: src.xres,
            yres: src.yres,
            format: src.format,
            raw_format: src.raw_format,
            flags: src.flags,
            pixels,
            palette: src.palette.clone(),
            indices,
        })
    }

    // GdipGetTextureImage returns a writable clone of the unadjusted crop.
    fn to_image(&self) -> Result<GpImageObj, GpStatus> {
        let bpp = pixel_format_bpp(self.format).ok_or(STATUS_INVALID_PARAMETER)?;
        let stride = aligned_stride(self.width, bpp).ok_or(STATUS_OUT_OF_MEMORY)?;
        let mut bytes = zero_bytes(
            stride
                .checked_mul(self.height as usize)
                .ok_or(STATUS_OUT_OF_MEMORY)?,
        )?;
        for (y, row) in bytes.chunks_exact_mut(stride).enumerate() {
            for x in 0..self.width as usize {
                let i = y * self.width as usize + x;
                let ok = match &self.indices {
                    Some(indices) => indexed::put(self.format, row, x, indices[i]),
                    None => encode_image_pixel(self.format, &self.palette, row, x, self.pixels[i]),
                };
                if !ok {
                    return Err(STATUS_GENERIC_ERROR);
                }
            }
        }
        let mut image = GpImageObj::new(
            self.width,
            self.height,
            self.format,
            self.raw_format,
            PixelBacking::Owned { bytes, stride },
        );
        image.xres = self.xres;
        image.yres = self.yres;
        image.flags = self.flags;
        image.palette = self.palette.clone();
        Ok(image)
    }
}

#[derive(Clone)]
pub(super) struct Texture {
    source: Arc<Snapshot>,
    adjusted: Option<Arc<Vec<u32>>>,
    effects: attributes::Effects,
    transform: [f32; 6],
    inverse: Option<[f32; 6]>,
}

impl Texture {
    // Recording embeds independent ARGB pixels with per-brush adjustments
    // baked once, before interpolation, just as the sampler sees them.
    pub(super) fn recording_components(&self) -> (u32, u32, &[u32], u32, [f32; 6]) {
        (
            self.source.width,
            self.source.height,
            self.adjusted.as_deref().unwrap_or(&self.source.pixels),
            self.effects.wrap,
            self.transform,
        )
    }

    pub(super) fn recording_outside(&self) -> u32 {
        let (width, height, colors, wrap, _) = self.recording_components();
        if wrap == 4 {
            self.effects.sample(colors, width, height, -1, -1)
        } else {
            0
        }
    }

    pub(super) fn is_invertible(&self) -> bool {
        self.inverse.is_some()
    }

    // Bake the inverse texture transform into the device-to-source map
    // once per draw. The filter sees one whole period for wrapped brushes.
    pub(super) fn filter(
        &self,
        inverse: &mut [f32; 6],
        mode: i32,
    ) -> Result<sampling::Filter<'_>, GpStatus> {
        *inverse = matrix_multiply(inverse, &self.inverse.ok_or(STATUS_INVALID_PARAMETER)?);
        if !inverse.iter().all(|v| v.is_finite()) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let (width, height, pixels, _, _) = self.recording_components();
        sampling::Filter::new(
            pixels,
            width,
            height,
            mode,
            Some(&self.effects),
            None,
            sampling::footprint(inverse, 1.0, 1.0),
            &mut abort::Poll::default(),
        )
    }

    pub(super) fn sample(&self, x: f32, y: f32, nearest: bool, half: bool) -> u32 {
        let Some(inv) = self.inverse else { return 0 };
        // GDI+ transforms the integer pixel lattice (rotations fix the first
        // texel at the origin). The common blitter takes pixel centers.
        let (u, v) = matrix_transform_pt(&inv, x, y);
        let (width, height, colors, _, _) = self.recording_components();
        let offset = if nearest && half { 0.0 } else { 0.5 };
        sample_argb_snapshot(
            colors,
            width,
            height,
            u + offset,
            v + offset,
            nearest,
            Some(&self.effects),
        )
    }
}

unsafe fn create_texture(
    image: Handle,
    area: Option<GpRectF>,
    wrap: u32,
    attr: *const c_void,
    out: *mut Handle,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(out, 1, true) || image.is_null() || wrap > 4 {
        return STATUS_INVALID_PARAMETER;
    }
    out.write_unaligned(std::ptr::null_mut());
    let attrs = match attributes::effects(attr, 1) {
        // ColorAdjustTypeBitmap
        Ok(a) => a,
        Err(status) => return status,
    };
    let source = match Snapshot::read(image, area, true) {
        Ok(v) => Arc::new(v),
        Err(status) => return status,
    };
    // Apply color adjustments before interpolation, leaving the image returned
    // by GetTextureImage untouched. Wrapping alone needs no second pixel array.
    let mut adjusted = None;
    let effects = match attrs {
        None => {
            let mut e = attributes::Effects::default();
            e.wrap = wrap;
            e
        }
        Some(e) => {
            let mut changed: Option<Vec<u32>> = None;
            for (i, &color) in source.pixels.iter().enumerate() {
                let pixel = e.apply(color);
                if let Some(ref mut copy) = changed {
                    copy.push(pixel);
                } else if pixel != color {
                    let mut copy = Vec::new();
                    if copy.try_reserve_exact(source.pixels.len()).is_err() {
                        return STATUS_OUT_OF_MEMORY;
                    }
                    copy.extend_from_slice(&source.pixels[..i]);
                    copy.push(pixel);
                    changed = Some(copy);
                }
            }
            adjusted = changed.map(Arc::new);
            e
        }
    };
    insert_brush(
        GpBrushObj::Texture(Texture {
            source,
            adjusted,
            effects,
            transform: MATRIX_IDENTITY,
            inverse: Some(MATRIX_IDENTITY),
        }),
        out,
    )
}

pub unsafe extern "win64" fn GdipCreateTexture(
    image: Handle,
    wrap: u32,
    out: *mut Handle,
) -> GpStatus {
    create_texture(image, None, wrap, std::ptr::null(), out)
}

pub(super) unsafe extern "win64" fn gdip_create_texture2(
    image: Handle,
    wrap: u32,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    out: *mut Handle,
) -> GpStatus {
    create_texture(
        image,
        Some(GpRectF {
            x,
            y,
            width,
            height,
        }),
        wrap,
        std::ptr::null(),
        out,
    )
}
crate::win64_bridge!(fn gdip_create_texture2(Handle, u32, f32, f32, f32, f32, *mut Handle) -> GpStatus);

pub unsafe extern "win64" fn GdipCreateTexture2I(
    image: Handle,
    wrap: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    out: *mut Handle,
) -> GpStatus {
    gdip_create_texture2(
        image,
        wrap,
        x as f32,
        y as f32,
        width as f32,
        height as f32,
        out,
    )
}

pub(super) unsafe extern "win64" fn gdip_create_texture_ia(
    image: Handle,
    attr: *const c_void,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    out: *mut Handle,
) -> GpStatus {
    create_texture(
        image,
        Some(GpRectF {
            x,
            y,
            width,
            height,
        }),
        0,
        attr,
        out,
    )
}
crate::win64_bridge!(fn gdip_create_texture_ia(Handle, *const c_void, f32, f32, f32, f32, *mut Handle) -> GpStatus);

pub unsafe extern "win64" fn GdipCreateTextureIAI(
    image: Handle,
    attr: *const c_void,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    out: *mut Handle,
) -> GpStatus {
    gdip_create_texture_ia(
        image,
        attr,
        x as f32,
        y as f32,
        width as f32,
        height as f32,
        out,
    )
}

fn with_texture<T>(handle: Handle, f: impl FnOnce(&mut Texture) -> T) -> Result<T, GpStatus> {
    if !is_initialized() {
        return Err(STATUS_GDIPLUS_NOT_INITIALIZED);
    }
    let mut map = brushes().lock().unwrap_or_else(|e| e.into_inner());
    match map.get_mut(&(handle as usize)) {
        Some(GpBrushObj::Texture(t)) => Ok(f(t)),
        _ => Err(STATUS_INVALID_PARAMETER),
    }
}

pub unsafe extern "win64" fn GdipGetTextureImage(texture: Handle, out: *mut Handle) -> GpStatus {
    if !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    let source = match with_texture(texture, |t| t.source.clone()) {
        Ok(v) => v,
        Err(status) => return status,
    };
    out.write_unaligned(std::ptr::null_mut());
    match source.to_image() {
        Ok(image) => {
            out.write_unaligned(insert_image(image) as Handle);
            STATUS_OK
        }
        Err(status) => status,
    }
}

pub unsafe extern "win64" fn GdipGetTextureWrapMode(texture: Handle, out: *mut u32) -> GpStatus {
    if !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    match with_texture(texture, |t| t.effects.wrap) {
        Ok(wrap) => {
            out.write_unaligned(wrap);
            STATUS_OK
        }
        Err(status) => status,
    }
}

pub unsafe extern "win64" fn GdipSetTextureWrapMode(texture: Handle, wrap: u32) -> GpStatus {
    if wrap > 4 {
        return STATUS_INVALID_PARAMETER;
    }
    with_texture(texture, |t| t.effects.wrap = wrap).map_or_else(|s| s, |_| STATUS_OK)
}

pub unsafe extern "win64" fn GdipGetTextureTransform(texture: Handle, matrix: Handle) -> GpStatus {
    let transform = match with_texture(texture, |t| t.transform) {
        Ok(v) => v,
        Err(status) => return status,
    };
    let mut map = matrices().lock().unwrap_or_else(|e| e.into_inner());
    let Some(dest) = map.get_mut(&(matrix as usize)) else {
        return STATUS_INVALID_PARAMETER;
    };
    *dest = transform;
    STATUS_OK
}

fn change_transform(handle: Handle, op: impl FnOnce(&mut [f32; 6]) -> GpStatus) -> GpStatus {
    with_texture(handle, |t| {
        let mut next = t.transform;
        let status = op(&mut next);
        if status != STATUS_OK {
            return status;
        }
        if !next.iter().all(|n| n.is_finite()) {
            return STATUS_INVALID_PARAMETER;
        }
        t.transform = next;
        // Singular matrices can be stored and queried. Rendering requires an inverse.
        t.inverse =
            (matrix_invert_arr(&mut next) && next.iter().all(|v| v.is_finite())).then_some(next);
        STATUS_OK
    })
    .unwrap_or_else(|s| s)
}

fn get_transform(matrix: *const c_void) -> Option<[f32; 6]> {
    matrices()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(matrix as usize))
        .copied()
}

pub unsafe extern "win64" fn GdipSetTextureTransform(
    texture: Handle,
    matrix: *const c_void,
) -> GpStatus {
    let Some(value) = get_transform(matrix) else {
        return STATUS_INVALID_PARAMETER;
    };
    change_transform(texture, |m| {
        *m = value;
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipResetTextureTransform(texture: Handle) -> GpStatus {
    change_transform(texture, |m| {
        *m = MATRIX_IDENTITY;
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipMultiplyTextureTransform(
    texture: Handle,
    matrix: *const c_void,
    order: u32,
) -> GpStatus {
    let Some(value) = get_transform(matrix) else {
        return STATUS_INVALID_PARAMETER;
    };
    change_transform(texture, |m| matrix_apply_order(m, &value, order))
}

pub(super) unsafe extern "win64" fn gdip_rotate_texture_transform(
    texture: Handle,
    angle: f32,
    order: u32,
) -> GpStatus {
    change_transform(texture, |m| matrix_rotate_arr(m, angle, order))
}
crate::win64_bridge!(fn gdip_rotate_texture_transform(Handle, f32, u32) -> GpStatus);

pub(super) unsafe extern "win64" fn gdip_scale_texture_transform(
    texture: Handle,
    x: f32,
    y: f32,
    order: u32,
) -> GpStatus {
    change_transform(texture, |m| matrix_scale_arr(m, x, y, order))
}
crate::win64_bridge!(fn gdip_scale_texture_transform(Handle, f32, f32, u32) -> GpStatus);

pub(super) unsafe extern "win64" fn gdip_translate_texture_transform(
    texture: Handle,
    x: f32,
    y: f32,
    order: u32,
) -> GpStatus {
    change_transform(texture, |m| matrix_translate_arr(m, x, y, order))
}
crate::win64_bridge!(fn gdip_translate_texture_transform(Handle, f32, f32, u32) -> GpStatus);

fn caches() -> &'static Mutex<HashMap<usize, Arc<Snapshot>>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, Arc<Snapshot>>>> = OnceLock::new();
    TABLE.get_or_init(Default::default)
}

pub(super) fn clear() {
    caches().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

pub unsafe extern "win64" fn GdipCreateCachedBitmap(
    bitmap: Handle,
    graphics: Handle,
    out: *mut Handle,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(out, 1, true) || get_graphics(graphics).is_none() {
        return STATUS_INVALID_PARAMETER;
    }
    out.write_unaligned(std::ptr::null_mut());
    let snapshot = match Snapshot::read(bitmap, None, false) {
        Ok(s) => Arc::new(s),
        Err(status) => return status,
    };
    static NEXT: AtomicUsize = AtomicUsize::new(0x4761_0000);
    let handle = NEXT.fetch_add(8, Ordering::Relaxed);
    caches()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(handle, snapshot);
    out.write_unaligned(handle as Handle);
    STATUS_OK
}

pub unsafe extern "win64" fn GdipDeleteCachedBitmap(cached: Handle) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if caches()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(cached as usize))
        .is_some()
    {
        STATUS_OK
    } else {
        STATUS_INVALID_PARAMETER
    }
}

pub unsafe extern "win64" fn GdipDrawCachedBitmap(
    graphics: Handle,
    cached: Handle,
    x: i32,
    y: i32,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(src) = caches()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(cached as usize))
        .cloned()
    else {
        return STATUS_INVALID_PARAMETER;
    };
    let Some(entry) = get_graphics(graphics) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut poll = match abort::Poll::new(
        graphics,
        std::ptr::null_mut(),
        std::ptr::null(),
        std::ptr::null_mut(),
    ) {
        Ok(poll) => poll,
        Err(status) => return status,
    };
    let graphics = entry.lock().unwrap_or_else(|e| e.into_inner());
    if graphics.dc.is_some() {
        return STATUS_OBJECT_BUSY;
    }
    // The cache keeps decoded colors independently of the source bitmap.
    // Only the destination exposes an abort object during a cached draw.
    let (w, h) = (src.width as f32, src.height as f32);
    let dw = w * graphics.dpi_x / src.xres / state::unit_factor(graphics.page_unit, graphics.dpi_x);
    let dh = h * graphics.dpi_y / src.yres / state::unit_factor(graphics.page_unit, graphics.dpi_y);
    if !dw.is_finite() || !dh.is_finite() || dw <= 0.0 || dh <= 0.0 {
        return STATUS_INVALID_PARAMETER;
    }
    let view = graphics.render_view();
    if poll.enabled() {
        drop(graphics);
        if let Err(status) = poll.check() {
            return status;
        }
    }
    draw_argb_snapshot_checked(
        &view,
        src.width,
        src.height,
        &src.pixels,
        x as f32,
        y as f32,
        dw,
        dh,
        0.0,
        0.0,
        w,
        h,
        None,
        &mut poll,
    )
}

pub unsafe extern "win64" fn GdipGetImageThumbnail(
    image: Handle,
    width: u32,
    height: u32,
    out: *mut Handle,
    callback: *const c_void,
    data: Handle,
) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !guest_buffer(out, 1, true) || image.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    out.write_unaligned(std::ptr::null_mut());
    // This is the native GDI+ status for non-renderable source formats
    // (Wine 12.0-rc2 tests/image.c test_image_format).
    if image_info(image).is_some_and(|info| {
        matches!(
            info.format,
            PIXEL_FORMAT_16BPP_GRAYSCALE | PIXEL_FORMAT_32BPP_CMYK
        )
    }) {
        return STATUS_OUT_OF_MEMORY;
    }
    let width = if width == 0 { 120 } else { width };
    let height = if height == 0 { 120 } else { height };
    if width > i32::MAX as u32 || height > i32::MAX as u32 {
        return STATUS_INVALID_PARAMETER;
    }
    if width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
        return STATUS_OUT_OF_MEMORY;
    }
    let stride = width as usize * 4;
    let Some(size) = stride
        .checked_mul(height as usize)
        .filter(|&n| n <= MAX_OWNED_BYTES)
    else {
        return STATUS_OUT_OF_MEMORY;
    };
    let mut poll = match abort::Poll::new(std::ptr::null_mut(), image, callback, data) {
        Ok(poll) => poll,
        Err(status) => return status,
    };
    if let Err(status) = poll.check() {
        return status;
    }
    if metafile::get(image).is_some() {
        let thumbnail = match image_ops::render_metafile(
            image,
            width,
            height,
            PIXEL_FORMAT_32BPP_PARGB,
            &mut poll,
        ) {
            Ok(h) => h,
            Err(status) => return status,
        };
        if !guest_buffer(out, 1, true) {
            GdipDisposeImage(thumbnail);
            return STATUS_INVALID_PARAMETER;
        }
        out.write_unaligned(thumbnail);
        return STATUS_OK;
    }
    let src = match Snapshot::read(image, None, false) {
        Ok(v) => v,
        Err(status) => return status,
    };
    let bytes = match zero_bytes(size) {
        Ok(v) => v,
        Err(status) => return status,
    };
    let mut result = GpImageObj::new(
        width,
        height,
        PIXEL_FORMAT_32BPP_PARGB,
        IMAGE_FORMAT_MEMORY_BMP,
        PixelBacking::Owned { bytes, stride },
    );
    // A thumbnail is a full-bitmap stretch into a transparent PARGB surface.
    // Keep it private until all rows are complete, including format conversion.
    let scale_x = src.width as f32 / width as f32;
    let scale_y = src.height as f32 / height as f32;
    for y in 0..height {
        if poll.due(width as usize) {
            if let Err(status) = poll.check() {
                return status;
            }
        }
        let sy = (y as f32 + 0.5) * scale_y;
        for x in 0..width {
            let sx = (x as f32 + 0.5) * scale_x;
            let argb =
                sample_argb_snapshot(&src.pixels, src.width, src.height, sx, sy, false, None);
            if !write_pixel_argb(&mut result, x, y, argb) {
                return STATUS_GENERIC_ERROR;
            }
        }
    }
    if !guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    out.write_unaligned(insert_image(result) as Handle);
    STATUS_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    const RED: u32 = 0xffff0000;
    const GREEN: u32 = 0xff00ff00;
    const BLUE: u32 = 0xff0000ff;
    const WHITE: u32 = 0xffffffff;
    const BAD: GpStatus = STATUS_INVALID_PARAMETER;

    struct Session(usize);
    impl Drop for Session {
        fn drop(&mut self) {
            unsafe { GdiplusShutdown(self.0) }
        }
    }

    unsafe fn startup() -> Session {
        Session(super::super::tests::start_gdiplus())
    }

    unsafe fn bitmap(width: i32, height: i32) -> Handle {
        let mut bitmap = null_mut();
        assert_eq!(
            GdipCreateBitmapFromScan0(
                width,
                height,
                0,
                PIXEL_FORMAT_32BPP_ARGB,
                null_mut(),
                &mut bitmap
            ),
            STATUS_OK
        );
        bitmap
    }

    unsafe fn pixel(image: Handle, x: i32, y: i32) -> u32 {
        let mut color = 0;
        assert_eq!(GdipBitmapGetPixel(image, x, y, &mut color), STATUS_OK);
        color
    }

    fn sample(h: Handle, x: f32, y: f32) -> u32 {
        with_texture(h, |t| t.sample(x, y, false, false)).unwrap()
    }

    #[test]
    fn crop_from_bottom_up_scan0_tiles_flips_and_clones_independently() {
        unsafe {
            let _session = startup();
            let mut data = [0u8; 25];
            let start = data.as_mut_ptr().add(1);
            for (i, color) in [0, BLUE, WHITE, 0, RED, GREEN].into_iter().enumerate() {
                start.add(4 * i).cast::<u32>().write_unaligned(color);
            }
            let mut image = null_mut();
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    3,
                    2,
                    -12,
                    PIXEL_FORMAT_32BPP_ARGB,
                    start.add(12),
                    &mut image
                ),
                STATUS_OK
            );
            let mut storage = [0xabu8; 14];
            let output = storage.as_mut_ptr().add(1).cast::<Handle>();
            let mode = storage.as_mut_ptr().add(9).cast::<u32>();
            assert_eq!(GdipCreateTexture2I(image, 0, 1, 0, 2, 2, output), STATUS_OK);
            let h = output.read_unaligned();
            assert_eq!(GdipGetBrushType(h, mode), STATUS_OK);
            assert_eq!(mode.read_unaligned(), 2);
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            data.fill(0);
            assert_eq!(sample(h, -1.0, -1.0), WHITE);
            assert_eq!(sample(h, 2.0, 0.0), RED);
            assert_eq!(GdipCloneBrush(h, output), STATUS_OK);
            let clone = output.read_unaligned();
            for (wrap, expected) in [(0, WHITE), (1, BLUE), (2, GREEN), (3, RED), (4, 0)] {
                assert_eq!(GdipSetTextureWrapMode(h, wrap), STATUS_OK);
                assert_eq!(GdipGetTextureWrapMode(h, mode), STATUS_OK);
                assert_eq!(mode.read_unaligned(), wrap);
                assert_eq!(sample(h, -1.0, -1.0), expected);
            }
            assert_eq!(GdipDeleteBrush(h), STATUS_OK);
            assert_eq!(GdipGetTextureWrapMode(h, mode), BAD);
            assert_eq!(GdipGetTextureWrapMode(clone, mode), STATUS_OK);
            assert_eq!(mode.read_unaligned(), 0);
            assert_eq!(GdipGetTextureImage(clone, output), STATUS_OK);
            let copy = output.read_unaligned();
            assert_eq!(pixel(copy, 0, 1), BLUE);
            assert_eq!(GdipBitmapSetPixel(copy, 0, 1, RED), STATUS_OK);
            assert_eq!(sample(clone, 0.0, 1.0), BLUE);
            assert_eq!(GdipDisposeImage(copy), STATUS_OK);
            let dest = bitmap(4, 3);
            let mut graphics = null_mut();
            assert_eq!(GdipGetImageGraphicsContext(dest, &mut graphics), STATUS_OK);
            assert_eq!(GdipFillRectangleI(graphics, clone, 0, 0, 4, 3), STATUS_OK);
            assert_eq!(pixel(dest, 3, 2), GREEN);
            assert_eq!(pixel(dest, 2, 1), BLUE);
            assert_eq!(GdipDeleteBrush(clone), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(graphics), STATUS_OK);
            assert_eq!(GdipDisposeImage(dest), STATUS_OK);
            assert_eq!((storage[0], storage[13]), (0xab, 0xab));
        }
    }

    #[test]
    fn texture_attributes_survive_disposal_without_changing_get_image() {
        unsafe {
            let _session = startup();
            let image = bitmap(2, 1);
            assert_eq!(GdipBitmapSetPixel(image, 0, 0, RED), STATUS_OK);
            assert_eq!(GdipBitmapSetPixel(image, 1, 0, GREEN), STATUS_OK);
            let (mut h, mut attr, mut copy) = (null_mut(), null_mut(), null_mut());
            assert_eq!(GdipCreateImageAttributes(&mut attr), STATUS_OK);
            assert_eq!(GdipSetImageAttributesWrapMode(attr, 4, BLUE, 0), STATUS_OK);
            assert_eq!(
                GdipSetImageAttributesRemapTable(attr, 1, 1, 1, &[GREEN, WHITE]),
                STATUS_OK
            );
            assert_eq!(
                GdipCreateTextureIAI(image, attr, 0, 0, 2, 1, &mut h),
                STATUS_OK
            );
            assert_eq!(GdipDisposeImageAttributes(attr), STATUS_OK);
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
            assert_eq!(sample(h, 0.0, 0.0), RED);
            assert_eq!(sample(h, 1.0, 0.0), WHITE);
            assert_eq!(sample(h, 2.0, 0.0), BLUE);
            assert_eq!(sample(h, 0.5, 0.0), 0xffff8080);
            assert_eq!(with_texture(h, |t| t.recording_outside()).unwrap(), BLUE);
            let samples = with_texture(h, |t| {
                [
                    t.sample(0.75, 0.0, true, false),
                    t.sample(0.75, 0.0, true, true),
                ]
            })
            .unwrap();
            assert_eq!(samples, [WHITE, RED]);
            assert_eq!(GdipGetTextureImage(h, &mut copy), STATUS_OK);
            assert_eq!(pixel(copy, 1, 0), GREEN);
            assert_eq!(GdipDisposeImage(copy), STATUS_OK);
            assert_eq!(GdipDeleteBrush(h), STATUS_OK);
        }
    }

    #[test]
    fn texture_matrices_preserve_order_and_reject_singular_drawing() {
        unsafe {
            let _session = startup();
            let src = bitmap(3, 1);
            assert_eq!(GdipBitmapSetPixel(src, 0, 0, RED), STATUS_OK);
            assert_eq!(GdipBitmapSetPixel(src, 1, 0, GREEN), STATUS_OK);
            assert_eq!(GdipBitmapSetPixel(src, 2, 0, BLUE), STATUS_OK);
            let (mut h, mut m, mut graphics) = (null_mut(), null_mut(), null_mut());
            assert_eq!(GdipCreateTexture(src, 0, &mut h), STATUS_OK);
            assert_eq!(GdipGetImageGraphicsContext(src, &mut graphics), STATUS_OK);
            assert_eq!(
                GdipCreateMatrix2(1.0, 0.0, 0.0, 1.0, 2.0, 3.0, &mut m),
                STATUS_OK
            );
            assert_eq!(GdipSetTextureTransform(h, m), STATUS_OK);
            assert_eq!(
                gdip_scale_texture_transform(h, 4.0, 5.0, MATRIX_ORDER_PREPEND),
                STATUS_OK
            );
            assert_eq!(
                GdipMultiplyTextureTransform(h, m, MATRIX_ORDER_APPEND),
                STATUS_OK
            );
            assert_eq!(
                gdip_translate_texture_transform(h, 1.0, -3.0, MATRIX_ORDER_APPEND),
                STATUS_OK
            );
            assert_eq!(gdip_scale_texture_transform(h, f32::NAN, 1.0, 0), BAD);
            assert_eq!(GdipMultiplyTextureTransform(h, m, 2), BAD);
            assert_eq!(GdipGetTextureTransform(h, m), STATUS_OK);
            let mut elements = [0.0; 6];
            assert_eq!(GdipGetMatrixElements(m, elements.as_mut_ptr()), STATUS_OK);
            assert_eq!(elements, [4.0, 0.0, 0.0, 5.0, 5.0, 3.0]);
            assert_eq!(gdip_scale_texture_transform(h, 0.0, 1.0, 0), STATUS_OK);
            assert_eq!(GdipFillRectangleI(graphics, h, 0, 0, 3, 1), BAD);
            assert_eq!(pixel(src, 1, 0), GREEN);
            assert_eq!(GdipResetTextureTransform(h), STATUS_OK);
            assert_eq!(gdip_rotate_texture_transform(h, 180.0, 0), STATUS_OK);
            assert_eq!(GdipFillRectangleI(graphics, h, 0, 0, 3, 1), STATUS_OK);
            assert_eq!(pixel(src, 0, 0), RED);
            assert_eq!(pixel(src, 1, 0), BLUE);
            assert_eq!(pixel(src, 2, 0), GREEN);
            assert_eq!(GdipDeleteMatrix(m), STATUS_OK);
            assert_eq!(GdipDeleteBrush(h), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(graphics), STATUS_OK);
            assert_eq!(GdipDisposeImage(src), STATUS_OK);
        }
    }

    #[test]
    fn cached_draw_uses_snapshot_dpi_clipping_and_independent_handles() {
        unsafe {
            let _session = startup();
            let src = bitmap(2, 1);
            let dst = bitmap(6, 2);
            let (mut gfx, mut h) = (null_mut(), null_mut());
            assert_eq!(GdipBitmapSetResolution(src, 48.0, 96.0), STATUS_OK);
            assert_eq!(GdipBitmapSetPixel(src, 0, 0, RED), STATUS_OK);
            assert_eq!(GdipBitmapSetPixel(src, 1, 0, BLUE), STATUS_OK);
            assert_eq!(GdipGetImageGraphicsContext(dst, &mut gfx), STATUS_OK);
            assert_eq!(GdipCreateCachedBitmap(src, null_mut(), &mut h), BAD);
            let mut output = [0xa5u8; 10];
            let out = output.as_mut_ptr().add(1).cast::<Handle>();
            assert_eq!(GdipCreateCachedBitmap(src, gfx, out), STATUS_OK);
            h = out.read_unaligned();
            assert_eq!(GdipDisposeImage(h), BAD);
            assert_eq!(GdipDeleteCachedBitmap(src), BAD);
            assert_eq!(GdipBitmapSetPixel(src, 0, 0, GREEN), STATUS_OK);
            assert_eq!(GdipDisposeImage(src), STATUS_OK);
            assert_eq!(
                GdipSetInterpolationMode(gfx, INTERPOLATION_MODE_NEAREST_NEIGHBOR),
                STATUS_OK
            );
            assert_eq!(GdipSetClipRectI(gfx, 2, 1, 3, 1, 0), STATUS_OK);
            assert_eq!(GdipDrawCachedBitmap(gfx, h, 1, 1), STATUS_OK);
            assert_eq!(pixel(dst, 1, 1), 0);
            assert_eq!(pixel(dst, 2, 1), RED);
            assert_eq!(pixel(dst, 3, 1), BLUE);
            assert_eq!(pixel(dst, 4, 1), BLUE);
            assert_eq!(pixel(dst, 5, 1), 0);
            assert_eq!(GdipDeleteCachedBitmap(h), STATUS_OK);
            assert_eq!(GdipDeleteCachedBitmap(h), BAD);
            assert_eq!(GdipDrawCachedBitmap(gfx, h, 1, 1), BAD);
            assert_eq!((output[0], output[9]), (0xa5, 0xa5));
            assert_eq!(GdipDeleteGraphics(gfx), STATUS_OK);
            assert_eq!(GdipDisposeImage(dst), STATUS_OK);
        }
    }

    #[test]
    fn thumbnail_defaults_and_premultiplied_transparent_edges() {
        unsafe {
            let _session = startup();
            let source = bitmap(2, 1);
            assert_eq!(GdipBitmapSetPixel(source, 0, 0, RED), STATUS_OK);
            assert_eq!(GdipBitmapSetPixel(source, 1, 0, 0x000000ff), STATUS_OK);
            let mut out_bytes = [0x5au8; 10];
            let out = out_bytes.as_mut_ptr().add(1).cast::<Handle>();
            assert_eq!(
                GdipGetImageThumbnail(null_mut(), 1, 1, out, null(), null_mut()),
                BAD
            );
            assert_eq!(
                GdipGetImageThumbnail(source, 1, 1, null_mut(), null(), null_mut()),
                BAD
            );
            assert_eq!(
                GdipGetImageThumbnail(
                    source,
                    MAX_IMAGE_DIM,
                    MAX_IMAGE_DIM,
                    out,
                    null(),
                    null_mut()
                ),
                STATUS_OUT_OF_MEMORY
            );
            assert!(out.read_unaligned().is_null());
            for (w, h, expected) in [
                (0, 0, (120, 120)),
                (3, 0, (3, 120)),
                (0, 4, (120, 4)),
                (1, 1, (1, 1)),
            ] {
                assert_eq!(
                    GdipGetImageThumbnail(source, w, h, out, null(), null_mut()),
                    STATUS_OK
                );
                let thumb = out.read_unaligned();
                let (mut width, mut height, mut format) = (0, 0, 0);
                assert_eq!(GdipGetImageWidth(thumb, &mut width), STATUS_OK);
                assert_eq!(GdipGetImageHeight(thumb, &mut height), STATUS_OK);
                assert_eq!((width, height), expected);
                assert_eq!(GdipGetImagePixelFormat(thumb, &mut format), STATUS_OK);
                assert_eq!(format, PIXEL_FORMAT_32BPP_PARGB);
                if w == 1 {
                    assert_eq!(pixel(thumb, 0, 0), 0x80ff0000);
                }
                assert_eq!(GdipDisposeImage(thumb), STATUS_OK);
            }
            assert_eq!((out_bytes[0], out_bytes[9]), (0x5a, 0x5a));
            assert_eq!(GdipDisposeImage(source), STATUS_OK);
        }
    }

    #[test]
    fn wrong_handles_locked_bitmaps_and_invalid_crops_fail() {
        unsafe {
            let _session = startup();
            let image = bitmap(2, 2);
            let (mut out, mut gfx, mut solid) = (null_mut(), null_mut(), null_mut());
            assert_eq!(GdipGetImageGraphicsContext(image, &mut gfx), STATUS_OK);
            assert_eq!(GdipCreateSolidFill(RED, &mut solid), STATUS_OK);
            assert_eq!(GdipGetTextureImage(solid, &mut out), BAD);
            assert_eq!(GdipSetTextureWrapMode(solid, 1), BAD);
            assert_eq!(GdipGetTextureTransform(solid, null_mut()), BAD);
            assert_eq!(GdipCreateTexture(image, 0, null_mut()), BAD);
            assert_eq!(GdipCreateTexture(image, 5, &mut out), BAD);
            assert_eq!(GdipCreateTexture2I(image, 0, 1, 0, 2, 1, &mut out), BAD);
            assert_eq!(GdipCreateTextureIAI(image, gfx, 0, 0, 1, 1, &mut out), BAD);
            assert_eq!(
                gdip_create_texture2(image, 0, 0.5, 0.0, 1.5, 1.0, &mut out),
                BAD
            );
            assert_eq!(
                gdip_create_texture_ia(image, null(), f32::INFINITY, 0.0, 1.0, 1.0, &mut out),
                BAD
            );
            let mut lock: BitmapData = std::mem::zeroed();
            assert_eq!(
                GdipBitmapLockBits(
                    image,
                    null(),
                    IMAGE_LOCK_MODE_READ,
                    PIXEL_FORMAT_32BPP_ARGB,
                    &mut lock
                ),
                STATUS_OK
            );
            assert_eq!(GdipCreateTexture(image, 0, &mut out), STATUS_OBJECT_BUSY);
            assert_eq!(
                GdipCreateCachedBitmap(image, gfx, &mut out),
                STATUS_OBJECT_BUSY
            );
            assert_eq!(
                GdipGetImageThumbnail(image, 1, 1, &mut out, null(), null_mut()),
                STATUS_OBJECT_BUSY
            );
            assert!(out.is_null());
            assert_eq!(GdipBitmapUnlockBits(image, &mut lock), STATUS_OK);
            assert_eq!(GdipDeleteBrush(solid), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(gfx), STATUS_OK);
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
        }
    }

    #[test]
    fn texture_exports_resolve_to_typed_entries() {
        let create: unsafe extern "win64" fn(Handle, u32, *mut Handle) -> GpStatus =
            GdipCreateTexture;
        let thumb: unsafe extern "win64" fn(
            Handle,
            u32,
            u32,
            *mut Handle,
            *const c_void,
            Handle,
        ) -> GpStatus = GdipGetImageThumbnail;
        for (ordinal, name, entry) in [
            (
                76,
                "GdipCreateCachedBitmap",
                GdipCreateCachedBitmap as *const (),
            ),
            (
                125,
                "GdipCreateTexture2",
                crate::bridge_entry!(gdip_create_texture2),
            ),
            (126, "GdipCreateTexture2I", GdipCreateTexture2I as *const ()),
            (127, "GdipCreateTexture", create as *const ()),
            (
                128,
                "GdipCreateTextureIA",
                crate::bridge_entry!(gdip_create_texture_ia),
            ),
            (
                129,
                "GdipCreateTextureIAI",
                GdipCreateTextureIAI as *const (),
            ),
            (
                131,
                "GdipDeleteCachedBitmap",
                GdipDeleteCachedBitmap as *const (),
            ),
            (
                151,
                "GdipDrawCachedBitmap",
                GdipDrawCachedBitmap as *const (),
            ),
            (282, "GdipGetImageThumbnail", thumb as *const ()),
            (384, "GdipGetTextureImage", GdipGetTextureImage as *const ()),
            (
                385,
                "GdipGetTextureTransform",
                GdipGetTextureTransform as *const (),
            ),
            (
                386,
                "GdipGetTextureWrapMode",
                GdipGetTextureWrapMode as *const (),
            ),
            (
                430,
                "GdipMultiplyTextureTransform",
                GdipMultiplyTextureTransform as *const (),
            ),
            (
                464,
                "GdipResetTextureTransform",
                GdipResetTextureTransform as *const (),
            ),
            (
                472,
                "GdipRotateTextureTransform",
                crate::bridge_entry!(gdip_rotate_texture_transform),
            ),
            (
                483,
                "GdipScaleTextureTransform",
                crate::bridge_entry!(gdip_scale_texture_transform),
            ),
            (
                577,
                "GdipSetTextureTransform",
                GdipSetTextureTransform as *const (),
            ),
            (
                578,
                "GdipSetTextureWrapMode",
                GdipSetTextureWrapMode as *const (),
            ),
            (
                599,
                "GdipTranslateTextureTransform",
                crate::bridge_entry!(gdip_translate_texture_transform),
            ),
        ] {
            assert_eq!(crate::lookup("gdiplus.dll", name), Some(entry), "{name}");
            assert_eq!(
                crate::lookup_ordinal("gdiplus.dll", ordinal),
                Some(entry),
                "{name}"
            );
        }
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn texture_bridge_uses_xmm2_xmm3_and_float_stack_slots() {
        unsafe {
            let _session = startup();
            let image = bitmap(4, 3);
            assert_eq!(GdipBitmapSetPixel(image, 2, 1, RED), STATUS_OK);
            let (mut h, mut copy) = (null_mut::<c_void>(), null_mut());
            let xmm = |n: f32| f64::from_bits(n.to_bits() as u64);
            let status = gdip_create_texture2::bridge(
                image as u64,
                0x1234000000000001,
                99,
                99,
                0xaaaa000000000000 | 2.0f32.to_bits() as u64,
                0xbbbb000000000000 | 1.0f32.to_bits() as u64,
                (&mut h as *mut Handle) as u64,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                xmm(-8.0),
                xmm(-8.0),
                xmm(2.0),
                xmm(1.0),
            );
            assert_eq!(status, STATUS_OK);
            assert_eq!(GdipGetTextureImage(h, &mut copy), STATUS_OK);
            assert_eq!(pixel(copy, 0, 0), RED);
            let mut width = 0;
            assert_eq!(GdipGetImageWidth(copy, &mut width), STATUS_OK);
            assert_eq!(width, 2);
            assert_eq!(GdipDeleteBrush(h), STATUS_OK);
            assert_eq!(GdipDisposeImage(copy), STATUS_OK);
            assert_eq!(GdipDisposeImage(image), STATUS_OK);
        }
    }
}
