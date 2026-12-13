//! Resource-only, offscreen nonclient preview. The private #13 ABI and
//! DNCP flags follow ReactOS sdk/include/reactos/uxundoc.h. Composition
//! uses the local style renderer. No window, global theme or class registration
//! in USER32 is needed. #49 is the Win10 OpenNcThemeData ABI observed in
//! ysc3839/win32-darkmode (DarkMode.h).
use super::super::{GetThemeSysColor, GetThemeSysFont, GetThemeSysSize};
use super::*;
use crate::user32::misc as user;

const ACTIVE: u32 = 1;
const INACTIVE: u32 = 2;
const DIALOG: u32 = 4;

pub(in crate::misc::uxtheme) unsafe extern "win64" fn OpenNcThemeData(
    hwnd: HWND,
    class_list: LPCWSTR,
) -> usize {
    OpenThemeDataEx(hwnd, class_list, 2) // OTD_NONCLIENT
}

struct Preview {
    theme: usize,
    dc: usize,
    border: i32,
    caption: i32,
    title_font: [u8; 92],
    message_font: [u8; 92],
    palette: Option<[u32; 31]>,
}

impl Drop for Preview {
    fn drop(&mut self) {
        unsafe { CloseThemeData(self.theme) };
    }
}

impl Preview {
    unsafe fn new(
        style: Arc<Style>,
        dc: usize,
        metrics: *const u8,
        colors: *const u32,
    ) -> Result<Self, HRESULT> {
        let window = Class::find(style, "WINDOW", None, window::GetDpiForSystem())
            .ok_or(E_PROP_ID_UNSUPPORTED)?;
        let mut preview = Self {
            theme: register(window),
            dc,
            border: 0,
            caption: 0,
            title_font: [0; 92],
            message_font: [0; 92],
            palette: None,
        };
        if !colors.is_null() {
            preview.palette = Some(buffered::input(colors.cast()).map_err(|_| E_POINTER)?);
        }
        if !metrics.is_null() {
            // NONCLIENTMETRICSW is 500 bytes on XP and 504 including the
            // Vista padded-border field. LOGFONTW is 92 bytes on both.
            let size = buffered::input(metrics.cast::<u32>()).map_err(|_| E_POINTER)?;
            if !matches!(size, 500 | 504) {
                return Err(E_INVALIDARG);
            }
            let bytes = buffered::input(metrics.cast::<[u8; 500]>()).map_err(|_| E_POINTER)?;
            let padded = if size == 504 {
                buffered::input(metrics.add(500).cast::<i32>()).map_err(|_| E_POINTER)?
            } else {
                0
            };
            let value =
                |offset: usize| i32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
            preview.border = value(4usize).saturating_add(padded);
            preview.caption = value(20usize);
            preview.title_font.copy_from_slice(&bytes[24..116]);
            preview.message_font.copy_from_slice(&bytes[408..500]);
        } else {
            preview.border = GetThemeSysSize(preview.theme, 32);
            preview.caption = GetThemeSysSize(preview.theme, 31);
            for (id, data) in [
                (801, &mut preview.title_font),
                (805, &mut preview.message_font),
            ] {
                let hr = GetThemeSysFont(preview.theme, id, data.as_mut_ptr());
                if hr < 0 {
                    return Err(hr);
                }
            }
        }
        Ok(preview)
    }

    unsafe fn color(&self, index: usize) -> u32 {
        self.palette
            .as_ref()
            .map_or_else(|| GetThemeSysColor(self.theme, index as i32), |p| p[index])
    }

    unsafe fn fill(&self, r: RECT, index: usize) -> Result<(), HRESULT> {
        let brush = gdi::CreateSolidBrush(self.color(index));
        if brush == 0 {
            return Err(E_OUTOFMEMORY);
        }
        let result = user::FillRect(self.dc, &r, brush);
        gdi::DeleteObject(brush);
        if result == 0 {
            Err(E_FAIL)
        } else {
            Ok(())
        }
    }

    unsafe fn part(&self, r: RECT, part: i32, state: i32, fallback: usize) -> Result<(), HRESULT> {
        if IsThemePartDefined(self.theme, part, 0) == FALSE {
            return self.fill(r, fallback);
        }
        let hr = DrawThemeBackgroundEx(self.theme, self.dc, part, state, &r, std::ptr::null());
        if hr < 0 {
            Err(hr)
        } else {
            Ok(())
        }
    }

