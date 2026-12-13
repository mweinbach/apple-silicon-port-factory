//! UxTheme buffered painting, adapted from Wine 12.0-rc2 dlls/uxtheme/buffer.c,
//! dlls/uxtheme/uxtheme.spec, include/uxtheme.h and dlls/uxtheme/tests/system.c.
//! Copyright 2008 Reece H. Dunn and 2017 Nikolay Sivov for CodeWeavers.
//! Wine-derived portions are LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
//! Clear, SetAlpha, BP_PAINTPARAMS and thread initialization implement the
//! Microsoft Learn UxTheme contracts where the Wine implementation is stubbed.

use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes, write_guest_io_bytes};
use crate::misc::gdi32 as gdi;
use crate::types::{
    err, BOOL, E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, FALSE, HRESULT, S_OK,
};
use crate::user32::RECT;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) mod animation;

const BPBF_COMPATIBLEBITMAP: u32 = 0;
const BPBF_DIB: u32 = 1;
const BPBF_TOPDOWNDIB: u32 = 2;
const BPBF_TOPDOWNMONODIB: u32 = 3;
const BPPF_ERASE: u32 = 1;
const BPPF_NOCLIP: u32 = 2;
const BPPF_NONCLIENT: u32 = 4;
const OBJ_DC: u32 = 3;
const OBJ_BITMAP: u32 = 7;
const OBJ_MEMDC: u32 = 10;
const SRCCOPY: u32 = 0x00cc_0020;
const AC_SRC_ALPHA: u32 = 0x0100_0000;
const RGN_AND: i32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
struct PaintParams {
    size: u32,
    flags: u32,
    exclude: *const RECT,
    blend: *const u32,
}
const _: () = assert!(std::mem::size_of::<PaintParams>() == 24);

#[derive(Default, Clone, Copy)]
struct Options {
    flags: u32,
    exclude: Option<RECT>,
    blend: Option<u32>,
}

fn paint_buffer<T>(p: *const T, write: bool) -> bool {
    guest_io_accessible(p as usize, std::mem::size_of::<T>(), write)
}

pub(super) unsafe fn input<T: Copy>(p: *const T) -> Result<T, u32> {
    if !paint_buffer(p, false) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    // An accessible 4 KiB guest subpage may have a protected sibling
    // on the same host page. Do not dereference the host address directly.
    let mut value = std::mem::MaybeUninit::<T>::zeroed();
    let bytes =
        std::slice::from_raw_parts_mut(value.as_mut_ptr().cast::<u8>(), std::mem::size_of::<T>());
    read_guest_io_bytes(p.cast(), bytes).map_err(|_| err::ERROR_INVALID_PARAMETER)?;
    Ok(value.assume_init())
}

// Only used with the padding-free ABI fields HDC, pointer, LONG and RECT.
pub(super) unsafe fn output<T: Copy>(p: *mut T, value: T) -> bool {
    if !paint_buffer(p, true) {
        return false;
    }
    let bytes = std::slice::from_raw_parts(
        std::ptr::addr_of!(value).cast::<u8>(),
        std::mem::size_of::<T>(),
    );
    write_guest_io_bytes(p.cast(), bytes).is_ok()
}

