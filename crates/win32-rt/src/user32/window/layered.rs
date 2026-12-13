//! Virtual layered windows. Attribute lifetime, validation and update
//! geometry adapted from Wine 12.0-rc2 dlls/user32/win.c,
//! dlls/win32u/window.c and server/window.c. Copyright 1993, 1994, 2001
//! Alexandre Julliard. LGPL-2.1-or-later.

use super::*;
use crate::misc::gdi32 as gdi;
use std::ptr::null;

pub(super) const EX_LAYERED: u32 = 0x0008_0000;
const COLORKEY: u32 = 1;
const ALPHA: u32 = 2;
const OPAQUE: u32 = 4;
const EX_NORESIZE: u32 = 8;
const AC_SRC_ALPHA: u32 = 1;
const INVALID_HANDLE: u32 = 6;
const NOT_ENOUGH_MEMORY: u32 = 8;
const BUSY: u32 = 170;
const INCORRECT_SIZE: u32 = 1462;
const OBJ_BITMAP: u32 = 7;

#[repr(C)]
pub struct UPDATELAYEREDWINDOWINFO {
    pub size: u32,
    pub hdc_dst: usize,
    pub dst: *const POINT,
    pub dimensions: *const gdi::SIZE,
    pub hdc_src: usize,
    pub src: *const POINT,
    pub color_key: u32,
    pub blend: *const u32,
    pub flags: u32,
    pub dirty: *const RECT,
}
const _: () = assert!(std::mem::size_of::<UPDATELAYEREDWINDOWINFO>() == 80);
const _: () = assert!(std::mem::offset_of!(UPDATELAYEREDWINDOWINFO, dirty) == 72);

#[derive(Clone, Copy)]
struct Attributes {
    key: u32,
    alpha: u8,
    flags: u32,
}

struct Surface {
    width: usize,
    height: usize,
    // Top-down, premultiplied RGBA pixels in outer-window coordinates.
    pixels: Vec<u8>,
}

#[derive(Default)]
pub(super) struct Layer {
    attributes: Option<Attributes>,
    surface: Option<Arc<Surface>>,
}

fn fail(code: u32) -> BOOL {
    set_error(code);
    FALSE
}

// The virtual GDI compositor does not control AppKit opacity, Metal,
// or UIKit. Do not report a successful host presentation change.
fn supported(w: &Window) -> bool {
    let child = {
        let d = w.data();
        if d.native || d.native_control || d.message_only {
            return false;
        }
        d.style & ws::CHILD != 0
    };
    !child
        || root_top_level_and_rect(w.hwnd)
            .and_then(|(h, _)| get(h))
            .is_some_and(|root| !root.data().native)
}

pub unsafe extern "win64" fn SetLayeredWindowAttributes(
    hwnd: HWND,
    key: u32,
    alpha: u8,
    flags: u32,
) -> BOOL {
    let Some(w) = require(hwnd as usize) else {
        return FALSE;
    };
    if w.data().exstyle & EX_LAYERED == 0 {
        return fail(e::INVALID_WINDOW_HANDLE);
    }
    if flags & !(COLORKEY | ALPHA) != 0 {
        return fail(e::INVALID_FLAGS);
    }
    if !supported(&w) {
        log::warn!("SetLayeredWindowAttributes: flags {flags:#x} require a guest GDI window without a native presentation surface");
        return fail(e::NOT_SUPPORTED);
    }
    let first = {
        let mut d = w.data();
        if d.exstyle & EX_LAYERED == 0 || d.destroying {
            return fail(e::INVALID_WINDOW_HANDLE);
        }
        let prev = d.layer.attributes;
        let alpha = if flags & ALPHA != 0 {
            alpha
        } else {
            prev.map_or(0, |a| a.alpha)
        };
        d.layer.attributes = Some(Attributes { key, alpha, flags });
        d.layer.surface = None;
        prev.is_none()
    };
    if first {
        // A window using attributes paints through WM_PAINT instead of
        // accepting new UpdateLayeredWindow uploads until the style is reset.
        RedrawWindow(hwnd, null(), 0, 0x0485);
    }
    TRUE
}

