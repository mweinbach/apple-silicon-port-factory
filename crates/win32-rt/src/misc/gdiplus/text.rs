//! GDI+ string formats, line layout, text rendering and glyph outlines.
//! Compatibility logic adapted from Wine 12.0-rc2
//! dlls/gdiplus/{stringformat,graphics,graphicspath}.c and their tests.
//! Copyright (C) 2007 Google (Evan Stade) and the Wine authors.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::gdi32::guest_buffer;

type Handle = *mut c_void;
type ResultOf<T> = Result<T, GpStatus>;

const VALUE_OVERFLOW: GpStatus = 11;
pub(super) const MAX_RANGES: usize = 32;
const NO_FIT_BLACK_BOX: i32 = 0x0004;
const LINE_LIMIT: i32 = 0x2000;
const NO_CLIP: i32 = 0x4000;

// Only whole arrays are replaced. A clone keeps its own values even after
// the caller reuses the guest arrays or modifies the original format.
#[derive(Clone, Default)]
pub(super) struct Format {
    pub(super) flags: i32,
    pub(super) language: u16,
    pub(super) digit_language: u16,
    pub(super) digit_substitution: i32,
    pub(super) align: i32,
    pub(super) line_align: i32,
    pub(super) trimming: i32,
    pub(super) hotkey: i32,
    pub(super) first_tab: f32,
    pub(super) tabs: Arc<[f32]>,
    pub(super) ranges: Arc<[[i32; 2]]>,
    pub(super) typographic: bool,
}

impl Format {
    fn regular() -> Self {
        Self {
            trimming: 1,
            ..Self::default()
        }
    }

    fn typographic() -> Self {
        Self {
            flags: NO_FIT_BLACK_BOX | LINE_LIMIT | NO_CLIP,
            typographic: true,
            ..Self::default()
        }
    }
}

#[derive(Default)]
struct Formats {
    objects: HashMap<usize, Format>,
    // GDI+ returns the same mutable objects on each generic request. Deleting
    // either of those handles is a successful no-op, unlike deleting a clone.
    generic: [usize; 2],
}

impl Formats {
    fn add(&mut self, value: Format) -> ResultOf<usize> {
        static NEXT: AtomicUsize = AtomicUsize::new(0x4754_0000_0000_0001);
        self.objects
            .try_reserve(1)
            .map_err(|_| STATUS_OUT_OF_MEMORY)?;
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        self.objects.insert(id, value);
        Ok(id)
    }
}

fn formats() -> std::sync::MutexGuard<'static, Formats> {
    static TABLE: OnceLock<Mutex<Formats>> = OnceLock::new();
    TABLE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub(super) fn clear() {
    *formats() = Formats::default();
}

fn status(f: impl FnOnce() -> ResultOf<()>) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    f().map_or_else(|e| e, |()| STATUS_OK)
}

fn check_out<T>(out: *mut T) -> ResultOf<()> {
    guest_buffer(out, 1, true)
        .then_some(())
        .ok_or(STATUS_INVALID_PARAMETER)
}

