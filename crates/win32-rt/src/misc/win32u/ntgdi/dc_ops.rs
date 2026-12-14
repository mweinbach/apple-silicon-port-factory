//! Core GDI DC, bitmap, brush, enumeration, and uniqueness `NtGdi*` syscalls.
//!
//! Win64 signatures follow mingw-w64 `ntgdi.h`, ReactOS `win32ss/include/ntgdityp.h`,
//! and `win32ss/gdi/ntgdi/{coord,dcobjs,dclife}.c`.

use crate::macos::display::{self, Monitor};
use crate::misc::gdi32::{self, guest_buffer, POINT, XFORM};
use crate::types::{err, BOOL, FALSE, TRUE};
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};

const OBJ_PEN: u32 = 1;
const OBJ_BRUSH: u32 = 2;
const OBJ_DC: u32 = 3;
const OBJ_BITMAP: u32 = 7;
const OBJ_MEMDC: u32 = 10;
const OBJ_ENHMETADC: u32 = 12;

const GM_ADVANCED: i32 = 2;
const SC_BB_STOCKOBJ: u32 = 0x0000_0001;
const PS_SOLID: u32 = 0;
const BS_SOLID: u32 = 0;
const BS_HATCHED: u32 = 2;
const HS_DIAGCROSS: u32 = 5;

const SOLID_COLORS: [u32; 16] = [
    0x000000, 0xffffff, 0x0000ff, 0x00ff00, 0xff0000, 0x00ffff, 0xff00ff, 0xffff00, 0x000080,
    0x008000, 0x008080, 0x800000, 0x800080, 0x808000, 0x808080, 0xc0c0c0,
];

