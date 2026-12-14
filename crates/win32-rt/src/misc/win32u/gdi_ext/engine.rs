//! CPU-backed graphics engine surfaces (Windows DDI, winddi.h).
//! Win64 passes SIZEL by value. The public SURFOBJ is never trusted as
//! an allocation record. Only the private descriptor determines addresses.

use super::{gdi32, guest_buffer};
use crate::types::{err, BOOL, FALSE, TRUE};
use std::cell::UnsafeCell;
use std::collections::HashMap;
use std::ptr::null_mut;
use std::sync::{Mutex, MutexGuard, OnceLock};

const STYPE_BITMAP: u16 = 0;
const STYPE_DEVICE: u16 = 1;
const STYPE_DEVBITMAP: u16 = 3;
const BMF_TOPDOWN: u32 = 1;
const BMF_NOZEROINIT: u32 = 2;
const BMF_DONTCACHE: u32 = 4;
const BMF_USERMEM: u32 = 8;
const HOOK_FLAGS: u32 = 0x0003_b5ff; // winddi.h:1261 union of HOOK_* flags
const MAX_IMAGE: usize = 256 * 1024 * 1024; // GDI32 DIB size limit
const ERROR_BUSY: u32 = 170;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
struct Surface {
    dhsurf: usize,
    hsurf: usize,
    dhpdev: usize,
    hdev: usize,
    width: i32,
    height: i32,
    bytes: u32,
    bits: usize,
    scan0: usize,
    delta: i32,
    unique: u32,
    format: u32,
    kind: u16,
    flags: u16,
}
const _: () = {
    assert!(std::mem::size_of::<Surface>() == 80);
    assert!(std::mem::offset_of!(Surface, bits) == 48);
    assert!(std::mem::offset_of!(Surface, delta) == 64);
};

struct Entry {
    layout: Surface,
    // Keep the address stable while the handle table grows.
    exposed: Box<UnsafeCell<Surface>>,
    _storage: Option<Vec<u32>>,
    locks: u32,
    banding: bool,
    hooks: u32,
}

type Surfaces = HashMap<usize, Entry>;

fn surfaces() -> MutexGuard<'static, Surfaces> {
    static ALL: OnceLock<Mutex<Surfaces>> = OnceLock::new();
    ALL.get_or_init(Default::default).lock().unwrap()
}

fn register(mut layout: Surface, storage: Option<Vec<u32>>) -> usize {
    let mut all = surfaces();
    if all.try_reserve(1).is_err() {
        return 0;
    }
    let handle = gdi32::reserve_object_handle();
    layout.hsurf = handle;
    layout.unique = u32::from(u32::from(layout.flags) & BMF_DONTCACHE == 0);
    all.insert(
        handle,
        Entry {
            layout,
            exposed: Box::new(UnsafeCell::new(layout)),
            _storage: storage,
            locks: 0,
            banding: false,
            hooks: 0,
        },
    );
    handle
}

fn make_device(dhsurf: usize, size: gdi32::SIZE, format: u32, kind: u16) -> usize {
    if size.cx <= 0 || size.cy <= 0 || !(1..=6).contains(&format) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    // Device-managed surfaces carry a driver cookie instead of CPU bits.
    // They can be locked for inspection. Software raster operations reject
    // them because there is no associated display driver to invoke.
    register(
        Surface {
            dhsurf,
            width: size.cx,
            height: size.cy,
            format,
            kind,
            ..Surface::default()
        },
        None,
    )
}

pub unsafe extern "win64" fn NtGdiEngCreateDeviceSurface(
    dhsurf: usize,
    size: gdi32::SIZE,
    format: u32,
) -> usize {
    make_device(dhsurf, size, format, STYPE_DEVICE)
}

pub unsafe extern "win64" fn NtGdiEngCreateDeviceBitmap(
    dhsurf: usize,
    size: gdi32::SIZE,
    format: u32,
) -> usize {
    make_device(dhsurf, size, format, STYPE_DEVBITMAP)
}

fn depth(format: u32) -> Option<usize> {
    [1, 4, 8, 16, 24, 32]
        .get(format.checked_sub(1)? as usize)
        .copied()
}