pub unsafe extern "win64" fn GetLayeredWindowAttributes(
    hwnd: HWND,
    key: *mut u32,
    alpha: *mut u8,
    flags: *mut u32,
) -> BOOL {
    let Some(w) = require(hwnd as usize) else {
        return FALSE;
    };
    let Some(a) = w.data().layer.attributes else {
        return fail(e::INVALID_WINDOW_HANDLE);
    };
    if (!key.is_null() && !guest_buffer(key, 1, true))
        || (!alpha.is_null() && !guest_buffer(alpha, 1, true))
        || (!flags.is_null() && !guest_buffer(flags, 1, true))
    {
        return FALSE;
    }
    if !key.is_null() {
        key.write_unaligned(a.key);
    }
    if !alpha.is_null() {
        alpha.write(a.alpha);
    }
    if !flags.is_null() {
        flags.write_unaligned(a.flags);
    }
    TRUE
}

unsafe fn optional<T>(ptr: *const T) -> Result<Option<T>, u32> {
    if ptr.is_null() {
        return Ok(None);
    }
    if !guest_buffer(ptr, 1, false) {
        return Err(e::NOACCESS);
    }
    Ok(Some(ptr.read_unaligned()))
}

struct Source {
    width: usize,
    height: usize,
    bpp: u16,
    bgra: Vec<u8>,
}

impl Source {
    unsafe fn from_dc(hdc: usize) -> Result<Self, u32> {
        let bitmap = gdi::GetCurrentObject(hdc, OBJ_BITMAP);
        let (width, height, bpp, bgra) = gdi::copy_bitmap_bgra(bitmap).ok_or(INVALID_HANDLE)?;
        Ok(Self {
            width: width as usize,
            height: height as usize,
            bpp,
            bgra,
        })
    }
}

