// GDI+ fonts and collections. Adapted from Wine 12.0-rc2
// dlls/gdiplus/{font,graphics,tests/font}.c, copyright (C) 2007 Google
// (Evan Stade), 2012 Dmitry Timoshkov, dlls/win32u/font.c, copyright
// (C) 1993 Alexandre Julliard, 1997 Alex Korobka, 2002-2003 Shachar
// Shemesh, and dlls/win32u/freetype.c,
// copyright (C) 2001 Huw D M Davies and 2006 Dmitry Timoshkov for
// CodeWeavers, and the Wine authors. SPDX-License-Identifier: LGPL-2.1-or-later
//
// CoreText supplies installed faces and parses private SFNT data. Private
// descriptors never enter the process or system font registry.
use super::*;
use crate::misc::gdi32::{self, guest_buffer};
use std::ptr::null;

type Handle = *mut c_void;
type CfRef = *const c_void;
type FontResult<T> = Result<T, GpStatus>;
const FONT_FAMILY_NOT_FOUND: GpStatus = 14;
const FONT_STYLE_NOT_FOUND: GpStatus = 15;
const NOT_TRUE_TYPE_FONT: GpStatus = 16;
const FACE_SIZE: usize = 32;
const BOLD: i32 = 1;
const ITALIC: i32 = 2;
const UNDERLINE: i32 = 4;
const STRIKEOUT: i32 = 8;
const SANS: &[&str] = &[
    "Arial",
    "Microsoft Sans Serif",
    "Tahoma",
    "Liberation Sans",
    "Helvetica",
];
const SERIF: &[&str] = &["Times New Roman", "Liberation Serif", "Times"];
const MONO: &[&str] = &["Courier New", "Liberation Mono", "Courier", "Menlo"];

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(value: CfRef);
    fn CFStringGetCString(value: CfRef, buffer: *mut u8, length: isize, encoding: u32) -> u8;
    fn CFArrayGetCount(array: CfRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CfRef, i: isize) -> CfRef;
    fn CFDataCreate(allocator: CfRef, bytes: *const u8, length: isize) -> CfRef;
    fn CFDataGetBytePtr(data: CfRef) -> *const u8;
    fn CFDataGetLength(data: CfRef) -> isize;
}

#[link(name = "CoreText", kind = "framework")]
extern "C" {
    fn CTFontCollectionCreateFromAvailableFonts(options: CfRef) -> CfRef;
    fn CTFontCollectionCreateMatchingFontDescriptors(collection: CfRef) -> CfRef;
    fn CTFontManagerCreateFontDescriptorsFromData(data: CfRef) -> CfRef;
    fn CTFontCreateWithFontDescriptor(descriptor: CfRef, size: f64, matrix: CfRef) -> CfRef;
    fn CTFontCreateCopyWithAttributes(font: CfRef, size: f64, matrix: CfRef, desc: CfRef) -> CfRef;
    fn CTFontCopyFamilyName(font: CfRef) -> CfRef;
    fn CTFontGetSymbolicTraits(font: CfRef) -> u32;
    fn CTFontGetUnitsPerEm(font: CfRef) -> u32;
    fn CTFontCopyTable(font: CfRef, tag: u32, options: u32) -> CfRef;
}

/// Own a Create/Copy reference. Only the immutable CTFont escapes enumeration.
struct Cf(CfRef);
impl Cf {
    fn owned(value: CfRef) -> Option<Self> {
        if value.is_null() {
            None
        } else {
            Some(Self(value))
        }
    }
}
impl Drop for Cf {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

struct FontTable {
    data: Cf,
}
impl FontTable {
    fn copy(font: &Cf, tag: &[u8; 4]) -> Option<Self> {
        Cf::owned(unsafe { CTFontCopyTable(font.0, u32::from_be_bytes(*tag), 0) })
            .map(|data| Self { data })
    }

