//! DWM queries over the guest desktop, window table, and display clock.
//!
//! Adapted from Wine 12.0-rc2, dlls/dwmapi/dwmapi_main.c, dlls/dwmapi/tests/dwmapi.c,
//! include/dwmapi.h and the caption hit tests in dlls/win32u/defwnd.c.
//! Copyright 2007 Andras Kovacs, 2020 Zhiyi Zhang for CodeWeavers,
//! 1993, 1996 Alexandre Julliard, 1995 Alex Korobka, and 2022 Jacek Caban
//! for CodeWeavers. SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::time::{interrupt_time_100ns, QPC_FREQUENCY};
use crate::misc::wtsapi32 as wts;
use crate::types::*;
use crate::user32::{misc, monitor, window, wm, ws, LPARAM, LRESULT, RECT, WPARAM};
use crate::{advapi32 as reg, strings::to_wide_z};
use std::collections::HashMap;
use std::ptr::null_mut;
use std::sync::{Arc, LazyLock, Mutex, Weak};

mod contact;
pub(super) mod dwm132;
pub use dwm132::DwmTetherTextContact;
// @exports DwmTetherTextContact
mod extra;
pub(super) mod flick422;
pub use flick422::DwmpRenderFlick;
// @exports DwmpRenderFlick
mod frame;
pub(crate) use frame::{get_accent, set_accent};
mod iconic;
mod mode73;
mod presentation;
mod record;
mod retail;
pub use retail::{DwmpAllocateSecurityDescriptor, DwmpDxgiIsThreadDesktopComposited, DwmpFreeSecurityDescriptor};
// @exports DwmpAllocateSecurityDescriptor DwmpDxgiIsThreadDesktopComposited DwmpFreeSecurityDescriptor
pub(super) mod thumbnail;

pub use contact::DwmShowContact;
// @exports DwmShowContact
pub use extra::{DwmpDxGetWindowSharedSurface, DwmpDxUpdateWindowSharedSurface};
// @exports DwmpDxGetWindowSharedSurface DwmpDxUpdateWindowSharedSurface
pub use frame::{DwmEnableBlurBehindWindow, DwmExtendFrameIntoClientArea};
// @exports DwmEnableBlurBehindWindow DwmExtendFrameIntoClientArea
pub use iconic::{DwmInvalidateIconicBitmaps, DwmSetIconicLivePreviewBitmap, DwmSetIconicThumbnail};
pub use presentation::{
    DwmAttachMilContent, DwmDetachMilContent, DwmEnableMMCSS, DwmGetGraphicsStreamClient,
    DwmGetGraphicsStreamTransformHint, DwmModifyPreviousDxFrameDuration, DwmSetDxFrameDuration,
    DwmSetPresentParameters,
};
// @exports DwmAttachMilContent DwmDetachMilContent DwmEnableMMCSS DwmGetGraphicsStreamClient
// @exports DwmGetGraphicsStreamTransformHint DwmModifyPreviousDxFrameDuration DwmSetDxFrameDuration
// @exports DwmSetPresentParameters
pub use thumbnail::{
    DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmUnregisterThumbnail,
    DwmUpdateThumbnailProperties,
};
// @exports DwmInvalidateIconicBitmaps DwmSetIconicLivePreviewBitmap DwmSetIconicThumbnail
// @exports DwmQueryThumbnailSourceSize DwmRegisterThumbnail DwmUnregisterThumbnail DwmUpdateThumbnailProperties

pub(crate) fn forget_window(hwnd: usize) {
    HWND_ATTRS.lock().unwrap_or_else(|e| e.into_inner()).remove(&hwnd);
    contact::forget_window(hwnd);
    dwm132::forget_window(hwnd);
    extra::forget_window(hwnd);
    frame::forget_window(hwnd);
    thumbnail::forget_window(hwnd);
    crate::misc::win32u::shared296::forget_window(hwnd);
    iconic::forget_window(hwnd);
}

/// Called by USER32 after drawing the guest window tree. Never write
/// overlays into an application's backing DC. The dynamic guard also
/// covers a nested PrintWindow issued while acquiring a source frame.
pub(crate) unsafe fn compose_client(w: &window::Window, dest: usize) -> bool {
    thread_local! {
        static DRAWING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if !composition_enabled() || DRAWING.replace(true) {
        return true;
    }
    let saved = crate::teb::last_error();
    let _scheduling = presentation::Override::enter();
    let ok = frame::compose(w, dest) && thumbnail::compose(w, dest)
        && iconic::compose(w, dest) && contact::compose(w, dest)
        && dwm132::compose(w, dest)
        && crate::misc::win32u::visual297::compose_window(w, dest);
    DRAWING.set(false);
    if ok {
        crate::teb::set_last_error(saved);
    }
    ok
}

#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "#107", ptr: crate::Ptr(dwm132::DwmpGetGlobalState as *const ()) },
    crate::Export { name: "#138", ptr: crate::Ptr(dwm132::DwmpBeginTransitionRequest as *const ()) },
    crate::Export { name: "#139", ptr: crate::Ptr(dwm132::DwmpSetTransition as *const ()) },
    crate::Export { name: "#140", ptr: crate::Ptr(dwm132::DwmpEndTransitionRequest as *const ()) },
    crate::Export { name: "#141", ptr: crate::Ptr(dwm132::DwmpSetTransitionEx as *const ()) },
    crate::Export { name: "#142", ptr: crate::Ptr(dwm132::DwmpUpdateDesktopThumbnail as *const ()) },
    crate::Export { name: "#145", ptr: crate::Ptr(dwm132::DwmpBeginTransitionRequestWithGuid as *const ()) },
    crate::Export { name: "#148", ptr: crate::Ptr(dwm132::DwmpBeginTransitionRequestWithClock as *const ()) },
    crate::Export { name: "#150", ptr: crate::Ptr(dwm132::DwmpCreateAnimationClock as *const ()) },
    crate::Export { name: "#151", ptr: crate::Ptr(dwm132::DwmpBeginAnimationClock as *const ()) },
    crate::Export { name: "#152", ptr: crate::Ptr(dwm132::DwmpEndAnimationClock as *const ()) },
    crate::Export { name: "#153", ptr: crate::Ptr(dwm132::DwmpGetAnimationClockTime as *const ()) },
    crate::Export { name: "#154", ptr: crate::Ptr(dwm132::DwmpSetAnimationClockTime as *const ()) },
    crate::Export { name: "#155", ptr: crate::Ptr(dwm132::DwmpGetAnimationClockToken as *const ()) },
    crate::Export { name: "#159", ptr: crate::Ptr(frame::DwmpUpdateAccentBlurRect as *const ()) },
    crate::Export { name: "#106", ptr: crate::Ptr(retail::DwmpIsCompositionCapable as *const ()) },
    crate::Export { name: "#124", ptr: crate::Ptr(retail::DwmpRegisterThumbnail as *const ()) },
    crate::Export { name: "#132", ptr: crate::Ptr(retail::DwmpGetCompositionTimingInfoEx as *const ()) },
    crate::Export { name: "#113", ptr: crate::Ptr(iconic::DwmpActivateLivePreview as *const ()) },
    crate::Export { name: "#114", ptr: crate::Ptr(thumbnail::DwmpQueryThumbnailType as *const ()) },
    crate::Export { name: "#127", ptr: crate::Ptr(DwmpGetColorizationParameters as *const ()) },
    crate::Export { name: "#131", ptr: crate::Ptr(DwmpSetColorizationParameters as *const ()) },
    crate::Export { name: "#146", ptr: crate::Ptr(DwmInvalidateIconicBitmaps as *const ()) },
    crate::Export { name: "#147", ptr: crate::Ptr(thumbnail::DwmpCreateSharedThumbnailVisual as *const ()) },
    crate::Export { name: "#160", ptr: crate::Ptr(mode73::DwmpSetIconicThumbnail as *const ()) },
    crate::Export { name: "#162", ptr: crate::Ptr(thumbnail::DwmpQueryWindowThumbnailSourceSize as *const ()) },
    crate::Export { name: "#163", ptr: crate::Ptr(thumbnail::DwmpCreateSharedVirtualDesktopVisual as *const ()) },
    crate::Export { name: "#164", ptr: crate::Ptr(thumbnail::DwmpUpdateSharedVirtualDesktopVisual as *const ()) },
];
pub static ORDINALS: &[(u16, &str)] = &[
    (100, "DwmpDxGetWindowSharedSurface"),
    (101, "DwmpDxUpdateWindowSharedSurface"),
    (102, "DwmEnableComposition"),
    (106, "#106"),
    (107, "#107"),
    (113, "#113"),
    (114, "#114"),
    (124, "#124"),
    (127, "#127"),
    (128, "DwmpDxgiIsThreadDesktopComposited"),
    (131, "#131"),
    (132, "#132"),
    (135, "DwmpRenderFlick"),
    (136, "DwmpAllocateSecurityDescriptor"),
    (137, "DwmpFreeSecurityDescriptor"),
    (138, "#138"),
    (139, "#139"),
    (140, "#140"),
    (141, "#141"),
    (142, "#142"),
    (145, "#145"),
    (146, "#146"),
    (147, "#147"),
    (148, "#148"),
    (150, "#150"),
    (151, "#151"),
    (152, "#152"),
    (153, "#153"),
    (154, "#154"),
    (155, "#155"),
    (159, "#159"),
    (156, "DwmTetherTextContact"),
    (160, "#160"),
    (162, "#162"),
    (163, "#163"),
    (164, "#164"),
];

