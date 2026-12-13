//! GDI+ window targets and GDI device-context borrowing. Adapted from Wine
//! 12.0-rc2 dlls/gdiplus/{graphics,tests/graphics}.c. Copyright (C) 2007
//! Google (Evan Stade) and the Wine authors. SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::misc::gdi32;
use crate::types::HWND;
use crate::user32::window;

type Handle = *mut c_void;
const KEY: u32 = 0x000d0b0c;

// A caller-supplied DC stays caller-owned. A window DC is held for the
// lifetime of its graphics object and released exactly once, even on shutdown.
impl Drop for GpGraphicsObj {
    fn drop(&mut self) {
        if let (Some(hwnd), GraphicsTarget::Hdc(dc)) = (self.window, &self.target) {
            unsafe {
                window::ReleaseDC(hwnd as HWND, *dc);
            }
        }
    }
}

pub(super) unsafe fn from_dc(hdc: usize, window: Option<usize>, out: *mut Handle) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if hdc == 0
        || !gdi32::guest_buffer(out, 1, true)
        || !matches!(gdi32::GetObjectType(hdc), 3 | 10)
    {
        return STATUS_INVALID_PARAMETER;
    }
    let h = insert_graphics(GpGraphicsObj {
        target: GraphicsTarget::Hdc(hdc),
        state: state::GraphicsState::default(),
        saved: Vec::new(),
        dpi_x: gdi32::GetDeviceCaps(hdc, 88) as f32,
        dpi_y: gdi32::GetDeviceCaps(hdc, 90) as f32,
        dc: None,
        window,
    });
    out.write_unaligned(h as Handle);
    STATUS_OK
}

pub unsafe extern "win64" fn GdipCreateFromHWND(hwnd: HWND, out: *mut Handle) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    if !gdi32::guest_buffer(out, 1, true) || (!hwnd.is_null() && window::IsWindow(hwnd) == 0) {
        return STATUS_INVALID_PARAMETER;
    }
    let hdc = window::GetDC(hwnd);
    if hdc == 0 {
        return STATUS_OUT_OF_MEMORY;
    }
    let status = from_dc(hdc, Some(hwnd as usize), out);
    if status != STATUS_OK {
        window::ReleaseDC(hwnd, hdc);
    }
    status
}

pub unsafe extern "win64" fn GdipCreateFromHWNDICM(hwnd: HWND, out: *mut Handle) -> GpStatus {
    GdipCreateFromHWND(hwnd, out)
}

pub(super) struct Lease {
    hdc: usize,
    bitmap: usize,
    origin: (i32, i32),
    width: usize,
    height: usize,
}

impl Drop for Lease {
    fn drop(&mut self) {
        if self.bitmap != 0 {
            unsafe {
                // Drop the DC first to deselect the temporary DIB.
                gdi32::DeleteDC(self.hdc);
                gdi32::DeleteObject(self.bitmap);
            }
        }
    }
}