unsafe fn guest_array<T: Copy>(p: *const T, count: usize) -> ResultOf<Vec<T>> {
    if count > MAX_OWNED_BYTES / std::mem::size_of::<T>() {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    if p.is_null() || !guest_buffer(p, count, false) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut values = Vec::new();
    values
        .try_reserve_exact(count)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    for i in 0..count {
        values.push(p.add(i).read_unaligned());
    }
    Ok(values)
}

fn lookup(h: Handle) -> ResultOf<Format> {
    formats()
        .objects
        .get(&(h as usize))
        .cloned()
        .ok_or(STATUS_INVALID_PARAMETER)
}

fn change(h: Handle, update: impl FnOnce(&mut Format) -> ResultOf<()>) -> GpStatus {
    status(|| {
        let mut table = formats();
        let f = table
            .objects
            .get_mut(&(h as usize))
            .ok_or(STATUS_INVALID_PARAMETER)?;
        update(f)
    })
}

unsafe fn query(h: Handle, out: *mut i32, field: impl FnOnce(&Format) -> i32) -> GpStatus {
    status(|| {
        check_out(out)?;
        out.write_unaligned(field(&lookup(h)?));
        Ok(())
    })
}

pub unsafe extern "win64" fn GdipCreateStringFormat(
    flags: i32,
    language: u16,
    out: *mut Handle,
) -> GpStatus {
    create_format(flags, language, false, out)
}

// EMF+ describes the preset independently of the mutable generic objects.
// Build a fresh format so another caller's tab stops and ranges cannot leak
// into the recorded text, and preserve the record's shaping language.
pub(super) unsafe fn create_format(
    flags: i32,
    language: u16,
    typographic: bool,
    out: *mut Handle,
) -> GpStatus {
    status(|| {
        check_out(out)?;
        let preset = if typographic {
            Format::typographic()
        } else {
            Format::regular()
        };
        let id = formats().add(Format {
            flags,
            language,
            ..preset
        })?;
        out.write_unaligned(id as Handle);
        Ok(())
    })
}

pub unsafe extern "win64" fn GdipCloneStringFormat(h: Handle, out: *mut Handle) -> GpStatus {
    status(|| {
        check_out(out)?;
        let copy = lookup(h)?;
        out.write_unaligned(formats().add(copy)? as Handle);
        Ok(())
    })
}

pub unsafe extern "win64" fn GdipDeleteStringFormat(h: Handle) -> GpStatus {
    status(|| {
        let mut table = formats();
        let id = h as usize;
        if id == 0 || (!table.generic.contains(&id) && table.objects.remove(&id).is_none()) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        Ok(())
    })
}

unsafe fn generic(typographic: bool, out: *mut Handle) -> GpStatus {
    status(|| {
        check_out(out)?;
        let mut table = formats();
        let slot = typographic as usize;
        if table.generic[slot] == 0 {
            let f = if typographic {
                Format::typographic()
            } else {
                Format::regular()
            };
            table.generic[slot] = table.add(f)?;
        }
        out.write_unaligned(table.generic[slot] as Handle);
        Ok(())
    })
}

pub unsafe extern "win64" fn GdipStringFormatGetGenericDefault(out: *mut Handle) -> GpStatus {
    generic(false, out)
}

pub unsafe extern "win64" fn GdipStringFormatGetGenericTypographic(out: *mut Handle) -> GpStatus {
    generic(true, out)
}

pub unsafe extern "win64" fn GdipGetStringFormatAlign(h: Handle, out: *mut i32) -> GpStatus {
    query(h, out, |f| f.align)
}

pub unsafe extern "win64" fn GdipGetStringFormatLineAlign(h: Handle, out: *mut i32) -> GpStatus {
    query(h, out, |f| f.line_align)
}

pub unsafe extern "win64" fn GdipGetStringFormatFlags(h: Handle, out: *mut i32) -> GpStatus {
    query(h, out, |f| f.flags)
}

pub unsafe extern "win64" fn GdipGetStringFormatHotkeyPrefix(h: Handle, out: *mut i32) -> GpStatus {
    query(h, out, |f| f.hotkey)
}

pub unsafe extern "win64" fn GdipGetStringFormatTrimming(h: Handle, out: *mut i32) -> GpStatus {
    query(h, out, |f| f.trimming)
}

pub unsafe extern "win64" fn GdipSetStringFormatAlign(h: Handle, align: i32) -> GpStatus {
    change(h, |f| {
        f.align = align;
        Ok(())
    })
}

pub unsafe extern "win64" fn GdipSetStringFormatLineAlign(h: Handle, align: i32) -> GpStatus {
    change(h, |f| {
        f.line_align = align;
        Ok(())
    })
}

pub unsafe extern "win64" fn GdipSetStringFormatFlags(h: Handle, flags: i32) -> GpStatus {
    change(h, |f| {
        f.flags = flags;
        Ok(())
    })
}

pub unsafe extern "win64" fn GdipSetStringFormatHotkeyPrefix(h: Handle, hotkey: i32) -> GpStatus {
    change(h, |f| {
        if !(0..=2).contains(&hotkey) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        f.hotkey = hotkey;
        Ok(())
    })
}

pub unsafe extern "win64" fn GdipSetStringFormatTrimming(h: Handle, trimming: i32) -> GpStatus {
    change(h, |f| {
        f.trimming = trimming;
        Ok(())
    })
}

pub unsafe extern "win64" fn GdipSetStringFormatDigitSubstitution(
    h: Handle,
    language: u16,
    substitution: i32,
) -> GpStatus {
    change(h, |f| {
        f.digit_language = language;
        f.digit_substitution = substitution;
        Ok(())
    })
}

pub unsafe extern "win64" fn GdipGetStringFormatDigitSubstitution(
    h: Handle,
    language: *mut u16,
    substitution: *mut i32,
) -> GpStatus {
    status(|| {
        let f = lookup(h)?;
        if !language.is_null() {
            check_out(language)?;
        }
        if !substitution.is_null() {
            check_out(substitution)?;
        }
        if !language.is_null() {
            language.write_unaligned(f.digit_language);
        }
        if !substitution.is_null() {
            substitution.write_unaligned(f.digit_substitution);
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn GdipGetStringFormatMeasurableCharacterRangeCount(
    h: Handle,
    out: *mut i32,
) -> GpStatus {
    query(h, out, |f| f.ranges.len() as i32)
}

pub unsafe extern "win64" fn GdipSetStringFormatMeasurableCharacterRanges(
    h: Handle,
    count: i32,
    ranges: *const [i32; 2],
) -> GpStatus {
    change(h, |f| {
        if count < 0 || ranges.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        // The Win32 StringFormat::SetMeasurableCharacterRanges contract
        // limits one call to 32 ranges. The native overflow result is also
        // exercised at 33 by System.Drawing's StringFormatTests.
        if count as usize > MAX_RANGES {
            return Err(VALUE_OVERFLOW);
        }
        f.ranges = guest_array(ranges, count as usize)?.into();
        Ok(())
    })
}

pub unsafe extern "win64" fn GdipGetStringFormatTabStopCount(h: Handle, out: *mut i32) -> GpStatus {
    query(h, out, |f| f.tabs.len() as i32)
}

pub(super) unsafe extern "win64" fn gdip_set_string_format_tab_stops(
    h: Handle,
    first: f32,
    count: i32,
    stops: *const f32,
) -> GpStatus {
    change(h, |f| {
        if stops.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        // Native GDI+ preserves the old tab array for zero and negative counts.
        if count > 0 {
            if first < 0.0 {
                log::warn!(
                    "gdiplus.dll!GdipSetStringFormatTabStops rejects negative firstTab {first} for {count} stops"
                );
                return Err(STATUS_NOT_IMPLEMENTED);
            }
            f.tabs = guest_array(stops, count as usize)?.into();
            f.first_tab = first;
        }
        Ok(())
    })
}
crate::win64_bridge!(fn gdip_set_string_format_tab_stops(Handle,f32,i32,*const f32)->GpStatus);

pub unsafe extern "win64" fn GdipGetStringFormatTabStops(
    h: Handle,
    count: i32,
    first: *mut f32,
    stops: *mut f32,
) -> GpStatus {
    status(|| {
        let f = lookup(h)?;
        check_out(first)?;
        // Reject reads past stored tabs instead of copying adjacent host memory.
        if stops.is_null()
            || count as usize > f.tabs.len()
            || !guest_buffer(stops, count as usize, true)
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        for (i, &stop) in f.tabs[..count as usize].iter().enumerate() {
            stops.add(i).write_unaligned(stop);
        }
        first.write_unaligned(f.first_tab);
        Ok(())
    })
}

// Native shaping uses UTF-16 indices throughout. In particular, a surrogate
// pair or a ligature is not two independent positions in a proportional font.
use fonts::LayoutFont;
use std::ptr::{null, null_mut};

type Ref = *const c_void;
type Matrix = [f32; 6];
const RTL: i32 = 1;
const VERTICAL: i32 = 2;
const NO_FONT_FALLBACK: i32 = 0x400;
const TRAILING_SPACES: i32 = 0x800;
const NO_WRAP: i32 = 0x1000;

#[repr(C)]
#[derive(Clone, Copy)]
struct Range {
    location: isize,
    length: isize,
}

#[repr(C)]
struct Setting {
    spec: u32,
    size: usize,
    value: Ref,
}

impl Setting {
    fn new<T>(spec: u32, value: &T) -> Self {
        Self {
            spec,
            size: std::mem::size_of::<T>(),
            value: std::ptr::from_ref(value).cast(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Point {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanTrue: Ref;
    static kCFTypeArrayCallBacks: u8;
    static kCFTypeDictionaryKeyCallBacks: u8;
    static kCFTypeDictionaryValueCallBacks: u8;
    fn CFRelease(value: Ref);
    fn CFStringCreateWithCharacters(alloc: Ref, chars: *const u16, n: isize) -> Ref;
    fn CFStringGetRangeOfComposedCharactersAtIndex(value: Ref, index: isize) -> Range;
    fn CFLocaleCreateLocaleIdentifierFromWindowsLocaleCode(alloc: Ref, lcid: u32) -> Ref;
    fn CFArrayCreateMutable(alloc: Ref, capacity: isize, callbacks: *const u8) -> Handle;
    fn CFArrayAppendValue(array: Handle, value: Ref);
    fn CFArrayGetCount(array: Ref) -> isize;
    fn CFArrayGetValueAtIndex(array: Ref, i: isize) -> Ref;
    fn CFDictionaryGetValue(dictionary: Ref, key: Ref) -> Ref;
    fn CFDictionaryCreate(
        alloc: Ref,
        keys: *const Ref,
        values: *const Ref,
        count: isize,
        key_callbacks: *const u8,
        value_callbacks: *const u8,
    ) -> Ref;
    fn CFAttributedStringCreate(alloc: Ref, text: Ref, attrs: Ref) -> Ref;
    fn CFAttributedStringCreateMutableCopy(alloc: Ref, len: isize, orig: Ref) -> Handle;
    fn CFAttributedStringSetAttribute(text: Handle, range: Range, name: Ref, value: Ref);
}

#[link(name = "CoreText", kind = "framework")]
extern "C" {
    static kCTFontAttributeName: Ref;
    static kCTGlyphInfoAttributeName: Ref;
    static kCTLanguageAttributeName: Ref;
    static kCTParagraphStyleAttributeName: Ref;
    static kCTForegroundColorFromContextAttributeName: Ref;
    fn CTGlyphInfoCreateWithGlyph(glyph: u16, font: Ref, base: Ref) -> Ref;
    fn CTFontGetAscent(font: Ref) -> f64;
    fn CTFontGetDescent(font: Ref) -> f64;
    fn CTFontGetUnderlinePosition(font: Ref) -> f64;
    fn CTFontGetUnderlineThickness(font: Ref) -> f64;
    fn CTFontGetXHeight(font: Ref) -> f64;
    fn CTTextTabCreate(align: u8, position: f64, options: Ref) -> Ref;
    fn CTParagraphStyleCreate(settings: *const Setting, count: usize) -> Ref;
    fn CTTypesetterCreateWithAttributedString(text: Ref) -> Ref;
    fn CTTypesetterSuggestLineBreak(typesetter: Ref, start: isize, width: f64) -> isize;
    fn CTTypesetterSuggestClusterBreak(typesetter: Ref, start: isize, width: f64) -> isize;
    fn CTTypesetterCreateLine(typesetter: Ref, range: Range) -> Ref;
    fn CTLineGetTypographicBounds(
        line: Ref,
        ascent: *mut f64,
        descent: *mut f64,
        leading: *mut f64,
    ) -> f64;
    fn CTLineEnumerateCaretOffsets(
        line: Ref,
        block: &block2::Block<dyn Fn(f64, isize, u8, *mut u8) + '_>,
    );
    fn CTLineGetImageBounds(line: Ref, context: Handle) -> Rect;
    fn CTLineDraw(line: Ref, context: Handle);
    fn CTLineGetGlyphRuns(line: Ref) -> Ref;
    fn CTLineGetStringRange(line: Ref) -> Range;
    fn CTLineGetPenOffsetForFlush(line: Ref, flush: f64, width: f64) -> f64;
    fn CTRunGetGlyphCount(run: Ref) -> isize;
    fn CTRunGetAttributes(run: Ref) -> Ref;
    fn CTRunGetPositions(run: Ref, range: Range, positions: *mut Point);
    fn CTRunGetGlyphs(run: Ref, range: Range, glyphs: *mut u16);
    fn CTFontGetGlyphsForCharacters(
        font: Ref,
        chars: *const u16,
        glyphs: *mut u16,
        count: isize,
    ) -> bool;
    fn CTFontGetAdvancesForGlyphs(
        font: Ref,
        orientation: u32,
        glyphs: *const u16,
        advances: *mut [f64; 2],
        count: isize,
    ) -> f64;
    fn CTFontGetBoundingRectsForGlyphs(
        font: Ref,
        orientation: u32,
        glyphs: *const u16,
        bounds: *mut Rect,
        count: isize,
    ) -> Rect;
    fn CTFontDrawGlyphs(
        font: Ref,
        glyphs: *const u16,
        positions: *const [f64; 2],
        count: usize,
        context: Handle,
    );
    fn CTFontCreatePathForGlyph(font: Ref, glyph: u16, transform: Ref) -> Ref;
}

struct Owned(Ref);

impl Owned {
    fn new(p: Ref) -> ResultOf<Self> {
        if p.is_null() {
            Err(STATUS_OUT_OF_MEMORY)
        } else {
            Ok(Self(p))
        }
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe {
            CFRelease(self.0);
        }
    }
}

unsafe fn dictionary(keys: &[Ref], values: &[Ref]) -> ResultOf<Owned> {
    debug_assert_eq!(keys.len(), values.len());
    Owned::new(CFDictionaryCreate(
        null(),
        keys.as_ptr(),
        values.as_ptr(),
        keys.len() as isize,
        &kCFTypeDictionaryKeyCallBacks,
        &kCFTypeDictionaryValueCallBacks,
    ))
}

unsafe fn paragraph(format: &Format, has_tabs: bool) -> ResultOf<Owned> {
    let direction: i8 = (format.flags & RTL != 0) as i8;
    let base_direction = Setting::new(13, &direction);
    if !has_tabs || format.tabs.is_empty() {
        return Owned::new(CTParagraphStyleCreate(&base_direction, 1));
    }
    // A CTTextTab, its attributes and array entry cost more than the
    // corresponding REAL in the original guest format.
    if format.tabs.len() > MAX_OWNED_BYTES / 128 {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    let stops = Owned::new(CFArrayCreateMutable(null(), 0, &kCFTypeArrayCallBacks))?;
    let mut x = format.first_tab as f64;
    let mut repeat = 0.0f64;
    for &interval in format.tabs.iter() {
        if !interval.is_finite() || interval < 0.0 || !x.is_finite() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if interval > 0.0 {
            repeat = interval as f64;
            x += repeat;
        } else if x == 0.0 {
            continue;
        }
        let tab = Owned::new(CTTextTabCreate(0, x, null()))?;
        CFArrayAppendValue(stops.0.cast_mut(), tab.0);
    }
    let settings = [
        base_direction,
        Setting::new(4, &stops.0),
        Setting::new(5, &repeat),
    ];
    Owned::new(CTParagraphStyleCreate(settings.as_ptr(), settings.len()))
}

// CoreText still consults system cascades when handed an empty cascade
// descriptor. Force the selected font's .notdef glyph for each unsupported
// scalar, preserving the UTF-16 indices used for range measurement.
unsafe fn without_fallback(font: &LayoutFont, string: Owned, units: &[u16]) -> ResultOf<Owned> {
    let mut glyphs = filled_vec(units.len())?;
    if CTFontGetGlyphsForCharacters(
        font.ct,
        units.as_ptr(),
        glyphs.as_mut_ptr(),
        units.len() as isize,
    ) {
        return Ok(string);
    }
    let attributed = Owned::new(CFAttributedStringCreateMutableCopy(null(), 0, string.0))?;
    let mut i = 0;
    // Adjacent equal glyph-info attributes otherwise coalesce into one
    // range, cease to match the one-scalar base string and re-enable
    // fallback. A private, alternating attribute keeps the ranges distinct.
    let label: Vec<u16> = "GDIPlusMissingGlyphBoundary".encode_utf16().collect();
    let boundary = Owned::new(CFStringCreateWithCharacters(
        null(),
        label.as_ptr(),
        label.len() as isize,
    ))?;
    let mut separate = false;
    let mut missing = 0;
    for scalar in char::decode_utf16(units.iter().copied()) {
        let start = i;
        let value = scalar.unwrap_or(char::REPLACEMENT_CHARACTER);
        i += value.len_utf16();
        // Keep layout controls, joiners and variation selectors in the
        // typesetter. They need no individually drawable glyph.
        if glyphs[start] != 0
            || value.is_control()
            || zero_width_control(value as u32)
            || matches!(value as u32, 0x2028..=0x2029 | 0xfe00..=0xfe0f | 0xe0100..=0xe01ef)
        {
            continue;
        }
        // Each override can produce a separate attributed-string segment,
        // glyph-info object and shaped run in addition to the UTF-16 bytes.
        missing += 1;
        if missing > MAX_OWNED_BYTES / 1024 {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        let length = (i - start) as isize;
        let base = Owned::new(CFStringCreateWithCharacters(
            null(),
            units[start..i].as_ptr(),
            length,
        ))?;
        let glyph = Owned::new(CTGlyphInfoCreateWithGlyph(0, font.ct, base.0))?;
        let range = Range {
            location: start as isize,
            length,
        };
        if separate {
            CFAttributedStringSetAttribute(
                attributed.0.cast_mut(),
                range,
                boundary.0,
                kCFBooleanTrue,
            );
        }
        separate = !separate;
        CFAttributedStringSetAttribute(
            attributed.0.cast_mut(),
            range,
            kCTGlyphInfoAttributeName,
            glyph.0,
        );
    }
    Ok(attributed)
}

fn paragraph_break(value: u16) -> bool {
    matches!(value, 10 | 13 | 0x2028 | 0x2029)
}

fn zero_width_control(value: u32) -> bool {
    matches!(value, 0 | 0x00ad | 0x061c | 0x200b..=0x200f | 0x202a..=0x202e | 0x2060..=0x206f | 0xfeff)
}

unsafe fn typesetter(
    font: &LayoutFont,
    format: &Format,
    units: &[u16],
) -> ResultOf<(Owned, Owned)> {
    let text = Owned::new(CFStringCreateWithCharacters(
        null(),
        units.as_ptr(),
        units.len() as isize,
    ))?;
    let style = paragraph(format, units.contains(&9))?;
    let language = if format.language == 0 {
        None
    } else {
        Owned::new(CFLocaleCreateLocaleIdentifierFromWindowsLocaleCode(
            null(),
            format.language.into(),
        ))
        .ok()
    };
    let keys = [
        kCTFontAttributeName,
        kCTParagraphStyleAttributeName,
        kCTForegroundColorFromContextAttributeName,
        kCTLanguageAttributeName,
    ];
    let values = [
        font.ct,
        style.0,
        kCFBooleanTrue,
        language.as_ref().map_or(null(), |l| l.0),
    ];
    let n = if language.is_some() { 4 } else { 3 };
    let attributes = dictionary(&keys[..n], &values[..n])?;
    let string = Owned::new(CFAttributedStringCreate(null(), text.0, attributes.0))?;
    let string = if format.flags & NO_FONT_FALLBACK != 0 {
        without_fallback(font, string, units)?
    } else {
        string
    };
    Ok((
        Owned::new(CTTypesetterCreateWithAttributedString(string.0))?,
        text,
    ))
}

// In the worst case the typesetter can emit one line per UTF-16 unit. Bound
// all input scans and working buffers using the same budget as bitmap storage.
const MAX_UNITS: usize = MAX_OWNED_BYTES / 128;

unsafe fn read_units(p: *const u16, length: i32) -> ResultOf<Vec<u16>> {
    if p.is_null() || length < -1 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if length >= 0 {
        if length as usize > MAX_UNITS {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        return guest_array(p, length as usize);
    }
    let mut units = Vec::new();
    while units.len() < MAX_UNITS {
        let base = p.wrapping_add(units.len());
        // Check no more than one guest page at a time for NUL-terminated
        // strings. A final unaligned WCHAR may straddle the page boundary.
        let chunk = ((4096 - (base as usize & 4095)) / 2)
            .max(1)
            .min(MAX_UNITS - units.len());
        if !guest_buffer(base, chunk, false) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        for i in 0..chunk {
            let unit = base.add(i).read_unaligned();
            if unit == 0 {
                return Ok(units);
            }
            units.push(unit);
        }
    }
    Err(STATUS_OUT_OF_MEMORY)
}

unsafe fn read_rect<R: Copy + Into<GpRectF>>(p: *const R) -> ResultOf<GpRectF> {
    if !guest_buffer(p, 1, false) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let rect = p.read_unaligned().into();
    if ![
        rect.x,
        rect.y,
        rect.width,
        rect.height,
        rect.x + rect.width,
        rect.y + rect.height,
    ]
    .iter()
    .all(|v| v.is_finite())
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    Ok(rect)
}

fn optional_format(h: Handle) -> ResultOf<Format> {
    if h.is_null() {
        Ok(Format::regular())
    } else {
        lookup(h)
    }
}

struct Text {
    units: Vec<u16>,
    // Offset in the source string for every retained UTF-16 code unit.
    source: Vec<usize>,
    hotkeys: Vec<usize>,
    composed: Option<Owned>,
}

impl Text {
    fn new(mut units: Vec<u16>, format: &Format) -> Self {
        if matches!(format.digit_substitution, 2 | 3) && units.iter().any(|c| (48..=57).contains(c))
        {
            // LOCALE_SNATIVEDIGITS uses the runtime's Windows LCID/ICU mapping.
            let mut digits = [0u16; 11];
            let last = crate::teb::last_error();
            let n = unsafe {
                crate::kernel32::string::GetLocaleInfoW(
                    format.digit_language.into(),
                    0x13,
                    digits.as_mut_ptr(),
                    digits.len() as i32,
                )
            };
            crate::teb::set_last_error(last);
            if n == 11 {
                for u in &mut units {
                    if (48..=57).contains(u) {
                        *u = digits[(*u - 48) as usize];
                    }
                }
            }
        }
        let mut source = Vec::with_capacity(units.len());
        let mut hotkeys = Vec::new();
        let mut prefix = false;
        for i in 0..units.len() {
            let u = units[i];
            if format.hotkey != 0 && !prefix && u == b'&' as u16 {
                prefix = true;
                continue;
            }
            if prefix && format.hotkey == 1 && u != b'&' as u16 {
                hotkeys.push(source.len());
            }
            prefix = false;
            units[source.len()] = u;
            source.push(i);
        }
        units.truncate(source.len());
        Self {
            units,
            source,
            hotkeys,
            composed: None,
        }
    }

    // CoreText can return the line origin for a caret *inside* the final
    // composed character. In a selection that can accidentally underline a
    // whole line. Resolve both ends in the original UTF-16 string first.
    fn cluster(&self, index: usize) -> std::ops::Range<usize> {
        let unit = index..index + 1;
        if index >= self.units.len()
            || paragraph_break(self.units[index])
            || (self.units[index] < 128
                && (index == 0 || self.units[index - 1] < 128)
                && self.units.get(index + 1).is_none_or(|&u| u < 128))
        {
            return unit;
        }
        let Some(source) = &self.composed else {
            return unit;
        };
        let range =
            unsafe { CFStringGetRangeOfComposedCharactersAtIndex(source.0, index as isize) };
        if range.location < 0 || range.length <= 0 {
            return unit;
        }
        let first = range.location as usize;
        let end = first + range.length as usize;
        if first > index || end <= index || end > self.units.len() {
            return unit;
        }
        // Foundation can attach a leading mark or joiner to the
        // preceding paragraph separator. Our typesetter shapes those
        // paragraphs independently. Keep each selection on its own side.
        let first = self.units[first..index]
            .iter()
            .rposition(|&u| paragraph_break(u))
            .map_or(first, |p| first + p + 1);
        let end = self.units[index + 1..end]
            .iter()
            .position(|&u| paragraph_break(u))
            .map_or(end, |p| index + 1 + p);
        first..end
    }

    fn fitted(&self, end: usize) -> i32 {
        if end == 0 {
            0
        } else {
            (self.source[end - 1] + 1) as i32
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Span {
    start: usize,
    end: usize,
    native_start: usize,
}

struct Line {
    native: Option<Owned>,
    // A path ellipsis can retain two disjoint segments of the source string.
    spans: [Span; 2],
    advance: f32,
    // CoreText places trailing RTL spaces at negative positions.
    // Normalize the complete line to a zero-based advance interval.
    origin: f32,
    cell: GpRectF,
    transform: Matrix,
}

fn native_line(setter: &Owned, start: usize, end: usize) -> ResultOf<Owned> {
    debug_assert!(start < end);
    let range = Range {
        location: start as isize,
        length: (end - start) as isize,
    };
    Owned::new(unsafe { CTTypesetterCreateLine(setter.0, range) })
}

fn fit_end(setter: &Owned, start: usize, end: usize, width: f32, words: bool) -> usize {
    if start >= end || width <= 0.0 {
        return start;
    }
    if width == f32::INFINITY {
        return end;
    }
    // The GDI+ fitting tolerance is 0.005 device units.
    let width = width as f64 + 0.005;
    let fit = unsafe {
        if words {
            CTTypesetterSuggestLineBreak(setter.0, start as isize, width)
        } else {
            CTTypesetterSuggestClusterBreak(setter.0, start as isize, width)
        }
    };
    start + (fit.max(0) as usize).min(end - start)
}

fn whitespace(unit: u16) -> bool {
    matches!(unit, 0x20 | 9)
}

fn trim_end(units: &[u16], start: usize, mut end: usize) -> usize {
    while end > start && whitespace(units[end - 1]) {
        end -= 1;
    }
    end
}

impl Line {
    fn plain(setter: &Owned, start: usize, end: usize, rtl: bool) -> ResultOf<Self> {
        let native = if start < end {
            Some(native_line(setter, start, end)?)
        } else {
            None
        };
        let (advance, origin) = if let Some(line) = &native {
            let width =
                unsafe { CTLineGetTypographicBounds(line.0, null_mut(), null_mut(), null_mut()) };
            let origin = if rtl && width.is_finite() {
                unsafe { CTLineGetPenOffsetForFlush(line.0, 1.0, width) }
            } else {
                0.
            };
            (width as f32, origin as f32)
        } else {
            (0., 0.)
        };
        if !advance.is_finite() || advance < 0. || !origin.is_finite() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        Ok(Self {
            native,
            spans: [
                Span {
                    start,
                    end,
                    native_start: start,
                },
                Span::default(),
            ],
            advance,
            origin,
            cell: GpRectF::default(),
            transform: MATRIX_IDENTITY,
        })
    }

    fn ellipsis(
        font: &LayoutFont,
        format: &Format,
        setter: &Owned,
        text: &Text,
        start: usize,
        end: usize,
        width: f32,
    ) -> ResultOf<Self> {
        // An unmeasured trailing space cannot displace a filename from
        // the retained suffix of a path ellipsis.
        let end = if format.flags & TRAILING_SPACES == 0 {
            trim_end(&text.units, start, end)
        } else {
            end
        };
        let shape = |prefix: usize, suffix: usize| -> ResultOf<Self> {
            let mut units = Vec::new();
            units
                .try_reserve_exact((prefix - start) + 1 + (end - suffix))
                .map_err(|_| STATUS_OUT_OF_MEMORY)?;
            units.extend_from_slice(&text.units[start..prefix]);
            units.push(0x2026);
            units.extend_from_slice(&text.units[suffix..end]);
            let (shortened, _) = unsafe { typesetter(font, format, &units)? };
            let mut line = Self::plain(&shortened, 0, units.len(), format.flags & RTL != 0)?;
            line.spans = [
                Span {
                    start,
                    end: prefix,
                    native_start: 0,
                },
                Span {
                    start: suffix,
                    end,
                    native_start: prefix - start + 1,
                },
            ];
            Ok(line)
        };
        // Shape the ellipsis together with the retained suffix. Kerning,
        // fallback and bidi reordering can change its measured advance.
        let mut suffix = end;
        let mut base = shape(start, end)?;
        if format.trimming == 5 && base.advance <= width + 0.005 {
            let tail = text.units[start..end]
                .iter()
                .rposition(|&c| matches!(c, 47 | 92))
                .map_or(start, |p| start + p);
            // Prefer the final path component. An oversized component or a
            // name with no directory separator still retains the extension.
            // Search composed-character boundaries, never orphaning half a
            // surrogate pair or detaching combining marks from their base.
            let mut lo = tail;
            let mut mid = if tail > start {
                tail
            } else {
                lo + (suffix - lo) / 2
            };
            while lo < suffix {
                let cluster = text.cluster(mid);
                // A path separator can itself be part of a composed
                // sequence. The retained path component bounds the search.
                let (at, after) = (cluster.start.max(lo), cluster.end.min(suffix));
                let candidate = shape(start, at)?;
                if candidate.advance <= width + 0.005 {
                    suffix = at;
                    base = candidate;
                } else {
                    lo = after;
                }
                mid = lo + (suffix - lo) / 2;
            }
        }
        // A CoreText break suggestion can force a first cluster wider
        // than the remaining space. Retry only on a strictly shorter
        // cluster/word boundary, retaining the shaped suffix on failure.
        let mut available = width - base.advance;
        let mut previous = suffix + 1;
        for _ in 0..4 {
            let prefix = fit_end(setter, start, suffix, available, format.trimming == 4);
            let prefix = trim_end(&text.units, start, prefix);
            if prefix == start || prefix >= previous {
                break;
            }
            let candidate = shape(prefix, suffix)?;
            if candidate.advance <= width + 0.005 {
                return Ok(candidate);
            }
            available -= candidate.advance - width + 0.005;
            previous = prefix;
        }
        Ok(base)
    }

    // A logical selection can be disjoint in visual order. In particular,
    // opposite ends of a right-to-left run can have the same primary caret
    // offset. CoreText's visual caret edges disambiguate those selections.
    fn intervals(&self, text: &Text, start: usize, end: usize, visit: impl FnMut(f32, f32)) {
        if start >= end || end > text.units.len() {
            return;
        }
        let first = text.cluster(start).start;
        let last = text.cluster(end - 1).end;
        self.visual_intervals(text, &[first..last], visit);
    }

    // Intersect sorted logical selections with the visible source spans.
    fn visual_intervals(
        &self,
        text: &Text,
        selected: &[std::ops::Range<usize>],
        mut visit: impl FnMut(f32, f32),
    ) {
        let Some(line) = self.native.as_ref() else {
            return;
        };
        if selected.is_empty() {
            return;
        }
        let [first, second] = self.spans;
        if second.start == second.end
            && matches!(selected, [only] if only.start <= first.start && only.end >= first.end)
            && self.advance > 0.
            && first.end - first.start == unsafe { CTLineGetStringRange(line.0) }.length as usize
        {
            visit(0., self.advance);
            return;
        }

        // CTLineGetOffsetForStringIndex walks the line for every lookup.
        // Enumerating the two edges of each caret interval instead scales
        // with the text even for many separate hotkey underlines. The edges
        // arrive in visual order, with the trailing edge first in RTL text.
        let intersects = |a: usize, b: usize| {
            self.spans.iter().any(|span| {
                let start = a.max(span.native_start);
                let end = b.min(span.native_start + span.end - span.start);
                if start >= end {
                    return false;
                }
                let start = span.start + start - span.native_start;
                let end = span.start + end - span.native_start;
                let first = selected.partition_point(|r| r.end <= start);
                selected[first..]
                    .iter()
                    .take_while(|r| r.start < end)
                    .any(|range| {
                        // A character's trailing edge can include omitted format
                        // controls. Selecting the controls alone has no advance.
                        text.units[start.max(range.start)..end.min(range.end)]
                            .iter()
                            .any(|&u| !zero_width_control(u as u32))
                    })
            })
        };
        use std::cell::{Cell, RefCell};
        let left = Cell::new(None::<(f64, isize)>);
        let pending = Cell::new(None::<(f64, f64)>);
        let visitor = RefCell::new(&mut visit);
        let edge = block2::StackBlock::new(|x: f64, index: isize, _leading: u8, _stop: *mut u8| {
            // Embedded NULs immediately after joiners can produce an extra
            // caret beyond the typographic bounds, despite no visible ink.
            let x = (x + self.origin as f64).clamp(0., self.advance as f64);
            let Some((a, i)) = left.take() else {
                left.set(Some((x, index)));
                return;
            };
            if i < 0
                || index < 0
                || !a.is_finite()
                || !x.is_finite()
                || x <= a
                || !intersects(i.min(index) as usize, i.max(index) as usize + 1)
            {
                return;
            }
            if let Some((old_a, old_b)) = pending.get() {
                if a <= old_b + 0.000_01 {
                    pending.set(Some((old_a.min(a), old_b.max(x))));
                    return;
                }
                visitor.borrow_mut()(old_a as f32, (old_b - old_a) as f32);
            }
            pending.set(Some((a, x)));
        });
        // The stack block runs synchronously and is not retained by CoreText.
        unsafe {
            CTLineEnumerateCaretOffsets(line.0, &edge);
        }
        if let Some((a, b)) = pending.get() {
            visit(a as f32, (b - a) as f32);
        }
    }
}

fn aligned(origin: f32, extent: f32, used: f32, alignment: i32) -> f32 {
    match alignment {
        1 => origin + (extent - used) * 0.5,
        2 => origin + extent - used,
        _ => origin,
    }
}

// CoreText positions use an upward-positive y axis relative to the baseline.
// A vertical GDI+ line rotates the baseline clockwise about its origin.
fn baseline(x: f32, y: f32, vertical: bool) -> Matrix {
    if vertical {
        [0.0, 1.0, 1.0, 0.0, x, y]
    } else {
        [1.0, 0.0, 0.0, -1.0, x, y]
    }
}

struct Layout {
    text: Text,
    lines: Vec<Line>,
    bounds: GpRectF,
    fitted: i32,
    vertical: bool,
}

impl Layout {
    fn build(
        units: Vec<u16>,
        font: &LayoutFont,
        format: &Format,
        rect: GpRectF,
        for_path: bool,
    ) -> ResultOf<Self> {
        let vertical = format.flags & VERTICAL != 0;
        let text = Text::new(units, format);
        let mut layout = Self {
            text,
            lines: Vec::new(),
            bounds: GpRectF {
                x: rect.x,
                y: rect.y,
                width: 0.0,
                height: 0.0,
            },
            fitted: 0,
            vertical,
        };
        // The Windows expectations in Wine's test_measure_string and
        // test_measure_string_vertical distinguish the two 1/6-em advance
        // margins from a single 1/8-em margin beneath the block. It lies to
        // the left after rotation. Neither enlarges a character's region.
        let (margin, block_margin) = if for_path || format.typographic {
            (0., 0.)
        } else {
            (font.em_size / 6., font.em_size / 8.)
        };
        let (length, depth) = if vertical {
            (rect.height, rect.width)
        } else {
            (rect.width, rect.height)
        };
        let max_advance = if length > 0.0 {
            length - 2.0 * margin
        } else {
            f32::INFINITY
        };
        let max_depth = if depth > 0.0 { depth } else { f32::INFINITY };
        let size = font.line_height;
        if !size.is_finite() || size <= 0.0 || !margin.is_finite() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if layout.text.units.is_empty() || max_advance <= 0.0 {
            return Ok(layout);
        }
        let (setter, source) = unsafe { typesetter(font, format, &layout.text.units)? };
        layout.text.composed = Some(source);
        let text = &layout.text;
        let u = &text.units;
        let no_wrap = format.flags & NO_WRAP != 0;
        let line_limit = format.flags & LINE_LIMIT != 0;
        let mut used = 0.0f32;
        let mut widest = 0.0f32;
        let mut start = 0;
        'paragraphs: while start < u.len() {
            let end = start
                + u[start..]
                    .iter()
                    .position(|&c| paragraph_break(c))
                    .unwrap_or(u.len() - start);
            let after = if end == u.len() {
                end
            } else if u[end] == 13 && u.get(end + 1) == Some(&10) {
                end + 2
            } else {
                end + 1
            };

            loop {
                let remaining = max_depth - used;
                if remaining <= 0.0 || (line_limit && remaining + 0.005 < size) {
                    break 'paragraphs;
                }
                let line_size = if format.flags & NO_CLIP != 0 {
                    size
                } else {
                    size.min(remaining)
                };
                let words = !no_wrap || matches!(format.trimming, 2 | 4);
                let mut next = fit_end(&setter, start, end, max_advance, words);
                if next == start && end > start {
                    break 'paragraphs;
                }
                if format.flags & TRAILING_SPACES == 0 {
                    while next < end && whitespace(u[next]) {
                        next += 1;
                    }
                }
                let visible = if format.flags & TRAILING_SPACES == 0 {
                    trim_end(u, start, next)
                } else {
                    next
                };
                let overflow = next < end;
                let last_line =
                    no_wrap || remaining <= size || (line_limit && remaining + 0.005 < 2.0 * size);
                let ellipsis = matches!(format.trimming, 3..=5)
                    && last_line
                    && (overflow || (after < u.len() && remaining <= size));
                let line = if ellipsis {
                    Line::ellipsis(font, format, &setter, text, start, end, max_advance)?
                } else {
                    Line::plain(&setter, start, visible, format.flags & RTL != 0)?
                };
                // A typesetter can suggest the first cluster even if it does not fit.
                if line.advance > max_advance + 0.005 {
                    break 'paragraphs;
                }
                widest = widest.max(line.advance);
                layout.fitted = if ellipsis {
                    // Prefix and suffix can have different accelerator counts.
                    let [prefix, suffix] = line.spans;
                    text.fitted(prefix.end) + text.fitted(suffix.end) - text.fitted(suffix.start)
                } else {
                    text.fitted(if overflow { next } else { after })
                };
                used += line_size;
                if !used.is_finite() {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                layout
                    .lines
                    .try_reserve(1)
                    .map_err(|_| STATUS_OUT_OF_MEMORY)?;
                layout.lines.push(line);
                if ellipsis || (overflow && no_wrap) {
                    break 'paragraphs;
                }
                if !overflow {
                    start = after;
                    break;
                }
                start = next;
            }
        }
        if layout.lines.is_empty() {
            return Ok(layout);
        }
        let align = if format.flags & RTL != 0 && (0..=2).contains(&format.align) {
            2 - format.align
        } else {
            format.align
        };
        let length = widest + 2.0 * margin;
        let padding = if format.flags & NO_CLIP != 0 {
            block_margin
        } else {
            block_margin.min((max_depth - used).max(0.))
        };
        let (width, height, x_align, y_align) = if vertical {
            (used + padding, length, format.line_align, align)
        } else {
            (length, used + padding, align, format.line_align)
        };
        if !width.is_finite() || !height.is_finite() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        layout.bounds = GpRectF {
            x: aligned(rect.x, rect.width, width, x_align),
            y: aligned(rect.y, rect.height, height, y_align),
            width,
            height,
        };
        let ascent = unsafe { CTFontGetAscent(font.ct) } as f32;
        for (i, line) in layout.lines.iter_mut().enumerate() {
            let offset = size * i as f32;
            let depth = size.min((used - offset).max(0.0));
            let advance = line.advance;
            if vertical {
                let x = layout.bounds.x + padding + offset;
                let y = aligned(rect.y, rect.height, advance + 2.0 * margin, align) + margin;
                line.cell = GpRectF {
                    x,
                    y,
                    width: depth,
                    height: advance,
                };
                line.transform = baseline(x + size - ascent, y + line.origin, true);
            } else {
                let x = aligned(rect.x, rect.width, advance + 2.0 * margin, align) + margin;
                let y = aligned(rect.y, rect.height, used, format.line_align) + offset;
                line.cell = GpRectF {
                    x,
                    y,
                    width: advance,
                    height: depth,
                };
                line.transform = baseline(x + line.origin, y + ascent, false);
            }
            if !line.transform.iter().all(|v| v.is_finite()) {
                return Err(STATUS_INVALID_PARAMETER);
            }
        }
        Ok(layout)
    }
}

fn graphics_status(h: Handle, f: impl FnOnce(&GpGraphicsObj) -> ResultOf<()>) -> GpStatus {
    state::with_graphics(h, |g| f(g).map_or_else(|e| e, |_| STATUS_OK))
}

pub unsafe extern "win64" fn GdipMeasureString(
    graphics: Handle,
    string: *const u16,
    length: i32,
    font: Handle,
    rect: *const GpRectF,
    format: Handle,
    bounds: *mut GpRectF,
    fitted: *mut i32,
    lines: *mut i32,
) -> GpStatus {
    graphics_status(graphics, |g| {
        check_out(bounds)?;
        if !fitted.is_null() {
            check_out(fitted)?;
        }
        if !lines.is_null() {
            check_out(lines)?;
        }
        let rect = read_rect(rect)?;
        let format = optional_format(format)?;
        let font = fonts::layout_font(font, g)?;
        let layout = Layout::build(read_units(string, length)?, &font, &format, rect, false)?;
        bounds.write_unaligned(layout.bounds);
        if !fitted.is_null() {
            fitted.write_unaligned(layout.fitted);
        }
        if !lines.is_null() {
            lines.write_unaligned(layout.lines.len() as i32);
        }
        Ok(())
    })
}

fn succeeded(code: GpStatus) -> ResultOf<()> {
    if code == STATUS_OK {
        Ok(())
    } else {
        Err(code)
    }
}

pub unsafe extern "win64" fn GdipMeasureCharacterRanges(
    graphics: Handle,
    string: *const u16,
    length: i32,
    font: Handle,
    rect: *const GpRectF,
    format: Handle,
    region_count: i32,
    regions: *const Handle,
) -> GpStatus {
    graphics_status(graphics, |g| {
        let format = lookup(format)?;
        let rect = read_rect(rect)?;
        let font = fonts::layout_font(font, g)?;
        if region_count < format.ranges.len() as i32
            || regions.is_null()
            || string.is_null()
            || length < -1
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        // A negative width preserves the existing regions. Zero-sized layout
        // clips clear them, unlike zero-sized MeasureString point origins.
        if rect.width < 0.0 || format.ranges.is_empty() {
            return Ok(());
        }
        let dest = guest_array(regions, format.ranges.len())?;
        for &region in &dest {
            succeeded(GdipGetRegionBounds(
                region,
                graphics,
                &mut GpRectF::default(),
            ))?;
        }
        if (rect.height <= 0.0 || rect.width == 0.0) && format.flags & NO_CLIP == 0 {
            for region in dest {
                succeeded(GdipSetEmpty(region))?;
            }
            return Ok(());
        }
        let layout = Layout::build(read_units(string, length)?, &font, &format, rect, false)?;
        let source = &layout.text.source;
        // The same output handle may occur in several slots. Accumulate all
        // rectangles for one handle before replacing it with a balanced union.
        let mut order = filled_vec::<usize>(dest.len())?;
        for (i, slot) in order.iter_mut().enumerate() {
            *slot = i;
        }
        order.sort_unstable_by_key(|&i| dest[i] as usize);
        let mut pieces = Vec::new();
        for group in order.chunk_by(|&a, &b| dest[a] == dest[b]) {
            pieces.clear();
            for &index in group {
                let [first, count] = format.ranges[index];
                let start = source.partition_point(|&v| v < first.max(0) as usize);
                let end =
                    source.partition_point(|&v| v < first.saturating_add(count).max(0) as usize);
                if start >= end {
                    continue;
                }
                let first_line = layout
                    .lines
                    .partition_point(|l| l.spans[0].end.max(l.spans[1].end) <= start);
                for line in layout.lines[first_line..]
                    .iter()
                    .take_while(|l| l.spans[0].start < end)
                {
                    let mut result = Ok(());
                    line.intervals(&layout.text, start, end, |offset, extent| {
                        if result.is_err() {
                            return;
                        }
                        let mut r = line.cell;
                        if layout.vertical {
                            r.y += offset;
                            r.height = extent;
                        } else {
                            r.x += offset;
                            r.width = extent;
                        }
                        if pieces.len() >= MAX_OWNED_BYTES / std::mem::size_of::<GpRectF>()
                            || pieces.try_reserve(1).is_err()
                        {
                            result = Err(STATUS_OUT_OF_MEMORY);
                            return;
                        }
                        pieces.push(r);
                    });
                    result?;
                }
            }
            succeeded(region::replace_ranges(dest[group[0]], &pieces))?;
        }
        Ok(())
    })
}

// Glyph masks are drawn in device pixels and composited through the same
// brush sampler, clip, image locks and source-copy rules as other GDI+ fills.
#[repr(C)]
struct Transform {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    tx: f64,
    ty: f64,
}

impl From<Matrix> for Transform {
    fn from([a, b, c, d, tx, ty]: Matrix) -> Self {
        Self {
            a: a.into(),
            b: b.into(),
            c: c.into(),
            d: d.into(),
            tx: tx.into(),
            ty: ty.into(),
        }
    }
}

impl From<GpRectF> for Rect {
    fn from(r: GpRectF) -> Self {
        Self {
            x: r.x.into(),
            y: r.y.into(),
            w: r.width.into(),
            h: r.height.into(),
        }
    }
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGBitmapContextCreate(
        data: Handle,
        width: usize,
        height: usize,
        bits: usize,
        stride: usize,
        space: Handle,
        info: u32,
    ) -> Handle;
    fn CGContextRelease(ctx: Handle);
    fn CGContextSaveGState(ctx: Handle);
    fn CGContextRestoreGState(ctx: Handle);
    fn CGContextSetShouldAntialias(ctx: Handle, antialias: bool);
    fn CGContextSetShouldSmoothFonts(ctx: Handle, smooth: bool);
    fn CGContextSetShouldSubpixelPositionFonts(ctx: Handle, subpixel: bool);
    fn CGContextSetGrayFillColor(ctx: Handle, gray: f64, alpha: f64);
    fn CGContextConcatCTM(ctx: Handle, transform: Transform);
    fn CGContextClipToRect(ctx: Handle, rect: Rect);
    fn CGContextFillRect(ctx: Handle, rect: Rect);
    fn CGContextSetTextMatrix(ctx: Handle, matrix: Transform);
    fn CGContextSetTextPosition(ctx: Handle, x: f64, y: f64);
}

#[derive(Default)]
struct Bounds(Option<[f32; 4]>);

impl Bounds {
    fn include(&mut self, m: &Matrix, r: Rect) -> ResultOf<()> {
        for x in [r.x, r.x + r.w] {
            for y in [r.y, r.y + r.h] {
                let (x, y) = matrix_transform_pt(m, x as f32, y as f32);
                if !x.is_finite() || !y.is_finite() {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                let b = self.0.get_or_insert([x, y, x, y]);
                b[0] = b[0].min(x);
                b[1] = b[1].min(y);
                b[2] = b[2].max(x);
                b[3] = b[3].max(y);
            }
        }
        Ok(())
    }

    // Advance boxes can omit italic side bearings, combining marks and
    // decorations. Preserve both measured advances and actual glyph ink for
    // the automatic metafile frame and bounded brush snapshots.
    fn recording_bounds(mut self, measured: GpRectF) -> ResultOf<GpRectF> {
        self.include(&MATRIX_IDENTITY, measured.into())?;
        self.rect()
    }

    fn rect(&self) -> ResultOf<GpRectF> {
        let Some([x, y, right, bottom]) = self.0 else {
            return Ok(GpRectF::default());
        };
        let width = right - x;
        let height = bottom - y;
        if !width.is_finite() || !height.is_finite() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        Ok(GpRectF {
            x,
            y,
            width,
            height,
        })
    }
}

fn filled_vec<T: Copy + Default>(count: usize) -> ResultOf<Vec<T>> {
    if count > MAX_OWNED_BYTES / std::mem::size_of::<T>() {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    let mut buffer = Vec::new();
    buffer
        .try_reserve_exact(count)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    buffer.resize(count, T::default());
    Ok(buffer)
}

fn paint(
    g: &GpGraphicsObj,
    brush: &GpBrushObj,
    ink: Bounds,
    clip: Option<GpRectF>,
    draw: impl FnOnce(Handle),
) -> ResultOf<()> {
    let Some([mut xmin, mut ymin, mut xmax, mut ymax]) = ink.0 else {
        return Ok(());
    };
    // Intersect before allocating the coverage mask. Sparse driver origins
    // and long overhanging strings may reach far beyond a small dirty area.
    // Exact vector clipping still happens in the context and per pixel.
    let (mut left, mut top, mut right, mut bottom) = target_bounds(&g.target);
    if let Some(region) = &g.clip {
        left = left.max(region.extents.left);
        top = top.max(region.extents.top);
        right = right.min(region.extents.right);
        bottom = bottom.min(region.extents.bottom);
    }
    if let Some(rect) = clip {
        let mut mapped = Bounds::default();
        mapped.include(&g.device_transform(), rect.into())?;
        if let Some([x, y, r, b]) = mapped.0 {
            xmin = xmin.max(x);
            ymin = ymin.max(y);
            xmax = xmax.min(r);
            ymax = ymax.min(b);
        }
    }
    let x0 = (xmin.floor() as i32).saturating_sub(1).max(left);
    let y0 = (ymin.floor() as i32).saturating_sub(1).max(top);
    let x1 = (xmax.ceil() as i32).saturating_add(1).min(right);
    let y1 = (ymax.ceil() as i32).saturating_add(1).min(bottom);
    if x1 <= x0 || y1 <= y0 {
        return Ok(());
    }
    let sampler = brush.sampler(g)?;
    let width = (x1 as i64 - x0 as i64) as usize;
    let height = (y1 as i64 - y0 as i64) as usize;
    let stride = (width + 15) & !15;
    let mut mask = filled_vec::<u8>(stride.checked_mul(height).ok_or(STATUS_OUT_OF_MEMORY)?)?;
    unsafe {
        // kCGImageAlphaOnly, 8-bit per-pixel coverage. The mask is top-down
        // in memory while a bitmap context's default user space is y-up.
        let ctx = CGBitmapContextCreate(
            mask.as_mut_ptr().cast(),
            width,
            height,
            8,
            stride,
            null_mut(),
            7,
        );
        if ctx.is_null() {
            return Err(STATUS_GENERIC_ERROR);
        }
        CGContextSetShouldAntialias(ctx, !matches!(g.text_hint, 1 | 2));
        CGContextSetShouldSmoothFonts(ctx, false);
        CGContextSetShouldSubpixelPositionFonts(ctx, !matches!(g.text_hint, 1 | 3));
        CGContextSetGrayFillColor(ctx, 1.0, 1.0);
        let to_mask = [1.0, 0.0, 0.0, -1.0, -(x0 as f32), y1 as f32];
        CGContextConcatCTM(ctx, matrix_multiply(&g.device_transform(), &to_mask).into());
        if let Some(rect) = clip {
            CGContextClipToRect(ctx, rect.into());
        }
        draw(ctx);
        CGContextRelease(ctx);
    }
    let mut image = match &g.target {
        GraphicsTarget::Image(entry) => Some(entry.lock().unwrap_or_else(|e| e.into_inner())),
        GraphicsTarget::Hdc(_) => None,
        // Recording uses DrawString and DrawDriverString even for SourceCopy.
        // Sending a rectangular coverage mask would clear non-glyph pixels.
        GraphicsTarget::Recording(_) => return Err(STATUS_WRONG_STATE),
    };
    if image
        .as_ref()
        .is_some_and(|image| image.lock_state.is_some())
    {
        return Err(STATUS_OBJECT_BUSY);
    }
    let replace = g.compositing_mode == 1;
    for (y, row) in (y0..y1).zip(mask.chunks_exact(stride)) {
        for (x, &coverage) in (x0..x1).zip(row) {
            if coverage == 0 || !g.accepts(x, y) {
                continue;
            }
            let argb = sampler.at(x, y);
            let alpha = ((argb >> 24) * u32::from(coverage) + 127) / 255;
            let src = (argb & 0x00ff_ffff) | (alpha << 24);
            if let Some(image) = image.as_mut() {
                let color = if replace || alpha == 255 {
                    src
                } else {
                    let old =
                        read_pixel_argb(image, x as u32, y as u32).ok_or(STATUS_GENERIC_ERROR)?;
                    alpha_blend_argb(old, src)
                };
                if !write_pixel_argb(image, x as u32, y as u32, color) {
                    return Err(STATUS_GENERIC_ERROR);
                }
            } else if let GraphicsTarget::Hdc(hdc) = &g.target {
                plot_hdc_pixel(*hdc, x, y, src, replace);
            }
        }
    }
    Ok(())
}

impl Layout {
    fn decorations(&self, font: &LayoutFont) -> Vec<GpRectF> {
        if font.style & 12 == 0 && self.text.hotkeys.is_empty() {
            return Vec::new();
        }
        let thickness = unsafe { CTFontGetUnderlineThickness(font.ct) } as f32;
        let underline = unsafe { CTFontGetUnderlinePosition(font.ct) } as f32;
        let strike = unsafe { CTFontGetXHeight(font.ct) } as f32 * 0.5;
        let mut selected = Vec::new();
        let mut rectangles = Vec::new();
        for line in &self.lines {
            let mut segment = |offset: f32, length: f32, rise: f32| {
                let (x, y) = matrix_transform_pt(&line.transform, offset - line.origin, rise);
                let half = thickness * 0.5;
                let r = if self.vertical {
                    GpRectF {
                        x: x - half,
                        y,
                        width: thickness,
                        height: length,
                    }
                } else {
                    GpRectF {
                        x,
                        y: y - half,
                        width: length,
                        height: thickness,
                    }
                };
                rectangles.push(r);
            };
            if font.style & 8 != 0 {
                segment(0.0, line.advance, strike);
            }
            if font.style & 4 != 0 {
                segment(0.0, line.advance, underline);
            } else {
                selected.clear();
                for span in line.spans {
                    let keys = &self.text.hotkeys;
                    let first = keys.partition_point(|&i| i < span.start);
                    let last = keys.partition_point(|&i| i < span.end);
                    let mut i = first;
                    while i < last {
                        let mut range = self.text.cluster(keys[i]);
                        i += 1;
                        while i < last && keys[i] <= range.end {
                            if keys[i] == range.end {
                                range.end = self.text.cluster(range.end).end;
                            }
                            i += 1;
                        }
                        selected.push(range);
                    }
                }
                line.visual_intervals(&self.text, &selected, |offset, width| {
                    segment(offset, width, underline)
                });
            }
        }
        rectangles
    }

    fn ink(&self, device: Matrix, decorations: &[GpRectF]) -> ResultOf<Bounds> {
        let mut ink = Bounds::default();
        for line in &self.lines {
            if let Some(native) = &line.native {
                let bounds = unsafe { CTLineGetImageBounds(native.0, null_mut()) };
                if bounds.w > 0.0 && bounds.h > 0.0 {
                    ink.include(&matrix_multiply(&line.transform, &device), bounds)?;
                }
            }
        }
        for r in decorations {
            ink.include(&device, (*r).into())?;
        }
        Ok(ink)
    }

    fn draw(
        &self,
        g: &GpGraphicsObj,
        font: &LayoutFont,
        brush: &GpBrushObj,
        clip: Option<GpRectF>,
    ) -> ResultOf<()> {
        let device = g.device_transform();
        let decorations = self.decorations(font);
        let ink = self.ink(device, &decorations)?;
        paint(g, brush, ink, clip, |ctx| unsafe {
            for line in &self.lines {
                if let Some(native) = &line.native {
                    CGContextSaveGState(ctx);
                    CGContextConcatCTM(ctx, line.transform.into());
                    CGContextSetTextMatrix(ctx, MATRIX_IDENTITY.into());
                    CGContextSetTextPosition(ctx, 0.0, 0.0);
                    CTLineDraw(native.0, ctx);
                    CGContextRestoreGState(ctx);
                }
            }
            for r in decorations {
                CGContextFillRect(ctx, r.into());
            }
        })
    }
}

pub unsafe extern "win64" fn GdipDrawString(
    graphics: Handle,
    string: *const u16,
    length: i32,
    font: Handle,
    rect: *const GpRectF,
    format: Handle,
    brush: Handle,
) -> GpStatus {
    graphics_status(graphics, |g| {
        let brush = snapshot_brush(brush)?;
        let font_handle = font;
        let font = fonts::layout_font(font_handle, g)?;
        let explicit_format = !format.is_null();
        let format = optional_format(format)?;
        let rect = read_rect(rect)?;
        let units = read_units(string, length)?;
        let clip = format.flags & NO_CLIP == 0 && rect.width != 0.0 && rect.height != 0.0;
        if clip && (rect.width < 0.0 || rect.height < 0.0) {
            return Ok(());
        }
        if matches!(g.target, GraphicsTarget::Recording(_)) && !units.is_empty() {
            let mut measured = filled_vec::<u16>(units.len())?;
            measured.copy_from_slice(&units);
            let layout = Layout::build(measured, &font, &format, rect, false)?;
            let content = recording::TextRecord::String {
                units: &units,
                rect,
                format: explicit_format.then_some(&format),
            };
            return recording::draw_text(
                g,
                &brush,
                font_handle,
                font.em_size,
                layout
                    .ink(MATRIX_IDENTITY, &layout.decorations(&font))?
                    .recording_bounds(layout.bounds)?,
                content,
            );
        }
        let layout = Layout::build(units, &font, &format, rect, false)?;
        layout.draw(g, &font, &brush, clip.then_some(rect))
    })
}

const CMAP_LOOKUP: i32 = 1;
const DRIVER_VERTICAL: i32 = 2;
const REALIZED_ADVANCE: i32 = 4;
const LIMIT_SUBPIXEL: i32 = 8;

fn driver_glyphs(font: &LayoutFont, units: &[u16], flags: i32) -> ResultOf<Option<Vec<u16>>> {
    let n = units.len();
    if n != 0 && flags & CMAP_LOOKUP != 0 {
        let mut ids = filled_vec(n)?;
        // CoreText writes .notdef for missing characters and returns false
        // when any are absent. Keep the valid indices in the same run.
        unsafe {
            CTFontGetGlyphsForCharacters(font.ct, units.as_ptr(), ids.as_mut_ptr(), n as isize);
        }
        Ok(Some(ids))
    } else {
        Ok(None)
    }
}

fn driver_advances(
    font: &LayoutFont,
    units: &[u16],
    flags: i32,
) -> ResultOf<(Option<Vec<u16>>, Vec<[f64; 2]>)> {
    let n = units.len();
    if n == 0 {
        return Ok((None, Vec::new()));
    }
    let glyphs = driver_glyphs(font, units, flags)?;
    let mut advances = filled_vec(n)?;
    unsafe {
        CTFontGetAdvancesForGlyphs(
            font.ct,
            1,
            glyphs.as_deref().unwrap_or(units).as_ptr(),
            advances.as_mut_ptr(),
            n as isize,
        );
    }
    Ok((glyphs, advances))
}

// Match gdi32::text's choice of U+0020 for ETO_GLYPH_INDEX runs.
// Glyph zero denotes a missing mapping and must not receive break spacing.
pub(super) fn break_glyph(g: &GpGraphicsObj, font: Handle) -> ResultOf<u16> {
    let font = fonts::layout_font(font, g)?;
    let mut glyph = 0;
    let found = unsafe { CTFontGetGlyphsForCharacters(font.ct, &0x20, &mut glyph, 1) };
    if found && glyph != 0 {
        Ok(glyph)
    } else {
        Err(STATUS_INVALID_PARAMETER)
    }
}

// Plain EMF text justification needs explicit natural positions before
// distributing break extras. Include the terminal advance for alignment
// and updating the playback DC's current position.
pub(super) fn realized_positions(
    g: &GpGraphicsObj,
    font: Handle,
    units: &[u16],
    flags: i32,
) -> ResultOf<Vec<GpPointF>> {
    if units.len() > MAX_UNITS {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    let font = fonts::layout_font(font, g)?;
    let (_, advances) = driver_advances(&font, units, flags)?;
    let mut positions = Vec::new();
    positions
        .try_reserve_exact(units.len() + 1)
        .map_err(|_| STATUS_OUT_OF_MEMORY)?;
    positions.push(GpPointF::default());
    let mut distance = 0.;
    for [width, _] in advances {
        distance += width;
        let offset = distance as f32;
        if !offset.is_finite() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        positions.push(if flags & DRIVER_VERTICAL != 0 {
            GpPointF { x: 0., y: offset }
        } else {
            GpPointF { x: offset, y: 0. }
        });
    }
    Ok(positions)
}

struct DriverRun {
    unicode: Option<Vec<u16>>,
    anchors: Vec<GpPointF>,
    matrix: Matrix,
    glyphs: Vec<u16>,
    positions: Vec<[f64; 2]>,
    transform: Matrix,
    bounds: GpRectF,
}

impl DriverRun {
    unsafe fn new(
        text: *const u16,
        length: i32,
        font: &LayoutFont,
        positions: *const GpPointF,
        flags: i32,
        matrix: Handle,
    ) -> ResultOf<Self> {
        if positions.is_null() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let matrix = if matrix.is_null() {
            MATRIX_IDENTITY
        } else {
            matrices()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&(matrix as usize))
                .copied()
                .ok_or(STATUS_INVALID_PARAMETER)?
        };
        if !matrix.iter().all(|v| v.is_finite()) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let units = read_units(text, length)?;
        let n = units.len();
        if n == 0 {
            return Ok(Self {
                unicode: None,
                anchors: Vec::new(),
                matrix,
                glyphs: Vec::new(),
                positions: Vec::new(),
                transform: MATRIX_IDENTITY,
                bounds: GpRectF::default(),
            });
        }
        let realized = flags & REALIZED_ADVANCE != 0;
        let anchors = guest_array(positions, if realized { 1 } else { n })?;
        let (mapped, advances) = driver_advances(font, &units, flags)?;
        let (glyphs, unicode) = if let Some(ids) = mapped {
            (ids, Some(units))
        } else {
            (units, None)
        };
        let ascent = CTFontGetAscent(font.ct);
        let descent = CTFontGetDescent(font.ct);
        // The optional matrix changes the glyph basis. Explicit anchor
        // positions stay in world coordinates, as in get_font_hfont().
        let mut transform =
            matrix_multiply(&baseline(0.0, 0.0, flags & DRIVER_VERTICAL != 0), &matrix);
        transform[4] = anchors[0].x;
        transform[5] = anchors[0].y;
        let mut inverse = transform;
        if !matrix_invert_arr(&mut inverse) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let mut positions = filled_vec(n)?;
        let mut bounds = Bounds::default();
        let mut x = 0.0;
        for i in 0..n {
            let y = if realized {
                0.0
            } else {
                let (px, py) = matrix_transform_pt(&inverse, anchors[i].x, anchors[i].y);
                x = px as f64;
                py as f64
            };
            positions[i] = [x, y];
            let w = advances[i][0];
            bounds.include(
                &transform,
                Rect {
                    x,
                    y: y - descent,
                    w,
                    h: ascent + descent,
                },
            )?;
            x += w;
        }
        Ok(Self {
            unicode,
            anchors,
            matrix,
            glyphs,
            positions,
            transform,
            bounds: bounds.rect()?,
        })
    }

    fn ink(&self, font: &LayoutFont, device: Matrix) -> ResultOf<Bounds> {
        let mut rects = filled_vec(self.glyphs.len())?;
        unsafe {
            CTFontGetBoundingRectsForGlyphs(
                font.ct,
                1,
                self.glyphs.as_ptr(),
                rects.as_mut_ptr(),
                rects.len() as isize,
            );
        }
        let device = matrix_multiply(&self.transform, &device);
        let mut ink = Bounds::default();
        for (mut r, &[x, y]) in rects.into_iter().zip(&self.positions) {
            if r.w > 0.0 && r.h > 0.0 {
                r.x += x;
                r.y += y;
                ink.include(&device, r)?;
            }
        }
        Ok(ink)
    }

    fn draw(
        &self,
        g: &GpGraphicsObj,
        font: &LayoutFont,
        flags: i32,
        brush: &GpBrushObj,
    ) -> ResultOf<()> {
        if self.glyphs.is_empty() {
            return Ok(());
        }
        let ink = self.ink(font, g.device_transform())?;
        paint(g, brush, ink, None, |ctx| unsafe {
            CGContextConcatCTM(ctx, self.transform.into());
            CGContextSetTextMatrix(ctx, MATRIX_IDENTITY.into());
            if flags & LIMIT_SUBPIXEL != 0 {
                CGContextSetShouldSubpixelPositionFonts(ctx, false);
            }
            CTFontDrawGlyphs(
                font.ct,
                self.glyphs.as_ptr(),
                self.positions.as_ptr(),
                self.glyphs.len(),
                ctx,
            );
        })
    }
}

pub unsafe extern "win64" fn GdipMeasureDriverString(
    graphics: Handle,
    text: *const u16,
    length: i32,
    font: Handle,
    positions: *const GpPointF,
    flags: i32,
    matrix: Handle,
    bounds: *mut GpRectF,
) -> GpStatus {
    graphics_status(graphics, |g| {
        check_out(bounds)?;
        let font = fonts::layout_font(font, g)?;
        let run = DriverRun::new(text, length, &font, positions, flags, matrix)?;
        bounds.write_unaligned(run.bounds);
        Ok(())
    })
}

pub unsafe extern "win64" fn GdipDrawDriverString(
    graphics: Handle,
    text: *const u16,
    length: i32,
    font: Handle,
    brush: Handle,
    positions: *const GpPointF,
    flags: i32,
    matrix: Handle,
) -> GpStatus {
    graphics_status(graphics, |g| {
        let brush = snapshot_brush(brush)?;
        let font_handle = font;
        let font = fonts::layout_font(font_handle, g)?;
        let run = DriverRun::new(text, length, &font, positions, flags, matrix)?;
        if matches!(g.target, GraphicsTarget::Recording(_)) && !run.glyphs.is_empty() {
            // Windows emits explicit positions even for a realized-advance
            // call. Only the first anchor is readable in that guest ABI.
            let mut expanded = Vec::new();
            let anchors = if flags & REALIZED_ADVANCE == 0 {
                &run.anchors
            } else {
                expanded
                    .try_reserve_exact(run.positions.len())
                    .map_err(|_| STATUS_OUT_OF_MEMORY)?;
                for &[x, y] in &run.positions {
                    let (x, y) = matrix_transform_pt(&run.transform, x as f32, y as f32);
                    expanded.push(GpPointF { x, y });
                }
                &expanded
            };
            let content = recording::TextRecord::Driver {
                units: run.unicode.as_deref().unwrap_or(&run.glyphs),
                positions: anchors,
                // Raster drawing ignores unknown option bits, as in Wine's
                // tests/graphics.c. Keep only supported EMF+ flags after
                // expanding realized advances into explicit positions.
                flags: flags & (CMAP_LOOKUP | DRIVER_VERTICAL | LIMIT_SUBPIXEL),
                matrix: run.matrix,
            };
            return recording::draw_text(
                g,
                &brush,
                font_handle,
                font.em_size,
                run.ink(&font, MATRIX_IDENTITY)?
                    .recording_bounds(run.bounds)?,
                content,
            );
        }
        run.draw(g, &font, flags, &brush)
    })
}

// Path creation uses the actual font for each shaped run, including fallback
// faces. Build all contours locally, then append to the destination in one step.
#[repr(C)]
struct PathElement {
    kind: i32,
    points: *const Point,
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPathApply(path: Ref, info: Handle, visit: unsafe extern "C" fn(Handle, Ref));
}

struct Outline<'a> {
    path: &'a mut geometry::PathData,
    transform: Matrix,
    start: Option<usize>,
    error: Option<GpStatus>,
}

impl Outline<'_> {
    fn finish(&mut self) {
        if let Some(start) = self.start.take() {
            let vertices = &mut self.path.entries;
            if vertices.len() == start + 1 {
                vertices.pop();
            } else if let Some(vertex) = vertices.last_mut() {
                vertex.kind |= 0x80; // PathPointTypeCloseSubpath
            }
        }
    }

    fn push(&mut self, point: GpPointF, kind: u8) -> ResultOf<()> {
        if !point.x.is_finite() || !point.y.is_finite() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        self.path.reserve(1)?;
        self.path.entries.push(geometry::Vertex { point, kind });
        Ok(())
    }

    unsafe fn element(&mut self, e: &PathElement) -> ResultOf<()> {
        // CoreGraphics supplies aligned host-side points synchronously.
        let m = self.transform;
        let point = |i| {
            let p = *e.points.add(i);
            let (x, y) = matrix_transform_pt(&m, p.x as f32, p.y as f32);
            GpPointF { x, y }
        };
        if e.kind == 0 {
            self.finish();
            self.start = Some(self.path.entries.len());
            return self.push(point(0), 0);
        }
        if e.kind == 4 {
            self.finish();
            return Ok(());
        }
        if self.start.is_none() {
            return Err(STATUS_GENERIC_ERROR);
        }
        match e.kind {
            1 => self.push(point(0), 1),
            2 => {
                // GDI+ uses cubic Beziers. Elevate a TrueType quadratic
                // exactly, retaining its endpoints and both tangents.
                let from = self.path.entries.last().ok_or(STATUS_GENERIC_ERROR)?.point;
                let control = point(0);
                let end = point(1);
                let cubic = |p: GpPointF| GpPointF {
                    x: p.x + (control.x - p.x) * (2.0 / 3.0),
                    y: p.y + (control.y - p.y) * (2.0 / 3.0),
                };
                self.push(cubic(from), 3)?;
                self.push(cubic(end), 3)?;
                self.push(end, 3)
            }
            3 => {
                self.push(point(0), 3)?;
                self.push(point(1), 3)?;
                self.push(point(2), 3)
            }
            _ => Err(STATUS_GENERIC_ERROR),
        }
    }
}

unsafe extern "C" fn path_element(info: Handle, element: Ref) {
    let element = element.cast::<PathElement>();
    let outline = &mut *info.cast::<Outline<'_>>();
    if outline.error.is_none() {
        outline.error = outline.element(&*element).err();
    }
}

unsafe fn glyph_outline(
    path: &mut geometry::PathData,
    font: Ref,
    glyph: u16,
    transform: Matrix,
    operation: &str,
) -> ResultOf<()> {
    if !transform.iter().all(|v| v.is_finite()) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let glyph_path = CTFontCreatePathForGlyph(font, glyph, null());
    if glyph_path.is_null() {
        let ink = CTFontGetBoundingRectsForGlyphs(font, 1, &glyph, null_mut(), 1);
        if ink.w > 0.0 && ink.h > 0.0 {
            log::warn!(
                "gdiplus.dll!{operation} cannot outline glyph {glyph} with {}x{} bitmap ink",
                ink.w,
                ink.h
            );
            return Err(STATUS_NOT_IMPLEMENTED);
        }
        return Ok(());
    }
    let glyph_path = Owned(glyph_path);

    let mut outline = Outline {
        path,
        transform,
        start: None,
        error: None,
    };
    CGPathApply(
        glyph_path.0,
        std::ptr::from_mut(&mut outline).cast(),
        path_element,
    );
    if let Some(error) = outline.error {
        return Err(error);
    }
    outline.finish();
    Ok(())
}

// In a plain EMF BeginPath bracket the transformed glyph contours are
// appended to the current path. Its DC has already resolved justification,
// alignment and escapement, including explicit per-glyph offsets.
pub(super) fn driver_outlines(
    g: &GpGraphicsObj,
    font: Handle,
    units: &[u16],
    positions: &[GpPointF],
    flags: i32,
    matrix: Matrix,
) -> ResultOf<geometry::PathData> {
    if units.len() > MAX_UNITS {
        return Err(STATUS_OUT_OF_MEMORY);
    }
    if positions.len() < units.len()
        || positions.len() > units.len() + 1
        || !matrix.iter().all(|v| v.is_finite())
        || positions
            .iter()
            .any(|p| !p.x.is_finite() || !p.y.is_finite())
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let font = fonts::layout_font(font, g)?;
    let glyphs = driver_glyphs(&font, units, flags)?;
    let mut path = geometry::PathData::new(1);
    for (&glyph, pos) in glyphs.as_deref().unwrap_or(units).iter().zip(positions) {
        let placement = baseline(pos.x, pos.y, flags & DRIVER_VERTICAL != 0);
        unsafe {
            glyph_outline(
                &mut path,
                font.ct,
                glyph,
                matrix_multiply(&placement, &matrix),
                "GdipPlayMetafileRecord (text path)",
            )?;
        }
    }
    Ok(path)
}

impl Line {
    unsafe fn outlines(&self, path: &mut geometry::PathData) -> ResultOf<()> {
        let Some(native) = &self.native else {
            return Ok(());
        };
        let runs = CTLineGetGlyphRuns(native.0);
        if runs.is_null() {
            return Err(STATUS_GENERIC_ERROR);
        }
        for i in 0..CFArrayGetCount(runs) {
            let run = CFArrayGetValueAtIndex(runs, i);
            let n = CTRunGetGlyphCount(run);
            if n <= 0 {
                continue;
            }
            let font = CFDictionaryGetValue(CTRunGetAttributes(run), kCTFontAttributeName);
            if font.is_null() {
                return Err(STATUS_GENERIC_ERROR);
            }
            let range = Range {
                location: 0,
                length: n,
            };
            let mut glyphs = filled_vec(n as usize)?;
            let mut positions = filled_vec(n as usize)?;
            CTRunGetGlyphs(run, range, glyphs.as_mut_ptr());
            CTRunGetPositions(run, range, positions.as_mut_ptr());
            for (glyph, pos) in glyphs.into_iter().zip(positions) {
                let placement = [1.0, 0.0, 0.0, 1.0, pos.x as f32, pos.y as f32];
                glyph_outline(
                    path,
                    font,
                    glyph,
                    matrix_multiply(&placement, &self.transform),
                    "GdipAddPathString/I",
                )?;
            }
        }
        Ok(())
    }
}

unsafe fn add_path_string<R: Copy + Into<GpRectF>>(
    path: Handle,
    string: *const u16,
    length: i32,
    family: Handle,
    style: i32,
    em_size: f32,
    rect: *const R,
    format: Handle,
) -> GpStatus {
    status(|| {
        let mut count = 0;
        succeeded(GdipGetPointCount(path, &mut count))?;
        let rect = read_rect(rect)?;
        let format = optional_format(format)?;
        let font = fonts::layout_family(family, style, em_size)?;
        let units = read_units(string, length)?;
        if rect.width < 0.0 {
            return Ok(());
        }
        let layout = Layout::build(units, &font, &format, rect, true)?;
        let mut contours = geometry::PathData::new(0);
        for line in &layout.lines {
            line.outlines(&mut contours)?;
        }
        for r in layout.decorations(&font) {
            succeeded(contours.add_rect(r))?;
        }
        succeeded(geometry::append_outlines(path, contours))
    })
}

pub(super) unsafe extern "win64" fn gdip_add_path_string(
    path: Handle,
    string: *const u16,
    length: i32,
    family: Handle,
    style: i32,
    em_size: f32,
    rect: *const GpRectF,
    format: Handle,
) -> GpStatus {
    add_path_string(path, string, length, family, style, em_size, rect, format)
}
crate::win64_bridge!(fn gdip_add_path_string(Handle,*const u16,i32,Handle,i32,f32,*const GpRectF,Handle)->GpStatus);

pub(super) unsafe extern "win64" fn gdip_add_path_string_i(
    path: Handle,
    string: *const u16,
    length: i32,
    family: Handle,
    style: i32,
    em_size: f32,
    rect: *const GpRect,
    format: Handle,
) -> GpStatus {
    add_path_string(path, string, length, family, style, em_size, rect, format)
}
crate::win64_bridge!(fn gdip_add_path_string_i(Handle,*const u16,i32,Handle,i32,f32,*const GpRect,Handle)->GpStatus);

#[cfg(test)]
mod tests {
    use super::*;

    fn start() -> usize {
        let mut token = 0;
        let input = [1u32, 0, 0, 0, 0, 0];
        assert_eq!(
            unsafe { GdiplusStartup(&mut token, input.as_ptr().cast(), null_mut()) },
            STATUS_OK
        );
        token
    }

    #[test]
    fn generic_handles_survive_delete_while_normal_clones_are_independent() {
        unsafe {
            let token = start();
            let (mut a, mut b, mut clone) = (null_mut(), null_mut(), null_mut());
            assert_eq!(GdipStringFormatGetGenericTypographic(&mut a), STATUS_OK);
            assert_eq!(GdipStringFormatGetGenericTypographic(&mut b), STATUS_OK);
            assert_eq!(a, b);
            assert_eq!(GdipDeleteStringFormat(a), STATUS_OK);
            let mut value = -1;
            assert_eq!(GdipGetStringFormatFlags(b, &mut value), STATUS_OK);
            let flags = NO_CLIP | LINE_LIMIT | NO_FIT_BLACK_BOX;
            assert_eq!(value, flags);
            assert_eq!(GdipGetStringFormatTrimming(b, &mut value), STATUS_OK);
            assert_eq!(value, 0);
            assert_eq!(GdipSetStringFormatFlags(b, NO_WRAP), STATUS_OK);
            assert_eq!(GdipDeleteStringFormat(b), STATUS_OK);
            assert_eq!(GdipStringFormatGetGenericTypographic(&mut b), STATUS_OK);
            assert_eq!(GdipGetStringFormatFlags(b, &mut value), STATUS_OK);
            assert_eq!(value, NO_WRAP);
            assert_eq!(
                GdipSetStringFormatMeasurableCharacterRanges(b, 1, &[1, 2]),
                STATUS_OK
            );
            let mut independent = null_mut();
            assert_eq!(
                create_format(flags, 0x0401, true, &mut independent),
                STATUS_OK
            );
            assert_ne!(independent, b);
            let fresh = lookup(independent).unwrap();
            assert_eq!(
                (fresh.language, fresh.flags, fresh.typographic),
                (0x0401, flags, true)
            );
            assert!(fresh.ranges.is_empty());
            assert_eq!(GdipDeleteStringFormat(independent), STATUS_OK);
            assert_eq!(
                GdipSetStringFormatMeasurableCharacterRanges(b, 0, &[0, 0]),
                STATUS_OK
            );
            assert_eq!(GdipSetStringFormatFlags(b, flags), STATUS_OK);
            assert_eq!(GdipStringFormatGetGenericDefault(&mut a), STATUS_OK);
            assert_ne!(a, b);
            assert_eq!(GdipGetStringFormatTrimming(a, &mut value), STATUS_OK);
            assert_eq!(value, 1);
            assert_eq!(GdipCloneStringFormat(a, &mut clone), STATUS_OK);
            assert_ne!(clone, a);
            assert_eq!(
                GdipSetStringFormatFlags(clone, 0xdeadbeefu32 as i32),
                STATUS_OK
            );
            assert_eq!(GdipGetStringFormatFlags(clone, &mut value), STATUS_OK);
            assert_eq!(value as u32, 0xdeadbeef);
            assert_eq!(GdipGetStringFormatFlags(a, &mut value), STATUS_OK);
            assert_eq!(value, 0);
            assert_eq!(GdipSetStringFormatHotkeyPrefix(clone, 1), STATUS_OK);
            assert_eq!(
                GdipSetStringFormatHotkeyPrefix(clone, 3),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipGetStringFormatHotkeyPrefix(clone, &mut value),
                STATUS_OK
            );
            assert_eq!(value, 1);
            assert_eq!(
                GdipGetStringFormatDigitSubstitution(clone, null_mut(), null_mut()),
                STATUS_OK
            );
            let mut raw = [0x55u8; 4];
            let lang = raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(
                GdipSetStringFormatDigitSubstitution(clone, 0x0401, 2),
                STATUS_OK
            );
            assert_eq!(
                GdipGetStringFormatDigitSubstitution(clone, lang, &mut value),
                STATUS_OK
            );
            assert_eq!((raw, value), ([0x55, 1, 4, 0x55], 2));
            assert_eq!(GdipDeleteStringFormat(clone), STATUS_OK);
            assert_eq!(GdipDeleteStringFormat(clone), STATUS_INVALID_PARAMETER);
            assert_eq!(
                GdipCloneStringFormat(clone, &mut b),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipGetStringFormatFlags(a, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipDeleteStringFormat(null_mut()), STATUS_INVALID_PARAMETER);
            GdiplusShutdown(token);
        }
    }

    #[test]
    fn format_arrays_are_unaligned_owned_and_bounded() {
        unsafe {
            let token = start();
            let mut slots = [0xcdu8; 10];
            let out = slots.as_mut_ptr().add(1).cast::<Handle>();
            assert_eq!(GdipCreateStringFormat(0, 0x0419, out), STATUS_OK);
            let h = out.read_unaligned();
            assert_eq!((slots[0], slots[9]), (0xcd, 0xcd));
            let mut raw = [0x77u8; 18];
            let p = raw.as_mut_ptr().add(1);
            let ranges = p.cast::<[i32; 2]>();
            let tabs = p.cast::<f32>();
            let many = [[0, 1]; 33];
            assert_eq!(
                GdipSetStringFormatMeasurableCharacterRanges(h, 32, many.as_ptr()),
                STATUS_OK
            );
            assert_eq!(
                GdipSetStringFormatMeasurableCharacterRanges(h, 33, many.as_ptr()),
                VALUE_OVERFLOW
            );
            assert_eq!(
                GdipSetStringFormatMeasurableCharacterRanges(h, 0, null()),
                STATUS_INVALID_PARAMETER
            );
            let mut count = 0;
            assert_eq!(
                GdipGetStringFormatMeasurableCharacterRangeCount(h, &mut count),
                STATUS_OK
            );
            assert_eq!(count, 32);
            ranges.write_unaligned([2, 3]);
            ranges.add(1).write_unaligned([7, 4]);
            assert_eq!(
                GdipSetStringFormatMeasurableCharacterRanges(h, 2, ranges),
                STATUS_OK
            );
            tabs.write_unaligned(22.0);
            tabs.add(1).write_unaligned(35.5);
            assert_eq!(
                gdip_set_string_format_tab_stops(h, -1.0, 1, tabs),
                STATUS_NOT_IMPLEMENTED
            );
            assert_eq!(
                gdip_set_string_format_tab_stops(h, 1.0, 0, null()),
                STATUS_INVALID_PARAMETER
            );
            #[cfg(target_arch = "aarch64")]
            let set = gdip_set_string_format_tab_stops::bridge(
                h as u64,
                0xdead,
                0xfeed_face_0000_0002,
                tabs as u64,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                99.0,
                f64::from_bits(12.5f32.to_bits() as u64),
                0.0,
                0.0,
            );
            #[cfg(not(target_arch = "aarch64"))]
            let set = gdip_set_string_format_tab_stops(h, 12.5, 2, tabs);
            assert_eq!(set, STATUS_OK);
            assert_eq!(
                gdip_set_string_format_tab_stops(h, 0.0, -1, tabs),
                STATUS_OK
            );
            let mut clone = null_mut();
            assert_eq!(GdipCloneStringFormat(h, &mut clone), STATUS_OK);
            assert_eq!(
                GdipSetStringFormatMeasurableCharacterRanges(h, 0, ranges),
                STATUS_OK
            );
            assert_eq!(gdip_set_string_format_tab_stops(h, 0.0, 1, tabs), STATUS_OK);
            assert_eq!(GdipDeleteStringFormat(h), STATUS_OK);
            let mut count = -1;
            assert_eq!(
                GdipGetStringFormatMeasurableCharacterRangeCount(clone, &mut count),
                STATUS_OK
            );
            assert_eq!(count, 2);
            assert_eq!(&*lookup(clone).unwrap().ranges, &[[2, 3], [7, 4]]);
            assert_eq!(
                GdipGetStringFormatTabStopCount(clone, &mut count),
                STATUS_OK
            );
            assert_eq!(count, 2);
            let first = tabs.add(2);
            p.write_bytes(0x77, 16);
            assert_eq!(
                GdipGetStringFormatTabStops(clone, 3, first, tabs),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(raw, [0x77; 18]);
            assert_eq!(
                GdipGetStringFormatTabStops(clone, 0, first, tabs),
                STATUS_OK
            );
            assert_eq!(first.read_unaligned(), 12.5);
            assert_eq!(tabs.read_unaligned().to_bits(), 0x77777777);
            assert_eq!(
                GdipGetStringFormatTabStops(clone, 2, first, tabs),
                STATUS_OK
            );
            assert_eq!(tabs.read_unaligned(), 22.0);
            assert_eq!(tabs.add(1).read_unaligned(), 35.5);
            assert_eq!((raw[0], raw[17]), (0x77, 0x77));
            assert_eq!(GdipDeleteStringFormat(clone), STATUS_OK);
            GdiplusShutdown(token);
        }
    }

    struct Fixture {
        token: usize,
        family: Handle,
        font: Handle,
        bitmap: Handle,
        g: Handle,
        brush: Handle,
        format: Handle,
    }

    impl Fixture {
        unsafe fn new() -> Self {
            let token = start();
            let (mut family, mut font, mut bitmap, mut g, mut brush, mut format) = (
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            );
            assert_eq!(
                fonts::GdipGetGenericFontFamilySansSerif(&mut family),
                STATUS_OK
            );
            assert_eq!(
                fonts::gdip_create_font(family, 24.0, 0, UNIT_PIXEL, &mut font),
                STATUS_OK
            );
            assert_eq!(
                GdipCreateBitmapFromScan0(
                    192,
                    96,
                    0,
                    PIXEL_FORMAT_32BPP_ARGB,
                    null_mut(),
                    &mut bitmap
                ),
                STATUS_OK
            );
            assert_eq!(GdipGetImageGraphicsContext(bitmap, &mut g), STATUS_OK);
            assert_eq!(GdipCreateSolidFill(0xff0077cc, &mut brush), STATUS_OK);
            assert_eq!(GdipCreateStringFormat(0, 0, &mut format), STATUS_OK);
            Self {
                token,
                family,
                font,
                bitmap,
                g,
                brush,
                format,
            }
        }

        unsafe fn measure(&self, s: &str, rect: GpRectF) -> (GpRectF, i32, i32) {
            let units: Vec<_> = s.encode_utf16().chain([0]).collect();
            let (mut b, mut fit, mut lines) = (GpRectF::default(), -1, -1);
            assert_eq!(
                GdipMeasureString(
                    self.g,
                    units.as_ptr(),
                    -1,
                    self.font,
                    &rect,
                    self.format,
                    &mut b,
                    &mut fit,
                    &mut lines
                ),
                STATUS_OK
            );
            (b, fit, lines)
        }

        unsafe fn pixels(&self) -> Vec<(i32, i32, u32)> {
            let mut ink = Vec::new();
            for y in 0..96 {
                for x in 0..192 {
                    let mut pixel = 0;
                    assert_eq!(GdipBitmapGetPixel(self.bitmap, x, y, &mut pixel), STATUS_OK);
                    if pixel != 0 {
                        ink.push((x, y, pixel));
                    }
                }
            }
            ink
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            unsafe {
                GdipDeleteStringFormat(self.format);
                GdipDeleteBrush(self.brush);
                GdipDeleteGraphics(self.g);
                GdipDisposeImage(self.bitmap);
                fonts::GdipDeleteFont(self.font);
                fonts::GdipDeleteFontFamily(self.family);
                GdiplusShutdown(self.token);
            }
        }
    }

    #[test]
    fn measured_string_uses_real_advances_utf16_line_breaks_and_alignment() {
        unsafe {
            let f = Fixture::new();
            let origin = GpRectF {
                x: 5.0,
                y: 8.0,
                ..GpRectF::default()
            };
            let (wide, _, _) = f.measure("WW", origin);
            let (narrow, _, _) = f.measure("ii", origin);
            assert!(wide.width > narrow.width && wide.height > 0.0);
            let (two, fit, lines) = f.measure("WW\r\nii", origin);
            assert_eq!((fit, lines), (6, 2));
            let spacing = fonts::layout_family(f.family, 0, 24.).unwrap().line_height;
            assert_eq!(wide.height, spacing + 24. / 8.);
            assert_eq!(
                (two.x, two.y, two.width, two.height),
                (5., 8., wide.width, wide.height + spacing)
            );
            let mut raw = [0xa5u8; 18];
            let b = raw.as_mut_ptr().add(1).cast::<GpRectF>();
            let mut utf16 = [0u8; 8];
            let s = utf16.as_mut_ptr().add(1).cast::<u16>();
            s.write_unaligned(b'W' as u16);
            s.add(1).write_unaligned(b'W' as u16);
            assert_eq!(
                GdipMeasureString(
                    f.g,
                    s,
                    -1,
                    f.font,
                    &origin,
                    null_mut(),
                    b,
                    null_mut(),
                    null_mut()
                ),
                STATUS_OK
            );
            assert_eq!(b.read_unaligned(), wide);
            assert_eq!(
                GdipMeasureString(
                    f.g,
                    s,
                    -2,
                    f.font,
                    &origin,
                    null_mut(),
                    b,
                    null_mut(),
                    null_mut()
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipMeasureString(
                    f.g,
                    s,
                    2,
                    f.font,
                    &origin,
                    f.brush,
                    b,
                    null_mut(),
                    null_mut()
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(b.read_unaligned(), wide);
            assert_eq!((raw[0], raw[17]), (0xa5, 0xa5));
            let color_rect = GpRectF {
                x: 5.0,
                y: 8.0,
                width: 180.0,
                height: 80.0,
            };
            assert_eq!(GdipSetStringFormatAlign(f.format, 1), STATUS_OK);
            assert_eq!(GdipSetStringFormatLineAlign(f.format, 2), STATUS_OK);
            let (placed, _, _) = f.measure("WW", color_rect);
            assert!((placed.x - (5.0 + (180.0 - wide.width) * 0.5)).abs() < 0.01);
            assert!((placed.y - (88.0 - wide.height)).abs() < 0.01);
            assert_eq!(GdipSetStringFormatFlags(f.format, VERTICAL), STATUS_OK);
            let (vertical, _, _) = f.measure("WW", color_rect);
            assert_eq!((vertical.width, vertical.height), (wide.height, wide.width));
        }
    }

    #[test]
    fn wrapping_tab_stops_trailing_space_and_hotkey_layout() {
        unsafe {
            let f = Fixture::new();
            let origin = GpRectF::default();
            let width = f.measure("M M", origin).0.width;
            let limited = GpRectF { width, ..origin };
            let (_, fit, lines) = f.measure("M MM", limited);
            assert_eq!((fit, lines), (4, 2));
            assert_eq!(GdipSetStringFormatFlags(f.format, NO_WRAP), STATUS_OK);
            let (_, fit, lines) = f.measure("M MM", limited);
            assert_eq!((fit, lines), (3, 1));
            let with_tabs = [70.0f32];
            assert_eq!(
                gdip_set_string_format_tab_stops(f.format, 0.0, 1, with_tabs.as_ptr()),
                STATUS_OK
            );
            assert!(f.measure("M\tM", origin).0.width > width);
            let no_space = f.measure("M", origin).0.width;
            assert_eq!(f.measure("M  ", origin).0.width, no_space);
            assert_eq!(
                GdipSetStringFormatFlags(f.format, TRAILING_SPACES),
                STATUS_OK
            );
            assert!(f.measure("M  ", origin).0.width > no_space);
            let literal = f.measure("M&M", origin).0.width;
            assert_eq!(GdipSetStringFormatHotkeyPrefix(f.format, 1), STATUS_OK);
            assert_eq!(f.measure("&M&&M", origin).0.width, literal);
            let (b, fit, lines) = f.measure(
                "M",
                GpRectF {
                    height: 3.0,
                    ..origin
                },
            );
            assert_eq!((b.height, fit, lines), (3.0, 1, 1));
            assert_eq!(GdipSetStringFormatFlags(f.format, LINE_LIMIT), STATUS_OK);
            assert_eq!(
                f.measure(
                    "M",
                    GpRectF {
                        height: 3.0,
                        ..origin
                    }
                ),
                (origin, 0, 0)
            );
        }
    }

    #[test]
    fn hotkeys_and_partial_ranges_follow_the_whole_final_composed_character() {
        unsafe {
            let f = Fixture::new();
            let font = fonts::layout_family(f.family, 0, 24.).unwrap();
            let format = Format {
                hotkey: 1,
                ..Format::regular()
            };
            for (input, first, last) in [("e\u{301}e\u{301}&e\u{301}", 4, 6), ("🐻🐻&🐻", 4, 6)]
            {
                let layout = Layout::build(
                    input.encode_utf16().collect(),
                    &font,
                    &format,
                    GpRectF::default(),
                    false,
                )
                .unwrap();
                let line = &layout.lines[0];
                let mut values = Vec::new();
                for i in first..last {
                    line.intervals(&layout.text, i, i + 1, |offset, width| {
                        values.push((offset, width))
                    });
                }
                assert_eq!(values.len(), 2);
                assert_eq!(values[0], values[1]);
                let (offset, width) = values[0];
                assert!(offset > width && width > 0.);
                assert!((offset + width - line.advance).abs() < 0.01);
                let underline = layout.decorations(&font);
                assert_eq!(underline.len(), 1);
                assert!((underline[0].x - line.cell.x - offset).abs() < 0.01);
                assert!((underline[0].width - width).abs() < 0.01);
            }
            let repeated = "&e\u{301}".repeat(128);
            let layout = Layout::build(
                repeated.encode_utf16().collect(),
                &font,
                &format,
                GpRectF::default(),
                false,
            )
            .unwrap();
            let underline = layout.decorations(&font);
            assert_eq!(underline.len(), 1);
            assert_eq!(underline[0].width, layout.lines[0].advance);
            let mixed = "&אa".repeat(64);
            let layout = Layout::build(
                mixed.encode_utf16().collect(),
                &font,
                &format,
                GpRectF::default(),
                false,
            )
            .unwrap();
            let underline = layout.decorations(&font);
            assert_eq!(underline.len(), 64);
            assert!(underline.windows(2).all(|r| r[0].x + r[0].width < r[1].x));
        }
    }

    #[test]
    fn ellipsis_keeps_the_visible_suffix_when_no_prefix_cluster_fits() {
        unsafe {
            let f = Fixture::new();
            let origin = GpRectF::default();
            let text = "W:\\a\\b\\c.txt";
            let full_width = f.measure(text, origin).0.width;
            let dots = f.measure("…", origin).0.width;
            let suffix = f.measure("…\\c.txt", origin).0.width;
            assert_eq!(GdipSetStringFormatFlags(f.format, NO_WRAP), STATUS_OK);
            assert_eq!(GdipSetStringFormatTrimming(f.format, 3), STATUS_OK);
            let (b, n, rows) = f.measure(
                text,
                GpRectF {
                    width: dots + 1.,
                    ..origin
                },
            );
            assert_eq!((n, rows), (0, 1));
            assert!((b.width - dots).abs() < 0.01);
            assert_eq!(GdipSetStringFormatTrimming(f.format, 5), STATUS_OK);
            let (b, n, rows) = f.measure(
                text,
                GpRectF {
                    width: suffix + 1.,
                    ..origin
                },
            );
            assert_eq!((n, rows), (6, 1));
            assert!((b.width - suffix).abs() < 0.01);
            // A long basename remains identifiable even when the whole
            // component does not fit. Keep the final composed graphemes.
            for (input, visible) in [
                ("W:\\longdocument.pdf", ".pdf"),
                ("longdocument.pdf", ".pdf"),
                ("longdocument.pdf           ", ".pdf"),
                ("prefixe\u{301}x", "e\u{301}x"),
                ("prefix🐻!", "🐻!"),
            ] {
                let expected = f.measure(&format!("…{visible}"), origin).0.width;
                let (b, n, lines) = f.measure(
                    input,
                    GpRectF {
                        width: expected + 0.01,
                        ..origin
                    },
                );
                assert_eq!(
                    (n, lines),
                    (visible.encode_utf16().count() as i32, 1),
                    "{input}"
                );
                assert!((b.width - expected).abs() < 0.01, "{input}");
            }
            // A change from prefix-only to suffix-preserving trimming must
            // not make a previously fitting line disappear.
            for n in 1..=12 {
                let width = dots + (full_width - dots) * n as f32 / 12.;
                let (b, _, rows) = f.measure(text, GpRectF { width, ..origin });
                assert_eq!(rows, 1);
                assert!(b.width <= width + 0.01);
            }
        }
    }

    #[test]
    fn horizontal_and_vertical_measurements_reserve_block_space_outside_character_ranges() {
        unsafe {
            let f = Fixture::new();
            let rect = GpRectF {
                x: 5.,
                y: 5.,
                width: 180.,
                height: 80.,
            };
            let (margin, padding) = (24. / 6., 24. / 8.);
            let mut region = null_mut();
            assert_eq!(GdipCreateRegion(&mut region), STATUS_OK);
            assert_eq!(
                GdipSetStringFormatMeasurableCharacterRanges(f.format, 1, &[0, 3]),
                STATUS_OK
            );
            let units: Vec<_> = "A01".encode_utf16().collect();
            let close = |a: f32, b: f32| assert!((a - b).abs() < 0.001, "{a} vs {b}");
            for vertical in [false, true] {
                let flags = if vertical { VERTICAL } else { 0 };
                assert_eq!(GdipSetStringFormatFlags(f.format, flags), STATUS_OK);
                let (measured, fit, lines) = f.measure("A01", rect);
                assert_eq!((fit, lines), (3, 1));
                let mut cell = GpRectF::default();
                assert_eq!(
                    GdipMeasureCharacterRanges(
                        f.g,
                        units.as_ptr(),
                        3,
                        f.font,
                        &rect,
                        f.format,
                        1,
                        &region
                    ),
                    STATUS_OK
                );
                assert_eq!(GdipGetRegionBounds(region, f.g, &mut cell), STATUS_OK);
                let mut clipped = rect;
                if vertical {
                    close(cell.x, rect.x + padding);
                    close(cell.y, rect.y + margin);
                    close(cell.width + padding, measured.width);
                    close(cell.height + 2. * margin, measured.height);
                    clipped.width = measured.width * 0.5;
                } else {
                    close(cell.x, rect.x + margin);
                    close(cell.y, rect.y);
                    close(cell.width + 2. * margin, measured.width);
                    close(cell.height + padding, measured.height);
                    clipped.height = measured.height * 0.5;
                }
                let (half, fit, lines) = f.measure("A01", clipped);
                assert_eq!((fit, lines), (3, 1));
                if vertical {
                    close(half.width, clipped.width);
                } else {
                    close(half.height, clipped.height);
                }
                assert_eq!(
                    GdipSetStringFormatFlags(f.format, flags | NO_CLIP),
                    STATUS_OK
                );
                assert_eq!(f.measure("A01", clipped).0, measured);
            }
            assert_eq!(GdipDeleteRegion(region), STATUS_OK);
        }
    }

    #[test]
    fn range_results_use_supplied_region_handles_and_clip_independently() {
        unsafe {
            let f = Fixture::new();
            let s: Vec<_> = "AB\r\nCD".encode_utf16().collect();
            let ranges = [[0, 1], [4, 2], [10, 1]];
            assert_eq!(
                GdipSetStringFormatMeasurableCharacterRanges(f.format, 3, ranges.as_ptr()),
                STATUS_OK
            );
            let mut regions = [null_mut(); 3];
            let mut raw = [0x55u8; 26];
            let dest = raw.as_mut_ptr().add(1).cast::<Handle>();
            for (i, region) in regions.iter_mut().enumerate() {
                assert_eq!(GdipCreateRegion(region), STATUS_OK);
                dest.add(i).write_unaligned(*region);
            }
            let rect = GpRectF {
                x: 5.0,
                y: 4.0,
                width: 160.0,
                height: 80.0,
            };
            let measure = |r: &GpRectF, count| {
                GdipMeasureCharacterRanges(f.g, s.as_ptr(), 6, f.font, r, f.format, count, dest)
            };
            assert_eq!(measure(&rect, 2), STATUS_INVALID_PARAMETER);
            assert_eq!(measure(&rect, 4), STATUS_OK);
            let bounds = |i: usize| {
                let mut value = GpRectF::default();
                assert_eq!(GdipGetRegionBounds(regions[i], f.g, &mut value), STATUS_OK);
                value
            };
            let a = bounds(0);
            let b = bounds(1);
            assert!(a.x > rect.x && a.width > 0.0 && a.height > 0.0);
            assert!(b.y > a.y && b.width > a.width);
            assert_eq!(bounds(2), GpRectF::default());
            assert_eq!(
                measure(
                    &GpRectF {
                        width: -1.0,
                        ..rect
                    },
                    3
                ),
                STATUS_OK
            );
            assert_eq!(bounds(0), a);
            assert_eq!(measure(&GpRectF::default(), 3), STATUS_OK);
            assert_eq!(bounds(0), GpRectF::default());
            assert_eq!(GdipSetStringFormatFlags(f.format, NO_CLIP), STATUS_OK);
            assert_eq!(measure(&GpRectF::default(), 3), STATUS_OK);
            assert!(bounds(0).width > 0.0);
            for h in regions {
                assert_eq!(GdipDeleteRegion(h), STATUS_OK);
            }
            assert_eq!((raw[0], raw[25]), (0x55, 0x55));
        }
    }

    #[test]
    fn drawn_text_uses_brush_alpha_and_clip_in_device_pixels() {
        unsafe {
            let f = Fixture::new();
            let s: Vec<_> = "GDI+".encode_utf16().collect();
            let rect = GpRectF {
                x: 12.0,
                y: 10.0,
                width: 160.0,
                height: 15.0,
            };
            assert_eq!(
                GdipDrawString(f.g, s.as_ptr(), 4, f.font, &rect, f.format, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipDrawString(f.g, s.as_ptr(), 4, f.font, &rect, f.format, f.brush),
                STATUS_OK
            );
            let clipped = f.pixels();
            assert!(!clipped.is_empty());
            assert!(clipped
                .iter()
                .all(|&(x, y, c)| x >= 12 && (10..25).contains(&y) && c & 0xffffff == 0x77cc));
            assert_eq!(GdipGraphicsClear(f.g, 0), STATUS_OK);
            assert_eq!(GdipSetStringFormatFlags(f.format, NO_CLIP), STATUS_OK);
            assert_eq!(
                GdipDrawString(f.g, s.as_ptr(), 4, f.font, &rect, f.format, f.brush),
                STATUS_OK
            );
            let pixels = f.pixels();
            assert!(pixels.iter().any(|&(_, y, _)| y >= 25));
            // NoClip disables the layout rectangle, never a graphics clip.
            let sample = pixels[pixels.len() / 2];
            assert_eq!(GdipGraphicsClear(f.g, 0), STATUS_OK);
            assert_eq!(
                GdipSetClipRectI(f.g, sample.0, sample.1, 1, 1, 0),
                STATUS_OK
            );
            assert_eq!(
                GdipDrawString(f.g, s.as_ptr(), 4, f.font, &rect, f.format, f.brush),
                STATUS_OK
            );
            assert_eq!(f.pixels(), [sample]);
            assert_eq!(GdipResetClip(f.g), STATUS_OK);
        }
    }

    #[test]
    fn recording_includes_overhanging_ink_without_widening_measured_advances() {
        unsafe {
            let f = Fixture::new();
            let font = fonts::layout_family(f.family, 2, 36.).unwrap();
            let units = [b'j' as u16, b'f' as u16];
            let layout = Layout::build(
                units.to_vec(),
                &font,
                &Format::typographic(),
                GpRectF::default(),
                false,
            )
            .unwrap();
            let run = DriverRun::new(
                units.as_ptr(),
                2,
                &font,
                &GpPointF { x: 0., y: 0. },
                CMAP_LOOKUP | REALIZED_ADVANCE,
                null_mut(),
            )
            .unwrap();
            for (measured, ink) in [
                (layout.bounds, layout.ink(MATRIX_IDENTITY, &[]).unwrap()),
                (run.bounds, run.ink(&font, MATRIX_IDENTITY).unwrap()),
            ] {
                assert_eq!(measured.x, 0.);
                let glyphs = ink.rect().unwrap();
                let frame = ink.recording_bounds(measured).unwrap();
                assert!(frame.x <= glyphs.x && frame.x <= measured.x);
                assert!(frame.x + frame.width + 0.001 >= glyphs.x + glyphs.width);
                assert!(frame.x + frame.width + 0.001 >= measured.width);
                assert!(frame.width > measured.width);
            }
        }
    }

    #[test]
    fn emf_driver_paths_resolve_cmap_then_apply_the_dc_matrix_to_explicit_anchors() {
        unsafe {
            let f = Fixture::new();
            assert_eq!(
                graphics_status(f.g, |g| {
                    let chars = [b'B' as u16, b'g' as u16];
                    let font = fonts::layout_font(f.font, g)?;
                    let ids = driver_glyphs(&font, &chars, CMAP_LOOKUP)?.unwrap();
                    let points = [
                        GpPointF { x: 4., y: 40. },
                        GpPointF { x: 104., y: 64. },
                        GpPointF { x: 125., y: 64. },
                    ];
                    let regular = driver_outlines(
                        g,
                        f.font,
                        &chars,
                        &points,
                        CMAP_LOOKUP | REALIZED_ADVANCE,
                        MATRIX_IDENTITY,
                    )?;
                    assert_eq!(regular.fill, 1);
                    assert!(regular.entries.iter().any(|p| p.point.x < 50.));
                    assert!(regular.entries.iter().any(|p| p.point.x > 100.));
                    assert!(regular.entries.iter().any(|p| p.kind & 7 == 3));
                    assert_ne!(regular.entries.last().unwrap().kind & 0x80, 0);
                    let matrix = [0., 1., -1., 0., 200., -12.];
                    let rotated = driver_outlines(g, f.font, &ids, &points[..2], 0, matrix)?;
                    assert_eq!(regular.entries.len(), rotated.entries.len());
                    for (a, b) in regular.entries.iter().zip(rotated.entries) {
                        assert_eq!(a.kind, b.kind);
                        let (x, y) = matrix_transform_pt(&matrix, a.point.x, a.point.y);
                        assert!((x - b.point.x).abs() < 0.001 && (y - b.point.y).abs() < 0.001);
                    }
                    assert!(matches!(
                        driver_outlines(g, f.font, &ids, &points[..1], 0, matrix),
                        Err(STATUS_INVALID_PARAMETER)
                    ));
                    let mut invalid = points;
                    invalid[1].y = f32::NAN;
                    assert!(matches!(
                        driver_outlines(g, f.font, &ids, &invalid, 0, matrix),
                        Err(STATUS_INVALID_PARAMETER)
                    ));
                    assert!(matches!(
                        driver_outlines(g, f.font, &ids, &points, 0, [f32::INFINITY; 6]),
                        Err(STATUS_INVALID_PARAMETER)
                    ));
                    Ok(())
                }),
                STATUS_OK
            );
        }
    }

    #[test]
    fn measured_rtl_trailing_spaces_extend_the_visual_left_without_moving_ink() {
        unsafe {
            let f = Fixture::new();
            let font = fonts::layout_family(f.family, 4, 24.).unwrap();
            let rect = GpRectF {
                x: 8.,
                y: 16.,
                width: 200.,
                height: 200.,
            };
            for flags in [RTL | TRAILING_SPACES, RTL | TRAILING_SPACES | VERTICAL] {
                let format = Format {
                    flags,
                    ..Format::regular()
                };
                let layout = |s: &str| {
                    Layout::build(s.encode_utf16().collect(), &font, &format, rect, false).unwrap()
                };
                for input in ["אבג", "ABC"] {
                    let unpadded = layout(input);
                    let padded = layout(&format!("{input}   "));
                    let line = &padded.lines[0];
                    let extra = line.advance - unpadded.lines[0].advance;
                    assert!(extra > 0.);
                    let axis = usize::from(flags & VERTICAL != 0);
                    assert!(
                        (line.transform[4 + axis] - unpadded.lines[0].transform[4 + axis]).abs()
                            < 0.001
                    );
                    let mut spans = vec![];
                    line.intervals(&padded.text, 3, 6, |x, w| spans.push((x, w)));
                    line.intervals(&padded.text, 0, 3, |x, w| spans.push((x, w)));
                    assert_eq!(spans.len(), 2);
                    assert!(spans[0].0.abs() < 0.001 && (spans[0].1 - extra).abs() < 0.001);
                    assert!(
                        (spans[1].0 - extra).abs() < 0.001
                            && (spans[1].1 + extra - line.advance).abs() < 0.001
                    );
                    let decorations = padded.decorations(&font);
                    assert_eq!(decorations.len(), 1);
                    let underline = decorations[0];
                    if axis == 0 {
                        assert!((underline.x - line.cell.x).abs() < 0.001);
                        assert_eq!(underline.width, line.advance);
                    } else {
                        assert!((underline.y - line.cell.y).abs() < 0.001);
                        assert_eq!(underline.height, line.advance);
                    }
                }
            }
        }
    }

    #[test]
    fn composed_marks_do_not_cross_hard_breaks_or_extend_zero_advance_lines() {
        unsafe {
            let f = Fixture::new();
            let font = fonts::layout_family(f.family, 0, 24.).unwrap();
            let format = Format {
                flags: NO_WRAP,
                trimming: 5,
                ..Format::regular()
            };
            let rect = GpRectF {
                x: 0.,
                y: 0.,
                width: 120.,
                height: font.line_height * 1.75,
            };
            for input in [
                "X\u{2028}\u{fe0f}\u{2028}Z",
                "X\n\u{094d}\nZ",
                "X\u{2029}\u{200d}\nZ",
            ] {
                let layout =
                    Layout::build(input.encode_utf16().collect(), &font, &format, rect, false)
                        .unwrap();
                assert_eq!(layout.text.cluster(1), 1..2);
                assert_eq!(layout.text.cluster(2), 2..3);
                assert_eq!(layout.lines.len(), 2);
            }
            let layout = Layout::build(vec![0x200d, 0], &font, &format, rect, false).unwrap();
            for line in &layout.lines {
                line.intervals(&layout.text, 1, 2, |x, w| {
                    assert!(x >= 0. && x + w <= line.advance)
                });
            }
        }
    }

    #[test]
    fn invisible_format_marks_do_not_select_or_underline_the_previous_glyph() {
        unsafe {
            let f = Fixture::new();
            let font = fonts::layout_family(f.family, 0, 24.).unwrap();
            let format = Format {
                hotkey: 1,
                ..Format::regular()
            };
            for mark in ['\u{200b}', '\u{200e}', '\u{202c}', '\u{2060}', '\u{ad}'] {
                let input = format!("A&{mark}B&{mark}");
                let layout = Layout::build(
                    input.encode_utf16().collect(),
                    &font,
                    &format,
                    GpRectF::default(),
                    false,
                )
                .unwrap();
                assert!(layout.decorations(&font).is_empty(), "{input}");
                let line = &layout.lines[0];
                for index in [1, 3] {
                    line.intervals(&layout.text, index, index + 1, |_, _| {
                        panic!("Unexpected visible format control {mark:?}")
                    });
                }
                let mut selected = vec![];
                line.intervals(&layout.text, 2, 3, |x, width| selected.push((x, width)));
                assert_eq!(selected.len(), 1);
                assert!(selected[0].0 > 0. && selected[0].1 > 0.);
                assert!((selected[0].0 + selected[0].1 - line.advance).abs() < 0.001);
            }
        }
    }

    #[test]
    fn driver_strings_accept_glyph_indices_and_explicit_or_realized_positions() {
        unsafe {
            let f = Fixture::new();
            let mut raw = [0u8; 18];
            let points = raw.as_mut_ptr().add(1).cast::<GpPointF>();
            points.write_unaligned(GpPointF { x: 10.0, y: 30.0 });
            points
                .add(1)
                .write_unaligned(GpPointF { x: 102.0, y: 64.0 });
            let chars = [b'M' as u16, b'W' as u16];
            let measure = |n, flags| {
                let mut r = GpRectF::default();
                assert_eq!(
                    GdipMeasureDriverString(
                        f.g,
                        chars.as_ptr(),
                        n,
                        f.font,
                        points,
                        flags,
                        null_mut(),
                        &mut r
                    ),
                    STATUS_OK
                );
                r
            };
            assert_eq!(measure(0, CMAP_LOOKUP), GpRectF::default());
            let natural = measure(2, CMAP_LOOKUP | REALIZED_ADVANCE);
            assert_eq!(natural.x, 10.0);
            assert!(natural.y < 30.0 && natural.width > 0.0 && natural.height > 0.0);
            assert_eq!(
                graphics_status(f.g, |g| {
                    let flags = CMAP_LOOKUP | REALIZED_ADVANCE;
                    let space = break_glyph(g, f.font)?;
                    assert_ne!(space, 0);
                    assert_eq!(
                        realized_positions(g, f.font, &[space], REALIZED_ADVANCE)?,
                        realized_positions(g, f.font, &[0x20], flags)?
                    );
                    let points = realized_positions(g, f.font, &chars, flags)?;
                    assert_eq!(points.len(), 3);
                    assert_eq!(points[0], GpPointF::default());
                    assert!(0. < points[1].x && points[1].x < points[2].x);
                    assert!((points[2].x - natural.width).abs() < 0.001);
                    let vertical = realized_positions(g, f.font, &chars, flags | DRIVER_VERTICAL)?;
                    for (h, v) in points.iter().zip(vertical) {
                        assert_eq!((h.x, h.y), (v.y, v.x));
                    }
                    let font = fonts::layout_font(f.font, g)?;
                    let (ids, _) = driver_advances(&font, &chars, flags)?;
                    assert_eq!(
                        points,
                        realized_positions(g, f.font, &ids.unwrap(), REALIZED_ADVANCE)?
                    );
                    assert_eq!(
                        realized_positions(g, f.font, &[], flags)?,
                        [GpPointF::default()]
                    );
                    Ok(())
                }),
                STATUS_OK
            );
            let rotated = measure(2, CMAP_LOOKUP | REALIZED_ADVANCE | DRIVER_VERTICAL);
            assert_eq!(rotated.y, 30.0);
            assert!((rotated.height - natural.width).abs() < 0.001);
            let explicit = measure(2, CMAP_LOOKUP);
            assert!(explicit.width > natural.width && explicit.height > natural.height);
            assert_eq!(
                GdipDrawDriverString(
                    f.g,
                    chars.as_ptr(),
                    2,
                    f.font,
                    f.brush,
                    points,
                    CMAP_LOOKUP,
                    null_mut()
                ),
                STATUS_OK
            );
            let pixels = f.pixels();
            assert!(pixels.iter().any(|&(x, _, _)| x < 50));
            assert!(pixels.iter().any(|&(x, _, _)| x > 100));
            let face = fonts::layout_family(f.family, 0, 24.0).unwrap();
            let mut glyphs = [0u16; 2];
            assert!(CTFontGetGlyphsForCharacters(
                face.ct,
                chars.as_ptr(),
                glyphs.as_mut_ptr(),
                2
            ));
            assert_eq!(GdipGraphicsClear(f.g, 0), STATUS_OK);
            assert_eq!(
                GdipDrawDriverString(
                    f.g,
                    glyphs.as_ptr(),
                    2,
                    f.font,
                    f.brush,
                    points,
                    0,
                    null_mut()
                ),
                STATUS_OK
            );
            assert_eq!(f.pixels(), pixels);
            assert_eq!(
                GdipDrawDriverString(
                    f.g,
                    glyphs.as_ptr(),
                    2,
                    f.font,
                    f.brush,
                    null(),
                    0,
                    null_mut()
                ),
                STATUS_INVALID_PARAMETER
            );
        }
    }

    #[test]
    fn path_string_appends_closed_cubic_contours_and_preserves_prior_data_on_failure() {
        unsafe {
            let f = Fixture::new();
            let mut p = null_mut();
            assert_eq!(GdipCreatePath(0, &mut p), STATUS_OK);
            let origin = GpRect {
                x: 8,
                y: 12,
                width: 0,
                height: 0,
            };
            let s = [b'O' as u16, 0];
            #[cfg(target_arch = "aarch64")]
            let code = gdip_add_path_string_i::bridge(
                p as u64,
                s.as_ptr() as u64,
                u32::MAX as u64,
                f.family as u64,
                0,
                0xdead_beef_0000_0000 | 24f32.to_bits() as u64,
                &origin as *const _ as u64,
                f.format as u64,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                1.0,
                2.0,
                3.0,
                4.0,
            );
            #[cfg(not(target_arch = "aarch64"))]
            let code =
                gdip_add_path_string_i(p, s.as_ptr(), -1, f.family, 0, 24.0, &origin, f.format);
            assert_eq!(code, STATUS_OK);
            let mut n = 0;
            assert_eq!(GdipGetPointCount(p, &mut n), STATUS_OK);
            assert!(n > 6);
            let mut types = vec![0; n as usize];
            let mut points = vec![GpPointF::default(); n as usize];
            assert_eq!(GdipGetPathTypes(p, types.as_mut_ptr(), n), STATUS_OK);
            assert_eq!(GdipGetPathPoints(p, points.as_mut_ptr(), n), STATUS_OK);
            assert_eq!(types[0], 0);
            assert!(types.iter().filter(|&&v| v & 0x80 != 0).count() >= 2);
            let curved = types.iter().filter(|&&v| v & 7 == 3).count();
            assert!(curved > 0 && curved % 3 == 0);
            assert!(points.iter().all(|p| p.x.is_finite() && p.y.is_finite()));
            assert!(points.iter().any(|p| p.x > 16.0 && p.y > 16.0));
            let rect = GpRectF::from(origin);
            assert_eq!(
                gdip_add_path_string(p, s.as_ptr(), -1, f.family, 0, 0.0, &rect, f.format),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                gdip_add_path_string(
                    p,
                    s.as_ptr(),
                    -1,
                    f.family,
                    0,
                    24.0,
                    &GpRectF {
                        width: -2.0,
                        ..rect
                    },
                    f.format
                ),
                STATUS_OK
            );
            let mut after = -1;
            assert_eq!(GdipGetPointCount(p, &mut after), STATUS_OK);
            assert_eq!(after, n);
            assert_eq!(
                gdip_add_path_string(p, s.as_ptr(), -1, f.family, 0, 24.0, &rect, f.format),
                STATUS_OK
            );
            assert_eq!(GdipGetPointCount(p, &mut after), STATUS_OK);
            assert_eq!(after, 2 * n);
            assert_eq!(GdipDeletePath(p), STATUS_OK);
        }
    }

    #[test]
    fn bitmap_only_glyph_leaves_existing_path_and_partial_run_unchanged() {
        unsafe {
            let f = Fixture::new();
            let mut path = null_mut();
            assert_eq!(GdipCreatePath(0, &mut path), STATUS_OK);
            let append = |s: &str| {
                let units: Vec<u16> = s.encode_utf16().collect();
                gdip_add_path_string(
                    path,
                    units.as_ptr(),
                    units.len() as i32,
                    f.family,
                    0,
                    24.,
                    &GpRectF::default(),
                    f.format,
                )
            };
            assert_eq!(append("A"), STATUS_OK);
            let mut before = 0;
            assert_eq!(GdipGetPointCount(path, &mut before), STATUS_OK);
            assert!(before > 0);
            // Apple Color Emoji supplies a bitmap here. There is no outline
            // with which to represent the second run of this string.
            assert_eq!(append("A\u{1f43b}B"), STATUS_NOT_IMPLEMENTED);
            let mut after = 0;
            assert_eq!(GdipGetPointCount(path, &mut after), STATUS_OK);
            assert_eq!(before, after);
            assert_eq!(GdipDeletePath(path), STATUS_OK);
        }
    }

    #[test]
    fn negative_and_zero_layouts_have_distinct_draw_outline_and_range_semantics() {
        // Wine 12.0-rc2 dlls/gdiplus/tests/graphics.c, test_negative_layout_rect.
        unsafe {
            let f = Fixture::new();
            let text: Vec<u16> = "Test".encode_utf16().collect();
            let mut region = null_mut();
            assert_eq!(GdipCreateRegion(&mut region), STATUS_OK);
            let original = GpRectF {
                x: 120.,
                y: 80.,
                width: 5.,
                height: 5.,
            };
            assert_eq!(
                GdipSetStringFormatMeasurableCharacterRanges(f.format, 1, &[0, 4]),
                STATUS_OK
            );
            // Region outcome: -1 preserves, 0 empties, 1 measures ink cells.
            for (w, h, flags, drawn, outlined, outcome) in [
                (-2., 32., 0, false, false, -1),
                (-2., 32., NO_WRAP, false, false, -1),
                (100., -2., 0, false, true, 0),
                (100., -2., NO_CLIP, true, true, 1),
                (-2., -2., 0, false, false, -1),
                (-2., 32., NO_CLIP, true, false, -1),
                (-2., 0., 0, true, false, -1),
                (0., -2., 0, true, true, 0),
                (0., 0., 0, true, true, 0),
            ] {
                let rect = GpRectF {
                    x: 2.,
                    y: 2.,
                    width: w,
                    height: h,
                };
                assert_eq!(GdipSetStringFormatFlags(f.format, flags), STATUS_OK);
                assert_eq!(GdipGraphicsClear(f.g, 0), STATUS_OK);
                assert_eq!(
                    GdipDrawString(f.g, text.as_ptr(), 4, f.font, &rect, f.format, f.brush),
                    STATUS_OK
                );
                assert_eq!(!f.pixels().is_empty(), drawn, "draw {w}, {h}, {flags}");
                let mut path = null_mut();
                assert_eq!(GdipCreatePath(0, &mut path), STATUS_OK);
                assert_eq!(
                    gdip_add_path_string(path, text.as_ptr(), 4, f.family, 0, 24., &rect, f.format),
                    STATUS_OK
                );
                let mut count = -1;
                assert_eq!(GdipGetPointCount(path, &mut count), STATUS_OK);
                assert_eq!(count > 0, outlined, "outline {w}, {h}, {flags}");
                assert_eq!(GdipDeletePath(path), STATUS_OK);
                assert_eq!(GdipCombineRegionRect(region, &original, 0), STATUS_OK);
                assert_eq!(
                    GdipMeasureCharacterRanges(
                        f.g,
                        text.as_ptr(),
                        4,
                        f.font,
                        &rect,
                        f.format,
                        1,
                        &mut region,
                    ),
                    STATUS_OK
                );
                let mut bounds = GpRectF::default();
                assert_eq!(GdipGetRegionBounds(region, f.g, &mut bounds), STATUS_OK);
                match outcome {
                    -1 => assert_eq!(bounds, original),
                    0 => assert_eq!((bounds.width, bounds.height), (0., 0.)),
                    _ => assert!(bounds.x < original.x && bounds.width > 0. && bounds.height > 0.),
                }
            }
            assert_eq!(GdipDeleteRegion(region), STATUS_OK);
        }
    }

    #[test]
    fn mixed_direction_selections_resolve_both_sides_of_a_visual_run() {
        unsafe {
            let f = Fixture::new();
            let font = fonts::layout_family(f.family, 0, 24.).unwrap();
            let string = "abc שלום xyz";
            let layout = Layout::build(
                string.encode_utf16().collect(),
                &font,
                &Format::regular(),
                GpRectF::default(),
                false,
            )
            .unwrap();
            let line = &layout.lines[0];
            let selected = |a, b| {
                let mut pieces = Vec::new();
                line.intervals(&layout.text, a, b, |x, w| pieces.push((x, w)));
                pieces
            };
            let (first, middle, last) = (selected(0, 4), selected(4, 8), selected(8, 12));
            assert_eq!((first.len(), middle.len(), last.len()), (1, 1, 1));
            assert!(middle[0].1 > 0.);
            assert!((first[0].1 - middle[0].0).abs() < 0.001);
            assert!((middle[0].0 + middle[0].1 - last[0].0).abs() < 0.001);
            assert!((last[0].0 + last[0].1 - line.advance).abs() < 0.001);
            let split = selected(2, 5);
            assert_eq!(split.len(), 2);
            assert!(split[0].0 + split[0].1 < split[1].0);

            let range = [[0i32, 4], [4, 4]];
            assert_eq!(
                GdipSetStringFormatMeasurableCharacterRanges(f.format, 2, range.as_ptr()),
                STATUS_OK
            );
            let mut region = null_mut();
            assert_eq!(GdipCreateRegion(&mut region), STATUS_OK);
            let dest = [region, region];
            let rect = GpRectF {
                x: 0.,
                y: 0.,
                width: 280.,
                height: 70.,
            };
            let units: Vec<u16> = string.encode_utf16().collect();
            assert_eq!(
                GdipMeasureCharacterRanges(
                    f.g,
                    units.as_ptr(),
                    units.len() as i32,
                    f.font,
                    &rect,
                    f.format,
                    2,
                    dest.as_ptr()
                ),
                STATUS_OK
            );
            let mut bounds = GpRectF::default();
            assert_eq!(GdipGetRegionBounds(region, f.g, &mut bounds), STATUS_OK);
            assert!((bounds.width - last[0].0).abs() < 2.);
            assert_eq!(GdipDeleteRegion(region), STATUS_OK);
        }
    }

    #[test]
    fn no_fallback_preserves_each_missing_scalar_and_its_source_extent() {
        unsafe {
            let f = Fixture::new();
            let font = fonts::layout_family(f.family, 0, 24.).unwrap();
            // Repeated BMP noncharacters and a non-BMP scalar force the
            // selected font's missing glyph independently of installed fonts.
            let units: Vec<u16> = "\u{fdd0}\u{fdd0}\u{fdd0}\u{10ffff}"
                .encode_utf16()
                .collect();
            let format = Format {
                flags: NO_FONT_FALLBACK,
                ..Format::regular()
            };
            let layout = Layout::build(units, &font, &format, GpRectF::default(), false).unwrap();
            assert_eq!(layout.fitted, 5);
            let line = &layout.lines[0];
            let runs = CTLineGetGlyphRuns(line.native.as_ref().unwrap().0);
            let mut ids = Vec::new();
            for i in 0..CFArrayGetCount(runs) {
                let run = CFArrayGetValueAtIndex(runs, i);
                let n = CTRunGetGlyphCount(run);
                let mut glyphs = vec![u16::MAX; n as usize];
                CTRunGetGlyphs(
                    run,
                    Range {
                        location: 0,
                        length: n,
                    },
                    glyphs.as_mut_ptr(),
                );
                ids.extend(glyphs);
            }
            assert_eq!(ids, [0, 0, 0, 0]);
            let mut selected = Vec::new();
            line.intervals(&layout.text, 3, 5, |x, w| selected.push((x, w)));
            assert_eq!(selected.len(), 1);
            assert!((selected[0].1 * 4. - line.advance).abs() < 0.01);
        }
    }

    #[test]
    fn text_exports_point_to_typed_handlers() {
        let digit: unsafe extern "win64" fn(Handle, *mut u16, *mut i32) -> GpStatus =
            GdipGetStringFormatDigitSubstitution;
        let ranges: unsafe extern "win64" fn(
            Handle,
            *const u16,
            i32,
            Handle,
            *const GpRectF,
            Handle,
            i32,
            *const Handle,
        ) -> GpStatus = GdipMeasureCharacterRanges;
        let measure: unsafe extern "win64" fn(
            Handle,
            *const u16,
            i32,
            Handle,
            *const GpRectF,
            Handle,
            *mut GpRectF,
            *mut i32,
            *mut i32,
        ) -> GpStatus = GdipMeasureString;
        for (ordinal, name, expected) in [
            (
                32,
                "GdipAddPathString",
                crate::bridge_entry!(gdip_add_path_string),
            ),
            (
                33,
                "GdipAddPathStringI",
                crate::bridge_entry!(gdip_add_path_string_i),
            ),
            (
                56,
                "GdipCloneStringFormat",
                GdipCloneStringFormat as *const (),
            ),
            (
                124,
                "GdipCreateStringFormat",
                GdipCreateStringFormat as *const (),
            ),
            (
                142,
                "GdipDeleteStringFormat",
                GdipDeleteStringFormat as *const (),
            ),
            (
                162,
                "GdipDrawDriverString",
                GdipDrawDriverString as *const (),
            ),
            (190, "GdipDrawString", GdipDrawString as *const ()),
            (
                373,
                "GdipGetStringFormatAlign",
                GdipGetStringFormatAlign as *const (),
            ),
            (
                374,
                "GdipGetStringFormatDigitSubstitution",
                digit as *const (),
            ),
            (
                375,
                "GdipGetStringFormatFlags",
                GdipGetStringFormatFlags as *const (),
            ),
            (
                376,
                "GdipGetStringFormatHotkeyPrefix",
                GdipGetStringFormatHotkeyPrefix as *const (),
            ),
            (
                377,
                "GdipGetStringFormatLineAlign",
                GdipGetStringFormatLineAlign as *const (),
            ),
            (
                378,
                "GdipGetStringFormatMeasurableCharacterRangeCount",
                GdipGetStringFormatMeasurableCharacterRangeCount as *const (),
            ),
            (
                379,
                "GdipGetStringFormatTabStopCount",
                GdipGetStringFormatTabStopCount as *const (),
            ),
            (
                380,
                "GdipGetStringFormatTabStops",
                GdipGetStringFormatTabStops as *const (),
            ),
            (
                381,
                "GdipGetStringFormatTrimming",
                GdipGetStringFormatTrimming as *const (),
            ),
            (423, "GdipMeasureCharacterRanges", ranges as *const ()),
            (
                424,
                "GdipMeasureDriverString",
                GdipMeasureDriverString as *const (),
            ),
            (425, "GdipMeasureString", measure as *const ()),
            (
                567,
                "GdipSetStringFormatAlign",
                GdipSetStringFormatAlign as *const (),
            ),
            (
                568,
                "GdipSetStringFormatDigitSubstitution",
                GdipSetStringFormatDigitSubstitution as *const (),
            ),
            (
                569,
                "GdipSetStringFormatFlags",
                GdipSetStringFormatFlags as *const (),
            ),
            (
                570,
                "GdipSetStringFormatHotkeyPrefix",
                GdipSetStringFormatHotkeyPrefix as *const (),
            ),
            (
                571,
                "GdipSetStringFormatLineAlign",
                GdipSetStringFormatLineAlign as *const (),
            ),
            (
                572,
                "GdipSetStringFormatMeasurableCharacterRanges",
                GdipSetStringFormatMeasurableCharacterRanges as *const (),
            ),
            (
                573,
                "GdipSetStringFormatTabStops",
                crate::bridge_entry!(gdip_set_string_format_tab_stops),
            ),
            (
                574,
                "GdipSetStringFormatTrimming",
                GdipSetStringFormatTrimming as *const (),
            ),
            (
                582,
                "GdipStringFormatGetGenericDefault",
                GdipStringFormatGetGenericDefault as *const (),
            ),
            (
                583,
                "GdipStringFormatGetGenericTypographic",
                GdipStringFormatGetGenericTypographic as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("gdiplus.dll", name), Some(expected), "{name}");
            assert_eq!(
                crate::lookup_ordinal("gdiplus.dll", ordinal),
                Some(expected),
                "{name}"
            );
        }
    }
}
