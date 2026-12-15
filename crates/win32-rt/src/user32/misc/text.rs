//! DrawText parameter handling and tab stops adapted from Wine 12.0-rc2
//! dlls/user32/text.c. Copyright 1993, 1994 Alexandre Julliard and
//! 2002 Bill Medland. LGPL-2.1-or-later.

use super::{
    measure_u16_width, wrap_paragraph_wordbreak, DT_CALCRECT, DT_NOPREFIX, DT_SINGLELINE,
    DT_WORDBREAK,
};
use crate::misc::gdi32;
use crate::types::*;
use crate::user32::{e, set_error, RECT};

const DT_EXPANDTABS: u32 = 0x40;
const DT_TABSTOP: u32 = 0x80;
const DT_NOCLIP: u32 = 0x100;
const DT_EXTERNALLEADING: u32 = 0x200;
const DT_PATH_ELLIPSIS: u32 = 0x4000;
const DT_END_ELLIPSIS: u32 = 0x8000;
const DT_MODIFYSTRING: u32 = 0x10000;
const DT_WORD_ELLIPSIS: u32 = 0x40000;

struct Segment<'a> {
    x: i32,
    width: i32,
    text: &'a [u16],
}

struct TabStops {
    count: usize,
    positions: *const i32,
    origin: i32,
    interval: i32,
}

fn coordinate(v: i64) -> i32 {
    v.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

impl TabStops {
    // Positive stops align the left edge, negative stops the right. A sole
    // explicit stop is a repeating interval. Larger tables fall back to the
    // current font's default interval once the last stop is passed.
    unsafe fn next(&self, x: i32, n: usize, width: i32, index: &mut usize) -> i32 {
        let origin = self.origin as i64;
        let cursor = x as i64 - origin;
        while self.count.saturating_sub(*index) >= n {
            let first = self.positions.add(*index).read_unaligned() as i64;
            if first.abs() > cursor {
                let stop = self.positions.add(*index + n - 1).read_unaligned() as i64;
                if stop >= 0 {
                    return coordinate(origin + stop);
                }
                if -stop - width as i64 > cursor {
                    return coordinate(origin - stop - width as i64);
                }
            }
            *index += 1;
        }
        let interval = (self.interval as i64).abs();
        if interval == 0 {
            return x;
        }
        let advance = if self.interval < 0 { width as i64 } else { 0 };
        let next = ((cursor + advance) / interval + n as i64) * interval;
        coordinate(origin + next - advance)
    }

    unsafe fn layout<'a>(
        &self,
        hdc: usize,
        text: &'a [u16],
        start: i32,
    ) -> Option<(i32, Vec<Segment<'a>>)> {
        let mut segments = Vec::new();
        let (mut x, mut i, mut index) = (start, 0, 0);
        while i < text.len() {
            let before = i;
            while i < text.len() && text[i] == 9 {
                i += 1;
            }
            let tabs = i - before;
            let first = i;
            while i < text.len() && text[i] != 9 {
                i += 1;
            }
            let run = &text[first..i];
            let width = measure_u16_width(hdc, run)?;
            if tabs != 0 {
                x = self.next(x, tabs, width, &mut index);
            }
            segments.push(Segment {
                x,
                width,
                text: run,
            });
            x = x.saturating_add(width);
        }
        Some((x, segments))
    }
}

unsafe fn string_units(text: *const u8, count: i32, wide: bool) -> Vec<u16> {
    let limit = if count < 0 {
        usize::MAX
    } else {
        count as usize
    };
    if wide {
        crate::strings::read_wide_units_z(text.cast(), limit)
    } else {
        crate::strings::read_ansi_len(text, limit)
            .encode_utf16()
            .collect()
    }
}