    unsafe fn label(
        &self,
        mut r: RECT,
        text: &str,
        color: usize,
        title: bool,
    ) -> Result<(), HRESULT> {
        if r.right - r.left < 6 || r.bottom - r.top < 5 {
            return Ok(());
        }
        let font = if title {
            &self.title_font
        } else {
            &self.message_font
        };
        let selected = gdi::CreateFontIndirectW(font.as_ptr());
        if selected == 0 {
            return Err(E_FAIL);
        }
        let saved = gdi::SaveDC(self.dc);
        if saved == 0 {
            gdi::DeleteObject(selected);
            return Err(E_HANDLE);
        }
        gdi::SelectObject(self.dc, selected);
        gdi::SetBkMode(self.dc, 1); // TRANSPARENT
        gdi::SetTextColor(self.dc, self.color(color));
        r.left += 3;
        r.right -= 2;
        let text = to_wide_z(text);
        // DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX
        let lines = user::DrawTextW(self.dc, text.as_ptr(), -1, &mut r, 0x824);
        let restored = gdi::RestoreDC(self.dc, saved);
        gdi::DeleteObject(selected);
        if restored == FALSE || lines == 0 {
            Err(E_FAIL)
        } else {
            Ok(())
        }
    }

    unsafe fn window(&self, r: RECT, kind: u32) -> Result<(), HRESULT> {
        let (title, state, caption_color, title_color) = match kind {
            ACTIVE => ("Active Window", 1, 2, 9),
            INACTIVE => ("Inactive Window", 2, 3, 19),
            DIALOG => ("Message Box", 1, 2, 9),
            _ => return Err(E_INVALIDARG),
        };
        let w = r.right - r.left;
        let h = r.bottom - r.top;
        let border = self.border.clamp(1, (w.min(h) / 4).max(1));
        let cap = self.caption.clamp(1, (h / 2).max(1));
        let x = r.left + border;
        let y = r.top + cap;
        let right = r.right - border;
        let bottom = r.bottom - border;

        self.part(
            RECT::new(r.left, r.top, r.right, y),
            1,
            state,
            caption_color,
        )?;
        self.part(RECT::new(r.left, y, x, bottom), 7, state, 6)?;
        self.part(RECT::new(right, y, r.right, bottom), 8, state, 6)?;
        self.part(RECT::new(r.left, bottom, r.right, r.bottom), 9, state, 6)?;

        let mut caption_right = right;
        if IsThemePartDefined(self.theme, 18, 0) != FALSE && right - x >= cap {
            caption_right -= cap;
            self.part(RECT::new(caption_right, r.top, right, y), 18, 1, 15)?;
        }
        self.label(
            RECT::new(x, r.top, caption_right, y),
            title,
            title_color,
            true,
        )?;
        let client = RECT::new(x, y, right, bottom);
        if kind == DIALOG {
            self.part(client, 29, 0, 15)?;
            self.label(client, "Message Text", 18, false)?;
        } else {
            self.fill(client, 5)?;
            if kind == ACTIVE {
                self.label(client, "Window Text", 8, false)?;
            }
        }
        Ok(())
    }

    unsafe fn draw(&self, area: RECT, flags: u32) -> Result<(), HRESULT> {
        let w = area.right - area.left;
        let h = area.bottom - area.top;
        if flags.count_ones() == 1 {
            return self.window(area, flags);
        }
        // Keep the inactive caption and part of the active client exposed
        // even when the preview includes a foreground message box.
        let (x, y) = (w / 12, h / 6);
        if flags & INACTIVE != 0 {
            self.window(
                RECT::new(area.left, area.top, area.right - x, area.bottom - y),
                INACTIVE,
            )?;
        }
        if flags & ACTIVE != 0 {
            self.window(
                RECT::new(area.left + x, area.top + y, area.right, area.bottom),
                ACTIVE,
            )?;
        }
        if flags & DIALOG != 0 {
            self.window(
                RECT::new(
                    area.left + w / 4,
                    area.top + h / 2,
                    area.right - x,
                    area.bottom - y / 2,
                ),
                DIALOG,
            )?;
        }
        Ok(())
    }
}

