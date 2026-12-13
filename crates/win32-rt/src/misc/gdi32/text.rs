// GDI text handling. Semantics adapted from Wine 12.0-rc2 dlls/gdi32/text.c
// and dlls/win32u/font.c. Copyright 1993 Alexandre Julliard, 1997 Alex
// Korobka, 2002-2003 Shachar Shemesh, 2007 Maarten Lankhorst,
// 2010 CodeWeavers, Aric Stewart. LGPL-2.1-or-later.
use super::*;

const ETO_OPAQUE: u32 = 0x0002;
const ETO_CLIPPED: u32 = 0x0004;
const ETO_GLYPH_INDEX: u32 = 0x0010;
const ETO_PDY: u32 = 0x2000;
const MAX_EXT_TEXT: u32 = 8192;

fn selected_font(hdc: usize) -> Option<(FontData, i32)> {
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return None;
    };
    Some((resolve_font(&m, dc.font), dc.char_extra))
}

fn bad_parameter() -> BOOL {
    crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
    FALSE
}

pub unsafe extern "win64" fn GetTextCharacterExtra(hdc: usize) -> i32 {
    dc_attr(hdc, i32::MIN, |dc| dc.char_extra)
}

pub unsafe extern "win64" fn SetTextCharacterExtra(hdc: usize, extra: i32) -> i32 {
    change_dc_attr(hdc, i32::MIN, |dc| {
        std::mem::replace(&mut dc.char_extra, extra)
    })
}

pub unsafe extern "win64" fn GetTextFaceW(hdc: usize, count: i32, name: *mut u16) -> i32 {
    let Some((font, _)) = selected_font(hdc) else {
        return 0;
    };
    let units: Vec<_> = font.face.encode_utf16().collect();
    if name.is_null() {
        return units.len() as i32 + 1;
    }
    if count <= 0 {
        return 0;
    }
    let n = units.len().min(count as usize - 1);
    for (i, &u) in units[..n].iter().enumerate() {
        name.add(i).write_unaligned(u);
    }
    name.add(n).write_unaligned(0);
    n as i32 + 1
}

pub unsafe extern "win64" fn GetTextFaceA(hdc: usize, count: i32, name: *mut u8) -> i32 {
    let Some((font, _)) = selected_font(hdc) else {
        return 0;
    };
    let bytes = crate::strings::encode_cp(1252, &font.face);
    if name.is_null() {
        return bytes.len() as i32 + 1;
    }
    if count <= 0 {
        return 0;
    }
    let n = bytes.len().min(count as usize - 1);
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), name, n);
    name.add(n).write(0);
    // Unlike GetTextFaceW, the ANSI copy count excludes the terminating NUL.
    n as i32
}

unsafe fn char_widths(
    hdc: usize,
    first: u32,
    last: u32,
    ansi: bool,
    floats: bool,
    out: *mut i32,
) -> BOOL {
    if out.is_null() || first > last || last > if ansi { 255 } else { 65535 } {
        return bad_parameter();
    }
    if !guest_buffer(out, (last - first + 1) as usize, true) {
        return bad_parameter();
    }
    let Some((font, _)) = selected_font(hdc) else {
        return FALSE;
    };
    let mono = font.is_monospace();
    for (i, c) in (first..=last).enumerate() {
        let ch = if ansi && (0x80..0xa0).contains(&c) {
            crate::strings::decode_cp(1252, &[c as u8])
                .ok()
                .and_then(|s| s.chars().next())
        } else {
            char::from_u32(c)
        }
        .unwrap_or(char::REPLACEMENT_CHARACTER);
        let width = rounded_width(&font, mono, char_width_hundredths(ch, mono));
        out.add(i).write_unaligned(if floats {
            (width as f32).to_bits() as i32
        } else {
            width
        });
    }
    TRUE
}