unsafe fn tabbed(
    dc: usize,
    x: i32,
    y: i32,
    text: *const u8,
    count: i32,
    stops: i32,
    positions: *const i32,
    origin: i32,
    wide: bool,
    paint: bool,
) -> u32 {
    if text.is_null() || count <= 0 {
        return 0;
    }
    let mut metrics = gdi32::TEXTMETRICW::default();
    if gdi32::GetTextMetricsW(dc, &mut metrics) == FALSE {
        return 0;
    }
    let units = if wide {
        crate::strings::read_wide_slice(text.cast(), count as usize)
    } else {
        let bytes = std::slice::from_raw_parts(text, count as usize);
        String::from_utf8_lossy(bytes).encode_utf16().collect()
    };
    let count = if positions.is_null() {
        0
    } else {
        stops.max(0) as usize
    };
    let tabs = TabStops {
        count: if count == 1 { 0 } else { count },
        positions,
        origin,
        interval: if count == 1 {
            positions.read_unaligned()
        } else {
            metrics.tmAveCharWidth.saturating_mul(8)
        },
    };
    let Some((end, segments)) = tabs.layout(dc, &units, x) else {
        return 0;
    };
    if paint {
        let flags = if gdi32::GetBkMode(dc) == 2 { 2 } else { 0 }; // ETO_OPAQUE
        let mut left = x;
        for run in segments {
            let right = run.x.saturating_add(run.width);
            let area = gdi32::GdiRect {
                left,
                top: y,
                right,
                bottom: y.saturating_add(metrics.tmHeight),
            };
            if gdi32::ExtTextOutW(
                dc,
                run.x,
                y,
                flags,
                &area,
                run.text.as_ptr(),
                run.text.len() as u32,
                std::ptr::null(),
            ) == FALSE
            {
                return 0;
            }
            left = right;
        }
    }
    ((metrics.tmHeight as u32) << 16) | (end.wrapping_sub(x) as u32 & 0xffff)
}

pub unsafe extern "win64" fn TabbedTextOutW(
    dc: usize,
    x: i32,
    y: i32,
    text: LPCWSTR,
    len: i32,
    stops: i32,
    pos: *const i32,
    origin: i32,
) -> i32 {
    tabbed(dc, x, y, text.cast(), len, stops, pos, origin, true, true) as i32
}
pub unsafe extern "win64" fn TabbedTextOutA(
    dc: usize,
    x: i32,
    y: i32,
    text: LPCSTR,
    len: i32,
    stops: i32,
    pos: *const i32,
    origin: i32,
) -> i32 {
    tabbed(dc, x, y, text, len, stops, pos, origin, false, true) as i32
}
pub unsafe extern "win64" fn GetTabbedTextExtentW(
    dc: usize,
    text: LPCWSTR,
    len: i32,
    stops: i32,
    pos: *const i32,
) -> u32 {
    tabbed(dc, 0, 0, text.cast(), len, stops, pos, 0, true, false)
}
pub unsafe extern "win64" fn GetTabbedTextExtentA(
    dc: usize,
    text: LPCSTR,
    len: i32,
    stops: i32,
    pos: *const i32,
) -> u32 {
    tabbed(dc, 0, 0, text, len, stops, pos, 0, false, false)
}

unsafe fn ellipsify(dc: usize, text: &[u16], width: i32, path: bool) -> Option<Vec<u16>> {
    let split = if path {
        text.iter()
            .rposition(|&c| c == b'\\' as u16 || c == b'/' as u16)
            .unwrap_or(text.len())
    } else {
        text.len()
    };
    let build = |n: usize| {
        let mut result = text[..n].to_vec();
        result.extend_from_slice(&[b'.' as u16; 3]);
        result.extend_from_slice(&text[split..]);
        result
    };
    let mut lower = 0;
    let mut upper = split;
    while lower < upper {
        let mid = lower + (upper - lower).div_ceil(2);
        if measure_u16_width(dc, &build(mid))? <= width {
            lower = mid;
        } else {
            upper = mid - 1;
        }
    }
    if lower != 0 && (0xd800..=0xdbff).contains(&text[lower - 1]) {
        lower -= 1;
    }
    Some(build(lower))
}