pub(in crate::misc::uxtheme) unsafe extern "win64" fn DrawNCPreview(
    dc: usize,
    flags: u32,
    rect: *const RECT,
    file: LPCWSTR,
    color: LPCWSTR,
    size: LPCWSTR,
    metrics: *const u8,
    colors: *const u32,
) -> HRESULT {
    if flags == 0 || flags & !(ACTIVE | INACTIVE | DIALOG) != 0 {
        return E_INVALIDARG;
    }
    let Ok(area) = buffered::input(rect) else {
        return E_POINTER;
    };
    // Bound the work and leave room for GDI's intermediate text coordinates.
    let width = area.right.checked_sub(area.left);
    let height = area.bottom.checked_sub(area.top);
    if !matches!(width, Some(8..=32767))
        || !matches!(height, Some(8..=32767))
        || [area.left, area.top, area.right, area.bottom]
            .iter()
            .any(|v| v.unsigned_abs() > 0x3fff_ffff)
    {
        return E_INVALIDARG;
    }
    if gdi::GetCurrentObject(dc, 7) == 0 {
        return E_HANDLE;
    }
    let style = match files::open_file(file, color, size) {
        Ok(style) => style,
        Err(hr) => return hr,
    };
    let preview = match Preview::new(style, dc, metrics, colors) {
        Ok(preview) => preview,
        Err(hr) => return hr,
    };
    let level = gdi::SaveDC(dc);
    if level == 0 {
        return E_HANDLE;
    }
    let result = if gdi::IntersectClipRect(dc, area.left, area.top, area.right, area.bottom) == 0 {
        E_FAIL
    } else {
        preview.draw(area, flags).err().unwrap_or(S_OK)
    };
    if gdi::RestoreDC(dc, level) == FALSE {
        E_FAIL
    } else {
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn resource_preview_is_clipped_and_retains_no_theme_tokens() {
        let selection = Selection {
            file: "preview.msstyles".into(),
            color: "Sky".into(),
            size: String::new(),
        };
        let ini = "[SysMetrics]\nWindow=1 2 3\nCaptionBarHeight=16\n\
            [Window.Caption]\nBgType=BorderFill\nBorderSize=0\nFillColor=24 60 10\n\
            [Window.Caption(Inactive)]\nFillColor=17 12 6\n";
        let resources = super::super::tests::fixture(ini, 3);
        let style = Arc::new(Style::parse(resources, &selection).unwrap());
        unsafe {
            let dc = gdi::CreateCompatibleDC(0);
            let info = [40i32, 128, -80, 0x0020_0001, 0, 0, 0, 0, 0, 0];
            let mut bits = null_mut();
            let image =
                gdi::CreateDIBSection(dc, info.as_ptr().cast(), 0, &mut bits, null_mut(), 0);
            assert_ne!(image, 0);
            assert!(!bits.is_null());
            std::ptr::write_bytes(bits.cast::<u8>(), 0, 128 * 80 * 4);
            let old = gdi::SelectObject(dc, image);
            let area = RECT::new(4, 4, 124, 76);
            assert_eq!(
                DrawNCPreview(dc, 8, &area, null(), null(), null(), null(), null()),
                E_INVALIDARG
            );
            assert_eq!(
                DrawNCPreview(dc, ACTIVE, null(), null(), null(), null(), null(), null()),
                E_POINTER
            );
            assert_eq!(
                DrawNCPreview(0, ACTIVE, &area, null(), null(), null(), null(), null()),
                E_HANDLE
            );
            assert_eq!(
                DrawNCPreview(dc, ACTIVE, &area, null(), null(), null(), null(), null()),
                E_POINTER
            );
            let bad = [498u32; 126];
            assert!(matches!(
                Preview::new(style.clone(), dc, bad.as_ptr().cast(), null()),
                Err(E_INVALIDARG)
            ));
            let preview = Preview::new(style, dc, null(), null()).unwrap();
            let theme = preview.theme;
            assert_eq!(preview.draw(area, ACTIVE), Ok(()));
            assert_eq!(gdi::GetPixel(dc, 122, 6), 0x000a_3c18);
            assert_eq!(gdi::GetPixel(dc, 95, 62), 0x0003_0201);
            assert_eq!(preview.draw(area, INACTIVE), Ok(()));
            assert_eq!(gdi::GetPixel(dc, 122, 6), 0x0006_0c11);
            assert_eq!(preview.draw(area, ACTIVE | INACTIVE | DIALOG), Ok(()));
            assert_eq!(gdi::GetPixel(dc, 3, 6), 0);
            drop(preview);
            assert_eq!(CloseThemeData(theme), E_HANDLE);
            gdi::SelectObject(dc, old);
            gdi::DeleteObject(image);
            gdi::DeleteDC(dc);
        }
    }

    #[test]
    fn private_nonclient_open_uses_the_public_nonclient_option() {
        unsafe {
            for (slot, name) in [(13, "DrawNCPreview"), (49, "OpenNcThemeData")] {
                assert!(crate::lookup_ordinal("uxtheme.dll", slot).is_some());
                assert!(crate::lookup("uxtheme.dll", name).is_none());
                assert!(crate::lookup("uxtheme.dll", &format!("#{slot}")).is_none());
            }
            assert_eq!(OpenNcThemeData(null_mut(), null()), 0);
            assert_eq!(crate::teb::last_error(), E_POINTER as u32);
            let name = to_wide_z("Window");
            let regular = OpenThemeDataEx(null_mut(), name.as_ptr(), 2);
            let last = crate::teb::last_error();
            let private = OpenNcThemeData(null_mut(), name.as_ptr());
            assert_eq!(regular != 0, private != 0);
            assert_eq!(last, crate::teb::last_error());
            if regular != 0 {
                assert_ne!(regular, private);
                CloseThemeData(regular);
                CloseThemeData(private);
            }
        }
    }
}