pub(in crate::misc) unsafe fn character_list_widths(
    hdc: usize,
    chars: *const u16,
    count: u32,
    floats: bool,
    widths: *mut i32,
) -> BOOL {
    if !guest_buffer(chars, count as usize, false) || !guest_buffer(widths, count as usize, true) {
        return bad_parameter();
    }
    let Some((font, _)) = selected_font(hdc) else {
        return FALSE;
    };
    let mono = font.is_monospace();
    for i in 0..count as usize {
        let ch = char::from_u32(chars.add(i).read_unaligned() as u32)
            .unwrap_or(char::REPLACEMENT_CHARACTER);
        let width = rounded_width(&font, mono, char_width_hundredths(ch, mono));
        widths.add(i).write_unaligned(if floats {
            (width as f32).to_bits() as i32
        } else {
            width
        });
    }
    TRUE
}

pub unsafe extern "win64" fn GetCharWidth32W(
    hdc: usize,
    first: u32,
    last: u32,
    widths: *mut i32,
) -> BOOL {
    char_widths(hdc, first, last, false, false, widths)
}
pub unsafe extern "win64" fn GetCharWidth32A(
    hdc: usize,
    first: u32,
    last: u32,
    widths: *mut i32,
) -> BOOL {
    char_widths(hdc, first, last, true, false, widths)
}
pub unsafe extern "win64" fn GetCharWidthW(
    hdc: usize,
    first: u32,
    last: u32,
    widths: *mut i32,
) -> BOOL {
    GetCharWidth32W(hdc, first, last, widths)
}
pub unsafe extern "win64" fn GetCharWidthA(
    hdc: usize,
    first: u32,
    last: u32,
    widths: *mut i32,
) -> BOOL {
    GetCharWidth32A(hdc, first, last, widths)
}
pub unsafe extern "win64" fn GetCharWidthFloatW(
    hdc: usize,
    first: u32,
    last: u32,
    widths: *mut f32,
) -> BOOL {
    char_widths(hdc, first, last, false, true, widths.cast())
}
pub unsafe extern "win64" fn GetCharWidthFloatA(
    hdc: usize,
    first: u32,
    last: u32,
    widths: *mut f32,
) -> BOOL {
    char_widths(hdc, first, last, true, true, widths.cast())
}

fn ansi_char(b: u8) -> char {
    static CP1252: OnceLock<[char; 256]> = OnceLock::new();
    CP1252.get_or_init(|| {
        std::array::from_fn(|i| {
            crate::strings::decode_cp(1252, &[i as u8])
                .ok()
                .and_then(|s| s.chars().next())
                .unwrap_or(char::REPLACEMENT_CHARACTER)
        })
    })[b as usize]
}

fn extent_buffers<T>(
    text: *const T,
    count: i32,
    fit: *mut i32,
    widths: *mut i32,
    size: *mut SIZE,
) -> bool {
    count >= 0
        && guest_buffer(text, count as usize, false)
        && guest_buffer(size, 1, true)
        && (widths.is_null() || guest_buffer(widths, count as usize, true))
        && (fit.is_null() || guest_buffer(fit, 1, true))
}

unsafe fn ansi_text(text: LPCSTR, count: usize) -> String {
    if count == 0 {
        return String::new();
    }
    crate::strings::decode_cp(1252, std::slice::from_raw_parts(text, count)).unwrap_or_default()
}

// Compute cumulative positions before rounding so individual advances always
// sum to the width reported by GetTextExtentPoint32, including bold fonts.
fn text_positions(
    font: &FontData,
    extra: i32,
    text: impl Iterator<Item = char>,
    mut emit: impl FnMut(usize, i32),
) -> SIZE {
    let mono = font.is_monospace();
    let mut total = 0i64;
    let mut width = 0;
    let mut index = 0usize;
    for ch in text {
        total += char_width_hundredths(ch, mono);
        let natural = rounded_width(font, mono, total);
        for _ in 0..ch.len_utf16() {
            width = natural.saturating_add(extra.saturating_mul(index as i32 + 1));
            emit(index, width);
            index += 1;
        }
    }
    SIZE {
        cx: width,
        cy: font_height(font),
    }
}