const E_HANDLE: HRESULT = 0x8007_0006u32 as HRESULT;
const MILERR_MISMATCHED_SIZE: HRESULT = 0x8898_0090u32 as HRESULT;
const DWM_E_COMPOSITIONDISABLED: HRESULT = 0x8026_3001u32 as HRESULT;
const ERROR_INSUFFICIENT_BUFFER_HR: HRESULT = 0x8007_007Au32 as HRESULT;

const DWMWA_NCRENDERING_ENABLED: u32 = 1;
const DWMWA_NCRENDERING_POLICY: u32 = 2;
const DWMWA_TRANSITIONS_FORCEDISABLED: u32 = 3;
const DWMWA_ALLOW_NCPAINT: u32 = 4;
const DWMWA_CAPTION_BUTTON_BOUNDS: u32 = 5;
const DWMWA_NONCLIENT_RTL_LAYOUT: u32 = 6;
const DWMWA_FORCE_ICONIC_REPRESENTATION: u32 = 7;
const DWMWA_FLIP3D_POLICY: u32 = 8;
const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
const DWMWA_HAS_ICONIC_BITMAP: u32 = 10;
const DWMWA_DISALLOW_PEEK: u32 = 11;
const DWMWA_EXCLUDED_FROM_PEEK: u32 = 12;
const DWMWA_CLOAK: u32 = 13;
const DWMWA_CLOAKED: u32 = 14;
const DWMWA_FREEZE_REPRESENTATION: u32 = 15;
const DWMWA_PASSIVE_UPDATE_MODE: u32 = 16;
const DWMWA_USE_HOSTBACKDROPBRUSH: u32 = 17;
const DWMWA_USE_IMMERSIVE_DARK_MODE_BEFORE_20H1: u32 = 19;
const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWA_CAPTION_COLOR: u32 = 35;
const DWMWA_TEXT_COLOR: u32 = 36;
const DWMWA_VISIBLE_FRAME_BORDER_THICKNESS: u32 = 37;
const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;

const DWMNCRP_DISABLED: u32 = 1;
const DWM_CLOAKED_APP: u32 = 1;
const DWMWA_COLOR_DEFAULT: u32 = 0xFFFF_FFFF;

const WS_EX_LAYOUTRTL: u32 = 0x0040_0000;
const SM_CXSIZE: i32 = 30;
const COLOR_ACTIVECAPTION: i32 = 2;
const REG_DWORD: u32 = 4;
const HTMINBUTTON: LRESULT = 8;
const HTMAXBUTTON: LRESULT = 9;
const HTCLOSE: LRESULT = 20;
const HTHELP: LRESULT = 21;

// Keep only guest-side settings. A weak reference prevents a recycled HWND
// from inheriting an unrelated window's attributes or extending its lifetime.
struct Attributes {
    owner: Weak<window::Window>,
    values: HashMap<u32, u32>,
    // WCA_USEDARKMODECOLORS supplies an explicit palette choice. An
    // immersive dark mode DWM attribute instead follows app preferences.
    explicit_dark: bool,
}

static HWND_ATTRS: LazyLock<Mutex<HashMap<usize, Attributes>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn live_window(hwnd: HWND) -> Option<Arc<window::Window>> {
    if !composition_enabled() {
        return None;
    }
    let win = window::get(hwnd as usize)?;
    let valid = {
        let data = win.data();
        !data.message_only && !data.destroying
    };
    valid.then_some(win)
}

fn setting(win: &window::Window, attr: u32) -> Option<u32> {
    let attrs = HWND_ATTRS.lock().unwrap_or_else(|e| e.into_inner());
    let values = attrs.get(&win.hwnd)?;
    if !std::ptr::eq(values.owner.as_ptr(), win) {
        return None;
    }
    values.values.get(&attr).copied()
}

/// Read the stored scalar attributes for a single window identity under
/// one lock. A concurrent setter cannot split a composition info snapshot.
pub(crate) fn composition_settings<const N: usize>(
    win: &window::Window,
    keys: [u32; N],
) -> [u32; N] {
    let rtl = (win.data().exstyle & WS_EX_LAYOUTRTL != 0) as u32;
    let attrs = HWND_ATTRS.lock().unwrap_or_else(|e| e.into_inner());
    let owner = attrs.get(&win.hwnd).filter(|a| std::ptr::eq(a.owner.as_ptr(), win));
    keys.map(|key| {
        owner.and_then(|a| a.values.get(&key)).copied()
            .unwrap_or(if key == DWMWA_NONCLIENT_RTL_LAYOUT { rtl } else { 0 })
    })
}

pub(crate) fn composition_enabled() -> bool {
    // Wine queries RtlGetVersion. These are the same guest version fields.
    (crate::teb::OS_MAJOR, crate::teb::OS_MINOR) >= (6, 3)
}

fn nc_rendering(win: &window::Window) -> bool {
    composition_enabled() && setting(win, DWMWA_NCRENDERING_POLICY) != Some(DWMNCRP_DISABLED)
}

/// Hit testing only needs the layout override. Avoid querying the app
/// color preference during pointer motion.
pub(crate) fn caption_rtl(hwnd: usize, exstyle: u32) -> bool {
    window::get(hwnd)
        .and_then(|w| setting(&w, DWMWA_NONCLIENT_RTL_LAYOUT))
        .map_or(exstyle & WS_EX_LAYOUTRTL != 0, |v| v != 0)
}

/// The frame layout can differ from the client layout. Snapshot the
/// requested colors before consulting the guest theme or drawing with GDI.
pub(crate) fn caption_style(hwnd: HWND) -> (bool, Option<u32>, Option<u32>) {
    let Some(win) = live_window(hwnd) else { return (false, None, None) };
    let default_rtl = win.data().exstyle & WS_EX_LAYOUTRTL != 0;
    let (rtl, background, text, dark, explicit) = {
        let attrs = HWND_ATTRS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = attrs.get(&win.hwnd).filter(|a| a.owner.as_ptr() == Arc::as_ptr(&win))
        else {
            return (default_rtl, None, None);
        };
        let value = |attr| entry.values.get(&attr).copied();
        let rtl = value(DWMWA_NONCLIENT_RTL_LAYOUT).map_or(default_rtl, |v| v != 0);
        if value(DWMWA_NCRENDERING_POLICY) == Some(DWMNCRP_DISABLED) {
            return (rtl, None, None);
        }
        let color = |attr| value(attr).filter(|c| *c <= 0x00ff_ffff);
        (
            rtl,
            color(DWMWA_CAPTION_COLOR),
            color(DWMWA_TEXT_COLOR),
            value(DWMWA_USE_IMMERSIVE_DARK_MODE).is_some_and(|v| v != 0),
            entry.explicit_dark,
        )
    };
    if dark && (explicit || crate::misc::uxtheme::apps_use_dark_mode()) {
        // The virtual dark frame uses a solid charcoal title with light
        // text. Individual DWMWA color overrides still take precedence.
        (rtl, background.or(Some(0x202020)), text.or(Some(0xffffff)))
    } else {
        (rtl, background, text)
    }
}

