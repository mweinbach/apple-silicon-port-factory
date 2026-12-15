//! Legacy console-local glyphs. Win64 kernel32 RVAs 0x65510 / 0x730a0,
//! conhostv1 17763.973 SrvSetConsoleLocalEUDC 0x173b0, RegisterLocalEUDC
//! 0x29ccc, SetFontImage 0x2a428 and FE_WriteRegionToScreen 0x38088.
//! The console server samples the guest machine's ACP at allocation. This
//! is independent of the application's UTF-8 ACP and mutable output CP.

use super::*;
use crate::misc::gdi32 as gdi;
use crate::strings::to_wide_z;
use crate::user32::window;

const NLS: &str = r"SYSTEM\CurrentControlSet\Control\Nls\CodePage";
const MAX_IMAGES: usize = 4096;
const MAX_SIDE: i32 = 128;

fn setting(key: &str, name: &str) -> Option<String> {
    let mut buf = [0u16; 512];
    let mut len = 1024;
    let rc = unsafe {
        crate::advapi32::RegGetValueW(
            0x8000_0002usize as HANDLE,
            to_wide_z(key).as_ptr(),
            to_wide_z(name).as_ptr(),
            2, // RRF_RT_REG_SZ
            ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if rc != 0 || len % 2 != 0 {
        return None;
    }
    let units = buf.get(..len as usize / 2)?.strip_suffix(&[0])?;
    String::from_utf16(units).ok()
}

fn parse_ranges(value: &str) -> Option<Vec<(u16, u16)>> {
    let mut ranges = Vec::new();
    for pair in value.split(',') {
        let (lo, hi) = pair.split_once('-')?;
        let lo = u16::from_str_radix(lo.trim(), 16).ok()?;
        let hi = u16::from_str_radix(hi.trim(), 16).ok()?;
        if lo > hi || ranges.len() == 7 {
            return None;
        }
        ranges.push((lo, hi));
    }
    Some(ranges)
}

#[derive(Default)]
pub(super) struct LocalFonts {
    ranges: Vec<(u16, u16)>,
    images: BTreeMap<u16, Vec<Arc<Glyph>>>,
    count: usize,
}

struct Glyph {
    size: [i32; 2],
    // Keep the original byte-stride, top-down bitmap. Expanding directly
    // to BGRA avoids the intermediate inverted, WORD-aligned GDI bitmap.
    bits: Vec<u8>,
}

impl LocalFonts {
    pub(super) fn from_guest_nls() -> Self {
        let mut fonts = Self::default();
        if setting(NLS, "ACP").as_deref() == Some("932") {
            fonts.ranges = setting(&format!(r"{NLS}\EUDCCodeRange"), "932")
                .and_then(|s| parse_ranges(&s))
                .unwrap_or_default();
        }
        fonts
    }

    fn update(&mut self, unit: u16, glyph: Glyph) -> Result<(), u32> {
        if !self
            .ranges
            .iter()
            .any(|&(lo, hi)| (lo..=hi).contains(&unit))
        {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if glyph.size == [0, 0] {
            if let Some(old) = self.images.remove(&unit) {
                self.count -= old.len();
            }
            return Ok(());
        }
        if let Some(old) = self
            .images
            .get_mut(&unit)
            .and_then(|list| list.iter_mut().find(|g| g.size == glyph.size))
        {
            *old = Arc::new(glyph);
        } else {
            if self.count == MAX_IMAGES {
                return Err(err::ERROR_NOT_ENOUGH_MEMORY);
            }
            self.images.entry(unit).or_default().push(Arc::new(glyph));
            self.count += 1;
        }
        Ok(())
    }

    fn fit(&self, unit: u16, [w, h]: [i32; 2]) -> Option<Arc<Glyph>> {
        // GetFitLocalEUDCFont 0x29a2c: exact match, then the 16x18
        // VDM special case, then the closest cached size.
        self.images
            .get(&unit)?
            .iter()
            .min_by_key(|g| match (g.size, [w, h]) {
                (size, target) if size == target => 0,
                ([16, 16], [16, 18]) => 1,
                ([x, y], _) => 2 + x.abs_diff(w) + y.abs_diff(h),
            })
            .cloned()
    }
}

unsafe fn register(handle: HANDLE, code: u16, size: [i32; 2], src: *const u8) -> Result<(), u32> {
    let [w, h] = size;
    if size != [0, 0] && (!(1..=MAX_SIDE).contains(&w) || !(1..=MAX_SIDE).contains(&h)) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let bits = if w == 0 {
        Vec::new()
    } else {
        read_values(src, (w as usize).div_ceil(8) * h as usize)?
    };
    let file = file::get_file(handle).ok_or(err::ERROR_INVALID_HANDLE)?;
    let mut session = attached()?;
    let screen = screen_for(&file, &session)?;
    if file.access & WRITE == 0 || screen.lock().unwrap().graphics.is_some() {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    if session.out_cp != 932 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let units = crate::kernel32::string::decode_cp_to_utf16_strict(932, &code.to_be_bytes(), true)
        .map_err(|_| err::ERROR_INVALID_PARAMETER)?;
    let &[unit @ 0xe000..=0xe757] = units.as_slice() else {
        return Err(err::ERROR_INVALID_PARAMETER);
    };
    session.data.eudc.update(unit, Glyph { size, bits })?;
    drop(session);
    invalidate(None);
    Ok(())
}

pub unsafe extern "win64" fn SetConsoleLocalEUDC(
    handle: HANDLE,
    code: u16,
    size: u32,
    src: *const u8,
) -> BOOL {
    register(handle, code, unpack(size), src)
        .map(|_| TRUE)
        .unwrap_or_else(fail)
}

pub(super) fn invalidate(buffer: Option<&ScreenRef>) {
    let hwnd = {
        let Ok(session) = attached() else { return };
        if session.data.window.0 == 0 {
            return;
        }
        let active = session.data.active();
        if buffer.is_some_and(|b| !Arc::ptr_eq(b, &active))
            || active.lock().unwrap().graphics.is_some()
        {
            return;
        }
        session.data.window.0 as HWND
    };
    let saved = teb::last_error();
    unsafe {
        window::InvalidateRect(hwnd, ptr::null(), FALSE);
    }
    teb::set_last_error(saved);
}

struct Run {
    rect: gdi::GdiRect,
    unit: u16,
    fg: u32,
    bg: u32,
    glyph: Option<Arc<Glyph>>,
    half: i32,
}

// Snapshot only visible cells. No USER or GDI calls under a console lock.
fn snapshot(
    hwnd: HWND,
    clip: gdi::GdiRect,
    fonts: &[ConsoleFont; 2],
) -> Option<(usize, [i32; 2], Vec<Run>)> {
    let session = attached().ok()?;
    if session.data.window.0 != hwnd as usize {
        return None;
    }
    let active = session.data.active();
    let screen = active.lock().unwrap();
    if screen.graphics.is_some() {
        return None;
    }
    let [w, h] = fonts.get(screen.font)?.cell;
    let [left, top, right, bottom] = screen.window;
    let cols = (right - left + 1).min(clip.right.saturating_sub(1) / w + 1);
    let rows = (bottom - top + 1).min(clip.bottom.saturating_sub(1) / h + 1);
    let x0 = clip.left.max(0) / w;
    let y0 = clip.top.max(0) / h;
    if cols <= x0 || rows <= y0 || (cols - x0) * (rows - y0) > 65536 {
        return None;
    }
    let local = session.data.vdm.is_some() && session.out_cp == 932;
    let mut runs: Vec<Run> = Vec::new();
    for row in y0..rows {
        for col in x0..cols {
            let x = left + col;
            let y = top + row;
            if !screen.in_bounds([x, y]) {
                return None;
            }
            let i = screen.index(x, y);
            let [unit, attr] = screen.cells.get(i).copied().unwrap_or(BLANK);
            let mut fg = screen.colors[(attr & 15) as usize];
            let mut bg = screen.colors[((attr >> 4) & 15) as usize];
            if attr & 0x4000 != 0 {
                std::mem::swap(&mut fg, &mut bg);
            }
            let pair = match attr & DBCS {
                LEADING if x + 1 < screen.width => Some((i + 1, TRAILING, 0)),
                TRAILING if x > 0 => Some((i - 1, LEADING, 1)),
                _ => None,
            };
            let mut half = 0;
            let glyph = if local {
                pair.and_then(|(j, flag, side)| {
                    let &[other, flags] = screen.cells.get(j)?;
                    if unit != other || flags & DBCS != flag {
                        return None;
                    }
                    half = side;
                    session.data.eudc.fit(unit, [2 * w, h])
                })
            } else {
                None
            };
            let rect = gdi::GdiRect {
                left: col * w,
                top: row * h,
                right: (col + 1) * w,
                bottom: (row + 1) * h,
            };
            let unit = if unit == 0 || (attr & DBCS == TRAILING && glyph.is_none()) {
                32
            } else {
                unit
            };
            if unit == 32 && glyph.is_none() {
                if let Some(last) = runs.last_mut() {
                    if last.unit == 32 && last.bg == bg && last.rect.top == rect.top {
                        last.rect.right = rect.right;
                        continue;
                    }
                }
            }
            runs.push(Run {
                rect,
                unit,
                fg,
                bg,
                glyph,
                half,
            });
        }
    }
    Some((screen.font, [w, h], runs))
}

impl Glyph {
    fn ink(&self, x: i32, y: i32, [w, h]: [i32; 2]) -> bool {
        let [sx, sy] = self.size;
        let x = x * sx / w;
        let y = if self.size == [16, 16] && [w, h] == [16, 18] {
            if y >= 16 {
                return false;
            }
            y
        } else {
            y * sy / h
        };
        self.bits[(y * ((sx + 7) / 8) + x / 8) as usize] & (0x80 >> (x % 8)) != 0
    }
}

pub(super) unsafe fn paint(hwnd: HWND, dc: usize) {
    let mut clip = gdi::GdiRect::default();
    if gdi::GetClipBox(dc, &mut clip) <= 1 {
        return;
    }
    let Ok(fonts) = console_fonts() else { return };
    let Some((font, [w, h], runs)) = snapshot(hwnd, clip, fonts) else {
        return;
    };
    let saved = gdi::SaveDC(dc);
    if saved == 0 {
        return;
    }
    gdi::SelectObject(dc, gdi::GetStockObject([16, 10][font]));
    gdi::SetTextAlign(dc, 0);
    let mut pixels = vec![0u32; (w * h) as usize];
    let mut bmi = [0u32; 10];
    bmi[..4].copy_from_slice(&[40, w as u32, (-h) as u32, 1 | (32 << 16)]);
    for run in runs {
        let r = run.rect;
        if let Some(glyph) = run.glyph {
            for y in 0..h {
                for x in 0..w {
                    let color = if glyph.ink(run.half * w + x, y, [2 * w, h]) {
                        run.fg
                    } else {
                        run.bg
                    };
                    pixels[(y * w + x) as usize] = 0xff00_0000 | (color.swap_bytes() >> 8);
                }
            }
            gdi::SetDIBitsToDevice(
                dc,
                r.left,
                r.top,
                w as u32,
                h as u32,
                0,
                0,
                0,
                h as u32,
                pixels.as_ptr().cast(),
                bmi.as_ptr().cast(),
                0,
            );
        } else {
            gdi::SetTextColor(dc, run.fg);
            gdi::SetBkColor(dc, run.bg);
            // ETO_CLIPPED | ETO_OPAQUE, including blank runs.
            gdi::ExtTextOutW(
                dc,
                r.left,
                r.top,
                6,
                &r,
                &run.unit,
                (run.unit != 32) as u32,
                ptr::null(),
            );
        }
    }
    gdi::RestoreDC(dc, saved);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_ranges_and_vdm_font_selection() {
        assert!(parse_ranges("E010-E000").is_none());
        assert!(parse_ranges("E000-E001,garbage").is_none());
        let mut local = LocalFonts {
            ranges: parse_ranges("E000-E001, E010-E011").unwrap(),
            ..Default::default()
        };
        let make = |size| Glyph {
            size,
            bits: vec![0x80; 32],
        };
        assert!(local.update(0xe002, make([8, 1])).is_err());
        local.update(0xe010, make([16, 16])).unwrap();
        local.update(0xe010, make([16, 17])).unwrap();
        let glyph = local.fit(0xe010, [16, 18]).unwrap();
        assert_eq!(glyph.size, [16, 16]);
        assert!(glyph.ink(8, 15, [16, 18]));
        assert!(!glyph.ink(8, 16, [16, 18]));
        local.update(0xe010, make([0, 0])).unwrap();
        assert_eq!(local.count, 0);
        assert!(local.fit(0xe010, [16, 16]).is_none());
    }
}