unsafe fn extent(
    hdc: usize,
    text: impl Iterator<Item = char>,
    maximum: i32,
    fit: *mut i32,
    widths: *mut i32,
    size: *mut SIZE,
) -> BOOL {
    let Some((font, extra)) = selected_font(hdc) else {
        return FALSE;
    };
    let mut nfit = 0;
    let measured = text_positions(&font, extra, text, |i, pos| {
        if !widths.is_null() {
            widths.add(i).write_unaligned(pos);
        }
        if nfit == i && pos as u32 <= maximum as u32 {
            nfit += 1;
        }
    });
    if !fit.is_null() {
        fit.write_unaligned(nfit as i32);
    }
    size.write_unaligned(measured);
    TRUE
}

pub unsafe extern "win64" fn GetTextExtentExPointW(
    hdc: usize,
    text: LPCWSTR,
    count: i32,
    maximum: i32,
    fit: *mut i32,
    widths: *mut i32,
    size: *mut SIZE,
) -> BOOL {
    if !extent_buffers(text, count, fit, widths, size) {
        return bad_parameter();
    }
    let chars = char::decode_utf16((0..count as usize).map(|i| text.add(i).read_unaligned()))
        .map(|ch| ch.unwrap_or(char::REPLACEMENT_CHARACTER));
    extent(hdc, chars, maximum, fit, widths, size)
}

pub unsafe extern "win64" fn GetTextExtentExPointA(
    hdc: usize,
    text: LPCSTR,
    count: i32,
    maximum: i32,
    fit: *mut i32,
    widths: *mut i32,
    size: *mut SIZE,
) -> BOOL {
    if !extent_buffers(text, count, fit, widths, size) {
        return bad_parameter();
    }
    let chars = (0..count as usize).map(|i| ansi_char(text.add(i).read()));
    extent(hdc, chars, maximum, fit, widths, size)
}

pub unsafe extern "win64" fn ExtTextOutA(
    hdc: usize,
    x: i32,
    y: i32,
    options: u32,
    rect: *const GdiRect,
    text: LPCSTR,
    count: u32,
    dx: *const i32,
) -> BOOL {
    if options & ETO_GLYPH_INDEX != 0 {
        return ExtTextOutW(hdc, x, y, options, rect, text.cast(), count, dx);
    }
    if count > MAX_EXT_TEXT || !guest_buffer(text, count as usize, false) {
        return bad_parameter();
    }
    let units: Vec<_> = ansi_text(text, count as usize).encode_utf16().collect();
    ExtTextOutW(
        hdc,
        x,
        y,
        options,
        rect,
        units.as_ptr(),
        units.len() as u32,
        dx,
    )
}

fn device_rect(dc: &DcState, r: GdiRect) -> GdiRect {
    let a = dc.device_point(POINT {
        x: r.left,
        y: r.top,
    });
    let b = dc.device_point(POINT {
        x: r.right,
        y: r.bottom,
    });
    GdiRect {
        left: a.x.min(b.x),
        top: a.y.min(b.y),
        right: a.x.max(b.x),
        bottom: a.y.max(b.y),
    }
}

fn intersect(a: GdiRect, b: GdiRect) -> GdiRect {
    GdiRect {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    }
}

// The caller retains the selected bitmap and intersects the area with its bounds.
unsafe fn background(dc: &DcState, bm: &BitmapData, area: GdiRect) {
    let color = colorref_to_rgba(dc.bk_color);
    for y in area.top..area.bottom {
        for x in area.left..area.right {
            if dc.accepts(x, y) {
                bm.set_rgba(x, y, color);
            }
        }
    }
}