pub(crate) fn set_caption_attribute(hwnd: HWND, selector: u32, value: u32) -> HRESULT {
    let Some(win) = live_window(hwnd) else { return E_HANDLE };
    let attr = match selector {
        2 => DWMWA_NCRENDERING_POLICY,
        6 => DWMWA_NONCLIENT_RTL_LAYOUT,
        26 => DWMWA_USE_IMMERSIVE_DARK_MODE,
        _ => return E_INVALIDARG,
    };
    set_attribute(&win, attr, value, selector == 26)
}

fn is_readonly_attr(attr: u32) -> bool {
    matches!(
        attr,
        DWMWA_NCRENDERING_ENABLED
            | DWMWA_CAPTION_BUTTON_BOUNDS
            | DWMWA_EXTENDED_FRAME_BOUNDS
            | DWMWA_CLOAKED
            | DWMWA_VISIBLE_FRAME_BORDER_THICKNESS
    )
}

fn is_known_attr(attr: u32) -> bool {
    matches!(
        attr,
        DWMWA_NCRENDERING_ENABLED
            | DWMWA_NCRENDERING_POLICY
            | DWMWA_TRANSITIONS_FORCEDISABLED
            | DWMWA_ALLOW_NCPAINT
            | DWMWA_CAPTION_BUTTON_BOUNDS
            | DWMWA_NONCLIENT_RTL_LAYOUT
            | DWMWA_FORCE_ICONIC_REPRESENTATION
            | DWMWA_FLIP3D_POLICY
            | DWMWA_EXTENDED_FRAME_BOUNDS
            | DWMWA_HAS_ICONIC_BITMAP
            | DWMWA_DISALLOW_PEEK
            | DWMWA_EXCLUDED_FROM_PEEK
            | DWMWA_CLOAK
            | DWMWA_CLOAKED
            | DWMWA_FREEZE_REPRESENTATION
            | DWMWA_PASSIVE_UPDATE_MODE
            | DWMWA_USE_HOSTBACKDROPBRUSH
            | DWMWA_USE_IMMERSIVE_DARK_MODE_BEFORE_20H1
            | DWMWA_USE_IMMERSIVE_DARK_MODE
            | DWMWA_WINDOW_CORNER_PREFERENCE
            | DWMWA_BORDER_COLOR
            | DWMWA_CAPTION_COLOR
            | DWMWA_TEXT_COLOR
            | DWMWA_VISIBLE_FRAME_BORDER_THICKNESS
            | DWMWA_SYSTEMBACKDROP_TYPE
    )
}

pub unsafe extern "win64" fn DwmSetWindowAttribute(
    hwnd: HWND,
    attr: u32,
    pv: *const u8,
    cb: u32,
) -> HRESULT {
    let Some(win) = live_window(hwnd) else {
        return E_HANDLE;
    };
    // All writable attributes supported here are DWORDs, BOOLs or 32-bit enums.
    if pv.is_null() || cb != 4 || !is_known_attr(attr) || is_readonly_attr(attr) {
        return E_INVALIDARG;
    }
    if !crate::user32::guest::valid(pv as usize, 4, false) {
        return E_INVALIDARG;
    }
    set_attribute(&win, attr, pv.cast::<u32>().read_unaligned(), false)
}

fn set_attribute(win: &Arc<window::Window>, attr: u32, value: u32, explicit_dark: bool) -> HRESULT {
    let valid = match attr {
        DWMWA_NCRENDERING_POLICY | DWMWA_FLIP3D_POLICY => value <= 2,
        DWMWA_WINDOW_CORNER_PREFERENCE => value <= 3,
        DWMWA_SYSTEMBACKDROP_TYPE => value <= 4,
        _ => true,
    };
    if !valid {
        return E_INVALIDARG;
    }
    let mut attrs = HWND_ATTRS.lock().unwrap_or_else(|e| e.into_inner());
    attrs.retain(|_, entry| entry.owner.strong_count() != 0);
    let entry = attrs.entry(win.hwnd).or_insert_with(|| Attributes {
        owner: Arc::downgrade(win),
        values: HashMap::new(),
        explicit_dark: false,
    });
    if entry.owner.as_ptr() != Arc::as_ptr(win) {
        entry.owner = Arc::downgrade(win);
        entry.values.clear();
        entry.explicit_dark = false;
    }
    if matches!(attr, DWMWA_USE_IMMERSIVE_DARK_MODE_BEFORE_20H1 | DWMWA_USE_IMMERSIVE_DARK_MODE) {
        entry.values.insert(DWMWA_USE_IMMERSIVE_DARK_MODE, value);
        entry.values.insert(DWMWA_USE_IMMERSIVE_DARK_MODE_BEFORE_20H1, value);
        entry.explicit_dark = explicit_dark;
    }
    let previous = entry.values.insert(attr, value).unwrap_or(0);
    drop(attrs);
    if attr == DWMWA_CLOAK && (previous != 0) != (value != 0) {
        unsafe { crate::user32::named_more::notify_cloaked_state_changed(win.hwnd, value != 0); }
    }
    if matches!(attr, DWMWA_FORCE_ICONIC_REPRESENTATION | DWMWA_HAS_ICONIC_BITMAP) {
        if value == 0 {
            iconic::forget_window(win.hwnd);
        } else {
            thumbnail::refresh_iconic(win);
        }
    }
    if matches!(
        attr,
        DWMWA_NCRENDERING_POLICY | DWMWA_NONCLIENT_RTL_LAYOUT
            | DWMWA_USE_IMMERSIVE_DARK_MODE_BEFORE_20H1 | DWMWA_USE_IMMERSIVE_DARK_MODE
            | DWMWA_CAPTION_COLOR | DWMWA_TEXT_COLOR
    ) {
        window::invalidate_frame(win.hwnd);
    }
    S_OK
}

pub(crate) fn cloaked(win: &window::Window) -> u32 {
    const DWM_CLOAKED_INHERITED: u32 = 4;
    if setting(win, DWMWA_CLOAK).is_some_and(|v| v != 0) {
        return DWM_CLOAKED_APP;
    }
    let ancestor = |w: &window::Window| {
        let data = w.data();
        if data.style & ws::CHILD != 0 {
            data.parent
        } else {
            data.owner
        }
    };
    let mut parent = ancestor(win);
    for _ in 0..64 {
        if parent == 0 || parent == win.hwnd {
            break;
        }
        let Some(next) = window::get(parent) else {
            break;
        };
        if setting(&next, DWMWA_CLOAK).is_some_and(|v| v != 0) {
            return DWM_CLOAKED_INHERITED;
        }
        parent = ancestor(&next);
    }
    0
}

struct CaptionButtons {
    frame: RECT,
    bounds: RECT,
    rtl: bool,
    close_width: i32,
    box_width: i32,
    help: bool,
}