impl Surface {
    fn resized(width: usize, height: usize, previous: Option<&Surface>) -> Result<Self, u32> {
        let bytes = width
            .checked_mul(height)
            .and_then(|n| n.checked_mul(4))
            .filter(|&n| n <= 256 * 1024 * 1024)
            .ok_or(NOT_ENOUGH_MEMORY)?;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(bytes)
            .map_err(|_| NOT_ENOUGH_MEMORY)?;
        pixels.resize(bytes, 0);
        if let Some(old) = previous {
            let copy = old.width.min(width) * 4;
            for y in 0..old.height.min(height) {
                let start = y * width * 4;
                let from = y * old.width * 4;
                pixels[start..start + copy].copy_from_slice(&old.pixels[from..from + copy]);
            }
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    fn upload(
        &mut self,
        source: &Source,
        offset: POINT,
        dirty: Option<RECT>,
        key: Option<u32>,
        blend: u32,
    ) -> Result<(), u32> {
        let bounds = RECT::new(0, 0, self.width as i32, self.height as i32);
        let Some(r) = bounds.intersect(&dirty.unwrap_or(bounds)) else {
            return Ok(());
        };
        let per_pixel = blend >> 24 == AC_SRC_ALPHA;
        if blend & 0xffff != 0 || blend >> 24 > AC_SRC_ALPHA || (per_pixel && source.bpp != 32) {
            return Err(e::INVALID_PARAMETER);
        }
        let alpha = (blend >> 16) & 0xff;
        let scale = |v: u8| ((u32::from(v) * alpha + 127) / 255) as u8;
        if i64::from(offset.x) + i64::from(r.left) < 0
            || i64::from(offset.y) + i64::from(r.top) < 0
            || i64::from(offset.x) + i64::from(r.right) > source.width as i64
            || i64::from(offset.y) + i64::from(r.bottom) > source.height as i64
        {
            return Err(e::INVALID_PARAMETER);
        }
        for y in r.top..r.bottom {
            for x in r.left..r.right {
                let i = ((y + offset.y) as usize * source.width + (x + offset.x) as usize) * 4;
                let j = (y as usize * self.width + x as usize) * 4;
                let [b, g, r, a] = <[u8; 4]>::try_from(&source.bgra[i..i + 4]).unwrap();
                let color = u32::from_le_bytes([r, g, b, 0]);
                let a = if per_pixel { a } else { 255 };
                let out = if a == 0 || key == Some(color) {
                    [0; 4]
                } else {
                    // AC_SRC_ALPHA supplies already-premultiplied channels.
                    [scale(r.min(a)), scale(g.min(a)), scale(b.min(a)), scale(a)]
                };
                self.pixels[j..j + 4].copy_from_slice(&out);
            }
        }
        Ok(())
    }

    unsafe fn compose(&self, dst: usize, x: i32, y: i32, width: i32, height: i32) -> BOOL {
        let width = width.min((self.width as i32).saturating_sub(x));
        let height = height.min((self.height as i32).saturating_sub(y));
        if width <= 0 || height <= 0 || x < 0 || y < 0 {
            return fail(e::INVALID_PARAMETER);
        }
        let dc = gdi::CreateCompatibleDC(0);
        if dc == 0 {
            return FALSE;
        }
        let bitmap = gdi::CreateCompatibleBitmap(dc, self.width as i32, self.height as i32);
        let old = if bitmap != 0 {
            gdi::SelectObject(dc, bitmap)
        } else {
            0
        };
        let ok = if old != 0
            && gdi::blit_rgba_top_down_to_dc_bitmap(
                dc,
                self.width as u32,
                self.height as u32,
                &self.pixels,
            ) {
            gdi::GdiAlphaBlend(
                dst,
                0,
                0,
                width,
                height,
                dc,
                x,
                y,
                width,
                height,
                0x01ff_0000,
            )
        } else {
            FALSE
        };
        if old != 0 {
            gdi::SelectObject(dc, old);
        }
        if bitmap != 0 {
            gdi::DeleteObject(bitmap);
        }
        gdi::DeleteDC(dc);
        ok
    }
}

pub(super) fn has_surface(w: &Window) -> bool {
    w.data().layer.surface.is_some()
}

pub(super) fn accepts_point(w: &Window, pt: POINT) -> bool {
    let (key, x, y) = {
        let d = w.data();
        if let Some(surface) = &d.layer.surface {
            let Some(x) =
                pt.x.checked_sub(d.rect.left)
                    .and_then(|v| usize::try_from(v).ok())
            else {
                return false;
            };
            let Some(y) =
                pt.y.checked_sub(d.rect.top)
                    .and_then(|v| usize::try_from(v).ok())
            else {
                return false;
            };
            return x < surface.width
                && y < surface.height
                && surface.pixels[(y * surface.width + x) * 4 + 3] != 0;
        }
        let Some(a) = d.layer.attributes else {
            return true;
        };
        if a.flags & ALPHA != 0 && a.alpha == 0 {
            return false;
        }
        if a.flags & COLORKEY == 0 || !d.client.contains(pt.x, pt.y) {
            return true;
        }
        (
            a.key & 0xffffff,
            pt.x.saturating_sub(d.client.left),
            pt.y.saturating_sub(d.client.top),
        )
    };
    unsafe { gdi::GetPixel(gdi::window_dc(w.hwnd), x, y) != key }
}

pub(super) unsafe fn compose(w: &Window, dest: usize, width: i32, height: i32) -> Option<bool> {
    let (surface, attrs, x, y) = {
        let d = w.data();
        (
            d.layer.surface.clone(),
            d.layer.attributes,
            d.client.left.saturating_sub(d.rect.left),
            d.client.top.saturating_sub(d.rect.top),
        )
    };
    if let Some(surface) = surface {
        return Some(surface.compose(dest, x, y, width, height) != FALSE);
    }
    let attrs = attrs?;
    let dc = drawing::dc(w, true);
    let alpha = if attrs.flags & ALPHA != 0 {
        attrs.alpha
    } else {
        255
    };
    let blend = u32::from(alpha) << 16;
    if attrs.flags & COLORKEY == 0 {
        return Some(
            gdi::GdiAlphaBlend(dest, 0, 0, width, height, dc, 0, 0, width, height, blend) != FALSE,
        );
    }
    let Ok(source) = Source::from_dc(dc) else {
        return Some(false);
    };
    let Ok(mut surface) = Surface::resized(source.width, source.height, None) else {
        return Some(false);
    };
    let key = Some(attrs.key & 0xffffff);
    if surface
        .upload(&source, POINT::default(), None, key, blend)
        .is_err()
    {
        return Some(false);
    }
    Some(surface.compose(dest, 0, 0, width, height) != FALSE)
}

unsafe fn update(hwnd: HWND, info: &UPDATELAYEREDWINDOWINFO) -> Result<(), u32> {
    let w = get(hwnd as usize).ok_or(e::INVALID_WINDOW_HANDLE)?;
    let (old_rect, old_client, previous) = {
        let d = w.data();
        if info.flags & !(COLORKEY | ALPHA | OPAQUE | EX_NORESIZE) != 0
            || d.exstyle & EX_LAYERED == 0
            || d.layer.attributes.is_some()
        {
            return Err(e::INVALID_PARAMETER);
        }
        (d.rect, d.client, d.layer.surface.clone())
    };
    if !supported(&w) {
        log::warn!("UpdateLayeredWindow: flags {:#x} require a guest GDI window without a native presentation surface", info.flags);
        return Err(e::NOT_SUPPORTED);
    }
    if info.hdc_dst != 0 && !matches!(gdi::GetObjectType(info.hdc_dst), 3 | 10) {
        return Err(INVALID_HANDLE);
    }
    let pos = optional(info.dst)?.unwrap_or(POINT {
        x: old_rect.left,
        y: old_rect.top,
    });
    let size = optional(info.dimensions)?.unwrap_or(gdi::SIZE {
        cx: old_rect.width(),
        cy: old_rect.height(),
    });
    if size.cx <= 0 || size.cy <= 0 {
        return Err(e::INVALID_PARAMETER);
    }
    let resized = size.cx != old_rect.width() || size.cy != old_rect.height();
    if resized && info.flags & EX_NORESIZE != 0 {
        return Err(INCORRECT_SIZE);
    }
    let mut dirty = optional(info.dirty)?;
    let mut src = optional(info.src)?.unwrap_or_default();
    let blend = if info.flags & ALPHA != 0 {
        optional(info.blend)?.unwrap_or(0x00ff_0000)
    } else {
        0x00ff_0000
    };
    let key = (info.flags & COLORKEY != 0).then_some(info.color_key & 0xffffff);
    let rect = RECT::new(
        pos.x,
        pos.y,
        pos.x.checked_add(size.cx).ok_or(e::INVALID_PARAMETER)?,
        pos.y.checked_add(size.cy).ok_or(e::INVALID_PARAMETER)?,
    );
    let left = pos
        .x
        .saturating_add(old_client.left.saturating_sub(old_rect.left));
    let top = pos
        .y
        .saturating_add(old_client.top.saturating_sub(old_rect.top));
    let client = RECT::new(
        left,
        top,
        rect.right
            .saturating_sub(old_rect.right.saturating_sub(old_client.right))
            .max(left),
        rect.bottom
            .saturating_sub(old_rect.bottom.saturating_sub(old_client.bottom))
            .max(top),
    );
    let next = if info.hdc_src != 0 {
        let source = Source::from_dc(info.hdc_src)?;
        if gdi::dc_window_handle(info.hdc_src) == w.hwnd && !gdi::is_outer_dc(info.hdc_src) {
            // An own-window DC contains just the client area.
            let x = old_client.left.saturating_sub(old_rect.left);
            let y = old_client.top.saturating_sub(old_rect.top);
            let available = RECT::new(
                x,
                y,
                x.saturating_add(source.width as i32),
                y.saturating_add(source.height as i32),
            );
            dirty = Some(
                available
                    .intersect(&dirty.unwrap_or(available))
                    .unwrap_or_default(),
            );
            src.x = src.x.checked_sub(x).ok_or(e::INVALID_PARAMETER)?;
            src.y = src.y.checked_sub(y).ok_or(e::INVALID_PARAMETER)?;
        }
        let mut surface =
            Surface::resized(size.cx as usize, size.cy as usize, previous.as_deref())?;
        surface.upload(&source, src, dirty, key, blend)?;
        Some(Arc::new(surface))
    } else if resized && previous.is_some() {
        Some(Arc::new(Surface::resized(
            size.cx as usize,
            size.cy as usize,
            previous.as_deref(),
        )?))
    } else {
        previous.clone()
    };
    // No window-procedure callbacks for UpdateLayeredWindow geometry.
    // Publish immutable pixels and the two rectangles together.
    let mut d = w.data();
    if d.destroying || d.exstyle & EX_LAYERED == 0 || d.layer.attributes.is_some() {
        return Err(e::INVALID_WINDOW_HANDLE);
    }
    if d.rect != old_rect
        || d.layer.surface.as_ref().map(Arc::as_ptr) != previous.as_ref().map(Arc::as_ptr)
    {
        return Err(BUSY);
    }
    let before = paint::Previous::capture(&d);
    d.layer.surface = next;
    d.rect = rect;
    d.client = client;
    if !d.minimized && !d.maximized {
        d.normal = rect;
    }
    drop(d);
    if rect != old_rect {
        paint::geometry_changed(&w, before, paint::Change::Surface);
    }
    Ok(())
}

pub(crate) unsafe fn update_layered_window(
    hwnd: HWND,
    hdc_dst: usize,
    dst: *const POINT,
    dimensions: *const gdi::SIZE,
    hdc_src: usize,
    src: *const POINT,
    color_key: u32,
    blend: *const u32,
    flags: u32,
    dirty: *const RECT,
) -> BOOL {
    let info = UPDATELAYEREDWINDOWINFO {
        size: 80,
        hdc_dst,
        dst,
        dimensions,
        hdc_src,
        src,
        color_key,
        blend,
        flags,
        dirty,
    };
    update(hwnd, &info).map_or_else(fail, |_| TRUE)
}

pub unsafe extern "win64" fn UpdateLayeredWindow(
    hwnd: HWND,
    hdc_dst: usize,
    dst: *const POINT,
    dimensions: *const gdi::SIZE,
    hdc_src: usize,
    src: *const POINT,
    color_key: u32,
    blend: *const u32,
    flags: u32,
) -> BOOL {
    if flags & EX_NORESIZE != 0 {
        return fail(e::INVALID_PARAMETER);
    }
    update_layered_window(
        hwnd,
        hdc_dst,
        dst,
        dimensions,
        hdc_src,
        src,
        color_key,
        blend,
        flags,
        null(),
    )
}

pub unsafe extern "win64" fn UpdateLayeredWindowIndirect(
    hwnd: HWND,
    info: *const UPDATELAYEREDWINDOWINFO,
) -> BOOL {
    if info.is_null() {
        return fail(e::INVALID_PARAMETER);
    }
    let size = std::ptr::addr_of!((*info).size);
    if !guest_buffer(size, 1, false) {
        return FALSE;
    }
    if size.read_unaligned() as usize != std::mem::size_of::<UPDATELAYEREDWINDOWINFO>() {
        return fail(e::INVALID_PARAMETER);
    }
    if !guest_buffer(info, 1, false) {
        return FALSE;
    }
    update(hwnd, &info.read_unaligned()).map_or_else(fail, |_| TRUE)
}
