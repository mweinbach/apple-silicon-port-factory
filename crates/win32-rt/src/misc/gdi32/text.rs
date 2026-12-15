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

// As in win32u/font.c, each extent or drawing operation starts a
// fresh distribution. Only break characters consume the remainder.
#[derive(Clone, Copy)]
pub(super) struct BreakSpacing {
    extra: i32,
    rem: i32,
    used: i64,
    scale: f64,
}

impl BreakSpacing {
    fn new(dc: &DcState) -> Self {
        Self {
            extra: dc.break_extra,
            rem: dc.break_rem,
            used: 0,
            scale: (dc.vport_to_world.eM11 as f64).abs(),
        }
    }

    fn active(&self) -> bool {
        self.extra != 0 || self.rem != 0
    }

    pub(super) fn advance(&mut self) -> i32 {
        let before = gdi_round(self.used as f64 * self.scale);
        self.used += i64::from(self.extra);
        if self.rem > 0 {
            self.used += 1;
            self.rem -= 1;
        }
        gdi_round(self.used as f64 * self.scale).saturating_sub(before)
    }

    unsafe fn break_glyph(&self, font: &FontData) -> Option<u16> {
        if !self.active() {
            return None;
        }
        font_glyphs(font, &[0x20])?.first().copied()
    }
}

pub(super) fn selected_font(hdc: usize) -> Option<(FontData, i32)> {
    selected_layout(hdc).map(|(font, extra, _)| (font, extra))
}

pub(super) fn selected_layout(hdc: usize) -> Option<(FontData, i32, BreakSpacing)> {
    let m = objs().lock().unwrap();
    let Some(Obj::Dc(dc)) = m.get(&hdc) else {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return None;
    };
    Some((
        resolve_font(&m, dc.font),
        dc.char_extra,
        BreakSpacing::new(dc),
    ))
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
    if !guest_buffer(name, n + 1, true) {
        return bad_parameter();
    }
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
    // Like LOGFONTA, face names use the runtime's UTF-8 ANSI page,
    // independently of the selected font's character mapping.
    let bytes = font.face.as_bytes();
    if name.is_null() {
        return bytes.len() as i32 + 1;
    }
    if count <= 0 {
        return 0;
    }
    let mut n = bytes.len().min(count as usize - 1);
    while !font.face.is_char_boundary(n) {
        n -= 1;
    }
    if !guest_buffer(name, n + 1, true) {
        return bad_parameter();
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), name, n);
    name.add(n).write(0);
    // Unlike GetTextFaceW, the ANSI copy count excludes the terminating NUL.
    n as i32
}

fn font_xform_scales(hdc: usize) -> (f64, f64) {
    match super::dc_ext::font_xform(hdc) {
        Some((ex, ey)) => (f64::from(ex), f64::from(ey)),
        None => (1.0, 1.0),
    }
}

fn scale_advance(width: f64, scale: f64) -> f64 {
    if scale == 1.0 {
        return width;
    }
    let scaled = width * scale;
    if scaled.is_finite() {
        scaled.clamp(0.0, i32::MAX as f64)
    } else {
        0.0
    }
}

fn scale_extent_height(height: i32, scale_y: f64) -> i32 {
    if scale_y == 1.0 || height <= 0 {
        return height;
    }
    let scaled = (height as f64 * scale_y).round();
    if scaled.is_finite() {
        (scaled as i64).clamp(1, i32::MAX as i64) as i32
    } else {
        height
    }
}

unsafe fn char_widths(
    hdc: usize,
    first: u32,
    last: u32,
    ansi: bool,
    floats: bool,
    out: *mut i32,
) -> BOOL {
    if out.is_null() || first > last || last > 65535 {
        return bad_parameter();
    }
    if !guest_buffer(out, (last - first + 1) as usize, true) {
        return bad_parameter();
    }
    let Some((font, _)) = selected_font(hdc) else {
        return FALSE;
    };
    let codes = if ansi {
        let cp = font_extensions::code_page(font.charset);
        let Some(units) = font_extensions::ansi_range(cp, first, last) else {
            return bad_parameter();
        };
        Some(units)
    } else {
        None
    };
    let list = codes
        .as_ref()
        .map_or(std::ptr::null(), |units| units.as_ptr());
    let (scale_x, _) = font_xform_scales(hdc);
    write_char_widths(&font, first, last - first + 1, list, floats, scale_x, out)
}

