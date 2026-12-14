// GDI fonts, metrics and text calls adapted from Wine 12.0-rc2,
// dlls/gdi32/text.c and dlls/win32u/{font,freetype}.c.
// Copyright 1993 Alexandre Julliard, 1997 Alex Korobka,
// 2002,2003 Shachar Shemesh, 2007 Maarten Lankhorst,
// 2010 CodeWeavers, Aric Stewart, 2001 Huw D M Davies and
// 2006 Dmitry Timoshkov for CodeWeavers. LGPL-2.1-or-later.
// Script names and IDs from Wine 12.0-rc2 dlls/gdi32/{gdi32.rc,resource.h},
// Copyright 2001 Dmitry Timoshkov, 2011 Akihiro Sagawa. LGPL-2.1-or-later.
// CoreText supplies the same physical face as GDI's text renderer.
use super::*;
use std::ptr::{null, null_mut};

const DEFAULT_CHARSET: u8 = 1;
const SYMBOL_CHARSET: u8 = 2;
const OEM_CHARSET: u8 = 255;
const GDI_ERROR: u32 = u32::MAX;
const ABC_INT: u32 = 1;
const ABC_INDICES: u32 = 2;

// (lfCharSet, code page, fsCsb[0]). The order also determines the
// first match when TranslateCharsetInfo receives several signature bits.
const CHARSETS: &[(u8, u32, u32)] = &[
    (0, 1252, 1),
    (238, 1250, 1 << 1),
    (204, 1251, 1 << 2),
    (161, 1253, 1 << 3),
    (162, 1254, 1 << 4),
    (177, 1255, 1 << 5),
    (178, 1256, 1 << 6),
    (186, 1257, 1 << 7),
    (163, 1258, 1 << 8),
    (222, 874, 1 << 16),
    (128, 932, 1 << 17),
    (134, 936, 1 << 18),
    (129, 949, 1 << 19),
    (136, 950, 1 << 20),
    (130, 1361, 1 << 21),
    (254, 65001, 1 << 26),
    (SYMBOL_CHARSET, 42, 1 << 31),
];

fn bad_parameter() -> BOOL {
    crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
    FALSE
}

pub unsafe extern "win64" fn TranslateCharsetInfo(
    src: *const u32,
    info: *mut u32,
    flags: u32,
) -> BOOL {
    // TCI_SRCCHARSET and TCI_SRCCODEPAGE pass the value in the pointer,
    // including a null "pointer" for ANSI_CHARSET.
    let value = match flags {
        1 | 2 => src as usize as u32,
        3 if guest_buffer(src, 1, false) => src.read_unaligned(),
        _ => return FALSE,
    };
    let Some(&(charset, cp, bit)) = CHARSETS.iter().find(|&&(cs, code, mask)| match flags {
        1 => value == cs as u32,
        2 => value == code,
        _ => value & mask != 0,
    }) else {
        return FALSE;
    };
    if !guest_buffer(info, 8, true) {
        return bad_parameter();
    }
    info.cast::<[u32; 8]>()
        .write_unaligned([charset as u32, cp, 0, 0, 0, 0, bit, 0]);
    TRUE
}

pub(super) fn code_page(charset: u8) -> u32 {
    match charset {
        DEFAULT_CHARSET => unsafe { crate::kernel32::string::GetACP() },
        OEM_CHARSET => unsafe { crate::kernel32::string::GetOEMCP() },
        _ => CHARSETS
            .iter()
            .find(|&&(cs, _, _)| cs == charset)
            .map_or(0, |&(_, cp, _)| cp),
    }
}

pub unsafe extern "win64" fn GdiGetCodePage(hdc: usize) -> u32 {
    text::selected_font(hdc).map_or(0, |(font, _)| code_page(font.charset))
}

pub unsafe extern "win64" fn GetTextCharset(hdc: usize) -> u32 {
    GetTextCharsetInfo(hdc, null_mut(), 0)
}

pub unsafe extern "win64" fn GetTextCharsetInfo(hdc: usize, fs: *mut u32, _flags: u32) -> u32 {
    let Some((font, _)) = text::selected_font(hdc) else {
        return DEFAULT_CHARSET as u32;
    };
    if !fs.is_null() {
        if !guest_buffer(fs, 6, true) {
            bad_parameter();
            return DEFAULT_CHARSET as u32;
        }
        // DEFAULT_CHARSET has no resolved signature. Other faces report
        // actual Unicode/code-page coverage from their OpenType OS/2 table.
        let mut signature = [0; 6];
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        if font.charset != DEFAULT_CHARSET {
            if let Some(face) = native::Face::new(&font) {
                signature = face.signature();
            }
        }
        fs.cast::<[u32; 6]>().write_unaligned(signature);
    }
    font.charset as u32
}

pub unsafe extern "win64" fn GetRasterizerCaps(status: *mut u16, size: u32) -> BOOL {
    if size < 6 || !guest_buffer(status, 3, true) {
        return bad_parameter();
    }
    // RASTERIZER_STATUS is three SHORTs. TT_AVAILABLE | TT_ENABLED.
    let flags = if cfg!(any(target_os = "macos", target_os = "ios")) {
        3
    } else {
        0
    };
    status.cast::<[u16; 3]>().write_unaligned([6, flags, 0]);
    TRUE
}

unsafe fn create_font_ex(input: *const u8, wide: bool) -> usize {
    // ENUMLOGFONTEXDV starts with a LOGFONT. As in NtGdiHfontCreate,
    // the optional enumeration names are descriptive, not a second face.
    let vector = if wide { 348 } else { 188 };
    if !guest_buffer(input, vector + 72, false) {
        bad_parameter();
        return 0;
    }
    let axes = input.add(vector + 4).cast::<u32>().read_unaligned();
    if axes > 16 {
        bad_parameter();
        return 0;
    }
    let handle = if wide {
        CreateFontIndirectW(input)
    } else {
        let mut lf = [0u8; 92];
        std::ptr::copy_nonoverlapping(input, lf.as_mut_ptr(), 28);
        let face = std::slice::from_raw_parts(input.add(28), 32);
        let len = face.iter().position(|&c| c == 0).unwrap_or(face.len());
        let Ok(units) = crate::kernel32::string::mb_to_wide(0, 0, &face[..len]) else {
            bad_parameter();
            return 0;
        };
        for (dst, unit) in lf[28..].chunks_exact_mut(2).zip(units) {
            dst.copy_from_slice(&unit.to_le_bytes());
        }
        CreateFontIndirectW(lf.as_ptr())
    };
    if handle == 0 || axes == 0 {
        return handle;
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let mut selected = {
            let objects = objs().lock().unwrap();
            let Some(Obj::Font(font)) = objects.get(&handle) else {
                return 0;
            };
            font.clone()
        };
        selected.design = (0..axes as usize)
            .map(|i| input.add(vector + 8 + 4 * i).cast::<i32>().read_unaligned())
            .collect();
        if native::Face::new(&selected).is_some() {
            if let Some(Obj::Font(font)) = objs().lock().unwrap().get_mut(&handle) {
                font.design = selected.design;
                return handle;
            }
        }
    }
    DeleteObject(handle);
    log::warn!(
        "gdi32: CreateFontIndirectEx cannot realize the requested {axes}-axis design vector"
    );
    crate::teb::set_last_error(crate::types::err::ERROR_NOT_SUPPORTED);
    0
}

pub unsafe extern "win64" fn CreateFontIndirectExA(input: *const u8) -> usize {
    create_font_ex(input, false)
}

pub unsafe extern "win64" fn CreateFontIndirectExW(input: *const u8) -> usize {
    create_font_ex(input, true)
}

pub unsafe extern "win64" fn GetAspectRatioFilterEx(hdc: usize, out: *mut SIZE) -> BOOL {
    if !guest_buffer(out, 1, true) {
        return bad_parameter();
    }
    let Some(flags) = dc_attr(hdc, None, |dc| Some(dc.mapper_flags)) else {
        return FALSE;
    };
    // Bit zero requests a match with the device. This renderer realizes
    // scalable faces at the DC's logical horizontal and vertical DPI.
    // With filtering disabled neither axis restricts selection.
    let mut ratio = SIZE { cx: 0, cy: 0 };
    if flags & 1 != 0 {
        let mut metrics = TEXTMETRICW::default();
        if GetTextMetricsW(hdc, &mut metrics) == FALSE {
            return FALSE;
        }
        ratio.cx = metrics.tmDigitizedAspectX;
        ratio.cy = metrics.tmDigitizedAspectY;
    }
    out.write_unaligned(ratio);
    TRUE
}