    fn bytes(&self) -> &[u8] {
        unsafe {
            let data = self.data.0;
            let len = CFDataGetLength(data);
            let bytes = CFDataGetBytePtr(data);
            if len <= 0 || bytes.is_null() {
                return &[];
            }
            std::slice::from_raw_parts(bytes, len as usize)
        }
    }
}

fn word(data: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        data.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

#[derive(Clone, Copy)]
struct Metrics {
    em: u16,
    ascent: u16,
    descent: u16,
    spacing: u16,
    // The positive LOGFONT cell height uses WinAscent/WinDescent, even when
    // the GDI+ design metrics came from the horizontal header.
    cell: u32,
}

impl Metrics {
    fn parse(em: u16, horizontal: &[u8], os2: &[u8]) -> Option<Self> {
        if em == 0 {
            return None;
        }
        let win_ascent = word(os2, 74).unwrap_or(0);
        let win_descent = (word(os2, 76).unwrap_or(0) as i16).unsigned_abs();
        let cell = u32::from(win_ascent) + u32::from(win_descent);
        let signed_metrics = |data: &[u8], offset| {
            let asc = word(data, offset)? as i16;
            let desc = word(data, offset + 2)? as i16;
            let gap = word(data, offset + 4)? as i16;
            (asc >= 0 && (asc != 0 || desc != 0)).then_some((asc as u16, desc.unsigned_abs(), gap))
        };
        let (ascent, descent, gap) = signed_metrics(horizontal, 4).or_else(|| {
            if cell != 0 {
                Some((win_ascent, win_descent, word(os2, 72)? as i16))
            } else {
                signed_metrics(os2, 68)
            }
        })?;
        let body = u32::from(ascent) + u32::from(descent);
        let spacing = u16::try_from(body as i32 + i32::from(gap)).ok()?;
        (spacing > 0).then_some(Self {
            em,
            ascent,
            descent,
            spacing,
            cell: if cell == 0 { body } else { cell },
        })
    }

    fn height(self, em_size: f32) -> f32 {
        f32::from(self.spacing) * em_size / f32::from(self.em)
    }
}

// Vertical device metrics for square pixels. Pick the largest supported
// ppem fitting a positive lfHeight, falling back to linear scaling outside
// the table's range. The counts and offsets come from the font itself.
fn vdmx_height(data: &[u8], height: i32) -> Option<u16> {
    let count = word(data, 4)? as usize;
    for i in 0..count {
        let offset = 6 + i * 4;
        let [charset, x, ymin, ymax] = *data.get(offset..offset + 4)?.first_chunk::<4>()?;
        if charset == 0
            || !((x == 0 && ymin == 0 && ymax == 0) || (x == 1 && ymin <= 1 && ymax >= 1))
        {
            continue;
        }
        let group = word(data, 6 + 4 * count + 2 * i)? as usize;
        let records = word(data, group)? as usize;
        let mut previous = None;
        for j in 0..records {
            let row = group + 4 + j * 6;
            let em = word(data, row)?;
            let high = word(data, row + 2)? as i16;
            let low = word(data, row + 4)? as i16;
            let size = i32::from(high) - i32::from(low);
            if size > height {
                return previous;
            }
            if size == height {
                return Some(em);
            }
            previous = Some(em);
        }
        break;
    }
    None
}

struct Face {
    font: Cf,
    metrics: Metrics,
    weight: u16,
    width: u16,
    style: i32,
    code_pages: u32,
}

// A Face owns a +1 immutable CTFontRef. CoreText supports concurrent use
// of those objects. Arc holds it across collection deletion and shutdown.
unsafe impl Send for Face {}
unsafe impl Sync for Face {}

impl Face {
    unsafe fn from_descriptor(descriptor: CfRef) -> Option<(String, Arc<Self>)> {
        if descriptor.is_null() {
            return None;
        }
        let font = Cf::owned(CTFontCreateWithFontDescriptor(descriptor, 0.0, null()))?;
        let family = Cf::owned(CTFontCopyFamilyName(font.0))?;
        let mut utf8 = [0u8; 1024];
        if CFStringGetCString(
            family.0,
            utf8.as_mut_ptr(),
            utf8.len() as isize,
            0x0800_0100,
        ) == 0
        {
            return None;
        }
        let n = utf8.iter().position(|&c| c == 0)?;
        let name = std::str::from_utf8(&utf8[..n]).ok()?;
        if name.is_empty() || name.starts_with('@') || name.starts_with('.') {
            return None;
        }
        let em = u16::try_from(CTFontGetUnitsPerEm(font.0)).ok()?;
        let hhea = FontTable::copy(&font, b"hhea");
        let os2 = FontTable::copy(&font, b"OS/2");
        let horizontal = hhea.as_ref().map_or(&[][..], FontTable::bytes);
        let os = os2.as_ref().map_or(&[][..], FontTable::bytes);
        let metrics = Metrics::parse(em, horizontal, os)?;
        let traits = CTFontGetSymbolicTraits(font.0);
        let weight = word(os, 4)
            .filter(|w| (1..=1000).contains(w))
            .unwrap_or(if traits & 2 == 0 { 400 } else { 700 });
        let width = word(os, 6).unwrap_or(5);
        // GDI enumeration uses tmWeight. CoreText also sets its bold
        // trait for some regular faces with an intrinsically heavy design.
        let mut style = if weight >= 700 { BOLD } else { 0 };
        if traits & 1 != 0 {
            style |= ITALIC;
        }
        // Win32 selects SYMBOL_CHARSET for Symbol even when its OpenType
        // code-page flags only declare Latin-1. OS/2 v0 has no such flags.
        let code_pages = if name.eq_ignore_ascii_case("Symbol")
            || (word(os, 0) == Some(0) && matches!(word(os, 64), Some(0xf000..=0xf0ff)))
        {
            1 << 31
        } else {
            os.get(78..82).map_or(0, |bytes| {
                u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
            })
        };
        Some((
            name.to_owned(),
            Arc::new(Self {
                font,
                metrics,
                weight,
                width,
                style,
                code_pages,
            }),
        ))
    }

    fn charset(&self, requested: u8) -> u8 {
        if self.code_pages & (1 << 31) != 0 {
            return 2; // SYMBOL_CHARSET
        }
        // OpenType OS/2 ulCodePageRange1, keyed by Windows CHARSET.
        let bit = match requested {
            238 => 1,
            204 => 2,
            161 => 3,
            162 => 4,
            177 => 5,
            178 => 6,
            186 => 7,
            163 => 8,
            222 => 16,
            128 => 17,
            134 => 18,
            129 => 19,
            136 => 20,
            130 => 21,
            _ => return 0,
        };
        if self.code_pages & (1 << bit) != 0 {
            requested
        } else {
            0
        }
    }

    fn logfont_size(&self, height: i32) -> FontResult<f32> {
        let height = if height == 0 { 16 } else { height };
        let pixels = if height < 0 {
            i64::from(height.unsigned_abs())
        } else if let Some(ppem) = FontTable::copy(&self.font, b"VDMX")
            .and_then(|table| vdmx_height(table.bytes(), height))
        {
            i64::from(ppem)
        } else {
            let em = i64::from(self.metrics.em);
            let cell = i64::from(self.metrics.cell);
            let mut ppem = (em * i64::from(height) + cell / 2) / cell;
            if ppem > 1 && (cell * ppem + em / 2) / em > i64::from(height) {
                ppem -= 1;
            }
            ppem.max(1)
        };
        if !(1..=65535).contains(&pixels) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        Ok(pixels as f32)
    }
}

fn load_faces(data: Option<&[u8]>) -> FontResult<Vec<(String, Arc<Face>)>> {
    unsafe {
        let descriptors = if let Some(bytes) = data {
            if !matches!(
                bytes.get(..4),
                Some(b"\x00\x01\x00\x00" | b"OTTO" | b"ttcf" | b"true")
            ) {
                return Err(STATUS_OUT_OF_MEMORY);
            }
            let cfdata = Cf::owned(CFDataCreate(null(), bytes.as_ptr(), bytes.len() as isize))
                .ok_or(STATUS_OUT_OF_MEMORY)?;
            Cf::owned(CTFontManagerCreateFontDescriptorsFromData(cfdata.0))
                .ok_or(STATUS_OUT_OF_MEMORY)?
        } else {
            let all = Cf::owned(CTFontCollectionCreateFromAvailableFonts(null()))
                .ok_or(STATUS_OUT_OF_MEMORY)?;
            Cf::owned(CTFontCollectionCreateMatchingFontDescriptors(all.0))
                .ok_or(FONT_FAMILY_NOT_FOUND)?
        };
        let mut faces = Vec::new();
        for i in 0..CFArrayGetCount(descriptors.0) {
            if let Some(face) = Face::from_descriptor(CFArrayGetValueAtIndex(descriptors.0, i)) {
                faces.push(face);
            }
        }
        if faces.is_empty() {
            return Err(if data.is_some() {
                STATUS_OUT_OF_MEMORY
            } else {
                FONT_FAMILY_NOT_FOUND
            });
        }
        Ok(faces)
    }
}

fn family_name(name: &str) -> &str {
    let mut units = 0;
    for (i, c) in name.char_indices() {
        units += c.len_utf16();
        if units >= FACE_SIZE {
            return &name[..i];
        }
    }
    name
}

// Windows name records use UTF-16BE. CoreText gives us a single family
// name, while GDI+ accepts localized family names on the way back in.
// Keep one per LANGID, preferring typographic (16) over legacy (1).
fn localized_names(table: &[u8]) -> Vec<(u16, String)> {
    let mut names = std::collections::BTreeMap::new();
    let count = word(table, 2).unwrap_or_default() as usize;
    let base = word(table, 4).unwrap_or_default() as usize;
    let records = 6 + count * 12;
    if base < records || base > table.len() {
        return Vec::new();
    }
    for record in table[6..records].chunks_exact(12) {
        let field = |i: usize| u16::from_be_bytes([record[i], record[i + 1]]);
        let (lang, id) = (field(4), field(6));
        if field(0) != 3
            || !matches!(field(2), 0 | 1 | 10)
            || !matches!(id, 1 | 16)
            || lang >= 0x8000
            || names.get(&lang).is_some_and(|(old, _)| *old >= id)
        {
            continue;
        }
        let length = field(8) as usize;
        let start = base + field(10) as usize;
        let Some(bytes) = table.get(start..start + length) else {
            continue;
        };
        if length == 0 || length % 2 != 0 {
            continue;
        }
        // A private font can point thousands of records at the same long
        // string. Decode at most one LOGFONT per record, without splitting
        // a surrogate pair at the 31-WCHAR output boundary.
        let units = bytes
            .chunks_exact(2)
            .map(|b| u16::from_be_bytes([b[0], b[1]]));
        if let Ok(name) = char::decode_utf16(units)
            .take(FACE_SIZE - 1)
            .collect::<Result<String, _>>()
        {
            if !name.contains('\0') {
                names.insert(lang, (id, family_name(&name).to_owned()));
            }
        }
    }
    names
        .into_iter()
        .map(|(lang, (_, name))| (lang, name))
        .collect()
}

struct Family {
    name: String,
    localized: Vec<(u16, String)>,
    faces: Vec<Arc<Face>>,
    // A collection lends out the same handle on each list call. Explicit
    // clones, GetFamily and created fonts may outlive a private collection.
    in_collection: bool,
    clones: usize,
}

impl Family {
    fn display_name(&self, language: u16) -> &str {
        if language != 0 {
            if let Some((_, name)) = self
                .localized
                .iter()
                .find(|(lang, _)| *lang == language)
                .or_else(|| {
                    self.localized
                        .iter()
                        .find(|(lang, _)| lang & 0x3ff == language & 0x3ff)
                })
            {
                return name;
            }
        }
        family_name(&self.name)
    }

    fn select(&self, style: i32, weight: u16) -> FontResult<Arc<Face>> {
        let requested = style & (BOLD | ITALIC);
        // A missing italic face can use GDI's slant. Emboldening requires
        // an actual bold face. A family consisting of a single heavy or
        // italic face can still supply its native default, as in GDI.
        self.faces
            .iter()
            .filter(|f| requested & BOLD == 0 || f.style & BOLD != 0)
            .min_by_key(|f| {
                (
                    (f.style ^ requested) & BOLD != 0,
                    (f.style ^ requested) & ITALIC != 0,
                    f.width.abs_diff(5),
                    f.weight.abs_diff(weight),
                )
            })
            .cloned()
            .ok_or(FONT_STYLE_NOT_FOUND)
    }

    fn face(&self, style: i32) -> FontResult<Arc<Face>> {
        self.select(style, if style & BOLD == 0 { 400 } else { 700 })
    }
}

#[derive(Clone)]
struct Font {
    family: usize,
    face: Arc<Face>,
    size: f32,
    style: i32,
    unit: u32,
    charset: u8,
}

impl Font {
    fn height(&self, dpi: f32) -> FontResult<f32> {
        let height = self
            .face
            .metrics
            .height(self.size * state::unit_factor(self.unit, dpi));
        if !height.is_finite() || !dpi.is_finite() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        Ok(height)
    }
}

// Font-related object types share one monotonic ID sequence. Shutdown
// drops every object and does not recycle any stale guest handles.
fn next_handle() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(0x4746_0000_0001);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Default)]
struct Collection {
    ids: Vec<usize>,
    by_name: HashMap<String, usize>,
    by_localized_name: HashMap<String, usize>,
}

#[derive(Default)]
struct Registry {
    installed: Option<usize>,
    collections: HashMap<usize, Collection>,
    families: HashMap<usize, Family>,
    fonts: HashMap<usize, Font>,
}