pub unsafe extern "win64" fn ExtTextOutW(
    hdc: usize,
    x: i32,
    y: i32,
    options: u32,
    rect: *const GdiRect,
    text: LPCWSTR,
    count: u32,
    dx: *const i32,
) -> BOOL {
    if count > MAX_EXT_TEXT || !guest_buffer(text, count as usize, false) {
        return bad_parameter();
    }
    let advances = count as usize * if options & ETO_PDY != 0 { 2 } else { 1 };
    if (!dx.is_null() && !guest_buffer(dx, advances, false))
        || (!rect.is_null()
            && options & (ETO_OPAQUE | ETO_CLIPPED) != 0
            && !guest_buffer(rect, 1, false))
    {
        return bad_parameter();
    }
    let (dc, bm, font) = {
        let m = objs().lock().unwrap();
        let Some(Obj::Dc(dc)) = m.get(&hdc) else {
            crate::teb::set_last_error(ERROR_INVALID_HANDLE);
            return FALSE;
        };
        let bm = match m.get(&dc.bitmap) {
            Some(Obj::Bitmap(bm)) => Some(bm.clone()),
            _ => None,
        };
        (dc.state.clone(), bm, resolve_font(&m, dc.font))
    };
    let mut clip = GdiRect {
        left: 0,
        top: 0,
        right: bm.as_ref().map_or(0, |b| b.width as i32),
        bottom: bm.as_ref().map_or(0, |b| b.height as i32),
    };
    if let Some(r) = &dc.clip_rgn {
        clip = intersect(clip, r.extents);
    }
    if options & (ETO_OPAQUE | ETO_CLIPPED) != 0 && !rect.is_null() {
        let r = intersect(clip, device_rect(&dc, rect.read_unaligned()));
        if options & ETO_OPAQUE != 0 {
            if let Some(bm) = bm.as_ref() {
                background(&dc, bm, r);
            }
        }
        if options & ETO_CLIPPED != 0 {
            clip = r;
        }
    }
    if count == 0 {
        return TRUE;
    }
    let units: Vec<_> = (0..count as usize)
        .map(|i| text.add(i).read_unaligned())
        .collect();
    let indexed = options & ETO_GLYPH_INDEX != 0;
    let text = if indexed {
        String::new()
    } else {
        String::from_utf16_lossy(&units)
    };
    let mut positions = Vec::with_capacity(units.len() + 1);
    positions.push(POINT::default());
    if !dx.is_null() {
        let pdy = options & ETO_PDY != 0;
        for i in 0..units.len() {
            let delta = dx.add(if pdy { i * 2 } else { i });
            let p = positions[i];
            positions.push(POINT {
                x: p.x
                    .saturating_add(delta.read_unaligned())
                    .saturating_add(dc.char_extra),
                y: if pdy {
                    p.y.saturating_add(delta.add(1).read_unaligned())
                } else {
                    p.y
                },
            });
        }
    } else if indexed {
        let Some(advances) = glyph_advances(&font, &units) else {
            return FALSE;
        };
        for (i, advance) in advances.into_iter().enumerate() {
            positions.push(POINT {
                x: positions[i]
                    .x
                    .saturating_add(advance)
                    .saturating_add(dc.char_extra),
                y: 0,
            });
        }
    } else {
        text_positions(&font, dc.char_extra, text.chars(), |_, x| {
            positions.push(POINT { x, y: 0 })
        });
    }
    let delta = *positions.last().unwrap();
    let update = dc.text_align & 1 != 0;
    let mut origin = if update {
        dc.current_pos
    } else {
        POINT { x, y }
    };
    match dc.text_align & 6 {
        2 => {
            origin.x = origin.x.saturating_sub(delta.x);
            origin.y = origin.y.saturating_sub(delta.y);
            if update {
                change_dc_attr(hdc, (), |d| d.current_pos = origin);
            }
        }
        6 => {
            origin.x = origin.x.saturating_sub(delta.x / 2);
            origin.y = origin.y.saturating_sub(delta.y / 2);
        }
        _ if update => {
            change_dc_attr(hdc, (), |d| {
                d.current_pos = POINT {
                    x: origin.x.saturating_add(delta.x),
                    y: origin.y.saturating_add(delta.y),
                }
            });
        }
        _ => {}
    }
    let Some(bm) = bm else { return TRUE };
    if clip.left >= clip.right || clip.top >= clip.bottom {
        return TRUE;
    }
    let (height, ascent, ..) = build_text_metric_common(&font);
    origin.y = origin.y.saturating_sub(match dc.text_align & 24 {
        8 => height,
        24 => ascent,
        _ => 0,
    });
    if dc.bk_mode == 2 {
        let r = device_rect(
            &dc,
            GdiRect {
                left: origin.x,
                top: origin.y,
                right: origin.x.saturating_add(delta.x),
                bottom: origin.y.saturating_add(height),
            },
        );
        background(&dc, &bm, intersect(clip, r));
    }
    let mut lines = Vec::new();
    let mut glyphs = Vec::new();
    let mut min_y = clip.bottom;
    let mut max_y = clip.top;
    let mut point = |i: usize| {
        let p = dc.device_point(POINT {
            x: origin.x.saturating_add(positions[i].x),
            y: origin.y.saturating_add(positions[i].y),
        });
        min_y = min_y.min(p.y.saturating_sub(4));
        max_y = max_y.max(p.y.saturating_add(height).saturating_add(4));
        p
    };
    if indexed {
        for (i, &glyph) in units.iter().enumerate() {
            let p = point(i);
            glyphs.push((glyph, p.x, p.y));
        }
    } else if dx.is_null() && dc.char_extra == 0 {
        let p = point(0);
        lines.push((text.as_str(), p.x, p.y, delta.x, height));
    } else {
        let mut i = 0;
        for (start, ch) in text.char_indices() {
            let p = point(i);
            lines.push((&text[start..start + ch.len_utf8()], p.x, p.y, 0, height));
            i += ch.len_utf16();
        }
    }
    min_y = min_y.max(clip.top);
    max_y = max_y.min(clip.bottom);
    if min_y >= max_y {
        return TRUE;
    }
    rasterize_text_coretext(
        &bm,
        &font,
        &lines,
        clip.left,
        min_y,
        clip.right,
        max_y,
        colorref_to_rgba(dc.text_color),
        dc.clip_rgn.as_ref(),
        &glyphs,
    ) as BOOL
}

