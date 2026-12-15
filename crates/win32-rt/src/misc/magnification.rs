//! magnification.dll: Windows Screen Magnification API (`MagInitialize`,
//! `MagUninitialize`, per-window & fullscreen transforms, color effects,
//! source rectangles, filter lists, and cursor visibility).
//!
//! Ported from Wine 11.23 dlls/magnification/ (LGPL-2.1-or-later).

use crate::types::*;
use crate::user32::{self, class, defproc, LPARAM, LRESULT, RECT, WPARAM};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[crate::Export {
    name: "MagSetFullscreenTransform",
    ptr: crate::Ptr(crate::bridge_entry!(mag_set_fullscreen_transform_impl)),
}];

pub static ORDINALS: &[(u16, &str)] = &[];

/// 3x3 magnification transform matrix (`MAGTRANSFORM`, 36 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MagTransform {
    pub v: [[f32; 3]; 3],
}
const _: () = assert!(std::mem::size_of::<MagTransform>() == 36);

impl Default for MagTransform {
    fn default() -> Self {
        Self {
            v: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        }
    }
}

/// 5x5 color transformation matrix (`MAGCOLOREFFECT`, 100 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MagColorEffect {
    pub transform: [[f32; 5]; 5],
}
const _: () = assert!(std::mem::size_of::<MagColorEffect>() == 100);

impl Default for MagColorEffect {
    fn default() -> Self {
        Self {
            transform: [
                [1.0, 0.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 0.0, 1.0],
            ],
        }
    }
}

#[derive(Default)]
struct MagWindowState {
    transform: MagTransform,
    color_effect: MagColorEffect,
    source_rect: RECT,
    filter_mode: u32,
    filter_list: Vec<usize>,
    scaling_callback: usize,
    bitmap_smoothing: bool,
}

struct MagGlobalState {
    windows: HashMap<usize, MagWindowState>,
    fullscreen_mag: f32,
    fullscreen_x: i32,
    fullscreen_y: i32,
    fullscreen_color: MagColorEffect,
    desktop_color: MagColorEffect,
    fullscreen_smoothing: bool,
    input_transform_enabled: bool,
    input_src: RECT,
    input_dst: RECT,
    show_system_cursor: bool,
}

impl Default for MagGlobalState {
    fn default() -> Self {
        Self {
            windows: HashMap::new(),
            fullscreen_mag: 1.0,
            fullscreen_x: 0,
            fullscreen_y: 0,
            fullscreen_color: MagColorEffect::default(),
            desktop_color: MagColorEffect::default(),
            fullscreen_smoothing: false,
            input_transform_enabled: false,
            input_src: RECT::default(),
            input_dst: RECT::default(),
            show_system_cursor: true,
        }
    }
}

static MAG_INIT_COUNT: AtomicU32 = AtomicU32::new(0);

fn mag_state() -> &'static Mutex<MagGlobalState> {
    static S: OnceLock<Mutex<MagGlobalState>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(MagGlobalState::default()))
}

unsafe extern "win64" fn magnifier_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    const WM_NCDESTROY: u32 = 0x0082;
    if msg == WM_NCDESTROY {
        mag_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .windows
            .remove(&(hwnd as usize));
    }
    defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub unsafe extern "win64" fn MagInitialize() -> BOOL {
    let prev = MAG_INIT_COUNT.fetch_add(1, Ordering::AcqRel);
    if prev == 0 {
        let cls = crate::strings::to_wide_z("Magnifier");
        let wc = class::WNDCLASS {
            style: 0x4000, // CS_GLOBALCLASS
            wndproc: user32::register_typed_host_wndproc(magnifier_wndproc),
            cls_extra: 0,
            wnd_extra: 8,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
        };
        let _ = class::RegisterClassW(&wc);
    }
    TRUE
}

pub unsafe extern "win64" fn MagUninitialize() -> BOOL {
    let mut cur = MAG_INIT_COUNT.load(Ordering::Acquire);
    while cur > 0 {
        match MAG_INIT_COUNT.compare_exchange_weak(cur, cur - 1, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => {
                if cur == 1 {
                    let mut st = mag_state().lock().unwrap_or_else(|e| e.into_inner());
                    // The persistent desktop effect belongs to the desktop,
                    // not the last transient magnifier client.
                    *st = MagGlobalState {
                        desktop_color: st.desktop_color,
                        ..MagGlobalState::default()
                    };
                }
                return TRUE;
            }
            Err(actual) => cur = actual,
        }
    }
    FALSE
}