impl CaptionButtons {
    fn for_window(win: &window::Window) -> Option<Self> {
        let (frame, style, exstyle) = {
            let data = win.data();
            if !data.visible || data.minimized || data.style & ws::CHILD != 0 {
                return None;
            }
            (data.rect, data.style, data.exstyle)
        };
        if style & ws::CAPTION != ws::CAPTION
            || style & ws::SYSMENU == 0
            || !nc_rendering(win)
            || cloaked(win) != 0
        {
            return None;
        }
        let width = frame.right.checked_sub(frame.left)?;
        let height = frame.bottom.checked_sub(frame.top)?;
        if width <= 0 || height <= 0 {
            return None;
        }
        let scale = crate::macos::display::scale_for_rect(&frame);
        let (left, top, right, _) = window::nc_insets_for_scale(style, exstyle, scale);
        let close_width = top.saturating_sub(left);
        let last = width.saturating_sub(right);
        let bottom = top.min(height);
        if close_width <= 0 || last <= left || bottom <= left {
            return None;
        }
        // A style with either box reserves the pair. Only captions with
        // neither box can show the WS_EX_CONTEXTHELP button instead.
        let tool = exstyle & ws::EX_TOOLWINDOW != 0;
        let pair = !tool && style & (ws::MINIMIZEBOX | ws::MAXIMIZEBOX) != 0;
        let help = !tool && !pair && exstyle & 0x400 != 0;
        let box_width = if pair || help {
            let dpi = monitor::dpi_for_window(win.hwnd);
            unsafe { misc::GetSystemMetricsForDpi(SM_CXSIZE, dpi) }.max(0)
        } else {
            0
        };
        let width = close_width
            .saturating_add(box_width.saturating_mul(if pair { 2 } else { 1 }))
            .min(last - left);
        let rtl = setting(win, DWMWA_NONCLIENT_RTL_LAYOUT)
            .map_or(exstyle & WS_EX_LAYOUTRTL != 0, |v| v != 0);
        let x = if rtl { left } else { last - width };
        let bounds = RECT::new(x, left, x + width, bottom);
        Some(Self {
            frame,
            bounds,
            rtl,
            close_width,
            box_width,
            help,
        })
    }

    fn hit(&self, screen_x: i32, screen_y: i32) -> Option<LRESULT> {
        let x = screen_x.checked_sub(self.frame.left)?;
        let y = screen_y.checked_sub(self.frame.top)?;
        if !self.bounds.contains(x, y) {
            return None;
        }
        let offset = if self.rtl {
            x - self.bounds.left
        } else {
            self.bounds.right - 1 - x
        };
        Some(if offset < self.close_width {
            HTCLOSE
        } else if self.help {
            HTHELP
        } else if offset - self.close_width < self.box_width {
            HTMAXBUTTON
        } else {
            HTMINBUTTON
        })
    }
}

/// Only caption-button hit tests are owned by the guest DWM. Leave the
/// result untouched when the caller should continue to DefWindowProc.
pub unsafe extern "win64" fn DwmDefWindowProc(
    hwnd: HWND,
    msg: u32,
    _wparam: WPARAM,
    lparam: LPARAM,
    result: *mut LRESULT,
) -> BOOL {
    if msg != wm::NCHITTEST || result.is_null() {
        return FALSE;
    }
    let Some(win) = live_window(hwnd) else {
        return FALSE;
    };
    if !win.data().enabled {
        return FALSE;
    }
    let Some(buttons) = CaptionButtons::for_window(&win) else {
        return FALSE;
    };
    let Some(hit) = buttons.hit(lparam as i16 as i32, (lparam >> 16) as i16 as i32) else {
        return FALSE;
    };
    if !crate::user32::guest::valid(result as usize, std::mem::size_of::<LRESULT>(), true) {
        return FALSE;
    }
    result.write_unaligned(hit);
    TRUE
}

pub unsafe extern "win64" fn DwmGetWindowAttribute(
    hwnd: HWND,
    attr: u32,
    pv: *mut u8,
    cb: u32,
) -> HRESULT {
    let Some(win) = live_window(hwnd) else {
        return E_HANDLE;
    };
    if pv.is_null() || !is_known_attr(attr) {
        return E_INVALIDARG;
    }
    if matches!(
        attr,
        DWMWA_CAPTION_BUTTON_BOUNDS | DWMWA_EXTENDED_FRAME_BOUNDS
    ) {
        if cb < std::mem::size_of::<RECT>() as u32 {
            return ERROR_INSUFFICIENT_BUFFER_HR;
        }
        if !crate::user32::guest::valid(pv as usize, std::mem::size_of::<RECT>(), true) {
            return E_INVALIDARG;
        }
        let rect = if attr == DWMWA_EXTENDED_FRAME_BOUNDS {
            // User32 stores the physical top-level rectangle, independent
            // of the calling thread's DPI awareness.
            let data = win.data();
            if data.style & ws::CHILD != 0 {
                return E_HANDLE;
            }
            data.rect
        } else {
            CaptionButtons::for_window(&win)
                .map(|b| b.bounds)
                .unwrap_or_default()
        };
        pv.cast::<RECT>().write_unaligned(rect);
        return S_OK;
    }
    if cb < 4 {
        return ERROR_INSUFFICIENT_BUFFER_HR;
    }
    if !crate::user32::guest::valid(pv as usize, 4, true) {
        return E_INVALIDARG;
    }
    let value = match attr {
        DWMWA_NCRENDERING_ENABLED => nc_rendering(&win) as u32,
        DWMWA_CLOAKED => cloaked(&win),
        DWMWA_NONCLIENT_RTL_LAYOUT => setting(&win, attr)
            .unwrap_or_else(|| (win.data().exstyle & WS_EX_LAYOUTRTL != 0) as u32),
        DWMWA_VISIBLE_FRAME_BORDER_THICKNESS => {
            let data = win.data();
            data.client.left.saturating_sub(data.rect.left).max(0) as u32
        }
        DWMWA_BORDER_COLOR | DWMWA_CAPTION_COLOR | DWMWA_TEXT_COLOR => {
            setting(&win, attr).unwrap_or(DWMWA_COLOR_DEFAULT)
        }
        _ => setting(&win, attr).unwrap_or(0),
    };
    pv.cast::<u32>().write_unaligned(value);
    S_OK
}

/// Windows 8 and later keep desktop composition enabled. The documented
/// disable action succeeds without sending WM_DWMCOMPOSITIONCHANGED.
/// https://learn.microsoft.com/windows/win32/api/dwmapi/nf-dwmapi-dwmenablecomposition
pub unsafe extern "win64" fn DwmEnableComposition(action: u32) -> HRESULT {
    const DWM_EC_DISABLECOMPOSITION: u32 = 0;
    const DWM_EC_ENABLECOMPOSITION: u32 = 1;
    match action {
        DWM_EC_DISABLECOMPOSITION | DWM_EC_ENABLECOMPOSITION => {
            if composition_enabled() {
                S_OK
            } else {
                DWM_E_COMPOSITIONDISABLED
            }
        }
        _ => E_INVALIDARG,
    }
}

pub unsafe extern "win64" fn DwmIsCompositionEnabled(enabled: *mut BOOL) -> HRESULT {
    if enabled.is_null() {
        return E_INVALIDARG;
    }
    enabled.write_unaligned(composition_enabled() as BOOL);
    S_OK
}

// Wine leaves the color and transport queries unimplemented. Use the
// runtime's own guest theme and WTS data instead of claiming host effects.
// The seven DWORDs and FALSE setter mode follow the Windows probes in
// Louis Lenders' Wine tests, wine-devel/2018-October/133877.html.
// We expose the guest's raw color and balances. The virtual desktop has
// no glass/reflection layers to blend into DwmGetColorizationColor.
type Colorization = [u32; 7];
static COLOR_OVERRIDE: Mutex<Option<Colorization>> = Mutex::new(None);

unsafe fn read_colorization(key: HANDLE) -> Colorization {
    let read = |name: &str| {
        let (mut value, mut ty, mut bytes) = (0u32, 0u32, 4u32);
        if key.is_null()
            || reg::RegQueryValueExW(
                key,
                to_wide_z(name).as_ptr(),
                null_mut(),
                &mut ty,
                (&mut value as *mut u32).cast(),
                &mut bytes,
            ) != 0
            || ty != REG_DWORD
            || bytes != 4
        {
            None
        } else {
            Some(value)
        }
    };
    let color = read("ColorizationColor").unwrap_or_else(|| {
        // GetSysColor returns COLORREF (BGR). DWM exposes AARRGGBB.
        let bgr = misc::GetSysColor(COLOR_ACTIVECAPTION);
        0xff00_0000 | ((bgr & 0xff) << 16) | (bgr & 0xff00) | ((bgr >> 16) & 0xff)
    });
    let opaque = read("ColorizationOpaqueBlend").map_or(color >> 24 == 0xff, |v| v != 0);
    [
        color,
        read("ColorizationAfterglow").unwrap_or(color),
        read("ColorizationColorBalance").unwrap_or(100).min(120),
        read("ColorizationAfterglowBalance").unwrap_or(0).min(120),
        read("ColorizationBlurBalance").unwrap_or(0).min(120),
        read("ColorizationGlassReflectionIntensity").unwrap_or(0).min(120),
        opaque as u32,
    ]
}