pub unsafe extern "win64" fn NtGdiEngCreateBitmap(
    size: gdi32::SIZE,
    stride: i32,
    format: u32,
    flags: u32,
    bits: *mut u8,
) -> usize {
    // EngCreateBitmap documents that failure leaves last error untouched.
    let Some(bpp) = depth(format) else { return 0 };
    if size.cx <= 0
        || size.cy <= 0
        || stride <= 0
        || flags & !(BMF_TOPDOWN | BMF_NOZEROINIT | BMF_DONTCACHE | BMF_USERMEM) != 0
        || (stride as usize) < (size.cx as usize * bpp).div_ceil(8)
    {
        return 0;
    }
    let Some(bytes) = (stride as usize)
        .checked_mul(size.cy as usize)
        .filter(|&n| n <= MAX_IMAGE)
    else {
        return 0;
    };
    let mut storage = None;
    let base = if bits.is_null() {
        // Never expose uninitialized Rust storage as guest-readable bytes.
        if flags & BMF_NOZEROINIT != 0 {
            return 0;
        }
        let mut data = Vec::<u32>::new();
        let words = bytes.div_ceil(4);
        if data.try_reserve_exact(words).is_err() {
            return 0;
        }
        data.resize(words, 0);
        let base = data.as_mut_ptr() as usize;
        storage = Some(data);
        base
    } else {
        if !guest_buffer(bits, bytes, true) {
            return 0;
        }
        bits as usize
    };
    let (scan0, delta) = if flags & BMF_TOPDOWN != 0 {
        (base, stride)
    } else {
        (base + bytes - stride as usize, -stride)
    };
    register(
        Surface {
            width: size.cx,
            height: size.cy,
            bytes: bytes as u32,
            bits: base,
            scan0,
            delta,
            format,
            kind: STYPE_BITMAP,
            flags: flags as u16,
            ..Surface::default()
        },
        storage,
    )
}

pub unsafe extern "win64" fn NtGdiEngLockSurface(handle: usize) -> *mut u8 {
    let mut all = surfaces();
    let Some(entry) = all.get_mut(&handle) else {
        return null_mut();
    };
    let Some(locks) = entry.locks.checked_add(1) else {
        return null_mut();
    };
    if entry.locks == 0 {
        entry.exposed.get().write(entry.layout);
    }
    entry.locks = locks;
    entry.exposed.get().cast()
}

// WDK EngUnlockSurface and MinGW ntgdi.h both declare a VOID return.
pub unsafe extern "win64" fn NtGdiEngUnlockSurface(object: *mut u8) {
    let mut all = surfaces();
    if let Some(entry) = all
        .values_mut()
        .find(|e| e.exposed.get().cast::<u8>() == object)
    {
        entry.locks = entry.locks.saturating_sub(1);
    }
}