impl Lease {
    unsafe fn new(target: &GraphicsTarget) -> Result<Self, GpStatus> {
        let mut origin = (0, 0);
        let (width, height) = match target {
            GraphicsTarget::Recording(recorder) => {
                let Some((left, top, right, bottom)) = recording::frame_bounds(recorder) else {
                    // An automatic frame has no finite device-space extent.
                    // A memory DC cannot grow as GDI receives new coordinates.
                    log::warn!(
                        "GdipGetDC: automatic metafile frame requires a growable recording DC"
                    );
                    return Err(STATUS_NOT_IMPLEMENTED);
                };
                if right <= left || bottom <= top {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                let width = right.abs_diff(left);
                let height = bottom.abs_diff(top);
                if width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
                    return Err(STATUS_OUT_OF_MEMORY);
                }
                origin = (left, top);
                (width as usize, height as usize)
            }
            GraphicsTarget::Hdc(hdc) => {
                if !matches!(gdi32::GetObjectType(*hdc), 3 | 10) {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                return Ok(Self {
                    hdc: *hdc,
                    bitmap: 0,
                    origin,
                    width: 0,
                    height: 0,
                });
            }
            GraphicsTarget::Image(entry) => {
                let img = entry.lock().unwrap_or_else(|e| e.into_inner());
                if img.lock_state.is_some() {
                    return Err(STATUS_OBJECT_BUSY);
                }
                (img.width as usize, img.height as usize)
            }
        };
        let n = width
            .checked_mul(height)
            .filter(|n| *n <= MAX_OWNED_BYTES / 4)
            .ok_or(STATUS_OUT_OF_MEMORY)?;
        // The HDC is a write-only overlay. Color-keyed pixels are untouched
        // when releasing it, even if the application changes the source.
        let mut header = [0u8; 40];
        header[..4].copy_from_slice(&40u32.to_le_bytes());
        header[4..8].copy_from_slice(&(width as i32).to_le_bytes());
        header[8..12].copy_from_slice(&(-(height as i32)).to_le_bytes());
        header[12..14].copy_from_slice(&1u16.to_le_bytes());
        header[14..16].copy_from_slice(&32u16.to_le_bytes());
        let mut bits = std::ptr::null_mut();
        let bitmap =
            gdi32::CreateDIBSection(0, header.as_ptr(), 0, &mut bits, std::ptr::null_mut(), 0);
        if bitmap == 0 {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        let hdc = gdi32::CreateCompatibleDC(0);
        let lease = Self {
            hdc,
            bitmap,
            origin,
            width,
            height,
        };
        if hdc == 0 || bits.is_null() || gdi32::SelectObject(hdc, bitmap) == 0 {
            return Err(STATUS_GENERIC_ERROR);
        }
        if origin != (0, 0)
            && gdi32::SetWindowOrgEx(hdc, origin.0, origin.1, std::ptr::null_mut()) == 0
        {
            return Err(STATUS_GENERIC_ERROR);
        }
        let ready = gdi32::with_bitmap_bits(bitmap, |bits, stride, len| {
            if stride != width * 4 || len < n * 4 {
                return false;
            }
            for i in 0..n {
                bits.cast::<u32>().add(i).write_unaligned(KEY);
            }
            true
        });
        if ready != Some(true) {
            return Err(STATUS_GENERIC_ERROR);
        }
        Ok(lease)
    }

    fn record(&self, g: &GpGraphicsObj) -> GpStatus {
        // Crop the overlay before embedding it. Opaque touched pixels and
        // transparent holes under SourceOver reproduce the write-only GDI DC,
        // even when the caller has selected SourceCopy for later GDI+ work.
        let snapshot = gdi32::with_bitmap_bits(self.bitmap, |bits, stride, len| {
            if stride != self.width * 4 || len < self.height * stride {
                return Err(STATUS_GENERIC_ERROR);
            }
            let read = |x: usize, y: usize| unsafe {
                bits.add(y * stride + x * 4).cast::<u32>().read_unaligned() & 0x00ff_ffff
            };
            let (mut l, mut t, mut r, mut b) = (self.width, self.height, 0, 0);
            for y in 0..self.height {
                for x in 0..self.width {
                    if read(x, y) != KEY {
                        l = l.min(x);
                        t = t.min(y);
                        r = r.max(x + 1);
                        b = b.max(y + 1);
                    }
                }
            }
            if r == 0 {
                return Ok(None);
            }
            let mut pixels = Vec::new();
            pixels
                .try_reserve_exact((r - l) * (b - t))
                .map_err(|_| STATUS_OUT_OF_MEMORY)?;
            for y in t..b {
                for x in l..r {
                    let color = read(x, y);
                    pixels.push(if color == KEY { 0 } else { color | 0xff00_0000 });
                }
            }
            Ok(Some((l, t, r, b, pixels)))
        });
        // Release GDI32's object lock before acquiring the recorder.
        let (l, t, r, b, pixels) = match snapshot {
            Some(Ok(Some(value))) => value,
            Some(Ok(None)) => return STATUS_OK,
            Some(Err(status)) => return status,
            None => return STATUS_INVALID_PARAMETER,
        };
        let mut view = g.render_view();
        view.compositing_mode = 0;
        view.interpolation_mode = INTERPOLATION_MODE_NEAREST_NEIGHBOR;
        view.pixel_offset = 0;
        let x = |offset| (self.origin.0 + offset as i32) as f32;
        let y = |offset| (self.origin.1 + offset as i32) as f32;
        let src = GpRectF {
            x: 0.,
            y: 0.,
            width: (r - l) as f32,
            height: (b - t) as f32,
        };
        recording::image_points(
            &view,
            (r - l) as u32,
            (b - t) as u32,
            &pixels,
            [(x(l), y(t)), (x(r), y(t)), (x(l), y(b))],
            src,
            None,
        )
    }

    fn apply(&self, g: &GpGraphicsObj) -> GpStatus {
        let entry = match &g.target {
            GraphicsTarget::Hdc(_) => return STATUS_OK,
            GraphicsTarget::Recording(_) => return self.record(g),
            GraphicsTarget::Image(entry) => entry,
        };
        let mut img = entry.lock().unwrap_or_else(|e| e.into_inner());
        if img.lock_state.is_some() {
            return STATUS_OBJECT_BUSY;
        }
        if (img.width as usize, img.height as usize) != (self.width, self.height) {
            return STATUS_WRONG_STATE;
        }
        // Reacquire by handle. A stale pointer may have been invalidated by
        // application code while the HDC was in the guest's possession.
        gdi32::with_bitmap_bits(self.bitmap, |bits, stride, len| {
            if stride != self.width * 4 || len < self.height * stride {
                return STATUS_GENERIC_ERROR;
            }
            for y in 0..self.height {
                for x in 0..self.width {
                    let src =
                        unsafe { bits.add(y * stride + x * 4).cast::<u32>().read_unaligned() };
                    if src & 0x00ff_ffff != KEY
                        && g.accepts(x as i32, y as i32)
                        && !write_pixel_argb(&mut img, x as u32, y as u32, src | 0xff00_0000)
                    {
                        return STATUS_GENERIC_ERROR;
                    }
                }
            }
            STATUS_OK
        })
        .unwrap_or(STATUS_INVALID_PARAMETER)
    }
}

pub unsafe extern "win64" fn GdipGetDC(h: Handle, out: *mut usize) -> GpStatus {
    if !gdi32::guest_buffer(out, 1, true) {
        return STATUS_INVALID_PARAMETER;
    }
    if abort::busy_graphics(h) {
        return STATUS_OBJECT_BUSY;
    }
    state::with_graphics(h, |g| {
        let lease = match Lease::new(&g.target) {
            Ok(value) => value,
            Err(status) => return status,
        };
        out.write_unaligned(lease.hdc);
        g.dc = Some(lease);
        STATUS_OK
    })
}

pub unsafe extern "win64" fn GdipReleaseDC(h: Handle, hdc: usize) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    let Some(entry) = get_graphics(h) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut g = entry.lock().unwrap_or_else(|e| e.into_inner());
    let Some(lease) = g.dc.as_ref().filter(|lease| lease.hdc == hdc) else {
        return STATUS_INVALID_PARAMETER;
    };
    let status = lease.apply(&g);
    if status != STATUS_OBJECT_BUSY {
        g.dc = None;
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn borrowed_dc_enforces_exclusivity_and_ownership() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let hdc = gdi32::CreateCompatibleDC(0);
            let mut g = std::ptr::null_mut();
            assert_eq!(GdipCreateFromHDC(hdc, &mut g), STATUS_OK);
            let mut slot = [0x5au8; 10];
            let out = slot.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(GdipReleaseDC(g, hdc), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipGetDC(g, out), STATUS_OK);
            assert_eq!(out.read_unaligned(), hdc);
            assert_eq!((slot[0], slot[9]), (0x5a, 0x5a));
            assert_eq!(GdipGetDC(g, out), STATUS_OBJECT_BUSY);
            assert_eq!(GdipReleaseDC(g, hdc + 1), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipSetPageUnit(g, 0), STATUS_OBJECT_BUSY);
            assert_eq!(GdipGraphicsClear(g, 0), STATUS_OBJECT_BUSY);
            assert_eq!(GdipResetWorldTransform(g), STATUS_OBJECT_BUSY);
            assert_eq!(GdipDeleteGraphics(g), STATUS_OBJECT_BUSY);
            assert_eq!(GdipReleaseDC(g, hdc), STATUS_OK);
            assert_eq!(GdipReleaseDC(g, hdc), STATUS_INVALID_PARAMETER);
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            assert_eq!(gdi32::DeleteDC(hdc), 1);
            assert_eq!(GdipCreateFromHDC(hdc, &mut g), STATUS_INVALID_PARAMETER);
            assert_eq!(
                GdipCreateFromHWNDICM(std::ptr::null_mut(), &mut g),
                STATUS_OK
            );
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn metafile_dc_records_changed_pixels_in_device_coordinates() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let hdc = gdi32::CreateCompatibleDC(0);
            let null: Handle = std::ptr::null_mut();
            let (mut meta, mut g, mut bitmap) = (null, null, null);
            let frame = GpRectF {
                x: 8.,
                y: 4.,
                width: 8.,
                height: 8.,
            };
            assert_eq!(
                GdipRecordMetafile(hdc, 4, &frame, 2, std::ptr::null(), &mut meta),
                STATUS_OK
            );
            assert_eq!(gdi32::DeleteDC(hdc), 1);
            assert_eq!(GdipGetImageGraphicsContext(meta, &mut g), STATUS_OK);
            assert_eq!(GdipGraphicsClear(g, 0xff00_00ff), STATUS_OK);
            assert_eq!(GdipSetCompositingMode(g, 1), STATUS_OK);
            let mut dc = 0;
            assert_eq!(GdipGetDC(g, &mut dc), STATUS_OK);
            assert_eq!(GdipReleaseDC(g, dc), STATUS_OK);
            assert_eq!(GdipGetDC(g, &mut dc), STATUS_OK);
            assert_eq!(GdipGetDC(g, &mut dc), STATUS_OBJECT_BUSY);
            assert_eq!(gdi32::SetPixel(dc, 9, 5, 0xff), 0xff);
            assert_eq!(gdi32::SetPixel(dc, 13, 9, 0xff00), 0xff00);
            assert_eq!(GdipReleaseDC(g, dc), STATUS_OK);
            assert_eq!(gdi32::GetObjectType(dc), 0);
            let mut mode = 0;
            assert_eq!(GdipGetCompositingMode(g, &mut mode), STATUS_OK);
            assert_eq!(mode, 1);
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    8,
                    8,
                    0,
                    PIXEL_FORMAT_32BPP_ARGB,
                    null.cast(),
                    &mut bitmap
                ),
                STATUS_OK
            );
            assert_eq!(GdipGetImageGraphicsContext(bitmap, &mut g), STATUS_OK);
            assert_eq!(GdipDrawImageRectI(g, meta, 0, 0, 8, 8), STATUS_OK);
            for (x, y, expected) in [
                (1, 1, 0xffff_0000),
                (5, 5, 0xff00_ff00),
                (3, 3, 0xff00_00ff),
                (0, 0, 0xff00_00ff),
            ] {
                let mut pixel = 0;
                assert_eq!(GdipBitmapGetPixel(bitmap, x, y, &mut pixel), STATUS_OK);
                assert_eq!(pixel, expected, "pixel at {x},{y}");
            }
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            assert_eq!(GdipDisposeImage(bitmap), STATUS_OK);
            assert_eq!(GdipDisposeImage(meta), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn automatic_metafile_frame_cannot_supply_a_fixed_size_dc() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let hdc = gdi32::CreateCompatibleDC(0);
            let (mut meta, mut g) = (std::ptr::null_mut(), std::ptr::null_mut());
            assert_eq!(
                GdipRecordMetafile(hdc, 4, std::ptr::null(), 2, std::ptr::null(), &mut meta),
                STATUS_OK
            );
            assert_eq!(gdi32::DeleteDC(hdc), 1);
            assert_eq!(GdipGetImageGraphicsContext(meta, &mut g), STATUS_OK);
            let mut slot = usize::MAX;
            assert_eq!(GdipGetDC(g, &mut slot), STATUS_NOT_IMPLEMENTED);
            assert_eq!(slot, usize::MAX);
            let mut brush = std::ptr::null_mut();
            assert_eq!(GdipCreateSolidFill(0xff00_0000, &mut brush), STATUS_OK);
            assert_eq!(GdipFillRectangleI(g, brush, 1, 1, 2, 2), STATUS_OK);
            assert_eq!(GdipDeleteBrush(brush), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            assert_eq!(GdipDisposeImage(meta), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn bitmap_dc_is_a_color_keyed_overlay() {
        unsafe {
            let token = super::super::tests::start_gdiplus();
            let (mut img, mut g) = (std::ptr::null_mut(), std::ptr::null_mut());
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    3,
                    1,
                    0,
                    PIXEL_FORMAT_32BPP_ARGB,
                    std::ptr::null_mut(),
                    &mut img
                ),
                STATUS_OK
            );
            assert_eq!(GdipGetImageGraphicsContext(img, &mut g), STATUS_OK);
            assert_eq!(GdipGraphicsClear(g, 0x22010203), STATUS_OK);
            let mut dc = 0;
            assert_eq!(GdipGetDC(g, &mut dc), STATUS_OK);
            assert_eq!(gdi32::GetPixel(dc, 0, 0), 0x0c0b0d);
            assert_eq!(gdi32::SetPixel(dc, 0, 0, 0x123456), 0x123456);
            assert_eq!(gdi32::SetPixel(dc, 1, 0, 0x0c0b0d), 0x0c0b0d);
            assert_eq!(GdipReleaseDC(g, dc), STATUS_OK);
            for (i, value) in [0xff563412, 0x22010203, 0x22010203].into_iter().enumerate() {
                let mut pixel = 0;
                assert_eq!(GdipBitmapGetPixel(img, i as i32, 0, &mut pixel), STATUS_OK);
                assert_eq!(pixel, value);
            }
            assert_eq!(GdipDeleteGraphics(g), STATUS_OK);
            assert_eq!(GdipDisposeImage(img), STATUS_OK);
            GdiplusShutdown(token);
        }
    }
}