unsafe fn colorization() -> Colorization {
    let choice = *COLOR_OVERRIDE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(params) = choice {
        return params;
    }
    let previous = crate::teb::last_error();
    let mut key = null_mut();
    let sub = to_wide_z(r"Software\Microsoft\Windows\DWM");
    reg::RegOpenKeyExW(0x8000_0001usize as HANDLE, sub.as_ptr(), 0, 1, &mut key);
    let params = read_colorization(key);
    if !key.is_null() {
        reg::RegCloseKey(key);
    }
    crate::teb::set_last_error(previous);
    params
}

unsafe extern "win64" fn DwmpGetColorizationParameters(out: *mut Colorization) -> HRESULT {
    if !record::valid(out, true) {
        return E_INVALIDARG;
    }
    record::output(out, colorization()).map_or_else(|hr| hr, |()| S_OK)
}

unsafe extern "win64" fn DwmpSetColorizationParameters(
    params: *const Colorization,
    mode: BOOL,
) -> HRESULT {
    let Ok(mut value) = record::input(params) else { return E_INVALIDARG };
    if !composition_enabled() {
        return DWM_E_COMPOSITIONDISABLED;
    }
    if mode != FALSE {
        log::warn!("dwmapi: only the local colorization mode (0) is supported");
        return E_NOTIMPL;
    }
    for intensity in &mut value[2..6] {
        *intensity = (*intensity).min(120);
    }
    value[6] = u32::from(value[6] != 0);
    let changed = {
        let mut stored = COLOR_OVERRIDE.lock().unwrap_or_else(|e| e.into_inner());
        stored.replace(value) != Some(value)
    };
    // Keep the color change local to guest HWNDs. Do not hold the palette
    // lock across message dispatch or access the host appearance settings.
    if changed {
        let previous = crate::teb::last_error();
        for hwnd in window::top_level_windows() {
            crate::user32::message::PostMessageW(
                hwnd as HWND,
                0x0320, // WM_DWMCOLORIZATIONCOLORCHANGED
                value[0] as WPARAM,
                value[6] as LPARAM,
            );
        }
        crate::teb::set_last_error(previous);
    }
    S_OK
}

