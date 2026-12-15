// Device context state and region behavior adapted from Wine 12.0-rc2
// dlls/gdi32/{dc,objects}.c and dlls/win32u/{clipping,dc,region}.c.
// Copyright 1993-1995 Alexandre Julliard, 1997 Bertho A. Stultiens,
// 1998-1999 Huw D M Davies, 1999 Alex Korobka, 2021 Jacek Caban for CodeWeavers.
// SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;

// Read one code unit at a time so a trailing nul at the end of a
// readable page is sufficient. ANSI follows the guest spooler encoding.
pub(super) unsafe fn context_name(ptr: *const u8, wide: bool) -> Option<String> {
    if ptr.is_null() {
        return Some(String::new());
    }
    let mut units = Vec::new();
    for offset in 0..300 {
        let value = if wide {
            let at = ptr.cast::<u16>().wrapping_add(offset);
            if !guest_buffer(at, 1, false) {
                return None;
            }
            at.read_unaligned()
        } else {
            let at = ptr.wrapping_add(offset);
            if !guest_buffer(at, 1, false) {
                return None;
            }
            at.read() as u16
        };
        if value == 0 {
            return if wide {
                String::from_utf16(&units).ok()
            } else {
                use crate::kernel32::string::{decode_cp_to_utf16_strict, resolve_cp};
                let bytes: Vec<_> = units.into_iter().map(|u| u as u8).collect();
                let name = decode_cp_to_utf16_strict(resolve_cp(0), &bytes, false).ok()?;
                String::from_utf16(&name).ok()
            };
        }
        units.push(value);
    }
    None
}

impl DcState {
    pub(super) fn rtl(&self) -> bool {
        self.layout & 1 != 0
    }

    pub(super) fn set_layout_width(&mut self, width: i32) {
        if width != self.layout_width {
            self.layout_width = width;
            if self.rtl() {
                self.update_xforms();
            }
        }
    }
}

fn layout_width(m: &HashMap<usize, Obj>, hdc: usize, dc: &DcData) -> i32 {
    if dc.window == 0
        && dc.display_source.is_none()
        && dc.printer.is_none()
        && hdc != WINDOW_DC_BASE
        && dc.bitmap == stock_handle(DEFAULT_STOCK_BITMAP)
    {
        1
    } else {
        dc_device_bounds(m, dc).right
    }
}

pub(crate) fn dc_layout_width(hdc: usize) -> Option<i32> {
    let m = objs().lock().unwrap();
    let Obj::Dc(dc) = m.get(&hdc)? else {
        return None;
    };
    Some(if dc.rtl() {
        dc.layout_width
    } else {
        layout_width(&m, hdc, dc)
    })
}

pub unsafe extern "win64" fn GetLayout(hdc: usize) -> u32 {
    dc_attr(hdc, u32::MAX, |dc| dc.layout)
}

pub unsafe extern "win64" fn SetLayout(hdc: usize, layout: u32) -> u32 {
    if layout & !9 != 0 {
        log::debug!("SetLayout: unsupported vertical or reserved layout flags {layout:#x}");
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return u32::MAX;
    }
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return u32::MAX;
    };
    let width = layout_width(&m, hdc, dc);
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return u32::MAX;
    };
    let previous = dc.layout;
    dc.layout = layout;
    dc.layout_width = width;
    if dc.rtl() {
        dc.map_mode = MM_ANISOTROPIC;
    }
    dc.update_xforms();
    previous
}

pub unsafe extern "win64" fn SetVirtualResolution(
    hdc: usize,
    pixels_x: u32,
    pixels_y: u32,
    mm_x: u32,
    mm_y: u32,
) -> BOOL {
    // Wine 12.0-rc2 dlls/win32u/mapping.c. Update the source metrics,
    // leaving the current mapping and actual device capabilities alone.
    let metrics = [pixels_x, pixels_y, mm_x, mm_y];
    if metrics.contains(&0) && metrics != [0; 4] {
        return FALSE;
    }
    change_dc_attr(hdc, FALSE, |dc| {
        dc.virtual_resolution =
            (pixels_x != 0).then_some((pixels_x as i32, pixels_y as i32, mm_x as i32, mm_y as i32));
        TRUE
    })
}

pub(super) unsafe fn create_display_dc(driver: *const u8, device: *const u8, wide: bool, info_dc: bool) -> usize {
    let (Some(driver), Some(device)) = (context_name(driver, wide), context_name(device, wide))
    else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let driver = driver.to_ascii_uppercase();
    let device = device.to_ascii_uppercase();
    let named = [&driver, &device]
        .into_iter()
        .find(|s| s.starts_with(r"\\.\DISPLAY"));
    let source = match named {
        Some(name) => {
            let name = match name.split_once(r"\MONITOR") {
                Some((base, tail))
                    if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) =>
                {
                    base
                }
                _ => name,
            };
            crate::user32::monitor::display_source(Some(name))
        }
        None if (driver == "DISPLAY" || device == "DISPLAY")
            && (device.is_empty() || device == "DISPLAY") =>
        {
            crate::user32::monitor::display_source(None)
        }
        _ => {
            log::debug!("CreateDC: only active display devices are supported");
            crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
            return 0;
        }
    };
    let Some(source) = source else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    };
    let mut dc = DcData::new(0);
    dc.display_source = Some(source);
    dc.info_dc = info_dc;
    let hdc = NEXT.fetch_add(4, Ordering::Relaxed);
    objs().lock().unwrap().insert(hdc, Obj::Dc(dc));
    hdc
}

#[derive(Clone, Copy, Debug)]
pub(super) struct WindowPeer {
    pub(super) hdc: usize,
    outer: bool,
    client: GdiRect,
}

impl DcData {
    pub(super) fn is_outer(&self) -> bool {
        self.window_peer.is_some_and(|peer| peer.outer)
    }

    fn bind_window_bitmap(&mut self, width: i32) -> usize {
        self.set_layout_width(width);
        for saved in &mut self.saved {
            saved.set_layout_width(width);
        }
        if self.bitmap == stock_handle(DEFAULT_STOCK_BITMAP) {
            let handle = NEXT.fetch_add(4, Ordering::Relaxed);
            self.bitmap = handle;
            for saved in &mut self.saved {
                saved.bitmap = handle;
            }
        }
        self.bitmap
    }
}

pub(crate) fn is_outer_dc(hdc: usize) -> bool {
    matches!(objs().lock().unwrap().get(&hdc), Some(Obj::Dc(dc)) if dc.is_outer())
}

// Reset cached DC attributes while preserving the device, its pixel format,
// backing, lock, and USER32 acquisition/paint restrictions.
pub(crate) fn reset_dc_attributes(hdc: usize) -> bool {
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return false;
    };
    if dc.window == 0 && hdc != WINDOW_DC_BASE {
        return false;
    }
    let mut state = DcState {
        bitmap: dc.bitmap,
        drawing_locked: dc.drawing_locked,
        ..DcState::default()
    };
    if !state.replace_visible_clip(dc.paint_clip.clone(), dc.acquisition_clip.clone()) {
        return false;
    }
    dc.state = state;
    dc.saved.clear();
    true
}

fn window_surface(width: i32, height: i32) -> Option<BitmapData> {
    if width <= 0 || height <= 0 {
        return None;
    }
    let (w, h) = (width as usize, height as usize);
    let stride = w * 4;
    let byte_len = stride.checked_mul(h).filter(|&n| n <= 256 * 1024 * 1024)?;
    let bits = unsafe { crate::heap::alloc(byte_len, true) };
    if bits.is_null() {
        return None;
    }
    Some(BitmapData {
        dimension: (0, 0),
        width: w,
        height: h,
        bpp: 32,
        planes: 1,
        top_down: true,
        is_dib: false,
        masks: None,
        colors: Arc::default(),
        backing: BitmapBuffer::owned(bits as usize),
        stride,
        byte_len,
    })
}

fn preserve_window_pixels(m: &HashMap<usize, Obj>, dc: &DcData, next: &BitmapData) -> bool {
    if dc.bitmap == stock_handle(DEFAULT_STOCK_BITMAP) {
        return true;
    }
    let Some(Obj::Bitmap(old)) = m.get(&dc.bitmap) else {
        return false;
    };
    if old.bpp != 32 || !old.top_down || !old.valid_pixels(false) || !next.valid_pixels(true) {
        return false;
    }
    for y in 0..next.height.min(old.height) {
        // next always refers to a fresh allocation, or a subview thereof.
        unsafe {
            std::ptr::copy_nonoverlapping(
                (old.bits_ptr() as *const u8).add(y * old.stride),
                (next.bits_ptr() as *mut u8).add(y * next.stride),
                4 * next.width.min(old.width),
            );
        }
    }
    true
}

