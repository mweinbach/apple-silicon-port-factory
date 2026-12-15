//! Guest frame extension and blur-behind state. Microsoft Learn documents
//! the negative MARGINS convention and the removal of the blur effect in
//! Windows 8. Compose transparent pixels over the guest frame color in
//! PrintWindow. No host window is changed or sampled.
//!
//! https://learn.microsoft.com/windows/win32/api/dwmapi/nf-dwmapi-dwmextendframeintoclientarea
//! https://learn.microsoft.com/windows/win32/api/dwmapi/nf-dwmapi-dwmenableblurbehindwindow

use super::*;
use crate::misc::gdi32 as gdi;

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct BlurBehind {
    flags: DWORD,
    enable: BOOL,
    region: usize,
    transition_on_maximized: BOOL,
}
const _: () = assert!(size_of::<BlurBehind>() == 20);

#[derive(Clone, Default)]
struct Frame {
    owner: Weak<window::Window>,
    margins: [i32; 4],
    enabled: bool,
    transition: bool,
    region: Option<Arc<gdi::RegionData>>,
    accent: Option<Gradient>,
}

#[derive(Clone, Copy)]
struct Gradient {
    policy: [u32; 4],
    clip: Option<RECT>,
}

impl Gradient {
    fn color_at(&self, x: i32, y: i32) -> Option<[u8; 3]> {
        if let Some(r) = self.clip {
            if x < r.left || y < r.top || x >= r.right || y >= r.bottom {
                return None;
            }
        }
        let [r, g, b, _] = self.policy[2].to_le_bytes();
        Some([b, g, r])
    }
}

impl Frame {
    fn covers(&self, x: i32, y: i32, width: i32, height: i32) -> bool {
        let [left, right, top, bottom] = self.margins;
        left < 0
            || x < left
            || y < top
            || x >= width - right
            || y >= height - bottom
            || (self.enabled && self.region.as_ref().is_none_or(|r| r.pt_in_region(x, y)))
    }
}

static FRAMES: LazyLock<Mutex<HashMap<usize, Frame>>> = LazyLock::new(Default::default);

fn get(w: &window::Window) -> Option<Frame> {
    FRAMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&w.hwnd)
        .filter(|f| std::ptr::eq(f.owner.as_ptr(), w))
        .cloned()
}

pub(super) fn forget_window(hwnd: usize) {
    FRAMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&hwnd);
}

fn update(w: &Arc<window::Window>, changes: impl FnOnce(&mut Frame)) -> HRESULT {
    {
        let mut frames = FRAMES.lock().unwrap_or_else(|e| e.into_inner());
        let f = frames.entry(w.hwnd).or_default();
        if f.owner.as_ptr() != Arc::as_ptr(w) {
            *f = Frame {
                owner: Arc::downgrade(w),
                ..Default::default()
            };
        }
        changes(f);
        if f.margins == [0; 4] && !f.enabled && f.region.is_none() && !f.transition && f.accent.is_none() {
            frames.remove(&w.hwnd);
        }
    }
    window::invalidate_frame(w.hwnd);
    S_OK
}

// WCA_ACCENT_POLICY (19): state, flags, ABGR gradient color, animation id.
// The guest GDI compositor supports static opaque gradients only.
const USE_BLUR_RECT: u32 = 0x200;

pub(crate) fn set_accent(w: &Arc<window::Window>, policy: [u32; 4]) -> bool {
    if w.data().style & ws::CHILD != 0 || policy[0] > 1
        || policy[1] & !USE_BLUR_RECT != 0 || policy[3] != 0
    {
        return false;
    }
    update(w, |f| {
        let clip = f.accent.and_then(|a| a.clip).filter(|_| policy[1] & USE_BLUR_RECT != 0);
        f.accent = (policy[0] == 1).then_some(Gradient { policy, clip });
    });
    true
}

pub(crate) fn get_accent(w: &window::Window) -> [u32; 4] {
    get(w).and_then(|f| f.accent).map_or([0; 4], |a| a.policy)
}