pub unsafe extern "win64" fn DwmGetColorizationColor(
    color: *mut u32,
    opaque: *mut BOOL,
) -> HRESULT {
    if !record::valid(color, true) || !record::valid(opaque, true) {
        return E_INVALIDARG;
    }
    if !composition_enabled() {
        return DWM_E_COMPOSITIONDISABLED;
    }
    let values = colorization();
    if record::output(color, values[0]).is_err()
        || record::output(opaque, values[6] as BOOL).is_err()
    {
        return E_INVALIDARG;
    }
    S_OK
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Transport {
    session: u32,
    remote: bool,
    connected: bool,
}

#[derive(Default)]
struct TransportHistory {
    observed: Option<Transport>,
    generation: u32,
}

impl TransportHistory {
    // Generations track changes visible to this guest, not display refreshes.
    fn observe(&mut self, transport: Transport) -> u32 {
        if self.observed != Some(transport) {
            self.observed = Some(transport);
            self.generation = self.generation.wrapping_add(1);
        }
        self.generation
    }
}

unsafe fn current_transport() -> Result<Transport, HRESULT> {
    let query = |class| {
        let mut buf = null_mut();
        let mut len = 0;
        if wts::WTSQuerySessionInformationW(
            wts::WTS_CURRENT_SERVER_HANDLE,
            wts::WTS_CURRENT_SESSION,
            class,
            &mut buf,
            &mut len,
        ) == FALSE
        {
            let error = crate::teb::last_error();
            return Err(if error == 0 {
                E_FAIL
            } else {
                (0x8007_0000 | (error & 0xffff)) as HRESULT
            });
        }
        if buf.is_null() {
            return Err(E_FAIL);
        }
        let value = match (class, len) {
            (wts::WTS_IS_REMOTE_SESSION, 1) => Ok(u32::from(buf.cast::<u8>().read())),
            (wts::WTS_SESSION_ID | wts::WTS_CONNECT_STATE, 4) => {
                Ok(buf.cast::<u32>().read_unaligned())
            }
            _ => Err(E_FAIL),
        };
        wts::WTSFreeMemory(buf.cast());
        value
    };
    Ok(Transport {
        session: query(wts::WTS_SESSION_ID)?,
        remote: query(wts::WTS_IS_REMOTE_SESSION)? != 0,
        connected: matches!(
            query(wts::WTS_CONNECT_STATE)?,
            wts::WTS_ACTIVE | wts::WTS_CONNECTED | wts::WTS_SHADOW
        ),
    })
}

pub unsafe extern "win64" fn DwmGetTransportAttributes(
    remote: *mut BOOL,
    connected: *mut BOOL,
    generation: *mut u32,
) -> HRESULT {
    if remote.is_null() || connected.is_null() || generation.is_null() {
        return E_INVALIDARG;
    }
    if !composition_enabled() {
        return DWM_E_COMPOSITIONDISABLED;
    }
    let transport = match current_transport() {
        Ok(current) => current,
        Err(hr) => return hr,
    };
    static HISTORY: LazyLock<Mutex<TransportHistory>> = LazyLock::new(Default::default);
    let serial = HISTORY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .observe(transport);
    remote.write_unaligned(transport.remote as BOOL);
    connected.write_unaligned(transport.connected as BOOL);
    generation.write_unaligned(serial);
    S_OK
}

fn primary_refresh() -> UNSIGNED_RATIO {
    let monitors = crate::macos::display::monitors();
    let (num, den) = monitors
        .iter()
        .find(|m| m.primary)
        .or_else(|| monitors.first())
        .map(|m| m.refresh_rational())
        .filter(|&(n, d)| d != 0 && n >= d)
        .unwrap_or((60, 1));
    UNSIGNED_RATIO {
        ui_numerator: num,
        ui_denominator: den,
    }
}

impl UNSIGNED_RATIO {
    fn period(self) -> u64 {
        ((QPC_FREQUENCY as u64 * u64::from(self.ui_denominator)) / u64::from(self.ui_numerator))
            .max(1)
    }
}

/// Refresh phase and period in 100 ns ticks, shared by the Win32u wait
/// and DwmGetCompositionTimingInfo. Neither observes GPU presentation.
fn clock_sample() -> (UNSIGNED_RATIO, u64, u64) {
    let rate = primary_refresh();
    let period = rate.period();
    let now = interrupt_time_100ns();
    (rate, now - now % period, period)
}

pub(crate) fn composition_clock() -> Option<(u64, u64)> {
    composition_enabled().then(|| {
        let (_, last, period) = clock_sample();
        (last, period)
    })
}

pub(crate) fn enter_mmcss_override() -> Option<presentation::Override> {
    presentation::Override::enter()
}

fn ticks_until_vblank(now: u64, period: u64) -> u64 {
    (period - now % period) % period
}

/// A non-alertable wait to the next QPC refresh boundary, as in Wine.
/// This is a pacing wait and does not assert GPU completion.
pub unsafe extern "win64" fn DwmFlush() -> HRESULT {
    let _scheduling = presentation::Override::enter();
    let period = primary_refresh().period();
    let ticks = ticks_until_vblank(interrupt_time_100ns(), period);
    std::thread::sleep(std::time::Duration::from_nanos(ticks.saturating_mul(100)));
    S_OK
}

/// `UNSIGNED_RATIO` + `DWM_TIMING_INFO` (`dwmapi.h` uses `<pshpack1.h>` -> 292 bytes).
#[repr(C, packed(1))]
#[derive(Clone, Copy, Default)]
struct UNSIGNED_RATIO {
    ui_numerator: u32,
    ui_denominator: u32,
}

#[repr(C, packed(1))]
#[derive(Clone, Copy, Default)]
struct DWM_TIMING_INFO {
    cb_size: u32,
    rate_refresh: UNSIGNED_RATIO,
    qpc_refresh_period: u64,
    rate_compose: UNSIGNED_RATIO,
    qpc_vblank: u64,
    c_refresh: u64,
    c_dx_refresh: u32,
    qpc_compose: u64,
    c_frame: u64,
    c_dx_present: u32,
    c_refresh_frame: u64,
    c_frame_submitted: u64,
    c_dx_present_submitted: u32,
    c_frame_confirmed: u64,
    c_dx_present_confirmed: u32,
    c_refresh_confirmed: u64,
    c_dx_refresh_confirmed: u32,
    c_frames_late: u64,
    c_frames_outstanding: u32,
    c_frame_displayed: u64,
    qpc_frame_displayed: u64,
    c_refresh_frame_displayed: u64,
    c_frame_complete: u64,
    qpc_frame_complete: u64,
    c_frame_pending: u64,
    qpc_frame_pending: u64,
    c_frames_displayed: u64,
    c_frames_complete: u64,
    c_frames_pending: u64,
    c_frames_available: u64,
    c_frames_dropped: u64,
    c_frames_missed: u64,
    c_refresh_next_displayed: u64,
    c_refresh_next_presented: u64,
    c_refreshes_displayed: u64,
    c_refreshes_presented: u64,
    c_refresh_started: u64,
    c_pixels_received: u64,
    c_pixels_drawn: u64,
    c_buffers_empty: u64,
}
const _: () = assert!(std::mem::size_of::<DWM_TIMING_INFO>() == 292);

pub unsafe extern "win64" fn DwmGetCompositionTimingInfo(
    _hwnd: HWND,
    timing_info: *mut u8,
) -> HRESULT {
    if timing_info.is_null() {
        return E_INVALIDARG;
    }
    let size = std::mem::size_of::<DWM_TIMING_INFO>() as u32;
    if timing_info.cast::<u32>().read_unaligned() != size {
        return MILERR_MISMATCHED_SIZE;
    }
    let (rate, last, period) = clock_sample();
    // The desktop clock provides rate and phase. Refresh ticks cannot
    // establish that any frames were submitted, displayed, or dropped.
    let info = DWM_TIMING_INFO {
        cb_size: size,
        rate_refresh: rate,
        rate_compose: rate,
        qpc_refresh_period: period,
        qpc_vblank: last,
        ..DWM_TIMING_INFO::default()
    };
    timing_info.cast::<DWM_TIMING_INFO>().write_unaligned(info);
    S_OK
}

pub(crate) fn mmcss_enabled() -> bool {
    presentation::SCHEDULE.load(std::sync::atomic::Ordering::Acquire)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestWindow(HWND);

    impl TestWindow {
        fn new() -> Self {
            let hwnd = window::create_virtual_dialog_hwnd(
                "DwmApiGuestTests",
                "",
                0,
                crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as HWND;
            assert!(!hwnd.is_null());
            Self(hwnd)
        }

        fn set(&self, attr: u32, value: u32) -> HRESULT {
            unsafe {
                let mut bytes = [0u64; 1];
                let p = bytes.as_mut_ptr().cast::<u8>().add(1);
                p.cast::<u32>().write_unaligned(value);
                DwmSetWindowAttribute(self.0, attr, p, 4)
            }
        }

        fn get(&self, attr: u32) -> u32 {
            unsafe {
                let mut bytes = [u64::MAX];
                let p = bytes.as_mut_ptr().cast::<u8>().add(1);
                assert_eq!(DwmGetWindowAttribute(self.0, attr, p, 4), S_OK);
                assert_eq!((p.sub(1).read(), p.add(4).read()), (0xff, 0xff));
                p.cast::<u32>().read_unaligned()
            }
        }

        fn rect(&self, attr: u32) -> RECT {
            unsafe {
                let mut bytes = [u64::MAX; 3];
                let p = bytes.as_mut_ptr().cast::<u8>().add(1);
                assert_eq!(DwmGetWindowAttribute(self.0, attr, p, 16), S_OK);
                assert_eq!((p.sub(1).read(), p.add(16).read()), (0xff, 0xff));
                p.cast::<RECT>().read_unaligned()
            }
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            unsafe {
                window::DestroyWindow(self.0);
            }
        }
    }

    #[test]
    fn dwm_attributes_roundtrip_and_isolation() {
        let a = TestWindow::new();
        let b = TestWindow::new();
        assert_eq!(a.get(DWMWA_NCRENDERING_ENABLED), 1);
        for (attr, value, default) in [
            (DWMWA_USE_IMMERSIVE_DARK_MODE, 1, 0),
            (DWMWA_WINDOW_CORNER_PREFERENCE, 2, 0),
            (DWMWA_BORDER_COLOR, 0x0022_4466, DWMWA_COLOR_DEFAULT),
            (DWMWA_CLOAK, 1, 0),
        ] {
            assert_eq!(a.get(attr), default);
            assert_eq!(a.set(attr, value), S_OK);
            assert_eq!(a.get(attr), value);
            assert_eq!(b.get(attr), default);
        }
        assert_eq!(a.get(DWMWA_CLOAKED), DWM_CLOAKED_APP);
        assert_eq!(a.set(DWMWA_NCRENDERING_ENABLED, 0), E_INVALIDARG);
        assert_eq!(a.set(DWMWA_NCRENDERING_POLICY, DWMNCRP_DISABLED), S_OK);
        assert_eq!(a.get(DWMWA_NCRENDERING_ENABLED), 0);
        assert_eq!(a.set(DWMWA_NCRENDERING_POLICY, 3), E_INVALIDARG);
        assert_eq!(a.set(0xfeed, 0), E_INVALIDARG);
        assert_eq!(a.get(DWMWA_NCRENDERING_POLICY), DWMNCRP_DISABLED);
        unsafe {
            let mut bytes = [0x5au8; 8];
            let p = bytes.as_mut_ptr();
            for size in [0, 1, 3, 5, u32::MAX] {
                assert_eq!(
                    DwmSetWindowAttribute(a.0, DWMWA_CLOAK, p, size),
                    E_INVALIDARG
                );
            }
            assert_eq!(
                DwmGetWindowAttribute(a.0, DWMWA_CLOAKED, p, 3),
                ERROR_INSUFFICIENT_BUFFER_HR
            );
            assert_eq!(DwmGetWindowAttribute(a.0, 0xfeed, p, 4), E_INVALIDARG);
            let stale = a.0;
            drop(a);
            assert_eq!(DwmGetWindowAttribute(stale, DWMWA_CLOAKED, p, 4), E_HANDLE);
            assert_eq!(DwmSetWindowAttribute(stale, DWMWA_CLOAK, p, 4), E_HANDLE);
            assert_eq!(bytes, [0x5a; 8]);
        }
    }

    #[test]
    fn extended_frame_bounds_are_physical_and_reject_children_or_short_outputs() {
        let parent = TestWindow::new();
        let child = TestWindow::new();
        let physical = RECT::new(-510, -25, 30, 300);
        {
            let win = window::get(parent.0 as usize).unwrap();
            let mut data = win.data();
            data.rect = physical;
            data.client = RECT::new(-508, 5, 28, 298);
        }
        {
            let win = window::get(child.0 as usize).unwrap();
            let mut data = win.data();
            data.style = ws::CHILD;
            data.parent = parent.0 as usize;
        }
        assert_eq!(parent.rect(DWMWA_EXTENDED_FRAME_BOUNDS), physical);
        assert_eq!(parent.get(DWMWA_VISIBLE_FRAME_BORDER_THICKNESS), 2);
        assert_eq!(parent.set(DWMWA_CLOAK, 1), S_OK);
        assert_eq!(child.get(DWMWA_CLOAKED), 4);
        assert_eq!(parent.set(DWMWA_CLOAK, 0), S_OK);
        assert_eq!(child.get(DWMWA_CLOAKED), 0);
        unsafe {
            let mut bytes = [0x5au8; 16];
            let p = bytes.as_mut_ptr();
            let attr = DWMWA_EXTENDED_FRAME_BOUNDS;
            assert_eq!(DwmGetWindowAttribute(null_mut(), attr, p, 16), E_HANDLE);
            assert_eq!(
                DwmGetWindowAttribute(parent.0, attr, p, 15),
                ERROR_INSUFFICIENT_BUFFER_HR
            );
            assert_eq!(
                DwmGetWindowAttribute(parent.0, attr, null_mut(), 0),
                E_INVALIDARG
            );
            assert_eq!(DwmGetWindowAttribute(child.0, attr, p, 16), E_HANDLE);
            assert_eq!(bytes, [0x5a; 16]);
        }
    }

    #[test]
    fn caption_hit_testing_uses_signed_screen_points_rtl_and_visibility() {
        let test = TestWindow::new();
        let win = window::get(test.0 as usize).unwrap();
        let frame = RECT::new(-700, -130, 200, 300);
        {
            let mut data = win.data();
            data.style = ws::CAPTION | ws::SYSMENU | ws::MAXIMIZEBOX;
            data.rect = frame;
            data.visible = false;
        }
        assert_eq!(test.rect(DWMWA_CAPTION_BUTTON_BOUNDS), RECT::default());
        win.data().visible = true;
        let bounds = test.rect(DWMWA_CAPTION_BUTTON_BOUNDS);
        if crate::macos::single_surface_mode() {
            assert_eq!(bounds, RECT::default());
            return;
        }
        assert_eq!(bounds.right, frame.width());
        assert!(bounds.width() > 0 && bounds.height() > 0);
        let hit = |x: i32, y: i32, msg: u32| unsafe {
            let param = ((frame.left + x) as u16 as u32) | (((frame.top + y) as u16 as u32) << 16);
            let mut out = [u64::MAX; 2];
            let p = out.as_mut_ptr().cast::<u8>().add(1).cast::<isize>();
            let handled = DwmDefWindowProc(test.0, msg, 0, param as LPARAM, p);
            (handled, p.read_unaligned())
        };
        let y = bounds.top + 1;
        let box_width =
            unsafe { misc::GetSystemMetricsForDpi(SM_CXSIZE, monitor::dpi_for_window(win.hwnd)) };
        assert_eq!(hit(bounds.right - 1, y, wm::NCHITTEST), (TRUE, HTCLOSE));
        assert_eq!(hit(bounds.left, y, wm::NCHITTEST), (TRUE, HTMINBUTTON));
        assert_eq!(
            hit(bounds.left + box_width, y, wm::NCHITTEST),
            (TRUE, HTMAXBUTTON)
        );
        assert_eq!(hit(bounds.right - 1, y, wm::PAINT), (FALSE, -1));
        assert_eq!(hit(bounds.left - 1, y, wm::NCHITTEST), (FALSE, -1));
        win.data().exstyle |= WS_EX_LAYOUTRTL;
        assert_eq!(test.get(DWMWA_NONCLIENT_RTL_LAYOUT), 1);
        assert_eq!(hit(0, y, wm::NCHITTEST), (TRUE, HTCLOSE));
        assert_eq!(test.set(DWMWA_NONCLIENT_RTL_LAYOUT, 0), S_OK);
        assert_eq!(hit(0, y, wm::NCHITTEST), (FALSE, -1));
        assert_eq!(test.set(DWMWA_NONCLIENT_RTL_LAYOUT, 1), S_OK);
        assert_eq!(test.rect(DWMWA_CAPTION_BUTTON_BOUNDS).left, 0);
        assert_eq!(hit(0, y, wm::NCHITTEST), (TRUE, HTCLOSE));
        {
            let mut data = win.data();
            data.style &= !ws::MAXIMIZEBOX;
            data.exstyle |= 0x400; // WS_EX_CONTEXTHELP
        }
        let help = test.rect(DWMWA_CAPTION_BUTTON_BOUNDS);
        assert_eq!(help.width(), bounds.width() - box_width);
        assert_eq!(hit(help.right - 1, y, wm::NCHITTEST), (TRUE, HTHELP));
        assert_eq!(hit(help.right, y, wm::NCHITTEST), (FALSE, -1));
        win.data().minimized = true;
        assert_eq!(hit(0, y, wm::NCHITTEST), (FALSE, -1));
        assert_eq!(test.rect(DWMWA_CAPTION_BUTTON_BOUNDS), RECT::default());
        {
            let mut data = win.data();
            data.minimized = false;
            data.rect = RECT::new(i32::MIN, 0, i32::MAX, 100);
        }
        let bad_bounds = test.rect(DWMWA_CAPTION_BUTTON_BOUNDS);
        win.data().rect = frame;
        assert_eq!(bad_bounds, RECT::default());
    }

    #[test]
    fn colorization_uses_the_guest_caption_or_dword_overrides() {
        unsafe {
            let [r, g, b, _] = misc::GetSysColor(2).to_le_bytes();
            let fallback = u32::from_be_bytes([0xff, r, g, b]);
            assert_eq!(read_colorization(null_mut()), [fallback, fallback, 100, 0, 0, 0, 1]);
            let mut storage = [u64::MAX; 2];
            let color = storage.as_mut_ptr().cast::<u8>().add(1).cast::<u32>();
            let opaque = color.add(1).cast::<BOOL>();
            assert_eq!(DwmGetColorizationColor(null_mut(), opaque), E_INVALIDARG);
            assert_eq!(DwmGetColorizationColor(color, null_mut()), E_INVALIDARG);
            assert_eq!(storage, [u64::MAX; 2]);
            assert_eq!(DwmGetColorizationColor(color, opaque), S_OK);
            assert!(matches!(opaque.read_unaligned(), TRUE | FALSE));
            assert_eq!(color.cast::<u8>().sub(1).read(), 0xff);
            assert_eq!(opaque.cast::<u8>().add(4).read(), 0xff);

            let hkcu = 0x8000_0001usize as HANDLE;
            let path = to_wide_z("DwmColorizationUnitTest");
            let mut key = null_mut();
            let mut created = 0;
            assert_eq!(
                reg::RegCreateKeyExW(
                    hkcu,
                    path.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0x2001f,
                    null_mut(),
                    &mut key,
                    &mut created
                ),
                0
            );
            assert_eq!(created, 1);
            let set = |name: &str, ty: u32, v: u32| {
                assert_eq!(
                    reg::RegSetValueExW(
                        key,
                        to_wide_z(name).as_ptr(),
                        0,
                        ty,
                        v.to_le_bytes().as_ptr(),
                        4
                    ),
                    0
                );
            };
            set("ColorizationColor", 3, 0x7f123456);
            assert_eq!(read_colorization(key), [fallback, fallback, 100, 0, 0, 0, 1]);
            set("ColorizationColor", 4, 0x7f123456);
            assert_eq!(read_colorization(key), [0x7f123456, 0x7f123456, 100, 0, 0, 0, 0]);
            set("ColorizationOpaqueBlend", 4, 1);
            set("ColorizationAfterglow", 4, 0xff445566);
            set("ColorizationColorBalance", 4, 55);
            set("ColorizationAfterglowBalance", 4, 65);
            set("ColorizationBlurBalance", 4, 125);
            set("ColorizationGlassReflectionIntensity", 4, 29);
            assert_eq!(
                read_colorization(key),
                [0x7f123456, 0xff445566, 55, 65, 120, 29, 1]
            );
            assert_eq!(reg::RegCloseKey(key), 0);
            assert_eq!(reg::RegDeleteKeyW(hkcu, path.as_ptr()), 0);
        }
    }

    #[test]
    fn private_colorization_uses_unaligned_records_and_the_public_query() {
        let getter: unsafe extern "win64" fn(*mut Colorization) -> HRESULT =
            DwmpGetColorizationParameters;
        let setter: unsafe extern "win64" fn(*const Colorization, BOOL) -> HRESULT =
            DwmpSetColorizationParameters;
        for (number, name, ptr) in [
            (127, "DwmpGetColorizationParameters", getter as *const ()),
            (131, "DwmpSetColorizationParameters", setter as *const ()),
        ] {
            assert_eq!(crate::lookup_ordinal("dwmapi.dll", number), Some(ptr));
            assert_eq!(crate::lookup("dwmapi.dll", name), None);
            assert_eq!(crate::lookup("dwmapi.dll", &format!("#{number}")), None);
        }
        unsafe {
            let previous = *COLOR_OVERRIDE.lock().unwrap();
            assert_eq!(getter(null_mut()), E_INVALIDARG);
            assert_eq!(setter(std::ptr::null(), FALSE), E_INVALIDARG);
            let mut raw = [0x5au8; 30];
            let p = raw.as_mut_ptr().add(1).cast::<Colorization>();
            p.write_unaligned([0x7f010203, 0xfedcba98, 40, 25, 30, 121, 0]);
            assert_eq!(setter(p, TRUE), E_NOTIMPL);
            assert_eq!(*COLOR_OVERRIDE.lock().unwrap(), previous);
            assert_eq!(setter(p, FALSE), S_OK);
            raw.fill(0x5a);
            crate::teb::set_last_error(0x12345678);
            assert_eq!(getter(p), S_OK);
            assert_eq!(crate::teb::last_error(), 0x12345678);
            assert_eq!(p.read_unaligned(), [0x7f010203, 0xfedcba98, 40, 25, 30, 120, 0]);
            assert_eq!((raw[0], raw[29]), (0x5a, 0x5a));
            let (mut argb, mut opaque) = (0, TRUE);
            assert_eq!(DwmGetColorizationColor(&mut argb, &mut opaque), S_OK);
            assert_eq!((argb, opaque), (0x7f010203, FALSE));
            *COLOR_OVERRIDE.lock().unwrap() = previous;
        }
    }

    #[test]
    fn transport_matches_the_guest_session_and_advances_only_on_change() {
        unsafe {
            let mut bytes = [u64::MAX; 2];
            let remote = bytes.as_mut_ptr().cast::<u8>().add(1).cast::<BOOL>();
            let connected = remote.add(1);
            let generation = remote.add(2).cast::<u32>();
            assert_eq!(
                DwmGetTransportAttributes(remote, connected, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(bytes, [u64::MAX; 2]);
            assert_eq!(
                DwmGetTransportAttributes(remote, connected, generation),
                S_OK
            );
            assert_eq!(
                (remote.read_unaligned(), connected.read_unaligned()),
                (FALSE, TRUE)
            );
            let token = generation.read_unaligned();
            assert_eq!(
                DwmGetTransportAttributes(remote, connected, generation),
                S_OK
            );
            assert_eq!(generation.read_unaligned(), token);
            assert_eq!(generation.cast::<u8>().add(4).read(), 0xff);
            let mut history = TransportHistory::default();
            let state = current_transport().unwrap();
            let first = history.observe(state);
            assert_eq!(history.observe(state), first);
            assert_ne!(
                history.observe(Transport {
                    connected: !state.connected,
                    ..state
                }),
                first
            );
        }
    }

    #[test]
    fn dwm_composition_timing_info_populates_real_refresh_and_qpc() {
        unsafe {
            let mut data = [u64::MAX; 38];
            let p = data.as_mut_ptr().cast::<u8>().add(1);
            assert_eq!(DwmIsCompositionEnabled(null_mut()), E_INVALIDARG);
            assert_eq!(DwmIsCompositionEnabled(p.cast()), S_OK);
            assert_eq!(p.cast::<BOOL>().read_unaligned(), TRUE);
            assert_eq!(
                DwmGetCompositionTimingInfo(null_mut(), null_mut()),
                E_INVALIDARG
            );
            for size in [0, 16, 291, 293, u32::MAX] {
                p.cast::<u32>().write_unaligned(size);
                let before = data;
                assert_eq!(
                    DwmGetCompositionTimingInfo(null_mut(), p),
                    MILERR_MISMATCHED_SIZE
                );
                assert_eq!(data, before);
            }
            p.cast::<u32>().write_unaligned(292);
            let before = interrupt_time_100ns();
            assert_eq!(DwmGetCompositionTimingInfo(null_mut(), p), S_OK);
            let after = interrupt_time_100ns();
            let info = p.cast::<DWM_TIMING_INFO>().read_unaligned();
            let (num, den) = (
                info.rate_refresh.ui_numerator,
                info.rate_refresh.ui_denominator,
            );
            let (period, vblank) = (info.qpc_refresh_period, info.qpc_vblank);
            assert!(num > 0 && den > 0);
            assert_eq!(
                (
                    info.rate_compose.ui_numerator,
                    info.rate_compose.ui_denominator
                ),
                (num, den)
            );
            assert_eq!(period, QPC_FREQUENCY as u64 * den as u64 / num as u64);
            assert_eq!(vblank % period, 0);
            assert!(vblank <= after && vblank + period > before);
            assert_eq!((p.sub(1).read(), p.add(292).read()), (0xff, 0xff));
            assert_eq!(
                (
                    info.c_frame_displayed,
                    info.c_frame_submitted,
                    info.c_dx_present
                ),
                (0, 0, 0)
            );
            let ntsc = UNSIGNED_RATIO {
                ui_numerator: 60000,
                ui_denominator: 1001,
            };
            assert_eq!(ntsc.period(), 166833);
            assert_eq!(ticks_until_vblank(0, 100), 0);
            assert_eq!(ticks_until_vblank(101, 100), 99);
            assert_eq!(ticks_until_vblank(199, 100), 1);
            assert_eq!(DwmFlush(), S_OK);
        }
    }

    #[test]
    fn dwm_composition_is_mandatory_on_the_modern_guest() {
        let api: unsafe extern "win64" fn(u32) -> HRESULT = DwmEnableComposition;
        assert_eq!(crate::lookup_ordinal("dwmapi.dll", 102), Some(api as *const ()));
        assert_eq!(crate::lookup("dwmapi.dll", "DwmEnableComposition"), Some(api as *const ()));
        unsafe {
            let mut enabled = FALSE;
            assert_eq!(DwmIsCompositionEnabled(&mut enabled), S_OK);
            assert_eq!(enabled, TRUE);
            for (action, hr) in [(0, S_OK), (1, S_OK), (2, E_INVALIDARG), (u32::MAX, E_INVALIDARG)] {
                assert_eq!(api(action), hr);
                enabled = FALSE;
                assert_eq!(DwmIsCompositionEnabled(&mut enabled), S_OK);
                assert_eq!(enabled, TRUE);
            }
        }
    }

    #[test]
    fn dwm_exports_resolve_without_rendering_placeholders() {
        macro_rules! check {
            ($($name:ident),+ $(,)?) => {
                $(assert_eq!(crate::lookup("dwmapi.dll", stringify!($name)), Some($name as *const ()), "{}", stringify!($name));)+
            }
        }
        check!(
            DwmDefWindowProc,
            DwmGetColorizationColor,
            DwmGetTransportAttributes,
            DwmSetWindowAttribute,
            DwmGetWindowAttribute,
            DwmGetCompositionTimingInfo,
            DwmIsCompositionEnabled,
            DwmFlush,
            DwmAttachMilContent,
            DwmDetachMilContent,
            DwmEnableBlurBehindWindow,
            DwmExtendFrameIntoClientArea,
            DwmEnableMMCSS,
            DwmGetGraphicsStreamClient,
            DwmGetGraphicsStreamTransformHint,
            DwmModifyPreviousDxFrameDuration,
            DwmSetDxFrameDuration,
            DwmSetPresentParameters,
            DwmShowContact,
            DwmRegisterThumbnail,
            DwmUnregisterThumbnail,
            DwmQueryThumbnailSourceSize,
            DwmUpdateThumbnailProperties,
            DwmSetIconicThumbnail,
            DwmSetIconicLivePreviewBitmap,
            DwmInvalidateIconicBitmaps,
            DwmpDxGetWindowSharedSurface,
            DwmpDxUpdateWindowSharedSurface
        );
    }
}