pub unsafe extern "win64" fn SetTextJustification(hdc: usize, extra: i32, breaks: i32) -> BOOL {
    change_dc_attr(hdc, FALSE, |dc| {
        let divisor = dc.wnd_ext.0 as i64;
        if divisor == 0 {
            return bad_parameter();
        }
        // Break distribution is saved in device units. Use wide arithmetic
        // even for the asymmetric rounding of negative extras.
        let n = ((i64::from(extra) * i64::from(dc.vport_ext.0) + divisor / 2) / divisor)
            .abs()
            .min(i32::MAX as i64) as i32;
        (dc.break_extra, dc.break_rem) = if breaks != 0 {
            (n / breaks, n % breaks)
        } else {
            (0, 0)
        };
        TRUE
    })
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PolyText {
    x: i32,
    y: i32,
    n: u32,
    text: *const u8,
    flags: u32,
    rect: GdiRect,
    dx: *const i32,
}
const _: () = assert!(std::mem::size_of::<PolyText>() == 56);

unsafe fn poly_text_out(hdc: usize, records: *const u8, count: i32, wide: bool) -> BOOL {
    let records = records.cast::<PolyText>();
    if count < 0 || !guest_buffer(records, count as usize, false) {
        return bad_parameter();
    }
    for i in 0..count as usize {
        let r = records.add(i).read_unaligned();
        let ok = if wide {
            ExtTextOutW(hdc, r.x, r.y, r.flags, &r.rect, r.text.cast(), r.n, r.dx)
        } else {
            ExtTextOutA(hdc, r.x, r.y, r.flags, &r.rect, r.text, r.n, r.dx)
        };
        if ok == FALSE {
            return FALSE;
        }
    }
    TRUE
}

pub unsafe extern "win64" fn PolyTextOutA(hdc: usize, records: *const u8, count: i32) -> BOOL {
    poly_text_out(hdc, records, count, false)
}

pub unsafe extern "win64" fn PolyTextOutW(hdc: usize, records: *const u8, count: i32) -> BOOL {
    poly_text_out(hdc, records, count, true)
}

// Win32 tags put the first byte in the low byte. SFNT tables and
// CoreText use big-endian tags and big-endian numeric fields.
fn be16(buf: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        buf.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn be32(buf: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        buf.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

// A DESIGNVECTOR uses the order of its axes list. TrueType variable
// fonts publish that list, with 16.16 bounds, in the fvar table. Do not
// round out-of-bounds requests onto a nearby named instance.
fn design_axes(table: &[u8], requested: &[i32]) -> Option<Vec<(u32, f64, f64)>> {
    let start = be16(table, 4)? as usize;
    let count = be16(table, 8)? as usize;
    let stride = be16(table, 10)? as usize;
    if be32(table, 0)? != 0x0001_0000
        || start < 16
        || count != requested.len()
        || !(1..=16).contains(&count)
        || stride < 20
    {
        return None;
    }
    let mut axes = Vec::with_capacity(count);
    for (data, value) in table
        .get(start..start + stride * count)?
        .chunks_exact(stride)
        .zip(requested)
    {
        let tag = be32(data, 0)?;
        let min = be32(data, 4)? as i32;
        let default = be32(data, 8)? as i32;
        let max = be32(data, 12)? as i32;
        let fixed = value.checked_mul(65536)?;
        if !(min..=max).contains(&default)
            || !(min..=max).contains(&fixed)
            || axes.iter().any(|&(id, _, _)| id == tag)
        {
            return None;
        }
        axes.push((tag, f64::from(*value), f64::from(default) / 65536.));
    }
    Some(axes)
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(super) unsafe fn finish_text_font(
    font: &FontData,
    ct_font: *const std::ffi::c_void,
) -> *const std::ffi::c_void {
    native::finish_text_font(font, ct_font)
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod native {
    use super::*;
    use std::ffi::{c_void, CStr, OsStr};
    use std::fs::File;
    use std::os::unix::{ffi::OsStrExt, fs::FileExt};

    type Ref = *const c_void;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub(super) struct Rect {
        pub x: f64,
        pub y: f64,
        pub w: f64,
        pub h: f64,
    }

    #[repr(C)]
    struct Range {
        start: isize,
        length: isize,
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(obj: Ref);
        fn CFArrayGetCount(array: Ref) -> isize;
        fn CFArrayGetValueAtIndex(array: Ref, index: isize) -> Ref;
        fn CFNumberCreate(alloc: Ref, kind: isize, value: Ref) -> Ref;
        fn CFDictionaryGetValue(dict: Ref, key: Ref) -> Ref;
        fn CFNumberGetValue(number: Ref, kind: isize, value: *mut c_void) -> u8;
        fn CFStringGetLength(string: Ref) -> isize;
        fn CFStringGetCharacters(string: Ref, range: Range, out: *mut u16);
        fn CFGetTypeID(obj: Ref) -> usize;
        fn CFURLGetTypeID() -> usize;
        fn CFURLGetFileSystemRepresentation(url: Ref, absolute: u8, buf: *mut u8, len: isize)
            -> u8;
        fn CFDataCreate(allocator: Ref, bytes: *const u8, length: isize) -> Ref;
        fn CFDataGetLength(data: Ref) -> isize;
        fn CFDataGetBytePtr(data: Ref) -> *const u8;
        fn CFCharacterSetCreateBitmapRepresentation(allocator: Ref, set: Ref) -> Ref;
    }

    #[link(name = "CoreText", kind = "framework")]
    extern "C" {
        static kCTFontFamilyNameAttribute: Ref;
        static kCTFontDisplayNameAttribute: Ref;
        static kCTFontStyleNameAttribute: Ref;
        static kCTFontFormatAttribute: Ref;
        fn CTFontManagerCreateFontDescriptorsFromData(data: Ref) -> Ref;
        fn CTFontCopyDefaultCascadeListForLanguages(font: Ref, languages: Ref) -> Ref;
        fn CTFontCopyPostScriptName(font: Ref) -> Ref;
        fn CTFontCollectionCreateFromAvailableFonts(options: Ref) -> Ref;
        fn CTFontCollectionCreateMatchingFontDescriptors(collection: Ref) -> Ref;
        fn CTFontDescriptorCopyAttribute(descriptor: Ref, key: Ref) -> Ref;
        fn CTFontCreateWithFontDescriptorAndOptions(
            descriptor: Ref,
            size: f64,
            matrix: Ref,
            options: usize,
        ) -> Ref;
        fn CTFontCopyFontDescriptor(font: Ref) -> Ref;
        fn CTFontCopyVariation(font: Ref) -> Ref;
        fn CTFontDescriptorCreateCopyWithVariation(descriptor: Ref, id: Ref, value: f64) -> Ref;
        fn CTFontCreateCopyWithAttributes(font: Ref, size: f64, matrix: Ref, desc: Ref) -> Ref;
        fn CTFontCreateCopyWithSymbolicTraits(
            font: Ref,
            size: f64,
            matrix: Ref,
            value: u32,
            mask: u32,
        ) -> Ref;
        fn CTFontGetSymbolicTraits(font: Ref) -> u32;
        fn CTFontGetAscent(font: Ref) -> f64;
        fn CTFontGetDescent(font: Ref) -> f64;
        fn CTFontGetLeading(font: Ref) -> f64;
        static kCTFontStyleNameKey: Ref;
        static kCTFontUniqueNameKey: Ref;
        fn CTFontCopyFamilyName(font: Ref) -> Ref;
        fn CTFontCopyFullName(font: Ref) -> Ref;
        fn CTFontCopyName(font: Ref, key: Ref) -> Ref;
        fn CTFontGetSlantAngle(font: Ref) -> f64;
        fn CTFontGetXHeight(font: Ref) -> f64;
        fn CTFontGetCapHeight(font: Ref) -> f64;
        fn CTFontGetUnderlineThickness(font: Ref) -> f64;
        fn CTFontGetUnderlinePosition(font: Ref) -> f64;
        static kCTFontURLAttribute: Ref;
        fn CTFontCopyAttribute(font: Ref, key: Ref) -> Ref;
        fn CTFontCopyTable(font: Ref, tag: u32, options: u32) -> Ref;
        fn CTFontCopyCharacterSet(font: Ref) -> Ref;
        fn CTFontGetGlyphCount(font: Ref) -> isize;
        fn CTFontCreatePathForGlyph(font: Ref, glyph: u16, transform: Ref) -> Ref;
        fn CTFontGetSize(font: Ref) -> f64;
        fn CTFontGetUnitsPerEm(font: Ref) -> u32;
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
    }

    #[repr(C)]
    struct PathElement {
        kind: i32,
        points: *const [f64; 2],
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGPathApply(path: Ref, info: *mut c_void, visit: unsafe extern "C" fn(*mut c_void, Ref));
        fn CGPathIsEmpty(path: Ref) -> bool;
        fn CGColorSpaceCreateDeviceGray() -> *mut c_void;
        fn CGColorSpaceRelease(space: *mut c_void);
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits: usize,
            stride: usize,
            space: *mut c_void,
            info: u32,
        ) -> *mut c_void;
        fn CGContextRelease(context: *mut c_void);
        fn CGContextSetShouldAntialias(context: *mut c_void, enabled: bool);
        fn CGContextSetGrayFillColor(context: *mut c_void, gray: f64, alpha: f64);
        fn CGContextTranslateCTM(context: *mut c_void, x: f64, y: f64);
        fn CGContextAddPath(context: *mut c_void, path: Ref);
        fn CGContextFillPath(context: *mut c_void);
    }

    // CGPathApply calls this host callback synchronously. Its pointers are
    // CoreGraphics-owned and never refer to guest buffers.
    unsafe extern "C" fn emit_segment<B: SegmentBuilder>(info: *mut c_void, element: Ref) {
        let element = element.cast::<PathElement>();
        let builder = &mut *info.cast::<B>();
        let kind = (*element).kind;
        let length = match kind {
            0 | 1 => 1,
            2 => 2,
            3 => 3,
            _ => 0,
        };
        let points = if length == 0 {
            &[][..]
        } else {
            std::slice::from_raw_parts((*element).points, length)
        };
        builder.segment(kind, points);
    }

    unsafe fn draw_glyph_bitmap(
        path: Ref,
        gm: GlyphMetrics,
        mode: u32,
        out: *mut u8,
        size: u32,
    ) -> Option<u32> {
        let width = gm.width as usize;
        let height = gm.height as usize;
        let mono = mode == 1;
        let pitch = if mono {
            width.div_ceil(32) * 4
        } else {
            width.div_ceil(4) * 4
        };
        let needed = u32::try_from(height.checked_mul(pitch)?).ok()?;
        if out.is_null() || size == 0 {
            return Some(needed);
        }
        if size < needed || !guest_buffer(out, needed as usize, true) {
            return None;
        }
        let gray_pitch = width.div_ceil(4) * 4;
        let len = height.checked_mul(gray_pitch)?;
        // Bound host scratch storage separately from the guest's packed
        // monochrome destination, as for large GDI bitmap conversions.
        if len > 256 * 1024 * 1024 {
            return None;
        }
        let mut mask = Vec::new();
        mask.try_reserve_exact(len).ok()?;
        mask.resize(len, 0u8);
        let space = CGColorSpaceCreateDeviceGray();
        if space.is_null() {
            return None;
        }
        let ctx = CGBitmapContextCreate(
            mask.as_mut_ptr().cast(),
            width,
            height,
            8,
            gray_pitch,
            space,
            0,
        );
        CGColorSpaceRelease(space);
        if ctx.is_null() {
            return None;
        }
        CGContextSetShouldAntialias(ctx, !mono);
        CGContextSetGrayFillColor(ctx, 1.0, 1.0);
        CGContextTranslateCTM(ctx, -(gm.left as f64), height as f64 - gm.top as f64);
        CGContextAddPath(ctx, path);
        CGContextFillPath(ctx);
        CGContextRelease(ctx);
        if mono {
            out.write_bytes(0, needed as usize);
            for (y, row) in mask.chunks_exact(gray_pitch).enumerate() {
                for (x, &pixel) in row[..width].iter().enumerate() {
                    if pixel >= 128 {
                        let byte = out.add(y * pitch + x / 8);
                        byte.write(byte.read() | (0x80 >> (x % 8)));
                    }
                }
            }
        } else {
            // Windows GRAY2/4/8 encode 0..4, 0..16 and 0..64 respectively.
            let max = 1u16 << ((mode - 3) * 2);
            for pixel in &mut mask {
                *pixel = ((u16::from(*pixel) * max + 127) / 255) as u8;
            }
            std::ptr::copy_nonoverlapping(mask.as_ptr(), out, len);
        }
        Some(needed)
    }

    struct Owned {
        ptr: Ref,
    }

    impl Owned {
        fn into_raw(self) -> Ref {
            let result = self.ptr;
            std::mem::forget(self);
            result
        }

        fn into_string(self) -> Option<String> {
            let length = unsafe { CFStringGetLength(self.ptr) };
            let mut chars = vec![0; usize::try_from(length).ok()?];
            if length != 0 {
                unsafe {
                    CFStringGetCharacters(self.ptr, Range { start: 0, length }, chars.as_mut_ptr())
                };
            }
            String::from_utf16(&chars).ok()
        }

        fn new(ptr: Ref) -> Option<Self> {
            if ptr.is_null() {
                None
            } else {
                Some(Self { ptr })
            }
        }
    }

    impl Drop for Owned {
        fn drop(&mut self) {
            unsafe { CFRelease(self.ptr) };
        }
    }

    pub(super) struct Data(Owned);

    impl std::ops::Deref for Data {
        type Target = [u8];

        fn deref(&self) -> &[u8] {
            unsafe {
                let n = CFDataGetLength(self.0.ptr);
                if n <= 0 {
                    return &[];
                }
                std::slice::from_raw_parts(CFDataGetBytePtr(self.0.ptr), n as usize)
            }
        }
    }

    // Only immutable CFData and the immutable array of CTFontDescriptors
    // produced from that data cross threads. CoreText descriptors and
    // immutable CoreFoundation values support concurrent use. The array
    // owns its entries and stays alive throughout every descriptor lookup.
    pub(super) struct ResourceData {
        descriptors: Owned,
        pub(super) bytes: Data,
        pub(super) members: Vec<ResourceFace>,
    }
    unsafe impl Send for ResourceData {}
    unsafe impl Sync for ResourceData {}

    impl ResourceData {
        pub(super) fn parse(bytes: &[u8]) -> Option<Self> {
            let offsets = sfnt_offsets(bytes)?;
            let data = Data(Owned::new(unsafe {
                CFDataCreate(null(), bytes.as_ptr(), bytes.len() as isize)
            })?);
            let descriptors =
                Owned::new(unsafe { CTFontManagerCreateFontDescriptorsFromData(data.0.ptr) })?;
            if unsafe { CFArrayGetCount(descriptors.ptr) } != offsets.len() as isize {
                return None;
            }
            let mut resource = Self {
                descriptors,
                bytes: data,
                members: Vec::new(),
            };
            for (index, offset) in offsets.into_iter().enumerate() {
                let face = Face(Owned::new(resource.create(index, 32.0))?);
                let [family, full, _, _] = face.names()?;
                let ps =
                    Owned::new(unsafe { CTFontCopyPostScriptName(face.0.ptr) })?.into_string()?;
                let traits = unsafe { CTFontGetSymbolicTraits(face.0.ptr) };
                let weight = face
                    .table(*b"OS/2")
                    .and_then(|s| be16(&s, 4))
                    .filter(|&w| w != 0)
                    .unwrap_or(if traits & 2 != 0 { 700 } else { 400 });
                resource.members.push(ResourceFace {
                    names: [family, full, ps].map(|s| s.to_lowercase()),
                    italic: traits & 1 != 0,
                    weight: i32::from(weight),
                    offset,
                });
            }
            Some(resource)
        }

        pub(super) fn resource_face(&self, index: usize, dpi: i32) -> Option<EnumFace> {
            let face = Face(Owned::new(self.create(index, 32.0))?);
            face.enum_data(dpi)
        }

        pub(super) fn directory_face(&self) -> Option<EnumFace> {
            let face = Face(Owned::new(self.create(0, 100.0))?);
            // Only scalable TrueType faces have a Windows FONTDIR.
            face.table(*b"glyf")?;
            let mut result = face.enum_data(72)?;
            if result.tm.tmPitchAndFamily & 4 == 0 {
                return None;
            }
            result.tm.tmCharSet = CHARSETS
                .iter()
                .find(|&&(_, _, bit)| result.signature[4] & bit != 0)
                .map_or(DEFAULT_CHARSET, |&(cs, _, _)| cs);
            Some(result)
        }

        fn descriptor(&self, index: usize) -> Ref {
            // index is always from a checked member of this same array.
            unsafe { CFArrayGetValueAtIndex(self.descriptors.ptr, index as isize) }
        }

        pub(super) fn create(&self, index: usize, size: f64) -> Ref {
            let options = if cfg!(target_os = "macos") { 3 } else { 0 };
            unsafe {
                CTFontCreateWithFontDescriptorAndOptions(
                    self.descriptor(index),
                    size,
                    null(),
                    options,
                )
            }
        }
    }

    // CoreText may fall back to a default instance
    // when the requested variation cannot be represented. Verify the
    // resulting axis values before exposing the HFONT to the caller.
    unsafe fn variable_face(base: Face, values: &[i32]) -> Option<Owned> {
        let table = base.table(*b"fvar")?;
        let axes = design_axes(&table, values)?;
        let mut descriptor = Owned::new(CTFontCopyFontDescriptor(base.0.ptr))?;
        let mut keys = Vec::with_capacity(axes.len());
        for &(tag, value, _) in &axes {
            let key = Owned::new(CFNumberCreate(null(), 3, (&tag as *const u32).cast()))?;
            descriptor = Owned::new(CTFontDescriptorCreateCopyWithVariation(
                descriptor.ptr,
                key.ptr,
                value,
            ))?;
            keys.push(key);
        }
        let created = Owned::new(CTFontCreateWithFontDescriptorAndOptions(
            descriptor.ptr,
            CTFontGetSize(base.0.ptr),
            null(),
            0,
        ))?;
        let variations = Owned::new(CTFontCopyVariation(created.ptr));
        for ((_, value, default), key) in axes.into_iter().zip(keys) {
            let number = variations
                .as_ref()
                .map_or(null(), |v| CFDictionaryGetValue(v.ptr, key.ptr));
            let mut actual = default;
            if !number.is_null()
                && CFNumberGetValue(number, 6, (&mut actual as *mut f64).cast()) == 0
            {
                return None;
            }
            if (actual - value).abs() > 1. / 65536. || !actual.is_finite() {
                return None;
            }
        }
        Some(created)
    }

    // Consume one Create reference and return one owned font, even when
    // CoreText cannot produce a separate face with the requested traits.
    pub(super) unsafe fn finish_text_font(font: &FontData, base: Ref) -> Ref {
        if base.is_null() {
            return null();
        }
        let mut selected = Owned { ptr: base };
        if !font.design.is_empty() {
            let Some(instance) = variable_face(Face(selected), &font.design) else {
                return null();
            };
            selected = instance;
        } else {
            // The private resource selector already ranks faces by style.
            // A family lookup here could escape to an unrelated installed face.
            let traits = u32::from(font.italic != 0) | (u32::from(font.weight >= 700) << 1);
            if font.private_face.is_none()
                && traits != 0
                && CTFontGetSymbolicTraits(selected.ptr) & traits != traits
            {
                let styled =
                    CTFontCreateCopyWithSymbolicTraits(selected.ptr, 0., null(), traits, traits);
                if let Some(styled) = Owned::new(styled) {
                    selected = styled;
                }
            }
        }
        // lfWidth is the requested average character width. Apply it to
        // the physical face so raster, outline, ABC and text measurements
        // all use the same scale.
        if font.width != 0 {
            let face = Face(selected);
            let Some(natural) = face.average_width() else {
                return null();
            };
            let scale = f64::from(font.width.unsigned_abs()) / natural;
            let matrix = [scale, 0., 0., 1., 0., 0.];
            return CTFontCreateCopyWithAttributes(face.0.ptr, 0., matrix.as_ptr().cast(), null());
        }
        selected.into_raw()
    }

    pub(super) struct Face(Owned);

    impl Face {
        pub(super) fn new(font: &FontData) -> Option<Self> {
            Owned::new(unsafe { create_text_font(font) }).map(Self)
        }

        fn average_width(&self) -> Option<f64> {
            let scale = self.scale()?;
            let width = self
                .table(*b"OS/2")
                .and_then(|t| be16(&t, 2))
                .map(|value| {
                    f64::from((value as i16).unsigned_abs()) * scale.pixels as f64
                        / scale.units as f64
                })
                .filter(|v| *v > 0.)
                .unwrap_or_else(|| self.advances(&self.glyphs(&[120]))[0][0]);
            (width > 0. && width.is_finite()).then_some(width)
        }

        pub(super) fn ascent(&self, height: i32) -> i32 {
            (unsafe { CTFontGetAscent(self.0.ptr) }.round() as i32).clamp(1, height.max(1))
        }

        pub(super) fn selected_metrics(&self, font: &FontData, dpi: i32) -> Option<TEXTMETRICW> {
            let mut tm = self.enum_data(dpi)?.tm;
            // The DC uses the requested height for the text cell. Clip
            // the baseline to it exactly as the CoreText rasterizer does.
            tm.tmHeight = font_height(font);
            tm.tmAscent = self.ascent(tm.tmHeight);
            tm.tmDescent = tm.tmHeight - tm.tmAscent;
            tm.tmInternalLeading = tm.tmInternalLeading.min(tm.tmHeight);
            if font.width != 0 {
                let width = font.width.saturating_abs();
                tm.tmMaxCharWidth =
                    gdi_muldiv(tm.tmMaxCharWidth, width, tm.tmAveCharWidth).max(width);
                tm.tmAveCharWidth = width;
            }
            if !font.design.is_empty() {
                if let Some(axes) = self
                    .table(*b"fvar")
                    .and_then(|t| design_axes(&t, &font.design))
                {
                    if let Some(&(_, weight, default_weight)) = axes
                        .iter()
                        .find(|&&(tag, _, _)| tag == u32::from_be_bytes(*b"wght"))
                    {
                        // OpenType weight units correspond to LOGFONT's
                        // 1..1000 scale. Legacy GX axes can instead use a
                        // normalized factor relative to the default face.
                        if default_weight == f64::from(tm.tmWeight) {
                            tm.tmWeight = (weight as i32).clamp(1, 1000);
                        }
                    }
                }
            }
            tm.tmItalic |= u8::from(font.italic != 0);
            tm.tmUnderlined = font.underline;
            tm.tmStruckOut = font.strike_out;
            tm.tmCharSet = font.charset;
            Some(tm)
        }

        pub(super) fn table(&self, tag: [u8; 4]) -> Option<Data> {
            let tag = u32::from_be_bytes(tag);
            Owned::new(unsafe { CTFontCopyTable(self.0.ptr, tag, 0) }).map(Data)
        }

        pub(super) fn linked(&self) -> bool {
            // A CoreText line consults the default cascade if the chosen
            // face lacks a character. Count a link only when an actual
            // alternate is present in this font's cascade.
            unsafe {
                let Some(fallbacks) =
                    Owned::new(CTFontCopyDefaultCascadeListForLanguages(self.0.ptr, null()))
                else {
                    return false;
                };
                let Some(family) =
                    Owned::new(CTFontCopyFamilyName(self.0.ptr)).and_then(Owned::into_string)
                else {
                    return false;
                };
                (0..CFArrayGetCount(fallbacks.ptr)).any(|i| {
                    let d = CFArrayGetValueAtIndex(fallbacks.ptr, i);
                    !d.is_null()
                        && Owned::new(CTFontDescriptorCopyAttribute(d, kCTFontFamilyNameAttribute))
                            .and_then(Owned::into_string)
                            .is_some_and(|s| !s.is_empty() && s != family)
                })
            }
        }

        pub(super) fn scale(&self) -> Option<FontScale> {
            let pixels = unsafe { CTFontGetSize(self.0.ptr) }.round() as i32;
            let units = unsafe { CTFontGetUnitsPerEm(self.0.ptr) } as i32;
            (pixels > 0 && units > 0).then_some(FontScale { pixels, units })
        }

        pub(super) unsafe fn append_glyph_path(
            &self,
            glyph: u16,
            transform: [f64; 6],
            output: &mut GlyphPath,
        ) -> Result<(), u32> {
            if glyph as isize >= CTFontGetGlyphCount(self.0.ptr) {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let path = Owned::new(CTFontCreatePathForGlyph(
                self.0.ptr,
                glyph,
                transform.as_ptr().cast(),
            ));
            if let Some(path) = path.filter(|p| !CGPathIsEmpty(p.ptr)) {
                CGPathApply(
                    path.ptr,
                    (output as *mut GlyphPath).cast(),
                    emit_segment::<GlyphPath>,
                );
                if let Some(error) = output.error {
                    return Err(error);
                }
                output.close();
            } else {
                // Spaces have no ink. A visible bitmap or color glyph
                // without a vector outline cannot be represented here.
                let (bounds, _) = self.metrics(&[glyph]);
                if bounds[0].w > 0.0 && bounds[0].h > 0.0 {
                    log::warn!(
                        "gdi32: ExtTextOut cannot record glyph {glyph} without a vector outline"
                    );
                    return Err(crate::types::err::ERROR_NOT_SUPPORTED);
                }
            }
            Ok(())
        }

        pub(super) unsafe fn glyph_outline(
            &self,
            code: u16,
            format: u32,
            transform: [f64; 6],
            out: *mut u8,
            size: u32,
        ) -> Option<(GlyphMetrics, u32)> {
            let glyph = if format & 0x80 != 0 {
                code
            } else {
                self.glyphs(&[code])[0]
            };
            if glyph as isize >= CTFontGetGlyphCount(self.0.ptr) {
                return None;
            }
            let mode = format & !0x180; // GGO_GLYPH_INDEX | GGO_UNHINTED
            if mode > 6 {
                return None;
            }
            let (bounds, advance) = self.metrics(&[glyph]);
            let b = bounds[0];
            let gm = GlyphMetrics::new([b.x, b.y, b.w, b.h], advance[0][0], transform)?;
            if mode == 0 {
                return Some((gm, 1));
            }
            let path = Owned::new(CTFontCreatePathForGlyph(
                self.0.ptr,
                glyph,
                transform.as_ptr().cast(),
            ));
            if path.as_ref().is_none_or(|p| CGPathIsEmpty(p.ptr)) {
                // GDI reports a one-pixel empty box but no contour or bitmap.
                if (b.w > 0.0 && b.h > 0.0) || (!out.is_null() && size != 0) {
                    return None;
                }
                return Some((gm, 0));
            }
            let path = path?;
            if mode == 2 || mode == 3 {
                let mut contours = Contours::new(mode == 3);
                CGPathApply(
                    path.ptr,
                    (&mut contours as *mut Contours).cast(),
                    emit_segment::<Contours>,
                );
                let bytes = contours.finish()?;
                let n = u32::try_from(bytes.len()).ok()?;
                if !out.is_null() && size != 0 {
                    if n == 0 || n > size || !guest_buffer(out, bytes.len(), true) {
                        return None;
                    }
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
                }
                return Some((gm, n));
            }
            Some((gm, draw_glyph_bitmap(path.ptr, gm, mode, out, size)?))
        }

        pub(super) unsafe fn render_wd_glyph(
            &self,
            glyph: u16,
            want_bits: bool,
            want_path: bool,
        ) -> Option<RealizedGlyphRender> {
            if glyph as isize >= CTFontGetGlyphCount(self.0.ptr) {
                return None;
            }
            let (bounds, advance) = self.metrics(&[glyph]);
            let b = bounds[0];
            let adv_x = advance[0][0];
            if !adv_x.is_finite()
                || !b.x.is_finite()
                || !b.y.is_finite()
                || !b.w.is_finite()
                || !b.h.is_finite()
            {
                return None;
            }
            let to_fx = |v: f64| -> i32 {
                (v * 16.0).round().clamp(i32::MIN as f64, i32::MAX as f64) as i32
            };
            let advance_fx = to_fx(adv_x);
            let lsb_fx = to_fx(b.x);
            let ab_fx = to_fx(b.x + b.w);
            let ink_top_fx = to_fx(b.y + b.h);
            let ink_bottom_fx = to_fx(b.y);

            let min_x = b.x.floor() as i32;
            let max_x = (b.x + b.w).ceil() as i32;
            let min_y = b.y.floor() as i32;
            let max_y = (b.y + b.h).ceil() as i32;
            let width = (max_x - min_x).clamp(0, 4096);
            let height = (max_y - min_y).clamp(0, 4096);
            let origin_x = min_x;
            let origin_y = -max_y;
            let rcl_ink = [origin_x, origin_y, origin_x + width, origin_y + height];
            let ptq_d = [i64::from(advance_fx) << 32, 0];

            let mut bits = Vec::new();
            let mut subpaths = Vec::new();

            if width > 0 && height > 0 && (want_bits || want_path) {
                let path = Owned::new(CTFontCreatePathForGlyph(self.0.ptr, glyph, null()));
                if let Some(path) = path.filter(|p| !CGPathIsEmpty(p.ptr)) {
                    if want_bits {
                        let w = width as usize;
                        let h = height as usize;
                        let gray_pitch = w.div_ceil(4) * 4;
                        let gray_len = h.checked_mul(gray_pitch)?;
                        if gray_len <= 16 * 1024 * 1024 {
                            let mut mask = vec![0u8; gray_len];
                            let space = CGColorSpaceCreateDeviceGray();
                            if !space.is_null() {
                                let ctx = CGBitmapContextCreate(
                                    mask.as_mut_ptr().cast(),
                                    w,
                                    h,
                                    8,
                                    gray_pitch,
                                    space,
                                    0,
                                );
                                CGColorSpaceRelease(space);
                                if !ctx.is_null() {
                                    CGContextSetShouldAntialias(ctx, false);
                                    CGContextSetGrayFillColor(ctx, 1.0, 1.0);
                                    CGContextTranslateCTM(ctx, -(min_x as f64), -(min_y as f64));
                                    CGContextAddPath(ctx, path.ptr);
                                    CGContextFillPath(ctx);
                                    CGContextRelease(ctx);
                                    let row_bytes = w.div_ceil(8);
                                    bits.resize(h * row_bytes, 0);
                                    for (y, row) in mask.chunks_exact(gray_pitch).enumerate() {
                                        for (x, &px) in row[..w].iter().enumerate() {
                                            if px >= 128 {
                                                bits[y * row_bytes + x / 8] |= 0x80 >> (x % 8);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if want_path {
                        let mut builder = FixedOutlineBuilder::new();
                        CGPathApply(
                            path.ptr,
                            (&mut builder as *mut FixedOutlineBuilder).cast(),
                            emit_segment::<FixedOutlineBuilder>,
                        );
                        subpaths = builder
                            .subpaths
                            .into_iter()
                            .filter(|sp| sp.len() >= 2)
                            .collect();
                    }
                }
            }

            Some(RealizedGlyphRender {
                origin_x,
                origin_y,
                width,
                height,
                advance_fx,
                lsb_fx,
                ab_fx,
                ink_top_fx,
                ink_bottom_fx,
                rcl_ink,
                ptq_d,
                bits,
                subpaths,
            })
        }

        pub(super) fn names(&self) -> Option<[String; 4]> {
            unsafe {
                let font = self.0.ptr;
                let family = Owned::new(CTFontCopyFamilyName(font))?.into_string()?;
                let face = Owned::new(CTFontCopyFullName(font))?.into_string()?;
                let style = Owned::new(CTFontCopyName(font, kCTFontStyleNameKey))
                    .and_then(Owned::into_string)
                    .unwrap_or_default();
                let unique = Owned::new(CTFontCopyName(font, kCTFontUniqueNameKey))
                    .and_then(Owned::into_string)
                    .unwrap_or_else(|| face.clone());
                Some([family, face, style, unique])
            }
        }

        pub(super) fn outline(&self, tm: &TEXTMETRICW, wide: bool) -> Option<Vec<u8>> {
            let mut out = vec![0u8; 232];
            let head = self.table(*b"head")?;
            let hhea = self.table(*b"hhea")?;
            let os2 = self.table(*b"OS/2")?;
            let scale = self.scale()?;
            let font = self.0.ptr;
            write_text_metrics(&mut out[4..], tm, wide);
            // Both Win64 headers are 232 bytes. The ANSI TEXTMETRIC is
            // shorter by four bytes, with padding before the pointer fields.
            let base = if wide { 76 } else { 72 };
            out[base - 11..base - 1].copy_from_slice(os2.get(32..42)?);
            let fields = [
                be16(&os2, 62)? as i32,
                (be16(&os2, 8)? & 0x030e) as i32,
                be16(&hhea, 18)? as i16 as i32,
                be16(&hhea, 20)? as i16 as i32,
                (unsafe { CTFontGetSlantAngle(font) } * 10.0).round() as i32,
                scale.units,
                scale.logical(be16(&os2, 68)? as i16),
                scale.logical(be16(&os2, 70)? as i16),
                scale.logical(be16(&os2, 72)? as i16),
                unsafe { CTFontGetCapHeight(font) }.round() as i32,
                unsafe { CTFontGetXHeight(font) }.round() as i32,
                scale.logical(be16(&head, 36)? as i16), // xMin
                scale.logical(be16(&head, 42)? as i16), // yMax
                scale.logical(be16(&head, 40)? as i16), // xMax
                scale.logical(be16(&head, 38)? as i16), // yMin
                tm.tmAscent,
                tm.tmDescent.saturating_neg(),
                scale.logical(be16(&hhea, 8)? as i16),
                be16(&head, 46)? as i32,
            ];
            for (i, value) in fields.into_iter().enumerate() {
                put_i32(&mut out, base + i * 4, value);
            }
            // Four sub/superscript POINTs followed by strikeout metrics.
            for i in 0..10 {
                put_i32(
                    &mut out,
                    base + 76 + 4 * i,
                    scale.logical(be16(&os2, 10 + 2 * i)? as i16),
                );
            }
            put_i32(
                &mut out,
                base + 116,
                unsafe { CTFontGetUnderlineThickness(font) }.round() as i32,
            );
            put_i32(
                &mut out,
                base + 120,
                unsafe { CTFontGetUnderlinePosition(font) }.round() as i32,
            );

            let names = self.names()?;
            for i in if wide { [0, 2, 1, 3] } else { [0, 1, 2, 3] } {
                let offset = out.len().to_le_bytes();
                out[200 + i * 8..208 + i * 8].copy_from_slice(&offset);
                if wide {
                    out.extend(
                        names[i]
                            .encode_utf16()
                            .chain([0])
                            .flat_map(u16::to_le_bytes),
                    );
                } else {
                    // The process ACP for GDI enumeration and names is UTF-8.
                    out.extend_from_slice(names[i].as_bytes());
                    out.push(0);
                }
            }
            let size = u32::try_from(out.len()).ok()?;
            put_i32(&mut out, 0, size as i32);
            Some(out)
        }

        fn enum_data(&self, dpi: i32) -> Option<EnumFace> {
            let scale = self.scale()?;
            let font = self.0.ptr;
            let traits = unsafe { CTFontGetSymbolicTraits(font) };
            let italic = traits & 1 != 0;
            let bold = traits & 2 != 0;
            let mono = traits & (1 << 10) != 0;
            let mut format = 0i32;
            if let Some(number) =
                Owned::new(unsafe { CTFontCopyAttribute(font, kCTFontFormatAttribute) })
            {
                // kCFNumberSInt32Type
                unsafe { CFNumberGetValue(number.ptr, 3, (&mut format as *mut i32).cast()) };
            }
            if format == 5 {
                return None; // The rasterizer supports scalable faces.
            }
            let postscript = matches!(format, 1 | 4);
            let flags = match (bold, italic) {
                (false, false) => 0x40, // NTM_REGULAR
                _ => ((bold as u32) << 5) | italic as u32,
            } | match format {
                1 => 0x20000, // NTM_PS_OPENTYPE
                2 => 0x40000, // NTM_TT_OPENTYPE
                _ => 0,
            };
            let hhea = self.table(*b"hhea")?;
            let os2_table = self.table(*b"OS/2");
            let os2 = os2_table.as_deref().unwrap_or_default();
            let ascent = unsafe { CTFontGetAscent(font) }.round() as i32;
            let descent = unsafe { CTFontGetDescent(font) }.round() as i32;
            let height = ascent.saturating_add(descent);
            if height <= 0 {
                return None;
            }
            let cell_height = gdi_muldiv(height, scale.units, scale.pixels);
            let average = match be16(os2, 2).map(|v| (v as i16).unsigned_abs()) {
                Some(avg) if avg > 0 => avg as i32,
                _ => {
                    let glyphs = self.glyphs(&[b'x' as u16]);
                    let advance = self.metrics(&glyphs).1[0][0];
                    (advance * scale.units as f64 / scale.pixels as f64).round() as i32
                }
            };
            let max_width = be16(&hhea, 10)? as i32;
            let mut family = match os2.get(32).copied() {
                Some(2) if mono => 0x30, // FF_MODERN
                Some(2) => match os2.get(33).copied() {
                    Some(2..=10) => 0x10,  // FF_ROMAN
                    Some(11..=15) => 0x20, // FF_SWISS
                    _ => 0,
                },
                Some(3) => 0x40,     // FF_SCRIPT
                Some(4 | 5) => 0x50, // FF_DECORATIVE
                _ => 0,
            };
            family |= (!mono) as u8 | 2 | if postscript { 8 } else { 4 };
            let weight = be16(os2, 4)
                .filter(|&v| v > 0)
                .unwrap_or(if bold { 700 } else { 400 });
            let (first, last) = match (be16(os2, 64), be16(os2, 66)) {
                (Some(first), Some(last)) => (first, last),
                _ => {
                    let bits = self.coverage()?;
                    let bmp = bits.get(..8192)?;
                    let first = bmp.iter().position(|&b| b != 0)?;
                    let last = bmp.iter().rposition(|&b| b != 0)?;
                    (
                        (first * 8) as u16 + bmp[first].trailing_zeros() as u16,
                        (last * 8 + 7) as u16 - bmp[last].leading_zeros() as u16,
                    )
                }
            };
            let tm = TEXTMETRICW {
                tmHeight: height,
                tmAscent: ascent,
                tmDescent: descent,
                tmInternalLeading: height.saturating_sub(scale.pixels).max(0),
                tmExternalLeading: unsafe { CTFontGetLeading(font) }.round() as i32,
                tmAveCharWidth: gdi_muldiv(average, scale.pixels, scale.units).max(1),
                tmMaxCharWidth: gdi_muldiv(max_width, scale.pixels, scale.units),
                tmWeight: weight as i32,
                tmOverhang: 0,
                tmDigitizedAspectX: dpi,
                tmDigitizedAspectY: dpi,
                tmFirstChar: first,
                tmLastChar: last,
                tmDefaultChar: be16(os2, 90).filter(|&c| c != 0).unwrap_or(0x1f),
                tmBreakChar: be16(os2, 92).filter(|&c| c != 0).unwrap_or(0x20),
                tmItalic: italic as u8,
                tmUnderlined: 0,
                tmStruckOut: 0,
                tmPitchAndFamily: family,
                tmCharSet: DEFAULT_CHARSET,
            };
            Some(EnumFace {
                names: self.names()?,
                tm,
                signature: self.signature(),
                kind: if postscript { 2 } else { 4 },
                metrics: [
                    flags,
                    scale.units as u32,
                    cell_height as u32,
                    average as u32,
                ],
            })
        }

        pub(super) fn signature(&self) -> [u32; 6] {
            let Some(table) = self.table(*b"OS/2") else {
                return [0; 6];
            };
            let mut fs = [0; 6];
            for (i, item) in fs[..4].iter_mut().enumerate() {
                *item = be32(&table, 42 + i * 4).unwrap_or(0);
            }
            if be16(&table, 0).is_some_and(|v| v >= 1) {
                fs[4] = be32(&table, 78).unwrap_or(0);
                fs[5] = be32(&table, 82).unwrap_or(0);
            }
            fs
        }

        pub(super) fn coverage(&self) -> Option<Data> {
            unsafe {
                let chars = Owned::new(CTFontCopyCharacterSet(self.0.ptr))?;
                Owned::new(CFCharacterSetCreateBitmapRepresentation(null(), chars.ptr)).map(Data)
            }
        }

        pub(super) fn glyphs(&self, units: &[u16]) -> Vec<u16> {
            let mut indices = vec![0; units.len()];
            // A false result means at least one entry is a missing glyph,
            // which CoreText leaves as the font's .notdef index, zero.
            if !units.is_empty() {
                unsafe {
                    CTFontGetGlyphsForCharacters(
                        self.0.ptr,
                        units.as_ptr(),
                        indices.as_mut_ptr(),
                        units.len() as isize,
                    );
                }
            }
            indices
        }

        // The caller has validated the complete source and destination.
        // Ranges, sparse character lists and pre-mapped glyph indices share
        // one font and bounded scratch buffers, even for very large counts.
        pub(super) unsafe fn glyph_blocks(
            &self,
            first: u32,
            count: u32,
            chars: *const u16,
            indexed: bool,
            mut consume: impl FnMut(usize, &[u16]),
        ) {
            let mut block = [0u16; 1024];
            for start in (0..count as usize).step_by(block.len()) {
                let n = (count as usize - start).min(block.len());
                for (i, ch) in block[..n].iter_mut().enumerate() {
                    *ch = if chars.is_null() {
                        (first as usize + start + i) as u16
                    } else {
                        chars.add(start + i).read_unaligned()
                    };
                }
                let mapped;
                let glyphs = if indexed {
                    &block[..n]
                } else {
                    mapped = self.glyphs(&block[..n]);
                    &mapped[..]
                };
                consume(start, glyphs);
            }
        }

        pub(super) fn advances(&self, glyphs: &[u16]) -> Vec<[f64; 2]> {
            let mut advances = vec![[0.0; 2]; glyphs.len()];
            if !glyphs.is_empty() {
                unsafe {
                    CTFontGetAdvancesForGlyphs(
                        self.0.ptr,
                        1,
                        glyphs.as_ptr(),
                        advances.as_mut_ptr(),
                        glyphs.len() as isize,
                    );
                }
            }
            advances
        }

        pub(super) fn metrics(&self, glyphs: &[u16]) -> (Vec<Rect>, Vec<[f64; 2]>) {
            let mut rects = vec![Rect::default(); glyphs.len()];
            if !glyphs.is_empty() {
                unsafe {
                    CTFontGetBoundingRectsForGlyphs(
                        self.0.ptr,
                        1,
                        glyphs.as_ptr(),
                        rects.as_mut_ptr(),
                        glyphs.len() as isize,
                    );
                }
            }
            (rects, self.advances(glyphs))
        }

        // A zero tag reads the selected SFNT starting at its directory.
        // For a collection, the explicit 'ttcf' tag includes its header.
        // Use only the URL returned by CoreText for this resolved face.
        pub(super) fn file(&self, collection: bool) -> Option<FontFile> {
            let mut name = [0u8; 4096];
            unsafe {
                let url = Owned::new(CTFontCopyAttribute(self.0.ptr, kCTFontURLAttribute))?;
                if CFGetTypeID(url.ptr) != CFURLGetTypeID()
                    || CFURLGetFileSystemRepresentation(
                        url.ptr,
                        1,
                        name.as_mut_ptr(),
                        name.len() as isize,
                    ) == 0
                {
                    return None;
                }
            }
            let name = CStr::from_bytes_until_nul(&name).ok()?;
            let host = std::path::Path::new(OsStr::from_bytes(name.to_bytes()));
            let file = File::open(host).ok()?;
            let metadata = file.metadata().ok()?;
            if !metadata.is_file() || metadata.len() >= u32::MAX as u64 {
                return None;
            }
            let mut header = [0u8; 12];
            file.read_exact_at(&mut header, 0).ok()?;
            let (start, index) = match &header[..4] {
                b"ttcf" if collection => (0, 0),
                b"ttcf" => {
                    let face_name = self.table(*b"name")?;
                    let count = be32(&header, 8)? as u64;
                    if !(1..=65536).contains(&count) || count > (metadata.len() - 12) / 4 {
                        return None;
                    }
                    (0..count).find_map(|i| {
                        let mut raw = [0u8; 4];
                        file.read_exact_at(&mut raw, 12 + i * 4).ok()?;
                        let offset = u32::from_be_bytes(raw) as u64;
                        matches_face(&file, offset, &face_name).then_some((offset, i as u16))
                    })?
                }
                b"OTTO" | b"true" | b"\0\x01\0\0" if !collection => (0, 0),
                _ => return None,
            };
            let path = crate::path::to_win(host)
                .filter(|p| crate::path::to_host(p).as_deref() == Some(host))
                .unwrap_or_default();
            Some(FontFile {
                backing: FontBacking::Host(file),
                path,
                write_time: font_timestamp(&metadata),
                length: metadata.len() as u32,
                offset: start as u32,
                index,
            })
        }

        pub(super) unsafe fn font_data(
            &self,
            tag: [u8; 4],
            offset: u32,
            buffer: *mut u8,
            length: u32,
        ) -> Option<u32> {
            if tag == [0; 4] || tag == *b"ttcf" {
                return self
                    .file(tag == *b"ttcf")?
                    .table_data(offset, buffer, length);
            }
            let data = self.table(tag)?;
            let rest = data.get(offset as usize..)?;
            let available = u32::try_from(rest.len()).ok()?;
            if buffer.is_null() || length == 0 {
                return Some(available);
            }
            let bytes = length.min(available);
            if !guest_buffer(buffer, bytes as usize, true) {
                return None;
            }
            std::ptr::copy_nonoverlapping(rest.as_ptr(), buffer, bytes as usize);
            Some(bytes)
        }
    }

    // The retained descriptor array is an immutable snapshot. No GDI or
    // CoreText collection lock is held while calling a guest enumerator.
    pub(super) unsafe fn walk_faces(
        requested: &str,
        dpi: i32,
        mut visit: impl FnMut(&EnumFace) -> bool,
    ) -> bool {
        use std::collections::BTreeMap;
        let Some(collection) = Owned::new(CTFontCollectionCreateFromAvailableFonts(null())) else {
            return false;
        };
        let Some(descriptors) = Owned::new(CTFontCollectionCreateMatchingFontDescriptors(
            collection.ptr,
        )) else {
            return false;
        };
        let requested = requested.to_lowercase();
        let mut families = BTreeMap::<String, Vec<(bool, Ref)>>::new();

        // Snapshot registrations and release the registry lock before
        // invoking any callback. A callback may remove its own resource.
        let resources: Vec<_> = registrations()
            .lock()
            .unwrap()
            .values()
            .rev()
            .filter(|r| r.flags & FR_NOT_ENUM == 0)
            .cloned()
            .collect();
        let mut paths = std::collections::HashSet::new();
        for resource in &resources {
            if !paths.insert(resource.path.to_lowercase()) {
                continue;
            }
            for (index, member) in resource.data.members.iter().enumerate() {
                if !requested.is_empty() && !member.names.contains(&requested) {
                    continue;
                }
                let regular = !member.italic && member.weight == 400;
                families
                    .entry(member.names[0].clone())
                    .or_default()
                    .push((regular, resource.data.descriptor(index)));
            }
        }
        for index in 0..CFArrayGetCount(descriptors.ptr) {
            let descriptor = CFArrayGetValueAtIndex(descriptors.ptr, index);
            if descriptor.is_null() {
                continue;
            }
            let attr = |key| {
                Owned::new(CTFontDescriptorCopyAttribute(descriptor, key))
                    .and_then(Owned::into_string)
            };
            let Some(family) = attr(kCTFontFamilyNameAttribute) else {
                continue;
            };
            let family = family.to_lowercase();
            if !requested.is_empty()
                && family != requested
                && !attr(kCTFontDisplayNameAttribute)
                    .is_some_and(|name| name.to_lowercase() == requested)
            {
                continue;
            }
            let regular = attr(kCTFontStyleNameAttribute)
                .is_some_and(|name| matches!(name.as_str(), "Regular" | "Roman" | "Normal"));
            families
                .entry(family)
                .or_default()
                .push((regular, descriptor));
        }
        for descriptors in families.values_mut() {
            descriptors.sort_by_key(|&(regular, _)| !regular);
            for &(_, descriptor) in descriptors.iter() {
                // Wine enumerates scalable faces at 32 pixels per EM.
                // Suppress automatic activation and download on macOS.
                let options = if cfg!(target_os = "macos") { 3 } else { 0 };
                let Some(font) = Owned::new(CTFontCreateWithFontDescriptorAndOptions(
                    descriptor,
                    32.0,
                    null(),
                    options,
                )) else {
                    continue;
                };
                let Some(data) = Face(font).enum_data(dpi) else {
                    continue;
                };
                if (font_enumeration_filter() & FE_FILTER_TRUETYPE != 0) && (data.kind & 4 == 0) {
                    continue;
                }
                if !visit(&data) {
                    return true;
                }
                // A null family enumerates one representative face per
                // family. A named family enumerates all matching styles.
                if requested.is_empty() {
                    break;
                }
            }
        }
        true
    }

    // TTC directory offsets are absolute file offsets. Compare the selected
    // face's name table instead of assuming it is the first collection member.
    fn matches_face(file: &File, offset: u64, name: &[u8]) -> bool {
        let mut header = [0u8; 12];
        if name.is_empty() || file.read_exact_at(&mut header, offset).is_err() {
            return false;
        }
        for i in 0..u16::from_be_bytes([header[4], header[5]]) as u64 {
            let mut entry = [0u8; 16];
            if file
                .read_exact_at(&mut entry, offset + 12 + 16 * i)
                .is_err()
            {
                return false;
            }
            if &entry[..4] == b"name" && be32(&entry, 12) == Some(name.len() as u32) {
                let mut buf = vec![0u8; name.len()];
                let start = u32::from_be_bytes(entry[8..12].try_into().unwrap());
                return file.read_exact_at(&mut buf, start as u64).is_ok() && buf == name;
            }
        }
        false
    }
}

pub unsafe extern "win64" fn GetFontData(
    hdc: usize,
    table: u32,
    offset: u32,
    buffer: *mut u8,
    length: u32,
) -> u32 {
    let Some((font, _)) = text::selected_font(hdc) else {
        return GDI_ERROR;
    };
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(binding) = &font.private_face {
        if table == 0 || table.to_le_bytes() == *b"ttcf" {
            return FontFile::registered(binding, table != 0)
                .and_then(|file| file.table_data(offset, buffer, length))
                .unwrap_or(GDI_ERROR);
        }
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(face) = native::Face::new(&font) {
        return face
            .font_data(table.to_le_bytes(), offset, buffer, length)
            .unwrap_or(GDI_ERROR);
    }
    GDI_ERROR
}

pub unsafe extern "win64" fn GetFontUnicodeRanges(hdc: usize, out: *mut u8) -> u32 {
    let Some((font, _)) = text::selected_font(hdc) else {
        return 0;
    };
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(bits) = native::Face::new(&font).and_then(|face| face.coverage()) {
        return write_ranges(&bits, out);
    }
    0
}

unsafe fn write_ranges(bits: &[u8], out: *mut u8) -> u32 {
    // WCRANGE has a 16-bit lower bound. Additional planes in the CF
    // bitmap cannot be represented without aliasing BMP characters.
    let Some(bmp) = bits.get(..8192) else {
        return 0;
    };
    let mut ranges: Vec<[u16; 2]> = Vec::new();
    let mut total = 0u32;
    for (byte, &value) in bmp.iter().enumerate() {
        let mut set = value;
        while set != 0 {
            let code = (byte * 8 + set.trailing_zeros() as usize) as u16;
            set &= set - 1;
            if (0xd800..=0xdfff).contains(&code) {
                continue;
            }
            total += 1;
            if let Some([start, count]) = ranges.last_mut() {
                if start.checked_add(*count) == Some(code) && *count != u16::MAX {
                    *count += 1;
                    continue;
                }
            }
            ranges.push([code, 1]);
        }
    }
    let size = 16 + 4 * ranges.len();
    if !out.is_null() {
        if !guest_buffer(out, size, true) {
            bad_parameter();
            return 0;
        }
        out.cast::<[u32; 4]>()
            .write_unaligned([size as u32, 0, total, ranges.len() as u32]);
        std::ptr::copy_nonoverlapping(ranges.as_ptr().cast::<u8>(), out.add(16), size - 16);
    }
    size as u32
}

pub(super) fn selected_metrics(font: &FontData, dpi: i32) -> Option<TEXTMETRICW> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        native::Face::new(font)?.selected_metrics(font, dpi)
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        let _ = (font, dpi);
        None
    }
}

pub(super) fn selected_ascent(font: &FontData) -> Option<i32> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        Some(native::Face::new(font)?.ascent(font_height(font)))
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        let _ = font;
        None
    }
}

// Keep one native face for an entire text measurement, including ANSI
// conversions split over several code page blocks.
pub(super) struct MeasuringFont {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    face: native::Face,
}

impl MeasuringFont {
    pub(super) fn new(font: &FontData) -> Option<Self> {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            Some(Self {
                face: native::Face::new(font)?,
            })
        }
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        {
            let _ = font;
            None
        }
    }

    pub(super) fn advances(&self, units: &[u16]) -> Vec<[f64; 2]> {
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            self.face.advances(&self.face.glyphs(units))
        }
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        {
            let _ = units;
            Vec::new()
        }
    }
}

pub(super) unsafe fn for_advances(
    font: &FontData,
    first: u32,
    count: u32,
    chars: *const u16,
    indexed: bool,
    mut emit: impl FnMut(usize, u16, f64),
) -> bool {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(face) = native::Face::new(font) {
        face.glyph_blocks(first, count, chars, indexed, |start, glyphs| {
            for (index, advance) in face.advances(glyphs).into_iter().enumerate() {
                emit(start + index, glyphs[index], advance[0]);
            }
        });
        return true;
    }
    false
}

// NtGdiGetCharABCWidthsW receives an inclusive end for a simple Unicode
// range, but a count for a character list or a range/list of glyph IDs.
pub(in crate::misc) unsafe fn char_abc_widths(
    hdc: usize,
    first: u32,
    last: u32,
    chars: *const u16,
    flags: u32,
    out: *mut u8,
) -> BOOL {
    let Some((font, _)) = text::selected_font(hdc) else {
        return FALSE;
    };
    let indexed = flags & ABC_INDICES != 0;
    let count = if indexed || !chars.is_null() {
        last
    } else if first <= last && last <= 0xffff {
        last - first + 1
    } else {
        return bad_parameter();
    };
    let out = out.cast::<[u32; 3]>();
    if flags & !(ABC_INT | ABC_INDICES) != 0
        || out.is_null()
        || count > i32::MAX as u32
        || !guest_buffer(out, count as usize, true)
        || (chars.is_null() && first.saturating_add(count) > 65536)
        || (!chars.is_null() && !guest_buffer(chars, count as usize, false))
    {
        return bad_parameter();
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(face) = native::Face::new(&font) {
        face.glyph_blocks(first, count, chars, indexed, |start, glyphs| {
            let (boxes, advances) = face.metrics(glyphs);
            for (i, (bounds, advance)) in boxes.iter().zip(advances).enumerate() {
                // The black box includes partially covered pixels, and an
                // empty glyph still has the GDI minimum one-pixel box.
                let a = bounds.x.floor() as i32;
                let b = ((bounds.x + bounds.w).ceil() as i32)
                    .saturating_sub(a)
                    .max(1);
                let c = (advance[0].round() as i64)
                    .saturating_sub(a as i64)
                    .saturating_sub(b as i64)
                    .clamp(i32::MIN as i64, i32::MAX as i64) as i32;
                let entry = if flags & ABC_INT != 0 {
                    [a as u32, b as u32, c as u32]
                } else {
                    [a, b, c].map(|v| (v as f32).to_bits())
                };
                out.add(start + i).write_unaligned(entry);
            }
        });
        return TRUE;
    }
    FALSE
}

pub(super) unsafe fn ansi_range(cp: u32, first: u32, last: u32) -> Option<Vec<u16>> {
    use crate::kernel32::string::{mb_to_wide, IsDBCSLeadByteEx};
    let dbcs = matches!(cp, 932 | 936 | 949 | 950 | 1361);
    if first > last || last > 65535 || (first ^ last) > 255 || (!dbcs && last > 255) {
        return None;
    }
    let mut units = Vec::with_capacity((last - first + 1) as usize);
    for c in first..=last {
        let u = match cp {
            1252 => text::ansi_char(c as u8) as u16,
            42 => {
                if c < 32 {
                    c as u16
                } else {
                    0xf000 | c as u16
                }
            }
            _ if c < 0x80 => c as u16,
            _ if c <= 255 && IsDBCSLeadByteEx(cp, c as u8) != FALSE => 0x1f,
            _ => {
                let bytes = (c as u16).to_be_bytes();
                let bytes = if c > 255 { &bytes[..] } else { &bytes[1..] };
                let decoded = mb_to_wide(cp, 0, bytes).ok()?;
                if decoded.len() == 1 {
                    decoded[0]
                } else {
                    0x1f
                }
            }
        };
        units.push(u);
    }
    Some(units)
}

unsafe fn ansi_abc(hdc: usize, first: u32, last: u32, flags: u32, out: *mut u8) -> BOOL {
    let Some((font, _)) = text::selected_font(hdc) else {
        return FALSE;
    };
    let Some(chars) = ansi_range(code_page(font.charset), first, last) else {
        return bad_parameter();
    };
    char_abc_widths(hdc, 0, chars.len() as u32, chars.as_ptr(), flags, out)
}

pub unsafe extern "win64" fn GetCharABCWidthsA(
    hdc: usize,
    first: u32,
    last: u32,
    out: *mut u8,
) -> BOOL {
    ansi_abc(hdc, first, last, ABC_INT, out)
}

pub unsafe extern "win64" fn GetCharABCWidthsW(
    hdc: usize,
    first: u32,
    last: u32,
    out: *mut u8,
) -> BOOL {
    char_abc_widths(hdc, first, last, null(), ABC_INT, out)
}

pub unsafe extern "win64" fn GetCharABCWidthsFloatA(
    hdc: usize,
    first: u32,
    last: u32,
    out: *mut f32,
) -> BOOL {
    ansi_abc(hdc, first, last, 0, out.cast())
}

pub unsafe extern "win64" fn GetCharABCWidthsFloatW(
    hdc: usize,
    first: u32,
    last: u32,
    out: *mut f32,
) -> BOOL {
    char_abc_widths(hdc, first, last, null(), 0, out.cast())
}

pub unsafe extern "win64" fn GetCharABCWidthsI(
    hdc: usize,
    first: u32,
    count: u32,
    glyphs: *const u16,
    out: *mut u8,
) -> BOOL {
    char_abc_widths(hdc, first, count, glyphs, ABC_INT | ABC_INDICES, out)
}

#[derive(Clone, Copy)]
struct FontScale {
    pixels: i32,
    units: i32,
}

impl FontScale {
    fn logical(self, design: i16) -> i32 {
        gdi_muldiv(design as i32, self.pixels, self.units)
    }

    fn kern(self, design: i16) -> i32 {
        // Include the one-pixel tolerance used by Wine's legacy kern parser.
        let scaled = i64::from(design) * i64::from(self.pixels);
        let bias = i64::from(self.units / 2) + i64::from(self.pixels);
        ((scaled + bias * scaled.signum()) / i64::from(self.units))
            .clamp(i32::MIN as i64, i32::MAX as i64) as i32
    }
}

pub unsafe extern "win64" fn GetCharWidthInfo(hdc: usize, info: *mut i32) -> BOOL {
    if !guest_buffer(info, 3, true) {
        return bad_parameter();
    }
    let Some((font, _)) = text::selected_font(hdc) else {
        return FALSE;
    };
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(face) = native::Face::new(&font) {
        let (Some(hhea), Some(scale)) = (face.table(*b"hhea"), face.scale()) else {
            return FALSE;
        };
        let (Some(left), Some(right)) = (be16(&hhea, 12), be16(&hhea, 14)) else {
            return FALSE;
        };
        info.cast::<[i32; 3]>().write_unaligned([
            scale.logical(left as i16),
            scale.logical(right as i16),
            0,
        ]);
        return TRUE;
    }
    FALSE
}

// A sequence of six-byte big-endian records in each horizontal format-0
// subtable. CoreText exposes both the OpenType and Apple kern headers.
// All extents are checked against the current subtable before iterating.
fn kern_lists(table: &[u8]) -> Option<Vec<&[u8]>> {
    let (apple, count, mut rest) = match be16(table, 0)? {
        0 => (false, be16(table, 2)? as usize, table.get(4..)?),
        1 if be32(table, 0)? == 0x0001_0000 => (true, be32(table, 4)? as usize, table.get(8..)?),
        _ => return None,
    };
    let mut lists = Vec::new();
    for _ in 0..count {
        let flags = be16(rest, 4)?;
        let (size, header, horizontal) = if apple {
            (be32(rest, 0)? as usize, 8, flags == 0)
        } else {
            (be16(rest, 2)? as usize, 6, flags & !8 == 1)
        };
        let data = rest.get(header..size)?;
        rest = rest.get(size..)?;
        if horizontal {
            let n = be16(data, 0)? as usize;
            if n != 0 {
                lists.push(data.get(8..8 + 6 * n)?);
            }
        }
    }
    Some(lists)
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct KernPair {
    first: u16,
    second: u16,
    amount: i32,
}
const _: () = assert!(std::mem::size_of::<KernPair>() == 8);

#[cfg(any(target_os = "macos", target_os = "ios"))]
unsafe fn kerning_pairs(face: &native::Face, ansi_cp: Option<u32>) -> Option<Vec<KernPair>> {
    let table = face.table(*b"kern")?;
    let lists = kern_lists(&table)?;
    if lists.is_empty() {
        return None;
    }
    let scale = face.scale()?;
    // Build the reverse map in ascending character order. A glyph can have
    // several Unicode mappings. ANSI results admit only single-byte codes.
    let units: Vec<u16> = if let Some(cp) = ansi_cp {
        ansi_range(cp, 0, 255)?
    } else {
        (0..=u16::MAX)
            .filter(|c| !(0xd800..=0xdfff).contains(c))
            .collect()
    };
    let mut reverse = vec![None; 65536];
    for (i, glyph) in face.glyphs(&units).into_iter().enumerate() {
        if glyph == 0 {
            continue;
        }
        let code = if ansi_cp.is_some() {
            if matches!(units[i], 0xfffd | 0x1f) || i == b'?' as usize {
                continue;
            }
            i as u16
        } else {
            units[i]
        };
        reverse[glyph as usize].get_or_insert(code);
    }
    let mut pairs = Vec::new();
    for list in lists {
        pairs.try_reserve(list.len() / 6).ok()?;
        for record in list.chunks_exact(6) {
            let Some(first) = reverse[be16(record, 0)? as usize] else {
                continue;
            };
            let Some(second) = reverse[be16(record, 2)? as usize] else {
                continue;
            };
            let amount = scale.kern(be16(record, 4)? as i16);
            pairs.push(KernPair {
                first,
                second,
                amount,
            });
        }
    }
    Some(pairs)
}

unsafe fn get_kerning(hdc: usize, count: u32, out: *mut u8, ansi: bool) -> u32 {
    if count == 0 && !out.is_null() {
        bad_parameter();
        return 0;
    }
    let Some((font, _)) = text::selected_font(hdc) else {
        return 0;
    };
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(face) = native::Face::new(&font) {
        let cp = ansi.then(|| code_page(font.charset));
        let Some(pairs) = kerning_pairs(&face, cp) else {
            return 0;
        };
        if out.is_null() {
            return pairs.len() as u32;
        }
        let n = pairs.len().min(count as usize);
        if !guest_buffer(out.cast::<KernPair>(), n, true) {
            bad_parameter();
            return 0;
        }
        std::ptr::copy_nonoverlapping(pairs.as_ptr().cast::<u8>(), out, n * 8);
        return n as u32;
    }
    0
}

pub unsafe extern "win64" fn GetKerningPairsW(hdc: usize, count: u32, out: *mut u8) -> u32 {
    get_kerning(hdc, count, out, false)
}

pub unsafe extern "win64" fn GetKerningPairsA(hdc: usize, count: u32, out: *mut u8) -> u32 {
    get_kerning(hdc, count, out, true)
}

// The unsuffixed gdi32.spec entry is a direct ANSI forward.
pub use self::GetKerningPairsA as GetKerningPairs;

pub unsafe extern "win64" fn FontIsLinked(hdc: usize) -> BOOL {
    let Some((font, _)) = text::selected_font(hdc) else {
        return FALSE;
    };
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    return native::Face::new(&font).is_some_and(|f| f.linked()) as BOOL;
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    FALSE
}

pub unsafe extern "win64" fn GetFontLanguageInfo(hdc: usize) -> u32 {
    let Some((font, _)) = text::selected_font(hdc) else {
        return GDI_ERROR;
    };
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(face) = native::Face::new(&font) {
        let scripts = if font.charset == DEFAULT_CHARSET {
            0
        } else {
            face.signature()[4]
        };
        let mut result = 0;
        if scripts & 0x003e_0000 != 0 {
            result |= 1; // GCP_DBCS
        }
        if scripts & 0x60 != 0 && GetTextAlign(hdc) & 0x100 != 0 {
            result |= 2; // GCP_REORDER for Hebrew/Arabic with TA_RTLREADING
        }
        if face
            .table(*b"kern")
            .is_some_and(|table| kern_lists(&table).is_some_and(|lists| !lists.is_empty()))
        {
            result |= 8; // GCP_USEKERNING
        }
        if scripts & 0x40 != 0 {
            result |= 16; // GCP_GLYPHSHAPE for Arabic
        }
        return result;
    }
    GDI_ERROR
}

fn put_i32(out: &mut [u8], at: usize, value: i32) {
    out[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

// Serialize fields explicitly, including the A/W character widths, so
// Rust struct padding never becomes observable in a guest byte buffer.
fn write_text_metrics(out: &mut [u8], tm: &TEXTMETRICW, wide: bool) {
    for (i, v) in [
        tm.tmHeight,
        tm.tmAscent,
        tm.tmDescent,
        tm.tmInternalLeading,
        tm.tmExternalLeading,
        tm.tmAveCharWidth,
        tm.tmMaxCharWidth,
        tm.tmWeight,
        tm.tmOverhang,
        tm.tmDigitizedAspectX,
        tm.tmDigitizedAspectY,
    ]
    .into_iter()
    .enumerate()
    {
        put_i32(out, i * 4, v);
    }
    let chars = [
        tm.tmFirstChar,
        tm.tmLastChar,
        tm.tmDefaultChar,
        tm.tmBreakChar,
    ];
    let flags = if wide {
        for (i, ch) in chars.iter().enumerate() {
            out[44 + i * 2..46 + i * 2].copy_from_slice(&ch.to_le_bytes());
        }
        52
    } else {
        out[44..48].copy_from_slice(&chars.map(|ch| ch.min(255) as u8));
        48
    };
    out[flags..flags + 5].copy_from_slice(&[
        tm.tmItalic,
        tm.tmUnderlined,
        tm.tmStruckOut,
        tm.tmPitchAndFamily,
        tm.tmCharSet,
    ]);
}

unsafe fn outline_metrics(hdc: usize, size: u32, out: *mut u8, wide: bool) -> u32 {
    let Some((font, _)) = text::selected_font(hdc) else {
        return 0;
    };
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(face) = native::Face::new(&font) {
        let mut metrics = TEXTMETRICW::default();
        if GetTextMetricsW(hdc, &mut metrics) == FALSE {
            return 0;
        }
        let Some(mut data) = face.outline(&metrics, wide) else {
            return 0;
        };
        if out.is_null() {
            return data.len() as u32;
        }
        let copied = data.len().min(size as usize);
        if !guest_buffer(out, copied, true) {
            bad_parameter();
            return 0;
        }
        // NtGdiGetOutlineTextMetricsInternalW returns a prefix of the full
        // record. The ANSI wrapper adjusts otmSize and removes absent names.
        if !wide && copied < data.len() {
            put_i32(&mut data, 0, copied as i32);
            for at in [200, 208, 216, 224] {
                let offset = usize::from_le_bytes(data[at..at + 8].try_into().unwrap());
                if offset >= copied {
                    data[at..at + 8].fill(0);
                }
            }
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), out, copied);
        return copied as u32;
    }
    0
}

pub unsafe extern "win64" fn GetOutlineTextMetricsA(hdc: usize, size: u32, out: *mut u8) -> u32 {
    outline_metrics(hdc, size, out, false)
}

pub unsafe extern "win64" fn GetOutlineTextMetricsW(hdc: usize, size: u32, out: *mut u8) -> u32 {
    outline_metrics(hdc, size, out, true)
}

struct EnumFace {
    names: [String; 4],
    tm: TEXTMETRICW,
    signature: [u32; 6],
    metrics: [u32; 4],
    kind: u32,
}

// ntgdi.h font_enum_entry = DWORD + ENUMLOGFONTEXW + NEWTEXTMETRICEXW.
// ANSI callbacks use the shorter prefixes of the two independent buffers.
#[repr(C)]
struct EnumRecord {
    kind: u32,
    log: [u8; 348],
    metrics: [u8; 100],
}
const _: () = assert!(std::mem::size_of::<EnumRecord>() == 452);

fn script_name(index: u16) -> &'static str {
    match index {
        0 => "Western",
        1 => "Central European",
        2 => "Cyrillic",
        3 => "Greek",
        4 => "Turkish",
        5 => "Hebrew",
        6 => "Arabic",
        7 => "Baltic",
        8 => "Vietnamese",
        16 => "Thai",
        17 => "Japanese",
        18 => "CHINESE_GB2312",
        19 => "Hangul",
        20 => "CHINESE_BIG5",
        21 => "Hangul(Johab)",
        31 => "Symbol",
        32 => "OEM/DOS",
        33 => "Other",
        _ => "",
    }
}

fn write_name(out: &mut [u8], name: &str, wide: bool) {
    // The destination is zero-initialized. Keep space for the terminator
    // and truncate only at a complete encoded scalar.
    let mut used = 0;
    for ch in name.chars() {
        if wide {
            let bytes = 2 * ch.len_utf16();
            if used + bytes + 2 > out.len() {
                break;
            }
            for unit in ch.encode_utf16(&mut [0; 2]) {
                out[used..used + 2].copy_from_slice(&unit.to_le_bytes());
                used += 2;
            }
        } else {
            let bytes = ch.len_utf8();
            if used + bytes + 1 > out.len() {
                break;
            }
            out[used..used + bytes].copy_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
            used += bytes;
        }
    }
}

impl EnumFace {
    fn record(&self, charset: u8, script: u16, wide: bool, nt: bool) -> EnumRecord {
        let mut entry = EnumRecord {
            kind: self.kind,
            log: [0; 348],
            metrics: [0; 100],
        };
        let tm = TEXTMETRICW {
            tmCharSet: charset,
            ..self.tm
        };
        let log = &mut entry.log;
        put_i32(log, 0, tm.tmHeight);
        put_i32(log, 4, tm.tmAveCharWidth);
        put_i32(log, 16, tm.tmWeight);
        log[20..28].copy_from_slice(&[
            tm.tmItalic,
            tm.tmUnderlined,
            tm.tmStruckOut,
            charset,
            3,
            2,
            1, // OUT_STROKE_PRECIS, CLIP_STROKE_PRECIS, DRAFT_QUALITY
            (tm.tmPitchAndFamily & 0xf1) + 1,
        ]);
        let (full, style, language, end, ext) = if wide {
            (92, 220, 284, 348, 60)
        } else {
            (60, 124, 156, 188, 56)
        };
        write_name(&mut log[28..full], &self.names[0], wide);
        write_name(&mut log[full..style], &self.names[1], wide);
        write_name(&mut log[style..language], &self.names[2], wide);
        if nt {
            log[language..language + 2].copy_from_slice(&script.to_le_bytes());
        } else {
            write_name(&mut log[language..end], script_name(script), wide);
        }
        write_text_metrics(&mut entry.metrics, &tm, wide);
        for (i, value) in self.metrics.iter().chain(&self.signature).enumerate() {
            put_i32(&mut entry.metrics, ext + i * 4, *value as i32);
        }
        entry
    }
}

unsafe fn read_name(name: *const u8, count: usize, wide: bool) -> Option<String> {
    let mut units = Vec::new();
    for i in 0..count {
        let ch = if wide {
            let p = name.cast::<u16>().wrapping_add(i);
            if !guest_buffer(p, 1, false) {
                return None;
            }
            p.read_unaligned()
        } else {
            let p = name.wrapping_add(i);
            if !guest_buffer(p, 1, false) {
                return None;
            }
            p.read() as u16
        };
        if ch == 0 {
            break;
        }
        units.push(ch);
    }
    if wide {
        Some(String::from_utf16_lossy(&units))
    } else {
        let bytes: Vec<u8> = units.into_iter().map(|c| c as u8).collect();
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
}

unsafe fn walk_fonts(
    hdc: usize,
    family: &str,
    charset: u32,
    mut visit: impl FnMut(&EnumFace, u8, u16) -> bool,
) -> bool {
    let mut tm = TEXTMETRICW::default();
    if GetTextMetricsW(hdc, &mut tm) == FALSE {
        return false;
    }
    let acp = crate::kernel32::string::GetACP();
    let mut ordered = CHARSETS.to_vec();
    if !matches!(acp, 874 | 1255 | 1256) {
        ordered.sort_by_key(|&(_, code, _)| code != acp);
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    return native::walk_faces(family, tm.tmDigitizedAspectX, |face| {
        let bits = face.signature[4];
        let mut recognized = false;
        for &(cs, _, mask) in &ordered {
            if bits & mask == 0 {
                continue;
            }
            recognized = true;
            if (charset == DEFAULT_CHARSET as u32 || charset == cs as u32)
                && !visit(face, cs, mask.trailing_zeros() as u16)
            {
                return false;
            }
        }
        if !recognized {
            let (cs, script) = if bits == 0 {
                (OEM_CHARSET, 32)
            } else {
                (DEFAULT_CHARSET, 33)
            };
            if charset == DEFAULT_CHARSET as u32 || charset == cs as u32 {
                return visit(face, cs, script);
            }
        }
        true
    });
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    false
}

/// Enumerate the same registered faces and charsets as EnumFontFamiliesEx
/// without constructing guest callback records. Return false from the visitor
/// to stop the native walk as soon as the required family is found.
pub(in crate::misc) unsafe fn walk_font_families(
    hdc: usize,
    charset: u32,
    mut visit: impl FnMut(&str, u8) -> bool,
) -> bool {
    walk_fonts(hdc, "", charset, |face, cs, _| visit(&face.names[0], cs))
}

unsafe fn enum_fonts(
    hdc: usize,
    filter: *const u8,
    callback: usize,
    param: isize,
    wide: bool,
    extended: bool,
    flags: u32,
) -> i32 {
    if callback == 0 || flags != 0 {
        return bad_parameter();
    }
    let mut charset = DEFAULT_CHARSET;
    let mut family = String::new();
    if !filter.is_null() {
        let name = if extended {
            if !guest_buffer(filter, if wide { 92 } else { 60 }, false) {
                return bad_parameter();
            }
            charset = filter.add(23).read();
            filter.add(28)
        } else {
            filter
        };
        let Some(value) = read_name(name, 31, wide) else {
            return bad_parameter();
        };
        if !extended && value.is_empty() {
            return 1;
        }
        family = value;
    }
    let mut ret = 1;
    let ok = walk_fonts(hdc, &family, charset as u32, |face, cs, script| {
        let mut entry = face.record(cs, script, wide, false);
        ret = crate::call_guest8(
            callback,
            entry.log.as_mut_ptr() as u64,
            entry.metrics.as_mut_ptr() as u64,
            entry.kind as u64,
            param as u64,
            0,
            0,
            0,
            0,
        ) as i32;
        ret != 0
    });
    if ok {
        ret
    } else {
        0
    }
}

pub unsafe extern "win64" fn EnumFontFamiliesExW(
    hdc: usize,
    logfont: *const u8,
    callback: usize,
    param: isize,
    flags: u32,
) -> i32 {
    enum_fonts(hdc, logfont, callback, param, true, true, flags)
}

pub unsafe extern "win64" fn EnumFontFamiliesExA(
    hdc: usize,
    logfont: *const u8,
    callback: usize,
    param: isize,
    flags: u32,
) -> i32 {
    enum_fonts(hdc, logfont, callback, param, false, true, flags)
}

pub unsafe extern "win64" fn EnumFontFamiliesW(
    hdc: usize,
    family: *const u16,
    callback: usize,
    param: isize,
) -> i32 {
    enum_fonts(hdc, family.cast(), callback, param, true, false, 0)
}

pub unsafe extern "win64" fn EnumFontFamiliesA(
    hdc: usize,
    family: *const u8,
    callback: usize,
    param: isize,
) -> i32 {
    enum_fonts(hdc, family, callback, param, false, false, 0)
}

// Wine's EnumFonts calls the matching EnumFontFamilies without modifying
// any arguments, including the callback and the pointer-sized LPARAM.
pub use self::EnumFontFamiliesA as EnumFontsA;
pub use self::EnumFontFamiliesW as EnumFontsW;

pub(in crate::misc) unsafe fn enum_font_records(
    hdc: usize,
    name_len: u32,
    name: *const u16,
    charset: u32,
    size: *mut u32,
    buffer: *mut u8,
) -> BOOL {
    if name_len > 32 || !guest_buffer(size, 1, false) || !guest_buffer(size, 1, true) {
        return bad_parameter();
    }
    let Some(family) = read_name(name.cast(), name_len as usize, true) else {
        return bad_parameter();
    };
    let capacity = if buffer.is_null() {
        0
    } else {
        size.read_unaligned() as usize
    };
    let mut needed = 0usize;
    let mut valid = true;
    let ok = walk_fonts(hdc, &family, charset, |face, cs, script| {
        let bytes = std::mem::size_of::<EnumRecord>();
        if needed > u32::MAX as usize - bytes {
            valid = false;
            return false;
        }
        if needed + bytes <= capacity {
            let dst = buffer.wrapping_add(needed).cast::<EnumRecord>();
            if !guest_buffer(dst, 1, true) {
                valid = false;
                return false;
            }
            dst.write_unaligned(face.record(cs, script, true, true));
        }
        needed += bytes;
        true
    });
    if !ok {
        return FALSE;
    }
    if !valid {
        return bad_parameter();
    }
    size.write_unaligned(needed as u32);
    (buffer.is_null() || needed <= capacity) as BOOL
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GlyphMetrics {
    width: u32,
    height: u32,
    left: i32,
    top: i32,
    cell_x: i16,
    cell_y: i16,
}
const _: () = assert!(std::mem::size_of::<GlyphMetrics>() == 20);

impl GlyphMetrics {
    fn new([x, y, w, h]: [f64; 4], advance: f64, [a, b, c, d, _, _]: [f64; 6]) -> Option<Self> {
        let (mut left, mut right) = (f64::INFINITY, f64::NEG_INFINITY);
        let (mut bottom, mut top) = (f64::INFINITY, f64::NEG_INFINITY);
        for x in [x, x + w] {
            for y in [y, y + h] {
                let (u, v) = (a * x + c * y, b * x + d * y);
                if !u.is_finite()
                    || !v.is_finite()
                    || u.abs() > i32::MAX as f64
                    || v.abs() > i32::MAX as f64
                {
                    return None;
                }
                left = left.min(u.floor());
                right = right.max(u.ceil());
                bottom = bottom.min(v.floor());
                top = top.max(v.ceil());
            }
        }
        Some(Self {
            width: (right - left).max(1.0) as u32,
            height: (top - bottom).max(1.0) as u32,
            left: left as i32,
            top: top as i32,
            cell_x: i16::try_from((a * advance).round() as i32).ok()?,
            cell_y: i16::try_from((-b * advance).round() as i32).ok()?,
        })
    }
}

// Text path recording follows Wine 12.0-rc2 dlls/win32u/path.c.
// Copyright 1997-1998 Martin Boehme, 1999 Huw D M Davies,
// 2005 Dmitry Timoshkov, 2011 Alexandre Julliard. LGPL-2.1-or-later.
// Stage the entire call before changing the DC, so a missing outline
// cannot leave a partial path or an advanced current point.
#[derive(Default)]
struct GlyphPath {
    points: Vec<POINT>,
    types: Vec<u8>,
    current: [f64; 2],
    start: Option<usize>,
    error: Option<u32>,
}

trait SegmentBuilder {
    fn segment(&mut self, kind: i32, points: &[[f64; 2]]);
}

fn elevate_quadratic(start: [f64; 2], control: [f64; 2], end: [f64; 2]) -> [[f64; 2]; 3] {
    let cubic = |p: [f64; 2]| {
        [
            (p[0] + 2.0 * control[0]) / 3.0,
            (p[1] + 2.0 * control[1]) / 3.0,
        ]
    };
    [cubic(start), cubic(end), end]
}

impl GlyphPath {
    fn point(&mut self, p: [f64; 2], kind: u8) -> Result<(), u32> {
        if self.points.len() == super::path::MAX_RECORDS
            || self.points.try_reserve(1).is_err()
            || self.types.try_reserve(1).is_err()
        {
            return Err(crate::types::err::ERROR_NOT_ENOUGH_MEMORY);
        }
        if !p
            .iter()
            .all(|&v| (i32::MIN as f64..=i32::MAX as f64).contains(&v))
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        self.current = p;
        self.points.push(POINT {
            x: gdi_round(p[0]),
            y: gdi_round(p[1]),
        });
        self.types.push(kind);
        Ok(())
    }

    fn close(&mut self) {
        if let Some(start) = self.start.take() {
            if start + 1 == self.points.len() {
                self.points.pop();
                self.types.pop();
            } else if let Some(last) = self.types.last_mut() {
                *last |= 1; // PT_CLOSEFIGURE
            }
        }
    }

    fn push(&mut self, kind: i32, points: &[[f64; 2]]) -> Result<(), u32> {
        match (kind, points) {
            (0, &[start]) => {
                self.close();
                self.start = Some(self.points.len());
                self.point(start, 6) // PT_MOVETO
            }
            (1, &[end]) if self.start.is_some() => self.point(end, 2), // PT_LINETO
            (2, &[control, end]) if self.start.is_some() => {
                self.push(3, &elevate_quadratic(self.current, control, end))
            }
            (3, &[a, b, end]) if self.start.is_some() => {
                self.point(a, 4)?; // PT_BEZIERTO
                self.point(b, 4)?;
                self.point(end, 4)
            }
            (4, _) => {
                self.close();
                Ok(())
            }
            _ => Err(crate::types::err::ERROR_NOT_SUPPORTED),
        }
    }

    // OPAQUE text adds the character cells to the path. With ALTERNATE
    // filling this subtracts each ink contour from its cell.
    fn cell(&mut self, corners: [POINT; 4]) -> Result<(), u32> {
        for (i, p) in corners.into_iter().enumerate() {
            self.push(if i == 0 { 0 } else { 1 }, &[[p.x as f64, p.y as f64]])?;
        }
        self.close();
        Ok(())
    }
}

impl SegmentBuilder for GlyphPath {
    fn segment(&mut self, kind: i32, points: &[[f64; 2]]) {
        if self.error.is_none() {
            self.error = self.push(kind, points).err();
        }
    }
}

impl SegmentBuilder for Contours {
    fn segment(&mut self, kind: i32, points: &[[f64; 2]]) {
        if self.valid {
            self.valid = self.push(kind, points).is_some();
        }
    }
}

// Each contour is a TTPOLYGONHEADER followed by variable-length
// TTPOLYCURVEs. FIXED stores the fractional word before the signed integer.
struct Contours {
    data: Vec<u8>,
    start: Option<usize>,
    current: [f64; 2],
    bezier: bool,
    valid: bool,
}

impl Contours {
    fn new(bezier: bool) -> Self {
        Self {
            data: Vec::new(),
            start: None,
            current: [0.0; 2],
            bezier,
            valid: true,
        }
    }

    fn point(&mut self, point: [f64; 2]) -> Option<()> {
        for coord in point {
            let raw = (coord * 65536.0).round();
            if !(i32::MIN as f64..=i32::MAX as f64).contains(&raw) {
                return None;
            }
            self.data.extend_from_slice(&(raw as i32).to_le_bytes());
        }
        self.current = point;
        Some(())
    }

    fn close(&mut self) -> Option<()> {
        if let Some(start) = self.start.take() {
            let len = u32::try_from(self.data.len() - start).ok()?;
            if len == 16 {
                self.data.truncate(start);
            } else {
                self.data[start..start + 4].copy_from_slice(&len.to_le_bytes());
            }
        }
        Some(())
    }

    fn push(&mut self, kind: i32, points: &[[f64; 2]]) -> Option<()> {
        self.data.try_reserve(28).ok()?;
        match (kind, points) {
            (0, &[start]) => {
                self.close()?;
                self.start = Some(self.data.len());
                self.data.extend_from_slice(&0u32.to_le_bytes());
                self.data.extend_from_slice(&24u32.to_le_bytes()); // TT_POLYGON_TYPE
                self.point(start)
            }
            (4, _) => self.close(),
            (2, &[control, end]) if self.bezier => {
                // Elevate the quadratic to a cubic with identical geometry.
                self.push(3, &elevate_quadratic(self.current, control, end))
            }
            (1..=3, _) if self.start.is_some() && kind as usize == points.len() => {
                self.data.extend_from_slice(&(kind as u16).to_le_bytes());
                self.data
                    .extend_from_slice(&(points.len() as u16).to_le_bytes());
                for point in points {
                    self.point(*point)?;
                }
                Some(())
            }
            _ => None,
        }
    }

    fn finish(mut self) -> Option<Vec<u8>> {
        self.close()?;
        self.valid.then_some(self.data)
    }
}

fn glyph_transform(font: &FontData, world: XFORM, graphics: i32, mat: [i32; 4]) -> [f64; 6] {
    let [a, b, c, d] = mat.map(|n| n as f64 / 65536.0);
    let angle = if graphics == GM_COMPATIBLE {
        font.escapement
    } else {
        font.orientation
    };
    let (sin, cos) = ((angle % 3600) as f64 / 10.0).to_radians().sin_cos();
    // CoreText and MAT2 use an upward Y axis. Device coordinates point
    // down, so flip the two off-axis terms of the DC matrix.
    // In compatible mode a negative viewport scale reverses the advance
    // direction in logical coordinates, leaving the glyph upright.
    let scale = |v: f32| {
        if graphics == GM_COMPATIBLE {
            v.abs() as f64
        } else {
            v as f64
        }
    };
    let map = |x: f64, y: f64| {
        let u = scale(world.eM11) * x - world.eM21 as f64 * y;
        let v = scale(world.eM22) * y - world.eM12 as f64 * x;
        [a * u + c * v, b * u + d * v]
    };
    let [xx, xy] = map(cos, sin);
    let [yx, yy] = map(-sin, cos);
    [xx, xy, yx, yy, 0.0, 0.0]
}

pub(super) unsafe fn text_path(
    dc: &DcState,
    font: &FontData,
    origin: POINT,
    positions: &[POINT],
    units: &[u16],
    indexed: bool,
    normal: [f64; 2],
) -> Result<(Vec<POINT>, Vec<u8>), u32> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let Some(face) = native::Face::new(font) else {
            return Err(crate::types::err::ERROR_NOT_SUPPORTED);
        };
        let mapped;
        let glyphs = if indexed {
            units
        } else {
            mapped = face.glyphs(units);
            &mapped
        };
        let height = font_height(font);
        let ascent = face.ascent(height);
        let offset = match dc.text_align & 24 {
            8 => ascent - height, // TA_BOTTOM
            24 => 0,              // TA_BASELINE
            _ => ascent,
        };
        let point = |i: usize, dy: i32| {
            let p = positions[i];
            dc.device_point(POINT {
                x: origin
                    .x
                    .saturating_add(p.x)
                    .saturating_add(gdi_round(normal[0] * dy as f64)),
                y: origin
                    .y
                    .saturating_add(p.y)
                    .saturating_add(gdi_round(normal[1] * dy as f64)),
            })
        };
        let [xx, xy, yx, yy, _, _] = glyph_transform(
            font,
            dc.world_to_vport,
            dc.graphics_mode,
            [65536, 0, 0, 65536],
        );
        if ![xx, xy, yx, yy].iter().all(|n| n.is_finite()) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let mut output = GlyphPath::default();
        let mut i = 0;
        while i < units.len() {
            let paired = !indexed
                && (0xd800..=0xdbff).contains(&units[i])
                && units
                    .get(i + 1)
                    .is_some_and(|u| (0xdc00..=0xdfff).contains(u));
            let end = i + if paired { 2 } else { 1 };
            if dc.bk_mode == 2 {
                let top = offset - ascent;
                let bottom = top + height;
                output.cell([
                    point(i, top),
                    point(i, bottom),
                    point(end, bottom),
                    point(end, top),
                ])?;
            }
            // CoreText coordinates are upward from the baseline. GDI's
            // device path is downward and already contains the DC mapping.
            let p = point(i, offset);
            let transform = [xx, -xy, yx, -yy, p.x as f64, p.y as f64];
            face.append_glyph_path(glyphs[i], transform, &mut output)?;
            i = end;
        }
        return Ok((output.points, output.types));
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    Err(crate::types::err::ERROR_NOT_SUPPORTED)
}

pub unsafe extern "win64" fn GetGlyphOutlineW(
    hdc: usize,
    code: u32,
    format: u32,
    metrics: *mut u8,
    size: u32,
    buffer: *mut u8,
    matrix: *const i32,
) -> u32 {
    glyph_outline_w(hdc, code, format, metrics, size, buffer, matrix, false)
}

pub(crate) unsafe fn glyph_outline_w(
    hdc: usize,
    code: u32,
    format: u32,
    metrics: *mut u8,
    size: u32,
    buffer: *mut u8,
    matrix: *const i32,
    ignore_rotation: bool,
) -> u32 {
    // A null MAT2 returns GDI_ERROR without changing the caller's last error.
    if !guest_buffer(matrix, 4, false) || !guest_buffer(metrics.cast::<GlyphMetrics>(), 1, true) {
        return GDI_ERROR;
    }
    let (mut font, world, graphics) = {
        let m = objs().lock().unwrap();
        let Some(Obj::Dc(dc)) = m.get(&hdc) else {
            crate::teb::set_last_error(ERROR_INVALID_HANDLE);
            return GDI_ERROR;
        };
        (
            resolve_font(&m, dc.font),
            dc.world_to_vport,
            dc.graphics_mode,
        )
    };
    if ignore_rotation {
        font.escapement = 0;
        font.orientation = 0;
    }
    let transform = glyph_transform(
        &font,
        world,
        graphics,
        matrix.cast::<[i32; 4]>().read_unaligned(),
    );
    if !transform.iter().all(|v| v.is_finite()) {
        return GDI_ERROR;
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if let Some(face) = native::Face::new(&font) {
        if let Some((gm, result)) = face.glyph_outline(code as u16, format, transform, buffer, size)
        {
            metrics.cast::<GlyphMetrics>().write_unaligned(gm);
            return result;
        }
    }
    GDI_ERROR
}

pub unsafe extern "win64" fn GetGlyphOutlineA(
    hdc: usize,
    code: u32,
    format: u32,
    metrics: *mut u8,
    size: u32,
    buffer: *mut u8,
    matrix: *const i32,
) -> u32 {
    glyph_outline_a(hdc, code, format, metrics, size, buffer, matrix, false)
}

// The WOW compatibility entry uses the ANSI code page but requests a
// glyph independent of the selected LOGFONT escapement and orientation.
pub unsafe extern "win64" fn GetGlyphOutlineWow(
    hdc: usize,
    code: u32,
    format: u32,
    metrics: *mut u8,
    size: u32,
    buffer: *mut u8,
    matrix: *const i32,
) -> u32 {
    glyph_outline_a(hdc, code, format, metrics, size, buffer, matrix, true)
}

unsafe fn glyph_outline_a(
    hdc: usize,
    code: u32,
    format: u32,
    metrics: *mut u8,
    size: u32,
    buffer: *mut u8,
    matrix: *const i32,
    ignore_rotation: bool,
) -> u32 {
    if matrix.is_null() {
        return GDI_ERROR;
    }
    let code = if format & 0x80 == 0 {
        let cp = GdiGetCodePage(hdc);
        let lead = crate::kernel32::string::IsDBCSLeadByteEx(cp, (code >> 8) as u8) != FALSE;
        let c = code & if lead { 0xffff } else { 0xff };
        let Some(chars) = ansi_range(cp, c, c) else {
            return GDI_ERROR;
        };
        chars[0] as u32
    } else {
        code
    };
    glyph_outline_w(hdc, code, format, metrics, size, buffer, matrix, ignore_rotation)
}

pub use self::GetGlyphOutlineA as GetGlyphOutline;

mod tracking;
pub use self::tracking::{AddFontResourceTracking, RemoveFontResourceTracking, UnloadNetworkFonts};

mod etm;
pub use self::etm::GetETM;

// ANSI text calls use the selected font's code page. CP_SYMBOL's 0x20
// through 0xff map to corresponding private-use code points.
pub(super) unsafe fn decode_text(cp: u32, bytes: &[u8]) -> Result<Vec<u16>, u32> {
    match cp {
        42 => Ok(bytes
            .iter()
            .map(|&b| {
                if b < 32 {
                    u16::from(b)
                } else {
                    0xf000 | u16::from(b)
                }
            })
            .collect()),
        1252 => Ok(bytes.iter().map(|&b| text::ansi_char(b) as u16).collect()),
        _ => crate::kernel32::string::mb_to_wide(cp, 0, bytes),
    }
}

unsafe fn encode_text(cp: u32, units: &[u16]) -> Result<Vec<u8>, u32> {
    if cp == 42 {
        return units
            .iter()
            .map(|&c| match c {
                0..=31 | 0xf020..=0xf0ff => Ok(c as u8),
                _ => Err(ERROR_INVALID_PARAMETER),
            })
            .collect();
    }
    crate::kernel32::string::wide_to_mb(cp, 0, units, None).map(|v| v.0)
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Placement {
    size: u32,
    output: *mut u8,
    order: *mut u32,
    dx: *mut i32,
    caret: *mut i32,
    classes: *mut u8,
    glyphs: *mut u16,
    count: u32,
    max_fit: i32,
}
const _: () = assert!(std::mem::size_of::<Placement>() == 64);

struct PlacementClusters {
    // Logical character offset and glyph offset, with a terminal pair.
    boundaries: Vec<(usize, usize)>,
    owner: Vec<usize>,
}

impl PlacementClusters {
    fn new(indices: &[usize], glyphs: usize) -> Option<Self> {
        if indices.is_empty() != (glyphs == 0)
            || indices.first().is_some_and(|&g| g != 0)
            || indices.last().is_some_and(|&g| g >= glyphs)
            || !indices.is_sorted()
        {
            return None;
        }
        let mut boundaries = Vec::new();
        let mut owner = Vec::with_capacity(glyphs);
        for (i, &g) in indices.iter().enumerate() {
            if i == 0 || indices[i - 1] != g {
                owner.resize(g, boundaries.len().saturating_sub(1));
                boundaries.push((i, g));
            }
        }
        owner.resize(glyphs, boundaries.len().saturating_sub(1));
        boundaries.push((indices.len(), glyphs));
        Some(Self { boundaries, owner })
    }

    fn fit(&self, fitted: usize, capacity: usize) -> (usize, usize) {
        let end =
            self.boundaries[..=fitted].partition_point(|&(i, g)| i <= capacity && g <= capacity);
        self.boundaries[end - 1]
    }
}

const GCP_DBCS: u32 = 1;
const GCP_REORDER: u32 = 2;
const GCP_USEKERNING: u32 = 8;
const GCP_GLYPHSHAPE: u32 = 0x10;
const GCP_LIGATE: u32 = 0x20;
const GCP_DIACRITIC: u32 = 0x100;
const GCP_JUSTIFY: u32 = 0x10000;
const GCP_CLASSIN: u32 = 0x80000;
const GCP_MAXEXTENT: u32 = 0x100000;
const GCP_DISPLAYZWG: u32 = 0x400000;
const GCP_SYMSWAPOFF: u32 = 0x800000;
const GCP_NUMERICOVERRIDE: u32 = 0x1000000;
const GCP_NEUTRALOVERRIDE: u32 = 0x2000000;
const GCP_NUMERICSLATIN: u32 = 0x4000000;
const GCP_NUMERICSLOCAL: u32 = 0x8000000;

// Return logical UTF-16 indices in visual order and the direction of
// each run. The caret for an RTL character belongs on its right edge.
pub(super) unsafe fn visual_order(
    units: &[u16],
    reorder: bool,
    paragraph_rtl: bool,
) -> Option<Vec<(usize, bool)>> {
    use crate::misc::icu;
    if !reorder || units.is_empty() {
        return Some((0..units.len()).map(|i| (i, false)).collect());
    }
    let bidi = icu::ubidi_open();
    if bidi.is_null() {
        return None;
    }
    let mut error = 0;
    icu::ubidi_setPara(
        bidi,
        units.as_ptr(),
        units.len() as i32,
        paragraph_rtl as u8,
        null_mut(),
        &mut error,
    );
    let runs = icu::ubidi_countRuns(bidi, &mut error);
    let mut order = Vec::with_capacity(units.len());
    for i in 0..runs {
        let (mut start, mut length) = (0, 0);
        let rtl = icu::ubidi_getVisualRun(bidi, i, &mut start, &mut length) == 1;
        if start < 0 || length <= 0 || (start as usize + length as usize) > units.len() {
            break;
        }
        let start = start as usize;
        let mut end = start + length as usize;
        if rtl {
            while end > start {
                end -= 1;
                // Do not reverse the halves of a supplementary character.
                if end > start
                    && (0xdc00..=0xdfff).contains(&units[end])
                    && (0xd800..=0xdbff).contains(&units[end - 1])
                {
                    order.push((end - 1, true));
                    order.push((end, true));
                    end -= 1;
                } else {
                    order.push((end, true));
                }
            }
        } else {
            order.extend((start..end).map(|j| (j, false)));
        }
    }
    icu::ubidi_close(bidi);
    (error <= 0 && order.len() == units.len()).then_some(order)
}

unsafe fn placement_class(unit: u16, rtl: bool) -> u8 {
    // ICU UCharDirection -> GCPCLASS_* output classifications.
    match crate::misc::icu::u_charDirection(unit as i32) {
        1 => 2,  // R
        13 => 3, // AL
        5 => 5,  // AN
        2 => 6,  // EN
        0 => 1,  // L
        _ if rtl => 2,
        _ => 1,
    }
}

// Use representative characters for explicit GCPCLASS input. ICU sees
// the requested directional classes while all returned strings and
// glyphs are still drawn from the original text.
unsafe fn placement_order(
    units: &[u16],
    preset: &[u8],
    flags: u32,
    rtl: bool,
) -> Option<Vec<(usize, bool)>> {
    if flags & GCP_REORDER == 0 {
        return visual_order(units, false, rtl);
    }
    let boundary = preset.first().copied().unwrap_or(0);
    let mut proxy = Vec::with_capacity(units.len() + 2);
    let direction = |right: bool| if right { 0x05d0 } else { 0x0041 };
    if boundary & 0xc0 != 0 {
        proxy.push(direction(boundary & 0x40 != 0));
    }
    let start = proxy.len();
    for (i, &unit) in units.iter().enumerate() {
        let forced = preset.get(i).copied().unwrap_or(0) & 15;
        let c = match forced {
            1 => 0x0041,
            2 => 0x05d0,
            3 => 0x0628,
            4 => 0x0021,
            5 => 0x0661,
            6 => 0x0031,
            7 => 0x0024,
            8 => 0x002b,
            9 => 0x002c,
            _ => match crate::misc::icu::u_charDirection(unit as i32) {
                2 | 5 if flags & GCP_NUMERICOVERRIDE != 0 => direction(rtl),
                3 | 4 | 6 | 7 | 8 | 9 | 10 if flags & GCP_NEUTRALOVERRIDE != 0 => direction(rtl),
                _ => unit,
            },
        };
        proxy.push(if (0xd800..=0xdfff).contains(&unit) {
            unit
        } else {
            c
        });
    }
    if boundary & 0x30 != 0 {
        proxy.push(direction(boundary & 0x10 != 0));
    }
    if proxy.len() > i32::MAX as usize {
        return None;
    }
    let mut order = visual_order(&proxy, true, rtl)?;
    order.retain(|&(i, _)| (start..start + units.len()).contains(&i));
    for (i, _) in &mut order {
        *i -= start;
    }
    Some(order)
}

fn map_digits(units: &mut [u16], charset: u8, flags: u32) {
    if flags & (GCP_NUMERICSLATIN | GCP_NUMERICSLOCAL) == 0 {
        return;
    }
    let base = if flags & GCP_NUMERICSLATIN != 0 {
        0x30
    } else if charset == 222 || units.iter().any(|u| (0xe00..=0xe7f).contains(u)) {
        0x0e50
    } else if units.iter().any(|u| (0x6f0..=0x6f9).contains(u)) {
        0x6f0
    } else if charset == 178 || units.iter().any(|u| (0x600..=0x6ff).contains(u)) {
        0x660
    } else {
        return;
    };
    for ch in units {
        let value = match *ch {
            0x30..=0x39 => *ch - 0x30,
            0x660..=0x669 => *ch - 0x660,
            0x6f0..=0x6f9 => *ch - 0x6f0,
            0xe50..=0xe59 => *ch - 0xe50,
            _ => continue,
        };
        *ch = base + value;
    }
}

unsafe fn character_placement(
    hdc: usize,
    input: *const u8,
    count: i32,
    max_extent: i32,
    result: *mut u8,
    flags: u32,
    wide: bool,
) -> u32 {
    if count == 0 {
        return 0;
    }
    let results = result.cast::<Placement>();
    if count < 0
        || !guest_buffer(input, count as usize * if wide { 2 } else { 1 }, false)
        || (!results.is_null()
            && (!guest_buffer(results, 1, true) || results.cast::<u32>().read_unaligned() != 64))
        || (flags & GCP_JUSTIFY != 0 && flags & GCP_MAXEXTENT == 0)
    {
        bad_parameter();
        return 0;
    }
    if flags & (GCP_NUMERICSLATIN | GCP_NUMERICSLOCAL) == GCP_NUMERICSLATIN | GCP_NUMERICSLOCAL {
        bad_parameter();
        return 0;
    }
    if flags
        & !(GCP_DBCS
            | GCP_REORDER
            | GCP_USEKERNING
            | GCP_GLYPHSHAPE
            | GCP_LIGATE
            | GCP_DIACRITIC
            | GCP_JUSTIFY
            | GCP_CLASSIN
            | GCP_MAXEXTENT
            | GCP_DISPLAYZWG
            | GCP_SYMSWAPOFF
            | GCP_NUMERICOVERRIDE
            | GCP_NEUTRALOVERRIDE
            | GCP_NUMERICSLATIN
            | GCP_NUMERICSLOCAL)
        != 0
    {
        log::warn!("gdi32: GetCharacterPlacement unsupported flags {flags:#x}");
        crate::teb::set_last_error(crate::types::err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    let Some((font, extra, mut spacing)) = text::selected_layout(hdc) else {
        return 0;
    };
    let cp = code_page(font.charset);
    let mut units: Vec<u16> = if wide {
        (0..count as usize)
            .map(|i| input.cast::<u16>().add(i).read_unaligned())
            .collect()
    } else {
        match decode_text(cp, std::slice::from_raw_parts(input, count as usize)) {
            Ok(units) => units,
            Err(e) => {
                crate::teb::set_last_error(e);
                return 0;
            }
        }
    };
    if units.is_empty() || units.len() > i32::MAX as usize {
        return 0;
    }
    let mut preset = Vec::new();
    let mut links = 0u16;
    if !results.is_null() {
        let r = results.read_unaligned();
        if flags & GCP_CLASSIN != 0 && !r.classes.is_null() {
            let len = units.len().min(r.count as usize);
            if !guest_buffer(r.classes, len, false) {
                bad_parameter();
                return 0;
            }
            preset.extend_from_slice(std::slice::from_raw_parts(r.classes, len));
            for (index, &class) in preset.iter().enumerate() {
                if class & 15 > 9
                    || (index > 0 && class & 0xf0 != 0)
                    || class & 0xc0 == 0xc0
                    || class & 0x30 == 0x30
                {
                    bad_parameter();
                    return 0;
                }
            }
        }
        if flags & (GCP_GLYPHSHAPE | GCP_LIGATE) != 0 && !r.glyphs.is_null() && r.count != 0 {
            if !guest_buffer(r.glyphs, 1, false) {
                bad_parameter();
                return 0;
            }
            links = r.glyphs.read_unaligned();
        }
    }
    map_digits(&mut units, font.charset, flags);
    let paragraph_rtl = GetTextAlign(hdc) & 0x100 != 0;
    let Some(mut order) = placement_order(&units, &preset, flags, paragraph_rtl) else {
        log::warn!("gdi32: GetCharacterPlacement could not resolve the requested bidi order");
        crate::teb::set_last_error(crate::types::err::ERROR_NOT_SUPPORTED);
        return 0;
    };
    if flags & GCP_SYMSWAPOFF == 0 {
        for &(i, rtl) in &order {
            if rtl {
                units[i] = crate::misc::icu::u_charMirror(units[i] as i32) as u16;
            }
        }
    }
    let mut codes = units.clone();
    if flags & GCP_GLYPHSHAPE != 0 {
        for (i, code) in codes.iter_mut().enumerate() {
            *code = crate::misc::usp10::arabic_shape_code(
                &units,
                i,
                *code,
                links & 0x8000 != 0,
                links & 0x4000 != 0,
            );
        }
    }
    let Some(mut glyphs) = text::font_glyphs(&font, &codes) else {
        return 0;
    };
    let mut pairs: HashMap<(u16, u16), i32> = HashMap::new();
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if flags & GCP_USEKERNING != 0 {
        let Some(face) = native::Face::new(&font) else {
            return 0;
        };
        for pair in kerning_pairs(&face, None).unwrap_or_default() {
            pairs
                .entry((pair.first, pair.second))
                .or_insert(pair.amount);
        }
    }
    let ligate = (flags & GCP_LIGATE != 0).then_some(links & 0x3fff);
    let gpos = flags & GCP_USEKERNING != 0 && pairs.is_empty();
    let (indices, mut kern, marks) = match crate::misc::usp10::placement_layout(
        hdc,
        font_height(&font),
        &units,
        &mut glyphs,
        ligate,
        gpos,
    ) {
        Ok(placement) => placement,
        Err(hr) => {
            log::warn!("gdi32: GetCharacterPlacement failed OpenType layout, flags {flags:#x}, HRESULT {hr:#x}");
            crate::teb::set_last_error(crate::types::err::ERROR_NOT_SUPPORTED);
            return 0;
        }
    };
    // Preserve complete clusters. A surrogate pair or ligature may
    // contract, and ignored combining marks or GSUB multiple substitution
    // can leave several glyphs associated with one logical cluster.
    let Some(clusters) = PlacementClusters::new(&indices, glyphs.len()) else {
        bad_parameter();
        return 0;
    };
    // Bidi controls affect the visual order and caret positions, even
    // when they should not be passed on to ExtTextOut as glyphs. Do not
    // discard combining marks, which still have visible outlines.
    let hidden: Vec<bool> = clusters.boundaries[..clusters.boundaries.len() - 1]
        .iter()
        .map(|&(i, g)| {
            flags & GCP_DISPLAYZWG == 0
                && !marks[g]
                && crate::misc::usp10::is_zero_width_char(units[i])
        })
        .collect();
    let mut advances = vec![0i32; glyphs.len()];
    if !for_advances(
        &font,
        0,
        glyphs.len() as u32,
        glyphs.as_ptr(),
        true,
        |g, _, width| {
            let (source, first) = clusters.boundaries[clusters.owner[g]];
            let c = units[source];
            if hidden[clusters.owner[g]] || (marks[g] && flags & GCP_DIACRITIC == 0) {
                return;
            }
            let adjustment = if c == 32 && g == first {
                spacing.advance()
            } else {
                0
            };
            advances[g] = (width.round() as i32)
                .saturating_add(extra)
                .saturating_add(adjustment);
        },
    ) {
        return 0;
    }
    for (g, value) in kern.iter_mut().enumerate() {
        if hidden[clusters.owner[g]] || (g + 1 < glyphs.len() && hidden[clusters.owner[g + 1]]) {
            *value = 0;
        }
    }
    // A legacy kerning pair applies across an input cluster boundary.
    for &(unit, first) in clusters.boundaries.iter().skip(1) {
        if first < glyphs.len()
            && !hidden[clusters.owner[first]]
            && !hidden[clusters.owner[first - 1]]
        {
            if let Some(&value) = pairs.get(&(units[unit - 1], units[unit])) {
                kern[first - 1] = value;
            }
        }
    }
    let mut fitted = 0;
    let mut width = 0i32;
    for pair in clusters.boundaries.windows(2) {
        let first = pair[0].1;
        let end = pair[1].1;
        let mut next = width;
        for g in first..end {
            let delta = if g == 0 { 0 } else { kern[g - 1] };
            next = next.saturating_add(advances[g]).saturating_add(delta);
        }
        if flags & GCP_MAXEXTENT != 0 && next > max_extent {
            break;
        }
        for g in first.max(1)..end {
            advances[g - 1] = advances[g - 1].saturating_add(kern[g - 1]);
        }
        width = next;
        fitted += 1;
    }
    let fit = clusters.boundaries[fitted].0;
    let visible = hidden[..fitted].iter().filter(|&&skip| !skip).count();
    if flags & GCP_JUSTIFY != 0 && visible != 0 {
        let spaces = clusters.boundaries[..fitted]
            .iter()
            .filter(|&&(i, _)| units[i] == 32)
            .count();
        let slots = if spaces != 0 { spaces } else { visible };
        let difference = i64::from(max_extent) - i64::from(width);
        let mut used = 0i64;
        let mut assigned = 0i64;
        for (cluster, pair) in clusters.boundaries[..=fitted].windows(2).enumerate() {
            if !hidden[cluster] && (spaces == 0 || units[pair[0].0] == 32) {
                used += 1;
                let target = difference * used / slots as i64;
                let g = pair[1].1 - 1;
                advances[g] = advances[g].saturating_add(
                    (target - assigned).clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                );
                assigned = target;
            }
        }
        width = max_extent;
    }
    let height = font_height(&font);
    let extent = (width as u16 as u32) | ((height as u32) << 16);
    if results.is_null() {
        return extent;
    }
    let r = results.read_unaligned();
    let capacity = r.count as usize;
    let (n, ng) = clusters.fit(fitted, capacity);
    let written = clusters.owner[..ng].iter().filter(|&&i| !hidden[i]).count();
    // lpOrder indexes lpGlyphs when the latter is requested. There is
    // no representable index for a removed control. GCP_RESULTS allows
    // the pointer to an unavailable output array to be cleared.
    let order_available = written == ng || r.glyphs.is_null();
    if n != units.len() {
        let Some(prefix) = placement_order(&units[..n], &preset, flags, paragraph_rtl) else {
            crate::teb::set_last_error(crate::types::err::ERROR_NOT_SUPPORTED);
            return 0;
        };
        order = prefix;
    }
    let visual: Vec<u16> = order.iter().map(|&(i, _)| units[i]).collect();
    let bytes = if !wide && !r.output.is_null() {
        match encode_text(cp, &visual) {
            Ok(bytes) if bytes.len() <= count as usize => bytes,
            _ => {
                bad_parameter();
                return 0;
            }
        }
    } else {
        Vec::new()
    };
    if (!r.output.is_null()
        && !guest_buffer(r.output, if wide { 2 * n } else { bytes.len() }, true))
        || (order_available && !r.order.is_null() && !guest_buffer(r.order, n, true))
        || (!r.dx.is_null() && !guest_buffer(r.dx, written, true))
        || (!r.caret.is_null() && !guest_buffer(r.caret, n, true))
        || (!r.classes.is_null() && !guest_buffer(r.classes, n, true))
        || (!r.glyphs.is_null() && !guest_buffer(r.glyphs, written, true))
    {
        bad_parameter();
        return 0;
    }
    if !r.output.is_null() && n != 0 {
        if wide {
            std::ptr::copy_nonoverlapping(visual.as_ptr().cast::<u8>(), r.output, 2 * n);
        } else {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), r.output, bytes.len());
        }
    }
    let mut pen = 0i32;
    let mut seen = vec![None; ng];
    let mut next_glyph = 0u32;
    for (j, &(i, rtl)) in order.iter().enumerate() {
        let g = indices[i];
        let (visual_index, caret) = *seen[g].get_or_insert_with(|| {
            let index = next_glyph;
            if hidden[clusters.owner[g]] {
                return (index, pen);
            }
            let end = clusters.boundaries[clusters.owner[g] + 1].1;
            let before = pen;
            for step in 0..end - g {
                let source = if rtl { end - step - 1 } else { g + step };
                if !r.dx.is_null() {
                    r.dx.add(next_glyph as usize)
                        .write_unaligned(advances[source]);
                }
                if !r.glyphs.is_null() {
                    r.glyphs
                        .add(next_glyph as usize)
                        .write_unaligned(glyphs[source]);
                }
                pen = pen.saturating_add(advances[source]);
                next_glyph += 1;
            }
            (index, if rtl { pen } else { before })
        });
        if order_available && !r.order.is_null() {
            r.order.add(i).write_unaligned(if r.glyphs.is_null() {
                j as u32
            } else {
                visual_index
            });
        }
        if !r.caret.is_null() {
            r.caret.add(i).write_unaligned(caret);
        }
        if !r.classes.is_null() {
            let code = preset.get(i).copied().unwrap_or(0);
            r.classes.add(i).write(if code & 15 != 0 {
                code
            } else {
                code | placement_class(units[i], rtl)
            });
        }
    }
    if !order_available {
        std::ptr::addr_of_mut!((*results).order).write_unaligned(null_mut());
    }
    result
        .add(56)
        .cast::<[u32; 2]>()
        .write_unaligned([next_glyph, fit as u32]);
    extent
}

pub unsafe extern "win64" fn GetCharacterPlacementW(
    hdc: usize,
    input: LPCWSTR,
    count: i32,
    max_extent: i32,
    result: *mut u8,
    flags: u32,
) -> u32 {
    character_placement(hdc, input.cast(), count, max_extent, result, flags, true)
}

pub unsafe extern "win64" fn GetCharacterPlacementA(
    hdc: usize,
    input: LPCSTR,
    count: i32,
    max_extent: i32,
    result: *mut u8,
    flags: u32,
) -> u32 {
    character_placement(hdc, input, count, max_extent, result, flags, false)
}

// SFNT directories and their table offsets (including those in a TTC)
// must fit entirely in the resource. CoreText validates the contents.
fn sfnt_offsets(data: &[u8]) -> Option<Vec<u32>> {
    let offsets = if data.get(..4)? == b"ttcf" {
        let members = be32(data, 8)? as usize;
        if !(1..=65536).contains(&members) || data.len() < 12 + 4 * members {
            return None;
        }
        (0..members)
            .map(|i| be32(data, 12 + 4 * i))
            .collect::<Option<Vec<_>>>()?
    } else {
        vec![0]
    };
    let mut seen = std::collections::HashSet::new();
    for &offset in &offsets {
        let start = offset as usize;
        if !seen.insert(start)
            || !matches!(
                data.get(start..start + 4)?,
                b"OTTO" | b"true" | b"\0\x01\0\0"
            )
        {
            return None;
        }
        let count = be16(data, start + 4)? as usize;
        if count == 0 {
            return None;
        }
        let directory = data.get(start + 12..start + 12 + count * 16)?;
        for table in directory.chunks_exact(16) {
            let first = be32(table, 8)? as usize;
            let len = be32(table, 12)? as usize;
            data.get(first..first + len)?;
        }
    }
    Some(offsets)
}

const FR_PRIVATE: u32 = 0x10;
const FR_NOT_ENUM: u32 = 0x20;

struct ResourceFace {
    names: [String; 3],
    italic: bool,
    weight: i32,
    offset: u32,
}

struct FontResource {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    data: native::ResourceData,
    flags: u32,
    // Empty for AddFontMemResourceEx. Otherwise a guest Windows VFS path.
    path: String,
    write_time: u64,
}

// Keep the selected face live until the last HFONT referencing it is
// released. Removing the registration affects future font selection.
#[derive(Clone)]
pub(super) struct FontBinding {
    resource: Arc<FontResource>,
    index: usize,
}

impl std::fmt::Debug for FontBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FontBinding")
            .field("index", &self.index)
            .finish_non_exhaustive()
    }
}

type RegistrationMap = std::collections::BTreeMap<usize, Arc<FontResource>>;
fn registrations() -> &'static Mutex<RegistrationMap> {
    static DATA: OnceLock<Mutex<RegistrationMap>> = OnceLock::new();
    DATA.get_or_init(|| Mutex::new(RegistrationMap::new()))
}

pub(super) fn bind_font(font: &FontData) -> Option<FontBinding> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let registry = registrations().lock().unwrap();
        if registry.is_empty() || font.face.is_empty() {
            return None;
        }
        let requested = font.face.to_lowercase();
        let weight = if font.weight == 0 { 400 } else { font.weight };
        let mut best = None;
        let mut rank = (true, true, u32::MAX);
        for resource in registry.values().rev() {
            for (index, face) in resource.data.members.iter().enumerate() {
                if !face.names.contains(&requested) {
                    continue;
                }
                let score = (
                    resource.flags & FR_PRIVATE == 0,
                    face.italic != (font.italic != 0),
                    face.weight.abs_diff(weight),
                );
                if score < rank {
                    rank = score;
                    best = Some(FontBinding {
                        resource: resource.clone(),
                        index,
                    });
                }
            }
        }
        return best;
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    None
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(super) fn resource_text_font(binding: &FontBinding, size: f64) -> *const std::ffi::c_void {
    binding.resource.data.create(binding.index, size)
}

fn add_resource(bytes: &[u8], flags: u32, path: String, write_time: u64) -> Option<(usize, u32)> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let data = native::ResourceData::parse(bytes)?;
        let count = data.members.len() as u32;
        let resource = Arc::new(FontResource {
            data,
            flags,
            path,
            write_time,
        });
        let token = NEXT.fetch_add(4, Ordering::Relaxed);
        registrations().lock().unwrap().insert(token, resource);
        bump_font_table_cookie();
        return Some((token, count));
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    None
}

pub(super) unsafe fn add_memory_font(
    bytes: *const u8,
    size: u32,
    reserved: *const u8,
    count: *mut u32,
) -> usize {
    if !reserved.is_null()
        || size == 0
        || !guest_buffer(bytes, size as usize, false)
        || !guest_buffer(count, 1, true)
    {
        bad_parameter();
        return 0;
    }
    // CFDataCreate copies the caller's data. No guest pointer survives
    // this call and memory registrations are private and non-enumerable.
    let Some((token, members)) = add_resource(
        std::slice::from_raw_parts(bytes, size as usize),
        FR_PRIVATE | FR_NOT_ENUM,
        String::new(),
        0,
    ) else {
        return 0;
    };
    count.write_unaligned(members);
    token
}

pub(super) fn remove_memory_font(token: usize) -> BOOL {
    let mut registry = registrations().lock().unwrap();
    if !registry
        .get(&token)
        .is_some_and(|font| font.path.is_empty())
    {
        crate::teb::set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let old = registry.remove(&token);
    drop(registry);
    drop(old);
    bump_font_table_cookie();
    TRUE
}

fn font_timestamp(metadata: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    crate::types::unix_to_filetime(metadata.mtime(), metadata.mtime_nsec())
}

fn read_font_file(path: &str) -> Option<(Vec<u8>, u64)> {
    read_font_file_bounded(path, u32::MAX as u64 - 1)
}

fn read_font_file_bounded(path: &str, limit: u64) -> Option<(Vec<u8>, u64)> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let host = crate::path::to_host(path)?;
    if !host.is_file() {
        return None;
    }
    let file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(host).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || !(12..=limit).contains(&metadata.len()) {
        return None;
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(metadata.len() as usize).ok()?;
    file.take(metadata.len()).read_to_end(&mut bytes).ok()?;
    if bytes.len() != metadata.len() as usize {
        return None;
    }
    Some((bytes, font_timestamp(&metadata)))
}

/// Registry discovery borrows an existing public registration, unlike
/// AddFontResourceW, which always creates another removable reference.
pub(crate) fn discover_session_font(name: &str) -> bool {
    use crate::kernel32::sysinfo::{SYSTEM_DIR, WINDOWS_DIR};
    if name.starts_with(['\\', '/']) || name.contains(['|', '\0']) {
        return false;
    }
    let mut paths = vec![crate::path::absolute(name)];
    if !name.contains(['\\', '/', ':']) {
        paths.push(format!(r"{WINDOWS_DIR}\Fonts\{name}"));
        paths.push(format!(r"{SYSTEM_DIR}\{name}"));
    }
    const MAX_BYTES: usize = 256 * 1024 * 1024;
    // No guest callbacks in this path. Serialize discovery only, never
    // hold the registration map while reading files or invoking CoreText.
    static DISCOVERY: Mutex<()> = Mutex::new(());
    let _guard = DISCOVERY.lock().unwrap();
    for path in paths {
        let remaining = {
            let files = registrations().lock().unwrap();
            if files.len() >= 4096 || files.values().any(|r| r.flags == 0 && r.path.eq_ignore_ascii_case(&path)) {
                return false;
            }
            files.values().fold(MAX_BYTES, |left, r| left.saturating_sub(r.data.bytes.len()))
        };
        if let Some((bytes, time)) = read_font_file_bounded(&path, remaining.min(64 * 1024 * 1024) as u64) {
            if add_resource(&bytes, 0, path, time).is_some() {
                return true;
            }
        }
    }
    false
}

fn add_file_resource(path: &str, flags: u32) -> Option<i32> {
    let (bytes, write_time) = read_font_file(path)?;
    let (_, count) = add_resource(&bytes, flags, path.to_owned(), write_time)?;
    Some(count as i32)
}

fn remove_file_resource(path: &str, flags: u32) -> Option<i32> {
    let mut registry = registrations().lock().unwrap();
    let (&key, _) = registry.iter().rev().find(|(_, res)| {
        !res.path.is_empty() && res.flags == flags && res.path.eq_ignore_ascii_case(path)
    })?;
    let registration = registry.remove(&key);
    drop(registry);
    drop(registration);
    bump_font_table_cookie();
    Some(TRUE)
}

// Every runtime process hosts one Windows address space. Even a public
// registration remains inside this guest and never changes the host font
// database. Each successful add owns a separate removable reference.
fn file_resource(name: &str, flags: u32, reserved: *const u8, add: bool) -> i32 {
    if name.is_empty() || !reserved.is_null() || flags & !(FR_PRIVATE | FR_NOT_ENUM) != 0 {
        return bad_parameter();
    }
    if name.contains('|') {
        log::warn!(
            "gdi32: AddFontResource / RemoveFontResource cannot load multi-file Type 1 faces"
        );
        crate::teb::set_last_error(crate::types::err::ERROR_NOT_SUPPORTED);
        return 0;
    }
    let direct = if add {
        add_file_resource
    } else {
        remove_file_resource
    };
    resolve_resource_name(name, flags, direct).unwrap_or(0)
}

fn resolve_resource_name<T>(
    name: &str,
    flags: u32,
    direct: impl Fn(&str, u32) -> Option<T>,
) -> Option<T> {
    use crate::kernel32::sysinfo::{SYSTEM_DIR, WINDOWS_DIR};
    let operation = |path: &str, flags: u32| -> Option<T> {
        // Recognize .FOT by its container, not by the filename extension.
        // Follow one indirection only and resolve the target through the
        // guest VFS again. Nothing on the host is registered or executed.
        if let Some(file) = crate::path::to_host(path).filter(|p| p.is_file()) {
            use std::os::unix::fs::FileExt;
            let mut magic = [0u8; 2];
            if std::fs::File::open(file).is_ok_and(|f| f.read_exact_at(&mut magic, 0).is_ok())
                && &magic == b"MZ"
            {
                let (image, _) = read_font_file(path)?;
                let (target, hidden) = fot_target(&image)?;
                let flags = if hidden {
                    flags | FR_PRIVATE | FR_NOT_ENUM
                } else {
                    flags
                };
                if let Some(n) = direct(&crate::path::absolute(target), flags) {
                    return Some(n);
                }
                if !target.contains(['\\', '/', ':']) {
                    return direct(&format!(r"{WINDOWS_DIR}\Fonts\{target}"), flags)
                        .or_else(|| direct(&format!(r"{SYSTEM_DIR}\{target}"), flags));
                }
                return None;
            }
        }
        direct(path, flags)
    };
    if let Some(n) = operation(&crate::path::absolute(name), flags) {
        return Some(n);
    }
    if !name.contains(['\\', '/', ':']) {
        // Win32 also searches the Windows fonts and system directories
        // when given only a filename.
        for path in [
            format!(r"{WINDOWS_DIR}\Fonts\{name}"),
            format!(r"{SYSTEM_DIR}\{name}"),
        ] {
            if let Some(n) = operation(&path, flags) {
                return Some(n);
            }
        }
    }
    None
}

unsafe fn resource_name(name: *const u8, max: usize, wide: bool) -> Option<String> {
    let mut units = Vec::new();
    for i in 0..max {
        let u = if wide {
            let p = name.cast::<u16>().wrapping_add(i);
            if !guest_buffer(p, 1, false) {
                return None;
            }
            p.read_unaligned()
        } else {
            let p = name.wrapping_add(i);
            if !guest_buffer(p, 1, false) {
                return None;
            }
            u16::from(p.read())
        };
        if u == 0 {
            return if wide {
                String::from_utf16(&units).ok()
            } else {
                let bytes = units.into_iter().map(|b| b as u8).collect::<Vec<_>>();
                let w = crate::kernel32::string::mb_to_wide(0, 0, &bytes).ok()?;
                String::from_utf16(&w).ok()
            };
        }
        units.push(u);
    }
    None
}

// The native size counts UTF-16 code units, including the terminator.
pub(in crate::misc) unsafe fn font_resource_w(
    name: LPCWSTR,
    len: u32,
    files: u32,
    flags: u32,
    tid: u32,
    reserved: *const u8,
    add: bool,
) -> i32 {
    if !(1..=32768).contains(&len) || files != 1 || tid != 0 {
        return bad_parameter();
    }
    let Some(name) = resource_name(name.cast(), len as usize, true) else {
        return bad_parameter();
    };
    file_resource(&name, flags, reserved, add)
}

unsafe fn font_resource_a(name: LPCSTR, flags: u32, reserved: *const u8, add: bool) -> i32 {
    let Some(name) = resource_name(name, 32768, false) else {
        return bad_parameter();
    };
    file_resource(&name, flags, reserved, add)
}

// The Windows query is scoped to installed files. A memory registration
// has no path and never participates. Snapshot the Arc before asking
// CoreText for names or metrics, so removal can race a read safely.
#[cfg(any(target_os = "macos", target_os = "ios"))]
fn resource_info(resource: &FontResource, kind: u32) -> Option<Vec<u8>> {
    let count = resource.data.members.len();
    let utf16 = |s: &str| {
        s.encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
    };
    if kind == 0 {
        return Some((count as u32).to_le_bytes().to_vec());
    }
    if kind == 4 {
        return Some(utf16(&resource.path));
    }
    let dpi = crate::user32::window::dpi().max(96) as i32;
    let mut description = Vec::new();
    let mut logfonts = Vec::new();
    let mut true_type = true;
    for index in 0..count {
        let face = resource.data.resource_face(index, dpi)?;
        match kind {
            1 => description.push(face.names[1].clone()),
            2 => {
                let charset = CHARSETS
                    .iter()
                    .find(|&&(_, _, bit)| face.signature[4] & bit != 0)
                    .map_or(DEFAULT_CHARSET, |&(cs, _, _)| cs);
                let record = face.record(charset, 0, true, false);
                logfonts.extend_from_slice(&record.log[..92]);
            }
            3 => true_type &= face.kind & 4 != 0,
            _ => return None,
        }
    }
    match kind {
        1 => {
            // A MULTI_SZ containing one display string for the file,
            // with the individual names joined for a collection.
            let mut bytes = utf16(&description.join(" & "));
            bytes.extend_from_slice(&0u16.to_le_bytes());
            Some(bytes)
        }
        2 => Some(logfonts),
        3 => Some((true_type as u32).to_le_bytes().to_vec()),
        _ => None,
    }
}

pub unsafe extern "win64" fn GetFontResourceInfoW(
    file: LPCWSTR,
    size: *mut u32,
    out: *mut u8,
    kind: u32,
) -> BOOL {
    if kind > 4 || !guest_buffer(size, 1, true) {
        return bad_parameter();
    }
    let capacity = size.read_unaligned() as usize;
    if capacity != 0 && out.is_null() {
        return bad_parameter();
    }
    let Some(name) = resource_name(file.cast(), 32768, true) else {
        return bad_parameter();
    };
    if name.is_empty() || name.contains('|') {
        return bad_parameter();
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let resource = resolve_resource_name(&name, 0, |path, _| {
            registrations()
                .lock()
                .unwrap()
                .values()
                .rev()
                .find(|r| !r.path.is_empty() && r.path.eq_ignore_ascii_case(path))
                .cloned()
        });
        let Some(bytes) = resource.and_then(|file| resource_info(&file, kind)) else {
            return FALSE;
        };
        let Ok(required) = u32::try_from(bytes.len()) else {
            return FALSE;
        };
        if capacity != 0 {
            if capacity < bytes.len() {
                size.write_unaligned(required);
                crate::teb::set_last_error(122); // ERROR_INSUFFICIENT_BUFFER
                return FALSE;
            }
            if !guest_buffer(out, bytes.len(), true) {
                return bad_parameter();
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
        }
        size.write_unaligned(required);
        return TRUE;
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    FALSE
}

pub unsafe extern "win64" fn AddFontResourceExW(
    name: LPCWSTR,
    flags: u32,
    reserved: *const u8,
) -> i32 {
    font_resource_w(name, 32768, 1, flags, 0, reserved, true)
}

pub unsafe extern "win64" fn AddFontResourceExA(
    name: LPCSTR,
    flags: u32,
    reserved: *const u8,
) -> i32 {
    font_resource_a(name, flags, reserved, true)
}

pub unsafe extern "win64" fn AddFontResourceW(name: LPCWSTR) -> i32 {
    AddFontResourceExW(name, 0, null())
}

pub unsafe extern "win64" fn AddFontResourceA(name: LPCSTR) -> i32 {
    AddFontResourceExA(name, 0, null())
}

pub unsafe extern "win64" fn RemoveFontResourceExW(
    name: LPCWSTR,
    flags: u32,
    reserved: *const u8,
) -> BOOL {
    font_resource_w(name, 32768, 1, flags, 0, reserved, false)
}

pub unsafe extern "win64" fn RemoveFontResourceExA(
    name: LPCSTR,
    flags: u32,
    reserved: *const u8,
) -> BOOL {
    font_resource_a(name, flags, reserved, false)
}

pub unsafe extern "win64" fn RemoveFontResourceW(name: LPCWSTR) -> BOOL {
    RemoveFontResourceExW(name, 0, null())
}

pub unsafe extern "win64" fn RemoveFontResourceA(name: LPCSTR) -> BOOL {
    RemoveFontResourceExA(name, 0, null())
}

// A realization holds a read-only reference to the exact SFNT/TTC used
// at selection. A private registration owns a CFData snapshot. Installed
// fonts outside the guest's mount table are addressable by data only.
enum FontBacking {
    Host(std::fs::File),
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    Resource(Arc<FontResource>),
}

struct FontFile {
    backing: FontBacking,
    path: String,
    write_time: u64,
    length: u32,
    offset: u32,
    index: u16,
}

impl FontFile {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    fn registered(binding: &FontBinding, collection: bool) -> Option<Self> {
        let resource = &binding.resource;
        if collection && !resource.data.bytes.starts_with(b"ttcf") {
            return None;
        }
        let offset = if collection {
            0
        } else {
            resource.data.members[binding.index].offset
        };
        Some(Self {
            backing: FontBacking::Resource(resource.clone()),
            path: resource.path.clone(),
            write_time: resource.write_time,
            length: resource.data.bytes.len() as u32,
            offset,
            index: binding.index as u16,
        })
    }

    unsafe fn copy(&self, offset: u64, dst: *mut u8, len: usize) -> Option<()> {
        use std::os::unix::fs::FileExt;
        if offset.checked_add(len as u64)? > u64::from(self.length) || !guest_buffer(dst, len, true)
        {
            return None;
        }
        match &self.backing {
            FontBacking::Host(file) => {
                let mut scratch = [0u8; 8192];
                let mut done = 0usize;
                while done < len {
                    let n = scratch.len().min(len - done);
                    file.read_exact_at(&mut scratch[..n], offset + done as u64)
                        .ok()?;
                    std::ptr::copy_nonoverlapping(scratch.as_ptr(), dst.add(done), n);
                    done += n;
                }
            }
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            FontBacking::Resource(resource) => {
                let bytes = &resource.data.bytes[offset as usize..];
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, len);
            }
        }
        Some(())
    }

    unsafe fn table_data(&self, offset: u32, dst: *mut u8, length: u32) -> Option<u32> {
        let start = self.offset.checked_add(offset)?;
        let available = self.length.checked_sub(start)?;
        if dst.is_null() || length == 0 {
            return Some(available);
        }
        let bytes = length.min(available);
        self.copy(u64::from(start), dst, bytes as usize)?;
        Some(bytes)
    }
}

pub(crate) struct Realization {
    sequence: u32,
    file: Arc<FontFile>,
    // These views escape to the guest. Keep their addresses stable until
    // release_font, even if other threads realize many more fonts.
    bytes: OnceLock<Arc<[u8]>>,
    pub(crate) glyphset: OnceLock<Box<[u64]>>,
    pub(crate) ifimetrics: OnceLock<Box<[u64]>>,
    pub(crate) glyph_attrs: OnceLock<Box<[u64]>>,
}

fn realizations() -> &'static Mutex<HashMap<u32, Arc<Realization>>> {
    static DATA: OnceLock<Mutex<HashMap<u32, Arc<Realization>>>> = OnceLock::new();
    DATA.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn release_font(hfont: usize) {
    if let Ok(id) = u32::try_from(hfont) {
        realizations().lock().unwrap().remove(&id);
    }
}

fn realized_file(id: u32, index: u32) -> Option<Arc<FontFile>> {
    if index != 0 {
        return None;
    }
    realizations()
        .lock()
        .unwrap()
        .get(&id)
        .map(|r| r.file.clone())
}

pub unsafe extern "win64" fn GetFontFileData(
    instance: u32,
    index: u32,
    offset: u64,
    out: *mut u8,
    size: usize,
) -> BOOL {
    let Some(file) = realized_file(instance, index) else {
        return bad_parameter();
    };
    if size == 0 || out.is_null() {
        crate::teb::set_last_error(998); // ERROR_NOACCESS
        return FALSE;
    }
    if file.copy(offset, out, size).is_none() {
        return bad_parameter();
    }
    TRUE
}

pub unsafe extern "win64" fn GetFontFileInfo(
    instance: u32,
    index: u32,
    out: *mut u8,
    size: usize,
    needed: *mut usize,
) -> BOOL {
    if !needed.is_null() && !guest_buffer(needed, 1, true) {
        return bad_parameter();
    }
    let Some(file) = realized_file(instance, index) else {
        if !needed.is_null() {
            needed.write_unaligned(0);
        }
        return bad_parameter();
    };
    // ntgdi.h font_fileinfo is 24 bytes on Win64 including alignment
    // padding and one WCHAR. The variable-length name starts at byte 16.
    let path: Vec<u16> = file.path.encode_utf16().collect();
    let required = 24 + path.len() * 2;
    if !needed.is_null() {
        needed.write_unaligned(required);
    }
    if size < required {
        crate::teb::set_last_error(122); // ERROR_INSUFFICIENT_BUFFER
        return FALSE;
    }
    if !guest_buffer(out, required, true) {
        return bad_parameter();
    }
    out.cast::<[u64; 2]>()
        .write_unaligned([file.write_time, u64::from(file.length)]);
    std::ptr::copy_nonoverlapping(path.as_ptr().cast::<u8>(), out.add(16), path.len() * 2);
    out.add(16 + path.len() * 2)
        .cast::<u16>()
        .write_unaligned(0);
    TRUE
}

// Logical font handles are unique within the GDI object table and can
// double as instance IDs for the current one-file-per-HFONT rasterizer.
// The sequence advances only for a new physical realization.
unsafe fn realize(hdc: usize) -> Option<[u32; 5]> {
    let (handle, font) = {
        let objects = objs().lock().unwrap();
        let Some(Obj::Dc(dc)) = objects.get(&hdc) else {
            crate::teb::set_last_error(ERROR_INVALID_HANDLE);
            return None;
        };
        let handle = dc.font;
        let font = match objects.get(&handle) {
            Some(Obj::Font(font)) => font.clone(),
            _ => stock_font(stock_index(handle)?)?,
        };
        (handle, font)
    };
    let id = u32::try_from(handle).ok()?;
    let r = realize_handle(handle, id, &font)?;
    Some([3, r.sequence, id, 1, u32::from(r.file.index)])
}

unsafe fn realize_handle(handle: usize, id: u32, font: &FontData) -> Option<Arc<Realization>> {
    if let Some(r) = realizations().lock().unwrap().get(&id) {
        return Some(r.clone());
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let file = if let Some(binding) = &font.private_face {
            FontFile::registered(binding, false)?
        } else {
            native::Face::new(font)?.file(false)?
        };
        // Recheck after the unlocked CoreText operation. Holding the object
        // lock through insertion prevents a stale entry after DeleteObject.
        let objects = objs().lock().unwrap();
        if !is_stock(handle) && !matches!(objects.get(&handle), Some(Obj::Font(_))) {
            return None;
        }
        let mut cache = realizations().lock().unwrap();
        let realized = cache.entry(id).or_insert_with(|| {
            static SEQUENCE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
            Arc::new(Realization {
                sequence: SEQUENCE.fetch_add(1, Ordering::Relaxed),
                file: Arc::new(file),
                bytes: OnceLock::new(),
                glyphset: OnceLock::new(),
                ifimetrics: OnceLock::new(),
                glyph_attrs: OnceLock::new(),
            })
        });
        // These SFNT faces are scalable and do not synthesize bold/italic.
        return Some(realized.clone());
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    None
}

pub(crate) struct RealizedFontInfo {
    pub bytes: Vec<u8>,
    pub path: String,
    pub face_index: u32,
    pub is_private: bool,
    pub is_memory: bool,
    pub design: Vec<i32>,
}

pub(crate) unsafe fn realize_font_info(hdc: usize) -> Option<RealizedFontInfo> {
    let fields = realize(hdc)?;
    let id = fields[2];
    let (design, is_private) = {
        let objects = objs().lock().unwrap();
        let Obj::Dc(dc) = objects.get(&hdc)? else {
            return None;
        };
        let font = match objects.get(&dc.font) {
            Some(Obj::Font(f)) => f.clone(),
            _ => stock_font(stock_index(dc.font)?)?,
        };
        let priv_flag = font
            .private_face
            .as_ref()
            .is_some_and(|b| b.resource.flags & FR_PRIVATE != 0);
        (font.design, priv_flag)
    };
    let file = realized_file(id, 0)?;
    let len = file.length as usize;
    let mut bytes = vec![0u8; len];
    if len > 0 {
        file.copy(0, bytes.as_mut_ptr(), len)?;
    }
    Some(RealizedFontInfo {
        bytes,
        is_memory: file.path.is_empty(),
        path: file.path.clone(),
        face_index: u32::from(file.index),
        is_private,
        design,
    })
}

pub(crate) struct RealizedFontSnapshot {
    pub id: u32,
    pub owner: Arc<Realization>,
    pub bytes: Arc<[u8]>,
    pub face_offset: u32,
    pub height: i32,
    pub width: i32,
    pub escapement: i32,
    pub face: String,
    pub charset: u8,
    pub pitch_and_family: u8,
    pub weight: i32,
    pub italic: u8,
}

pub(crate) unsafe fn realized_font_snapshot(handle_or_id: usize) -> Option<RealizedFontSnapshot> {
    if handle_or_id == 0 {
        return None;
    }
    let id = u32::try_from(handle_or_id).ok()?;
    let font = {
        let objects = objs().lock().unwrap();
        match objects.get(&handle_or_id) {
            Some(Obj::Font(f)) => Some(f.clone()),
            _ => stock_index(handle_or_id).and_then(stock_font),
        }
    };
    let font = font?;
    let owner = realize_handle(handle_or_id, id, &font)?;
    if owner.bytes.get().is_none() {
        let len = owner.file.length as usize;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(len).ok()?;
        bytes.resize(len, 0);
        owner.file.copy(0, bytes.as_mut_ptr(), len)?;
        let _ = owner.bytes.set(bytes.into());
    }
    Some(RealizedFontSnapshot {
        id,
        bytes: owner.bytes.get()?.clone(),
        face_offset: owner.file.offset,
        owner,
        height: font.height,
        width: font.width,
        escapement: font.escapement,
        face: font.face,
        charset: font.charset,
        pitch_and_family: font.pitch_and_family,
        weight: font.weight,
        italic: font.italic,
    })
}

pub(crate) struct RealizedGlyphRender {
    pub origin_x: i32,
    pub origin_y: i32,
    pub width: i32,
    pub height: i32,
    pub advance_fx: i32,
    pub lsb_fx: i32,
    pub ab_fx: i32,
    pub ink_top_fx: i32,
    pub ink_bottom_fx: i32,
    pub rcl_ink: [i32; 4],
    pub ptq_d: [i64; 2],
    pub bits: Vec<u8>,
    pub subpaths: Vec<Vec<[i32; 2]>>,
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
struct FixedOutlineBuilder {
    subpaths: Vec<Vec<[i32; 2]>>,
    current: [f64; 2],
    in_subpath: bool,
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
impl FixedOutlineBuilder {
    fn new() -> Self {
        Self {
            subpaths: Vec::new(),
            current: [0.0, 0.0],
            in_subpath: false,
        }
    }

    fn to_fx(p: [f64; 2]) -> [i32; 2] {
        let x = (p[0] * 16.0).round().clamp(i32::MIN as f64, i32::MAX as f64) as i32;
        let y = (-p[1] * 16.0)
            .round()
            .clamp(i32::MIN as f64, i32::MAX as f64) as i32;
        [x, y]
    }

    fn push_pt(&mut self, p: [f64; 2]) {
        if let Some(sp) = self.subpaths.last_mut() {
            let fx = Self::to_fx(p);
            if sp.last() != Some(&fx) && sp.len() < 4096 {
                sp.push(fx);
            }
        }
        self.current = p;
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
impl SegmentBuilder for FixedOutlineBuilder {
    fn segment(&mut self, kind: i32, points: &[[f64; 2]]) {
        match (kind, points) {
            (0, &[start]) => {
                if self.subpaths.len() < 512 {
                    self.subpaths.push(vec![Self::to_fx(start)]);
                    self.current = start;
                    self.in_subpath = true;
                }
            }
            (1, &[end]) if self.in_subpath => {
                self.push_pt(end);
            }
            (2, &[ctrl, end]) if self.in_subpath => {
                let p0 = self.current;
                for step in 1..=6 {
                    let t = f64::from(step) / 6.0;
                    let mt = 1.0 - t;
                    let x = mt * mt * p0[0] + 2.0 * mt * t * ctrl[0] + t * t * end[0];
                    let y = mt * mt * p0[1] + 2.0 * mt * t * ctrl[1] + t * t * end[1];
                    self.push_pt([x, y]);
                }
            }
            (3, &[c1, c2, end]) if self.in_subpath => {
                let p0 = self.current;
                for step in 1..=8 {
                    let t = f64::from(step) / 8.0;
                    let mt = 1.0 - t;
                    let x = mt * mt * mt * p0[0]
                        + 3.0 * mt * mt * t * c1[0]
                        + 3.0 * mt * t * t * c2[0]
                        + t * t * t * end[0];
                    let y = mt * mt * mt * p0[1]
                        + 3.0 * mt * mt * t * c1[1]
                        + 3.0 * mt * t * t * c2[1]
                        + t * t * t * end[1];
                    self.push_pt([x, y]);
                }
            }
            (4, _) => {
                self.in_subpath = false;
            }
            _ => {}
        }
    }
}

/// Realizes metrics, optional byte-aligned 1bpp `GLYPHBITS` pixels, and
/// optional 28.4 fixed-point vector outline subpaths for `glyph` in `handle_or_id`.
pub(crate) unsafe fn realized_glyph_render(
    handle_or_id: usize,
    glyph: u16,
    want_bits: bool,
    want_path: bool,
) -> Option<RealizedGlyphRender> {
    if handle_or_id == 0 {
        return None;
    }
    let font = {
        let objects = objs().lock().unwrap();
        match objects.get(&handle_or_id) {
            Some(Obj::Font(f)) => Some(f.clone()),
            _ => stock_index(handle_or_id).and_then(stock_font),
        }
    }?;
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let face = native::Face::new(&font)?;
        return face.render_wd_glyph(glyph, want_bits, want_path);
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        let _ = (font, glyph, want_bits, want_path);
        None
    }
}

const FE_FILTER_TRUETYPE: u32 = 0x0000_0001;

static FONT_TABLE_COOKIE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
static FONT_ENUM_FILTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static INITIAL_FONTS_READY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static EUDC_ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub(crate) fn bump_font_table_cookie() {
    FONT_TABLE_COOKIE.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn public_font_table_change_cookie() -> u64 {
    FONT_TABLE_COOKIE.load(Ordering::Relaxed)
}

pub(crate) fn font_enumeration_filter() -> u32 {
    FONT_ENUM_FILTER.load(Ordering::Relaxed)
}

pub(crate) fn set_font_enumeration(ul_type: u32) -> u32 {
    if ul_type & !FE_FILTER_TRUETYPE != 0 {
        crate::teb::set_last_error(ERROR_INVALID_PARAMETER);
        return GDI_ERROR;
    }
    FONT_ENUM_FILTER.swap(ul_type, Ordering::Relaxed)
}

pub unsafe extern "win64" fn SetFontEnumeration(ul_type: u32) -> u32 {
    set_font_enumeration(ul_type)
}

pub(crate) unsafe fn add_initial_fonts() -> bool {
    let _ = objs();
    if INITIAL_FONTS_READY.load(Ordering::Relaxed) {
        return true;
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let mut found = false;
        let _ = native::walk_faces("", 96, |_| {
            found = true;
            false
        });
        if found {
            INITIAL_FONTS_READY.store(true, Ordering::Relaxed);
            return true;
        }
        false
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        false
    }
}

pub(crate) fn eudc_enabled() -> bool {
    EUDC_ENABLED.load(Ordering::Relaxed)
}

pub(crate) fn set_eudc_enabled(enable: bool) -> bool {
    EUDC_ENABLED.swap(enable, Ordering::Relaxed)
}

pub(crate) fn selected_font_face_and_charset(hdc: usize) -> Option<(String, u8)> {
    let (font, _) = text::selected_font(hdc)?;
    Some((font.face, font.charset))
}

pub(crate) fn registered_font_infos() -> Vec<RealizedFontInfo> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let registry = registrations().lock().unwrap();
        let mut out = Vec::new();
        for resource in registry.values() {
            let bytes = resource.data.bytes.to_vec();
            let count = resource.data.members.len().max(1);
            for face_index in 0..count {
                out.push(RealizedFontInfo {
                    bytes: bytes.clone(),
                    path: resource.path.clone(),
                    face_index: face_index as u32,
                    is_private: resource.flags & FR_PRIVATE != 0,
                    is_memory: resource.path.is_empty(),
                    design: Vec::new(),
                });
            }
        }
        out
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        Vec::new()
    }
}

pub unsafe extern "win64" fn GetFontRealizationInfo(hdc: usize, info: *mut u32) -> BOOL {
    if !guest_buffer(info, 1, false) {
        return bad_parameter();
    }
    let size = info.read_unaligned();
    if !matches!(size, 16 | 24) || !guest_buffer(info, size as usize / 4, true) {
        return bad_parameter();
    }
    let Some(fields) = realize(hdc) else {
        return FALSE;
    };
    std::ptr::copy_nonoverlapping(
        fields.as_ptr().cast::<u8>(),
        info.add(1).cast(),
        size as usize - 4,
    );
    TRUE
}

pub unsafe extern "win64" fn GdiRealizationInfo(hdc: usize, info: *mut u32) -> BOOL {
    if !guest_buffer(info, 3, true) {
        return bad_parameter();
    }
    let Some(fields) = realize(hdc) else {
        return FALSE;
    };
    info.cast::<[u32; 3]>()
        .write_unaligned([fields[0], fields[1], fields[2]]);
    TRUE
}

fn put_u16(dst: &mut [u8], offset: usize, v: u16) {
    dst[offset..offset + 2].copy_from_slice(&v.to_le_bytes());
}

const FONTDIR_SIZE: usize = 251;
const FONTDIR_FACE: usize = 118;

// Packed ntgdi.h fontdir, including the three concatenated ANSI names.
// The size returned by NtGdiMakeFontDir ends after the last terminator.
fn font_directory(data: &[u8], hidden: bool) -> Option<([u8; FONTDIR_SIZE], usize)> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let font = native::ResourceData::parse(data)?.directory_face()?;
        let tm = &font.tm;
        let mut dir = [0u8; FONTDIR_SIZE];
        put_u16(&mut dir, 0, 1);
        put_u16(&mut dir, 4, 0x200);
        put_i32(&mut dir, 6, (FONTDIR_FACE + 31) as i32);
        dir[10..22].copy_from_slice(b"Wine fontdir");
        for (offset, value) in [
            (70, if hidden { 0x4083 } else { 0x4003 }),
            (72, font.metrics[1] as i32),
            (74, 72),
            (76, 72),
            (78, tm.tmAscent),
            (80, tm.tmInternalLeading),
            (82, tm.tmExternalLeading),
            (87, tm.tmWeight),
            (92, tm.tmHeight),
            (95, tm.tmAveCharWidth),
            (97, tm.tmMaxCharWidth),
        ] {
            put_u16(&mut dir, offset, value as u16);
        }
        dir[84..87].copy_from_slice(&[tm.tmItalic, tm.tmUnderlined, tm.tmStruckOut]);
        dir[89] = tm.tmCharSet;
        dir[94] = tm.tmPitchAndFamily;
        dir[99..103].copy_from_slice(&[
            tm.tmFirstChar as u8,
            tm.tmLastChar as u8,
            tm.tmDefaultChar as u8,
            tm.tmBreakChar as u8,
        ]);
        put_i32(&mut dir, 109, FONTDIR_FACE as i32);
        let mut at = FONTDIR_FACE;
        for name in &font.names[..3] {
            write_name(&mut dir[at..at + 32], name, false);
            at += dir[at..].iter().position(|&c| c == 0)? + 1;
        }
        return Some((dir, at));
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    None
}

pub(in crate::misc) unsafe fn make_font_dir(
    embed: u32,
    buffer: *mut u8,
    size: u32,
    path: LPCWSTR,
    len: u32,
) -> u32 {
    if size < FONTDIR_SIZE as u32
        || !guest_buffer(buffer, FONTDIR_SIZE, true)
        || !(4..=65536).contains(&len)
        || len % 2 != 0
    {
        return 0;
    }
    let units = (len / 2) as usize;
    let Some(path) = resource_name(path.cast(), units, true) else {
        return 0;
    };
    if path.encode_utf16().count() + 1 != units {
        return 0;
    }
    let Some((data, _)) = read_font_file(&path) else {
        return 0;
    };
    let Some((dir, used)) = font_directory(&data, embed != 0) else {
        return 0;
    };
    std::ptr::copy_nonoverlapping(dir.as_ptr(), buffer, dir.len());
    used as u32
}

// Legacy .FOT resources use a segment-free NE container. FONTDIR
// describes the face and RT_SCALABLE names the separate TrueType file.
// The generated image contains resources only, no executable segments.
fn fot_bytes(filename: &str, directory: &[u8; FONTDIR_SIZE]) -> Option<Vec<u8>> {
    let last = filename.rsplit(['\\', '/']).next()?;
    let stem = last.split('.').next()?;
    if stem.is_empty() || last.len() >= 255 || filename.len() >= 65535 {
        return None;
    }
    let face = directory[FONTDIR_FACE..].split(|&c| c == 0).nth(1)?;
    let nonresident = [b"FONTRES:".as_slice(), face].concat();
    let ne = 128usize;
    let resources = ne + 64;
    let resident = resources + 52;
    let import = resident + 6 + stem.len();
    let entry = import + 2 + last.len();
    let nonresident_offset = entry + 4;
    let nonresident_length = 4 + nonresident.len();
    let name_start = (nonresident_offset + nonresident_length).next_multiple_of(16);
    let name_length = (filename.len() + 1).next_multiple_of(16);
    let dir_start = name_start + name_length;
    let dir_length = FONTDIR_SIZE.next_multiple_of(16);
    let mut out = vec![0u8; dir_start + dir_length];
    out[..2].copy_from_slice(b"MZ");
    put_i32(&mut out, 0x3c, ne as i32);
    let text = b"This is a TrueType resource file";
    out[64..64 + text.len()].copy_from_slice(text);
    out[ne..ne + 4].copy_from_slice(b"NE\x05\x01");
    for (at, n) in [
        (4, entry - ne),
        (6, 2),
        (0x0c, 0x8000),
        (0x20, nonresident_length),
        (0x22, 64),
        (0x24, resources - ne),
        (0x26, resident - ne),
        (0x28, import - ne),
        (0x2a, import - ne),
        (0x32, 4),
        (0x34, 2),
        (0x36, 2),
        (0x3e, 0x300),
    ] {
        put_u16(&mut out, ne + at, n as u16);
    }
    put_i32(&mut out, ne + 0x2c, nonresident_offset as i32);
    put_u16(&mut out, resources, 4); // resource offsets use 16-byte units
    for (at, kind, id, start, length) in [
        (resources + 2, 0x8007, 44, dir_start, dir_length),
        (resources + 22, 0x80cc, 0x8001, name_start, name_length),
    ] {
        put_u16(&mut out, at, kind);
        put_u16(&mut out, at + 2, 1);
        put_u16(&mut out, at + 8, (start / 16) as u16);
        put_u16(&mut out, at + 10, (length / 16) as u16);
        put_u16(&mut out, at + 12, 0x0c50);
        put_u16(&mut out, at + 14, id);
    }
    out[resources + 44..resident].copy_from_slice(b"\x07FONTDIR");
    for (at, bytes, nul) in [
        (resident, stem.as_bytes(), 0),
        (import, last.as_bytes(), 1),
        (nonresident_offset, nonresident.as_slice(), 0),
    ] {
        out[at] = u8::try_from(bytes.len() + nul).ok()?;
        out[at + 1..at + 1 + bytes.len()].copy_from_slice(bytes);
    }
    // ACP in this runtime is UTF-8. Zero-initialized padding provides
    // the filename terminator and the reserved fields.
    out[name_start..name_start + filename.len()].copy_from_slice(filename.as_bytes());
    out[dir_start..dir_start + FONTDIR_SIZE].copy_from_slice(directory);
    Some(out)
}

fn fot_target(data: &[u8]) -> Option<(&str, bool)> {
    let word = |offset: usize| -> Option<usize> {
        Some(u16::from_le_bytes(data.get(offset..offset + 2)?.try_into().ok()?) as usize)
    };
    if data.get(..2)? != b"MZ" {
        return None;
    }
    let ne = u32::from_le_bytes(data.get(0x3c..0x40)?.try_into().ok()?) as usize;
    if ne < 64 || data.get(ne..ne + 2)? != b"NE" || word(ne + 0x1c)? != 0 {
        return None;
    }
    let resources = ne + word(ne + 0x24)?;
    let end = ne + word(ne + 0x26)?;
    let shift = word(resources)?;
    if shift > 31 || resources < ne + 64 || end > data.len() {
        return None;
    }
    let mut cursor = resources + 2;
    let mut name = None;
    let mut hidden = None;
    while cursor + 2 <= end {
        let kind = word(cursor)?;
        if kind == 0 {
            break;
        }
        let count = word(cursor + 2)?;
        let next = cursor + 8 + 12 * count;
        if count == 0 || next > end {
            return None;
        }
        if matches!(kind, 0x8007 | 0x80cc) {
            let at = word(cursor + 8)? << shift;
            let length = word(cursor + 10)? << shift;
            let entry = data.get(at..at + length)?;
            if kind == 0x8007 {
                hidden = Some(*entry.get(70)? & 0x80 != 0);
            } else {
                let nul = entry.iter().position(|&c| c == 0)?;
                let file = std::str::from_utf8(&entry[..nul]).ok()?;
                if file.is_empty() || file.contains('|') {
                    return None;
                }
                name = Some(file);
            }
        }
        cursor = next;
    }
    Some((name?, hidden?))
}

unsafe fn create_scalable_resource(
    hidden: u32,
    output: *const u8,
    font: *const u8,
    base: *const u8,
    wide: bool,
) -> BOOL {
    use crate::kernel32::{
        file::{CreateFileW, WriteFile},
        threads::CloseHandle,
    };
    let Some(destination) = resource_name(output, 32768, wide) else {
        return bad_parameter();
    };
    let Some(name) = resource_name(font, 32768, wide) else {
        return bad_parameter();
    };
    let base = if base.is_null() {
        String::new()
    } else {
        let Some(base) = resource_name(base, 32768, wide) else {
            return bad_parameter();
        };
        base
    };
    if destination.is_empty()
        || name.is_empty()
        || crate::path::device_name(&destination).is_some()
        || crate::path::to_host(&destination).is_none()
    {
        return bad_parameter();
    }
    let filename = if base.is_empty() {
        name.clone()
    } else {
        let path = format!(r"{base}\{name}");
        if path.encode_utf16().count() >= 260 {
            return bad_parameter();
        }
        path
    };
    let Some((bytes, _)) = read_font_file(&filename) else {
        return bad_parameter();
    };
    let Some((directory, _)) = font_directory(&bytes, hidden != 0) else {
        return bad_parameter();
    };
    let Some(image) = fot_bytes(&name, &directory) else {
        return bad_parameter();
    };
    let output = destination.encode_utf16().chain([0]).collect::<Vec<_>>();
    // GENERIC_READ | GENERIC_WRITE, CREATE_NEW. Never truncate or replace
    // an existing file and honor the runtime's VFS write restrictions.
    let handle = CreateFileW(
        output.as_ptr(),
        0xc0000000,
        0,
        null_mut(),
        1,
        0x80,
        null_mut(),
    );
    if handle == crate::types::INVALID_HANDLE_VALUE {
        return FALSE;
    }
    let mut written = 0;
    let success = WriteFile(
        handle,
        image.as_ptr().cast(),
        image.len() as u32,
        &mut written,
        null_mut(),
    );
    let error = crate::teb::last_error();
    CloseHandle(handle);
    if success == FALSE {
        crate::teb::set_last_error(error);
        return FALSE;
    }
    (written as usize == image.len()) as BOOL
}

pub unsafe extern "win64" fn CreateScalableFontResourceW(
    hidden: u32,
    output: LPCWSTR,
    font: LPCWSTR,
    base: LPCWSTR,
) -> BOOL {
    create_scalable_resource(hidden, output.cast(), font.cast(), base.cast(), true)
}

pub unsafe extern "win64" fn CreateScalableFontResourceA(
    hidden: u32,
    output: LPCSTR,
    font: LPCSTR,
    base: LPCSTR,
) -> BOOL {
    create_scalable_resource(hidden, output, font, base, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wine12_kern_tables_side_bearings_and_language_flags() {
        // Horizontal OpenType format 0, one pair with a negative adjustment.
        let table = [
            0, 0, 0, 1, 0, 0, 0, 20, 0, 1, 0, 1, 0, 6, 0, 0, 0, 0, 0, 3, 0, 4, 0xff, 0x80,
        ];
        assert_eq!(kern_lists(&table).unwrap(), [&table[18..]]);
        assert!(kern_lists(&table[..22]).is_none());
        let mut malformed = table;
        malformed[7] = 3;
        assert!(kern_lists(&malformed).is_none());
        let mut vertical = table;
        vertical[9] = 0;
        assert!(kern_lists(&vertical).unwrap().is_empty());
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut header = [0u8; 54];
            assert_eq!(
                GetFontData(dc, u32::from_le_bytes(*b"head"), 0, header.as_mut_ptr(), 54),
                54
            );
            let units = be16(&header, 18).unwrap() as i32;
            let mut hhea = [0u8; 16];
            assert_eq!(
                GetFontData(dc, u32::from_le_bytes(*b"hhea"), 0, hhea.as_mut_ptr(), 16),
                16
            );
            let mut bytes = [0xcdu8; 14];
            let info = bytes.as_mut_ptr().add(1).cast::<i32>();
            assert_eq!(GetCharWidthInfo(dc, info), TRUE);
            assert_eq!(
                info.cast::<[i32; 3]>().read_unaligned(),
                [
                    gdi_muldiv(be16(&hhea, 12).unwrap() as i16 as i32, 16, units),
                    gdi_muldiv(be16(&hhea, 14).unwrap() as i16 as i32, 16, units),
                    0,
                ]
            );
            assert_eq!((bytes[0], bytes[13]), (0xcd, 0xcd));
            assert_eq!(GetCharWidthInfo(dc, null_mut()), FALSE);
            let count = GetKerningPairsW(dc, 0, null_mut());
            let ansi = GetKerningPairsA(dc, 0, null_mut());
            assert_eq!(GetFontLanguageInfo(dc) & 8 != 0, count != 0);
            assert_eq!(FontIsLinked(dc), TRUE);
            assert!(ansi <= count);
            let mut raw = [0xa5u8; 10];
            let entry = raw.as_mut_ptr().add(1);
            if count != 0 {
                assert_eq!(GetKerningPairsW(dc, 1, entry), 1);
                let pair = entry.cast::<KernPair>().read_unaligned();
                assert_ne!(pair.first, 0);
                assert_ne!(pair.second, 0);
            }
            if ansi != 0 {
                assert_eq!(GetKerningPairs(dc, 1, entry), 1);
                let pair = entry.cast::<KernPair>().read_unaligned();
                assert!(pair.first < 256 && pair.second < 256);
            }
            assert_eq!((raw[0], raw[9]), (0xa5, 0xa5));
            assert_eq!(GetKerningPairsW(dc, 0, entry), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(DeleteDC(dc), TRUE);
            assert_eq!(GetFontLanguageInfo(dc), GDI_ERROR);
            assert_eq!(FontIsLinked(dc), FALSE);
        }
    }

    #[test]
    fn wine12_outline_metrics_offsets_scaling_and_truncated_ansi_names() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut head = [0u8; 2];
            assert_eq!(
                GetFontData(dc, u32::from_le_bytes(*b"head"), 18, head.as_mut_ptr(), 2),
                2
            );
            let em = u16::from_be_bytes(head) as u32;
            let mut tm = TEXTMETRICW::default();
            assert_eq!(GetTextMetricsW(dc, &mut tm), TRUE);
            for wide in [false, true] {
                let n = outline_metrics(dc, 0, null_mut(), wide);
                assert!(n > 232 && n < 65536);
                let mut data = vec![0xa5u8; n as usize + 2];
                let p = data.as_mut_ptr().add(1);
                assert_eq!(outline_metrics(dc, n, p, wide), n);
                assert_eq!(p.cast::<u32>().read_unaligned(), n);
                assert_eq!(p.add(4).cast::<i32>().read_unaligned(), tm.tmHeight);
                let at = if wide { 96 } else { 92 };
                assert_eq!(p.add(at).cast::<u32>().read_unaligned(), em);
                for field in [200, 208, 216, 224] {
                    let off = p.add(field).cast::<usize>().read_unaligned();
                    assert!((232..n as usize).contains(&off));
                    if wide {
                        assert_eq!(off & 1, 0);
                        assert!((off..n as usize).step_by(2).any(|i| p
                            .add(i)
                            .cast::<u16>()
                            .read_unaligned()
                            == 0));
                    } else {
                        assert!(data[off + 1..=n as usize].contains(&0));
                    }
                }
                assert_eq!((data[0], data[n as usize + 1]), (0xa5, 0xa5));
                data.fill(0xa5);
                assert_eq!(outline_metrics(dc, 224, p, wide), 224);
                assert_eq!(p.cast::<u32>().read_unaligned(), if wide { n } else { 224 });
                assert_eq!(
                    p.add(200).cast::<usize>().read_unaligned(),
                    if wide { 232 } else { 0 }
                );
                assert!(data[225..].iter().all(|&v| v == 0xa5));
            }
            assert_eq!(GetOutlineTextMetricsA(0, 0, null_mut()), 0);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[repr(C)]
    #[derive(Default)]
    struct EnumProbe {
        dc: usize,
        calls: u32,
        valid: bool,
        wide: bool,
        stop: bool,
    }

    unsafe extern "win64" fn enum_probe(
        lf: u64,
        tm: u64,
        kind: u64,
        param: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let state = &mut *(param as *mut EnumProbe);
        let log = lf as *const u8;
        let metric = tm as *const u8;
        let offset = if state.wide { 56 } else { 52 };
        let ext = if state.wide { 60 } else { 56 };
        state.calls += 1;
        // Re-enter GDI from the callback while both enumeration objects
        // are live. This would deadlock if the object table were locked.
        state.valid = GetCurrentObject(state.dc, OBJ_FONT) != 0
            && kind != 0
            && log.cast::<i32>().read_unaligned() > 0
            && metric.cast::<i32>().read_unaligned() == log.cast::<i32>().read_unaligned()
            && log.add(23).read() == metric.add(offset).read()
            && metric.add(ext + 4).cast::<u32>().read_unaligned() > 0
            && !read_name(log.add(28), 31, state.wide)
                .unwrap_or_default()
                .is_empty();
        if state.stop {
            0
        } else {
            19
        }
    }

    #[test]
    fn wine12_font_callbacks_filter_and_stop_without_holding_the_dc_lock() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let callback = enum_probe as *const () as usize;
            let mut probe = EnumProbe {
                dc,
                stop: true,
                wide: true,
                ..Default::default()
            };
            let param = (&mut probe as *mut EnumProbe) as isize;
            assert_eq!(EnumFontsW(dc, null(), callback, param), 0);
            assert_eq!(probe.calls, 1);
            assert!(probe.valid);
            probe.wide = false;
            probe.valid = false;
            assert_eq!(EnumFontsA(dc, null(), callback, param), 0);
            assert_eq!(probe.calls, 2);
            assert!(probe.valid);
            assert_eq!(EnumFontFamiliesA(dc, b"\0".as_ptr(), callback, param), 1);
            assert_eq!(
                EnumFontFamiliesA(dc, b"Missing family 00917\0".as_ptr(), callback, param),
                1
            );
            assert_eq!(probe.calls, 2);
            let mut bytes = [0u8; 93];
            let log = bytes.as_mut_ptr().add(1);
            probe.stop = false;
            write_name(&mut bytes[29..61], "Helvetica", false);
            assert_eq!(EnumFontFamiliesExA(dc, log, callback, param, 0), 19);
            assert!(probe.valid);
            let total = probe.calls;
            probe.wide = true;
            bytes.fill(0);
            write_name(&mut bytes[29..], "helvetica", true);
            assert_eq!(EnumFontFamiliesExW(dc, log, callback, param, 0), 19);
            assert_eq!(probe.calls - total, total - 2);
            assert!(probe.valid);
            assert_eq!(EnumFontFamiliesExW(dc, log, 0, param, 0), 0);
            assert_eq!(EnumFontFamiliesExW(dc, log, callback, param, 1), 0);
            assert_eq!(DeleteDC(dc), TRUE);
            assert_eq!(EnumFontFamiliesW(dc, null(), callback, param), 0);
        }
    }

    #[test]
    fn wine12_enum_font_record_size_prefix_and_unaligned_abi() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let name: Vec<u16> = "Helvetica".encode_utf16().collect();
            let count = name.len() as u32;
            let mut size = [0xa5u8; 6];
            let p = size.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                enum_font_records(dc, count, name.as_ptr(), 1, p, null_mut()),
                TRUE
            );
            let required = p.read_unaligned();
            assert!(required >= 452);
            assert_eq!(required % 452, 0);
            let mut data = [0xcdu8; 454];
            let record = data.as_mut_ptr().add(1);
            p.write_unaligned(451);
            assert_eq!(
                enum_font_records(dc, count, name.as_ptr(), 1, p, record),
                FALSE
            );
            assert_eq!(p.read_unaligned(), required);
            assert_eq!(data, [0xcd; 454]);
            p.write_unaligned(452);
            assert_eq!(
                enum_font_records(dc, count, name.as_ptr(), 1, p, record),
                (required == 452) as BOOL
            );
            assert_eq!(p.read_unaligned(), required);
            assert_ne!(record.cast::<u32>().read_unaligned(), 0);
            assert_eq!(read_name(record.add(32), 31, true).unwrap(), "Helvetica");
            assert_eq!(record.add(4 + 23).read(), record.add(352 + 56).read());
            assert_eq!((size[0], size[5]), (0xa5, 0xa5));
            assert_eq!((data[0], data[453]), (0xcd, 0xcd));
            assert_eq!(
                enum_font_records(dc, 33, name.as_ptr(), 1, p, null_mut()),
                FALSE
            );
            assert_eq!(
                enum_font_records(dc, count, null(), 1, p, null_mut()),
                FALSE
            );
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wow_outline_uses_ansi_without_logfont_rotation() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let font = CreateFontW(-22, 0, 900, 900, 400, 0, 0, 0, 0, 0, 0, 0, 0, null());
            let old = SelectObject(dc, font);
            let matrix = [65536, 0, 0, 65536];
            let mut normal = [0u8; 20];
            let mut wow = [0u8; 20];
            assert_ne!(GetGlyphOutlineA(dc, 0x42, 0, normal.as_mut_ptr(), 0, null_mut(), matrix.as_ptr()), GDI_ERROR);
            assert_ne!(GetGlyphOutlineWow(dc, 0x42, 0, wow.as_mut_ptr(), 0, null_mut(), matrix.as_ptr()), GDI_ERROR);
            let rotated = normal.as_ptr().cast::<GlyphMetrics>().read_unaligned();
            let upright = wow.as_ptr().cast::<GlyphMetrics>().read_unaligned();
            assert!(rotated.cell_x == 0 && rotated.cell_y != 0);
            assert!(upright.cell_x != 0 && upright.cell_y == 0);
            assert_eq!(SelectObject(dc, old), font);
            assert_eq!(DeleteObject(font), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wine12_glyph_outline_validates_paths_pixels_matrix_and_small_outputs() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut raw = [0xcdu8; 22];
            let info = raw.as_mut_ptr().add(1);
            let mut matrix = [0u8; 17];
            let transform = matrix.as_mut_ptr().add(1).cast::<i32>();
            transform
                .cast::<[i32; 4]>()
                .write_unaligned([65536, 0, 0, 65536]);
            let mut glyph = 0u16;
            assert_eq!(GetGlyphIndicesA(dc, b"B".as_ptr(), 1, &mut glyph, 0), 1);
            assert_ne!(
                GetGlyphOutline(dc, 0x8042, 0, info, 0, null_mut(), transform),
                GDI_ERROR
            );
            let original = info.cast::<GlyphMetrics>().read_unaligned();
            assert!(original.width > 1 && original.height > 1 && original.cell_x > 0);
            assert_eq!((raw[0], raw[21]), (0xcd, 0xcd));
            for mode in 1..=6 {
                let bytes = GetGlyphOutlineW(dc, 66, mode, info, 0, null_mut(), transform);
                assert!(bytes > 0 && bytes <= 65536);
                let mut buffer = vec![0xcdu8; bytes as usize + 2];
                let p = buffer.as_mut_ptr().add(1);
                assert_eq!(
                    GetGlyphOutlineW(dc, 66, mode, info, bytes - 1, p, transform),
                    GDI_ERROR
                );
                assert!(buffer.iter().all(|&v| v == 0xcd));
                assert_eq!(
                    GetGlyphOutlineA(dc, glyph as u32, mode | 0x80, info, bytes, p, transform),
                    bytes
                );
                assert_eq!(info.cast::<GlyphMetrics>().read_unaligned(), original);
                assert_eq!((buffer[0], buffer[bytes as usize + 1]), (0xcd, 0xcd));
                if mode == 2 || mode == 3 {
                    let mut start = 0usize;
                    while start < bytes as usize {
                        let len = p.add(start).cast::<u32>().read_unaligned() as usize;
                        assert!(len > 16 && start + len <= bytes as usize);
                        assert_eq!(p.add(start + 4).cast::<u32>().read_unaligned(), 24);
                        let mut at = start + 16;
                        while at < start + len {
                            assert!(at + 4 <= start + len);
                            let [kind, count] = p.add(at).cast::<[u16; 2]>().read_unaligned();
                            assert!((1..=3).contains(&kind) && count >= kind);
                            if mode == 3 {
                                assert_ne!(kind, 2);
                            }
                            at += 4 + 8 * count as usize;
                        }
                        assert_eq!(at, start + len);
                        start += len;
                    }
                    assert_eq!(start, bytes as usize);
                } else {
                    let pixels = &buffer[1..=bytes as usize];
                    let pitch = if mode == 1 {
                        original.width.div_ceil(32) * 4
                    } else {
                        original.width.div_ceil(4) * 4
                    };
                    assert_eq!(bytes, original.height * pitch);
                    assert!(pixels.iter().any(|&v| v != 0));
                    if mode != 1 {
                        let maximum = 1u8 << ((mode - 3) * 2);
                        assert!(pixels.iter().all(|&v| v <= maximum));
                    }
                }
            }
            transform
                .cast::<[i32; 4]>()
                .write_unaligned([0, 65536, -65536, 0]);
            assert_ne!(
                GetGlyphOutlineW(dc, 66, 0, info, 0, null_mut(), transform),
                GDI_ERROR
            );
            let rotated = info.cast::<GlyphMetrics>().read_unaligned();
            assert_eq!(
                (rotated.width, rotated.height),
                (original.height, original.width)
            );
            assert_eq!((rotated.cell_x, rotated.cell_y), (0, -original.cell_x));
            assert_eq!(
                GetGlyphOutlineW(dc, 32, 2, info, 0, null_mut(), transform),
                0
            );
            let blank = info.cast::<GlyphMetrics>().read_unaligned();
            assert_eq!((blank.width, blank.height), (1, 1));
            let before = raw;
            let mut out = [0u8; 8];
            assert_eq!(
                GetGlyphOutlineW(dc, 32, 1, info, 8, out.as_mut_ptr(), transform),
                GDI_ERROR
            );
            assert_eq!(
                GetGlyphOutlineW(dc, 66, 7, info, 0, null_mut(), transform),
                GDI_ERROR
            );
            crate::teb::set_last_error(0x1234);
            assert_eq!(
                GetGlyphOutlineW(dc, 66, 0, info, 0, null_mut(), null()),
                GDI_ERROR
            );
            assert_eq!(crate::teb::last_error(), 0x1234);
            assert_eq!(raw, before);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wine12_character_placement_orders_real_glyphs_and_clips_arrays() {
        unsafe {
            type Place = unsafe extern "win64" fn(usize, LPCWSTR, i32, i32, *mut u8, u32) -> u32;
            let place: Place =
                std::mem::transmute(crate::lookup("gdi32.dll", "GetCharacterPlacementW").unwrap());
            let dc = CreateCompatibleDC(0);
            let mut raw = [0xa5u8; 66];
            let result = raw.as_mut_ptr().add(1);
            let mut text = [0xcdu8; 14];
            let mut order = [0xffff_ffff; 6];
            let mut dx = [-1; 6];
            let mut caret = [-1; 6];
            let mut classes = [0xcd; 6];
            let mut glyphs = [0xffff; 6];
            let outputs = Placement {
                size: 64,
                output: text.as_mut_ptr().add(1),
                order: order.as_mut_ptr(),
                dx: dx.as_mut_ptr(),
                caret: caret.as_mut_ptr(),
                classes: classes.as_mut_ptr(),
                glyphs: glyphs.as_mut_ptr(),
                count: 6,
                max_fit: -1,
            };
            let store = |v: Placement| result.cast::<Placement>().write_unaligned(v);
            let load = || result.cast::<Placement>().read_unaligned();
            store(outputs);
            let logical = [65u16, 0x05d0, 0x05d1, 66];
            let visual = [65u16, 0x05d1, 0x05d0, 66];
            let mut reference = [0; 4];
            assert_eq!(
                GetGlyphIndicesW(dc, visual.as_ptr(), 4, reference.as_mut_ptr(), 0),
                4
            );
            let extent = place(dc, logical.as_ptr(), 4, 0, result, GCP_REORDER);
            assert_ne!(extent, 0);
            assert_eq!(extent, place(dc, logical.as_ptr(), 4, 0, null_mut(), 0));
            assert_eq!((load().count, load().max_fit), (4, 4));
            assert_eq!(&order[..4], &[0, 2, 1, 3]);
            assert_eq!(&classes[..4], &[1, 2, 2, 1]);
            assert_eq!(&glyphs[..4], &reference);
            assert_eq!(outputs.output.cast::<[u16; 4]>().read_unaligned(), visual);
            assert_eq!((text[0], text[9]), (0xcd, 0xcd));
            assert_eq!(dx[..4].iter().sum::<i32>(), (extent & 0xffff) as i32);
            assert_eq!(
                &caret[..4],
                &[
                    0,
                    dx[0] + dx[1] + dx[2],
                    dx[0] + dx[1],
                    dx[0] + dx[1] + dx[2]
                ]
            );
            assert_eq!(order[4], u32::MAX);
            assert_eq!(dx[4], -1);
            assert_eq!(glyphs[4], 0xffff);
            assert_eq!((raw[0], raw[65]), (0xa5, 0xa5));

            store(outputs);
            let ascii = b"A B";
            let base = GetCharacterPlacementA(dc, ascii.as_ptr(), 3, 0, result, 0);
            assert_eq!(&text[1..4], ascii);
            assert_eq!((load().count, load().max_fit), (3, 3));
            let first = dx[0];
            let space = dx[1];
            let width = (base & 0xffff) as i32;
            let target = width + 11;
            assert_eq!(
                GetCharacterPlacementA(
                    dc,
                    ascii.as_ptr(),
                    3,
                    target,
                    result,
                    GCP_MAXEXTENT | GCP_JUSTIFY
                ) & 0xffff,
                target as u32
            );
            assert_eq!(
                (dx[0], dx[1], caret[2]),
                (first, space + 11, first + space + 11)
            );
            text.fill(0xcd);
            dx.fill(-1);
            assert_eq!(
                GetCharacterPlacementA(dc, ascii.as_ptr(), 3, first, result, GCP_MAXEXTENT)
                    & 0xffff,
                first as u32
            );
            assert_eq!((load().count, load().max_fit), (1, 1));
            assert_eq!(&text[..3], &[0xcd, b'A', 0xcd]);
            assert_eq!(&dx[..2], &[first, -1]);
            assert_eq!(
                GetCharacterPlacementA(dc, ascii.as_ptr(), 3, 0, result, 0),
                base
            );
            assert_eq!((load().count, load().max_fit), (1, 3));
            assert_eq!(dx[1], -1);
            let before = raw;
            assert_eq!(place(dc, logical.as_ptr(), 0, 0, result, 0), 0);
            assert_eq!(place(dc, logical.as_ptr(), 4, 0, result, 0x200), 0);
            assert_eq!(crate::teb::last_error(), 50);
            assert_eq!(place(dc, null(), 4, 0, result, 0), 0);
            assert_eq!(raw, before);
            store(Placement {
                size: 32,
                ..outputs
            });
            assert_eq!(place(dc, logical.as_ptr(), 4, 0, result, 0), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wine12_character_placement_applies_font_kerning_once_per_pair() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let (font, _) = text::selected_font(dc).unwrap();
            let face = native::Face::new(&font).unwrap();
            let pair = kerning_pairs(&face, None)
                .unwrap_or_default()
                .into_iter()
                .find(|p| p.amount != 0);
            if let Some(pair) = pair {
                let mut dx = [0; 2];
                let mut caret = [0; 2];
                let mut placement = Placement {
                    size: 64,
                    output: null_mut(),
                    order: null_mut(),
                    dx: dx.as_mut_ptr(),
                    caret: caret.as_mut_ptr(),
                    classes: null_mut(),
                    glyphs: null_mut(),
                    count: 2,
                    max_fit: 0,
                };
                let text = [pair.first, pair.second];
                let p = (&mut placement as *mut Placement).cast();
                let plain = GetCharacterPlacementW(dc, text.as_ptr(), 2, 0, p, 0);
                let widths = dx;
                let before = caret;
                let kerned = GetCharacterPlacementW(dc, text.as_ptr(), 2, 0, p, GCP_USEKERNING);
                assert_eq!(kerned as i32, plain as i32 + pair.amount);
                assert_eq!(dx, [widths[0] + pair.amount, widths[1]]);
                assert_eq!(caret, [0, before[1] + pair.amount]);
            }
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wine12_realization_info_validates_versions_and_reads_whole_font_files() {
        unsafe {
            type Realize = unsafe extern "win64" fn(usize, *mut u32) -> BOOL;
            let realize: Realize =
                std::mem::transmute(crate::lookup("gdi32.dll", "GetFontRealizationInfo").unwrap());
            let dc = CreateCompatibleDC(0);
            let mut raw = [0xcdu8; 26];
            let info = raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(GdiRealizationInfo(dc, info), TRUE);
            assert_eq!(raw[13], 0xcd);
            let legacy = info.cast::<[u32; 3]>().read_unaligned();
            assert_eq!(legacy[0], 3);
            assert!(legacy[1] != 0 && legacy[2] != 0);
            info.write_unaligned(28);
            assert_eq!(realize(dc, info), FALSE);
            info.write_unaligned(16);
            assert_eq!(realize(dc, info), TRUE);
            assert_eq!(info.add(1).cast::<[u32; 3]>().read_unaligned(), legacy);
            assert_eq!(raw[17], 0xcd);
            info.write_unaligned(24);
            assert_eq!(realize(dc, info), TRUE);
            assert_eq!(info.add(1).cast::<[u32; 3]>().read_unaligned(), legacy);
            assert_eq!(info.add(4).read_unaligned(), 1);
            assert_eq!(info.add(5).read_unaligned() >> 16, 0);
            assert_eq!((raw[0], raw[25]), (0xcd, 0xcd));

            let id = legacy[2];
            let mut size = [0xcdu8; 10];
            let needed = size.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(GetFontFileInfo(id, 1, null_mut(), 0, needed), FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(needed.read_unaligned(), 0);
            assert_eq!(GetFontFileInfo(id, 0, null_mut(), 0, needed), FALSE);
            assert_eq!(crate::teb::last_error(), 122);
            let bytes = needed.read_unaligned();
            assert!(bytes >= 24 && bytes % 2 == 0);
            let mut file = vec![0xa5u8; bytes + 2];
            let out = file.as_mut_ptr().add(1);
            assert_eq!(GetFontFileInfo(id, 0, out, bytes - 1, null_mut()), FALSE);
            assert!(file.iter().all(|&b| b == 0xa5));
            assert_eq!(GetFontFileInfo(id, 0, out, bytes, needed), TRUE);
            assert_eq!((size[0], size[9]), (0xcd, 0xcd));
            assert_eq!((file[0], file[bytes + 1]), (0xa5, 0xa5));
            let length = out.add(8).cast::<u64>().read_unaligned();
            let collection = GetFontData(dc, u32::from_le_bytes(*b"ttcf"), 0, null_mut(), 0);
            let tag = if collection != GDI_ERROR {
                u32::from_le_bytes(*b"ttcf")
            } else {
                0
            };
            assert_eq!(length, GetFontData(dc, tag, 0, null_mut(), 0) as u64);
            let mut control = [0u8; 14];
            assert_eq!(GetFontData(dc, tag, 2, control.as_mut_ptr(), 14), 14);
            let mut sample = [0xccu8; 16];
            let p = sample.as_mut_ptr().add(1);
            assert_eq!(GetFontFileData(id, 0, 2, p, 14), TRUE);
            assert_eq!(&sample[1..15], &control);
            let before = sample;
            for offset in [length - 13, u64::MAX - 5, u64::MAX] {
                assert_eq!(GetFontFileData(id, 0, offset, p, 14), FALSE);
                assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            }
            assert_eq!(GetFontFileData(id, 0, 2, p, 0), FALSE);
            assert_eq!(crate::teb::last_error(), 998);
            assert_eq!(sample, before);
            assert_eq!(DeleteDC(dc), TRUE);
            assert_eq!(realize(dc, info), FALSE);
        }
    }

    #[test]
    fn wine12_private_fonts_copy_bytes_and_follow_handle_lifetimes() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut info = [24u32, 0, 0, 0, 0, 0];
            assert_eq!(GetFontRealizationInfo(dc, info.as_mut_ptr()), TRUE);
            let mut header = [0u64; 128];
            assert_eq!(
                GetFontFileInfo(info[3], 0, header.as_mut_ptr().cast(), 1024, null_mut()),
                TRUE
            );
            let mut data = vec![0; header[1] as usize];
            assert_eq!(
                GetFontFileData(info[3], 0, 0, data.as_mut_ptr(), data.len()),
                TRUE
            );
            let offsets = sfnt_offsets(&data).unwrap();
            let original = data[..16].to_vec();
            let mut count = [0xa5u8; 6];
            let n = count.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(AddFontMemResourceEx(null(), 1, null(), n), 0);
            assert_eq!(AddFontMemResourceEx(data.as_ptr(), 0, null(), n), 0);
            assert_eq!(AddFontMemResourceEx(data.as_ptr(), 12, null(), n), 0);
            assert_eq!(count, [0xa5; 6]);
            let handle = AddFontMemResourceEx(data.as_ptr(), data.len() as u32, null(), n);
            assert_ne!(handle, 0);
            assert_eq!(n.read_unaligned() as usize, offsets.len());
            assert_eq!((count[0], count[5]), (0xa5, 0xa5));
            let family = {
                let map = registrations().lock().unwrap();
                let resource = map.get(&handle).unwrap();
                assert_eq!(resource.flags, FR_PRIVATE | FR_NOT_ENUM);
                resource.data.members[info[5] as usize].names[1].clone()
            };
            data.fill(0); // The registration owns its copy.
            let mut font = stock_font(SYSTEM_FONT).unwrap();
            font.face = family;
            let hfont = insert_font(font.clone());
            let old = SelectObject(dc, hfont);
            assert!(text::selected_font(dc).unwrap().0.private_face.is_some());
            assert_eq!(RemoveFontMemResourceEx(handle), TRUE);
            assert_eq!(RemoveFontMemResourceEx(handle), FALSE);
            assert!(bind_font(&font).is_none());
            // Existing HFONTs and realized data remain valid. The memory
            // resource has no Windows path or modification timestamp.
            assert_eq!(GetFontRealizationInfo(dc, info.as_mut_ptr()), TRUE);
            let id = info[3];
            assert_eq!(
                GetFontFileInfo(id, 0, header.as_mut_ptr().cast(), 24, null_mut()),
                TRUE
            );
            assert_eq!(
                (header[0], header[1], header[2] as u16),
                (0, data.len() as u64, 0)
            );
            assert_eq!(GetFontFileData(id, 0, 0, data.as_mut_ptr(), 16), TRUE);
            assert_eq!(&data[..16], &original);
            assert_eq!(
                GetFontData(dc, 0, 0, null_mut(), 0),
                data.len() as u32 - offsets[info[5] as usize]
            );
            assert_eq!(
                GetFontData(dc, u32::from_le_bytes(*b"head"), 12, data.as_mut_ptr(), 4),
                4
            );
            assert_eq!(&data[..4], &[0x5f, 0x0f, 0x3c, 0xf5]);
            assert_eq!(SelectObject(dc, old), hfont);
            assert_eq!(DeleteObject(hfont), TRUE);
            assert_eq!(GetFontFileData(id, 0, 0, data.as_mut_ptr(), 16), FALSE);
            assert_eq!(
                GetFontFileInfo(id, 0, header.as_mut_ptr().cast(), 24, null_mut()),
                FALSE
            );
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wine12_resource_flags_native_filename_bounds_and_invalid_tables() {
        unsafe {
            let name: Vec<u16> = "missing_937282.ttf".encode_utf16().chain([0]).collect();
            assert_eq!(AddFontResourceExW(name.as_ptr(), 0x80, null()), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                font_resource_w(name.as_ptr(), name.len() as u32 - 1, 1, 0, 0, null(), true),
                0
            );
            assert_eq!(
                font_resource_w(name.as_ptr(), name.len() as u32, 2, 0, 0, null(), true),
                0
            );
            assert_eq!(AddFontResourceA(null()), 0);
            let multi: Vec<u16> = "outline.pfb|metrics.pfm"
                .encode_utf16()
                .chain([0])
                .collect();
            assert_eq!(AddFontResourceW(multi.as_ptr()), 0);
            assert_eq!(
                crate::teb::last_error(),
                crate::types::err::ERROR_NOT_SUPPORTED
            );
            assert_eq!(RemoveFontResourceW(multi.as_ptr()), FALSE);
            assert_eq!(
                crate::teb::last_error(),
                crate::types::err::ERROR_NOT_SUPPORTED
            );
            assert_eq!(RemoveFontResourceW(null()), FALSE);
            assert_eq!(
                RemoveFontResourceExA(b"\0".as_ptr(), FR_PRIVATE, null()),
                FALSE
            );
            assert_eq!(RemoveFontMemResourceEx(0), FALSE);
            let mut directory = [0u8; 28];
            directory[..6].copy_from_slice(&[0, 1, 0, 0, 0, 1]);
            directory[24..].copy_from_slice(&u32::MAX.to_be_bytes());
            assert!(sfnt_offsets(&directory).is_none());
            assert!(sfnt_offsets(b"ttcf\0\x01\0\0\xff\xff\xff\xff").is_none());
        }
    }

    #[test]
    fn wine12_scalable_font_directory_and_resource_container_roundtrip() {
        unsafe {
            let font = stock_font(SYSTEM_FONT).unwrap();
            let face = native::Face::new(&font).unwrap();
            let file = face.file(false).unwrap();
            let mut bytes = vec![0u8; file.length as usize];
            file.copy(0, bytes.as_mut_ptr(), bytes.len()).unwrap();
            let name = r"C:\Fonts\Portable.ttf";
            for hidden in [false, true] {
                let (dir, used) = font_directory(&bytes, hidden).unwrap();
                assert_eq!(dir.len(), 251);
                assert_eq!(&dir[6..10], &[0x95, 0, 0, 0]);
                assert_eq!(&dir[109..113], &[0x76, 0, 0, 0]);
                assert_eq!(dir[70] & 0x80 != 0, hidden);
                assert_eq!(dir[118..used].iter().filter(|&&b| b == 0).count(), 3);
                assert!(dir[used..].iter().all(|&v| v == 0));
                let mut image = fot_bytes(name, &dir).unwrap();
                assert_eq!(image.len() % 16, 0);
                assert_eq!(fot_target(&image), Some((name, hidden)));
                for len in [0, 64, 128, 192, 256, image.len() - 1] {
                    assert!(fot_target(&image[..len]).is_none());
                }
                image[192] = 32; // Invalid NE resource alignment shift.
                assert!(fot_target(&image).is_none());
                image[192] = 4;
                image[128 + 0x1c] = 1; // A module with a code segment is not a font resource.
                assert!(fot_target(&image).is_none());
            }
            let path: Vec<u16> = name.encode_utf16().chain([0]).collect();
            let mut out = [0xcdu8; 253];
            let p = out.as_mut_ptr().add(1);
            let n = path.len() as u32 * 2;
            assert_eq!(make_font_dir(0, p, 250, path.as_ptr(), n), 0);
            assert_eq!(make_font_dir(0, p, 251, path.as_ptr(), n - 2), 0);
            assert_eq!(make_font_dir(0, p, 251, path.as_ptr(), n + 2), 0);
            assert_eq!(out, [0xcd; 253]);
            assert_eq!(
                CreateScalableFontResourceA(0, null(), null(), null()),
                FALSE
            );
            assert_eq!(
                CreateScalableFontResourceW(0, path.as_ptr(), null(), null()),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn wine12_installed_resource_info_reads_only_live_file_registrations() {
        unsafe {
            type Query = unsafe extern "win64" fn(LPCWSTR, *mut u32, *mut u8, u32) -> BOOL;
            let query: Query =
                std::mem::transmute(crate::lookup("gdi32.dll", "GetFontResourceInfoW").unwrap());
            let dc = CreateCompatibleDC(0);
            let mut info = [24u32, 0, 0, 0, 0, 0];
            assert_eq!(GetFontRealizationInfo(dc, info.as_mut_ptr()), TRUE);
            let mut header = [0u64; 128];
            assert_eq!(
                GetFontFileInfo(info[3], 0, header.as_mut_ptr().cast(), 1024, null_mut()),
                TRUE
            );
            let mut data = vec![0; header[1] as usize];
            assert_eq!(
                GetFontFileData(info[3], 0, 0, data.as_mut_ptr(), data.len()),
                TRUE
            );
            assert_eq!(DeleteDC(dc), TRUE);

            // Install only in the in-process registry. This test makes
            // no files and does not require a preexisting Windows tree.
            let path = crate::path::absolute(r"C:\Fonts\font-query-test.ttc");
            let name: Vec<_> = path.encode_utf16().chain([0]).collect();
            let mut bytes = [0xccu8; 6];
            let size = bytes.as_mut_ptr().add(1).cast::<u32>();
            size.write_unaligned(0);
            assert_eq!(query(name.as_ptr(), size, null_mut(), 0), FALSE);
            let (_, faces) = add_resource(&data, FR_PRIVATE, path.clone(), 0).unwrap();
            assert!(faces > 0);
            for kind in 0..=4 {
                size.write_unaligned(0);
                assert_eq!(query(name.as_ptr(), size, null_mut(), kind), TRUE);
                let required = size.read_unaligned() as usize;
                assert!(required >= 4);
                assert_eq!(query(name.as_ptr(), size, null_mut(), kind), FALSE);
                assert_eq!(size.read_unaligned() as usize, required);
                let mut result = vec![0xcc; required + 2];
                let out = result.as_mut_ptr().add(1);
                size.write_unaligned(required as u32 - 1);
                assert_eq!(query(name.as_ptr(), size, out, kind), FALSE);
                assert_eq!(size.read_unaligned() as usize, required);
                assert!(result.iter().all(|&b| b == 0xcc));
                assert_eq!(query(name.as_ptr(), size, out, kind), TRUE);
                assert_eq!(size.read_unaligned() as usize, required);
                assert_eq!(
                    (bytes[0], bytes[5], result[0], result[required + 1]),
                    (0xcc, 0xcc, 0xcc, 0xcc)
                );
                match kind {
                    0 => assert_eq!(out.cast::<u32>().read_unaligned(), faces),
                    1 => {
                        assert_ne!(out.cast::<u16>().read_unaligned(), 0);
                        assert_eq!(out.add(required - 4).cast::<u32>().read_unaligned(), 0);
                    }
                    2 => {
                        assert_eq!(required, faces as usize * 92);
                        for i in 0..faces as usize {
                            assert_ne!(out.add(92 * i + 28).cast::<u16>().read_unaligned(), 0);
                        }
                    }
                    3 => assert!(out.cast::<u32>().read_unaligned() <= 1),
                    4 => {
                        assert_eq!(required, 2 * name.len());
                        for (i, &ch) in name.iter().enumerate() {
                            assert_eq!(out.cast::<u16>().add(i).read_unaligned(), ch);
                        }
                    }
                    _ => unreachable!(),
                }
            }
            size.write_unaligned(0);
            assert_eq!(query(name.as_ptr(), size, null_mut(), u32::MAX), FALSE);
            assert_eq!(
                RemoveFontResourceExW(name.as_ptr(), FR_PRIVATE, null()),
                TRUE
            );
            assert_eq!(query(name.as_ptr(), size, null_mut(), 0), FALSE);
        }
    }

    #[test]
    fn wine12_aspect_filter_follows_saved_font_mapper_flags() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut data = [0xccu8; 10];
            let out = data.as_mut_ptr().add(1).cast::<SIZE>();
            assert_eq!(GetAspectRatioFilterEx(dc, null_mut()), FALSE);
            assert_eq!(GetAspectRatioFilterEx(dc, out), TRUE);
            let disabled = out.read_unaligned();
            assert_eq!((disabled.cx, disabled.cy), (0, 0));
            let saved = SaveDC(dc);
            assert_ne!(saved, 0);
            assert_eq!(SetMapperFlags(dc, 1), 0);
            let mut tm = TEXTMETRICW::default();
            assert_eq!(GetTextMetricsW(dc, &mut tm), TRUE);
            assert_eq!(GetAspectRatioFilterEx(dc, out), TRUE);
            let enabled = out.read_unaligned();
            assert_eq!(
                (enabled.cx, enabled.cy),
                (tm.tmDigitizedAspectX, tm.tmDigitizedAspectY)
            );
            assert!(enabled.cx > 0 && enabled.cy > 0);
            assert_eq!(RestoreDC(dc, saved), TRUE);
            assert_eq!(GetAspectRatioFilterEx(dc, out), TRUE);
            let restored = out.read_unaligned();
            assert_eq!((restored.cx, restored.cy), (0, 0));
            assert_eq!((data[0], data[9]), (0xcc, 0xcc));
            assert_eq!(DeleteDC(dc), TRUE);
            assert_eq!(GetAspectRatioFilterEx(dc, out), FALSE);
        }
    }

    #[test]
    fn wine12_design_vectors_validate_fixed_point_domains_and_order() {
        let mut table = vec![0; 56];
        table[..12].copy_from_slice(&[0, 1, 0, 0, 0, 16, 0, 2, 0, 2, 0, 20]);
        for (index, (tag, range)) in [(b"wght", [100i32, 400, 900]), (b"slnt", [-90, 0, 90])]
            .into_iter()
            .enumerate()
        {
            let axis = &mut table[16 + 20 * index..];
            axis[..4].copy_from_slice(tag);
            for (field, value) in axis[4..16].chunks_exact_mut(4).zip(range) {
                field.copy_from_slice(&(value << 16).to_be_bytes());
            }
        }
        assert_eq!(
            design_axes(&table, &[650, -17]),
            Some(vec![
                (u32::from_be_bytes(*b"wght"), 650., 400.),
                (u32::from_be_bytes(*b"slnt"), -17., 0.)
            ])
        );
        assert!(design_axes(&table, &[650]).is_none());
        assert!(design_axes(&table, &[650, -91]).is_none());
        assert!(design_axes(&table, &[i32::MAX, 0]).is_none());
        for end in 0..table.len() {
            assert!(design_axes(&table[..end], &[650, 0]).is_none());
        }
        table[36..40].copy_from_slice(b"wght");
        assert!(design_axes(&table, &[650, 0]).is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn wine12_extended_fonts_apply_variations_to_real_glyph_metrics() {
        unsafe {
            let mut raw = [0u8; 421];
            let input = raw.as_mut_ptr().add(1);
            input.cast::<i32>().write_unaligned(-64);
            // Skia uses legacy GX factors. Its default wght/wdth is
            // (1, 1), (3, 1) changes ink metrics, and 4 exceeds the
            // font's declared wght maximum of 3.2.
            std::ptr::copy_nonoverlapping(b"Skia".as_ptr(), input.add(28), 4);
            input.add(192).cast::<u32>().write_unaligned(2);
            input.add(196).cast::<i32>().write_unaligned(1);
            input.add(200).cast::<i32>().write_unaligned(1);
            let normal = CreateFontIndirectExA(input);
            assert_ne!(normal, 0);
            input.add(196).cast::<i32>().write_unaligned(4);
            assert_eq!(CreateFontIndirectExA(input), 0);
            assert_eq!(
                crate::teb::last_error(),
                crate::types::err::ERROR_NOT_SUPPORTED
            );
            input
                .add(28)
                .cast::<[u16; 4]>()
                .write_unaligned([83, 107, 105, 97]);
            input.add(352).cast::<u32>().write_unaligned(2);
            input.add(356).cast::<i32>().write_unaligned(3);
            input.add(360).cast::<i32>().write_unaligned(1);
            let bold = CreateFontIndirectExW(input);
            assert_ne!(bold, 0);
            let dc = CreateCompatibleDC(0);
            let old = SelectObject(dc, normal);
            let mut regular = [[0i32; 3]; 26];
            let mut heavier = [[0i32; 3]; 26];
            assert_eq!(
                GetCharABCWidthsW(dc, 65, 90, regular.as_mut_ptr().cast()),
                TRUE
            );
            assert_eq!(SelectObject(dc, bold), normal);
            assert_eq!(
                GetCharABCWidthsW(dc, 65, 90, heavier.as_mut_ptr().cast()),
                TRUE
            );
            assert_ne!(regular, heavier);
            assert_eq!(SelectObject(dc, old), bold);
            assert_eq!(DeleteObject(bold), TRUE);
            assert_eq!(DeleteObject(normal), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn wine12_gcp_ligatures_limit_clusters_and_keep_glyph_advances() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut lf = [0u8; 92];
            lf[..4].copy_from_slice(&(-48i32).to_le_bytes());
            for (dst, unit) in lf[28..]
                .chunks_exact_mut(2)
                .zip("Hiragino Sans".encode_utf16())
            {
                dst.copy_from_slice(&unit.to_le_bytes());
            }
            let font = CreateFontIndirectW(lf.as_ptr());
            let old = SelectObject(dc, font);
            let mut ids = [0u16; 4];
            let mut order = [u32::MAX; 4];
            let mut dx = [-1; 4];
            let mut caret = [-1; 4];
            let mut result = Placement {
                size: 64,
                output: null_mut(),
                order: order.as_mut_ptr(),
                dx: dx.as_mut_ptr(),
                caret: caret.as_mut_ptr(),
                classes: null_mut(),
                glyphs: ids.as_mut_ptr(),
                count: 3,
                max_fit: -1,
            };
            let placed = (&mut result as *mut Placement).cast::<u8>();
            let ffi = [102u16, 102, 105];
            let extent = GetCharacterPlacementW(dc, ffi.as_ptr(), 3, 0, placed, GCP_LIGATE);
            assert_ne!(extent, 0);
            assert_eq!((result.count, result.max_fit), (1, 3));
            assert_eq!(order, [0, 0, 0, u32::MAX]);
            assert_eq!(caret, [0, 0, 0, -1]);
            assert_eq!(dx[0], (extent & 0xffff) as i32);
            assert_eq!(dx[1], -1);
            let mut expected = 0;
            assert_eq!(GetCharWidthI(dc, 0, 1, ids.as_ptr(), &mut expected), TRUE);
            assert_eq!(dx[0], expected);
            assert_ne!(ids[0], 0);
            result.count = 3;
            ids[0] = 2;
            assert_ne!(
                GetCharacterPlacementW(dc, ffi.as_ptr(), 3, 0, placed, GCP_LIGATE),
                0
            );
            assert_eq!((result.count, result.max_fit), (2, 3));
            // This face has an ff lookup before its fi lookup.
            assert_eq!(order, [0, 0, 1, u32::MAX]);
            result.count = 3;
            ids[0] = 1;
            assert_ne!(
                GetCharacterPlacementW(dc, ffi.as_ptr(), 3, 0, placed, GCP_LIGATE),
                0
            );
            assert_eq!((result.count, result.max_fit), (3, 3));
            assert_eq!(order, [0, 1, 2, u32::MAX]);
            let mut unchanged = [0u16; 3];
            assert_eq!(
                GetGlyphIndicesW(dc, ffi.as_ptr(), 3, unchanged.as_mut_ptr(), 0),
                3
            );
            assert_eq!(&ids[..3], &unchanged);
            assert_eq!(SelectObject(dc, old), font);
            assert_eq!(DeleteObject(font), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wine12_gcp_directional_classes_mirroring_and_arabic_links() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut lf = [0u8; 60];
            lf[..4].copy_from_slice(&(-32i32).to_le_bytes());
            lf[23] = 178;
            lf[28..33].copy_from_slice(b"Arial");
            let font = CreateFontIndirectA(lf.as_ptr());
            let old = SelectObject(dc, font);
            let mut ids = [0u16; 4];
            let mut order = [u32::MAX; 4];
            let mut output = [0u16; 4];
            let mut classes = [2u8, 2, 2, 0xcc];
            let mut result = Placement {
                size: 64,
                output: output.as_mut_ptr().cast(),
                order: order.as_mut_ptr(),
                dx: null_mut(),
                caret: null_mut(),
                classes: classes.as_mut_ptr(),
                glyphs: ids.as_mut_ptr(),
                count: 3,
                max_fit: 0,
            };
            let placed = (&mut result as *mut Placement).cast::<u8>();
            let latin = [65u16, 40, 66];
            let flags = GCP_REORDER | GCP_CLASSIN;
            assert_ne!(
                GetCharacterPlacementW(dc, latin.as_ptr(), 3, 0, placed, flags),
                0
            );
            assert_eq!(order, [2, 1, 0, u32::MAX]);
            assert_eq!(output, [66, 41, 65, 0]);
            assert_eq!(classes, [2, 2, 2, 0xcc]);
            assert_ne!(
                GetCharacterPlacementW(dc, latin.as_ptr(), 3, 0, placed, flags | GCP_SYMSWAPOFF),
                0
            );
            assert_eq!(output, [66, 40, 65, 0]);
            classes[0] = 0xc1;
            assert_eq!(
                GetCharacterPlacementW(dc, latin.as_ptr(), 3, 0, placed, flags),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(classes, [0xc1, 2, 2, 0xcc]);
            assert_ne!(
                GetCharacterPlacementW(dc, &0x31u16, 1, 0, placed, GCP_NUMERICSLOCAL),
                0
            );
            assert_eq!(output[0], 0x661);
            assert_ne!(
                GetCharacterPlacementW(dc, &0x664u16, 1, 0, placed, GCP_NUMERICSLATIN),
                0
            );
            assert_eq!(output[0], 0x34);
            assert_eq!(
                GetCharacterPlacementW(
                    dc,
                    &0x31u16,
                    1,
                    0,
                    placed,
                    GCP_NUMERICSLOCAL | GCP_NUMERICSLATIN
                ),
                0
            );
            let mut expected = 0u16;
            for (links, shape) in [
                (0, 0xfe8fu16),
                (0x8000, 0xfe90),
                (0x4000, 0xfe91),
                (0xc000, 0xfe92),
            ] {
                ids[0] = links;
                assert_eq!(GetGlyphIndicesW(dc, &shape, 1, &mut expected, 0), 1);
                assert_ne!(expected, 0);
                assert_ne!(
                    GetCharacterPlacementW(dc, &0x628u16, 1, 0, placed, GCP_GLYPHSHAPE),
                    0
                );
                assert_eq!(ids[0], expected);
            }
            assert_eq!(SelectObject(dc, old), font);
            assert_eq!(DeleteObject(font), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn wine12_selected_width_scales_metrics_paths_and_extent() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut advances = [0.0f32; 2];
            let mut boxes = [0u32; 2];
            for (i, width) in [12i32, 24].into_iter().enumerate() {
                // A negative lfHeight asks for a 24-pixel em. Doubling
                // lfWidth changes horizontal advances only.
                let mut raw = [0u8; 61];
                let lf = raw.as_mut_ptr().add(1);
                lf.cast::<i32>().write_unaligned(-24);
                lf.add(4).cast::<i32>().write_unaligned(width);
                lf.add(16).cast::<i32>().write_unaligned(400);
                std::ptr::copy_nonoverlapping(b"Arial".as_ptr(), lf.add(28), 5);
                let font = CreateFontIndirectA(lf);
                assert_ne!(font, 0);
                let previous = SelectObject(dc, font);
                let mut tm = TEXTMETRICW::default();
                assert_eq!(GetTextMetricsW(dc, &mut tm), TRUE);
                assert_eq!((tm.tmHeight, tm.tmAveCharWidth), (24, width));
                assert_eq!(tm.tmAscent + tm.tmDescent, 24);
                assert!(tm.tmAscent > 0 && tm.tmDescent > 0);
                assert_eq!(GetCharWidthFloatW(dc, 65, 65, &mut advances[i]), TRUE);
                let text = [65u16, 66, 67, 68];
                let mut widths = [0; 4];
                assert_eq!(GetCharWidth32W(dc, 65, 68, widths.as_mut_ptr()), TRUE);
                assert_eq!(widths[0], advances[i].round() as i32);
                let mut extent = SIZE { cx: 0, cy: 0 };
                assert_eq!(
                    GetTextExtentPoint32W(dc, text.as_ptr(), 4, &mut extent),
                    TRUE
                );
                assert_eq!((extent.cx, extent.cy), (widths.iter().sum::<i32>(), 24));
                let mut glyph = [0u8; 21];
                let info = glyph.as_mut_ptr().add(1);
                let identity = [65536, 0, 0, 65536];
                let bytes = GetGlyphOutlineW(dc, 65, 2, info, 0, null_mut(), identity.as_ptr());
                assert!(bytes > 0 && bytes != GDI_ERROR);
                let gm = info.cast::<GlyphMetrics>().read_unaligned();
                assert_eq!(i32::from(gm.cell_x), widths[0]);
                boxes[i] = gm.width;
                assert_eq!(SelectObject(dc, previous), font);
                assert_eq!(DeleteObject(font), TRUE);
            }
            assert!(advances[0] > 0.0 && (advances[1] - 2.0 * advances[0]).abs() < 0.001);
            assert!(boxes[1] > boxes[0]);
            assert_eq!(DeleteDC(dc), TRUE);
            let mut value = 123.0f32;
            assert_eq!(GetCharWidthFloatW(dc, 65, 65, &mut value), FALSE);
            assert_eq!(value, 123.0);
        }
    }

    #[test]
    fn wine12_placement_boundaries_keep_retained_marks_and_expansions_atomic() {
        let map = PlacementClusters::new(&[0, 0, 0, 2, 5, 5], 6).unwrap();
        assert_eq!(map.boundaries, [(0, 0), (3, 2), (4, 5), (6, 6)]);
        assert_eq!(map.owner, [0, 0, 1, 1, 1, 2]);
        assert_eq!(map.fit(3, 2), (0, 0));
        assert_eq!(map.fit(3, 3), (3, 2));
        assert_eq!(map.fit(3, 4), (3, 2));
        assert_eq!(map.fit(3, 5), (4, 5));
        assert_eq!(map.fit(2, 6), (4, 5));
        assert_eq!(map.fit(3, 6), (6, 6));
        for broken in [&[1][..], &[0, 2, 1], &[0, 3], &[]] {
            assert!(PlacementClusters::new(broken, 3).is_none());
        }
        assert!(PlacementClusters::new(&[0], 0).is_none());
    }

    #[cfg(any(target_os = "macos", target_os = "ios"))]
    #[test]
    fn wine12_font_family_visitor_stops_at_first_matching_charset() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut calls = 0;
            assert!(walk_font_families(dc, 0, |family, cs| {
                assert!(!family.is_empty());
                assert_eq!(cs, 0);
                calls += 1;
                false
            }));
            assert_eq!(calls, 1);
            assert_eq!(DeleteDC(dc), TRUE);
            assert!(!walk_font_families(dc, 0, |_, _| panic!("stale DC")));
        }
    }

    #[test]
    fn wine12_placement_omits_bidi_controls_unless_display_requested() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let text = [0x41u16, 0x200F, 0x42];
            let mut ids = [0u16; 3];
            assert_eq!(
                GetGlyphIndicesW(dc, text.as_ptr(), 3, ids.as_mut_ptr(), 0),
                3
            );
            let mut dx = [-1; 4];
            let mut glyphs = [0xffff; 4];
            let mut order = [u32::MAX; 4];
            let mut caret = [-1; 4];
            let mut out = [0u16; 4];
            let outputs = Placement {
                size: 64,
                output: out.as_mut_ptr().cast(),
                order: order.as_mut_ptr(),
                dx: dx.as_mut_ptr(),
                caret: caret.as_mut_ptr(),
                classes: null_mut(),
                glyphs: glyphs.as_mut_ptr(),
                count: 4,
                max_fit: -1,
            };
            let mut data = outputs;
            let result = std::ptr::addr_of_mut!(data).cast();
            let extent = GetCharacterPlacementW(dc, text.as_ptr(), 3, 0, result, 0);
            assert_eq!((data.count, data.max_fit), (2, 3));
            assert_eq!(out, [0x41, 0x200f, 0x42, 0]);
            assert_eq!(glyphs, [ids[0], ids[2], 0xffff, 0xffff]);
            assert!(data.order.is_null());
            assert_eq!(order, [u32::MAX; 4]);
            assert_eq!(dx[2], -1);
            assert_eq!((extent & 0xffff) as i32, dx[0] + dx[1]);
            assert_eq!(caret, [0, dx[0], dx[0], -1]);
            data = Placement {
                glyphs: null_mut(),
                ..outputs
            };
            assert_eq!(
                GetCharacterPlacementW(dc, text.as_ptr(), 3, 0, result, 0),
                extent
            );
            assert_eq!(data.order, outputs.order);
            assert_eq!(order, [0, 1, 2, u32::MAX]);
            data = outputs;
            let shown = GetCharacterPlacementW(dc, text.as_ptr(), 3, 0, result, GCP_DISPLAYZWG);
            assert_eq!((data.count, data.max_fit), (3, 3));
            assert_eq!(data.order, outputs.order);
            assert_eq!(glyphs, [ids[0], ids[1], ids[2], 0xffff]);
            assert_eq!((shown & 0xffff) as i32, dx[0] + dx[1] + dx[2]);
            assert_eq!(dx[3], -1);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wine12_translate_charset_sources_and_status_have_win64_layout() {
        unsafe {
            type Translate = unsafe extern "win64" fn(*const u32, *mut u32, u32) -> BOOL;
            let translate: Translate =
                std::mem::transmute(crate::lookup("gdi32.dll", "TranslateCharsetInfo").unwrap());
            let mut memory = [0xa5u8; 34];
            let info = memory.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(translate(null(), info, 1), TRUE);
            assert_eq!(
                info.cast::<[u32; 8]>().read_unaligned(),
                [0, 1252, 0, 0, 0, 0, 1, 0]
            );
            assert_eq!(translate(932usize as *const u32, info, 2), TRUE);
            assert_eq!(
                info.cast::<[u32; 8]>().read_unaligned(),
                [128, 932, 0, 0, 0, 0, 1 << 17, 0]
            );
            // The input signature can point into a previous result.
            assert_eq!(translate(info.add(6), info, 3), TRUE);
            assert_eq!(info.read_unaligned(), 128);
            assert_eq!(translate(1usize as *const u32, info, 1), FALSE);
            assert_eq!(translate(null(), info, 3), FALSE);
            assert_eq!(translate(null(), null_mut(), 1), FALSE);
            assert_eq!(info.read_unaligned(), 128);
            assert_eq!((memory[0], memory[33]), (0xa5, 0xa5));

            let mut bytes = [0xcdu8; 8];
            let status = bytes.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(GetRasterizerCaps(status, 5), FALSE);
            assert_eq!(bytes, [0xcd; 8]);
            assert_eq!(GetRasterizerCaps(status, 6), TRUE);
            assert_eq!(bytes, [0xcd, 6, 0, 3, 0, 0, 0, 0xcd]);
        }
    }

    #[test]
    fn wine12_extended_fonts_follow_selection_and_dc_restore() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut raw = [0u8; 421];
            let input = raw.as_mut_ptr().add(1);
            input.cast::<i32>().write_unaligned(-20);
            input.add(23).write(204);
            std::ptr::copy_nonoverlapping(b"Arial".as_ptr(), input.add(28), 5);
            let a = CreateFontIndirectExA(input);
            assert_ne!(a, 0);
            let old = SelectObject(dc, a);
            assert_ne!(old, 0);
            assert_eq!(GetTextCharset(dc), 204);
            assert_eq!(GdiGetCodePage(dc), 1251);
            let mut name = [0u16; 16];
            assert_eq!(GetTextFaceW(dc, 16, name.as_mut_ptr()), 6);
            assert_eq!(String::from_utf16_lossy(&name[..5]), "Arial");
            assert_eq!(SaveDC(dc), 1);
            input.add(23).write(128);
            input.add(28).write_bytes(0, 64);
            let w = CreateFontIndirectExW(input);
            assert_ne!(w, 0);
            assert_eq!(SelectObject(dc, w), a);
            assert_eq!(GetTextCharset(dc), 128);
            assert_eq!(GdiGetCodePage(dc), 932);
            assert_eq!(RestoreDC(dc, -1), TRUE);
            assert_eq!(GdiGetCodePage(dc), 1251);
            input.add(352).cast::<u32>().write_unaligned(17);
            assert_eq!(CreateFontIndirectExW(input), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(CreateFontIndirectExA(null()), 0);
            assert_eq!(SelectObject(dc, old), a);
            assert_eq!(DeleteObject(a), TRUE);
            assert_eq!(DeleteObject(w), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
            assert_eq!(GdiGetCodePage(dc), 0);
            assert_eq!(GetTextCharset(dc), DEFAULT_CHARSET as u32);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn wine12_justification_and_polytext_use_breaks_and_explicit_advances() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let units = [65u16, 32, 32, 66];
            let mut natural = [0; 4];
            let mut adjusted = [0; 4];
            let mut size = SIZE { cx: 0, cy: 0 };
            assert_eq!(
                GetTextExtentExPointW(
                    dc,
                    units.as_ptr(),
                    4,
                    -1,
                    null_mut(),
                    natural.as_mut_ptr(),
                    &mut size
                ),
                TRUE
            );
            let mut indices = [0; 4];
            assert_eq!(
                GetGlyphIndicesW(dc, units.as_ptr(), 4, indices.as_mut_ptr(), 0),
                4
            );
            assert_eq!(
                GetTextExtentPointI(dc, indices.as_ptr(), 4, &mut size),
                TRUE
            );
            let glyph_width = size.cx;
            assert_eq!(SetTextJustification(dc, 5, 2), TRUE);
            assert_eq!(
                GetTextExtentExPointA(
                    dc,
                    b"A  B".as_ptr(),
                    4,
                    -1,
                    null_mut(),
                    adjusted.as_mut_ptr(),
                    &mut size
                ),
                TRUE
            );
            assert_eq!(
                adjusted,
                [natural[0], natural[1] + 3, natural[2] + 5, natural[3] + 5]
            );
            assert_eq!(
                GetTextExtentPointI(dc, indices.as_ptr(), 4, &mut size),
                TRUE
            );
            assert_eq!(size.cx, glyph_width + 5);
            assert_eq!(SaveDC(dc), 1);
            assert_eq!(SetTextJustification(dc, 0, 0), TRUE);
            assert_eq!(
                GetTextExtentPoint32W(dc, units.as_ptr(), 4, &mut size),
                TRUE
            );
            assert_eq!(size.cx, natural[3]);
            assert_eq!(RestoreDC(dc, -1), TRUE);
            SetTextAlign(dc, 1); // TA_UPDATECP
            let advances = [2, 3, 4, 5];
            let run = PolyText {
                x: 0,
                y: 0,
                n: 4,
                text: units.as_ptr().cast(),
                flags: 0,
                rect: GdiRect::default(),
                dx: null(),
            };
            let mut bytes = [0u8; 113];
            let list = bytes.as_mut_ptr().add(1).cast::<PolyText>();
            list.write_unaligned(run);
            list.add(1).write_unaligned(PolyText {
                dx: advances.as_ptr(),
                ..run
            });
            assert_eq!(PolyTextOutW(dc, list.cast(), 2), TRUE);
            let mut pt = POINT::default();
            assert_eq!(GetCurrentPositionEx(dc, &mut pt), TRUE);
            assert_eq!(pt.x, natural[3] + 5 + 14);
            list.write_unaligned(PolyText {
                text: b"A  B".as_ptr(),
                ..run
            });
            list.add(1).write_unaligned(PolyText {
                text: null(),
                ..run
            });
            assert_eq!(PolyTextOutA(dc, list.cast(), 2), FALSE);
            assert_eq!(GetCurrentPositionEx(dc, &mut pt), TRUE);
            assert_eq!(pt.x, 2 * (natural[3] + 5) + 14);
            assert_eq!(PolyTextOutA(dc, null(), 1), FALSE);
            assert_eq!(PolyTextOutW(dc, null(), 0), TRUE);
            assert_eq!(DeleteDC(dc), TRUE);
            assert_eq!(SetTextJustification(dc, 5, 2), FALSE);
        }
    }

    #[test]
    fn wine12_abc_widths_roundtrip_glyphs_and_reject_bad_ranges() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            let mut raw = [0xcdu8; 26];
            let abc = raw.as_mut_ptr().add(1);
            assert_eq!(GetCharABCWidthsW(dc, 65, 66, abc), TRUE);
            let integers = abc.cast::<[i32; 6]>().read_unaligned();
            assert!(integers[1] > 0);
            assert_eq!(GetCharABCWidthsA(dc, 65, 66, abc), TRUE);
            assert_eq!(abc.cast::<[i32; 6]>().read_unaligned(), integers);
            let mut unaligned = [0u8; 5];
            let glyphs = unaligned.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(GetGlyphIndicesA(dc, b"AB".as_ptr(), 2, glyphs, 0), 2);
            assert_eq!(GetCharABCWidthsI(dc, 0, 2, glyphs, abc), TRUE);
            assert_eq!(abc.cast::<[i32; 6]>().read_unaligned(), integers);
            let mut widths = [0; 2];
            assert_eq!(GetCharWidthI(dc, 0, 2, glyphs, widths.as_mut_ptr()), TRUE);
            assert_eq!(
                widths,
                [
                    integers[..3].iter().sum::<i32>(),
                    integers[3..].iter().sum::<i32>()
                ]
            );
            let mut widths_raw = [0xcdu8; 10];
            let out = widths_raw.as_mut_ptr().add(1).cast::<i32>();
            assert_eq!(GetCharWidth32W(dc, 65, 66, out), TRUE);
            assert_eq!(out.cast::<[i32; 2]>().read_unaligned(), widths);
            assert_eq!(GetCharWidth32A(dc, 65, 66, out), TRUE);
            assert_eq!(out.cast::<[i32; 2]>().read_unaligned(), widths);
            assert_eq!(GetCharWidthFloatW(dc, 65, 66, out.cast()), TRUE);
            let floats = out.cast::<[f32; 2]>().read_unaligned();
            assert_eq!(floats.map(|w| w.round() as i32), widths);
            let list = [66u16, 65];
            assert_eq!(
                text::character_list_widths(dc, list.as_ptr(), 2, true, out),
                TRUE
            );
            assert_eq!(
                out.cast::<[f32; 2]>().read_unaligned(),
                [floats[1], floats[0]]
            );
            assert_eq!((widths_raw[0], widths_raw[9]), (0xcd, 0xcd));
            assert_eq!(GetCharABCWidthsFloatA(dc, 65, 66, abc.cast()), TRUE);
            assert_eq!(
                abc.cast::<[f32; 6]>().read_unaligned(),
                integers.map(|n| n as f32)
            );
            assert_eq!(GetCharABCWidthsFloatW(dc, 32, 32, abc.cast()), TRUE);
            assert_eq!(abc.cast::<[f32; 3]>().read_unaligned()[1], 1.0);
            let before = raw;
            assert_eq!(GetCharABCWidthsW(dc, 66, 65, abc), FALSE);
            assert_eq!(GetCharABCWidthsA(dc, 255, 256, abc), FALSE);
            assert_eq!(GetCharABCWidthsI(dc, 65535, 2, null(), abc), FALSE);
            assert_eq!(GetCharABCWidthsW(dc, 65, 65, null_mut()), FALSE);
            assert_eq!(GetCharABCWidthsW(0, 65, 65, abc), FALSE);
            assert_eq!(raw, before);
            assert_eq!((raw[0], raw[25]), (0xcd, 0xcd));
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn wine12_coretext_tables_signature_and_unicode_ranges() {
        unsafe {
            let dc = CreateCompatibleDC(0);
            type FontDataEntry = unsafe extern "win64" fn(usize, u32, u32, *mut u8, u32) -> u32;
            let get: FontDataEntry =
                std::mem::transmute(crate::lookup("gdi32.dll", "GetFontData").unwrap());
            let head = u32::from_le_bytes(*b"head");
            let size = get(dc, head, 0, null_mut(), 0);
            assert!((54..=4096).contains(&size));
            let mut bytes = [0xa5u8; 6];
            assert_eq!(get(dc, head, 12, bytes.as_mut_ptr().add(1), 4), 4);
            assert_eq!(bytes, [0xa5, 0x5f, 0x0f, 0x3c, 0xf5, 0xa5]);
            assert_eq!(get(dc, head, size + 1, bytes.as_mut_ptr(), 4), GDI_ERROR);
            assert_eq!(
                get(dc, u32::from_le_bytes(*b"zzzz"), 0, null_mut(), 0),
                GDI_ERROR
            );
            assert_eq!(get(0, head, 0, null_mut(), 0), GDI_ERROR);
            let mut fs = [0xccu8; 26];
            let ptr = fs.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(GetTextCharsetInfo(dc, ptr, 0), 0);
            let mut os2 = [0u8; 86];
            let n = get(
                dc,
                u32::from_le_bytes(*b"OS/2"),
                0,
                os2.as_mut_ptr(),
                os2.len() as u32,
            );
            if n == 86 {
                assert_eq!(ptr.read_unaligned(), be32(&os2, 42).unwrap());
                assert_eq!(ptr.add(4).read_unaligned(), be32(&os2, 78).unwrap());
            }
            assert_eq!((fs[0], fs[25]), (0xcc, 0xcc));
            let n = GetFontUnicodeRanges(dc, null_mut());
            assert!((20..=131088).contains(&n));
            let mut buf = vec![0xccu8; n as usize + 2];
            let ranges = buf.as_mut_ptr().add(1);
            assert_eq!(GetFontUnicodeRanges(dc, ranges), n);
            let header = ranges.cast::<[u32; 4]>().read_unaligned();
            assert_eq!([header[0], header[1], 16 + 4 * header[3]], [n, 0, n]);
            let mut total = 0u32;
            let mut covers_ascii = false;
            for i in 0..header[3] as usize {
                let [first, count] = ranges.add(16 + i * 4).cast::<[u16; 2]>().read_unaligned();
                total += count as u32;
                covers_ascii |= first <= 65 && first as u32 + count as u32 > 90;
            }
            assert!(covers_ascii);
            assert_eq!(header[2], total);
            assert_eq!((buf[0], buf[n as usize + 1]), (0xcc, 0xcc));
            assert_eq!(GetFontUnicodeRanges(0, null_mut()), 0);
            assert_eq!(DeleteDC(dc), TRUE);
        }
    }
}