pub unsafe extern "win64" fn MagSetWindowTransform(
    hwnd: HWND,
    p_transform: *const MagTransform,
) -> BOOL {
    if hwnd.is_null() || p_transform.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mat = std::ptr::read_unaligned(p_transform);
    let mut st = mag_state().lock().unwrap_or_else(|e| e.into_inner());
    st.windows.entry(hwnd as usize).or_default().transform = mat;
    TRUE
}

pub unsafe extern "win64" fn MagGetWindowTransform(
    hwnd: HWND,
    p_transform: *mut MagTransform,
) -> BOOL {
    if hwnd.is_null() || p_transform.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = mag_state().lock().unwrap_or_else(|e| e.into_inner());
    let mat = st
        .windows
        .get(&(hwnd as usize))
        .map(|w| w.transform)
        .unwrap_or_default();
    std::ptr::write_unaligned(p_transform, mat);
    TRUE
}

pub unsafe extern "win64" fn MagSetColorEffect(
    hwnd: HWND,
    p_effect: *const MagColorEffect,
) -> BOOL {
    if hwnd.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let effect = if p_effect.is_null() {
        MagColorEffect::default()
    } else {
        std::ptr::read_unaligned(p_effect)
    };
    let mut st = mag_state().lock().unwrap_or_else(|e| e.into_inner());
    st.windows.entry(hwnd as usize).or_default().color_effect = effect;
    TRUE
}

pub unsafe extern "win64" fn MagGetColorEffect(
    hwnd: HWND,
    p_effect: *mut MagColorEffect,
) -> BOOL {
    if hwnd.is_null() || p_effect.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = mag_state().lock().unwrap_or_else(|e| e.into_inner());
    let effect = st
        .windows
        .get(&(hwnd as usize))
        .map(|w| w.color_effect)
        .unwrap_or_default();
    std::ptr::write_unaligned(p_effect, effect);
    TRUE
}

/// On Win64 ABI, 16-byte `RECT` passed by value is passed via hidden pointer in `rdx`.
pub unsafe extern "win64" fn MagSetWindowSource(hwnd: HWND, rect: *const RECT) -> BOOL {
    if hwnd.is_null() || rect.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let r = std::ptr::read_unaligned(rect);
    let mut st = mag_state().lock().unwrap_or_else(|e| e.into_inner());
    st.windows.entry(hwnd as usize).or_default().source_rect = r;
    TRUE
}

pub unsafe extern "win64" fn MagGetWindowSource(hwnd: HWND, p_rect: *mut RECT) -> BOOL {
    if hwnd.is_null() || p_rect.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = mag_state().lock().unwrap_or_else(|e| e.into_inner());
    let r = st
        .windows
        .get(&(hwnd as usize))
        .map(|w| w.source_rect)
        .unwrap_or_default();
    std::ptr::write_unaligned(p_rect, r);
    TRUE
}

pub unsafe extern "win64" fn MagSetWindowFilterList(
    hwnd: HWND,
    dw_filter_mode: u32,
    count: i32,
    p_hwnd: *const HWND,
) -> BOOL {
    if hwnd.is_null() || count < 0 || (count > 0 && p_hwnd.is_null()) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let n = (count as usize).min(4096);
    let mut list = Vec::with_capacity(n);
    for i in 0..n {
        list.push(std::ptr::read_unaligned(p_hwnd.add(i)) as usize);
    }
    let mut st = mag_state().lock().unwrap_or_else(|e| e.into_inner());
    let entry = st.windows.entry(hwnd as usize).or_default();
    entry.filter_mode = dw_filter_mode;
    entry.filter_list = list;
    TRUE
}

pub unsafe extern "win64" fn MagGetWindowFilterList(
    hwnd: HWND,
    pdw_filter_mode: *mut u32,
    count: i32,
    p_hwnd: *mut HWND,
) -> i32 {
    if hwnd.is_null() || pdw_filter_mode.is_null() || count < 0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return -1;
    }
    let st = mag_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = st.windows.get(&(hwnd as usize)) else {
        std::ptr::write_unaligned(pdw_filter_mode, 0);
        return 0;
    };
    std::ptr::write_unaligned(pdw_filter_mode, entry.filter_mode);
    if count == 0 || p_hwnd.is_null() {
        return entry.filter_list.len() as i32;
    }
    let n = entry.filter_list.len().min(count as usize);
    for (i, &h) in entry.filter_list[..n].iter().enumerate() {
        std::ptr::write_unaligned(p_hwnd.add(i), h as HWND);
    }
    n as i32
}