impl Options {
    unsafe fn read(raw: *const u8, rect: RECT, format: u32) -> Result<Self, u32> {
        if raw.is_null() {
            return Ok(Self::default());
        }
        if input(raw.cast::<u32>())? != std::mem::size_of::<PaintParams>() as u32 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let p = input(raw.cast::<PaintParams>())?;
        if p.flags & !(BPPF_ERASE | BPPF_NOCLIP | BPPF_NONCLIENT) != 0 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let exclude = if p.exclude.is_null() {
            None
        } else {
            rect.intersect(&input(p.exclude)?)
        };
        let blend = if p.blend.is_null() {
            None
        } else {
            let f = input(p.blend)?;
            // AC_SRC_OVER, no flags, optional per-pixel premultiplied alpha.
            if f & !(0x00ff_0000 | AC_SRC_ALPHA) != 0
                || (f & AC_SRC_ALPHA != 0 && format == BPBF_TOPDOWNMONODIB)
            {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            Some(f)
        };
        Ok(Self {
            flags: p.flags,
            exclude,
            blend,
        })
    }
}

struct Region(usize);

impl Drop for Region {
    fn drop(&mut self) {
        unsafe { gdi::DeleteObject(self.0) };
    }
}

struct Buffer {
    target: usize,
    dc: usize,
    bitmap: usize,
    bits: *mut c_void,
    format: u32,
    rect: RECT,
    options: Options,
}

impl Drop for Buffer {
    fn drop(&mut self) {
        unsafe {
            // The current selection and any saved DC state both retain GDI
            // objects. Release the DC before deleting our original bitmap.
            gdi::DeleteDC(self.dc);
            if self.bitmap != 0 {
                gdi::DeleteObject(self.bitmap);
            }
        }
    }
}

impl Buffer {
    unsafe fn new(
        target: usize,
        area: *const RECT,
        format: u32,
        params: *const u8,
    ) -> Result<Self, u32> {
        if !matches!(gdi::GetObjectType(target), OBJ_DC | OBJ_MEMDC) {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        let rect = input(area)?;
        let w = rect
            .right
            .checked_sub(rect.left)
            .filter(|&w| w > 0)
            .ok_or(err::ERROR_INVALID_PARAMETER)?;
        let h = rect
            .bottom
            .checked_sub(rect.top)
            .filter(|&h| h > 0)
            .ok_or(err::ERROR_INVALID_PARAMETER)?;
        let bpp = match format {
            BPBF_COMPATIBLEBITMAP | BPBF_DIB | BPBF_TOPDOWNDIB => 32u16,
            BPBF_TOPDOWNMONODIB => 1,
            _ => return Err(err::ERROR_INVALID_PARAMETER),
        };
        // Keep the allocation representable by GDI's signed bitmap byte count.
        let stride = (w as usize * bpp as usize).div_ceil(32) * 4;
        if stride
            .checked_mul(h as usize)
            .is_none_or(|n| n > i32::MAX as usize)
        {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        let options = Options::read(params, rect, format)?;
        let dc = gdi::CreateCompatibleDC(target);
        if dc == 0 {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        let mut buffer = Self {
            target,
            dc,
            bitmap: 0,
            bits: null_mut(),
            rect,
            format,
            options,
        };
        // Both constructors allocate fresh zeroed storage, including BPPF_ERASE.
        buffer.bitmap = if format == BPBF_COMPATIBLEBITMAP {
            gdi::CreateCompatibleBitmap(target, w, h)
        } else {
            let mut info = [0u8; 48]; // BITMAPINFOHEADER plus the two monochrome palette entries
            info[0..4].copy_from_slice(&40u32.to_le_bytes());
            info[4..8].copy_from_slice(&w.to_le_bytes());
            let height = if format == BPBF_DIB { h } else { -h };
            info[8..12].copy_from_slice(&height.to_le_bytes());
            info[12..14].copy_from_slice(&1u16.to_le_bytes());
            info[14..16].copy_from_slice(&bpp.to_le_bytes());
            info[44..47].fill(0xff);
            gdi::CreateDIBSection(dc, info.as_ptr(), 0, &mut buffer.bits, null_mut(), 0)
        };
        if buffer.bitmap == 0 {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        if gdi::SelectObject(dc, buffer.bitmap) == 0
            || gdi::SetWindowOrgEx(dc, rect.left, rect.top, null_mut()) == FALSE
        {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        buffer.apply_clip()?;
        Ok(buffer)
    }

    unsafe fn target_clip(&self, clip: Region) -> Result<Region, u32> {
        let r = self.rect;
        // GetClipRgn returns device coordinates. With a translation alone,
        // move the whole region into buffer space without rebuilding its bands.
        if gdi::GetMapMode(self.target) == 1 && gdi::GetGraphicsMode(self.target) == 1 {
            let mut start = gdi::POINT {
                x: r.left,
                y: r.top,
            };
            if gdi::LPtoDP(self.target, &mut start, 1) == FALSE
                || gdi::OffsetRgn(clip.0, start.x.wrapping_neg(), start.y.wrapping_neg()) == 0
            {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            return Ok(clip);
        }
        // Scaled or transformed target DCs require the inverse mapping of
        // every clip rectangle, including the holes of a complex region.
        let data = gdi::snapshot_region(clip.0).ok_or(err::ERROR_INVALID_HANDLE)?;
        let mut contours = Vec::new();
        contours
            .try_reserve_exact(data.rects.len())
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        for rc in data.rects {
            let mut corners = [
                gdi::POINT {
                    x: rc.left,
                    y: rc.top,
                },
                gdi::POINT {
                    x: rc.right,
                    y: rc.top,
                },
                gdi::POINT {
                    x: rc.right,
                    y: rc.bottom,
                },
                gdi::POINT {
                    x: rc.left,
                    y: rc.bottom,
                },
            ];
            if gdi::DPtoLP(self.target, corners.as_mut_ptr(), 4) == FALSE {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            for p in &mut corners {
                p.x = p.x.saturating_sub(r.left);
                p.y = p.y.saturating_sub(r.top);
            }
            contours.push(corners.to_vec());
        }
        let bounds = gdi::GdiRect {
            left: 0,
            top: 0,
            right: r.width(),
            bottom: r.height(),
        };
        let mapped = gdi::RegionData::contours(&contours, true, Some(bounds))
            .ok_or(err::ERROR_NOT_ENOUGH_MEMORY)?;
        Ok(Region(gdi::alloc_region(mapped)))
    }

    unsafe fn apply_clip(&self) -> Result<(), u32> {
        let r = self.rect;
        if gdi::IntersectClipRect(self.dc, r.left, r.top, r.right, r.bottom) == 0 {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        if self.options.flags & BPPF_NOCLIP == 0 {
            let clip = Region(gdi::CreateRectRgn(0, 0, 0, 0));
            match gdi::GetClipRgn(self.target, clip.0) {
                0 => (),
                1 => {
                    let clip = self.target_clip(clip)?;
                    if gdi::ExtSelectClipRgn(self.dc, clip.0, RGN_AND) == 0 {
                        return Err(err::ERROR_INVALID_PARAMETER);
                    }
                }
                _ => return Err(err::ERROR_INVALID_HANDLE),
            }
        }
        if let Some(e) = self.options.exclude {
            if gdi::ExcludeClipRect(self.dc, e.left, e.top, e.right, e.bottom) == 0 {
                return Err(err::ERROR_INVALID_HANDLE);
            }
        }
        Ok(())
    }

    unsafe fn selected(&self) -> bool {
        gdi::GetCurrentObject(self.dc, OBJ_BITMAP) == self.bitmap
    }

    unsafe fn change_pixels(&self, area: *const RECT, alpha: Option<u8>) -> HRESULT {
        if !self.selected() || (alpha.is_some() && self.format == BPBF_TOPDOWNMONODIB) {
            return E_FAIL;
        }
        let r = self.rect;
        let region = if area.is_null() {
            r
        } else {
            let Ok(request) = input(area) else {
                return E_POINTER;
            };
            let Some(clipped) = r.intersect(&request) else {
                return S_OK;
            };
            clipped
        };
        let x0 = (region.left - r.left) as usize;
        let x1 = (region.right - r.left) as usize;
        let y0 = (region.top - r.top) as usize;
        let y1 = (region.bottom - r.top) as usize;
        let height = r.height() as usize;
        // Keep GDI's backing alive while touching it, even if the caller
        // changes the selected bitmap or deletes the memory DC concurrently.
        gdi::with_bitmap_bits(self.bitmap, |base, stride, len| {
            let mono = self.format == BPBF_TOPDOWNMONODIB;
            let row_end = if mono { x1.div_ceil(8) } else { x1 * 4 };
            if row_end > stride || stride.checked_mul(height).is_none_or(|size| size > len) {
                return E_FAIL;
            }
            for y in y0..y1 {
                let physical = if self.format == BPBF_DIB {
                    height - 1 - y
                } else {
                    y
                };
                let row = base.add(physical * stride);
                if mono {
                    // MSB-first packed bits. Preserve neighbours and row padding.
                    for i in x0 / 8..x1.div_ceil(8) {
                        let leading = x0.saturating_sub(i * 8);
                        let trailing = 8 - (x1 - i * 8).min(8);
                        let mask = (0xffu8 >> leading) & (0xffu8 << trailing);
                        let byte = row.add(i);
                        byte.write(byte.read() & !mask);
                    }
                } else if let Some(value) = alpha {
                    for x in x0..x1 {
                        row.add(x * 4 + 3).write(value);
                    }
                } else {
                    std::ptr::write_bytes(row.add(x0 * 4), 0, (x1 - x0) * 4);
                }
            }
            S_OK
        })
        .unwrap_or(E_FAIL)
    }

    unsafe fn copy_rect(&self, target: usize, r: RECT) -> HRESULT {
        if r.left >= r.right || r.top >= r.bottom {
            return S_OK;
        }
        let ok = if let Some(blend) = self.options.blend {
            gdi::GdiAlphaBlend(
                target,
                r.left,
                r.top,
                r.width(),
                r.height(),
                self.dc,
                r.left,
                r.top,
                r.width(),
                r.height(),
                blend,
            )
        } else {
            gdi::BitBlt(
                target,
                r.left,
                r.top,
                r.width(),
                r.height(),
                self.dc,
                r.left,
                r.top,
                SRCCOPY,
            )
        };
        if ok == FALSE {
            E_FAIL
        } else {
            S_OK
        }
    }

    unsafe fn update(&self, target: usize) -> HRESULT {
        if !self.selected() || !matches!(gdi::GetObjectType(target), OBJ_DC | OBJ_MEMDC) {
            return super::E_HANDLE;
        }
        // BitBlt can be a no-op on unbacked display DCs. Only acknowledge an
        // update when there is an actual memory surface for the transfer.
        let bitmap = gdi::GetCurrentObject(target, OBJ_BITMAP);
        if gdi::with_bitmap_bits(bitmap, |_, _, _| ()).is_none() {
            return 0x8007_0032u32 as HRESULT; // HRESULT_FROM_WIN32(ERROR_NOT_SUPPORTED)
        }
        let r = self.rect;
        let Some(e) = self.options.exclude else {
            return self.copy_rect(target, r);
        };
        // GDI blits use only the destination clip. Split around the reserved
        // area so even direct writes through GetBufferedPaintBits respect it.
        for part in [
            RECT::new(r.left, r.top, r.right, e.top),
            RECT::new(r.left, e.bottom, r.right, r.bottom),
            RECT::new(r.left, e.top, e.left, e.bottom),
            RECT::new(e.right, e.top, r.right, e.bottom),
        ] {
            let hr = self.copy_rect(target, part);
            if hr < 0 {
                return hr;
            }
        }
        S_OK
    }
}

// Buffered paint initialization and handles belong to the calling UI thread.
// Keep the table allocated between paints only while an Init is outstanding.
#[derive(Default)]
struct PaintState {
    refs: u32,
    buffers: HashMap<usize, Buffer>,
}

impl PaintState {
    fn trim(&mut self) {
        if self.refs == 0 && self.buffers.is_empty() {
            self.buffers = HashMap::new();
        }
    }
}

thread_local! {
    static PAINT: RefCell<PaintState> = RefCell::new(PaintState::default());
}

fn next_handle() -> usize {
    static SERIAL: AtomicUsize = AtomicUsize::new(0x4250_0000);
    SERIAL.fetch_add(4, Ordering::Relaxed)
}

fn with_buffer<T>(handle: usize, invalid: T, f: impl FnOnce(&Buffer) -> T) -> T {
    PAINT.with(|local| local.borrow().buffers.get(&handle).map_or(invalid, f))
}

pub unsafe extern "win64" fn BufferedPaintInit() -> HRESULT {
    PAINT.with(|local| {
        let mut state = local.borrow_mut();
        let Some(refs) = state.refs.checked_add(1) else {
            return E_OUTOFMEMORY;
        };
        if state.buffers.try_reserve(1).is_err() {
            return E_OUTOFMEMORY;
        }
        state.refs = refs;
        S_OK
    })
}

pub unsafe extern "win64" fn BufferedPaintUnInit() -> HRESULT {
    PAINT.with(|local| {
        let mut state = local.borrow_mut();
        if state.refs == 1 {
            animation::uninitialize();
        }
        state.refs = state.refs.saturating_sub(1);
        state.trim();
        S_OK
    })
}

pub unsafe extern "win64" fn BeginBufferedPaint(
    target: usize,
    area: *const RECT,
    format: u32,
    params: *const u8,
    out: *mut usize,
) -> usize {
    if !output(out, 0) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let result = Buffer::new(target, area, format, params).and_then(|buffer| {
        PAINT.with(|local| {
            let mut state = local.borrow_mut();
            state
                .buffers
                .try_reserve(1)
                .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
            let h = next_handle();
            if !output(out, buffer.dc) {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            state.buffers.insert(h, buffer);
            Ok(h)
        })
    });
    result.unwrap_or_else(|code| {
        crate::teb::set_last_error(code);
        0
    })
}

pub unsafe extern "win64" fn EndBufferedPaint(handle: usize, update: BOOL) -> HRESULT {
    let buffer = PAINT.with(|local| {
        let mut state = local.borrow_mut();
        let buffer = state.buffers.remove(&handle);
        state.trim();
        buffer
    });
    let Some(buffer) = buffer else {
        return E_INVALIDARG;
    };
    if update == FALSE {
        S_OK
    } else {
        buffer.update(buffer.target)
    }
}

pub unsafe extern "win64" fn BufferedPaintClear(handle: usize, area: *const RECT) -> HRESULT {
    with_buffer(handle, E_FAIL, |buffer| buffer.change_pixels(area, None))
}

// Win64 does not extend narrow arguments in registers. Explicitly truncate
// the low byte here instead of relying on Darwin's caller-side BYTE extension.
pub unsafe extern "win64" fn BufferedPaintSetAlpha(
    handle: usize,
    area: *const RECT,
    alpha: u32,
) -> HRESULT {
    with_buffer(handle, E_FAIL, |buffer| {
        buffer.change_pixels(area, Some(alpha as u8))
    })
}

pub unsafe extern "win64" fn GetBufferedPaintBits(
    handle: usize,
    bits: *mut *mut c_void,
    width: *mut i32,
) -> HRESULT {
    if !paint_buffer(bits, true) || !paint_buffer(width, true) {
        return E_POINTER;
    }
    // Wine's tests/system.c probes both output sentinels on invalid handles.
    // Preserve them until a live DIB has been found.
    with_buffer(handle, E_FAIL, |buffer| {
        if buffer.bits.is_null() || !buffer.selected() {
            return E_FAIL;
        }
        if output(bits, buffer.bits) && output(width, buffer.rect.width()) {
            S_OK
        } else {
            E_POINTER
        }
    })
}

pub unsafe extern "win64" fn GetBufferedPaintDC(handle: usize) -> usize {
    with_buffer(handle, 0, |buffer| buffer.dc)
}

pub unsafe extern "win64" fn GetBufferedPaintTargetDC(handle: usize) -> usize {
    with_buffer(handle, 0, |buffer| buffer.target)
}

pub unsafe extern "win64" fn GetBufferedPaintTargetRect(handle: usize, out: *mut RECT) -> HRESULT {
    if !paint_buffer(out, true) {
        return E_POINTER;
    }
    with_buffer(handle, E_FAIL, |buffer| {
        if output(out, buffer.rect) {
            S_OK
        } else {
            E_POINTER
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::TRUE;
    use std::ptr::null;

    pub(super) const BLUE: u32 = 0xff00_00ff; // raw BGRA pixels, distinct from COLORREF
    pub(super) const RED: u32 = 0xffff_0000;

    pub(super) struct Target {
        pub(super) dc: usize,
        bitmap: usize,
        bits: *mut u32,
    }

    impl Target {
        pub(super) unsafe fn new() -> Self {
            let dc = gdi::CreateCompatibleDC(0);
            let mut info = [0u8; 40];
            info[0..4].copy_from_slice(&40u32.to_le_bytes());
            info[4..8].copy_from_slice(&16i32.to_le_bytes());
            info[8..12].copy_from_slice(&(-8i32).to_le_bytes());
            info[12..14].copy_from_slice(&1u16.to_le_bytes());
            info[14..16].copy_from_slice(&32u16.to_le_bytes());
            let mut memory = null_mut();
            let bitmap = gdi::CreateDIBSection(dc, info.as_ptr(), 0, &mut memory, null_mut(), 0);
            assert_ne!(bitmap, 0);
            assert_ne!(gdi::SelectObject(dc, bitmap), 0);
            let bits = memory.cast::<u32>();
            for i in 0..128 {
                bits.add(i).write_unaligned(BLUE);
            }
            Self { dc, bitmap, bits }
        }

        unsafe fn open(&self, rect: RECT, format: u32) -> (usize, usize) {
            let mut dc = 0;
            let buffer = BeginBufferedPaint(self.dc, &rect, format, null(), &mut dc);
            assert_ne!(buffer, 0);
            assert_ne!(dc, 0);
            (buffer, dc)
        }

        pub(super) unsafe fn pixel(&self, x: usize, y: usize) -> u32 {
            assert!(x < 16 && y < 8);
            self.bits.add(16 * y + x).read_unaligned()
        }
    }

    impl Drop for Target {
        fn drop(&mut self) {
            unsafe {
                assert_eq!(gdi::DeleteDC(self.dc), TRUE);
                assert_eq!(gdi::DeleteObject(self.bitmap), TRUE);
            }
        }
    }

    unsafe fn pixels(handle: usize, expected: i32) -> *mut u32 {
        let mut bits = null_mut();
        let mut width = -1;
        assert_eq!(GetBufferedPaintBits(handle, &mut bits, &mut width), S_OK);
        assert!(!bits.is_null());
        assert_eq!(width, expected);
        bits.cast()
    }

    #[test]
    fn buffered_paint_rejects_bad_geometry_flags_and_stale_handles() {
        unsafe {
            let target = Target::new();
            let rect = RECT::new(2, 1, 5, 4);
            let mut dc = usize::MAX;
            let bad = [
                RECT::default(),
                RECT::new(4, 0, 2, 1),
                RECT::new(1, 3, 2, 3),
                RECT::new(0, 4, 1, 2),
                RECT::new(i32::MIN, 0, i32::MAX, 1),
                RECT::new(0, 0, i32::MAX, i32::MAX),
            ];
            for r in bad {
                dc = usize::MAX;
                assert_eq!(BeginBufferedPaint(target.dc, &r, 2, null(), &mut dc), 0);
                assert_eq!(dc, 0);
            }
            assert_eq!(BeginBufferedPaint(target.dc, null(), 2, null(), &mut dc), 0);
            assert_eq!(
                BeginBufferedPaint(target.dc, &rect, 2, null(), null_mut()),
                0
            );
            assert_eq!(BeginBufferedPaint(0, &rect, 2, null(), &mut dc), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(
                BeginBufferedPaint(target.bitmap, &rect, 2, null(), &mut dc),
                0
            );
            assert_eq!(BeginBufferedPaint(target.dc, &rect, 4, null(), &mut dc), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let mut p = PaintParams {
                size: 8,
                flags: 0,
                exclude: null(),
                blend: null(),
            };
            assert_eq!(
                BeginBufferedPaint(
                    target.dc,
                    &rect,
                    2,
                    (&p as *const PaintParams).cast(),
                    &mut dc
                ),
                0
            );
            p.size = 24;
            p.flags = 8;
            assert_eq!(
                BeginBufferedPaint(
                    target.dc,
                    &rect,
                    2,
                    (&p as *const PaintParams).cast(),
                    &mut dc
                ),
                0
            );
            p.flags = 0;
            let bad_op = 1u32;
            p.blend = &bad_op;
            assert_eq!(
                BeginBufferedPaint(
                    target.dc,
                    &rect,
                    2,
                    (&p as *const PaintParams).cast(),
                    &mut dc
                ),
                0
            );
            let per_pixel = AC_SRC_ALPHA | 0xff_0000;
            p.blend = &per_pixel;
            assert_eq!(
                BeginBufferedPaint(
                    target.dc,
                    &rect,
                    3,
                    (&p as *const PaintParams).cast(),
                    &mut dc
                ),
                0
            );
            assert_eq!(dc, 0);
            let (h, src) = target.open(rect, BPBF_TOPDOWNDIB);
            let bitmap = gdi::GetCurrentObject(src, OBJ_BITMAP);
            assert_eq!(gdi::SaveDC(src), 1);
            assert_eq!(EndBufferedPaint(h, FALSE), S_OK);
            assert_eq!(gdi::GetObjectType(src), 0);
            assert_eq!(gdi::GetObjectType(bitmap), 0);
            for bad in [0, h, usize::MAX] {
                let marker = std::ptr::dangling_mut::<u8>().cast::<c_void>();
                let (mut ptr, mut row) = (marker, 17);
                let mut result = rect;
                assert_eq!(GetBufferedPaintTargetRect(bad, null_mut()), E_POINTER);
                assert_eq!(GetBufferedPaintTargetRect(bad, &mut result), E_FAIL);
                assert_eq!(result, rect);
                assert_eq!(GetBufferedPaintBits(bad, null_mut(), null_mut()), E_POINTER);
                assert_eq!(GetBufferedPaintBits(bad, &mut ptr, null_mut()), E_POINTER);
                assert_eq!(GetBufferedPaintBits(bad, null_mut(), &mut row), E_POINTER);
                assert_eq!(GetBufferedPaintBits(bad, &mut ptr, &mut row), E_FAIL);
                assert_eq!((ptr, row), (marker, 17));
                assert_eq!(GetBufferedPaintDC(bad), 0);
                assert_eq!(GetBufferedPaintTargetDC(bad), 0);
                assert_eq!(BufferedPaintClear(bad, null()), E_FAIL);
                assert_eq!(BufferedPaintSetAlpha(bad, null(), 0), E_FAIL);
                assert_eq!(EndBufferedPaint(bad, FALSE), E_INVALIDARG);
            }
        }
    }

    #[test]
    fn buffered_paint_threads_balance_initialization_and_release_cache() {
        unsafe {
            assert_eq!(BufferedPaintInit(), S_OK);
            assert_eq!(BufferedPaintInit(), S_OK);
            let target = Target::new();
            let (h, dc) = target.open(RECT::new(0, 0, 3, 2), BPBF_DIB);
            std::thread::spawn(move || {
                assert_eq!(BufferedPaintInit(), S_OK);
                PAINT.with(|s| assert_eq!(s.borrow().refs, 1));
                assert_eq!(GetBufferedPaintDC(h), 0);
                assert_eq!(BufferedPaintUnInit(), S_OK);
            })
            .join()
            .unwrap();
            assert_eq!(BufferedPaintUnInit(), S_OK);
            assert_eq!(GetBufferedPaintDC(h), dc);
            assert_eq!(EndBufferedPaint(h, FALSE), S_OK);
            PAINT.with(|s| assert!(s.borrow().buffers.capacity() > 0));
            assert_eq!(BufferedPaintUnInit(), S_OK);
            PAINT.with(|s| assert_eq!(s.borrow().buffers.capacity(), 0));
        }
    }

    #[test]
    fn compatible_buffer_reports_logical_dc_bounds_and_commits_only_on_request() {
        unsafe {
            let target = Target::new();
            let rect = RECT::new(2, 1, 6, 4);
            for update in [FALSE, TRUE] {
                let (h, dc) = target.open(rect, BPBF_COMPATIBLEBITMAP);
                assert_eq!(GetBufferedPaintDC(h), dc);
                assert_eq!(GetBufferedPaintTargetDC(h), target.dc);
                let mut area = RECT::default();
                assert_eq!(GetBufferedPaintTargetRect(h, &mut area), S_OK);
                assert_eq!(area, rect);
                let (mut ptr, mut width) = (null_mut(), 81);
                assert_eq!(GetBufferedPaintBits(h, &mut ptr, &mut width), E_FAIL);
                assert!(ptr.is_null());
                assert_eq!(width, 81);
                let mut point = gdi::POINT::default();
                assert_eq!(gdi::GetWindowOrgEx(dc, &mut point), TRUE);
                assert_eq!((point.x, point.y), (2, 1));
                assert_eq!(gdi::GetViewportOrgEx(dc, &mut point), TRUE);
                assert_eq!((point.x, point.y), (0, 0));
                assert_eq!(gdi::GetGraphicsMode(dc), 1);
                let mut clip = gdi::GdiRect::default();
                assert_eq!(gdi::GetClipBox(dc, &mut clip), 2);
                assert_eq!(
                    RECT::new(clip.left, clip.top, clip.right, clip.bottom),
                    rect
                );
                assert_eq!(gdi::PatBlt(dc, 2, 1, 4, 3, 0x00ff_0062), TRUE); // WHITENESS
                assert_eq!(BufferedPaintClear(h, &RECT::new(-10, 2, 4, 9)), S_OK);
                assert_eq!(gdi::GetPixel(dc, 3, 2), 0);
                assert_eq!(gdi::GetPixel(dc, 4, 2), 0x00ff_ffff);
                assert_eq!(gdi::SetPixel(dc, 5, 3, 0xff), 0xff);
                assert_eq!(target.pixel(5, 3), BLUE);
                assert_eq!(EndBufferedPaint(h, update), S_OK);
                assert_eq!(target.pixel(5, 3), if update != 0 { RED } else { BLUE });
                assert_eq!(target.pixel(3, 2), if update != 0 { 0 } else { BLUE });
                assert_eq!(target.pixel(6, 3), BLUE);
            }
        }
    }

    #[test]
    fn dib_orientation_unaligned_outputs_and_alpha_share_live_gdi_pixels() {
        unsafe {
            let target = Target::new();
            for format in [BPBF_DIB, BPBF_TOPDOWNDIB] {
                let rect = RECT::new(2, 1, 5, 3);
                let mut raw = [0x7du8; 62];
                let start = raw.as_mut_ptr();
                let input = start.add(1).cast::<RECT>();
                let out = start.add(19).cast::<usize>();
                let info = start.add(29).cast::<RECT>();
                let ptr = start.add(47).cast::<*mut c_void>();
                let row = start.add(57).cast::<i32>();
                input.write_unaligned(rect);
                let h = BeginBufferedPaint(target.dc, input, format, null(), out);
                assert_ne!(h, 0);
                let dc = out.read_unaligned();
                input.write_unaligned(RECT::default());
                assert_eq!(GetBufferedPaintTargetRect(h, info), S_OK);
                assert_eq!(info.read_unaligned(), rect);
                assert_eq!(GetBufferedPaintBits(h, ptr, row), S_OK);
                let data = ptr.read_unaligned().cast::<u32>();
                assert_eq!(row.read_unaligned(), 3);
                assert_eq!(data, pixels(h, 3));
                for i in [0, 17, 18, 27, 28, 45, 46, 55, 56, 61] {
                    assert_eq!(raw[i], 0x7d);
                }
                let top = if format == BPBF_DIB {
                    data.add(3)
                } else {
                    data
                };
                let bottom = if format == BPBF_DIB {
                    data
                } else {
                    data.add(3)
                };
                assert_eq!(gdi::SetPixel(dc, 2, 1, 0x0001_0203), 0x0001_0203);
                assert_eq!(top.read_unaligned(), 0xff03_0201);
                bottom.add(1).write_unaligned(0x8023_4567);
                assert_eq!(gdi::GetPixel(dc, 3, 2), 0x0067_4523);
                assert_eq!(
                    BufferedPaintSetAlpha(h, &RECT::new(-1, -1, 99, 2), 0xdead_be40),
                    S_OK
                );
                assert_eq!(top.read_unaligned(), 0x4003_0201);
                assert_eq!(bottom.add(1).read_unaligned(), 0x8023_4567);
                assert_eq!(BufferedPaintClear(h, &RECT::new(4, 1, 8, 2)), S_OK);
                assert_eq!(top.add(2).read_unaligned(), 0);
                assert_eq!(top.add(1).read_unaligned(), 0x4000_0000);
                assert_eq!(BufferedPaintClear(h, &RECT::new(10, 5, 20, 6)), S_OK);
                assert_eq!(EndBufferedPaint(h, TRUE), S_OK);
                assert_eq!(target.pixel(2, 1), 0x4003_0201);
                assert_eq!(target.pixel(3, 2), 0x8023_4567);
                assert_eq!(target.pixel(4, 1), 0);
                assert_eq!(target.pixel(5, 1), BLUE);
            }
        }
    }

    #[test]
    fn monochrome_clear_preserves_adjacent_bits_and_dword_padding() {
        unsafe {
            let target = Target::new();
            let (h, dc) = target.open(RECT::new(1, 2, 14, 4), BPBF_TOPDOWNMONODIB);
            let data = pixels(h, 13).cast::<u8>();
            std::ptr::copy_nonoverlapping(
                [0xff, 0xff, 0x53, 0x7a, 0xaa, 0xbb, 0xcc, 0xdd].as_ptr(),
                data,
                8,
            );
            assert_eq!(BufferedPaintSetAlpha(h, null(), 255), E_FAIL);
            assert_eq!(BufferedPaintClear(h, &RECT::new(4, 2, 12, 3)), S_OK);
            assert_eq!(
                data.cast::<[u8; 8]>().read_unaligned(),
                [0xe0, 0x1f, 0x53, 0x7a, 0xaa, 0xbb, 0xcc, 0xdd]
            );
            assert_eq!(gdi::GetPixel(dc, 3, 2), 0x00ff_ffff);
            assert_eq!(gdi::GetPixel(dc, 4, 2), 0);
            assert_eq!(EndBufferedPaint(h, TRUE), S_OK);
            assert_eq!(target.pixel(3, 2), u32::MAX);
            assert_eq!(target.pixel(4, 2), 0xff00_0000);
            assert_eq!(target.pixel(12, 2), u32::MAX);
        }
    }

    #[test]
    fn paint_params_copy_clip_exclusion_and_blend_state_by_value() {
        unsafe {
            let target = Target::new();
            let rect = RECT::new(1, 1, 7, 7);
            assert_eq!(gdi::IntersectClipRect(target.dc, 2, 2, 6, 6), 2);
            let mut raw = [0xa5u8; 49];
            let p = raw.as_mut_ptr().add(1).cast::<PaintParams>();
            let exclude = raw.as_mut_ptr().add(27).cast::<RECT>();
            let blend = raw.as_mut_ptr().add(45).cast::<u32>();
            exclude.write_unaligned(RECT::new(3, 3, 5, 5));
            blend.write_unaligned(128 << 16);
            p.write_unaligned(PaintParams {
                size: 24,
                flags: BPPF_ERASE,
                exclude,
                blend,
            });
            let mut dc = 0;
            let h = BeginBufferedPaint(target.dc, &rect, BPBF_TOPDOWNDIB, p.cast(), &mut dc);
            assert_ne!(h, 0);
            raw.fill(0);
            let data = pixels(h, 6);
            assert_eq!(gdi::SetPixel(dc, 1, 2, 0xff), u32::MAX);
            assert_eq!(gdi::SetPixel(dc, 4, 4, 0xff), u32::MAX);
            assert_eq!(gdi::GetPixel(dc, 2, 2), 0);
            for i in 0..36 {
                data.add(i).write_unaligned(RED);
            }
            assert_eq!(EndBufferedPaint(h, TRUE), S_OK);
            assert_eq!(target.pixel(1, 2), BLUE);
            assert_eq!(target.pixel(3, 3), BLUE);
            assert_eq!(target.pixel(4, 4), BLUE);
            assert_eq!(target.pixel(2, 2), 0xff80_007f);
            assert_eq!(target.pixel(5, 4), 0xff80_007f);
            let params = PaintParams {
                size: 24,
                flags: BPPF_NOCLIP,
                exclude: null(),
                blend: null(),
            };
            let h = BeginBufferedPaint(
                target.dc,
                &rect,
                BPBF_TOPDOWNDIB,
                std::ptr::addr_of!(params).cast(),
                &mut dc,
            );
            assert_ne!(h, 0);
            assert_eq!(gdi::SetPixel(dc, 1, 2, 0xff), 0xff);
            assert_eq!(EndBufferedPaint(h, TRUE), S_OK);
            // NOCLIP affects drawing in the buffer. The destination still has its clip.
            assert_eq!(target.pixel(1, 2), BLUE);
            assert_eq!(target.pixel(2, 2), 0);
        }
    }

    #[test]
    fn per_pixel_blending_uses_premultiplied_channels_and_preserves_transparent_pixels() {
        unsafe {
            let target = Target::new();
            let blend = AC_SRC_ALPHA | (255 << 16);
            let params = PaintParams {
                size: 24,
                flags: BPPF_ERASE,
                exclude: null(),
                blend: &blend,
            };
            let rect = RECT::new(3, 2, 6, 3);
            let mut dc = 0;
            let h = BeginBufferedPaint(
                target.dc,
                &rect,
                BPBF_TOPDOWNDIB,
                std::ptr::addr_of!(params).cast(),
                &mut dc,
            );
            assert_ne!(h, 0);
            let data = pixels(h, 3);
            assert_eq!(data.read_unaligned(), 0);
            data.add(1).write_unaligned(0x0080_0000);
            assert_eq!(BufferedPaintSetAlpha(h, &RECT::new(4, 2, 5, 3), 128), S_OK);
            data.add(2).write_unaligned(RED);
            assert_eq!(EndBufferedPaint(h, TRUE), S_OK);
            assert_eq!(target.pixel(3, 2), BLUE);
            assert_eq!(target.pixel(4, 2), 0xff80_007f);
            assert_eq!(target.pixel(5, 2), RED);
        }
    }

    #[test]
    fn scaled_target_clip_is_mapped_back_to_buffer_logical_coordinates() {
        unsafe {
            let target = Target::new();
            let xf = gdi::XFORM {
                eM11: 2.0,
                eM12: 0.0,
                eM21: 0.0,
                eM22: 1.0,
                eDx: 1.0,
                eDy: 0.0,
            };
            assert_eq!(gdi::SetGraphicsMode(target.dc, 2), 1);
            assert_eq!(gdi::SetWorldTransform(target.dc, &xf), TRUE);
            assert_eq!(gdi::IntersectClipRect(target.dc, 2, 1, 5, 4), 2);
            assert_eq!(gdi::ExcludeClipRect(target.dc, 3, 2, 4, 3), 3);
            let (h, dc) = target.open(RECT::new(1, 1, 6, 6), BPBF_TOPDOWNDIB);
            let mut clip = gdi::GdiRect::default();
            assert_eq!(gdi::GetClipBox(dc, &mut clip), 3);
            assert_eq!((clip.left, clip.top, clip.right, clip.bottom), (2, 1, 5, 4));
            assert_eq!(gdi::SetPixel(dc, 1, 1, 0xff), u32::MAX);
            assert_eq!(gdi::SetPixel(dc, 3, 2, 0xff), u32::MAX);
            assert_eq!(gdi::SetPixel(dc, 2, 2, 0xff), 0xff);
            assert_eq!(EndBufferedPaint(h, TRUE), S_OK);
            assert_eq!(target.pixel(4, 2), BLUE);
            assert_eq!(target.pixel(5, 2), RED);
            assert_eq!(target.pixel(6, 2), RED);
            assert_eq!(target.pixel(7, 2), BLUE);
        }
    }

    #[test]
    fn paint_input_and_output_can_share_a_host_page_with_noaccess_memory() {
        use crate::kernel32::memory::{
            VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
            PAGE_NOACCESS, PAGE_READWRITE,
        };
        unsafe {
            let target = Target::new();
            let base = VirtualAlloc(null_mut(), 16384, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!base.is_null());
            let area = base.cast::<u8>().add(1).cast::<RECT>();
            let dc = base.cast::<u8>().add(21).cast::<usize>();
            let bits = base.cast::<u8>().add(41).cast::<*mut c_void>();
            let width = base.cast::<u8>().add(51).cast::<i32>();
            let boundary = base.cast::<u8>().add(4096);
            area.write_unaligned(RECT::new(1, 1, 4, 5));
            let mut old = 0;
            assert_ne!(
                VirtualProtect(boundary.cast(), 4096, PAGE_NOACCESS, &mut old),
                FALSE
            );
            let handle = BeginBufferedPaint(target.dc, area, BPBF_TOPDOWNDIB, null(), dc);
            assert_ne!(handle, 0);
            // A partly protected second output must leave the first untouched.
            let mut sentinel = usize::MAX as *mut c_void;
            assert_eq!(
                GetBufferedPaintBits(handle, &mut sentinel, boundary.sub(2).cast()),
                E_POINTER
            );
            assert_eq!(sentinel as usize, usize::MAX);
            assert_eq!(GetBufferedPaintBits(handle, bits, width), S_OK);
            assert_eq!(
                GetBufferedPaintTargetRect(handle, boundary.sub(8).cast()),
                E_POINTER
            );
            assert_eq!(
                BufferedPaintClear(handle, boundary.sub(8).cast()),
                E_POINTER
            );
            assert_eq!(BufferedPaintSetAlpha(handle, area, 99), S_OK);
            assert_ne!(
                VirtualProtect(boundary.cast(), 4096, PAGE_READWRITE, &mut old),
                FALSE
            );
            assert_eq!(dc.read_unaligned(), GetBufferedPaintDC(handle));
            assert_eq!(width.read_unaligned(), 3);
            assert_eq!(
                bits.read_unaligned().cast::<u32>().read_unaligned(),
                99 << 24
            );
            assert_eq!(EndBufferedPaint(handle, FALSE), S_OK);
            assert_ne!(VirtualFree(base, 0, MEM_RELEASE), FALSE);
        }
    }

    #[test]
    fn paint_update_fails_for_missing_or_replaced_surfaces_and_frees_resources() {
        unsafe {
            let empty = gdi::CreateCompatibleDC(0);
            let rect = RECT::new(0, 0, 4, 4);
            let mut dc = 0;
            let h = BeginBufferedPaint(empty, &rect, 2, null(), &mut dc);
            assert_ne!(h, 0);
            assert_eq!(BufferedPaintClear(h, null()), S_OK);
            assert_eq!(EndBufferedPaint(h, TRUE), 0x8007_0032u32 as i32);
            assert_eq!(gdi::GetObjectType(dc), 0);
            let h = BeginBufferedPaint(empty, &rect, 2, null(), &mut dc);
            assert_eq!(gdi::DeleteDC(empty), TRUE);
            assert_eq!(EndBufferedPaint(h, TRUE), super::super::E_HANDLE);
            assert_eq!(gdi::GetObjectType(dc), 0);

            let target = Target::new();
            let (buffer, src) = target.open(rect, BPBF_DIB);
            let guest = gdi::CreateCompatibleBitmap(src, 4, 4);
            let owned = gdi::SelectObject(src, guest);
            assert_ne!(owned, 0);
            assert_eq!(gdi::DeleteObject(owned), TRUE);
            let (mut bits, mut row) = (null_mut(), 11);
            assert_eq!(GetBufferedPaintBits(buffer, &mut bits, &mut row), E_FAIL);
            assert_eq!(BufferedPaintClear(buffer, null()), E_FAIL);
            assert_eq!(EndBufferedPaint(buffer, TRUE), super::super::E_HANDLE);
            assert_eq!(gdi::GetObjectType(guest), OBJ_BITMAP);
            assert_eq!(gdi::DeleteObject(guest), TRUE);
            assert_eq!(gdi::GetObjectType(src), 0);
        }
    }
}