/// ReactOS `win32ss/include/ntgdityp.h` `_DEVCAPS` (144 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DevCaps {
    pub ul_version: u32,
    pub ul_technology: u32,
    pub ul_horz_size_m: u32,
    pub ul_vert_size_m: u32,
    pub ul_horz_size: u32,
    pub ul_vert_size: u32,
    pub ul_horz_res: u32,
    pub ul_vert_res: u32,
    pub ul_bits_pixel: u32,
    pub ul_planes: u32,
    pub ul_num_pens: u32,
    pub ul_num_fonts: u32,
    pub ul_num_colors: u32,
    pub ul_raster_caps: u32,
    pub ul_aspect_x: u32,
    pub ul_aspect_y: u32,
    pub ul_aspect_xy: u32,
    pub ul_log_pixels_x: u32,
    pub ul_log_pixels_y: u32,
    pub ul_size_palette: u32,
    pub ul_color_res: u32,
    pub ul_physical_width: u32,
    pub ul_physical_height: u32,
    pub ul_physical_offset_x: u32,
    pub ul_physical_offset_y: u32,
    pub ul_text_caps: u32,
    pub ul_v_refresh: u32,
    pub ul_desktop_horz_res: u32,
    pub ul_desktop_vert_res: u32,
    pub ul_blt_alignment: u32,
    pub ul_reserved: [u32; 4],
    pub ul_shade_blend: u32,
    pub ul_color_mgmt_caps: u32,
}
const _: () = {
    assert!(std::mem::size_of::<DevCaps>() == 144);
    assert!(std::mem::offset_of!(DevCaps, ul_shade_blend) == 136);
    assert!(std::mem::offset_of!(DevCaps, ul_color_mgmt_caps) == 140);
};

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LogPen64 {
    style: u32,
    width_x: i32,
    width_y: i32,
    color: u32,
}
const _: () = assert!(std::mem::size_of::<LogPen64>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LogBrush64 {
    style: u32,
    color: u32,
    hatch: usize,
}
const _: () = assert!(std::mem::size_of::<LogBrush64>() == 16);

unsafe fn is_valid_dc(hdc: usize) -> bool {
    matches!(
        gdi32::GetObjectType(hdc),
        OBJ_DC | OBJ_MEMDC | OBJ_ENHMETADC
    )
}

pub unsafe extern "win64" fn NtGdiInit() -> BOOL {
    // Ensure GDI process state and default thread batching are initialized.
    gdi32::GdiDllInitialize(null_mut(), 1, null_mut())
}

pub unsafe extern "win64" fn NtGdiGetDeviceCapsAll(hdc: usize, out: *mut DevCaps) -> BOOL {
    if !is_valid_dc(hdc) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if !guest_buffer(out, 1, true) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let cap = |idx: i32| gdi32::GetDeviceCaps(hdc, idx) as u32;
    let horz_mm = cap(4);
    let vert_mm = cap(6);
    let caps = DevCaps {
        ul_version: cap(0),
        ul_technology: cap(2),
        ul_horz_size_m: horz_mm,
        ul_vert_size_m: vert_mm,
        ul_horz_size: horz_mm,
        ul_vert_size: vert_mm,
        ul_horz_res: cap(8),
        ul_vert_res: cap(10),
        ul_bits_pixel: cap(12),
        ul_planes: cap(14),
        ul_num_pens: cap(18),
        ul_num_fonts: cap(22),
        ul_num_colors: cap(24),
        ul_raster_caps: cap(38),
        ul_aspect_x: cap(40),
        ul_aspect_y: cap(42),
        ul_aspect_xy: cap(44),
        ul_log_pixels_x: cap(88),
        ul_log_pixels_y: cap(90),
        ul_size_palette: cap(104),
        ul_color_res: cap(108),
        ul_physical_width: cap(110),
        ul_physical_height: cap(111),
        ul_physical_offset_x: cap(112),
        ul_physical_offset_y: cap(113),
        ul_text_caps: cap(34),
        ul_v_refresh: cap(116),
        ul_desktop_horz_res: cap(118),
        ul_desktop_vert_res: cap(117),
        ul_blt_alignment: cap(119),
        ul_reserved: [0; 4],
        ul_shade_blend: cap(120),
        ul_color_mgmt_caps: cap(121),
    };
    out.write_unaligned(caps);
    TRUE
}

pub unsafe extern "win64" fn NtGdiGetDeviceWidth(hdc: usize) -> i32 {
    let Some(width) = gdi32::dc_layout_width(hdc) else {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return 0;
    };
    width
}

pub unsafe extern "win64" fn NtGdiMonoBitmap(hbm: usize) -> BOOL {
    if gdi32::GetObjectType(hbm) != OBJ_BITMAP {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let mut raw = [0u8; 32];
    if gdi32::GetObjectW(hbm, 32, raw.as_mut_ptr()) < 20 {
        return FALSE;
    }
    let planes = u16::from_le_bytes([raw[16], raw[17]]);
    let bpp = u16::from_le_bytes([raw[18], raw[19]]);
    BOOL::from(planes == 1 && bpp == 1)
}

pub unsafe extern "win64" fn NtGdiMirrorWindowOrg(hdc: usize) -> BOOL {
    if !is_valid_dc(hdc) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let layout = gdi32::GetLayout(hdc);
    if layout == u32::MAX {
        return FALSE;
    }
    // Re-applying layout recalculates layout_width and refreshes DC transforms.
    BOOL::from(gdi32::SetLayout(hdc, layout) != u32::MAX)
}

pub unsafe extern "win64" fn NtGdiUpdateTransform(hdc: usize) -> BOOL {
    if !is_valid_dc(hdc) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    if gdi32::GetGraphicsMode(hdc) == GM_ADVANCED {
        let mut xf = XFORM {
            eM11: 1.0,
            eM12: 0.0,
            eM21: 0.0,
            eM22: 1.0,
            eDx: 0.0,
            eDy: 0.0,
        };
        if gdi32::GetWorldTransform(hdc, &mut xf) == FALSE {
            return FALSE;
        }
        return gdi32::SetWorldTransform(hdc, &xf);
    }
    let mut org = POINT { x: 0, y: 0 };
    if gdi32::GetWindowOrgEx(hdc, &mut org) == FALSE {
        return FALSE;
    }
    gdi32::SetWindowOrgEx(hdc, org.x, org.y, null_mut())
}

pub unsafe extern "win64" fn NtGdiSetSizeDevice(
    hdc: usize,
    cx_virtual_device: i32,
    cy_virtual_device: i32,
) -> BOOL {
    if cx_virtual_device <= 0 || cy_virtual_device <= 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !is_valid_dc(hdc) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let horz_res = gdi32::GetDeviceCaps(hdc, 8).max(1) as u32;
    let vert_res = gdi32::GetDeviceCaps(hdc, 10).max(1) as u32;
    gdi32::SetVirtualResolution(
        hdc,
        horz_res,
        vert_res,
        cx_virtual_device as u32,
        cy_virtual_device as u32,
    )
}

/// ReactOS `win32ss/gdi/ntgdi/dcobjs.c` `NtGdiEnumObjects`:
/// returns the count of objects when `pv_buf` is NULL, or copies up to
/// `cj_buf / sizeof(LOGPEN|LOGBRUSH)` entries and returns the count written.
pub unsafe extern "win64" fn NtGdiEnumObjects(
    hdc: usize,
    object_type: i32,
    cj_buf: u32,
    pv_buf: *mut u8,
) -> u32 {
    if !is_valid_dc(hdc) {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return 0;
    }
    let kind = object_type as u32;
    let total = match kind {
        OBJ_PEN => SOLID_COLORS.len(),
        OBJ_BRUSH => SOLID_COLORS.len() + (HS_DIAGCROSS as usize + 1),
        _ => {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return 0;
        }
    };
    if pv_buf.is_null() {
        return total as u32;
    }
    let capacity = (cj_buf as usize) / 16;
    if capacity == 0 {
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    let count = total.min(capacity);
    if !guest_buffer(pv_buf, count * 16, true) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    match kind {
        OBJ_PEN => {
            let out = pv_buf.cast::<LogPen64>();
            for (i, &color) in SOLID_COLORS.iter().take(count).enumerate() {
                out.add(i).write_unaligned(LogPen64 {
                    style: PS_SOLID,
                    width_x: 1,
                    width_y: 0,
                    color,
                });
            }
        }
        OBJ_BRUSH => {
            let out = pv_buf.cast::<LogBrush64>();
            let mut written = 0usize;
            for &color in SOLID_COLORS.iter() {
                if written == count {
                    break;
                }
                out.add(written).write_unaligned(LogBrush64 {
                    style: BS_SOLID,
                    color,
                    hatch: 0,
                });
                written += 1;
            }
            for hatch in 0..=HS_DIAGCROSS {
                if written == count {
                    break;
                }
                out.add(written).write_unaligned(LogBrush64 {
                    style: BS_HATCHED,
                    color: 0,
                    hatch: hatch as usize,
                });
                written += 1;
            }
        }
        _ => unreachable!(),
    }
    count as u32
}

unsafe fn set_object_stock_attr(handle: usize, expected_type: u32, flags: u32, set: bool) -> usize {
    if gdi32::GetObjectType(handle) != expected_type {
        crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
        return 0;
    }
    if flags & !SC_BB_STOCKOBJ != 0 {
        crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    if flags & SC_BB_STOCKOBJ != 0 {
        gdi32::set_system_object(handle, set);
    }
    handle
}

pub unsafe extern "win64" fn NtGdiSetBitmapAttributes(hbm: usize, flags: u32) -> usize {
    set_object_stock_attr(hbm, OBJ_BITMAP, flags, true)
}

pub unsafe extern "win64" fn NtGdiClearBitmapAttributes(hbm: usize, flags: u32) -> usize {
    set_object_stock_attr(hbm, OBJ_BITMAP, flags, false)
}

pub unsafe extern "win64" fn NtGdiSetBrushAttributes(hbr: usize, flags: u32) -> usize {
    set_object_stock_attr(hbr, OBJ_BRUSH, flags, true)
}

pub unsafe extern "win64" fn NtGdiClearBrushAttributes(hbr: usize, flags: u32) -> usize {
    set_object_stock_attr(hbr, OBJ_BRUSH, flags, false)
}

#[derive(Default)]
struct VisRgnStamp {
    generation: u32,
    monitors: Vec<Monitor>,
}

impl VisRgnStamp {
    fn observe(&mut self, next: Vec<Monitor>) -> u32 {
        if self.generation == 0 || display::display_topology_changed(&self.monitors, &next) {
            self.generation = self.generation.wrapping_add(1).max(1);
            self.monitors = next;
        }
        self.generation
    }
}

/// Returns a monotonic non-zero visible-region uniqueness counter tracking
/// display topology changes (mirroring `GdiEntry13` / display uniqueness).
pub unsafe extern "win64" fn NtGdiDdQueryVisRgnUniqueness() -> u32 {
    static STAMP: OnceLock<Mutex<VisRgnStamp>> = OnceLock::new();
    STAMP
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .observe(display::get().monitors)
}