pub unsafe extern "win64" fn MagSetImageScalingCallback(hwnd: HWND, cb: usize) -> BOOL {
    if hwnd.is_null() {
        return FALSE;
    }
    let mut st = mag_state().lock().unwrap_or_else(|e| e.into_inner());
    st.windows.entry(hwnd as usize).or_default().scaling_callback = cb;
    TRUE
}

pub unsafe extern "win64" fn MagGetImageScalingCallback(hwnd: HWND) -> usize {
    if hwnd.is_null() {
        return 0;
    }
    mag_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .windows
        .get(&(hwnd as usize))
        .map_or(0, |w| w.scaling_callback)
}

unsafe extern "win64" fn mag_set_fullscreen_transform_impl(
    mag_level: f32,
    x_offset: i32,
    y_offset: i32,
) -> BOOL {
    if !mag_level.is_finite() || mag_level < 1.0 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut st = mag_state().lock().unwrap_or_else(|e| e.into_inner());
    st.fullscreen_mag = mag_level;
    st.fullscreen_x = x_offset;
    st.fullscreen_y = y_offset;
    TRUE
}
crate::win64_bridge!(fn mag_set_fullscreen_transform_impl(f32, i32, i32) -> BOOL);

pub unsafe extern "win64" fn MagGetFullscreenTransform(
    p_mag_level: *mut f32,
    px_offset: *mut i32,
    py_offset: *mut i32,
) -> BOOL {
    if p_mag_level.is_null() || px_offset.is_null() || py_offset.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = mag_state().lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_mag_level, st.fullscreen_mag);
    std::ptr::write_unaligned(px_offset, st.fullscreen_x);
    std::ptr::write_unaligned(py_offset, st.fullscreen_y);
    TRUE
}

pub(crate) unsafe fn read_color_effect(p: *const MagColorEffect) -> Option<MagColorEffect> {
    let mut bytes = [0u8; size_of::<MagColorEffect>()];
    if !crate::kernel32::memory::guest_io_accessible(p as usize, bytes.len(), false) {
        return None;
    }
    crate::kernel32::memory::read_guest_io_bytes(p.cast(), &mut bytes).ok()?;
    Some(bytes.as_ptr().cast::<MagColorEffect>().read_unaligned())
}

pub(crate) fn set_desktop_color(effect: MagColorEffect) {
    mag_state().lock().unwrap_or_else(|e| e.into_inner()).desktop_color = effect;
}

/// uDWM 26100 CFullScreenMagnifier::UpdateColorTransform (0xb488c)
/// multiplies the persistent matrix by the transient one for row vectors.
/// DWMCore CColorTransformLayer::Create (0xad32c) discards column five
/// only after that multiplication.
pub(crate) fn desktop_color_matrix() -> Option<[[f32; 4]; 5]> {
    let (a, b) = {
        let st = mag_state().lock().unwrap_or_else(|e| e.into_inner());
        (st.desktop_color.transform, st.fullscreen_color.transform)
    };
    let identity = MagColorEffect::default().transform;
    if a == identity && b == identity {
        return None;
    }
    Some(std::array::from_fn(|r| {
        std::array::from_fn(|c| (0..5).map(|i| a[r][i] * b[i][c]).sum())
    }))
}

pub unsafe extern "win64" fn MagSetFullscreenColorEffect(p_effect: *const MagColorEffect) -> BOOL {
    let effect = if p_effect.is_null() {
        MagColorEffect::default()
    } else {
        let Some(effect) = read_color_effect(p_effect) else {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        };
        effect
    };
    mag_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .fullscreen_color = effect;
    TRUE
}