/// A USER32 caller may request a backing store for an offscreen window.
/// Only GDI-rendered pixels are retained. The HDC and its saved states
/// keep the same bitmap handle across client or outer-window resizes.
pub(crate) fn ensure_window_bitmap(hdc: usize, width: i32, height: i32) -> bool {
    if width <= 0 || height <= 0 {
        return false;
    }
    let hwnd = {
        let m = objs().lock().unwrap();
        let Some(Obj::Dc(dc)) = m.get(&hdc) else {
            return false;
        };
        let hwnd = dc.window;
        if hwnd == 0 || hwnd == crate::user32::window::DESKTOP_HWND {
            return false;
        }
        if let Some(Obj::Bitmap(bm)) = m.get(&dc.bitmap) {
            if (bm.width, bm.height) == (width as usize, height as usize) {
                return true;
            }
            if let Some(peer) = dc.window_peer {
                if peer.outer {
                    return false;
                }
                let Some(Obj::Dc(outer)) = m.get(&peer.hdc) else {
                    return false;
                };
                let Some(Obj::Bitmap(full)) = m.get(&outer.bitmap) else {
                    return false;
                };
                let (Some(w), Some(h)) = (
                    width.checked_add((full.width - bm.width) as i32),
                    height.checked_add((full.height - bm.height) as i32),
                ) else {
                    return false;
                };
                let mut client = peer.client;
                client.right = client.left + width;
                client.bottom = client.top + height;
                drop(m);
                return window_outer_dc(hwnd, w, h, client) != 0;
            }
        }
        hwnd
    };
    let Some(next) = window_surface(width, height) else {
        return false;
    };
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return false;
    };
    if dc.window != hwnd || dc.window_peer.is_some() || !preserve_window_pixels(&m, dc, &next) {
        return false;
    }
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return false;
    };
    let handle = dc.bind_window_bitmap(width);
    let old = m.insert_backing(handle, next);
    drop(m);
    drop(old);
    true
}

/// A window DC has its own state and origin, but writes the client area
/// of the same allocation as GetDC. A shared owner retains the pixels
/// even if one view is replaced while the other has an in-flight clone.
pub(crate) fn window_outer_dc(hwnd: usize, width: i32, height: i32, client: GdiRect) -> usize {
    if hwnd == 0
        || hwnd == crate::user32::window::DESKTOP_HWND
        || client.left < 0
        || client.top < 0
        || client.left >= client.right
        || client.top >= client.bottom
        || client.right > width
        || client.bottom > height
    {
        return 0;
    }
    let hdc = WINDOW_DC_BASE | (hwnd & 0x00ff_fffc);
    {
        let m = objs().lock().unwrap();
        let Some(Obj::Dc(dc)) = m.get(&hdc) else {
            return 0;
        };
        if dc.window != hwnd || dc.is_outer() {
            return 0;
        }
        if let Some(peer) = dc.window_peer {
            let Some(Obj::Dc(other)) = m.get(&peer.hdc) else {
                return 0;
            };
            if let Some(Obj::Bitmap(bm)) = m.get(&other.bitmap) {
                if (bm.width, bm.height, peer.client) == (width as usize, height as usize, client) {
                    return peer.hdc;
                }
            }
        }
    }
    let Some(full) = window_surface(width, height) else {
        return 0;
    };
    let (w, h) = (
        (client.right - client.left) as usize,
        (client.bottom - client.top) as usize,
    );
    let offset = client.top as usize * full.stride + client.left as usize * 4;
    let sub = BitmapData {
        width: w,
        height: h,
        byte_len: (h - 1) * full.stride + w * 4,
        backing: BitmapBuffer::external(full.bits_ptr() + offset, Some(full.backing.clone())),
        ..full.clone()
    };
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return 0;
    };
    if dc.window != hwnd || dc.is_outer() {
        return 0;
    }
    let locked = dc.drawing_locked;
    let outer_hdc = if let Some(peer) = dc.window_peer {
        let Some(Obj::Dc(outer)) = m.get(&peer.hdc) else {
            return 0;
        };
        if outer.window != hwnd || !outer.is_outer() || !preserve_window_pixels(&m, outer, &full) {
            return 0;
        }
        peer.hdc
    } else {
        NEXT.fetch_add(4, Ordering::Relaxed)
    };
    if !preserve_window_pixels(&m, dc, &sub) {
        return 0;
    }
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        return 0;
    };
    let child_bm = dc.bind_window_bitmap(sub.width as i32);
    dc.window_peer = Some(WindowPeer {
        hdc: outer_hdc,
        outer: false,
        client,
    });
    let Obj::Dc(outer) = m
        .entry(outer_hdc)
        .or_insert_with(|| Obj::Dc(DcData::new(hwnd)))
    else {
        return 0;
    };
    outer.window_peer = Some(WindowPeer {
        hdc,
        outer: true,
        client,
    });
    outer.drawing_locked = locked;
    let outer_bm = outer.bind_window_bitmap(width);
    let old_child = m.insert_backing(child_bm, sub);
    let old_outer = m.insert_backing(outer_bm, full);
    drop(m);
    drop((old_child, old_outer));
    outer_hdc
}

pub unsafe extern "win64" fn GetTransform(hdc: usize, which: u32, out: *mut XFORM) -> BOOL {
    if !guest_buffer(out, 1, true) {
        return FALSE;
    }
    dc_attr(hdc, FALSE, |dc| {
        let transform = match which {
            0x203 => dc.world_xform,
            0x304 => dc.page_to_device(),
            0x204 => dc.world_to_vport,
            0x402 if dc.vport_to_world_valid => dc.vport_to_world,
            _ => return FALSE,
        };
        out.write_unaligned(transform);
        TRUE
    })
}

pub unsafe extern "win64" fn GetMiterLimit(hdc: usize, out: *mut f32) -> BOOL {
    if !out.is_null() && !guest_buffer(out, 1, true) {
        return FALSE;
    }
    dc_attr(hdc, FALSE, |dc| {
        if !out.is_null() {
            out.write_unaligned(dc.miter_limit);
        }
        TRUE
    })
}

// The syscall receives the bit pattern in an integer argument slot. GDI32
// takes a float in xmm1 and checks the public lower bound before dispatch.
pub(crate) unsafe fn set_miter_limit_bits(hdc: usize, bits: u32, old: *mut f32) -> BOOL {
    if !old.is_null() && !guest_buffer(old, 1, true) {
        return FALSE;
    }
    change_dc_attr(hdc, FALSE, |dc| {
        if !old.is_null() {
            old.write_unaligned(dc.miter_limit);
        }
        dc.miter_limit = f32::from_bits(bits);
        TRUE
    })
}

pub unsafe extern "win64" fn SetMiterLimit(hdc: usize, limit: f32, old: *mut f32) -> BOOL {
    if !limit.is_finite() || limit < 1.0 {
        return FALSE;
    }
    set_miter_limit_bits(hdc, limit.to_bits(), old)
}

/// Active per-DC `(exScale, eyScale)` font scale set via `NtGdiSetFontXform`.
pub(crate) fn font_xform(hdc: usize) -> Option<(f32, f32)> {
    match objs().lock().unwrap().get(&hdc) {
        Some(Obj::Dc(dc)) => dc.font_xform,
        _ => None,
    }
}