fn registry() -> std::sync::MutexGuard<'static, Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY
        .get_or_init(|| Mutex::new(Registry::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub(super) fn clear() {
    let old = std::mem::take(&mut *registry());
    drop(old);
}

impl Registry {
    fn add_faces(&mut self, id: usize, faces: Vec<(String, Arc<Face>)>) -> FontResult<()> {
        let collection = self
            .collections
            .get_mut(&id)
            .ok_or(STATUS_INVALID_PARAMETER)?;
        for (name, face) in faces {
            let key = *collection
                .by_name
                .entry(name.to_lowercase())
                .or_insert_with(|| {
                    let key = next_handle();
                    let localized = FontTable::copy(&face.font, b"name")
                        .map(|table| localized_names(table.bytes()))
                        .unwrap_or_default();
                    for (_, alias) in &localized {
                        if alias != &name {
                            collection
                                .by_localized_name
                                .entry(alias.to_lowercase())
                                .or_insert(key);
                        }
                    }
                    self.families.insert(
                        key,
                        Family {
                            name,
                            localized,
                            faces: Vec::new(),
                            in_collection: true,
                            clones: 0,
                        },
                    );
                    collection.ids.push(key);
                    key
                });
            let family = self
                .families
                .get_mut(&key)
                .ok_or(STATUS_INVALID_PARAMETER)?;
            if !family
                .faces
                .iter()
                .any(|f| (f.style, f.width, f.weight) == (face.style, face.width, face.weight))
            {
                family.faces.push(face);
            }
        }
        collection
            .ids
            .sort_by(|a, b| self.families[a].name.cmp(&self.families[b].name));
        Ok(())
    }

    fn installed(&mut self) -> FontResult<usize> {
        if let Some(id) = self.installed {
            return Ok(id);
        }
        let faces = load_faces(None)?;
        let id = next_handle();
        self.collections.insert(id, Collection::default());
        self.add_faces(id, faces)?;
        self.installed = Some(id);
        Ok(id)
    }

    fn find(&self, collection: usize, names: &[&str]) -> FontResult<usize> {
        let collection = self
            .collections
            .get(&collection)
            .ok_or(STATUS_INVALID_PARAMETER)?;
        for name in names {
            let key = name.to_lowercase();
            if let Some(&id) = collection
                .by_name
                .get(&key)
                .or_else(|| collection.by_localized_name.get(&key))
            {
                return Ok(id);
            }
            // A 31-WCHAR LOGFONT may truncate a longer family name.
            if name.encode_utf16().count() >= FACE_SIZE - 2 {
                for &id in &collection.ids {
                    if family_name(&self.families[&id].name).to_lowercase() == key {
                        return Ok(id);
                    }
                }
            }
        }
        Err(FONT_FAMILY_NOT_FOUND)
    }

    fn named(&self, collection: usize, name: &str) -> FontResult<usize> {
        if Some(collection) == self.installed {
            if name.eq_ignore_ascii_case("MS Shell Dlg") {
                return self
                    .find(collection, &["Microsoft Sans Serif", "Tahoma"])
                    .or_else(|_| self.find(collection, SANS));
            }
            if name.eq_ignore_ascii_case("MS Shell Dlg 2") {
                return self
                    .find(collection, &["Tahoma"])
                    .or_else(|_| self.find(collection, SANS));
            }
        }
        self.find(collection, &[name])
    }

    fn family(&self, id: usize) -> FontResult<&Family> {
        self.families.get(&id).ok_or(STATUS_INVALID_PARAMETER)
    }

    fn font(&self, handle: Handle) -> FontResult<&Font> {
        self.fonts
            .get(&(handle as usize))
            .ok_or(STATUS_INVALID_PARAMETER)
    }

    fn clone_family(&mut self, id: usize) -> FontResult<Handle> {
        let family = self.families.get_mut(&id).ok_or(STATUS_INVALID_PARAMETER)?;
        family.clones = family.clones.checked_add(1).ok_or(STATUS_OUT_OF_MEMORY)?;
        Ok(id as Handle)
    }

    fn prune(&mut self, id: usize) {
        if self
            .families
            .get(&id)
            .is_some_and(|f| !f.in_collection && f.clones == 0)
            && !self.fonts.values().any(|f| f.family == id)
        {
            self.families.remove(&id);
        }
    }

    fn insert_font(&mut self, font: Font) -> Handle {
        let id = next_handle();
        self.fonts.insert(id, font);
        id as Handle
    }
}

fn access() -> FontResult<std::sync::MutexGuard<'static, Registry>> {
    let table = registry();
    if !is_initialized() {
        return Err(STATUS_GDIPLUS_NOT_INITIALIZED);
    }
    Ok(table)
}

fn status(operation: impl FnOnce() -> FontResult<()>) -> GpStatus {
    if !is_initialized() {
        return STATUS_GDIPLUS_NOT_INITIALIZED;
    }
    match operation() {
        Ok(()) => STATUS_OK,
        Err(code) => code,
    }
}

unsafe fn output<T>(out: *mut T, read: impl FnOnce() -> FontResult<T>) -> GpStatus {
    status(|| {
        if !guest_buffer(out, 1, true) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        out.write_unaligned(read()?);
        Ok(())
    })
}

// Font collection APIs.
pub unsafe extern "win64" fn GdipNewInstalledFontCollection(out: *mut Handle) -> GpStatus {
    output(out, || Ok(access()?.installed()? as Handle))
}

pub unsafe extern "win64" fn GdipNewPrivateFontCollection(out: *mut Handle) -> GpStatus {
    output(out, || {
        let id = next_handle();
        access()?.collections.insert(id, Collection::default());
        Ok(id as Handle)
    })
}

pub unsafe extern "win64" fn GdipDeletePrivateFontCollection(collection: *mut Handle) -> GpStatus {
    status(|| {
        if !guest_buffer(collection, 1, false) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let id = collection.read_unaligned() as usize;
        let mut db = access()?;
        if Some(id) == db.installed {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let collection = db.collections.remove(&id).ok_or(STATUS_INVALID_PARAMETER)?;
        for family in collection.ids {
            if let Some(f) = db.families.get_mut(&family) {
                f.in_collection = false;
            }
            db.prune(family);
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn GdipGetFontCollectionFamilyCount(
    collection: Handle,
    count: *mut i32,
) -> GpStatus {
    output(count, || {
        let db = access()?;
        let ids = &db
            .collections
            .get(&(collection as usize))
            .ok_or(STATUS_INVALID_PARAMETER)?
            .ids;
        i32::try_from(ids.len()).map_err(|_| STATUS_OUT_OF_MEMORY)
    })
}

pub unsafe extern "win64" fn GdipGetFontCollectionFamilyList(
    collection: Handle,
    wanted: i32,
    families: *mut Handle,
    found: *mut i32,
) -> GpStatus {
    output(found, || {
        if families.is_null() || wanted < 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let wanted = wanted as usize;
        if wanted > MAX_OWNED_BYTES / std::mem::size_of::<Handle>() {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        let db = access()?;
        let ids = &db
            .collections
            .get(&(collection as usize))
            .ok_or(STATUS_INVALID_PARAMETER)?
            .ids;
        if !guest_buffer(families, wanted, true) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let n = wanted.min(ids.len());
        for (i, &id) in ids[..n].iter().enumerate() {
            families.add(i).write_unaligned(id as Handle);
        }
        // Wine clears the unused tail, including requests on empty collections.
        if n < wanted {
            std::ptr::write_bytes(
                families.add(n).cast::<u8>(),
                0,
                (wanted - n) * std::mem::size_of::<Handle>(),
            );
        }
        Ok(n as i32)
    })
}

fn add_private(collection: Handle, data: impl FnOnce() -> FontResult<Vec<u8>>) -> GpStatus {
    status(|| {
        let id = collection as usize;
        {
            let db = access()?;
            if db.installed == Some(id) || !db.collections.contains_key(&id) {
                return Err(STATUS_INVALID_PARAMETER);
            }
        }
        // Keep I/O and parsing outside the lock. Recheck ownership before
        // publishing the parsed faces in case of concurrent deletion.
        let bytes = data()?;
        if bytes.is_empty() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if bytes.len() > MAX_OWNED_BYTES {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        let faces = load_faces(Some(&bytes))?;
        access()?.add_faces(id, faces)
    })
}

pub unsafe extern "win64" fn GdipPrivateAddMemoryFont(
    collection: Handle,
    memory: *const c_void,
    length: i32,
) -> GpStatus {
    add_private(collection, || {
        if memory.is_null() || length <= 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let len = length as usize;
        if len > MAX_OWNED_BYTES {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        if !guest_buffer(memory.cast::<u8>(), len, false) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| STATUS_OUT_OF_MEMORY)?;
        bytes.resize(len, 0);
        if !crate::crash::safe_read(memory as u64, &mut bytes) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        Ok(bytes)
    })
}

unsafe fn guest_name(name: LPCWSTR) -> FontResult<String> {
    if !guest_buffer(name, 1, false) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if name.read_unaligned() == 0 {
        return Ok(String::new());
    }
    let units = streams::filename(name).ok_or(STATUS_INVALID_PARAMETER)?;
    String::from_utf16(&units[..units.len() - 1]).map_err(|_| STATUS_INVALID_PARAMETER)
}

pub unsafe extern "win64" fn GdipPrivateAddFontFile(
    collection: Handle,
    filename: LPCWSTR,
) -> GpStatus {
    add_private(collection, || {
        let path = streams::filename(filename).ok_or(STATUS_INVALID_PARAMETER)?;
        let name =
            String::from_utf16(&path[..path.len() - 1]).map_err(|_| STATUS_INVALID_PARAMETER)?;
        let host = crate::path::to_host(&name).ok_or(STATUS_INVALID_PARAMETER)?;
        if crate::path::is_host_private_keystore_path(&host) {
            return Err(STATUS_ACCESS_DENIED);
        }
        // Exclude devices and excessive file sizes before opening a stream.
        // STGM_SHARE_DENY_WRITE permits another reader of the same font.
        let meta = std::fs::metadata(host).map_err(|_| STATUS_INVALID_PARAMETER)?;
        if !meta.is_file() || meta.len() == 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if meta.len() > MAX_OWNED_BYTES as u64 {
            return Err(STATUS_OUT_OF_MEMORY);
        }
        let mut stream = std::ptr::null_mut();
        match GdipCreateStreamOnFile(path.as_ptr(), 0x8000_0000, &mut stream) {
            STATUS_OK => {}
            e @ (STATUS_ACCESS_DENIED | STATUS_OUT_OF_MEMORY) => return Err(e),
            _ => return Err(STATUS_INVALID_PARAMETER),
        }
        let result = streams::read_stream(stream);
        crate::com::com_call_release(stream);
        let bytes = result?;
        if bytes.len() as u64 != meta.len() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        Ok(bytes)
    })
}

// Font families and design-unit metrics.
pub unsafe extern "win64" fn GdipCreateFontFamilyFromName(
    name: LPCWSTR,
    collection: Handle,
    out: *mut Handle,
) -> GpStatus {
    output(out, || {
        let name = guest_name(name)?;
        let mut db = access()?;
        let collection = if collection.is_null() {
            db.installed()?
        } else {
            collection as usize
        };
        let id = db.named(collection, &name)?;
        db.clone_family(id)
    })
}

unsafe fn generic_family(out: *mut Handle, names: &[&str]) -> GpStatus {
    output(out, || {
        let mut db = access()?;
        let installed = db.installed()?;
        let id = db.find(installed, names)?;
        db.clone_family(id)
    })
}

pub unsafe extern "win64" fn GdipGetGenericFontFamilyMonospace(out: *mut Handle) -> GpStatus {
    generic_family(out, MONO)
}

pub unsafe extern "win64" fn GdipGetGenericFontFamilySansSerif(out: *mut Handle) -> GpStatus {
    // Arial provides native bold and italic outlines on both Apple platforms.
    generic_family(out, SANS)
}

pub unsafe extern "win64" fn GdipGetGenericFontFamilySerif(out: *mut Handle) -> GpStatus {
    generic_family(out, SERIF)
}

pub unsafe extern "win64" fn GdipCloneFontFamily(family: Handle, out: *mut Handle) -> GpStatus {
    output(out, || access()?.clone_family(family as usize))
}

pub unsafe extern "win64" fn GdipDeleteFontFamily(family: Handle) -> GpStatus {
    status(|| {
        let mut db = access()?;
        let id = family as usize;
        let f = db.families.get_mut(&id).ok_or(STATUS_INVALID_PARAMETER)?;
        if f.clones != 0 {
            f.clones -= 1;
        } else if !f.in_collection {
            return Err(STATUS_INVALID_PARAMETER);
        }
        db.prune(id);
        Ok(())
    })
}

pub unsafe extern "win64" fn GdipGetFamilyName(
    family: Handle,
    name: *mut u16,
    language: u16,
) -> GpStatus {
    status(|| {
        let db = access()?;
        let f = db.family(family as usize)?;
        // Windows 7 and newer accept a null destination on a valid family.
        if !name.is_null() {
            let display = f.display_name(language);
            if !guest_buffer(name, display.encode_utf16().count() + 1, true) {
                return Err(STATUS_INVALID_PARAMETER);
            }
            crate::strings::write_wide_z(name, FACE_SIZE, display);
        }
        Ok(())
    })
}

pub unsafe extern "win64" fn GdipIsStyleAvailable(
    family: Handle,
    style: i32,
    out: *mut BOOL,
) -> GpStatus {
    output(out, || {
        let db = access()?;
        let family = db.family(family as usize)?;
        // As in EnumFontFamilies, test actual styles, not decoration effects.
        Ok(BOOL::from(
            family.faces.iter().any(|face| face.style == style),
        ))
    })
}

fn metrics(family: Handle, style: i32) -> FontResult<Metrics> {
    let db = access()?;
    let family = db.family(family as usize)?;
    // Family metrics remain queryable even for a missing style. Wine
    // caches one set per family. Prefer the exact native face when present.
    Ok(family.face(style).or_else(|_| family.face(0))?.metrics)
}

pub unsafe extern "win64" fn GdipGetCellAscent(
    family: Handle,
    style: i32,
    out: *mut u16,
) -> GpStatus {
    output(out, || Ok(metrics(family, style)?.ascent))
}

pub unsafe extern "win64" fn GdipGetCellDescent(
    family: Handle,
    style: i32,
    out: *mut u16,
) -> GpStatus {
    output(out, || Ok(metrics(family, style)?.descent))
}

pub unsafe extern "win64" fn GdipGetEmHeight(
    family: Handle,
    style: i32,
    out: *mut u16,
) -> GpStatus {
    output(out, || Ok(metrics(family, style)?.em))
}

pub unsafe extern "win64" fn GdipGetLineSpacing(
    family: Handle,
    style: i32,
    out: *mut u16,
) -> GpStatus {
    output(out, || Ok(metrics(family, style)?.spacing))
}

// Font construction, ownership and queries.
pub(super) unsafe extern "win64" fn gdip_create_font(
    family: Handle,
    size: f32,
    style: i32,
    unit: u32,
    out: *mut Handle,
) -> GpStatus {
    output(out, || {
        if !size.is_finite() || size < 0.0 || unit > 6 || style & !15 != 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let mut db = access()?;
        let family = family as usize;
        let face = db.family(family)?.face(style)?;
        let charset = face.charset(1);
        let style = style | face.style;
        Ok(db.insert_font(Font {
            family,
            face,
            size,
            style,
            unit,
            charset,
        }))
    })
}
crate::win64_bridge!(fn gdip_create_font(Handle, f32, i32, u32, *mut Handle) -> GpStatus);

pub unsafe extern "win64" fn GdipCloneFont(font: Handle, out: *mut Handle) -> GpStatus {
    output(out, || {
        let mut db = access()?;
        let value = db.font(font)?.clone();
        Ok(db.insert_font(value))
    })
}

pub unsafe extern "win64" fn GdipDeleteFont(font: Handle) -> GpStatus {
    status(|| {
        let mut db = access()?;
        let value = db
            .fonts
            .remove(&(font as usize))
            .ok_or(STATUS_INVALID_PARAMETER)?;
        db.prune(value.family);
        Ok(())
    })
}

pub unsafe extern "win64" fn GdipGetFamily(font: Handle, out: *mut Handle) -> GpStatus {
    output(out, || {
        let mut db = access()?;
        let family = db.font(font)?.family;
        db.clone_family(family)
    })
}

pub unsafe extern "win64" fn GdipGetFontSize(font: Handle, out: *mut f32) -> GpStatus {
    output(out, || Ok(access()?.font(font)?.size))
}

pub unsafe extern "win64" fn GdipGetFontStyle(font: Handle, out: *mut i32) -> GpStatus {
    output(out, || Ok(access()?.font(font)?.style))
}

pub unsafe extern "win64" fn GdipGetFontUnit(font: Handle, out: *mut u32) -> GpStatus {
    output(out, || Ok(access()?.font(font)?.unit))
}

pub(super) unsafe extern "win64" fn gdip_get_font_height_given_dpi(
    font: Handle,
    dpi: f32,
    out: *mut f32,
) -> GpStatus {
    output(out, || access()?.font(font)?.height(dpi))
}
crate::win64_bridge!(fn gdip_get_font_height_given_dpi(Handle, f32, *mut f32) -> GpStatus);

pub unsafe extern "win64" fn GdipGetFontHeight(
    font: Handle,
    graphics: Handle,
    out: *mut f32,
) -> GpStatus {
    output(out, || {
        // GDI+ computes display-pixel line spacing first. The optional
        // graphics context only converts that result to the page unit.
        let display_dpi = crate::user32::window::dpi().max(1) as f32;
        let height = access()?.font(font)?.height(display_dpi)?;
        if graphics.is_null() {
            return Ok(height);
        }
        let graphics = get_graphics(graphics).ok_or(STATUS_INVALID_PARAMETER)?;
        let g = graphics.lock().unwrap_or_else(|e| e.into_inner());
        if g.dc.is_some() {
            return Err(STATUS_OBJECT_BUSY);
        }
        let height = height / state::unit_factor(g.page_unit, g.dpi_y);
        if !height.is_finite() {
            return Err(STATUS_INVALID_PARAMETER);
        }
        Ok(height)
    })
}

/// A scaled, retained CTFont. Callers borrow `ct` only for this object's
/// lifetime. Layout uses page coordinates, before the graphics transform.
pub(super) struct LayoutFont {
    pub(super) ct: CfRef,
    pub(super) style: i32,
    pub(super) em_size: f32,
    pub(super) line_height: f32,
}

impl Drop for LayoutFont {
    fn drop(&mut self) {
        unsafe { CFRelease(self.ct) }
    }
}

fn layout(face: &Face, style: i32, em_size: f32) -> FontResult<LayoutFont> {
    let style = style | face.style;
    let line_height = face.metrics.height(em_size);
    if !em_size.is_finite() || em_size <= 0.0 || !line_height.is_finite() || style & !15 != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let slant = [1.0f64, 0.0, 0.25, 1.0, 0.0, 0.0];
    let matrix = if style & ITALIC != 0 && face.style & ITALIC == 0 {
        slant.as_ptr().cast()
    } else {
        null()
    };
    let ct = unsafe { CTFontCreateCopyWithAttributes(face.font.0, em_size as f64, matrix, null()) };
    if ct.is_null() {
        return Err(FONT_STYLE_NOT_FOUND);
    }
    Ok(LayoutFont {
        ct,
        style,
        em_size,
        line_height,
    })
}

pub(super) fn layout_family(family: Handle, style: i32, em_size: f32) -> FontResult<LayoutFont> {
    let face = access()?.family(family as usize)?.face(style)?;
    layout(&face, style, em_size)
}

fn em_in_page_units(font: &Font, g: &GpGraphicsObj) -> f32 {
    if matches!(font.unit, 0 | UNIT_PIXEL) {
        return font.size;
    }
    let dpi = if matches!(g.page_unit, 1 | UNIT_PIXEL) {
        g.dpi_x
    } else {
        g.dpi_y
    };
    let scale = if g.page_unit == 1 { 1.0 } else { g.page_scale };
    font.size * state::unit_factor(font.unit, dpi) / (state::unit_factor(g.page_unit, dpi) * scale)
}

pub(super) fn layout_font(font: Handle, g: &GpGraphicsObj) -> FontResult<LayoutFont> {
    let font = access()?.font(font)?.clone();
    layout(&font.face, font.style, em_in_page_units(&font, g))
}

// An EMF+ Font object carries the original size and unit. Copy all fields
// under one registry lock, before any recording or graphics callbacks.
pub(super) fn recording_font(h: Handle) -> FontResult<(String, f32, i32, u32)> {
    let db = access()?;
    let font = db.font(h)?;
    // The record contains a counted UTF-16 sequence, without the
    // LOGFONT limit that would conflate two long family names.
    let name = db.family(font.family)?.name.clone();
    Ok((name, font.size, font.style, font.unit))
}

// GDI interop. The ANSI and Unicode LOGFONT structures share the same
// 28-byte scalar prefix, with a 32-byte or 32-WCHAR face name.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Attributes {
    height: i32,
    width: i32,
    escapement: i32,
    orientation: i32,
    weight: i32,
    italic: u8,
    underline: u8,
    strikeout: u8,
    charset: u8,
    out_precision: u8,
    clip_precision: u8,
    quality: u8,
    pitch_family: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct LogFont<T> {
    attrs: Attributes,
    face: [T; FACE_SIZE],
}
const _: () = assert!(std::mem::size_of::<LogFont<u8>>() == 60);
const _: () = assert!(std::mem::size_of::<LogFont<u16>>() == 92);

fn until_nul<T: Default + PartialEq>(name: &[T]) -> &[T] {
    &name[..name
        .iter()
        .position(|c| *c == T::default())
        .unwrap_or(name.len())]
}

fn from_logfont(attrs: Attributes, name: &[u16]) -> FontResult<Handle> {
    let name = String::from_utf16_lossy(name);
    let mut db = access()?;
    let collection = db.installed()?;
    let family = match db.named(collection, name.strip_prefix('@').unwrap_or(&name)) {
        Ok(id) => id,
        Err(FONT_FAMILY_NOT_FOUND) => {
            if attrs.weight == 0 && attrs.charset == 0 {
                return Err(NOT_TRUE_TYPE_FONT);
            }
            let substitute = if attrs.pitch_family & 3 == 1 || attrs.pitch_family & 0xf0 == 0x30 {
                MONO
            } else if attrs.pitch_family & 0xf0 == 0x10 {
                SERIF
            } else {
                SANS
            };
            db.find(collection, substitute)
                .map_err(|_| NOT_TRUE_TYPE_FONT)?
        }
        Err(status) => return Err(status),
    };
    let weight = if attrs.weight == 0 {
        400
    } else {
        attrs.weight.clamp(1, 1000) as u16
    };
    let style = i32::from(weight > 550) * BOLD
        | i32::from(attrs.italic != 0) * ITALIC
        | i32::from(attrs.underline != 0) * UNDERLINE
        | i32::from(attrs.strikeout != 0) * STRIKEOUT;
    let face = db.family(family)?.select(style, weight)?;
    let size = face.logfont_size(attrs.height)?;
    let charset = face.charset(attrs.charset);
    let style = style | face.style;
    Ok(db.insert_font(Font {
        family,
        face,
        size,
        style,
        unit: 0,
        charset,
    }))
}

const OBJ_FONT: u32 = 6;

pub unsafe extern "win64" fn GdipCreateFontFromDC(hdc: usize, out: *mut Handle) -> GpStatus {
    output(out, || {
        let selected = gdi32::GetCurrentObject(hdc, OBJ_FONT);
        let mut lf = LogFont::<u16>::default();
        let size = std::mem::size_of_val(&lf) as i32;
        if selected == 0
            || gdi32::GetObjectW(selected, size, std::ptr::addr_of_mut!(lf).cast()) != size
        {
            return Err(STATUS_GENERIC_ERROR);
        }
        from_logfont(lf.attrs, until_nul(&lf.face))
    })
}

pub unsafe extern "win64" fn GdipCreateFontFromLogfontW(
    hdc: usize,
    input: *const u8,
    out: *mut Handle,
) -> GpStatus {
    output(out, || {
        if !guest_buffer(input.cast::<LogFont<u16>>(), 1, false)
            || gdi32::GetCurrentObject(hdc, OBJ_FONT) == 0
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let lf = input.cast::<LogFont<u16>>().read_unaligned();
        from_logfont(lf.attrs, until_nul(&lf.face))
    })
}

pub unsafe extern "win64" fn GdipCreateFontFromLogfontA(
    hdc: usize,
    input: *const u8,
    out: *mut Handle,
) -> GpStatus {
    output(out, || {
        if !guest_buffer(input.cast::<LogFont<u8>>(), 1, false)
            || gdi32::GetCurrentObject(hdc, OBJ_FONT) == 0
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let lf = input.cast::<LogFont<u8>>().read_unaligned();
        let family = crate::kernel32::string::mb_to_wide(0, 0, until_nul(&lf.face))
            .map_err(|_| STATUS_GENERIC_ERROR)?;
        from_logfont(lf.attrs, &family)
    })
}

fn to_logfont(font: Handle, graphics: Handle) -> FontResult<LogFont<u16>> {
    let (font, name) = {
        let db = access()?;
        let font = db.font(font)?;
        let name = &db.family(font.family)?.name;
        (font.clone(), family_name(name).to_owned())
    };
    let graphics = get_graphics(graphics).ok_or(STATUS_INVALID_PARAMETER)?;
    let g = graphics.lock().unwrap_or_else(|e| e.into_inner());
    if g.dc.is_some() {
        return Err(STATUS_OBJECT_BUSY);
    }
    let mut matrix = g.world_transform;
    if let GraphicsTarget::Hdc(dc) = &g.target {
        let mut xf = std::mem::MaybeUninit::<gdi32::XFORM>::uninit();
        if unsafe { gdi32::GetWorldTransform(*dc, xf.as_mut_ptr()) } == 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let xf = unsafe { xf.assume_init() };
        matrix = matrix_multiply(
            &matrix,
            &[xf.eM11, xf.eM12, xf.eM21, xf.eM22, xf.eDx, xf.eDy],
        );
    }
    let height = if matches!(font.unit, 0 | UNIT_PIXEL) {
        let scale = if g.page_unit == 1 { 1.0 } else { g.page_scale };
        font.size * state::unit_factor(g.page_unit, g.dpi_y) * scale
    } else {
        let dpi = if matches!(g.page_unit, 1 | UNIT_PIXEL) {
            g.dpi_x
        } else {
            g.dpi_y
        };
        font.size * state::unit_factor(font.unit, dpi)
    };
    let height = (height * matrix[2].hypot(matrix[3])).round();
    let angle = -matrix[1].atan2(matrix[0]).to_degrees() * 10.0;
    if !height.is_finite() || height >= i32::MAX as f32 || !angle.is_finite() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let orientation = ((angle + 0.5).floor() as i32).rem_euclid(3600);
    let attrs = Attributes {
        height: -(height as i32),
        escapement: orientation,
        orientation,
        weight: i32::from(font.face.weight),
        italic: u8::from(font.style & ITALIC != 0),
        underline: u8::from(font.style & UNDERLINE != 0),
        strikeout: u8::from(font.style & STRIKEOUT != 0),
        charset: font.charset,
        ..Attributes::default()
    };
    let mut face = [0; FACE_SIZE];
    for (slot, unit) in face.iter_mut().zip(name.encode_utf16()) {
        *slot = unit;
    }
    Ok(LogFont { attrs, face })
}

pub unsafe extern "win64" fn GdipGetLogFontW(
    font: Handle,
    graphics: Handle,
    out: *mut u8,
) -> GpStatus {
    output(out.cast(), || to_logfont(font, graphics))
}

pub unsafe extern "win64" fn GdipGetLogFontA(
    font: Handle,
    graphics: Handle,
    out: *mut u8,
) -> GpStatus {
    output(out.cast(), || {
        let wide = to_logfont(font, graphics)?;
        let (bytes, _) = crate::kernel32::string::wide_to_mb(0, 0, until_nul(&wide.face), None)
            .map_err(|_| STATUS_GENERIC_ERROR)?;
        if bytes.len() >= FACE_SIZE {
            return Err(STATUS_GENERIC_ERROR);
        }
        let mut face = [0; FACE_SIZE];
        face[..bytes.len()].copy_from_slice(&bytes);
        Ok(LogFont {
            attrs: wide.attrs,
            face,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    struct Session(usize);
    impl Session {
        fn start() -> Self {
            let input = [1u64, 0, 0];
            let mut token = 0;
            assert_eq!(
                unsafe { GdiplusStartup(&mut token, input.as_ptr().cast(), null_mut()) },
                STATUS_OK
            );
            Self(token)
        }
    }
    impl Drop for Session {
        fn drop(&mut self) {
            unsafe { GdiplusShutdown(self.0) }
        }
    }

    #[test]
    fn design_metrics_prefer_hhea_then_win_or_typographic_values() {
        let hhea = [0, 1, 0, 0, 8, 1, 0xfe, 0x59, 0, 0];
        let mut os = [0u8; 78];
        os[68..78].copy_from_slice(&[0x04, 0, 0xff, 0x80, 0, 20, 0x05, 0, 0, 100]);
        let metrics = Metrics::parse(2048, &hhea, &os).unwrap();
        assert_eq!(
            (metrics.ascent, metrics.descent, metrics.spacing),
            (2049, 423, 2472)
        );
        assert_eq!(metrics.height(40.0), 48.28125);
        assert_eq!(metrics.cell, 1380);
        assert_eq!(Metrics::parse(2048, &[], &os).unwrap().spacing, 1400);
        os[74..].fill(0);
        assert_eq!(Metrics::parse(2048, &[], &os).unwrap().spacing, 1172);
        assert!(Metrics::parse(0, &hhea, &os).is_none());
        assert!(Metrics::parse(2048, &hhea[..6], &os[..24]).is_none());
        let vdmx = [
            0, 1, 0, 1, 0, 1, 1, 1, 1, 1, 0, 12, 0, 2, 9, 10, 0, 9, 0, 9, 0xff, 0xfe, 0, 10, 0, 10,
            0xff, 0xfd,
        ];
        assert_eq!(vdmx_height(&vdmx, 12), Some(9));
        assert_eq!(vdmx_height(&vdmx, 13), Some(10));
        assert_eq!(vdmx_height(&vdmx[..25], 13), None);
        assert_eq!(vdmx_height(&vdmx, 99), None);
    }

    #[test]
    fn localized_windows_names_select_valid_typographic_records() {
        let records = [
            (0x0409u16, 1u16, "Legacy"),
            (0x0409, 16, "Typographic"),
            (0x0411, 1, "日本語"),
            (0x0411, 16, "invalid\0name"),
            (0x040c, 1, "123456789012345678901234567890𐐀"),
        ];
        let base = 6 + records.len() * 12;
        let mut bytes: Vec<u8> = [0, records.len() as u16, base as u16]
            .into_iter()
            .flat_map(u16::to_be_bytes)
            .collect();
        let mut data = Vec::new();
        for (lang, id, text) in records {
            let length = text.encode_utf16().count() as u16 * 2;
            let fields = [3, 1, lang, id, length, data.len() as u16];
            bytes.extend(fields.into_iter().flat_map(u16::to_be_bytes));
            data.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
        }
        bytes.extend(data);
        assert!(localized_names(&bytes[..base - 1]).is_empty());
        let family = Family {
            name: "Default".to_owned(),
            localized: localized_names(&bytes),
            faces: Vec::new(),
            in_collection: false,
            clones: 0,
        };
        assert_eq!(family.display_name(0x0409), "Typographic");
        assert_eq!(family.display_name(0x0809), "Typographic");
        assert_eq!(family.display_name(0x0411), "日本語");
        assert_eq!(
            family.display_name(0x040c),
            "123456789012345678901234567890"
        );
        assert_eq!(family.display_name(0), "Default");
        assert_eq!(family.display_name(0x0407), "Default");
    }

    #[test]
    fn installed_families_share_handles_and_expose_native_metrics() {
        let _session = Session::start();
        unsafe {
            let mut collection = null_mut();
            let mut again = null_mut();
            assert_eq!(GdipNewInstalledFontCollection(&mut collection), STATUS_OK);
            assert_eq!(GdipNewInstalledFontCollection(&mut again), STATUS_OK);
            assert_eq!(collection, again);
            assert_eq!(
                GdipDeletePrivateFontCollection(&mut again),
                STATUS_INVALID_PARAMETER
            );
            let mut count = 0;
            assert_eq!(
                GdipGetFontCollectionFamilyCount(collection, &mut count),
                STATUS_OK
            );
            assert!(count > 0);
            let mut found = -1;
            assert_eq!(
                GdipGetFontCollectionFamilyList(collection, 0, null_mut(), &mut found),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(found, -1);
            let mut raw = vec![0xffu8; (count as usize + 1) * std::mem::size_of::<Handle>() + 2];
            let list = raw.as_mut_ptr().add(1).cast::<Handle>();
            assert_eq!(
                GdipGetFontCollectionFamilyList(collection, -1, list, &mut found),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipGetFontCollectionFamilyList(collection, count + 1, list, &mut found),
                STATUS_OK
            );
            assert_eq!(found, count);
            assert!(list.add(count as usize).read_unaligned().is_null());
            assert_eq!((raw[0], raw[raw.len() - 1]), (0xff, 0xff));

            let mut sans = null_mut();
            let mut serif = null_mut();
            let mut mono = null_mut();
            assert_eq!(GdipGetGenericFontFamilySansSerif(&mut sans), STATUS_OK);
            assert_eq!(GdipGetGenericFontFamilySerif(&mut serif), STATUS_OK);
            assert_eq!(GdipGetGenericFontFamilyMonospace(&mut mono), STATUS_OK);
            for id in [sans, serif, mono] {
                assert!((0..count as usize).any(|i| list.add(i).read_unaligned() == id));
            }
            let mut buf = [0x5au8; 66];
            let name = buf.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(GdipGetFamilyName(sans, name, 0), STATUS_OK);
            assert_eq!(GdipGetFamilyName(sans, null_mut(), 0), STATUS_OK);
            assert_eq!((buf[0], buf[65]), (0x5a, 0x5a));
            assert!(!crate::strings::read_wide_z(name, 32).is_empty());
            let mut family = null_mut();
            assert_eq!(
                GdipCreateFontFamilyFromName(name, null_mut(), &mut family),
                STATUS_OK
            );
            assert_eq!(family, sans);
            let missing = crate::strings::to_wide_z("NoSuchGdiPlusFamily_42");
            assert_eq!(
                GdipCreateFontFamilyFromName(missing.as_ptr(), collection, &mut family),
                FONT_FAMILY_NOT_FOUND
            );
            assert_eq!(family, sans);
            let mut available = 0;
            assert_eq!(GdipIsStyleAvailable(family, 0, &mut available), STATUS_OK);
            assert_eq!(available, 1);
            assert_eq!(
                GdipIsStyleAvailable(family, 0x100, &mut available),
                STATUS_OK
            );
            assert_eq!(available, 0);
            let mut unaligned = [0xc3u8; 4];
            let em = unaligned.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(GdipGetEmHeight(family, 0, em), STATUS_OK);
            assert_eq!((unaligned[0], unaligned[3]), (0xc3, 0xc3));
            let (mut asc, mut desc, mut line) = (0, 0, 0);
            assert_eq!(GdipGetCellAscent(family, 0, &mut asc), STATUS_OK);
            assert_eq!(GdipGetCellDescent(family, 0, &mut desc), STATUS_OK);
            assert_eq!(GdipGetLineSpacing(family, 0, &mut line), STATUS_OK);
            assert!(asc > 0 && desc > 0 && line > 0 && em.read_unaligned() > 0);
            let drawable = layout_family(family, 0, 20.0).unwrap();
            assert_eq!(
                drawable.line_height,
                f32::from(line) * 20.0 / f32::from(em.read_unaligned())
            );
            assert!(!drawable.ct.is_null());
            assert_eq!(
                GdipGetLineSpacing(collection, 0, &mut line),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipGetCellAscent(family, 0, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            for id in [family, sans, serif, mono] {
                assert_eq!(GdipDeleteFontFamily(id), STATUS_OK);
            }
        }
    }

    #[test]
    fn mixed_abi_font_creation_clone_and_height_scaling() {
        let _session = Session::start();
        let em_height: unsafe extern "win64" fn(Handle, i32, *mut u16) -> GpStatus =
            GdipGetEmHeight;
        for (slot, symbol, ptr) in [
            (78, "GdipCreateFont", crate::bridge_entry!(gdip_create_font)),
            (
                256,
                "GdipGetFontHeightGivenDPI",
                crate::bridge_entry!(gdip_get_font_height_given_dpi),
            ),
            (248, "GdipGetEmHeight", em_height as *const ()),
            (
                448,
                "GdipPrivateAddMemoryFont",
                GdipPrivateAddMemoryFont as *const (),
            ),
            (298, "GdipGetLogFontA", GdipGetLogFontA as *const ()),
        ] {
            assert_eq!(crate::lookup("gdiplus.dll", symbol), Some(ptr));
            assert_eq!(crate::lookup_ordinal("gdiplus.dll", slot), Some(ptr));
        }
        unsafe {
            let mut family = null_mut();
            let mut font: Handle = null_mut();
            assert_eq!(GdipGetGenericFontFamilySansSerif(&mut family), STATUS_OK);
            assert_eq!(
                gdip_create_font(family, -1.0, 0, 3, &mut font),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                gdip_create_font(family, f32::NAN, 0, 3, &mut font),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                gdip_create_font(family, 12.5, 0, 7, &mut font),
                STATUS_INVALID_PARAMETER
            );
            assert!(font.is_null());
            let mut unaligned = [0x7du8; 6];
            let height = unaligned.as_mut_ptr().add(1).cast::<f32>();
            #[cfg(target_arch = "aarch64")]
            {
                let xmm1 = |v: f32| f64::from_bits(v.to_bits() as u64);
                assert_eq!(
                    gdip_create_font::bridge(
                        family as u64,
                        u64::MAX,
                        UNDERLINE as u64,
                        3,
                        std::ptr::addr_of_mut!(font) as u64,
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
                        0.0,
                        xmm1(12.5),
                        0.0,
                        0.0,
                    ),
                    STATUS_OK
                );
                assert_eq!(
                    gdip_get_font_height_given_dpi::bridge(
                        font as u64,
                        u64::MAX,
                        height as u64,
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
                        0,
                        0.0,
                        xmm1(144.0),
                        0.0,
                        0.0,
                    ),
                    STATUS_OK
                );
            }
            #[cfg(not(target_arch = "aarch64"))]
            {
                assert_eq!(
                    gdip_create_font(family, 12.5, UNDERLINE, 3, &mut font),
                    STATUS_OK
                );
                assert_eq!(
                    gdip_get_font_height_given_dpi(font, 144.0, height),
                    STATUS_OK
                );
            }
            let mut em = 0;
            let mut line = 0;
            assert_eq!(GdipGetEmHeight(family, 0, &mut em), STATUS_OK);
            assert_eq!(GdipGetLineSpacing(family, 0, &mut line), STATUS_OK);
            assert_eq!(
                height.read_unaligned(),
                25.0 * f32::from(line) / f32::from(em)
            );
            assert_eq!((unaligned[0], unaligned[5]), (0x7d, 0x7d));
            let mut copy = null_mut();
            assert_eq!(GdipCloneFont(font, &mut copy), STATUS_OK);
            assert_ne!(copy, font);
            assert_eq!(GdipDeleteFont(font), STATUS_OK);
            assert_eq!(GdipDeleteFont(font), STATUS_INVALID_PARAMETER);
            let (mut size, mut style, mut unit) = (0.0, 0, 0);
            assert_eq!(GdipGetFontSize(copy, &mut size), STATUS_OK);
            assert_eq!(GdipGetFontStyle(copy, &mut style), STATUS_OK);
            assert_eq!(GdipGetFontUnit(copy, &mut unit), STATUS_OK);
            assert_eq!((size, style, unit), (12.5, UNDERLINE, 3));
            let mut name = [0u16; FACE_SIZE];
            assert_eq!(GdipGetFamilyName(family, name.as_mut_ptr(), 0), STATUS_OK);
            assert_eq!(
                recording_font(copy).unwrap(),
                (
                    crate::strings::read_wide_z(name.as_ptr(), FACE_SIZE),
                    size,
                    style,
                    unit
                )
            );
            assert_eq!(recording_font(font), Err(STATUS_INVALID_PARAMETER));
            let mut same = null_mut();
            assert_eq!(GdipGetFamily(copy, &mut same), STATUS_OK);
            assert_eq!(same, family);
            assert_eq!(GdipGetFontHeight(copy, null_mut(), height), STATUS_OK);
            assert!(height.read_unaligned() > 0.0);
            assert_eq!(
                GdipGetFontHeight(copy, family, height),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipDeleteFontFamily(same), STATUS_OK);
            assert_eq!(GdipDeleteFontFamily(family), STATUS_OK);
            assert_eq!(GdipDeleteFont(copy), STATUS_OK);
        }
    }

    #[test]
    fn private_collection_rejects_bad_data_without_mutation() {
        let _session = Session::start();
        unsafe {
            let mut private = null_mut();
            assert_eq!(GdipNewPrivateFontCollection(&mut private), STATUS_OK);
            let data = b"not a typeface";
            assert_eq!(
                GdipPrivateAddMemoryFont(private, data.as_ptr().cast(), -1),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipPrivateAddMemoryFont(private, null(), 12),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipPrivateAddMemoryFont(private, data.as_ptr().cast(), data.len() as i32),
                STATUS_OUT_OF_MEMORY
            );
            assert_eq!(
                GdipPrivateAddFontFile(private, null()),
                STATUS_INVALID_PARAMETER
            );
            let mut count = -1;
            let mut family = private;
            assert_eq!(
                GdipGetFontCollectionFamilyList(private, 1, &mut family, &mut count),
                STATUS_OK
            );
            assert_eq!(count, 0);
            assert!(family.is_null());
            let name = crate::strings::to_wide_z("Arial");
            assert_eq!(
                GdipCreateFontFamilyFromName(name.as_ptr(), private, &mut family),
                FONT_FAMILY_NOT_FOUND
            );
            let stale = private;
            assert_eq!(GdipDeletePrivateFontCollection(&mut private), STATUS_OK);
            assert_eq!(
                GdipGetFontCollectionFamilyCount(stale, &mut count),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                GdipDeletePrivateFontCollection(&mut private),
                STATUS_INVALID_PARAMETER
            );
        }
    }

    #[cfg(target_os = "macos")]
    fn system_font() -> (&'static Path, &'static str) {
        let root = Path::new("/System/Library/Fonts/Supplemental");
        let name = ["Arial.ttf", "Tahoma.ttf", "Times New Roman.ttf"]
            .into_iter()
            .find(|name| root.join(name).is_file())
            .expect("a system TrueType font");
        (root, name)
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn private_font_file_obeys_guest_stream_sharing() {
        let _session = Session::start();
        let (root, name) = system_font();
        let _mount = crate::path::tests::scoped_mount_for_test(r"P:\GdipFonts", root);
        let wide = crate::strings::to_wide_z(&format!(r"P:\GdipFonts\{name}"));
        let mut odd = vec![0x5a];
        odd.extend(wide.iter().flat_map(|u| u.to_le_bytes()));
        unsafe {
            let mut private = null_mut();
            assert_eq!(GdipNewPrivateFontCollection(&mut private), STATUS_OK);
            for (mode, expected) in [(0x10, STATUS_INVALID_PARAMETER), (0x20, STATUS_OK)] {
                let mut other = null_mut();
                assert_eq!(
                    crate::misc::shcore::SHCreateStreamOnFileW(wide.as_ptr(), mode, &mut other),
                    0
                );
                let result = GdipPrivateAddFontFile(private, odd.as_ptr().add(1).cast());
                crate::com::com_call_release(other);
                assert_eq!(result, expected);
                let mut count = -1;
                assert_eq!(
                    GdipGetFontCollectionFamilyCount(private, &mut count),
                    STATUS_OK
                );
                assert_eq!(count, i32::from(expected == STATUS_OK));
            }
            assert_eq!(GdipDeletePrivateFontCollection(&mut private), STATUS_OK);
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn private_font_copies_unaligned_input_and_preserves_clone_lifetime() {
        let _session = Session::start();
        let (root, name) = system_font();
        let bytes = std::fs::read(root.join(name)).unwrap();
        let mut unaligned = vec![0];
        unaligned.extend_from_slice(&bytes);
        unsafe {
            let mut private = null_mut();
            assert_eq!(GdipNewPrivateFontCollection(&mut private), STATUS_OK);
            for _ in 0..2 {
                assert_eq!(
                    GdipPrivateAddMemoryFont(
                        private,
                        unaligned.as_ptr().add(1).cast(),
                        bytes.len() as i32
                    ),
                    STATUS_OK
                );
            }
            unaligned.fill(0);
            drop(unaligned);
            let mut count = 0;
            assert_eq!(
                GdipGetFontCollectionFamilyCount(private, &mut count),
                STATUS_OK
            );
            assert_eq!(count, 1);
            let mut family = null_mut();
            let mut clone = null_mut();
            let mut font = null_mut();
            assert_eq!(
                GdipGetFontCollectionFamilyList(private, 1, &mut family, &mut count),
                STATUS_OK
            );
            assert_eq!(GdipCloneFontFamily(family, &mut clone), STATUS_OK);
            assert_eq!(family, clone);
            assert_eq!(
                gdip_create_font(family, 16.0, 0, UNIT_PIXEL, &mut font),
                STATUS_OK
            );
            assert_eq!(GdipDeletePrivateFontCollection(&mut private), STATUS_OK);
            let mut name = [0u16; FACE_SIZE];
            assert_eq!(
                GdipGetFamilyName(clone, name.as_mut_ptr(), 0x409),
                STATUS_OK
            );
            assert_ne!(name[0], 0);
            assert_eq!(GdipDeleteFontFamily(clone), STATUS_OK);
            let mut from_font = null_mut();
            assert_eq!(GdipGetFamily(font, &mut from_font), STATUS_OK);
            assert_eq!(family, from_font);
            assert_eq!(GdipDeleteFont(font), STATUS_OK);
            let layout = layout_family(from_font, 0, 16.0).unwrap();
            assert!(layout.line_height > 0.0);
            assert_eq!(GdipDeleteFontFamily(from_font), STATUS_OK);
            assert_eq!(
                GdipGetFamilyName(family, name.as_mut_ptr(), 0),
                STATUS_INVALID_PARAMETER
            );
            assert!(CTFontGetUnitsPerEm(layout.ct) > 0);
        }
    }

    #[test]
    fn gdi_logfont_and_selected_dc_use_world_units_and_graphics_transforms() {
        let _session = Session::start();
        unsafe {
            let dc = gdi32::CreateCompatibleDC(0);
            assert_ne!(dc, 0);
            let mut graphics = null_mut();
            assert_eq!(GdipCreateFromHDC(dc, &mut graphics), STATUS_OK);
            let mut family = null_mut();
            assert_eq!(GdipGetGenericFontFamilySansSerif(&mut family), STATUS_OK);
            let mut lf = LogFont::<u16>::default();
            assert_eq!(
                GdipGetFamilyName(family, lf.face.as_mut_ptr(), 0),
                STATUS_OK
            );
            lf.attrs.height = -25;
            lf.attrs.weight = 400;
            lf.attrs.underline = 1;
            lf.attrs.italic = 1;
            lf.attrs.strikeout = 1;
            let mut wide = [0xabu8; 94];
            let mut ansi = [0x7cu8; 62];
            let w = wide.as_mut_ptr().add(1);
            let a = ansi.as_mut_ptr().add(1);
            w.cast::<LogFont<u16>>().write_unaligned(lf);
            let mut font = null_mut();
            assert_eq!(
                GdipCreateFontFromLogfontW(0, w, &mut font),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipCreateFontFromLogfontW(dc, w, &mut font), STATUS_OK);
            assert_eq!(
                GdipGetLogFontA(font, null_mut(), a),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(GdipGetLogFontA(font, graphics, a), STATUS_OK);
            let lfa = a.cast::<LogFont<u8>>().read_unaligned();
            assert_eq!(lfa.attrs.height, -25);
            assert_eq!(lfa.attrs.underline, 1);
            assert_eq!((ansi[0], ansi[61]), (0x7c, 0x7c));
            assert_eq!(GdipDeleteFont(font), STATUS_OK);
            assert_eq!(GdipCreateFontFromLogfontA(dc, a, &mut font), STATUS_OK);
            let (mut size, mut style, mut unit) = (0.0, 0, 5);
            assert_eq!(GdipGetFontSize(font, &mut size), STATUS_OK);
            assert_eq!(GdipGetFontUnit(font, &mut unit), STATUS_OK);
            assert_eq!(GdipGetFontStyle(font, &mut style), STATUS_OK);
            assert_eq!(
                (size, unit, style),
                (25.0, 0, ITALIC | UNDERLINE | STRIKEOUT)
            );
            let mut before = -1.0;
            let mut leased_dc = 0;
            assert_eq!(GdipGetDC(graphics, &mut leased_dc), STATUS_OK);
            assert_eq!(
                GdipGetFontHeight(font, graphics, &mut before),
                STATUS_OBJECT_BUSY
            );
            assert_eq!(before, -1.0);
            assert_eq!(GdipGetLogFontW(font, graphics, w), STATUS_OBJECT_BUSY);
            assert_eq!(GdipReleaseDC(graphics, leased_dc), STATUS_OK);
            assert_eq!(GdipGetFontHeight(font, graphics, &mut before), STATUS_OK);
            let selected = gdi32::CreateFontIndirectW(w);
            assert_ne!(selected, 0);
            let old = gdi32::SelectObject(dc, selected);
            assert_ne!(old, 0);
            let mut from_dc = null_mut();
            assert_eq!(GdipCreateFontFromDC(dc, &mut from_dc), STATUS_OK);
            assert_eq!(gdi32::GetCurrentObject(dc, OBJ_FONT), selected);
            assert_eq!(gdi32::SelectObject(dc, old), selected);
            assert_ne!(gdi32::DeleteObject(selected), 0);
            assert_eq!(
                GdipScaleWorldTransform(graphics, 2.0, 3.0, MATRIX_ORDER_APPEND),
                STATUS_OK
            );
            assert_eq!(
                GdipRotateWorldTransform(graphics, 45.0, MATRIX_ORDER_APPEND),
                STATUS_OK
            );
            assert_eq!(GdipGetLogFontW(from_dc, graphics, w), STATUS_OK);
            let result = w.cast::<LogFont<u16>>().read_unaligned();
            assert_eq!(result.attrs.height, -75);
            assert_eq!(result.attrs.orientation, 3150);
            assert_eq!(result.attrs.escapement, 3150);
            assert_eq!(result.face, lf.face);
            assert_eq!((wide[0], wide[93]), (0xab, 0xab));
            let mut after = 0.0;
            assert_eq!(GdipGetFontHeight(from_dc, graphics, &mut after), STATUS_OK);
            assert_eq!(before, after);
            let g = get_graphics(graphics).unwrap();
            let drawable = layout_font(from_dc, &g.lock().unwrap()).unwrap();
            assert_eq!(drawable.em_size, 25.0);
            assert_eq!(drawable.style, style);
            assert_eq!(GdipDeleteFontFamily(family), STATUS_OK);
            assert_eq!(GdipDeleteFont(font), STATUS_OK);
            assert_eq!(GdipDeleteFont(from_dc), STATUS_OK);
            assert_eq!(GdipDeleteGraphics(graphics), STATUS_OK);
            assert_ne!(gdi32::DeleteDC(dc), 0);
        }
    }
}