// Glyph indices and advances must come from the same CoreText font used by
// ETO_GLYPH_INDEX. These entry points are all indexed by UTF-16 code unit.
#[cfg(any(target_os = "macos", target_os = "ios"))]
unsafe fn font_glyphs(font: &FontData, units: &[u16]) -> Option<Vec<u16>> {
    use std::ffi::c_void;
    #[link(name = "CoreText", kind = "framework")]
    extern "C" {
        fn CTFontGetGlyphsForCharacters(
            font: *const c_void,
            chars: *const u16,
            glyphs: *mut u16,
            count: isize,
        ) -> bool;
        fn CFRelease(cf: *const c_void);
    }
    let ct_font = create_text_font(font);
    if ct_font.is_null() {
        return None;
    }
    let mut glyphs = vec![0; units.len()];
    // False means at least one code unit had no glyph. Its output slot is zero.
    CTFontGetGlyphsForCharacters(
        ct_font,
        units.as_ptr(),
        glyphs.as_mut_ptr(),
        units.len() as isize,
    );
    CFRelease(ct_font);
    Some(glyphs)
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
unsafe fn font_glyphs(_font: &FontData, _units: &[u16]) -> Option<Vec<u16>> {
    None
}

// Bound native scratch storage independently of the guest's requested length.
// A high surrogate at the end of a block belongs to the next block.
unsafe fn map_glyphs(
    hdc: usize,
    count: usize,
    out: *mut u16,
    flags: u32,
    read: impl Fn(usize) -> u16,
) -> u32 {
    let Some((font, _)) = selected_font(hdc) else {
        return u32::MAX;
    };
    let mut block = [0u16; 1024];
    let mut at = 0;
    while at < count {
        let mut n = (count - at).min(block.len());
        for (i, u) in block[..n].iter_mut().enumerate() {
            *u = read(at + i);
        }
        if at + n < count && (0xd800..=0xdbff).contains(&block[n - 1]) {
            n -= 1;
        }
        let Some(glyphs) = font_glyphs(&font, &block[..n]) else {
            return u32::MAX;
        };
        for (i, &g) in glyphs.iter().enumerate() {
            out.add(at + i)
                .write_unaligned(if g == 0 && flags & 1 != 0 { 0xffff } else { g });
        }
        at += n;
    }
    count as u32
}

pub unsafe extern "win64" fn GetGlyphIndicesW(
    hdc: usize,
    text: LPCWSTR,
    count: i32,
    out: *mut u16,
    flags: u32,
) -> u32 {
    if count < 0
        || !guest_buffer(text, count as usize, false)
        || !guest_buffer(out, count as usize, true)
    {
        bad_parameter();
        return u32::MAX;
    }
    map_glyphs(hdc, count as usize, out, flags, |i| {
        text.add(i).read_unaligned()
    })
}

pub unsafe extern "win64" fn GetGlyphIndicesA(
    hdc: usize,
    text: LPCSTR,
    count: i32,
    out: *mut u16,
    flags: u32,
) -> u32 {
    if count < 0
        || !guest_buffer(text, count as usize, false)
        || !guest_buffer(out, count as usize, true)
    {
        bad_parameter();
        return u32::MAX;
    }
    map_glyphs(hdc, count as usize, out, flags, |i| {
        ansi_char(text.add(i).read()) as u16
    })
}

unsafe fn for_glyph_advances(
    font: &FontData,
    first: u32,
    glyphs: *const u16,
    count: usize,
    mut emit: impl FnMut(usize, i32),
) -> bool {
    let mut block = [0u16; 1024];
    for at in (0..count).step_by(block.len()) {
        let n = (count - at).min(block.len());
        for (i, glyph) in block[..n].iter_mut().enumerate() {
            *glyph = if glyphs.is_null() {
                (first as usize + at + i) as u16
            } else {
                glyphs.add(at + i).read_unaligned()
            };
        }
        let Some(advances) = glyph_advances(font, &block[..n]) else {
            return false;
        };
        for (i, v) in advances.into_iter().enumerate() {
            emit(at + i, v);
        }
    }
    true
}

pub unsafe extern "win64" fn GetCharWidthI(
    hdc: usize,
    first: u32,
    count: u32,
    glyphs: *const u16,
    widths: *mut i32,
) -> BOOL {
    if widths.is_null()
        || count > i32::MAX as u32
        || !guest_buffer(widths, count as usize, true)
        || if glyphs.is_null() {
            first.saturating_add(count) > 65536
        } else {
            !guest_buffer(glyphs, count as usize, false)
        }
    {
        return bad_parameter();
    }
    let Some((font, _)) = selected_font(hdc) else {
        return FALSE;
    };
    for_glyph_advances(&font, first, glyphs, count as usize, |i, v| {
        widths.add(i).write_unaligned(v)
    }) as BOOL
}

pub unsafe extern "win64" fn GetTextExtentExPointI(
    hdc: usize,
    glyphs: *const u16,
    count: i32,
    maximum: i32,
    fit: *mut i32,
    widths: *mut i32,
    size: *mut SIZE,
) -> BOOL {
    if !extent_buffers(glyphs, count, fit, widths, size) {
        return bad_parameter();
    }
    let Some((font, extra)) = selected_font(hdc) else {
        return FALSE;
    };
    let (mut x, mut nfit) = (0i32, 0);
    if !for_glyph_advances(&font, 0, glyphs, count as usize, |i, v| {
        x = x.saturating_add(v).saturating_add(extra);
        if !widths.is_null() {
            widths.add(i).write_unaligned(x);
        }
        if nfit == i && x as u32 <= maximum as u32 {
            nfit += 1;
        }
    }) {
        return FALSE;
    }
    if !fit.is_null() {
        fit.write_unaligned(nfit as i32);
    }
    size.write_unaligned(SIZE {
        cx: x,
        cy: font_height(&font),
    });
    TRUE
}

pub unsafe extern "win64" fn GetTextExtentPointI(
    hdc: usize,
    glyphs: *const u16,
    count: i32,
    size: *mut SIZE,
) -> BOOL {
    GetTextExtentExPointI(
        hdc,
        glyphs,
        count,
        -1,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        size,
    )
}