/// `ntgdi.h:217` `NtGdiSetFontXform(HDC, DWORD dwxScale, DWORD dwyScale)`:
/// sets or resets (`0.0, 0.0`) the per-DC IEEE-754 font X/Y scale factors.
/// Like `NtGdiSetMiterLimit`, the Win64 syscall passes IEEE-754 `f32` bit
/// patterns in integer GPR slots.
pub(crate) unsafe fn set_font_xform_bits(hdc: usize, dwx_scale: u32, dwy_scale: u32) -> BOOL {
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get_mut(&hdc) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let ex = f32::from_bits(dwx_scale);
    let ey = f32::from_bits(dwy_scale);
    if !ex.is_finite() || !ey.is_finite() || ex < 0.0 || ey < 0.0 {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    // Either both 0.0 (clear override back to 1.0x1.0) or both strictly positive.
    if (ex == 0.0) != (ey == 0.0) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    dc.font_xform = (ex != 0.0).then_some((ex, ey));
    TRUE
}

pub unsafe extern "win64" fn SetMapperFlags(hdc: usize, flags: u32) -> u32 {
    change_dc_attr(hdc, u32::MAX, |dc| {
        std::mem::replace(&mut dc.mapper_flags, flags)
    })
}

pub unsafe extern "win64" fn GetRelAbs(hdc: usize, _reserved: u32) -> i32 {
    dc_attr(hdc, 0, |dc| dc.rel_abs_mode)
}

pub unsafe extern "win64" fn SetRelAbs(hdc: usize, mode: i32) -> i32 {
    if !matches!(mode, 1 | 2) {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    change_dc_attr(hdc, 0, |dc| std::mem::replace(&mut dc.rel_abs_mode, mode))
}

pub unsafe extern "win64" fn SetMetaRgn(hdc: usize) -> i32 {
    change_device_attr(hdc, RGN_ERROR, |dc| {
        if dc.clip_rgn.is_some() && !dc.emf_attr(28, &[]) { return RGN_ERROR; }
        if let Some(app) = dc.clip_rgn.take() {
            dc.meta_rgn = Some(dc.combined_clip.take().unwrap_or(app));
        }
        dc.meta_rgn
            .as_ref()
            .map_or(RGN_ERROR, RegionData::complexity)
    })
}

pub unsafe extern "win64" fn GetMetaRgn(hdc: usize, hrgn: usize) -> i32 {
    GetRandomRgn(hdc, hrgn, i32::MIN | 2)
}

pub unsafe extern "win64" fn GetRandomRgn(hdc: usize, hrgn: usize, code: i32) -> i32 {
    // The public GetClipRgn and GetMetaRgn wrappers request RTL mirroring.
    // The base GetRandomRgn operation returns raw device coordinates.
    let kind = code as u32 & 0x7fff_ffff;
    let mut m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        return -1;
    };
    let mirror_width = (code < 0 && dc.rtl()).then_some(dc.layout_width);
    let mut region = match kind {
        1..=3 => {
            let src = match kind {
                1 => dc.clip_rgn.as_ref(),
                2 => dc.meta_rgn.as_ref(),
                _ => dc.app_meta_clip(),
            };
            let Some(src) = src else { return 0 };
            let Some(copy) = src.try_clone_bands() else {
                return -1;
            };
            copy
        }
        4 if dc.drawing_locked && !dc.drawing_lock_bypass => RegionData::empty(),
        4 if dc.window == 0 => {
            let bounds = if let Some(source) = dc.display_source {
                let displays = crate::macos::display::get();
                let Some(monitor) = displays.monitors.get(source as usize) else {
                    return -1;
                };
                let rect = monitor.rect;
                RegionData::from_rect(rect.left, rect.top, rect.right, rect.bottom)
            } else if hdc == WINDOW_DC_BASE || dc.printer.is_some() {
                let rect = dc_device_bounds(&m, dc);
                RegionData::from_rect(rect.left, rect.top, rect.right, rect.bottom)
            } else if dc.bitmap == stock_handle(DEFAULT_STOCK_BITMAP) {
                RegionData::from_rect(0, 0, 1, 1)
            } else {
                let Some(Obj::Bitmap(bm)) = m.get(&dc.bitmap) else {
                    return -1;
                };
                RegionData::from_rect(0, 0, bm.width as i32, bm.height as i32)
            };
            if let Some(visible) = &dc.visible_clip {
                let Some(clipped) = RegionData::intersect(&bounds, visible) else {
                    return -1;
                };
                clipped
            } else {
                bounds
            }
        }
        4 => {
            // USER32 can acquire the GDI lock itself. Query the window after
            // releasing it, then check ownership again before writing.
            let hwnd = dc.window;
            let outer = dc.is_outer();
            drop(m);
            let mut window = GdiRect::default();
            if crate::user32::window::GetWindowRect(hwnd as _, (&mut window as *mut GdiRect).cast())
                == FALSE
            {
                return -1;
            }
            let bounds = if outer {
                window
            } else {
                let Some(origin) = crate::user32::window::client_origin_screen(hwnd) else {
                    return -1;
                };
                let mut client = GdiRect::default();
                if crate::user32::window::GetClientRect(
                    hwnd as _,
                    (&mut client as *mut GdiRect).cast(),
                ) == FALSE
                {
                    return -1;
                }
                let (Some(right), Some(bottom)) = (
                    origin.x.checked_add(client.right),
                    origin.y.checked_add(client.bottom),
                ) else {
                    return -1;
                };
                GdiRect {
                    left: origin.x,
                    top: origin.y,
                    right,
                    bottom,
                }
            };
            let mut visible =
                RegionData::from_rect(bounds.left, bounds.top, bounds.right, bounds.bottom);
            if let Some(mut shape) = crate::user32::window::window_shape(hwnd) {
                if !offset_checked(&mut shape, window.left, window.top) {
                    return -1;
                }
                let Some(clipped) = RegionData::intersect(&visible, &shape) else {
                    return -1;
                };
                visible = clipped;
            }
            m = objs().lock().unwrap();
            let Some(Obj::Dc(current)) = m.get(&hdc) else {
                return -1;
            };
            if current.window != hwnd {
                return -1;
            }
            if let Some(paint) = &current.visible_clip {
                let Some(mut copy) = paint.try_clone_bands() else {
                    return -1;
                };
                if !offset_checked(&mut copy, bounds.left, bounds.top) {
                    return -1;
                }
                let Some(clipped) = RegionData::intersect(&visible, &copy) else {
                    return -1;
                };
                visible = clipped;
            }
            visible
        }
        _ => return -1,
    };
    if let Some(width) = mirror_width {
        if mirror_region(&mut region, width) == FALSE {
            return -1;
        }
    }
    let Some(Obj::Region(dst)) = m.get_mut(&hrgn) else {
        return -1;
    };
    if dst.replace(region).is_none() {
        return -1;
    }
    1
}

pub(super) fn offset_checked(region: &mut RegionData, x: i32, y: i32) -> bool {
    let rc = region.extents;
    if rc.left.checked_add(x).is_none()
        || rc.top.checked_add(y).is_none()
        || rc.right.checked_add(x).is_none()
        || rc.bottom.checked_add(y).is_none()
    {
        return false;
    }
    region.offset(x, y);
    true
}

pub(crate) fn mirror_region(region: &mut RegionData, width: i32) -> BOOL {
    if width.checked_sub(region.extents.right).is_none()
        || width.checked_sub(region.extents.left).is_none()
    {
        return FALSE;
    }
    // Reverse each band so the representation stays sorted left-to-right.
    for band in region.rects.chunk_by_mut(|a, b| a.top == b.top) {
        band.reverse();
        for r in band {
            let Some(left) = width.checked_sub(r.right) else {
                return FALSE;
            };
            let Some(right) = width.checked_sub(r.left) else {
                return FALSE;
            };
            r.left = left;
            r.right = right;
        }
    }
    region.recompute_extents();
    TRUE
}

pub unsafe extern "win64" fn MirrorRgn(hwnd: usize, hrgn: usize) -> BOOL {
    let mut rect = GdiRect::default();
    if crate::user32::window::GetWindowRect(hwnd as _, (&mut rect as *mut GdiRect).cast()) == FALSE
    {
        return FALSE;
    }
    let Some(width) = rect.right.checked_sub(rect.left) else {
        return FALSE;
    };
    let mut m = objs().lock().unwrap();
    let Some(Obj::Region(region)) = m.get_mut(&hrgn) else {
        return FALSE;
    };
    region
        .mutate(|data| (mirror_region(data, width) != FALSE).then_some(TRUE))
        .unwrap_or(FALSE)
}

// Pairwise unions avoid re-scanning all previous bands for every incoming
// rectangle. The number of levels is bounded by the input count.
unsafe fn decode_region(xf: *const XFORM, bytes: u32, data: *const u8) -> Option<RegionData> {
    if bytes < 32 || !guest_buffer(data, 32, false) {
        return None;
    }
    let header = data.cast::<[u32; 4]>().read_unaligned();
    let n = header[2] as usize;
    if header[0] < 32
        || header[0] > bytes
        || n > RegionData::MAX_RECTS
        || n > (bytes as usize - 32) / 16
        || !guest_buffer(data, 32 + n * 16, false)
    {
        return None;
    }
    let xf = if xf.is_null() {
        XFORM::identity()
    } else {
        if !guest_buffer(xf, 1, false) {
            return None;
        }
        let v = xf.read_unaligned();
        if !v.is_finite() {
            return None;
        }
        v
    };
    let mut levels: Vec<Option<RegionData>> = Vec::new();
    let rects = data.add(32).cast::<GdiRect>();
    let mut budget = 1usize << 23;
    for i in 0..n {
        let r = rects.add(i).read_unaligned();
        if r.left >= r.right || r.top >= r.bottom {
            continue;
        }
        let point = |x, y| DcState::map_point(xf, POINT { x, y });
        let a = point(r.left, r.top);
        let c = point(r.right, r.bottom);
        let mut next = if xf.eM12 == 0.0 && xf.eM21 == 0.0 {
            RegionData::from_rect(a.x, a.y, c.x, c.y)
        } else {
            let pts = vec![a, point(r.right, r.top), c, point(r.left, r.bottom)];
            let low = pts.iter().map(|p| p.y).min()?;
            let high = pts.iter().map(|p| p.y).max()?;
            budget = budget.checked_sub(high.abs_diff(low) as usize)?;
            RegionData::contours(&[pts], true, None)?
        };
        let mut level = 0;
        loop {
            if level == levels.len() {
                levels.push(Some(next));
                break;
            }
            let Some(other) = levels[level].take() else {
                levels[level] = Some(next);
                break;
            };
            next = RegionData::union(&other, &next)?;
            level += 1;
        }
    }
    levels
        .into_iter()
        .flatten()
        .try_fold(RegionData::empty(), |r, item| RegionData::union(&r, &item))
}

pub unsafe extern "win64" fn ExtCreateRegion(
    xf: *const XFORM,
    bytes: u32,
    data: *const u8,
) -> usize {
    decode_region(xf, bytes, data).map_or(0, alloc_region)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn rtl_mapping_distinguishes_logical_and_device_clip_and_reflows_on_selection() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bm = CreateCompatibleBitmap(dc, 100, 32);
            let other = CreateCompatibleBitmap(dc, 60, 32);
            let original = SelectObject(dc, bm);
            assert_eq!(SetLayout(dc, 1), 0);
            assert_eq!(GetLayout(dc), 1);
            assert_eq!(GetMapMode(dc), MM_ANISOTROPIC);
            let mut p = POINT { x: 1000, y: 1000 };
            assert_eq!(LPtoDP(dc, &mut p, 1), TRUE);
            assert_eq!(p, POINT { x: -901, y: 1000 });
            assert_eq!(DPtoLP(dc, &mut p, 1), TRUE);
            assert_eq!(p, POINT { x: 1000, y: 1000 });
            let mut xf = XFORM::identity();
            assert_eq!(GetTransform(dc, 0x204, &mut xf), TRUE);
            assert_eq!((xf.eM11, xf.eDx), (-1.0, 99.0));
            let r = CreateRectRgn(0, 0, 0, 0);
            let mut box_ = GdiRect::default();
            assert_eq!(IntersectClipRect(dc, 10, 10, 20, 20), SIMPLEREGION);
            assert_eq!(GetClipRgn(dc, r), 1);
            assert_eq!(GetRgnBox(r, &mut box_), SIMPLEREGION);
            assert_eq!((box_.left, box_.right), (10, 20));
            assert_eq!(GetRandomRgn(dc, r, 1), 1);
            assert_eq!(GetRgnBox(r, &mut box_), SIMPLEREGION);
            assert_eq!((box_.left, box_.right), (80, 90));
            assert_eq!(SetLayout(dc, 0), 1);
            assert_eq!(GetClipBox(dc, &mut box_), SIMPLEREGION);
            assert_eq!((box_.left, box_.right), (80, 90));
            assert_eq!(IntersectClipRect(dc, 80, 10, 85, 20), SIMPLEREGION);
            assert_eq!(SetLayout(dc, 1), 0);
            assert_eq!(GetClipBox(dc, &mut box_), SIMPLEREGION);
            assert_eq!((box_.left, box_.right), (15, 20));
            assert_eq!(OffsetClipRgn(dc, 5, 5), SIMPLEREGION);
            assert_eq!(GetClipBox(dc, &mut box_), SIMPLEREGION);
            assert_eq!(
                (box_.left, box_.right, box_.top, box_.bottom),
                (20, 25, 15, 25)
            );
            assert_eq!(SetRectRgn(r, 2, 4, 7, 20), TRUE);
            assert_eq!(SelectClipRgn(dc, r), SIMPLEREGION);
            assert_eq!(PtVisible(dc, 2, 4), TRUE);
            assert_eq!(PtVisible(dc, 7, 4), FALSE);
            assert_eq!(GetRandomRgn(dc, r, 1), 1);
            assert_eq!(GetRgnBox(r, &mut box_), SIMPLEREGION);
            assert_eq!((box_.left, box_.right), (93, 98));
            assert_eq!(SelectClipRgn(dc, 0), SIMPLEREGION);
            assert_eq!(SaveDC(dc), 1);
            assert_eq!(SelectObject(dc, other), bm);
            assert_eq!(GetTransform(dc, 0x204, &mut xf), TRUE);
            assert_eq!(xf.eDx, 59.0);
            assert_eq!(SetLayout(dc, 0), 1);
            assert_eq!(RestoreDC(dc, -1), TRUE);
            assert_eq!(GetLayout(dc), 1);
            assert_eq!(GetCurrentObject(dc, OBJ_BITMAP), bm);
            assert_eq!(GetTransform(dc, 0x204, &mut xf), TRUE);
            assert_eq!(xf.eDx, 99.0);
            SetMapMode(dc, MM_LOMETRIC);
            assert_eq!(GetMapMode(dc), MM_ANISOTROPIC);
            SetMapMode(dc, MM_TEXT);
            assert_eq!(GetMapMode(dc), MM_ANISOTROPIC);
            assert_eq!(SetLayout(dc, 2), u32::MAX);
            assert_eq!(GetLayout(dc), 1);
            assert_eq!(SetLayout(dc, 0), 1);
            assert_eq!(GetMapMode(dc), MM_ANISOTROPIC);
            SelectObject(dc, original);
            DeleteObject(bm);
            DeleteObject(other);
            DeleteObject(r);
            DeleteDC(dc);
            assert_eq!(GetLayout(dc), u32::MAX);
            assert_eq!(SetLayout(dc, 1), u32::MAX);
        }
    }

    #[test]
    fn rtl_bitblt_mirrors_colors_unless_orientation_is_preserved() {
        unsafe {
            let src = CreateCompatibleDC(0);
            let dst = CreateCompatibleDC(0);
            let bm1 = CreateCompatibleBitmap(src, 2, 1);
            let bm2 = CreateCompatibleBitmap(dst, 8, 4);
            let orig1 = SelectObject(src, bm1);
            let orig2 = SelectObject(dst, bm2);
            SetPixel(src, 0, 0, 0x112233);
            SetPixel(src, 1, 0, 0xaabbcc);
            assert_eq!(SetLayout(dst, 1), 0);
            assert_eq!(BitBlt(dst, 0, 0, 2, 1, src, 0, 0, SRCCOPY), TRUE);
            assert_eq!(
                BitBlt(dst, 0, 1, 2, 1, src, 0, 0, SRCCOPY | 0x80000000),
                TRUE
            );
            assert_eq!(SetLayout(dst, 9), 1);
            assert_eq!(BitBlt(dst, 0, 2, 2, 1, src, 0, 0, SRCCOPY), TRUE);
            assert_eq!(PatBlt(dst, 0, 3, 2, 1, WHITENESS), TRUE);
            assert_eq!(SetLayout(dst, 0), 9);
            for (y, first, second) in [
                (0, 0xaabbcc, 0x112233),
                (1, 0x112233, 0xaabbcc),
                (2, 0x112233, 0xaabbcc),
                (3, 0xffffff, 0xffffff),
            ] {
                assert_eq!(GetPixel(dst, 5, y), 0);
                assert_eq!(GetPixel(dst, 6, y), first);
                assert_eq!(GetPixel(dst, 7, y), second);
            }
            SelectObject(src, orig1);
            SelectObject(dst, orig2);
            DeleteObject(bm1);
            DeleteObject(bm2);
            DeleteDC(src);
            DeleteDC(dst);
        }
    }

    #[test]
    fn alpha_mirrors_destination_pixels_preserves_orientation_and_checks_sources() {
        unsafe {
            let src = CreateCompatibleDC(0);
            let dst = CreateCompatibleDC(0);
            let a = CreateCompatibleBitmap(src, 2, 1);
            let b = CreateCompatibleBitmap(dst, 8, 4);
            let old_a = SelectObject(src, a);
            let old_b = SelectObject(dst, b);
            SetPixel(src, 0, 0, 0x123456);
            SetPixel(src, 1, 0, 0xabcdef);
            let paint = |row| GdiAlphaBlend(dst, 1, row, 4, 1, src, 0, 0, 2, 1, 0x00ff0000);
            assert_eq!(SetLayout(dst, 1), 0);
            assert_eq!(paint(0), TRUE);
            assert_eq!(SetLayout(dst, 9), 1);
            assert_eq!(paint(1), TRUE);
            assert_eq!(SetLayout(src, 1), 0);
            assert_eq!(paint(2), FALSE);
            assert_eq!(SetLayout(src, 9), 1);
            assert_eq!(paint(3), TRUE);
            assert_eq!(SetLayout(dst, 0), 9);
            let row = |y| [2, 3, 4, 5, 6, 7].map(|x| GetPixel(dst, x, y));
            assert_eq!(row(0), [0, 0xabcdef, 0xabcdef, 0x123456, 0x123456, 0]);
            assert_eq!(row(1), [0, 0x123456, 0x123456, 0xabcdef, 0xabcdef, 0]);
            assert_eq!(row(2), [0; 6]);
            assert_eq!(row(3), row(1));
            assert_eq!(
                GdiAlphaBlend(dst, 5, 1, -2, 1, src, 0, 0, 2, 1, 0x00ff0000),
                FALSE
            );
            SelectObject(src, old_a);
            SelectObject(dst, old_b);
            assert_eq!(DeleteObject(a), TRUE);
            assert_eq!(DeleteObject(b), TRUE);
            assert_eq!(DeleteDC(src), TRUE);
            assert_eq!(DeleteDC(dst), TRUE);
        }
    }

    #[test]
    fn virtual_mapping_uses_physical_units_without_changing_device_caps() {
        unsafe {
            type Set = unsafe extern "win64" fn(usize, u32, u32, u32, u32) -> BOOL;
            let set: Set =
                std::mem::transmute(crate::lookup("gdi32.dll", "SetVirtualResolution").unwrap());
            let dc = CreateCompatibleDC(0);
            let (px, mm) = (GetDeviceCaps(dc, 8), GetDeviceCaps(dc, 4));
            let logical = POINT { x: 1000, y: 1000 };
            let mapped = || {
                let mut p = logical;
                assert_eq!(LPtoDP(dc, &mut p, 1), TRUE);
                p
            };
            assert_eq!(set(dc, 4000, 1000, 400, 200), TRUE);
            assert_eq!(mapped(), logical);
            assert_eq!(SetMapMode(dc, MM_LOMETRIC), MM_TEXT);
            assert_eq!(mapped(), POINT { x: 1000, y: -500 });
            assert_eq!(SaveDC(dc), 1);
            assert_eq!(set(dc, 8000, 1000, 400, 200), TRUE);
            assert_eq!(mapped(), POINT { x: 1000, y: -500 });
            assert_eq!(set(dc, 0, 0, 1, 0), FALSE);
            SetMapMode(dc, MM_TEXT);
            SetMapMode(dc, MM_LOMETRIC);
            assert_eq!(mapped(), POINT { x: 2000, y: -500 });
            assert_eq!(RestoreDC(dc, -1), TRUE);
            SetMapMode(dc, MM_TEXT);
            SetMapMode(dc, MM_LOMETRIC);
            assert_eq!(mapped(), POINT { x: 1000, y: -500 });
            assert_eq!((GetDeviceCaps(dc, 8), GetDeviceCaps(dc, 4)), (px, mm));
            assert_eq!(set(dc, 0, 0, 0, 0), TRUE);
            SetMapMode(dc, MM_TEXT);
            SetMapMode(dc, MM_LOMETRIC);
            let mut viewport = SIZE { cx: 0, cy: 0 };
            assert_eq!(GetViewportExtEx(dc, &mut viewport), TRUE);
            assert_eq!(viewport.cx, px);
            assert_eq!(DeleteDC(dc), TRUE);
            assert_eq!(set(dc, 1, 2, 3, 4), FALSE);
        }
    }

    #[test]
    fn borrowed_desktop_and_window_dcs_resist_deletion() {
        unsafe {
            let existed = objs().lock().unwrap().contains_key(&WINDOW_DC_BASE);
            let desktop = window_dc(0);
            assert_eq!(GetObjectType(desktop), OBJ_DC);
            assert_eq!(DeleteDC(desktop), FALSE);
            assert_eq!(
                dc_window_handle(desktop),
                crate::user32::window::DESKTOP_HWND
            );
            assert_eq!(DeleteObject(desktop), FALSE);
            let window = 0x00fa_4ca8;
            let borrowed = window_dc(window);
            assert_eq!(DeleteDC(borrowed), FALSE);
            assert_eq!(dc_window_handle(borrowed), window);
            let owned = CreateCompatibleDC(desktop);
            assert_eq!(GetObjectType(owned), OBJ_MEMDC);
            assert_eq!(DeleteDC(owned), TRUE);
            assert_eq!(DeleteDC(owned), FALSE);
            forget_window_dc(window);
            assert_eq!(dc_window_handle(borrowed), 0);
            if !existed {
                objs().lock().unwrap().remove(&desktop);
            }
        }
    }

    #[test]
    fn active_display_dc_and_information_context_keep_device_identity() {
        unsafe {
            let primary = crate::user32::monitor::display_source(None).unwrap();
            let display = b"dIsPlAy\0".as_ptr().cast();
            let dc = CreateICA(display, null(), null(), null());
            assert_ne!(dc, 0);
            assert_eq!(GetObjectType(dc), OBJ_DC);
            assert_eq!(dc_window_handle(dc), 0);
            assert_eq!(display_dc_source(dc), Some(primary));
            let bitmap = CreateCompatibleBitmap(dc, 2, 2);
            assert_eq!(SelectObject(dc, bitmap), 0);
            assert_eq!(DeleteObject(bitmap), TRUE);
            let memory = CreateCompatibleDC(dc);
            assert_eq!(GetObjectType(memory), OBJ_MEMDC);
            assert_eq!(display_dc_source(memory), None);
            assert_eq!(DeleteDC(memory), TRUE);
            let mut wide = vec![0u8];
            let name = format!(r"\\.\Display{}\Monitor0", primary + 1);
            wide.extend(name.encode_utf16().chain([0]).flat_map(u16::to_ne_bytes));
            let named = CreateDCW(null(), wide.as_ptr().add(1).cast(), null(), null());
            assert_eq!(display_dc_source(named), Some(primary));
            assert_eq!(GetDeviceCaps(named, 8), GetDeviceCaps(dc, 8));
            let sys = CreateRectRgn(0, 0, 0, 0);
            let mut rect = GdiRect::default();
            assert_eq!(GetRandomRgn(named, sys, 4), 1);
            assert_eq!(GetRgnBox(sys, &mut rect), SIMPLEREGION);
            assert_eq!(rect.right - rect.left, GetDeviceCaps(named, 8));
            assert_eq!(rect.bottom - rect.top, GetDeviceCaps(named, 10));
            assert_eq!(DeleteObject(sys), TRUE);
            assert_eq!(DeleteDC(named), TRUE);
            assert_eq!(display_dc_source(named), None);
            assert_eq!(DeleteDC(dc), TRUE);
            assert_eq!(CreateICA(null(), null(), null(), null()), 0);
            assert_eq!(
                CreateDCA(b"WINSPOOL\0".as_ptr().cast(), null(), null(), null()),
                0
            );
            assert_eq!(
                CreateDCA(
                    display,
                    b"\\\\.\\DISPLAY0\0".as_ptr().cast(),
                    null(),
                    null()
                ),
                0
            );
        }
    }

    #[test]
    fn right_to_left_help_keeps_button_bevel_and_reflects_only_ink() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bitmap = CreateCompatibleBitmap(dc, 40, 20);
            let old = SelectObject(dc, bitmap);
            assert_eq!(draw_frame_control(dc, 0, 0, 20, 20, 1, 4), Ok(2));
            assert_eq!(
                draw_mirrored_caption_help_state(dc, 20, 0, 40, 20, 4),
                Ok(2)
            );
            let mut differs = false;
            for y in 0..20 {
                for x in 0..20 {
                    let bevel = x < 2 || x >= 18 || y < 2 || y >= 18;
                    let at = GetPixel(dc, x, y);
                    assert_eq!(at, GetPixel(dc, if bevel { 20 + x } else { 39 - x }, y));
                    differs |= at != GetPixel(dc, 20 + x, y);
                }
            }
            assert!(differs);
            SelectObject(dc, old);
            DeleteObject(bitmap);
            DeleteDC(dc);
        }
    }

    #[test]
    fn outer_and_client_dcs_share_pixels_during_resize_and_drawing_lock() {
        unsafe {
            let hwnd = 0x00fd7a28;
            let dc = window_dc(hwnd);
            assert!(ensure_window_bitmap(dc, 4, 3));
            assert_eq!(SetPixel(dc, 1, 1, 0x123456), 0x123456);
            let child_bm = GetCurrentObject(dc, OBJ_BITMAP);
            let client = GdiRect {
                left: 2,
                top: 3,
                right: 6,
                bottom: 6,
            };
            let outer = window_outer_dc(hwnd, 8, 7, client);
            assert_ne!(outer, 0);
            assert_ne!(outer, dc);
            assert!(is_outer_dc(outer));
            assert!(!is_outer_dc(dc));
            assert_eq!(dc_window_handle(outer), hwnd);
            assert_eq!(window_outer_dc(hwnd, 8, 7, client), outer);
            assert_eq!(GetCurrentObject(dc, OBJ_BITMAP), child_bm);
            let full_bm = GetCurrentObject(outer, OBJ_BITMAP);
            assert_ne!(child_bm, full_bm);
            assert_eq!(GetPixel(outer, 3, 4), 0x123456);
            assert_eq!(SetPixel(outer, 5, 5, 0xaabbcc), 0xaabbcc);
            assert_eq!(GetPixel(dc, 3, 2), 0xaabbcc);
            assert_eq!(SetPixel(outer, 0, 0, 0x234567), 0x234567);
            assert_eq!(SetPixel(dc, 4, 2, 0x334455), CLR_INVALID);
            assert!(set_drawing_locked(dc, true));
            assert_eq!(SetPixel(outer, 0, 0, 0xabcdef), CLR_INVALID);
            assert_eq!(SaveDC(dc), 1);
            assert!(bypass_drawing_lock(dc, true));
            assert_eq!(RestoreDC(dc, -1), TRUE);
            assert_eq!(SetPixel(dc, 1, 1, 0x123456), 0x123456);
            assert_eq!(SetPixel(outer, 0, 0, 0xabcdef), CLR_INVALID);
            assert!(bypass_drawing_lock(dc, false));
            assert_eq!(SetPixel(dc, 1, 1, 0x654321), CLR_INVALID);
            assert!(set_drawing_locked(outer, false));
            assert_eq!(GetPixel(dc, 1, 1), 0x123456);
            assert!(ensure_window_bitmap(dc, 6, 5));
            assert_eq!(GetCurrentObject(dc, OBJ_BITMAP), child_bm);
            assert_eq!(GetCurrentObject(outer, OBJ_BITMAP), full_bm);
            assert_eq!(GetPixel(outer, 0, 0), 0x234567);
            assert_eq!(GetPixel(dc, 3, 2), 0xaabbcc);
            assert_eq!(SetPixel(dc, 5, 4, 0x223344), 0x223344);
            assert_eq!(GetPixel(outer, 7, 7), 0x223344);
            assert_eq!(SaveDC(dc), 1);
            assert!(set_acquisition_clip(
                dc,
                Some(RegionData::from_rect(1, 1, 4, 3))
            ));
            SetTextColor(dc, 0x123456);
            SetViewportOrgEx(dc, 3, 4, null_mut());
            assert!(reset_dc_attributes(dc));
            assert_eq!(GetTextColor(dc), 0);
            assert_eq!(GetPixel(dc, 1, 1), 0x123456);
            assert_eq!(GetPixel(dc, 5, 4), CLR_INVALID);
            assert_eq!(RestoreDC(dc, -1), FALSE);
            assert_eq!(GetPixel(outer, 7, 7), 0x223344);
            forget_window_dc(hwnd);
            for h in [outer, dc, full_bm, child_bm] {
                assert_eq!(GetObjectType(h), 0);
            }
        }
    }

    #[test]
    fn opt_in_window_store_preserves_overlap_and_dies_with_its_window() {
        unsafe {
            let hwnd = 0x00fd7a24;
            let dc = window_dc(hwnd);
            assert_eq!(dc_window_handle(dc), hwnd);
            assert_eq!(SaveDC(dc), 1);
            assert!(ensure_window_bitmap(dc, 3, 2));
            assert_eq!(SetPixel(dc, 2, 1, 0x123456), 0x123456);
            assert!(set_drawing_locked(dc, true));
            assert_eq!(SetPixel(dc, 2, 1, 0x234567), CLR_INVALID);
            assert!(ensure_window_bitmap(dc, 5, 3));
            assert!(!ensure_window_bitmap(dc, i32::MAX, i32::MAX));
            assert_eq!(RestoreDC(dc, -1), TRUE);
            let bitmap = GetCurrentObject(dc, OBJ_BITMAP);
            assert_eq!(GetPixel(dc, 2, 1), CLR_INVALID);
            assert!(set_drawing_locked(dc, false));
            assert_eq!(GetPixel(dc, 2, 1), 0x123456);
            assert_eq!(GetPixel(dc, 4, 2), 0);
            assert_eq!(DeleteObject(bitmap), FALSE);
            let other = CreateCompatibleDC(0);
            assert_eq!(SelectObject(other, bitmap), 0);
            assert!(!ensure_window_bitmap(other, 3, 2));
            DeleteDC(other);
            forget_window_dc(hwnd);
            assert_eq!(GetObjectType(bitmap), 0);
            assert_eq!(dc_window_handle(dc), 0);
        }
    }

    #[test]
    fn overflowing_region_offsets_and_nonfinite_transforms_fail_atomically() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let region = CreateRectRgn(-2, 3, 4, 7);
            let saved = CreateRectRgn(-2, 3, 4, 7);
            assert_eq!(OffsetRgn(region, i32::MAX, -1), RGN_ERROR);
            assert_eq!(OffsetRgn(region, -1, i32::MAX), RGN_ERROR);
            assert_eq!(OffsetRgn(region, i32::MIN, 2), RGN_ERROR);
            assert_eq!(EqualRgn(saved, region), TRUE);
            assert_eq!(SelectClipRgn(dc, region), SIMPLEREGION);
            assert_eq!(OffsetClipRgn(dc, i32::MAX, -1), RGN_ERROR);
            assert_eq!(GetClipRgn(dc, region), 1);
            assert_eq!(EqualRgn(saved, region), TRUE);

            assert_ne!(SetMapMode(dc, MM_ANISOTROPIC), 0);
            assert_eq!(SetViewportExtEx(dc, 4, 4, null_mut()), TRUE);
            assert_ne!(SetGraphicsMode(dc, GM_ADVANCED), 0);
            let translation = XFORM {
                eDx: 12.0,
                eDy: -2.0,
                ..XFORM::identity()
            };
            assert_eq!(SetWorldTransform(dc, &translation), TRUE);
            for n in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX] {
                let invalid = XFORM {
                    eDx: n,
                    ..translation
                };
                assert_eq!(SetWorldTransform(dc, &invalid), FALSE);
                assert_eq!(ModifyWorldTransform(dc, &invalid, MWT_RIGHTMULTIPLY), FALSE);
                let mut current = XFORM::identity();
                assert_eq!(GetWorldTransform(dc, &mut current), TRUE);
                assert_eq!(current, translation);
            }
            assert_eq!(DeleteDC(dc), TRUE);
            assert_eq!(DeleteObject(region), TRUE);
            assert_eq!(DeleteObject(saved), TRUE);
        }
    }

    #[test]
    fn rotated_visibility_uses_the_polygon_and_preserves_application_clip_bands() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bitmap = CreateBitmap(8, 8, 1, 32, null());
            let old = SelectObject(dc, bitmap);
            let region = CreateRectRgn(-5, -5, 2, 2);
            let outside = CreateRectRgn(11, 12, 16, 16);
            assert_eq!(CombineRgn(region, region, outside, RGN_OR), COMPLEXREGION);
            assert_eq!(SelectClipRgn(dc, region), COMPLEXREGION);
            let mut box_ = GdiRect::default();
            assert_eq!(GetClipBox(dc, &mut box_), SIMPLEREGION);
            let rect = GdiRect {
                left: 0,
                top: 0,
                right: 2,
                bottom: 2,
            };
            assert_eq!(box_, rect);
            assert_eq!(GetClipRgn(dc, outside), 1);
            assert_eq!(EqualRgn(outside, region), TRUE);
            assert_eq!(RectVisible(dc, &rect), TRUE);
            assert_ne!(SetGraphicsMode(dc, GM_ADVANCED), 0);
            // The transformed square is a diamond centered at (4, 4).
            // The top left corner of its bounding box is outside the
            // diamond, while a clip near its center intersects it.
            let square = GdiRect {
                right: 4,
                bottom: 4,
                ..rect
            };
            let xf = XFORM {
                eM11: 1.0,
                eM12: 1.0,
                eM21: -1.0,
                eM22: 1.0,
                eDx: 4.0,
                eDy: 0.0,
            };
            assert_eq!(SetWorldTransform(dc, &xf), TRUE);
            assert_eq!(SetRectRgn(region, 0, 0, 1, 1), TRUE);
            assert_eq!(SelectClipRgn(dc, region), SIMPLEREGION);
            assert_eq!(RectVisible(dc, &square), 1);
            assert_eq!(SetRectRgn(region, 3, 3, 5, 5), TRUE);
            assert_eq!(SelectClipRgn(dc, region), SIMPLEREGION);
            assert_eq!(RectVisible(dc, &square), 2);
            assert_eq!(SetRectRgn(region, 10, 10, 19, 19), TRUE);
            assert_eq!(SelectClipRgn(dc, region), SIMPLEREGION);
            assert_eq!(GetClipBox(dc, &mut box_), NULLREGION);
            assert_eq!(box_, GdiRect::default());
            assert_eq!(RectVisible(dc, &square), 1);
            assert_eq!(ModifyWorldTransform(dc, null(), MWT_IDENTITY), TRUE);
            assert_eq!(RectVisible(dc, &square), FALSE);
            assert_eq!(DeleteObject(region), TRUE);
            assert_eq!(DeleteObject(outside), TRUE);
            assert_eq!(SelectObject(dc, old), bitmap);
            assert_eq!(DeleteObject(bitmap), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn inaccessible_attribute_buffers_leave_drawing_state_and_regions_untouched() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bitmap = CreateBitmap(4, 2, 1, 32, null());
            let region = CreateRectRgn(0, 0, 2, 1);
            let invalid = usize::MAX as *mut u8;
            let mut raw = [0xcdu8; 10];
            let odd = raw.as_mut_ptr().add(1);
            let bad_point = invalid.cast::<POINT>();
            let bad_size = invalid.cast::<SIZE>();
            assert_eq!(MoveToEx(dc, 3, 5, null_mut()), TRUE);
            assert_eq!(MoveToEx(dc, 8, 9, bad_point), FALSE);
            assert_eq!(GetCurrentPositionEx(dc, bad_point), FALSE);
            assert_eq!(GetCurrentPositionEx(dc, odd.cast()), TRUE);
            assert_eq!(odd.cast::<[i32; 2]>().read_unaligned(), [3, 5]);
            assert_eq!(SetBrushOrgEx(dc, 7, 6, bad_point), FALSE);
            assert_eq!(GetBrushOrgEx(dc, odd.cast()), TRUE);
            assert_eq!(odd.cast::<[i32; 2]>().read_unaligned(), [0, 0]);
            assert_eq!(SetBitmapDimensionEx(bitmap, 15, 6, null_mut()), TRUE);
            assert_eq!(SetBitmapDimensionEx(bitmap, 1, 2, bad_size), FALSE);
            assert_eq!(GetBitmapDimensionEx(bitmap, bad_size), FALSE);
            assert_eq!(GetBitmapDimensionEx(bitmap, odd.cast()), TRUE);
            assert_eq!(odd.cast::<[i32; 2]>().read_unaligned(), [15, 6]);
            assert_eq!([raw[0], raw[9]], [0xcd; 2]);

            assert_ne!(SetMapMode(dc, MM_ANISOTROPIC), 0);
            assert_eq!(SetWindowOrgEx(dc, 10, 20, bad_point), FALSE);
            assert_eq!(OffsetViewportOrgEx(dc, 10, 20, bad_point), FALSE);
            assert_eq!(SetViewportExtEx(dc, 2, 4, bad_size), FALSE);
            assert_eq!(ScaleWindowExtEx(dc, 1, 2, 1, 4, bad_size), FALSE);
            assert_ne!(SetGraphicsMode(dc, GM_ADVANCED), 0);
            assert_eq!(SetWorldTransform(dc, invalid.cast()), FALSE);
            let mut xform = XFORM::identity();
            xform.eDx = 17.0;
            assert_eq!(
                CombineTransform(&mut xform, invalid.cast(), &XFORM::identity()),
                FALSE
            );
            assert_eq!(xform.eDx, 17.0);
            assert_eq!(GetWorldTransform(dc, invalid.cast()), FALSE);
            assert_eq!(ModifyWorldTransform(dc, invalid.cast(), MWT_IDENTITY), TRUE);
            let mut point = POINT { x: 2, y: 7 };
            assert_eq!(LPtoDP(dc, &mut point, 1), TRUE);
            assert_eq!((point.x, point.y), (2, 7));

            assert_eq!(GetDeviceGammaRamp(dc, invalid.cast()), FALSE);
            assert_eq!(SetDeviceGammaRamp(dc, invalid.cast()), FALSE);
            assert_eq!(CreatePenIndirect(invalid), 0);
            assert_eq!(CreateRectRgnIndirect(invalid.cast()), 0);
            assert_eq!(CreateEllipticRgnIndirect(invalid.cast()), 0);
            assert_eq!(GetRgnBox(region, invalid.cast()), RGN_ERROR);
            assert_eq!(GetClipBox(dc, invalid.cast()), RGN_ERROR);
            assert_eq!(RectVisible(dc, invalid.cast()), FALSE);
            assert_eq!(RectInRegion(region, invalid.cast()), FALSE);
            assert_eq!(GetRegionData(region, 48, invalid), 0);
            assert_eq!(GetRegionData(region, 0, null_mut()), 48);
            assert_eq!(PtInRegion(region, 1, 0), TRUE);
            assert_eq!(DeleteObject(bitmap), TRUE);
            assert_eq!(DeleteObject(region), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn transforms_and_miter_roundtrip_unaligned_through_saved_dc() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut out = [0xadu8; 26];
            let value = out.as_mut_ptr().add(1).cast::<f32>();
            assert_eq!(SetMiterLimit(dc, 0.9, value), FALSE);
            assert_eq!(value.cast::<u32>().read_unaligned(), 0xadad_adad);
            assert_eq!(SetMiterLimit(dc, 3.5, value), TRUE);
            assert_eq!(value.read_unaligned(), 10.0);
            assert_eq!(SetMapperFlags(dc, 1), 0);
            assert_eq!(SetRelAbs(dc, 2), 1);
            assert_eq!(SaveDC(dc), 1);
            assert_eq!(SetMiterLimit(dc, 4.0, null_mut()), TRUE);
            assert_eq!(SetMapperFlags(dc, 0), 1);
            assert_eq!(SetRelAbs(dc, 1), 2);
            assert_eq!(RestoreDC(dc, -1), TRUE);
            assert_eq!(GetMiterLimit(dc, value), TRUE);
            assert_eq!(value.read_unaligned(), 3.5);
            assert_eq!(SetMapperFlags(dc, 0), 1);
            assert_eq!(SetRelAbs(dc, 0), 0);
            assert_eq!(GetRelAbs(dc, 0), 2);
            assert_eq!(SetMapMode(dc, MM_ANISOTROPIC), MM_TEXT);
            assert_eq!(SetWindowExtEx(dc, 2, 4, null_mut()), TRUE);
            assert_eq!(SetViewportExtEx(dc, 8, -8, null_mut()), TRUE);
            assert_eq!(SetViewportOrgEx(dc, 1, 5, null_mut()), TRUE);
            assert_eq!(SetGraphicsMode(dc, GM_ADVANCED), GM_COMPATIBLE);
            let world = XFORM {
                eDx: 2.0,
                eDy: 1.0,
                ..XFORM::identity()
            };
            assert_eq!(SetWorldTransform(dc, &world), TRUE);
            let transform = value.cast::<XFORM>();
            assert_eq!(GetTransform(dc, 0x203, transform), TRUE);
            assert_eq!(transform.read_unaligned(), world);
            assert_eq!(GetTransform(dc, 0x304, transform), TRUE);
            let page = transform.read_unaligned();
            assert_eq!(
                (page.eM11, page.eM22, page.eDx, page.eDy),
                (4., -2., 1., 5.)
            );
            assert_eq!(GetTransform(dc, 0x204, transform), TRUE);
            let composed = transform.read_unaligned();
            assert_eq!((composed.eDx, composed.eDy), (9., 3.));
            assert_eq!(GetTransform(dc, 0x402, transform), TRUE);
            assert_eq!(transform.read_unaligned(), composed.invert().unwrap());
            assert_eq!(GetTransform(dc, 0x205, transform), FALSE);
            assert_eq!(GetTransform(dc, 0x204, null_mut()), FALSE);
            assert_eq!((out[0], out[25]), (0xad, 0xad));
            assert_eq!(DeleteDC(dc), TRUE);
            assert_eq!(SetMiterLimit(dc, 3.5, value), FALSE);
            assert_eq!(GetMiterLimit(dc, value), FALSE);
        }
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn miter_bridge_reads_xmm1_and_r8() {
        type Entry = unsafe extern "C" fn(
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            u64,
            f64,
            f64,
            f64,
            f64,
        ) -> BOOL;
        unsafe {
            let dc = CreateCompatibleDC(0);
            let set: Entry =
                std::mem::transmute(crate::lookup("gdi32.dll", "SetMiterLimit").unwrap());
            let mut old = 0f32;
            let xmm1 = f64::from_bits(4.25f32.to_bits() as u64);
            assert_eq!(
                set(
                    dc as u64,
                    0,
                    &mut old as *mut f32 as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0.,
                    xmm1,
                    0.,
                    0.
                ),
                TRUE
            );
            assert_eq!(old, 10.);
            assert_eq!(GetMiterLimit(dc, &mut old), TRUE);
            assert_eq!(old, 4.25);
            DeleteDC(dc);
        }
    }

    #[test]
    fn meta_clip_is_independent_and_survives_app_clip_removal() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bm = CreateCompatibleBitmap(dc, 12, 12);
            let orig = SelectObject(dc, bm);
            let got = CreateRectRgn(0, 0, 0, 0);
            assert_eq!(GetRandomRgn(dc, got, 3), 0);
            assert_eq!(OffsetClipRgn(dc, 1, 1), NULLREGION);
            assert_eq!(GetRandomRgn(dc, got, 4), 1);
            assert_eq!(PtInRegion(got, 11, 11), TRUE);
            assert_eq!(IntersectClipRect(dc, 1, 1, 8, 8), SIMPLEREGION);
            assert_eq!(SaveDC(dc), 1);
            assert_eq!(SetMetaRgn(dc), SIMPLEREGION);
            assert_eq!(GetClipRgn(dc, got), 0);
            assert_eq!(GetMetaRgn(dc, got), 1);
            assert_eq!(PtInRegion(got, 1, 1), TRUE);
            assert_eq!(IntersectClipRect(dc, 4, 4, 12, 12), SIMPLEREGION);
            assert_eq!(GetRandomRgn(dc, got, 1), 1);
            assert_eq!(PtInRegion(got, 10, 10), TRUE);
            assert_eq!(GetRandomRgn(dc, got, 3), 1);
            assert_eq!(PtInRegion(got, 10, 10), FALSE);
            assert_eq!(SetPixel(dc, 5, 5, 13), 13);
            assert_eq!(SetPixel(dc, 9, 9, 13), CLR_INVALID);
            assert_eq!(SetPixel(dc, 1, 1, 13), CLR_INVALID);
            assert_eq!(SelectClipRgn(dc, 0), SIMPLEREGION);
            assert_eq!(SetPixel(dc, 1, 1, 13), 13);
            assert_eq!(SetPixel(dc, 9, 9, 13), CLR_INVALID);
            assert_eq!(RestoreDC(dc, -1), TRUE);
            assert_eq!(GetMetaRgn(dc, got), 0);
            assert_eq!(GetClipRgn(dc, got), 1);
            assert_eq!(GetRandomRgn(dc, got, 99), -1);
            assert_eq!(GetRandomRgn(dc, 0, 1), -1);
            SelectObject(dc, orig);
            DeleteObject(bm);
            DeleteObject(got);
            DeleteDC(dc);
        }
    }

    #[test]
    fn acquisition_clip_and_child_viewport_apply_to_frame_controls() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bm = CreateCompatibleBitmap(dc, 20, 16);
            let prev = SelectObject(dc, bm);
            let region = CreateRectRgn(0, 0, 0, 0);
            assert_eq!(SetViewportOrgEx(dc, 5, 3, std::ptr::null_mut()), TRUE);
            assert_eq!(IntersectClipRect(dc, 0, 0, 7, 9), SIMPLEREGION);
            assert_eq!(SaveDC(dc), 1);
            assert!(set_paint_clip(
                dc,
                Some(RegionData::from_rect(4, 2, 15, 15))
            ));
            assert!(set_acquisition_clip(
                dc,
                Some(RegionData::from_rect(7, 0, 18, 12))
            ));
            assert_eq!(RestoreDC(dc, -1), TRUE);
            assert_eq!(GetRandomRgn(dc, region, 4), 1);
            assert_eq!(PtInRegion(region, 7, 2), TRUE);
            assert_eq!(PtInRegion(region, 14, 11), TRUE);
            assert_eq!(PtInRegion(region, 6, 2), FALSE);
            assert_eq!(PtInRegion(region, 15, 11), FALSE);
            assert_eq!(PtInRegion(region, 7, 12), FALSE);
            assert_eq!(draw_frame_control(dc, 0, 0, 10, 10, 3, 5), Ok(2));
            assert!(set_paint_clip(dc, None));
            assert!(set_acquisition_clip(dc, None));
            assert_ne!(SelectClipRgn(dc, 0), RGN_ERROR);
            assert_eq!(SetViewportOrgEx(dc, 0, 0, std::ptr::null_mut()), TRUE);
            assert_eq!(GetPixel(dc, 7, 3), 0xffffff);
            assert_eq!(GetPixel(dc, 6, 3), 0);
            assert_eq!(GetPixel(dc, 12, 3), 0);
            assert_eq!(GetPixel(dc, 7, 2), 0);
            assert_eq!(GetPixel(dc, 7, 12), 0);
            assert_eq!(DeleteObject(region), TRUE);
            assert_eq!(SelectObject(dc, prev), bm);
            assert_eq!(DeleteObject(bm), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn paint_clip_is_separate_from_saved_and_app_state() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let got = CreateRectRgn(0, 0, 0, 0);
            assert_eq!(IntersectClipRect(dc, 0, 0, 8, 8), SIMPLEREGION);
            assert_eq!(SaveDC(dc), 1);
            assert!(set_paint_clip(dc, Some(RegionData::from_rect(2, 2, 7, 7))));
            assert_eq!(IntersectClipRect(dc, 3, 3, 8, 8), SIMPLEREGION);
            assert_eq!(PtVisible(dc, 2, 2), FALSE);
            assert_eq!(RestoreDC(dc, -1), TRUE);
            assert_eq!(PtVisible(dc, 2, 2), TRUE);
            assert_eq!(PtVisible(dc, 0, 0), FALSE);
            assert_eq!(GetRandomRgn(dc, got, 3), 1);
            assert_eq!(PtInRegion(got, 0, 0), TRUE);
            assert_eq!(SaveDC(dc), 1);
            assert!(set_paint_clip(dc, None));
            assert_eq!(RestoreDC(dc, -1), TRUE);
            assert_eq!(PtVisible(dc, 0, 0), TRUE);
            DeleteObject(got);
            DeleteDC(dc);
        }
    }

    #[test]
    fn region_data_unaligned_roundtrip_transform_and_mirror() {
        unsafe {
            let a = CreateRectRgn(1, 2, 4, 5);
            let b = CreateRectRgn(7, 2, 8, 5);
            assert_eq!(CombineRgn(a, a, b, RGN_OR), COMPLEXREGION);
            let mut packed = [0xadu8; 66];
            let data = packed.as_mut_ptr().add(1);
            assert_eq!(GetRegionData(a, 64, data), 64);
            assert_eq!(ExtCreateRegion(null(), 63, data), 0);
            let copy = ExtCreateRegion(null(), 64, data);
            assert_eq!(EqualRgn(a, copy), TRUE);
            let mut mirror_copy = snapshot_region(copy).unwrap();
            assert_eq!(mirror_region(&mut mirror_copy, 10), TRUE);
            assert_eq!(mirror_copy.rects[0].left, 2);
            let xf = XFORM {
                eM11: -1.,
                eDx: 10.,
                ..XFORM::identity()
            };
            let reflected = ExtCreateRegion(&xf, 64, data);
            assert_eq!(Some(mirror_copy), snapshot_region(reflected));
            let rotate = XFORM {
                eM11: 0.,
                eM12: 1.,
                eM21: -1.,
                eM22: 0.,
                eDx: 5.,
                eDy: 0.,
            };
            let rotated = ExtCreateRegion(&rotate, 64, data);
            assert_eq!(PtInRegion(rotated, 1, 2), TRUE);
            assert_eq!(PtInRegion(rotated, 1, 6), FALSE);
            data.add(8).cast::<u32>().write_unaligned(u32::MAX);
            assert_eq!(ExtCreateRegion(null(), 64, data), 0);
            assert_eq!((packed[0], packed[65]), (0xad, 0xad));
            for handle in [a, b, copy, reflected, rotated] {
                assert_eq!(DeleteObject(handle), TRUE);
            }
        }
    }

    #[test]
    fn set_font_xform_bits_scales_text_and_rejects_invalid_inputs() {
        unsafe {
            crate::teb::set_last_error(0);
            assert_eq!(set_font_xform_bits(0, 2.0f32.to_bits(), 2.0f32.to_bits()), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);

            let dc = CreateCompatibleDC(0);
            assert_ne!(dc, 0);
            assert_eq!(font_xform(dc), None);

            for (x, y) in [
                (f32::NAN.to_bits(), 1.0f32.to_bits()),
                (f32::INFINITY.to_bits(), 1.0f32.to_bits()),
                ((-2.0f32).to_bits(), 1.0f32.to_bits()),
                (1.5f32.to_bits(), 0.0f32.to_bits()),
                (0.0f32.to_bits(), 1.5f32.to_bits()),
            ] {
                crate::teb::set_last_error(0);
                assert_eq!(set_font_xform_bits(dc, x, y), FALSE);
                assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            }

            let text: Vec<u16> = "Test".encode_utf16().collect();
            let mut base = SIZE::default();
            assert_eq!(GetTextExtentPoint32W(dc, text.as_ptr(), text.len() as i32, &mut base), TRUE);
            assert!(base.cx > 0 && base.cy > 0);

            assert_eq!(set_font_xform_bits(dc, 2.0f32.to_bits(), 2.0f32.to_bits()), TRUE);
            assert_eq!(font_xform(dc), Some((2.0, 2.0)));
            let mut scaled = SIZE::default();
            assert_eq!(GetTextExtentPoint32W(dc, text.as_ptr(), text.len() as i32, &mut scaled), TRUE);
            assert!((scaled.cx - base.cx * 2).abs() <= text.len() as i32);
            assert_eq!(scaled.cy, base.cy * 2);

            assert_eq!(set_font_xform_bits(dc, 0, 0), TRUE);
            assert_eq!(font_xform(dc), None);
            let mut reset = SIZE::default();
            assert_eq!(GetTextExtentPoint32W(dc, text.as_ptr(), text.len() as i32, &mut reset), TRUE);
            assert_eq!(reset, base);

            assert_eq!(DeleteDC(dc), TRUE);
            assert_eq!(set_font_xform_bits(dc, 0, 0), FALSE);
        }
    }
}