unsafe fn write_char_widths(
    font: &FontData,
    first: u32,
    count: u32,
    chars: *const u16,
    floats: bool,
    scale_x: f64,
    out: *mut i32,
) -> BOOL {
    font_extensions::for_advances(font, first, count, chars, false, |i, _, width| {
        let width = scale_advance(width, scale_x);
        out.add(i).write_unaligned(if floats {
            (width as f32).to_bits() as i32
        } else {
            width.round() as i32
        });
    }) as BOOL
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
    let (scale_x, _) = font_xform_scales(hdc);
    write_char_widths(&font, 0, count, chars, floats, scale_x, widths)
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

pub(super) fn ansi_char(b: u8) -> char {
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

// The width and displacement arrays supplied to an ANSI API count bytes.
// The corresponding Unicode API counts UTF-16 code units. A supplementary
// character contributes all its bytes at the end of its surrogate pair.
pub(super) struct AnsiBlock {
    pub(super) units: Vec<u16>,
    pub(super) spans: Vec<u8>,
}

impl AnsiBlock {
    pub(super) unsafe fn decode(cp: u32, bytes: &[u8], map_bytes: bool) -> Result<Self, u32> {
        let units = font_extensions::decode_text(cp, bytes)?;
        let mut spans = Vec::new();
        if map_bytes && bytes.len() != units.len() {
            if matches!(cp, 0 | 65001) {
                for chunk in bytes.utf8_chunks() {
                    for ch in chunk.valid().chars() {
                        if ch.len_utf16() == 2 {
                            spans.push(0);
                        }
                        spans.push(ch.len_utf8() as u8);
                    }
                    if !chunk.invalid().is_empty() {
                        spans.push(chunk.invalid().len() as u8);
                    }
                }
            } else {
                let mut at = 0;
                while at < bytes.len() {
                    let mut n = 1;
                    if at + 1 < bytes.len()
                        && crate::kernel32::string::IsDBCSLeadByteEx(cp, bytes[at]) != FALSE
                    {
                        // Some malformed pairs consume only the lead byte.
                        // Ask the same converter how many units it emitted.
                        let current = units.get(spans.len());
                        if !matches!(current, Some(0xfffd | 0x1a))
                            || font_extensions::decode_text(cp, &bytes[at..at + 2])?.len() == 1
                        {
                            n = 2;
                        }
                    }
                    spans.push(n as u8);
                    at += n;
                }
            }
            if spans.len() != units.len() {
                return Err(1113); // ERROR_NO_UNICODE_TRANSLATION
            }
        }
        Ok(Self { units, spans })
    }

    fn bytes_at(&self, index: usize) -> usize {
        self.spans.get(index).copied().unwrap_or(1) as usize
    }
}

// Conversion should not allocate in proportion to an arbitrary guest
// count. Split input at encoding boundaries, including DBCS lead bytes.
unsafe fn ansi_blocks(
    cp: u32,
    text: LPCSTR,
    count: usize,
    map_bytes: bool,
    mut visit: impl FnMut(AnsiBlock) -> bool,
) -> bool {
    let mut at = 0;
    while at < count {
        let mut n = (count - at).min(2048);
        if at + n < count {
            if matches!(cp, 0 | 65001) {
                let min = n - 3;
                while n > min && text.add(at + n).read() & 0xc0 == 0x80 {
                    n -= 1;
                }
            } else if matches!(cp, 932 | 936 | 949 | 950 | 1361) {
                let mut pos = 0;
                while pos < n {
                    let ch = text.add(at + pos).read();
                    if crate::kernel32::string::IsDBCSLeadByteEx(cp, ch) != FALSE {
                        if pos + 1 == n {
                            n -= 1;
                            break;
                        }
                        pos += 2;
                    } else {
                        pos += 1;
                    }
                }
            }
        }
        let bytes = std::slice::from_raw_parts(text.add(at), n);
        match AnsiBlock::decode(cp, bytes, map_bytes) {
            Ok(block) => {
                if !visit(block) {
                    return false;
                }
            }
            Err(err) => {
                crate::teb::set_last_error(err);
                return false;
            }
        }
        at += n;
    }
    true
}

// Match GetCharWidth32 and GetTextExtentPointI by rounding each physical
// glyph advance. Preserve the accumulated width across encoding blocks.
struct TextPositions {
    face: font_extensions::MeasuringFont,
    height: i32,
    extra: i32,
    spacing: BreakSpacing,
    scale_x: f64,
    width: i32,
}

impl TextPositions {
    fn new(
        font: &FontData,
        extra: i32,
        spacing: BreakSpacing,
        scale_x: f64,
        scale_y: f64,
    ) -> Option<Self> {
        Some(Self {
            face: font_extensions::MeasuringFont::new(font)?,
            height: scale_extent_height(font_height(font), scale_y),
            extra,
            spacing,
            scale_x,
            width: 0,
        })
    }

    fn append(&mut self, mut text: impl Iterator<Item = char>, mut emit: impl FnMut(usize, i32)) {
        let mut units = [0u16; 1024];
        let mut offset = 0;
        loop {
            // Reserve a second unit for a possible surrogate pair.
            let mut n = 0;
            while n < units.len() - 1 {
                let Some(ch) = text.next() else {
                    break;
                };
                n += ch.encode_utf16(&mut units[n..]).len();
            }
            if n == 0 {
                break;
            }
            let advances = self.face.advances(&units[..n]);
            let mut index = 0;
            while index < n {
                let ch = units[index];
                let length = if (0xd800..=0xdbff).contains(&ch) {
                    2
                } else {
                    1
                };
                let advance = scale_advance(advances[index][0], self.scale_x).round() as i32;
                self.width = self
                    .width
                    .saturating_add(advance)
                    .saturating_add(self.extra);
                if ch == 32 {
                    self.width = self.width.saturating_add(self.spacing.advance());
                }
                for i in index..index + length {
                    emit(offset + i, self.width);
                }
                index += length;
            }
            offset += n;
        }
    }

    fn size(&self) -> SIZE {
        SIZE {
            cx: self.width,
            cy: self.height,
        }
    }
}

enum TextSource {
    Wide(LPCWSTR),
    Ansi(LPCSTR),
}

unsafe fn extent(
    hdc: usize,
    text: TextSource,
    count: usize,
    maximum: i32,
    fit: *mut i32,
    widths: *mut i32,
    size: *mut SIZE,
) -> BOOL {
    let Some((font, extra, spacing)) = selected_layout(hdc) else {
        return FALSE;
    };
    let mut nfit = 0;
    let mut cursor = 0;
    let mut emit = |units: usize, pos: i32| {
        let end = cursor + units;
        if !widths.is_null() {
            for i in cursor..end {
                widths.add(i).write_unaligned(pos);
            }
        }
        if nfit == cursor && pos as u32 <= maximum as u32 {
            nfit = end;
        }
        cursor = end;
    };
    let (scale_x, scale_y) = font_xform_scales(hdc);
    let Some(mut measured) = TextPositions::new(&font, extra, spacing, scale_x, scale_y) else {
        return FALSE;
    };
    match text {
        TextSource::Wide(p) => {
            let chars = char::decode_utf16((0..count).map(|i| p.add(i).read_unaligned()))
                .map(|ch| ch.unwrap_or(char::REPLACEMENT_CHARACTER));
            measured.append(chars, |_, pos| emit(1, pos));
        }
        TextSource::Ansi(p) => {
            let cp = font_extensions::code_page(font.charset);
            if cp == 1252 {
                let chars = (0..count).map(|i| ansi_char(p.add(i).read()));
                measured.append(chars, |_, pos| emit(1, pos));
            } else if !ansi_blocks(cp, p, count, !widths.is_null() || !fit.is_null(), |block| {
                let chars = char::decode_utf16(block.units.iter().copied())
                    .map(|ch| ch.unwrap_or(char::REPLACEMENT_CHARACTER));
                measured.append(chars, |i, pos| emit(block.bytes_at(i), pos));
                true
            }) {
                return FALSE;
            }
        }
    }
    if !fit.is_null() {
        fit.write_unaligned(nfit as i32);
    }
    size.write_unaligned(measured.size());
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
    extent(
        hdc,
        TextSource::Wide(text),
        count as usize,
        maximum,
        fit,
        widths,
        size,
    )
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
    if maximum < -1 || !extent_buffers(text, count, fit, widths, size) {
        return bad_parameter();
    }
    extent(
        hdc,
        TextSource::Ansi(text),
        count as usize,
        maximum,
        fit,
        widths,
        size,
    )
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
    if count == 0 {
        return ExtTextOutW(hdc, x, y, options, rect, std::ptr::null(), 0, dx);
    }
    let stride = if options & ETO_PDY != 0 { 2 } else { 1 };
    if !dx.is_null() && !guest_buffer(dx, stride * count as usize, false) {
        return bad_parameter();
    }
    let Some((font, _)) = selected_font(hdc) else {
        return FALSE;
    };
    let bytes = std::slice::from_raw_parts(text, count as usize);
    let cp = font_extensions::code_page(font.charset);
    let block = match AnsiBlock::decode(cp, bytes, !dx.is_null()) {
        Ok(block) => block,
        Err(err) => {
            crate::teb::set_last_error(err);
            return FALSE;
        }
    };
    let mut advances = Vec::new();
    let dx = if !block.spans.is_empty() {
        // Win32 takes one advance per input byte, or one X/Y pair
        // with ETO_PDY. Consolidate all bytes of each character.
        let mut cursor = 0;
        for &span in &block.spans {
            for axis in 0..stride {
                let mut sum = 0i32;
                for i in cursor..cursor + span as usize {
                    sum = sum.saturating_add(dx.add(i * stride + axis).read_unaligned());
                }
                advances.push(sum);
            }
            cursor += span as usize;
        }
        advances.as_ptr()
    } else {
        dx
    };
    ExtTextOutW(
        hdc,
        x,
        y,
        options,
        rect,
        block.units.as_ptr(),
        block.units.len() as u32,
        dx,
    )
}

fn device_rect(dc: &DcState, r: GdiRect) -> GdiRect {
    let a = dc.device_edge(POINT {
        x: r.left,
        y: r.top,
    });
    let b = dc.device_edge(POINT {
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
    let color = colorref_to_rgba(dc.icm_color(dc.bk_color));
    for y in area.top..area.bottom {
        for x in area.left..area.right {
            if dc.accepts(x, y) {
                dc.bounds.write_pixel(bm, x, y, color);
            }
        }
    }
}

// A CoreText line can reorder an entire string implicitly, but GDI's
// explicit advance arrays and path records must follow the same order.
// Resolve the paragraph once and submit physical IDs so the native draw
// does not run the bidirectional algorithm a second time.
unsafe fn bidi_glyphs(
    font: &FontData,
    units: &[u16],
    dx: *const i32,
    options: u32,
    rtl: bool,
) -> Option<(Vec<u16>, Vec<i32>)> {
    let reorder = options & 0x1000 == 0; // ETO_IGNORELANGUAGE
    let order = font_extensions::visual_order(units, reorder, rtl)?;
    let mut visual = Vec::with_capacity(units.len());
    for &(i, right) in &order {
        let mut ch = units[i];
        if reorder {
            ch = crate::misc::usp10::arabic_shape_code(units, i, ch, false, false);
            if right {
                ch = crate::misc::icu::u_charMirror(ch as i32) as u16;
            }
        }
        visual.push(ch);
    }
    let mut glyphs = font_glyphs(font, &visual)?;
    let stride = if options & ETO_PDY != 0 { 2 } else { 1 };
    let mut deltas = Vec::new();
    let mut source = 0;
    let mut target = 0;
    while source < order.len() {
        let pair = (0xd800..=0xdbff).contains(&visual[source])
            && visual
                .get(source + 1)
                .is_some_and(|c| (0xdc00..=0xdfff).contains(c));
        glyphs[target] = glyphs[source];
        if !dx.is_null() {
            for axis in 0..stride {
                let mut step = dx.add(order[source].0 * stride + axis).read_unaligned();
                if pair {
                    step = step.saturating_add(
                        dx.add(order[source + 1].0 * stride + axis).read_unaligned(),
                    );
                }
                deltas.push(step);
            }
        }
        source += if pair { 2 } else { 1 };
        target += 1;
    }
    glyphs.truncate(target);
    Some((glyphs, deltas))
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
    let (dc, bm, epoch, font, recorder) = {
        let m = objs().lock().unwrap();
        let Some(Obj::Dc(dc)) = m.get(&hdc) else {
            crate::teb::set_last_error(ERROR_INVALID_HANDLE);
            return FALSE;
        };
        // No pixels are written inside a path bracket, including for
        // ETO_OPAQUE with an empty string.
        let bm = match m.get(&dc.bitmap) {
            Some(Obj::Bitmap(bm)) if !dc.recording() => {
                // Borrowed pitched surfaces may have been released or
                // remapped since selection. Validate before either the
                // opaque fill or glyph rasterization touches the bitmap.
                if !bm.valid_pixels(true) {
                    return FALSE;
                }
                Some(bm.clone())
            }
            _ => None,
        };
        let epoch = bm.as_ref().map_or(0, dx_bitmap::epoch);
        (dc.state.clone(), bm, epoch, resolve_font(&m, dc.font), dc.meta.clone())
    };
    if recorder.is_some() && options & ETO_PDY != 0 && dx.is_null() {
        return bad_parameter();
    }
    let requested = (options & (ETO_OPAQUE | ETO_CLIPPED) != 0 && !rect.is_null())
        .then(|| rect.read_unaligned());
    let mut clip = GdiRect {
        left: 0,
        top: 0,
        right: bm.as_ref().map_or(0, |b| b.width as i32),
        bottom: bm.as_ref().map_or(0, |b| b.height as i32),
    };
    if let Some(r) = dc.effective_clip() {
        clip = intersect(clip, r.extents);
    }
    if let Some(requested) = requested {
        let r = intersect(clip, device_rect(&dc, requested));
        if options & ETO_OPAQUE != 0 {
            if let Some(bm) = bm.as_ref() {
                let Ok(_guard) = dx_bitmap::text_guard(hdc, bm, epoch) else { return FALSE };
                background(&dc, bm, r);
            }
        }
        if options & ETO_CLIPPED != 0 {
            clip = r;
        }
    }
    if count == 0 {
        return recorder.as_ref().is_none_or(|rec| {
            rec.text(&dc, POINT { x, y }, options, requested, &[], &[POINT::default()], 0, 0)
        }) as BOOL;
    }
    let mut units: Vec<_> = (0..count as usize)
        .map(|i| text.add(i).read_unaligned())
        .collect();
    let mut indexed = options & ETO_GLYPH_INDEX != 0;
    let rtl = (dc.text_align & 0x100 != 0 || options & 0x80 != 0) ^ dc.rtl(); // TA_RTLREADING, ETO_RTLREADING
    let reordered;
    let mut dx = dx;
    if !indexed && (rtl || units.iter().any(|&u|matches!(u,0x0590..=0x08ff | 0x200e..=0x200f | 0x202a..=0x202e | 0x2066..=0x2069 | 0xfb1d..=0xfdff | 0xfe70..=0xfefc))) {
        let Some((glyphs,deltas))=bidi_glyphs(&font,&units,dx,options,rtl) else {
            log::warn!("gdi32: ExtTextOutW failed to resolve bidi glyph order");
            crate::teb::set_last_error(crate::types::err::ERROR_NOT_SUPPORTED);
            return FALSE;
        };
        units=glyphs;
        indexed=true;
        reordered=deltas;
        if !dx.is_null() {dx=reordered.as_ptr();}
    }
    let text = if indexed {
        String::new()
    } else {
        String::from_utf16_lossy(&units)
    };
    let mut positions = Vec::with_capacity(units.len() + 1);
    positions.push(POINT::default());
    let mut spacing = BreakSpacing::new(&dc);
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
        let space = spacing.break_glyph(&font);
        for (i, mut advance) in advances.into_iter().enumerate() {
            if Some(units[i]) == space {
                advance = advance.saturating_add(spacing.advance());
            }
            positions.push(POINT {
                x: positions[i]
                    .x
                    .saturating_add(advance)
                    .saturating_add(dc.char_extra),
                y: 0,
            });
        }
    } else {
        let (scale_x, scale_y) = font_xform_scales(hdc);
        let Some(mut measured) = TextPositions::new(&font, dc.char_extra, spacing, scale_x, scale_y) else {
            return FALSE;
        };
        measured.append(text.chars(), |_, x| positions.push(POINT { x, y: 0 }));
    }
    // EMR_EXTTEXTOUTW stores logical advances. Path rotation and mirrored
    // transforms below belong to the destination DC at replay time.
    let logical = recorder.as_ref().map(|_| positions.clone());
    let record = || {
        let (Some(rec), Some(logical)) = (recorder.as_ref(), logical.as_ref()) else {
            return true;
        };
        let height = font_height(&font);
        let ascent = if dc.text_align & 24 == 24 {
            let Some(ascent) = font_extensions::selected_ascent(&font) else { return false; };
            ascent
        } else {
            0
        };
        let flags = if indexed { options | ETO_GLYPH_INDEX } else { options };
        rec.text(&dc, POINT { x, y }, flags, requested, &units, logical, height, ascent)
    };
    let mut normal = [0.0, 1.0];
    if dc.recording() && font.escapement % 3600 != 0 {
        let angle = (font.escapement % 3600) as f64 / 10.0;
        let (sin, cos) = angle.to_radians().sin_cos();
        normal = [sin, cos];
        for p in &mut positions {
            let (x, y) = (p.x as f64, p.y as f64);
            p.x = gdi_round(x * cos + y * sin);
            p.y = gdi_round(y * cos - x * sin);
        }
    }
    let compatible = dc.graphics_mode == GM_COMPATIBLE && dc.vport_to_world_valid;
    let reflect_x = compatible && dc.world_to_vport.eM11 < 0.;
    let reflect_y = compatible && dc.world_to_vport.eM22 < 0.;
    if reflect_x {
        normal[0] = -normal[0];
        for p in &mut positions {
            p.x = p.x.saturating_neg();
        }
    }
    if reflect_y {
        normal[1] = -normal[1];
        for p in &mut positions {
            p.y = p.y.saturating_neg();
        }
    }
    let delta = *positions.last().unwrap();
    let update = dc.text_align & 1 != 0;
    let mut align = dc.text_align & 6;
    if dc.rtl() && align != 6 {
        align ^= 2;
    }
    let mut origin = if update {
        dc.current_pos
    } else {
        POINT { x, y }
    };
    let next = match align {
        2 => {
            origin.x = origin.x.saturating_sub(delta.x);
            origin.y = origin.y.saturating_sub(delta.y);
            update.then_some(origin)
        }
        6 => {
            origin.x = origin.x.saturating_sub(delta.x / 2);
            origin.y = origin.y.saturating_sub(delta.y / 2);
            None
        }
        _ if update => Some(POINT {
            x: origin.x.saturating_add(delta.x),
            y: origin.y.saturating_add(delta.y),
        }),
        _ => None,
    };
    if dc.recording() {
        let (points, types) = match font_extensions::text_path(
            &dc, &font, origin, &positions, &units, indexed, normal,
        ) {
            Ok(path) => path,
            Err(code) => {
                crate::teb::set_last_error(code);
                return FALSE;
            }
        };
        return change_dc_attr(hdc, FALSE, |d| {
            if !record() || d.append_device_path(&points, &types) == FALSE {
                return FALSE;
            }
            if let Some(p) = next {
                d.current_pos = p;
                d.path_move_to(p);
            }
            TRUE
        });
    }
    if !record() {
        return FALSE;
    }
    if let Some(p) = next {
        change_dc_attr(hdc, (), |d| d.current_pos = p);
    }
    let Some(bm) = bm else { return TRUE };
    let Ok(_guard) = dx_bitmap::text_guard(hdc, &bm, epoch) else { return FALSE };
    if clip.left >= clip.right || clip.top >= clip.bottom {
        return TRUE;
    }
    let height = font_height(&font);
    let Some(ascent) = font_extensions::selected_ascent(&font) else {
        return FALSE;
    };
    let offset = match dc.text_align & 24 {
        8 => height,
        24 => ascent,
        _ => 0,
    };
    origin.y = if reflect_y {
        origin.y.saturating_add(offset)
    } else {
        origin.y.saturating_sub(offset)
    };
    if dc.bk_mode == 2 {
        let r = device_rect(
            &dc,
            GdiRect {
                left: origin.x,
                top: origin.y,
                right: origin.x.saturating_add(delta.x),
                bottom: if reflect_y {
                    origin.y.saturating_sub(height)
                } else {
                    origin.y.saturating_add(height)
                },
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
    } else if dx.is_null() && dc.char_extra == 0 && !spacing.active() {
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
        colorref_to_rgba(dc.icm_color(dc.text_color)),
        dc.effective_clip(),
        &glyphs,
        &dc.bounds,
    ) as BOOL
}

// Glyph indices and advances must come from the same CoreText font used by
// ETO_GLYPH_INDEX. These entry points are all indexed by UTF-16 code unit.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(super) unsafe fn font_glyphs(font: &FontData, units: &[u16]) -> Option<Vec<u16>> {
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
pub(super) unsafe fn font_glyphs(_font: &FontData, _units: &[u16]) -> Option<Vec<u16>> {
    None
}

// Bound native scratch storage independently of the guest's requested length.
// A high surrogate at the end of a block belongs to the next block.
unsafe fn map_glyphs(
    font: &FontData,
    count: usize,
    out: *mut u16,
    flags: u32,
    read: impl Fn(usize) -> u16,
) -> u32 {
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
        let Some(glyphs) = font_glyphs(font, &block[..n]) else {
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
    let Some((font, _)) = selected_font(hdc) else {
        return u32::MAX;
    };
    map_glyphs(&font, count as usize, out, flags, |i| {
        text.add(i).read_unaligned()
    })
}

// text_mbtowc treats -1 as a nul-terminated byte string. Validate
// each mapped page before examining it and exclude the terminator.
unsafe fn ansi_length(text: LPCSTR) -> Option<usize> {
    let mut len = 0usize;
    while len < i32::MAX as usize {
        let p = text.wrapping_add(len);
        let block = (4096 - (p as usize & 4095)).min(i32::MAX as usize - len);
        if !guest_buffer(p, block, false) {
            return None;
        }
        for i in 0..block {
            if p.add(i).read() == 0 {
                return Some(len + i);
            }
        }
        len += block;
    }
    None
}

pub unsafe extern "win64" fn GetGlyphIndicesA(
    hdc: usize,
    text: LPCSTR,
    count: i32,
    out: *mut u16,
    flags: u32,
) -> u32 {
    let count = if count == -1 {
        ansi_length(text)
    } else {
        usize::try_from(count).ok()
    };
    let Some(count) = count.filter(|&len| guest_buffer(text, len, false)) else {
        bad_parameter();
        return u32::MAX;
    };
    let Some((font, _)) = selected_font(hdc) else {
        return u32::MAX;
    };
    let cp = font_extensions::code_page(font.charset);
    if cp == 1252 {
        if !guest_buffer(out, count, true) {
            bad_parameter();
            return u32::MAX;
        }
        return map_glyphs(&font, count, out, flags, |i| {
            ansi_char(text.add(i).read()) as u16
        });
    }
    let mut written = 0usize;
    if !ansi_blocks(cp, text, count, false, |block| {
        let len = block.units.len();
        let dest = out.wrapping_add(written);
        if !guest_buffer(dest, len, true) {
            bad_parameter();
            return false;
        }
        if map_glyphs(&font, len, dest, flags, |i| block.units[i]) == u32::MAX {
            return false;
        }
        written += len;
        true
    }) {
        return u32::MAX;
    }
    written as u32
}

unsafe fn for_glyph_advances(
    font: &FontData,
    first: u32,
    glyphs: *const u16,
    count: usize,
    scale_x: f64,
    mut emit: impl FnMut(usize, u16, i32),
) -> bool {
    font_extensions::for_advances(
        font,
        first,
        count as u32,
        glyphs,
        true,
        |i, glyph, width| emit(i, glyph, scale_advance(width, scale_x).round() as i32),
    )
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
    let (scale_x, _) = font_xform_scales(hdc);
    for_glyph_advances(&font, first, glyphs, count as usize, scale_x, |i, _, v| {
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
    let Some((font, extra, spacing)) = selected_layout(hdc) else {
        return FALSE;
    };
    let (scale_x, scale_y) = font_xform_scales(hdc);
    let (mut x, mut nfit) = (0i32, 0);
    let mut spacing = spacing;
    let space = spacing.break_glyph(&font);
    if !for_glyph_advances(&font, 0, glyphs, count as usize, scale_x, |i, glyph, v| {
        x = x.saturating_add(v).saturating_add(extra);
        if Some(glyph) == space {
            x = x.saturating_add(spacing.advance());
        }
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
        cy: scale_extent_height(font_height(&font), scale_y),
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    unsafe fn select_charset(dc: usize, charset: u8, family: &str) -> (usize, usize) {
        let mut lf = [0u8; 92];
        lf[..4].copy_from_slice(&(-20i32).to_le_bytes());
        lf[23] = charset;
        for (index, ch) in family.encode_utf16().take(31).enumerate() {
            lf[28 + index * 2..30 + index * 2].copy_from_slice(&ch.to_le_bytes());
        }
        let font = CreateFontIndirectW(lf.as_ptr());
        assert_ne!(font, 0);
        let old = SelectObject(dc, font);
        assert_ne!(old, 0);
        (font, old)
    }

    unsafe fn recorded_path(dc: usize) -> (Vec<POINT>, Vec<u8>) {
        assert_eq!(EndPath(dc), TRUE);
        let n = GetPath(dc, null_mut(), null_mut(), 0);
        assert!(n >= 0);
        let mut points = vec![POINT::default(); n as usize];
        let mut types = vec![0; n as usize];
        assert_eq!(GetPath(dc, points.as_mut_ptr(), types.as_mut_ptr(), n), n);
        (points, types)
    }

    #[test]
    fn wine12_text_validates_selected_storage_before_opaque_or_glyph_writes() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bitmap = CreateCompatibleBitmap(dc, 80, 48);
            let old = SelectObject(dc, bitmap);
            assert_ne!(old, 0);
            // Keep the allocation alive but expose a shortened logical
            // mapping after selection. No inaccessible memory is touched.
            let change_length = |length| {
                let mut objects = objs().lock().unwrap();
                let Some(Obj::Bitmap(bm)) = objects.get_mut(&bitmap) else {
                    unreachable!()
                };
                std::mem::replace(&mut bm.byte_len, length)
            };
            let bytes = change_length(1);
            let rect = GdiRect {
                left: 0,
                top: 0,
                right: 40,
                bottom: 40,
            };
            let ch = 65u16;
            assert_eq!(SetBoundsRect(dc, null(), 5), 9);
            assert_eq!(
                ExtTextOutW(dc, 0, 0, ETO_OPAQUE, &rect, null(), 0, null()),
                FALSE
            );
            assert_eq!(ExtTextOutW(dc, 0, 0, 0, null(), &ch, 1, null()), FALSE);
            let mut bounds = GdiRect::default();
            assert_eq!(GetBoundsRect(dc, &mut bounds, 0), 1);
            // Path recording consumes only the glyph outlines.
            assert_eq!(BeginPath(dc), TRUE);
            assert_eq!(ExtTextOutW(dc, 0, 0, 0, null(), &ch, 1, null()), TRUE);
            assert!(!recorded_path(dc).0.is_empty());
            assert_eq!(AbortPath(dc), TRUE);
            assert_eq!(change_length(bytes), 1);
            assert_eq!(
                ExtTextOutW(dc, 0, 0, ETO_OPAQUE, &rect, null(), 0, null()),
                TRUE
            );
            assert_eq!(GetBoundsRect(dc, &mut bounds, 0), 3);
            assert_eq!(SelectObject(dc, old), bitmap);
            assert_eq!(DeleteObject(bitmap), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wine12_bounds_track_opaque_and_glyph_pixels_but_not_recorded_paths() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bitmap = CreateCompatibleBitmap(dc, 104, 56);
            let old = SelectObject(dc, bitmap);
            assert_eq!(SetBoundsRect(dc, null(), 5), 9);
            let mut r = GdiRect::default();
            assert_eq!(GetBoundsRect(dc, &mut r, 0), 1);
            let opaque = GdiRect {
                left: 4,
                top: 8,
                right: 17,
                bottom: 24,
            };
            assert_eq!(
                ExtTextOutW(dc, 0, 0, ETO_OPAQUE, &opaque, null(), 0, null()),
                TRUE
            );
            assert_eq!(GetBoundsRect(dc, &mut r, 1), 3);
            assert_eq!((r.left, r.top, r.right, r.bottom), (4, 8, 17, 24));
            assert_eq!(SetBkMode(dc, 1), 2);
            let text = [65u16, 66, 67];
            assert_eq!(BeginPath(dc), TRUE);
            assert_eq!(
                ExtTextOutW(dc, 12, 16, 0, null(), text.as_ptr(), 3, null()),
                TRUE
            );
            assert!(!recorded_path(dc).0.is_empty());
            assert_eq!(GetBoundsRect(dc, &mut r, 0), 1);
            assert_eq!(AbortPath(dc), TRUE);
            SetTextColor(dc, 0x00ffffff);
            assert_eq!(
                ExtTextOutW(dc, 28, 16, 0, null(), text.as_ptr(), 3, null()),
                TRUE
            );
            assert_eq!(GetBoundsRect(dc, &mut r, 1), 3);
            assert!(r.left >= 24 && r.top >= 12 && r.right <= 104 && r.bottom <= 56);
            assert!(r.left < r.right && r.top < r.bottom);
            let mut actual = (104, 56, 0, 0);
            for y in 0..56 {
                for x in 24..104 {
                    if GetPixel(dc, x, y) != 0 {
                        actual.0 = actual.0.min(x);
                        actual.1 = actual.1.min(y);
                        actual.2 = actual.2.max(x + 1);
                        actual.3 = actual.3.max(y + 1);
                    }
                }
            }
            assert_eq!((r.left, r.top, r.right, r.bottom), actual);
            assert_eq!(SelectObject(dc, old), bitmap);
            assert_eq!(DeleteObject(bitmap), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wine12_rtl_layout_reflects_alignment_and_keeps_glyphs_upright() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let bitmap = CreateCompatibleBitmap(dc, 128, 60);
            let old = SelectObject(dc, bitmap);
            assert_eq!(SetBkMode(dc, 1), 2);
            assert_eq!(SetTextAlign(dc, 24), 0);
            let ids = text_ids(dc, &[70, 82]);
            let advances = [20, 20];
            let draw = |x| {
                assert_eq!(BeginPath(dc), TRUE);
                assert_eq!(
                    ExtTextOutW(
                        dc,
                        x,
                        40,
                        ETO_GLYPH_INDEX,
                        null(),
                        ids.as_ptr(),
                        2,
                        advances.as_ptr()
                    ),
                    TRUE
                );
                let (mut points, types) = recorded_path(dc);
                // GetPath converts the stored device coordinates back to
                // logical coordinates. Compare the raster positions.
                if GetLayout(dc) & 1 != 0 {
                    for point in &mut points {
                        point.x = 127 - point.x;
                    }
                }
                (points, types)
            };
            let reference = draw(80);
            assert_eq!(SetLayout(dc, 1), 0);
            // Pixel x=7 maps to 120. Default alignment in RTL mode
            // positions the 40-pixel run immediately to the left.
            assert_eq!(draw(7), reference);
            SetTextAlign(dc, 25);
            assert_eq!(MoveToEx(dc, 7, 40, null_mut()), TRUE);
            assert_eq!(draw(0), reference);
            let mut cp = POINT::default();
            assert_eq!(GetCurrentPositionEx(dc, &mut cp), TRUE);
            assert_eq!((cp.x, cp.y), (47, 40));
            let r = GdiRect {
                left: 0,
                top: 0,
                right: 5,
                bottom: 5,
            };
            SetBkColor(dc, 0x00123456);
            assert_eq!(
                ExtTextOutW(dc, 0, 0, ETO_OPAQUE, &r, null(), 0, null()),
                TRUE
            );
            assert_eq!(SetLayout(dc, 0), 1);
            assert_eq!(GetPixel(dc, 127, 2), 0x00123456);
            assert_eq!(GetPixel(dc, 123, 2), 0x00123456);
            assert_eq!(GetPixel(dc, 122, 2), 0);
            assert_eq!(SelectObject(dc, old), bitmap);
            assert_eq!(DeleteObject(bitmap), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    unsafe fn text_ids(dc: usize, units: &[u16]) -> Vec<u16> {
        let mut ids = vec![0; units.len()];
        assert_eq!(
            GetGlyphIndicesW(dc, units.as_ptr(), units.len() as i32, ids.as_mut_ptr(), 0),
            units.len() as u32
        );
        ids
    }

    #[test]
    fn wine12_rtl_text_reorders_character_advances_and_preserves_direct_glyphs() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut lf = [0u8; 60];
            lf[..4].copy_from_slice(&(-24i32).to_le_bytes());
            lf[23] = 177;
            lf[28..33].copy_from_slice(b"Arial");
            let font = CreateFontIndirectA(lf.as_ptr());
            let old = SelectObject(dc, font);
            SetBkMode(dc, 1);
            SetTextAlign(dc, 24);
            let logical = [0x5d0u16, 0x5d1];
            let visual = text_ids(dc, &[logical[1], logical[0]]);
            assert!(visual.iter().all(|&g| g != 0));
            let draw = |flags, chars: *const u16, delta: [i32; 4]| {
                assert_eq!(BeginPath(dc), TRUE);
                assert_eq!(
                    ExtTextOutW(dc, 8, 40, flags | ETO_PDY, null(), chars, 2, delta.as_ptr()),
                    TRUE
                );
                recorded_path(dc)
            };
            let expected = draw(ETO_GLYPH_INDEX, visual.as_ptr(), [18, 2, 13, 1]);
            assert_eq!(draw(0x80, logical.as_ptr(), [13, 1, 18, 2]), expected);
            assert_eq!(
                draw(0x80 | ETO_GLYPH_INDEX, visual.as_ptr(), [18, 2, 13, 1]),
                expected
            );
            assert_ne!(draw(0x1000, logical.as_ptr(), [13, 1, 18, 2]), expected);
            assert_eq!(SelectObject(dc, old), font);
            assert_eq!(DeleteObject(font), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wine12_text_paths_use_closed_curves_and_the_selected_glyph_identity() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            assert_eq!(SetBkMode(dc, 1), 2);
            assert_eq!(SetTextAlign(dc, 24), 0); // TA_BASELINE
            let ch = b'O' as u16;
            let mut glyph = 0;
            assert_eq!(GetGlyphIndicesW(dc, &ch, 1, &mut glyph, 0), 1);
            assert_ne!(glyph, 0);

            assert_eq!(BeginPath(dc), TRUE);
            assert_eq!(ExtTextOutW(dc, 10, 40, 0, null(), &ch, 1, null()), TRUE);
            let (points, types) = recorded_path(dc);
            assert!(points.len() > 6);
            assert!(types.iter().filter(|&&t| t == 6).count() >= 2);
            assert_eq!(
                types.iter().filter(|&&t| t == 6).count(),
                types.iter().filter(|&&t| t & 1 != 0).count()
            );
            let curves = types.iter().filter(|&&t| t & !1 == 4).count();
            assert!(curves > 0 && curves % 3 == 0);
            assert!(points.iter().all(|p| p.x >= 9 && p.y <= 42));
            assert!(points.iter().any(|p| p.y < 36));

            assert_eq!(BeginPath(dc), TRUE);
            assert_eq!(
                ExtTextOutA(dc, 10, 40, 0, null(), b"O".as_ptr(), 1, null()),
                TRUE
            );
            let (ansi, ansi_types) = recorded_path(dc);
            assert_eq!((ansi, ansi_types), (points.clone(), types.clone()));
            assert_eq!(BeginPath(dc), TRUE);
            assert_eq!(
                ExtTextOutW(dc, 10, 40, ETO_GLYPH_INDEX, null(), &glyph, 1, null()),
                TRUE
            );
            let (indexed, indexed_types) = recorded_path(dc);
            assert_eq!((indexed, indexed_types), (points, types.clone()));

            assert_eq!(SetBkMode(dc, 2), 1);
            assert_eq!(BeginPath(dc), TRUE);
            assert_eq!(ExtTextOutW(dc, 10, 40, 0, null(), &ch, 1, null()), TRUE);
            let (_, opaque) = recorded_path(dc);
            assert_eq!(&opaque[..4], &[6, 2, 2, 3]);
            assert_eq!(&opaque[4..], &types);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wine12_text_path_failure_is_atomic_and_spaces_advance_ta_updatecp() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            assert_eq!(SetTextAlign(dc, 25), 0);
            assert_eq!(SetBkMode(dc, 1), 2);
            let mut point = POINT::default();
            let dx = [11, 3];
            assert_eq!(BeginPath(dc), TRUE);
            assert_eq!(
                ExtTextOutW(
                    dc,
                    50,
                    50,
                    ETO_GLYPH_INDEX | ETO_PDY,
                    null(),
                    &u16::MAX,
                    1,
                    dx.as_ptr()
                ),
                FALSE
            );
            assert_eq!(GetCurrentPositionEx(dc, &mut point), TRUE);
            assert_eq!((point.x, point.y), (0, 0));
            assert_eq!(
                ExtTextOutA(dc, 50, 50, ETO_PDY, null(), b" ".as_ptr(), 1, dx.as_ptr()),
                TRUE
            );
            assert_eq!(GetCurrentPositionEx(dc, &mut point), TRUE);
            assert_eq!((point.x, point.y), (11, 3));
            let (points, _) = recorded_path(dc);
            assert!(points.is_empty());
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wine12_dbcs_extents_repeat_trail_width_and_coalesce_xy_advances() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let (font, old) = select_charset(dc, 128, "Hiragino Sans");
            assert_eq!(GdiGetCodePage(dc), 932);
            let bytes = [0x82, 0xa0, b'A', 0]; // Shift-JIS hiragana A, Latin A.
            let wide = [0x3042, 0x41];
            let mut wsize = SIZE { cx: 0, cy: 0 };
            let mut wdx = [0; 2];
            assert_eq!(
                GetTextExtentExPointW(
                    dc,
                    wide.as_ptr(),
                    2,
                    -1,
                    null_mut(),
                    wdx.as_mut_ptr(),
                    &mut wsize
                ),
                TRUE
            );
            let mut size = SIZE { cx: 0, cy: 0 };
            let mut raw = [0xccu8; 14];
            let dx = raw.as_mut_ptr().add(1).cast::<i32>();
            let mut fit = -1;
            assert_eq!(
                GetTextExtentExPointA(dc, bytes.as_ptr(), 3, wdx[0], &mut fit, dx, &mut size),
                TRUE
            );
            assert_eq!(fit, 2);
            assert_eq!((size.cx, size.cy), (wsize.cx, wsize.cy));
            assert_eq!(
                dx.cast::<[i32; 3]>().read_unaligned(),
                [wdx[0], wdx[0], wdx[1]]
            );
            assert_eq!((raw[0], raw[13]), (0xcc, 0xcc));
            assert_eq!(
                GetTextExtentExPointA(dc, bytes.as_ptr(), 3, -2, &mut fit, dx, &mut size),
                FALSE
            );

            let mut fw = 0;
            let mut fa = 0;
            assert_eq!(GetCharWidth32W(dc, 0x3042, 0x3042, &mut fw), TRUE);
            assert_eq!(GetCharWidth32A(dc, 0x82a0, 0x82a0, &mut fa), TRUE);
            assert_eq!(fa, fw);
            let mut f32width = 0.0;
            assert_eq!(GetCharWidthFloatA(dc, 0x82a0, 0x82a0, &mut f32width), TRUE);
            assert_eq!(f32width, fw as f32);
            assert_eq!(GetCharWidth32A(dc, 0x82ff, 0x8300, dx), FALSE);

            let mut glyphs = [0xccccu16; 3];
            let mut expected = [0; 2];
            assert_eq!(
                GetGlyphIndicesW(dc, wide.as_ptr(), 2, expected.as_mut_ptr(), 1),
                2
            );
            assert_eq!(
                GetGlyphIndicesA(dc, bytes.as_ptr(), -1, glyphs.as_mut_ptr(), 1),
                2
            );
            assert_eq!(&glyphs[..2], &expected);
            assert_eq!(glyphs[2], 0xcccc);
            assert_eq!(
                GetGlyphIndicesA(dc, bytes.as_ptr(), -2, glyphs.as_mut_ptr(), 1),
                u32::MAX
            );

            assert_eq!(SetTextAlign(dc, 1), 0);
            let mut input = [0xccu8; 26];
            let advances = input.as_mut_ptr().add(1).cast::<i32>();
            advances
                .cast::<[i32; 6]>()
                .write_unaligned([2, 3, 5, -1, 4, 7]);
            assert_eq!(
                ExtTextOutA(dc, 0, 0, ETO_PDY, null(), bytes.as_ptr(), 3, advances),
                TRUE
            );
            let mut point = POINT::default();
            assert_eq!(GetCurrentPositionEx(dc, &mut point), TRUE);
            assert_eq!((point.x, point.y), (11, 9));
            assert_eq!(SelectObject(dc, old), font);
            assert_eq!(DeleteObject(font), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wine12_ansi_conversion_retains_utf8_pairs_and_state_across_blocks() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let (font, old) = select_charset(dc, 254, "Arial");
            assert_eq!(GdiGetCodePage(dc), 65001);
            let mut bytes = vec![b'i'; 2047];
            bytes.extend_from_slice("🌍ét".as_bytes());
            let units: Vec<_> = std::str::from_utf8(&bytes)
                .unwrap()
                .encode_utf16()
                .collect();
            let mut full = SIZE { cx: 0, cy: 0 };
            let mut other = SIZE { cx: 0, cy: 0 };
            let mut positions = vec![0; units.len()];
            let mut widths = vec![-1; bytes.len()];
            let mut fit = -1;
            assert_eq!(SetTextCharacterExtra(dc, 1), 0);
            assert_eq!(
                GetTextExtentExPointW(
                    dc,
                    units.as_ptr(),
                    units.len() as i32,
                    -1,
                    null_mut(),
                    positions.as_mut_ptr(),
                    &mut full
                ),
                TRUE
            );
            assert_eq!(
                GetTextExtentExPointA(
                    dc,
                    bytes.as_ptr(),
                    bytes.len() as i32,
                    positions[2048],
                    &mut fit,
                    widths.as_mut_ptr(),
                    &mut other
                ),
                TRUE
            );
            assert_eq!(fit, 2051);
            assert_eq!((full.cx, full.cy), (other.cx, other.cy));
            assert_eq!(widths[2046], positions[2046]);
            assert_eq!(&widths[2047..2051], &[positions[2048]; 4]);
            assert_eq!(&widths[2051..2053], &[positions[2049]; 2]);
            assert_eq!(widths[2053], positions[2050]);

            let mut expected = vec![0; units.len()];
            let mut glyphs = vec![0; units.len()];
            let count = GetGlyphIndicesW(
                dc,
                units.as_ptr(),
                units.len() as i32,
                expected.as_mut_ptr(),
                1,
            );
            assert_eq!(count, units.len() as u32);
            assert_eq!(
                GetGlyphIndicesA(
                    dc,
                    bytes.as_ptr(),
                    bytes.len() as i32,
                    glyphs.as_mut_ptr(),
                    1
                ),
                count
            );
            assert_eq!(glyphs, expected);
            assert_eq!(SelectObject(dc, old), font);
            assert_eq!(DeleteObject(font), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wine12_ansi_glyph_mapping_uses_selected_russian_and_symbol_pages() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            for (charset, bytes, units) in [
                (204, [0xc0u8, 0xe1], [0x0410u16, 0x0431]),
                (2, [0x1f, 0x40], [0x1f, 0xf040]),
            ] {
                let (font, old) = select_charset(dc, charset, "Arial");
                let mut wide = [0; 2];
                let mut ansi = [0; 2];
                assert_eq!(
                    GetGlyphIndicesW(dc, units.as_ptr(), 2, wide.as_mut_ptr(), 1),
                    2
                );
                assert_eq!(
                    GetGlyphIndicesA(dc, bytes.as_ptr(), 2, ansi.as_mut_ptr(), 1),
                    2
                );
                assert_eq!(ansi, wide);
                assert_eq!(SelectObject(dc, old), font);
                assert_eq!(DeleteObject(font), TRUE);
            }
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }
}