pub(crate) fn mark_banding_surface(handle: usize) -> BOOL {
    let mut all = surfaces();
    let Some(entry) = all.get_mut(&handle) else {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if entry.layout.kind != STYPE_BITMAP {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    entry.banding = true;
    TRUE
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn is_banding_surface(handle: usize) -> bool {
    surfaces().get(&handle).is_some_and(|e| e.banding)
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn surface_association(handle: usize) -> Option<(usize, u32)> {
    surfaces()
        .get(&handle)
        .map(|e| (e.layout.hdev, e.hooks))
}

/// WDK `EngAssociateSurface` (`winddi.h:1266`, `ntgdi.h:364`): associates a
/// live engine surface with `hdev` (or disassociates when `hdev == 0`) and
/// records the driver hook mask `fl_hooks` (`HOOK_FLAGS = 0x0003_b5ff`).
pub unsafe extern "win64" fn NtGdiEngAssociateSurface(
    hsurf: usize,
    hdev: usize,
    fl_hooks: u32,
) -> BOOL {
    if fl_hooks & !HOOK_FLAGS != 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut all = surfaces();
    let Some(entry) = all.get_mut(&hsurf) else {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    entry.layout.hdev = hdev;
    entry.hooks = fl_hooks;
    if entry.locks > 0 {
        std::ptr::addr_of_mut!((*entry.exposed.get()).hdev).write(hdev);
    }
    TRUE
}

/// WDK `EngCheckAbort` (`winddi.h:1290`, `ntgdi.h:423`): checks whether the
/// print job associated with `pso` (via `NtGdiEngAssociateSurface` to a live
/// virtual printer DC) has been aborted by `AbortDoc` or `SetAbortProc`.
pub unsafe extern "win64" fn NtGdiEngCheckAbort(pso: *mut u8) -> BOOL {
    if pso.is_null() {
        return FALSE;
    }
    let hdev = {
        let all = surfaces();
        if let Some(entry) = all
            .values()
            .find(|e| e.exposed.get().cast::<u8>() == pso && e.locks > 0)
        {
            entry.layout.hdev
        } else if let Some(s) = input::<Surface>(pso) {
            s.hdev
        } else {
            return FALSE;
        }
    };
    if hdev == 0 {
        return FALSE;
    }
    BOOL::from(gdi32::check_print_abort(hdev) == Some(true))
}

pub(crate) unsafe fn surface_mark_changed(object: *mut u8) -> bool {
    let mut all = surfaces();
    let Some(s) = bitmap(&all, object, true) else {
        return false;
    };
    changed(&mut all, s);
    true
}

pub unsafe extern "win64" fn NtGdiEngDeleteSurface(handle: usize) -> BOOL {
    let mut all = surfaces();
    let Some(entry) = all.get(&handle) else {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if entry.locks != 0 {
        crate::teb::set_last_error(ERROR_BUSY);
        return FALSE;
    }
    all.remove(&handle);
    TRUE
}

// Drawing calls hold the registry lock until the copied descriptors are no
// longer needed. A long-lived surface can outlive a mapping's permissions.
fn bitmap(all: &Surfaces, object: *const u8, write: bool) -> Option<Surface> {
    let entry = all
        .values()
        .find(|e| e.exposed.get().cast_const().cast::<u8>() == object)?;
    let s = entry.layout;
    if entry.locks == 0
        || s.kind != STYPE_BITMAP
        || !guest_buffer(s.bits as *const u8, s.bytes as usize, write)
    {
        return None;
    }
    Some(s)
}

unsafe fn changed(all: &mut Surfaces, s: Surface) {
    if s.unique != 0 {
        let entry = all.get_mut(&s.hsurf).unwrap();
        entry.layout.unique = s.unique.wrapping_add(1).max(1);
        std::ptr::addr_of_mut!((*entry.exposed.get()).unique).write(entry.layout.unique);
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl Rect {
    fn valid(self) -> bool {
        self.left <= self.right && self.top <= self.bottom
    }
    fn empty(self) -> bool {
        self.left >= self.right || self.top >= self.bottom
    }
    fn intersect(self, other: Self) -> Self {
        Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }
}

unsafe fn input<T: Copy>(p: *const u8) -> Option<T> {
    let p = p.cast::<T>();
    guest_buffer(p, 1, false).then(|| p.read_unaligned())
}

impl Surface {
    fn bounds(self) -> Rect {
        Rect {
            left: 0,
            top: 0,
            right: self.width,
            bottom: self.height,
        }
    }

    // Coordinates reaching these methods have been clipped to bounds.
    // A packed 1bpp or 4bpp row starts with the most significant bits.
    unsafe fn pixel(self, x: i32, y: i32) -> (*mut u8, u32) {
        debug_assert!((0..self.width).contains(&x) && (0..self.height).contains(&y));
        let row = (self.scan0 as *mut u8).offset(y as isize * self.delta as isize);
        let bit = x as usize * depth(self.format).unwrap();
        (row.add(bit / 8), (bit % 8) as u32)
    }

    unsafe fn read(self, x: i32, y: i32) -> u32 {
        let (p, bit) = self.pixel(x, y);
        match self.format {
            1 => u32::from((p.read() >> (7 - bit)) & 1),
            2 => u32::from((p.read() >> (4 - bit)) & 15),
            3 => u32::from(p.read()),
            4 => u32::from(p.cast::<u16>().read_unaligned()),
            5 => u32::from_le_bytes([p.read(), p.add(1).read(), p.add(2).read(), 0]),
            6 => p.cast::<u32>().read_unaligned(),
            _ => unreachable!(),
        }
    }

    unsafe fn write(self, x: i32, y: i32, color: u32) {
        let (p, bit) = self.pixel(x, y);
        match self.format {
            1 | 2 => {
                let (shift, mask) = if self.format == 1 {
                    (7 - bit, 1u8)
                } else {
                    (4 - bit, 15u8)
                };
                p.write((p.read() & !(mask << shift)) | ((color as u8 & mask) << shift));
            }
            3 => p.write(color as u8),
            4 => p.cast::<u16>().write_unaligned(color as u16),
            5 => p.cast::<[u8; 3]>().write_unaligned([
                color as u8,
                (color >> 8) as u8,
                (color >> 16) as u8,
            ]),
            6 => p.cast::<u32>().write_unaligned(color),
            _ => unreachable!(),
        }
    }
}

pub unsafe extern "win64" fn NtGdiEngEraseSurface(
    object: *mut u8,
    rect: *const u8,
    color: u32,
) -> BOOL {
    let Some(rect) = input::<Rect>(rect) else {
        return FALSE;
    };
    if !rect.valid() {
        return FALSE;
    }
    let mut all = surfaces();
    let Some(dst) = bitmap(&all, object, true) else {
        return FALSE;
    };
    let area = rect.intersect(dst.bounds());
    if !area.empty() {
        for y in area.top..area.bottom {
            for x in area.left..area.right {
                dst.write(x, y, color);
            }
        }
        changed(&mut all, dst);
    }
    TRUE
}

const DC_TRIVIAL: u8 = 0;
const DC_RECT: u8 = 1;

#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
struct Clip {
    unique: u32,
    bounds: Rect,
    complexity: u8,
    full_complexity: u8,
    mode: u8,
    options: u8,
}

unsafe fn clipped(object: *const u8, rect: Rect) -> Option<Rect> {
    if object.is_null() {
        return Some(rect);
    }
    let clip = input::<Clip>(object)?;
    match clip.complexity {
        DC_TRIVIAL => Some(rect),
        DC_RECT if clip.bounds.valid() => Some(rect.intersect(clip.bounds)),
        _ => None,
    }
}

mod clip;
pub use clip::*;

mod raster;
pub use raster::*;

#[cfg(test)]
mod tests;