pub unsafe extern "win64" fn MagGetFullscreenColorEffect(p_effect: *mut MagColorEffect) -> BOOL {
    let len = size_of::<MagColorEffect>();
    if !crate::kernel32::memory::guest_io_accessible(p_effect as usize, len, true) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let eff = mag_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .fullscreen_color;
    let bytes = std::slice::from_raw_parts(std::ptr::addr_of!(eff).cast::<u8>(), len);
    if crate::kernel32::memory::write_guest_io_bytes(p_effect.cast(), bytes).is_err() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn MagSetInputTransform(
    enabled: BOOL,
    p_rect_src: *const RECT,
    p_rect_dst: *const RECT,
) -> BOOL {
    if enabled != 0 && (p_rect_src.is_null() || p_rect_dst.is_null()) {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut st = mag_state().lock().unwrap_or_else(|e| e.into_inner());
    st.input_transform_enabled = enabled != 0;
    if !p_rect_src.is_null() {
        st.input_src = std::ptr::read_unaligned(p_rect_src);
    }
    if !p_rect_dst.is_null() {
        st.input_dst = std::ptr::read_unaligned(p_rect_dst);
    }
    TRUE
}

pub unsafe extern "win64" fn MagGetInputTransform(
    pf_enabled: *mut BOOL,
    p_rect_src: *mut RECT,
    p_rect_dst: *mut RECT,
) -> BOOL {
    if pf_enabled.is_null() || p_rect_src.is_null() || p_rect_dst.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let st = mag_state().lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pf_enabled, if st.input_transform_enabled { TRUE } else { FALSE });
    std::ptr::write_unaligned(p_rect_src, st.input_src);
    std::ptr::write_unaligned(p_rect_dst, st.input_dst);
    TRUE
}

pub unsafe extern "win64" fn MagShowSystemCursor(show_cursor: BOOL) -> BOOL {
    mag_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .show_system_cursor = show_cursor != 0;
    TRUE
}

pub unsafe extern "win64" fn MagSetFullscreenUseBitmapSmoothing(use_smoothing: BOOL) -> BOOL {
    mag_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .fullscreen_smoothing = use_smoothing != 0;
    TRUE
}

pub unsafe extern "win64" fn MagSetLensUseBitmapSmoothing(
    hwnd: HWND,
    use_smoothing: BOOL,
) -> BOOL {
    if hwnd.is_null() {
        return FALSE;
    }
    mag_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .windows
        .entry(hwnd as usize)
        .or_default()
        .bitmap_smoothing = use_smoothing != 0;
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magnification_init_transforms_and_color_effects() {
        unsafe {
            assert_eq!(MagInitialize(), TRUE);
            let hwnd = 0x5500usize as HWND;

            let mut mat = MagTransform::default();
            mat.v[0][0] = 2.0;
            mat.v[1][1] = 2.0;
            assert_eq!(MagSetWindowTransform(hwnd, &mat), TRUE);
            let mut got = MagTransform::default();
            assert_eq!(MagGetWindowTransform(hwnd, &mut got), TRUE);
            assert_eq!(got, mat);

            let mut eff = MagColorEffect::default();
            eff.transform[0][0] = -1.0;
            eff.transform[4][0] = 1.0;
            assert_eq!(MagSetColorEffect(hwnd, &eff), TRUE);
            let mut got_eff = MagColorEffect::default();
            assert_eq!(MagGetColorEffect(hwnd, &mut got_eff), TRUE);
            assert_eq!(got_eff, eff);

            let src = RECT::new(10, 20, 210, 120);
            assert_eq!(MagSetWindowSource(hwnd, &src), TRUE);
            let mut got_src = RECT::default();
            assert_eq!(MagGetWindowSource(hwnd, &mut got_src), TRUE);
            assert_eq!(got_src, src);

            // Fullscreen transform via bridged float function
            assert_eq!(mag_set_fullscreen_transform_impl(0.5, 0, 0), FALSE);
            assert_eq!(mag_set_fullscreen_transform_impl(2.5, 30, 40), TRUE);
            let (mut lvl, mut xo, mut yo) = (0.0f32, 0i32, 0i32);
            assert_eq!(MagGetFullscreenTransform(&mut lvl, &mut xo, &mut yo), TRUE);
            assert_eq!((lvl, xo, yo), (2.5, 30, 40));

            assert_eq!(MagUninitialize(), TRUE);
        }
    }

    #[test]
    fn exports_present_in_magnification_table() {
        assert!(crate::lookup("magnification.dll", "MagInitialize").is_some());
        assert!(crate::lookup("magnification.dll", "MagUninitialize").is_some());
        assert!(crate::lookup("magnification.dll", "MagSetWindowTransform").is_some());
        assert!(crate::lookup("magnification.dll", "MagSetColorEffect").is_some());
        assert!(crate::lookup("magnification.dll", "MagSetFullscreenTransform").is_some());
    }
}