fn split_lines(raw: Vec<u16>, format: u32) -> Vec<Vec<u16>> {
    let mut units = Vec::with_capacity(raw.len());
    let mut src = raw.into_iter().peekable();
    while let Some(ch) = src.next() {
        if ch == b'&' as u16 && format & DT_NOPREFIX == 0 {
            if src.peek() == Some(&ch) {
                src.next();
            } else {
                continue;
            }
        }
        units.push(ch);
    }
    if format & DT_SINGLELINE != 0 {
        return vec![units];
    }
    let mut lines = Vec::new();
    let mut cur = Vec::new();
    let mut iter = units.into_iter().peekable();
    while let Some(ch) = iter.next() {
        if ch == 13 || ch == 10 {
            lines.push(std::mem::take(&mut cur));
            if ch == 13 && iter.peek() == Some(&10) {
                iter.next();
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() || lines.is_empty() {
        lines.push(cur);
    }
    lines
}

unsafe fn draw(
    dc: usize,
    text: *const u8,
    count: i32,
    rect: *mut RECT,
    mut format: u32,
    params: *mut u8,
    wide: bool,
    extended: bool,
    caption: bool,
) -> i32 {
    if dc == 0 || rect.is_null() || text.is_null() || count < -1 {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    let mut metrics = gdi32::TEXTMETRICW::default();
    if gdi32::GetTextMetricsW(dc, &mut metrics) == FALSE {
        return 0;
    }
    let mut tab_len = 8;
    let (mut left, mut right) = (0, 0);
    if !extended && format & DT_TABSTOP != 0 {
        let chars = (format >> 8) as i32 & 0xff;
        if chars != 0 {
            tab_len = chars;
        }
        format &= !0xff00;
    }
    if !params.is_null() {
        if params.cast::<u32>().read_unaligned() != 20 {
            set_error(e::INVALID_PARAMETER);
            return 0;
        }
        if format & DT_TABSTOP != 0 {
            let n = params.add(4).cast::<i32>().read_unaligned();
            if n > 0 {
                tab_len = n;
            }
        }
        left = params.add(8).cast::<i32>().read_unaligned();
        right = params.add(12).cast::<i32>().read_unaligned();
        params.add(16).cast::<u32>().write_unaligned(0);
    }
    let height = if format & DT_EXTERNALLEADING != 0 {
        metrics.tmHeight.saturating_add(metrics.tmExternalLeading)
    } else {
        metrics.tmHeight
    };
    let mut rc = rect.read_unaligned();
    let raw = string_units(text, count, wide);
    if raw.is_empty() {
        if count == 0 {
            return if wide { height } else { 0 };
        }
        if format & DT_CALCRECT != 0 {
            rc.right = rc.left;
            rc.bottom = if format & DT_SINGLELINE != 0 {
                rc.top.saturating_add(height)
            } else {
                rc.top
            };
            rect.write_unaligned(rc);
        }
        return height;
    }
    let processed = raw.len();
    let mut lines = split_lines(raw, format);
    let inner_left = rc.left.saturating_add(left);
    let inner_right = rc.right.saturating_sub(right);
    let available = inner_right.saturating_sub(inner_left);
    if format & (DT_WORDBREAK | DT_SINGLELINE) == DT_WORDBREAK && available > 0 {
        let mut wrapped = Vec::with_capacity(lines.len());
        for para in &lines {
            let Some(mut parts) = wrap_paragraph_wordbreak(dc, para, available) else {
                return 0;
            };
            wrapped.append(&mut parts);
        }
        lines = wrapped;
    }
    let tabs = TabStops {
        count: 0,
        positions: std::ptr::null(),
        origin: 0,
        interval: metrics.tmAveCharWidth.saturating_mul(tab_len),
    };
    let mut widest = 0;
    let mut total = 0i32;
    let mut changed = false;
    for line in &mut lines {
        if format & (DT_PATH_ELLIPSIS | DT_END_ELLIPSIS | DT_WORD_ELLIPSIS) != 0 {
            for (mask, path) in [
                (DT_PATH_ELLIPSIS, true),
                (DT_END_ELLIPSIS | DT_WORD_ELLIPSIS, false),
            ] {
                if format & mask != 0 && measure_u16_width(dc, line).is_some_and(|w| w > available)
                {
                    let Some(shortened) = ellipsify(dc, line, available, path) else {
                        return 0;
                    };
                    *line = shortened;
                    changed = true;
                }
            }
        }
        let (width, segments) = if format & DT_EXPANDTABS != 0 {
            let Some(layout) = tabs.layout(dc, line, 0) else {
                return 0;
            };
            layout
        } else {
            let Some(width) = measure_u16_width(dc, line) else {
                return 0;
            };
            (
                width,
                vec![Segment {
                    x: 0,
                    width,
                    text: line,
                }],
            )
        };
        widest = widest.max(width);
        if format & DT_CALCRECT == 0 {
            let x = if format & 1 != 0 {
                coordinate((inner_left as i64 + inner_right as i64 - width as i64) / 2)
            } else if format & 2 != 0 {
                inner_right.saturating_sub(width)
            } else {
                inner_left
            };
            let y = if format & DT_SINGLELINE != 0 && format & 4 != 0 {
                coordinate((rc.top as i64 + rc.bottom as i64 - height as i64) / 2)
            } else if format & DT_SINGLELINE != 0 && format & 8 != 0 {
                rc.bottom.saturating_sub(height)
            } else {
                rc.top.saturating_add(total)
            };
            for segment in segments {
                if caption || format & DT_EXPANDTABS != 0 || x < rc.left || y < rc.top {
                    let clip = if format & DT_NOCLIP != 0 { 0 } else { 4 }; // ETO_CLIPPED
                    // xxxDrawCaptionTemp (win32kfull 26100, 12305/12353)
                    // selects xxxClientExtTextOutW or GreExtTextOutW. The
                    // latter emits logical glyphs without client bidi shaping.
                    let language = if caption && !crate::misc::win32u::caption_uses_lpk() {
                        0x1000 // ETO_IGNORELANGUAGE
                    } else {
                        0
                    };
                    let area = gdi32::GdiRect {
                        left: rc.left,
                        top: rc.top,
                        right: rc.right,
                        bottom: rc.bottom,
                    };
                    if gdi32::ExtTextOutW(
                        dc,
                        x.saturating_add(segment.x),
                        y,
                        clip | language,
                        &area,
                        segment.text.as_ptr(),
                        segment.text.len() as u32,
                        std::ptr::null(),
                    ) == FALSE
                    {
                        return 0;
                    }
                    continue;
                }
                let string = String::from_utf16_lossy(segment.text);
                let run = [(string.as_str(), segment.width, height)];
                if !gdi32::draw_text_lines(
                    dc,
                    &run,
                    x.saturating_add(segment.x),
                    y,
                    rc.right,
                    rc.bottom,
                    format & !0xf,
                ) {
                    return 0;
                }
            }
        }
        total = total.saturating_add(height);
    }
    if format & DT_CALCRECT != 0 {
        rc.right = inner_left.saturating_add(widest).saturating_add(right);
        rc.bottom = rc.top.saturating_add(total);
        rect.write_unaligned(rc);
    }
    if !params.is_null() {
        params
            .add(16)
            .cast::<u32>()
            .write_unaligned(processed as u32);
    }
    if changed && format & DT_MODIFYSTRING != 0 {
        // Win32 requires the caller to reserve four extra code units. Never
        // let multiple ellipsized lines expand beyond that total.
        let mut modified = lines.join(&[13u16, 10][..]);
        if wide && modified.len() <= processed + 3 {
            modified.push(0);
            std::ptr::copy_nonoverlapping(
                modified.as_ptr().cast::<u8>(),
                text.cast_mut(),
                modified.len() * 2,
            );
        } else if !wide {
            let modified = String::from_utf16_lossy(&modified);
            let bytes = if count < 0 {
                crate::strings::cstr_slice(text).len()
            } else {
                count as usize
            };
            if modified.len() <= bytes + 3 {
                std::ptr::copy_nonoverlapping(modified.as_ptr(), text.cast_mut(), modified.len());
                text.cast_mut().add(modified.len()).write(0);
            }
        }
    }
    total
}

pub(super) unsafe fn draw_caption_text(
    dc: usize, text: LPCWSTR, count: i32, rect: *mut RECT, format: u32,
) -> i32 {
    draw(dc, text.cast(), count, rect, format, std::ptr::null_mut(), true, false, true)
}

pub unsafe extern "win64" fn DrawTextW(
    dc: usize,
    text: LPCWSTR,
    count: i32,
    rect: *mut RECT,
    format: u32,
) -> i32 {
    draw(
        dc,
        text.cast(),
        count,
        rect,
        format,
        std::ptr::null_mut(),
        true,
        false,
        false,
    )
}
pub unsafe extern "win64" fn DrawTextA(
    dc: usize,
    text: LPCSTR,
    count: i32,
    rect: *mut RECT,
    format: u32,
) -> i32 {
    draw(
        dc,
        text,
        count,
        rect,
        format,
        std::ptr::null_mut(),
        false,
        false,
        false,
    )
}
pub unsafe extern "win64" fn DrawTextExW(
    dc: usize,
    text: LPWSTR,
    count: i32,
    rect: *mut RECT,
    format: u32,
    params: *mut u8,
) -> i32 {
    draw(dc, text.cast(), count, rect, format, params, true, true, false)
}
pub unsafe extern "win64" fn DrawTextExA(
    dc: usize,
    text: LPSTR,
    count: i32,
    rect: *mut RECT,
    format: u32,
    params: *mut u8,
) -> i32 {
    draw(dc, text, count, rect, format, params, false, true, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabbed_extents_use_repeating_and_right_aligned_stops() {
        unsafe {
            let dc = gdi32::CreateCompatibleDC(0);
            let text = [9u16, 9, 65];
            let width = measure_u16_width(dc, &text[2..]).unwrap();
            let mut stops = [0u8; 9];
            let p = stops.as_mut_ptr().add(1).cast::<i32>();
            p.write_unaligned(32);
            p.add(1).write_unaligned(-80);
            let extent = GetTabbedTextExtentW(dc, text.as_ptr(), 3, 1, p);
            assert_eq!((extent & 0xffff) as i32, 64 + width);
            assert!(extent >> 16 > 0);
            assert_eq!(
                GetTabbedTextExtentA(dc, b"\t\tA".as_ptr(), 3, 2, p) & 0xffff,
                80
            );
            assert_eq!(GetTabbedTextExtentW(dc, std::ptr::null(), 3, 1, p), 0);
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn draw_text_params_are_unaligned_and_only_length_is_output() {
        unsafe {
            let dc = gdi32::CreateCompatibleDC(0);
            let mut params = [0u8; 22];
            let p = params.as_mut_ptr().add(1);
            p.cast::<u32>().write_unaligned(20);
            p.add(8).cast::<i32>().write_unaligned(9);
            p.add(12).cast::<i32>().write_unaligned(7);
            let mut label = *b"Hello\0";
            let mut padded = RECT::new(5, 8, 100, 100);
            let mut plain = padded;
            let fmt = DT_CALCRECT | DT_SINGLELINE;
            let h = DrawTextA(dc, label.as_ptr(), -1, &mut plain, fmt);
            assert!(h > 0);
            assert_eq!(
                DrawTextExA(dc, label.as_mut_ptr(), -1, &mut padded, fmt, p),
                h
            );
            assert_eq!(padded.right, plain.right + 16);
            assert_eq!(padded.bottom, plain.bottom);
            assert_eq!(p.add(16).cast::<u32>().read_unaligned(), 5);
            assert_eq!((params[0], params[21]), (0, 0));
            p.cast::<u32>().write_unaligned(19);
            let before = padded;
            assert_eq!(
                DrawTextExA(dc, label.as_mut_ptr(), -1, &mut padded, fmt, p),
                0
            );
            assert_eq!(padded, before);
            let mut caption = *b"long_example_text\0\0\0\0\0";
            let mut rc = RECT::new(0, 0, 42, 32);
            let flags = fmt | DT_MODIFYSTRING | DT_END_ELLIPSIS;
            assert!(
                DrawTextExA(
                    dc,
                    caption.as_mut_ptr(),
                    -1,
                    &mut rc,
                    flags,
                    std::ptr::null_mut()
                ) > 0
            );
            assert!(crate::strings::from_ansi(caption.as_ptr()).ends_with("..."));
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
        }
    }
}