// Win11 x64 26100.863 dwmapi #159 RVA 0xa7f0 sends ALPC 0x4000007f.
// uDWM!CAccent::UpdateAccentBlurRect (0x2bddc) clears inverted or empty
// clips. _UpdateClipRegion (0x2c988) consumes this rect with flag 0x200.
pub(super) unsafe extern "win64" fn DwmpUpdateAccentBlurRect(hwnd: HWND, rect: *const RECT) -> HRESULT {
    let Ok(r) = record::input(rect) else { return E_INVALIDARG };
    let Some(w) = live_window(hwnd) else { return S_OK };
    {
        let mut frames = FRAMES.lock().unwrap_or_else(|e| e.into_inner());
        let Some(accent) = frames.get_mut(&w.hwnd)
            .filter(|f| f.owner.as_ptr() == Arc::as_ptr(&w))
            .and_then(|f| f.accent.as_mut())
            .filter(|a| a.policy[1] & USE_BLUR_RECT != 0)
        else { return S_OK };
        accent.clip = (r.left < r.right && r.top < r.bottom).then_some(r);
    }
    window::invalidate_frame(w.hwnd);
    S_OK
}

pub unsafe extern "win64" fn DwmExtendFrameIntoClientArea(
    hwnd: HWND,
    margins: *const [i32; 4],
) -> HRESULT {
    let Some(w) = live_window(hwnd) else {
        return E_HANDLE;
    };
    if w.data().style & ws::CHILD != 0 {
        return E_INVALIDARG;
    }
    let Ok(values) = record::input(margins) else {
        return E_INVALIDARG;
    };
    // MARGINS = cxLeftWidth, cxRightWidth, cyTopHeight, cyBottomHeight.
    let full = values.iter().any(|v| *v < 0);
    update(&w, |f| f.margins = if full { [-1; 4] } else { values })
}

pub unsafe extern "win64" fn DwmEnableBlurBehindWindow(hwnd: HWND, params: *const u8) -> HRESULT {
    let Some(w) = live_window(hwnd) else {
        return E_HANDLE;
    };
    if w.data().style & ws::CHILD != 0 {
        return E_INVALIDARG;
    }
    let Ok(input) = record::input(params.cast::<BlurBehind>()) else {
        return E_INVALIDARG;
    };
    if input.flags & !7 != 0 {
        return E_INVALIDARG;
    }
    // The application can delete its region as soon as this call returns.
    let region = if input.flags & 2 != 0 && input.region != 0 {
        let Some(value) = gdi::snapshot_region(input.region) else {
            return E_INVALIDARG;
        };
        Some(Arc::new(value))
    } else {
        None
    };
    update(&w, |f| {
        if input.flags & 1 != 0 {
            f.enabled = input.enable != FALSE;
        }
        if input.flags & 2 != 0 {
            f.region = region;
        }
        if input.flags & 4 != 0 {
            f.transition = input.transition_on_maximized != FALSE;
        }
    })
}

unsafe fn background(w: &window::Window, maximized: bool) -> [u8; 3] {
    let (_, override_color, _) = caption_style(w.hwnd as HWND);
    if let Some(color) = override_color {
        let [r, g, b, _] = color.to_le_bytes();
        [b, g, r]
    } else if maximized {
        let [r, g, b, _] = misc::GetSysColor(COLOR_ACTIVECAPTION).to_le_bytes();
        [b, g, r]
    } else {
        let [b, g, r, _] = colorization()[0].to_le_bytes();
        [b, g, r]
    }
}

pub(super) unsafe fn compose(w: &window::Window, dc: usize) -> bool {
    let Some(frame) = get(w) else { return true };
    if (!frame.enabled && frame.margins == [0; 4] && frame.accent.is_none()) || !nc_rendering(w) {
        return true;
    }
    let Some((width, height)) = window::client_size(w.hwnd) else {
        return true;
    };
    let target = RECT::new(0, 0, width, height);
    if !thumbnail::valid_region(target) {
        return true;
    }
    let bitmap = gdi::GetCurrentObject(dc, 7);
    let Some((dw, dh, 32, base)) = gdi::copy_bitmap_bgra(bitmap) else {
        return true; // Only a 32-bit target has a usable alpha channel.
    };
    // Convert PrintWindow's current logical client coordinates to sample
    // its actual output, including child coverage and viewport translation.
    let mut xform = std::mem::MaybeUninit::<gdi::XFORM>::uninit();
    if gdi::GetTransform(dc, 0x204, xform.as_mut_ptr()) == FALSE {
        return false;
    }
    let xf = xform.assume_init();
    let maximized = frame.transition && w.data().maximized;
    let glass = background(w, maximized);
    let bytes = width as usize * height as usize * 4;
    let mut pixels = Vec::new();
    if pixels.try_reserve_exact(bytes).is_err() {
        return false;
    }
    pixels.resize(bytes, 0);
    let mut changed = false;
    for y in 0..height {
        for x in 0..width {
            let color = match frame.accent.and_then(|a| a.color_at(x, y)) {
                Some(color) => color,
                None if frame.covers(x, y, width, height) => glass,
                None => continue,
            };
            let dx = (xf.eM11 * x as f32 + xf.eM21 * y as f32 + xf.eDx).round() as i32;
            let dy = (xf.eM12 * x as f32 + xf.eM22 * y as f32 + xf.eDy).round() as i32;
            if dx < 0 || dy < 0 || dx as u32 >= dw || dy as u32 >= dh {
                continue;
            }
            let input = (dy as usize * dw as usize + dx as usize) * 4;
            let alpha = base[input + 3];
            if alpha == 255 {
                continue;
            }
            // The glass backing goes below the premultiplied client
            // pixels. Leave opaque pixels untouched.
            let output = (y as usize * width as usize + x as usize) * 4;
            for component in 0..3 {
                let back = (u32::from(color[component]) * u32::from(255 - alpha) + 127) / 255;
                pixels[output + component] = base[input + component].saturating_add(back as u8);
            }
            pixels[output + 3] = 255;
            changed = true;
        }
    }
    !changed || thumbnail::draw_bgra(dc, target, width, height, Arc::new(pixels), 255)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_clip_requires_a_live_opted_in_gradient() {
        let h = window::create_virtual_dialog_hwnd(
            "DwmAccentProbe", "", 0, crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
        );
        let w = window::get(h).unwrap();
        let hwnd = h as HWND;
        let rect = RECT::new(1, 2, 5, 6);
        let color = |x, y| get(&w).and_then(|f| f.accent)?.color_at(x, y);
        unsafe {
            assert_eq!(DwmpUpdateAccentBlurRect(hwnd, &rect), S_OK);
            assert!(get(&w).is_none());
            assert!(set_accent(&w, [1, 0, 0xff33_6699, 0]));
            assert_eq!(DwmpUpdateAccentBlurRect(hwnd, &rect), S_OK);
            assert_eq!(color(0, 0), Some([0x33, 0x66, 0x99]));
            assert!(set_accent(&w, [1, USE_BLUR_RECT, 0xff33_6699, 0]));
            assert_eq!(DwmpUpdateAccentBlurRect(hwnd, &rect), S_OK);
            assert!(color(1, 2).is_some());
            assert!(color(5, 5).is_none());
            assert_eq!(DwmpUpdateAccentBlurRect(hwnd, &RECT::new(6, 0, 1, 9)), S_OK);
            assert!(color(5, 5).is_some());
            assert_ne!(window::DestroyWindow(hwnd), FALSE);
            assert!(get(&w).is_none());
        }
    }

    #[test]
    fn valid_guest_regions_survive_caller_deletion_and_invalid_updates() {
        let h = window::create_virtual_dialog_hwnd(
            "DwmFrameProbe",
            "",
            0,
            crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
        );
        let w = window::get(h).unwrap();
        let hwnd = h as HWND;
        let mut odd = [0x5au8; 22];
        let params = odd.as_mut_ptr().wrapping_add(1);
        unsafe {
            assert_eq!(DwmExtendFrameIntoClientArea(null_mut(), &[0; 4]), E_HANDLE);
            assert_eq!(
                DwmExtendFrameIntoClientArea(hwnd, std::ptr::null()),
                E_INVALIDARG
            );
            assert_eq!(
                DwmEnableBlurBehindWindow(hwnd, std::ptr::null()),
                E_INVALIDARG
            );
            params.cast::<[i32; 4]>().write_unaligned([1, 2, 3, 4]);
            assert_eq!(DwmExtendFrameIntoClientArea(hwnd, params.cast()), S_OK);
            let frame = get(&w).unwrap();
            assert!(frame.covers(0, 6, 10, 10));
            assert!(frame.covers(8, 5, 10, 10));
            assert!(frame.covers(6, 2, 10, 10));
            assert!(frame.covers(3, 6, 10, 10));
            assert!(!frame.covers(1, 3, 10, 10));
            assert_eq!(DwmExtendFrameIntoClientArea(hwnd, &[-1, 0, 0, 0]), S_OK);
            assert!(get(&w).unwrap().covers(5, 5, 10, 10));
            assert_eq!(DwmExtendFrameIntoClientArea(hwnd, &[0; 4]), S_OK);
            assert!(get(&w).is_none());
            let rgn = gdi::CreateRectRgn(2, 1, 6, 4);
            assert_ne!(rgn, 0);
            let mut blur = BlurBehind {
                flags: 3,
                enable: TRUE,
                region: rgn,
                transition_on_maximized: 0,
            };
            params.cast::<BlurBehind>().write_unaligned(blur);
            assert_eq!(DwmEnableBlurBehindWindow(hwnd, params), S_OK);
            assert_ne!(gdi::DeleteObject(rgn), FALSE);
            assert_eq!(DwmEnableBlurBehindWindow(hwnd, params), E_INVALIDARG);
            blur.flags = 8;
            params.cast::<BlurBehind>().write_unaligned(blur);
            assert_eq!(DwmEnableBlurBehindWindow(hwnd, params), E_INVALIDARG);
            blur.flags = 4;
            blur.transition_on_maximized = TRUE;
            params.cast::<BlurBehind>().write_unaligned(blur);
            assert_eq!(DwmEnableBlurBehindWindow(hwnd, params), S_OK);
            let frame = get(&w).unwrap();
            assert!(frame.enabled && frame.transition);
            assert!(frame.covers(2, 1, 10, 10));
            assert!(!frame.covers(1, 2, 10, 10));
            assert!(!frame.covers(6, 2, 10, 10));
            assert_eq!((odd[0], odd[21]), (0x5a, 0x5a));
            assert_ne!(window::DestroyWindow(hwnd), FALSE);
            assert!(get(&w).is_none());
        }
    }

    #[test]
    fn only_alpha_holes_inside_the_extended_frame_take_its_color() {
        let h = window::create_virtual_dialog_hwnd(
            "DwmAlphaProbe",
            "",
            0,
            crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
        );
        let w = window::get(h).unwrap();
        let hwnd = h as HWND;
        {
            let mut d = w.data();
            d.rect = RECT::new(0, 0, 4, 3);
            d.client = d.rect;
        }
        unsafe {
            let dc = gdi::CreateCompatibleDC(0);
            let mut info = [0u32; 10];
            info[..4].copy_from_slice(&[40, 4, (-3i32) as u32, 0x0020_0001]);
            let mut bits = null_mut();
            let bitmap =
                gdi::CreateDIBSection(dc, info.as_ptr().cast(), 0, &mut bits, null_mut(), 0);
            assert!(bitmap != 0 && !bits.is_null());
            std::ptr::write_bytes(bits.cast::<u8>(), 0, 48);
            bits.cast::<u32>().write_unaligned(0xff112233);
            let old = gdi::SelectObject(dc, bitmap);
            assert_eq!(
                set_attribute(&w, DWMWA_CAPTION_COLOR, 0x00556677, false),
                S_OK
            );
            assert_eq!(DwmExtendFrameIntoClientArea(hwnd, &[1, 0, 0, 0]), S_OK);
            assert!(compose(&w, dc));
            assert_eq!(gdi::GetPixel(dc, 0, 0), 0x00332211);
            assert_eq!(gdi::GetPixel(dc, 0, 1), 0x00556677);
            assert_eq!(gdi::GetPixel(dc, 1, 1), 0);
            assert_eq!(DwmExtendFrameIntoClientArea(hwnd, &[-1, 0, 0, 0]), S_OK);
            assert!(compose(&w, dc));
            assert_eq!(gdi::GetPixel(dc, 1, 1), 0x00556677);
            gdi::SelectObject(dc, old);
            gdi::DeleteObject(bitmap);
            gdi::DeleteDC(dc);
            assert_ne!(window::DestroyWindow(hwnd), FALSE);
        }
    }
}
