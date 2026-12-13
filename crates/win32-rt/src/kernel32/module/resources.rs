//! Resource directory enumeration for images mapped at their PE RVAs.
//! Adapted from Wine 12.0-rc2 dlls/kernelbase/loader.c and
//! dlls/kernel32/resource.c. Copyright 1993 Robert J. Amstadt, 2006 Mike
//! McCormack, 1995, 2003, 2019 Alexandre Julliard.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::kernel32::memory;
use crate::ntdll::{
    ntstatus_to_win32, nul_terminated, resource_language_order, ResourceImage, ResourceKey,
};
use std::collections::BTreeMap;
use std::sync::Arc;

const MISSING: u32 = err::ERROR_RESOURCE_DATA_NOT_FOUND;
const TAG: u32 = 0x8000_0000;
const RESOURCE_ENUM_LN: u32 = 1;
const ERROR_RESOURCE_LANG_NOT_FOUND: u32 = 1815;

/// Win32 accepts integer pointers or strings, including decimal "#123".
/// NT lookup expects uppercase search keys, with no UTF-16 normalization.
pub(super) fn parse_key(value: usize, wide: bool) -> Result<ResourceKey, u32> {
    if value <= u16::MAX as usize {
        return Ok(ResourceKey::Id(value as u16));
    }
    let mut units: Vec<u16> = if wide {
        nul_terminated::<2>(value, 2 * 0x10000)
            .ok_or(err::ERROR_INVALID_PARAMETER)?
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect()
    } else {
        let bytes = nul_terminated::<1>(value, 4 * 0x10000).ok_or(err::ERROR_INVALID_PARAMETER)?;
        String::from_utf8_lossy(&bytes).encode_utf16().collect()
    };
    if units.len() > usize::from(u16::MAX) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if let [0x23, digits @ ..] = units.as_slice() {
        if digits.is_empty() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let mut result: u16 = 0;
        for &digit in digits {
            let Some(d) = digit.checked_sub(0x30).filter(|&d| d < 10) else {
                return Err(err::ERROR_INVALID_PARAMETER);
            };
            result = result
                .checked_mul(10)
                .and_then(|n| n.checked_add(d))
                .ok_or(err::ERROR_INVALID_PARAMETER)?;
        }
        return Ok(ResourceKey::Id(result));
    }
    for ch in &mut units {
        *ch = crate::ntdll::upcase_unit(*ch);
    }
    Ok(ResourceKey::Name(units))
}

fn dos_error(status: NTSTATUS) -> u32 {
    ntstatus_to_win32(status as u32)
}

#[derive(Clone, Copy)]
pub(super) enum Level {
    Types,
    Names(usize),
    Languages(usize, usize),
}

#[derive(Clone)]
enum Key {
    Number(u16),
    Text(Arc<[u16]>),
}

impl Key {
    fn matches(&self, id: &ResourceKey) -> bool {
        match (self, id) {
            (Self::Number(a), ResourceKey::Id(b)) => a == b,
            (Self::Text(a), ResourceKey::Name(b)) => a
                .iter()
                .copied()
                .map(crate::ntdll::upcase_unit)
                .eq(b.iter().copied()),
            _ => false,
        }
    }
}

struct Directory {
    // Keep a strong pin on tagged mappings across reads, including callers
    // that consume a complete payload before returning to the guest.
    mapped: Option<ResourceImage>,
    base: usize,
    root: usize,
    size: usize,
    image_size: usize,
}

impl Directory {
    unsafe fn open(module: usize) -> Result<Self, u32> {
        let resource = ResourceImage::open(module as HMODULE);
        if let Ok(mapped) = resource {
            let (base, image_size, root, size) = mapped.bounds();
            return Ok(Self {
                mapped: Some(mapped),
                base,
                root,
                size,
                image_size,
            });
        }

        // Some embedders use Win32 helpers on an in-memory PE before
        // registering a main image. A live loader is authoritative. Do not
        // revive a released image or accept a modified data-file tag.
        let base = module & !3;
        if crate::try_loader().is_some_and(|loader| {
            loader.get_module_handle(None).is_some()
                || loader.module_from_address(base).is_some()
                || loader.module_image_info(base).is_some()
                || (1..=3).any(|tag| loader.datafile_mapping(base | tag).is_some())
        }) {
            return Err(MISSING);
        }

        let host_end = memory::accessible_host_end(base, false).ok_or(MISSING)?;
        if base < 0x10000
            || base.checked_add(64).is_none_or(|end| end > host_end)
            || memory::inaccessible(base, 64, false).is_some()
            || (base as *const u16).read_unaligned() != 0x5a4d
        {
            return Err(MISSING);
        }
        let offset = ((base + 0x3c) as *const u32).read_unaligned() as usize;
        let end = offset + 24 + 136;
        if offset < 64
            || base.checked_add(end).is_none_or(|end| end > host_end)
            || memory::inaccessible(base, end, false).is_some()
        {
            return Err(MISSING);
        }
        let nt = base + offset;
        let opt = nt + 24;
        // A PE fragment can omit the COFF optional-header length. We have
        // already checked that all 136 bytes used below are readable. If the
        // caller supplies a length, it must cover the resource slot.
        let opt_len = ((nt + 20) as *const u16).read_unaligned();
        if (nt as *const u32).read_unaligned() != 0x4550
            || (opt_len != 0 && opt_len < 136)
            || (opt as *const u16).read_unaligned() != 0x20b
            || ((opt + 108) as *const u32).read_unaligned() < 3
        {
            return Err(MISSING);
        }
        let image_size = ((opt + 56) as *const u32).read_unaligned() as usize;
        let rva = ((opt + 128) as *const u32).read_unaligned() as usize;
        let size = ((opt + 132) as *const u32).read_unaligned() as usize;
        let root = base.checked_add(rva).ok_or(MISSING)?;
        // PE fragments containing only a message table sometimes omit
        // SizeOfImage. In that case the directory itself is the upper bound.
        let image_size = if image_size == 0 {
            rva + size
        } else {
            image_size
        };
        if base
            .checked_add(image_size)
            .is_none_or(|end| end > host_end)
            || image_size < end
            || rva == 0
            || size < 16
            || rva + size > image_size
            || memory::inaccessible(root, size, false).is_some()
        {
            return Err(MISSING);
        }
        Ok(Self {
            mapped: None,
            base,
            root,
            size,
            image_size,
        })
    }

    fn address(&self, offset: usize, bytes: usize) -> Result<usize, u32> {
        if offset.checked_add(bytes).is_none_or(|end| end > self.size) {
            return Err(MISSING);
        }
        Ok(self.root + offset)
    }

    unsafe fn entries(&self, offset: usize, languages: bool) -> Result<Vec<(Key, usize)>, u32> {
        let header = self.address(offset, 16)?;
        let named = ((header + 12) as *const u16).read_unaligned() as usize;
        let ids = ((header + 14) as *const u16).read_unaligned() as usize;
        let count = named + ids;
        let start = self.address(offset + 16, count * 8)?;
        let mut keys = Vec::with_capacity(count);
        // Repeated name offsets share storage. Overlapping string extents
        // cannot induce unbounded expansion of a short directory.
        let mut strings = BTreeMap::<usize, Arc<[u16]>>::new();
        let mut budget = self.size;
        for index in 0..count {
            let [key, target] = ((start + index * 8) as *const [u32; 2]).read_unaligned();
            let child = (target & !TAG) as usize;
            let entry = self.address(child, 16)?;
            if (target & TAG != 0) == languages || (key & TAG != 0) != (index < named) {
                return Err(MISSING);
            }
            if languages {
                let [rva, len] = (entry as *const [u32; 2]).read_unaligned();
                if key & TAG != 0 || rva as usize + len as usize > self.image_size {
                    return Err(MISSING);
                }
            }
            let id = if key & TAG == 0 {
                Key::Number(u16::try_from(key).map_err(|_| MISSING)?)
            } else {
                let pos = (key & !TAG) as usize;
                if let Some(text) = strings.get(&pos) {
                    Key::Text(Arc::clone(text))
                } else {
                    let len = (self.address(pos, 2)? as *const u16).read_unaligned() as usize;
                    budget = budget.checked_sub(len * 2).ok_or(MISSING)?;
                    let data = self.address(pos + 2, len * 2)? as *const u16;
                    let text: Arc<[u16]> = read_wide_slice(data, len).into();
                    strings.insert(pos, Arc::clone(&text));
                    Key::Text(text)
                }
            };
            keys.push((id, child));
        }
        Ok(keys)
    }

    unsafe fn descend(&self, dir: usize, id: &ResourceKey, error: u32) -> Result<usize, u32> {
        self.entries(dir, false)?
            .into_iter()
            .find_map(|(key, target)| key.matches(id).then_some(target))
            .ok_or(error)
    }

    unsafe fn language(&self, offset: usize, order: &[u16], first: bool) -> Result<usize, u32> {
        let entries = self.entries(offset, true)?;
        let chosen = order
            .iter()
            .find_map(|wanted| {
                entries.iter().find_map(|(key, child)| {
                    matches!(key, Key::Number(id) if id == wanted).then_some(*child)
                })
            })
            .or_else(|| {
                if first {
                    entries.first().map(|(_, child)| *child)
                } else {
                    None
                }
            })
            .ok_or(ERROR_RESOURCE_LANG_NOT_FOUND)?;
        self.address(chosen, 16)
    }

    unsafe fn find(&self, ty: &ResourceKey, name: &ResourceKey, lang: u16) -> Result<usize, u32> {
        if let Some(mapped) = self.mapped.as_ref() {
            return mapped.find_resource(ty, name, lang).map_err(dos_error);
        }
        let types = self.descend(0, ty, err::ERROR_RESOURCE_TYPE_NOT_FOUND)?;
        let names = self.descend(types, name, err::ERROR_RESOURCE_NAME_NOT_FOUND)?;
        self.language(
            names,
            &resource_language_order(u32::from(lang)),
            lang & 0x03ff == 0,
        )
    }

    unsafe fn payload(&self, entry: usize) -> Result<(usize, usize), u32> {
        if let Some(mapped) = self.mapped.as_ref() {
            return mapped.payload(entry).map_err(dos_error);
        }
        self.address(entry.checked_sub(self.root).ok_or(MISSING)?, 16)?;
        let [rva, len] = (entry as *const [u32; 2]).read_unaligned();
        let (rva, len) = (rva as usize, len as usize);
        if rva == 0 || rva + len.max(1) > self.image_size {
            return Err(MISSING);
        }
        let start = self.base.checked_add(rva).ok_or(MISSING)?;
        if memory::inaccessible(start, len.max(1), false).is_some() {
            return Err(MISSING);
        }
        Ok((start, len))
    }

    unsafe fn snapshot(&self, level: Level, wide: bool) -> Result<Vec<(Key, usize)>, u32> {
        let id = |ptr| parse_key(ptr, wide);
        match level {
            Level::Types => self.entries(0, false),
            Level::Names(ty) => self.entries(
                self.descend(0, &id(ty)?, err::ERROR_RESOURCE_TYPE_NOT_FOUND)?,
                false,
            ),
            Level::Languages(ty, name) => {
                let types = self.descend(0, &id(ty)?, err::ERROR_RESOURCE_TYPE_NOT_FOUND)?;
                let names = self.descend(types, &id(name)?, err::ERROR_RESOURCE_NAME_NOT_FOUND)?;
                self.entries(names, true)
            }
        }
    }
}

pub(super) unsafe fn find(
    module: HMODULE,
    ty: usize,
    name: usize,
    wide: bool,
    lang: u16,
) -> Result<usize, u32> {
    let ty = parse_key(ty, wide)?;
    let name = parse_key(name, wide)?;
    Directory::open(module as usize)?.find(&ty, &name, lang)
}

pub(super) unsafe fn load(module: HMODULE, entry: usize) -> Result<usize, u32> {
    Directory::open(module as usize)?
        .payload(entry)
        .map(|(address, _)| address)
}

pub(super) unsafe fn copy(
    module: HMODULE,
    ty: usize,
    name: usize,
    wide: bool,
    max_bytes: usize,
) -> Option<Vec<u8>> {
    let ty = parse_key(ty, wide).ok()?;
    let name = parse_key(name, wide).ok()?;
    let tree = Directory::open(module as usize).ok()?;
    let entry = tree.find(&ty, &name, 0).ok()?;
    let (data, length) = tree.payload(entry).ok()?;
    if length > max_bytes {
        return None;
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(length).ok()?;
    bytes.resize(length, 0);
    if length > 0 && !crate::crash::safe_read(data as u64, &mut bytes) {
        return None;
    }
    Some(bytes)
}

/// FormatMessage uses strict lookup for an explicit LANGID and visits all
/// names (numeric and string) until one table contains the desired message.
/// The visitor consumes the slice while the data-file mapping is still held.
pub(super) unsafe fn visit<T>(
    module: HMODULE,
    ty: u16,
    lang: u16,
    mut visitor: impl FnMut(*const u8, usize) -> Option<T>,
) -> Result<Option<T>, u32> {
    let Ok(tree) = Directory::open(module as usize) else {
        return Ok(None);
    };
    let Ok(types) = tree.descend(0, &ResourceKey::Id(ty), err::ERROR_RESOURCE_TYPE_NOT_FOUND)
    else {
        return Ok(None);
    };
    let order = if lang == 0 {
        resource_language_order(0)
    } else {
        vec![lang]
    };
    let names = tree.entries(types, false)?;
    let mut matched = false;
    let mut directories = std::collections::BTreeSet::new();
    let mut entries = std::collections::BTreeSet::new();
    // Bound work even if many names refer to the same or overlapping
    // language tables. A valid set of directories fits in the resource tree.
    let mut remaining = tree.size;
    for (_, offset) in &names {
        if !directories.insert(*offset) {
            continue;
        }
        let header = tree.address(*offset, 16)?;
        let [named, ids] = ((header + 12) as *const [u16; 2]).read_unaligned();
        let bytes = 16 + 8 * (named as usize + ids as usize);
        remaining = remaining.checked_sub(bytes).ok_or(MISSING)?;
        let entry = match tree.language(*offset, &order, lang == 0) {
            Ok(value) => value,
            Err(ERROR_RESOURCE_LANG_NOT_FOUND) => continue,
            Err(e) => return Err(e),
        };
        matched = true;
        let (address, len) = tree.payload(entry)?;
        if len > 0 && entries.insert((address, len)) {
            if let Some(result) = visitor(address as *const u8, len) {
                return Ok(Some(result));
            }
        }
    }
    if !matched && lang != 0 && !names.is_empty() {
        return Err(ERROR_RESOURCE_LANG_NOT_FOUND);
    }
    Ok(None)
}

pub(super) unsafe fn enumerate(
    module: HMODULE,
    level: Level,
    wide: bool,
    callback: usize,
    param: isize,
    flags: u32,
) -> BOOL {
    // Wine enumerates the image-local table for LN and default calls.
    // MUI-only probes have no image-local entries. The Ex LANGID belongs to
    // satellite-file selection, not to filtering the language ID list.
    if flags != 0 && flags & RESOURCE_ENUM_LN == 0 {
        return FALSE;
    }
    if callback == 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let module = if module.is_null() {
        crate::try_loader()
            .and_then(|loader| loader.get_module_handle(None))
            .unwrap_or(0)
    } else {
        module as usize
    };
    // Callbacks may recurse, unload the module or modify their temporary
    // LPSTR/LPWSTR. Snapshot the keys first and hold no loader/VM lock.
    let entries = match Directory::open(module).and_then(|tree| tree.snapshot(level, wide)) {
        Ok(entries) => entries,
        Err(e) => {
            set_err(e);
            return FALSE;
        }
    };
    let mut result = FALSE;
    for (key, _) in entries {
        // The previous callback can release an image. Check the code
        // address again before each invocation without retaining a lock.
        if !crate::kernel32::threadpool::valid_callback(callback) {
            set_err(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        let (mut ansi_name, mut wide_name);
        let item = match key {
            Key::Number(value) => u64::from(value),
            Key::Text(text) if wide => {
                wide_name = text.to_vec();
                wide_name.push(0);
                wide_name.as_mut_ptr() as u64
            }
            Key::Text(text) => {
                ansi_name = String::from_utf16_lossy(&text).into_bytes();
                ansi_name.push(0);
                ansi_name.as_mut_ptr() as u64
            }
        };
        let p = param as u64;
        let [a, b, c, d] = match level {
            Level::Types => [item, p, 0, 0],
            Level::Names(ty) => [ty as u64, item, p, 0],
            Level::Languages(ty, name) => [ty as u64, name as u64, item, p],
        };
        result = crate::call_guest8(callback, module as u64, a, b, c, d, 0, 0, 0) as BOOL;
        if result == FALSE {
            break;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: usize = 0x201;

    // Deliberately unaligned directory and string offsets. Both a named
    // and a numeric type point to the same names and two language IDs.
    #[repr(align(4))]
    struct Image([u8; 4096]);

    impl Image {
        fn new() -> Self {
            let mut p = Self([0; 4096]);
            p.word(0, 0x5a4d);
            p.dword(0x3c, 0x80);
            p.dword(0x80, 0x4550);
            p.word(0x80 + 20, 240);
            let opt = 0x80 + 24;
            p.word(opt, 0x20b);
            p.dword(opt + 56, 4096);
            p.dword(opt + 108, 16);
            p.dword(opt + 128, ROOT as u32);
            p.dword(opt + 132, 0x180);
            for (index, text, pos) in [(0, "TÝPE", 0xb0), (0x20, "Ässet", 0xd0)] {
                p.word(ROOT + index + 12, 1);
                p.word(ROOT + index + 14, 1);
                p.dword(ROOT + index + 16, TAG | pos as u32);
                p.dword(ROOT + index + 20, TAG | (index + 32) as u32);
                p.dword(ROOT + index + 24, if index == 0 { 10 } else { 5 });
                p.dword(ROOT + index + 28, TAG | (index + 32) as u32);
                p.word(ROOT + pos, text.encode_utf16().count() as u16);
                for (i, u) in text.encode_utf16().enumerate() {
                    p.word(ROOT + pos + 2 + 2 * i, u);
                }
            }
            p.word(ROOT + 0x40 + 14, 2);
            for (entry, lang, data) in [(0x50, 0x407, 0x60), (0x58, 0x409, 0x70)] {
                p.dword(ROOT + entry, lang);
                p.dword(ROOT + entry + 4, data as u32);
                p.dword(ROOT + data, 0x600);
                p.dword(ROOT + data + 4, 9);
            }
            p
        }

        fn word(&mut self, at: usize, value: u16) {
            self.0[at..at + 2].copy_from_slice(&value.to_le_bytes());
        }

        fn dword(&mut self, at: usize, value: u32) {
            self.0[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }

        fn module(&mut self, tag: usize) -> HMODULE {
            (self.0.as_mut_ptr() as usize | tag) as HMODULE
        }
    }

    #[derive(Default)]
    struct Trace {
        wide: bool,
        stop: bool,
        mutate: bool,
        records: Vec<(usize, usize, usize, String)>,
    }

    unsafe fn record(module: u64, ty: u64, name: u64, key: u64, context: u64) -> u64 {
        let trace = &mut *(context as *mut Trace);
        let id = if key <= 0xffff {
            format!("#{key}")
        } else if trace.wide {
            from_wide(key as LPCWSTR)
        } else {
            from_ansi(key as LPCSTR)
        };
        if trace.mutate && trace.records.is_empty() {
            // A reentrant client may modify the image or its writable
            // temporary name while the enumeration callback is running.
            let base = module as usize & !3;
            ((base + ROOT + 24) as *mut u32).write_unaligned(42);
            (key as *mut u16).write_unaligned(0);
        }
        trace
            .records
            .push((module as usize, ty as usize, name as usize, id));
        if trace.stop {
            set_err(0x5151);
        }
        0xaabb_ccdd_0000_0000 | u64::from(!trace.stop)
    }

    unsafe extern "win64" fn on_type(
        h: u64,
        ty: u64,
        p: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        record(h, 0, 0, ty, p)
    }

    unsafe extern "win64" fn on_name(
        h: u64,
        ty: u64,
        name: u64,
        p: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        record(h, ty, 0, name, p)
    }

    unsafe extern "win64" fn on_lang(
        h: u64,
        ty: u64,
        name: u64,
        lang: u64,
        p: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        record(h, ty, name, lang, p)
    }

    #[test]
    fn all_resource_enumerators_preserve_numeric_text_and_original_identifiers() {
        let _dispatcher = crate::tests::install_test_guest_dispatcher(None);
        let mut image = Image::new();
        let mut ty_storage = [0u16; 16];
        let mut name_storage = [0u16; 16];
        unsafe {
            let ty_w = ty_storage.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            let name_w = name_storage.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            write_wide_z(ty_w, 15, "týpe");
            write_wide_z(name_w, 15, "äsSET");
            let ty_a = b"#10\0".as_ptr();
            let name_a = 5usize as LPCSTR;
            for kind in 0..4 {
                let h = image.module(kind % 3);
                let wide = kind % 2 == 1;
                let mut trace = Trace {
                    wide,
                    ..Trace::default()
                };
                let p = std::ptr::addr_of_mut!(trace) as isize;
                let cb = on_type as *const () as usize;
                let ok = match kind {
                    0 => EnumResourceTypesA(h, cb, p),
                    1 => EnumResourceTypesW(h, cb, p),
                    2 => EnumResourceTypesExA(h, cb, p, 1, 0x409),
                    _ => EnumResourceTypesExW(h, cb, p, 9, 0),
                };
                assert_eq!(ok, TRUE);
                assert_eq!(
                    trace.records,
                    [
                        (h as usize, 0, 0, "TÝPE".into()),
                        (h as usize, 0, 0, "#10".into()),
                    ]
                );
                trace.records.clear();
                let cb = on_name as *const () as usize;
                let ok = match kind {
                    0 => EnumResourceNamesA(h, ty_a, cb, p),
                    1 => EnumResourceNamesW(h, ty_w, cb, p),
                    2 => EnumResourceNamesExA(h, ty_a, cb, p, 3, 0),
                    _ => EnumResourceNamesExW(h, ty_w, cb, p, 1, 0),
                };
                assert_eq!(ok, TRUE);
                let ty = if wide { ty_w as usize } else { ty_a as usize };
                assert_eq!(
                    trace.records,
                    [
                        (h as usize, ty, 0, "Ässet".into()),
                        (h as usize, ty, 0, "#5".into()),
                    ]
                );
                trace.records.clear();
                let cb = on_lang as *const () as usize;
                let ok = match kind {
                    0 => EnumResourceLanguagesA(h, ty_a, name_a, cb, p),
                    1 => EnumResourceLanguagesW(h, ty_w, name_w, cb, p),
                    2 => EnumResourceLanguagesExA(h, ty_a, name_a, cb, p, 1, 0x409),
                    _ => EnumResourceLanguagesExW(h, ty_w, name_w, cb, p, 9, 0),
                };
                assert_eq!(ok, TRUE);
                let name = if wide {
                    name_w as usize
                } else {
                    name_a as usize
                };
                assert_eq!(
                    trace.records,
                    [
                        (h as usize, ty, name, "#1031".into()),
                        (h as usize, ty, name, "#1033".into()),
                    ]
                );
                let entry = (image.0.as_mut_ptr().add(ROOT + 0x60)).cast::<c_void>();
                assert_eq!(SizeofResource(h, entry), 9);
            }
        }
    }

    #[test]
    fn early_stop_keeps_the_callback_error_and_image_changes_do_not_affect_the_snapshot() {
        let _dispatcher = crate::tests::install_test_guest_dispatcher(None);
        let mut image = Image::new();
        let h = image.module(2);
        let cb = on_type as *const () as usize;
        let mut trace = Trace {
            wide: true,
            stop: true,
            ..Trace::default()
        };
        unsafe {
            let p = std::ptr::addr_of_mut!(trace) as isize;
            assert_eq!(EnumResourceTypesW(h, cb, p), FALSE);
            assert_eq!(crate::teb::last_error(), 0x5151);
            assert_eq!(trace.records.len(), 1);
            trace.records.clear();
            trace.stop = false;
            trace.mutate = true;
            assert_eq!(EnumResourceTypesExW(h, cb, p, 1, 0), TRUE);
            assert_eq!(trace.records[1].3, "#10");
            assert_eq!(image.0[ROOT + 24], 42);
            assert_eq!(image.0[ROOT + 0xb2], b'T');
        }
    }

    #[test]
    fn resource_access_preserves_packed_ids_and_checks_payload_extent_and_language() {
        let mut image = Image::new();
        image.0[0x600..0x609].copy_from_slice(b"resource!");
        let mut name = vec![0x55u8];
        for unit in "ÄSSET\0".encode_utf16() {
            name.extend_from_slice(&unit.to_le_bytes());
        }
        let name = unsafe { name.as_ptr().add(1).cast::<u16>() };
        for tag in [0, 1, 2, 3] {
            let module = image.module(tag);
            let ty = b"#10\0".as_ptr();
            let id = b"#5\0".as_ptr();
            let english = unsafe { image.0.as_mut_ptr().add(ROOT + 0x70) }.cast();
            unsafe {
                assert_eq!(FindResourceExA(module, ty, id, 0x409), english);
                assert_eq!(
                    FindResourceExW(module, 10usize as LPCWSTR, name, 0x409),
                    english
                );
                assert_eq!(SizeofResource(module, english), 9);
                assert_eq!(
                    LoadResource(module, english),
                    image.0.as_mut_ptr().add(0x600).cast()
                );
                assert_eq!(
                    resource_bytes(module, 10, 5, false, 9).unwrap(),
                    b"resource!"
                );
                assert_eq!(resource_bytes(module, 10, name as usize, true, 8), None);
                assert_eq!(resource_bytes(module, 10, usize::MAX, false, 9), None);
                assert!(FindResourceExA(module, ty, id, 0x411).is_null());
                assert_eq!(crate::teb::last_error(), ERROR_RESOURCE_LANG_NOT_FOUND);
                assert!(FindResourceA(module, b"#65536\0".as_ptr(), ty).is_null());
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert!(LoadResource(module, image.0.as_mut_ptr().add(64).cast()).is_null());
                assert_eq!(crate::teb::last_error(), MISSING);
            }
        }
        let module = image.module(0);
        let entry = unsafe { image.0.as_mut_ptr().add(ROOT + 0x70).cast() };
        image.dword(ROOT + 0x70, 4096 - 8);
        unsafe {
            assert!(LoadResource(module, entry).is_null());
            assert!(resource_bytes(module, 10, 5, false, usize::MAX).is_none());
            assert_eq!(SizeofResource(module, usize::MAX as *mut c_void), 0);
        }
    }

    #[test]
    fn corrupt_offsets_and_missing_resource_levels_never_reach_callbacks() {
        let _dispatcher = crate::tests::install_test_guest_dispatcher(None);
        let mut image = Image::new();
        let h = image.module(1);
        let mut trace = Trace::default();
        let p = std::ptr::addr_of_mut!(trace) as isize;
        unsafe {
            assert_eq!(EnumResourceTypesA(h, 0, p), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(EnumResourceTypesA(h, usize::MAX, p), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(EnumResourceTypesW(h, image.0.as_ptr() as usize, p), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let cb = on_type as *const () as usize;
            set_err(0x1234);
            assert_eq!(EnumResourceTypesExA(h, cb, p, 2, 0), FALSE);
            assert_eq!(crate::teb::last_error(), 0x1234);
            assert_eq!(EnumResourceTypesA(3usize as HMODULE, cb, p), FALSE);
            assert_eq!(crate::teb::last_error(), MISSING);
            assert_eq!(
                EnumResourceNamesW(h, 3usize as LPCWSTR, on_name as *const () as usize, p),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_RESOURCE_TYPE_NOT_FOUND);
            assert_eq!(
                EnumResourceLanguagesA(
                    h,
                    10usize as LPCSTR,
                    99usize as LPCSTR,
                    on_lang as *const () as usize,
                    p
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_RESOURCE_NAME_NOT_FOUND);
            image.dword(ROOT + 16, TAG | 0x17f);
            assert_eq!(EnumResourceTypesA(h, cb, p), FALSE);
            assert_eq!(crate::teb::last_error(), MISSING);
            image.dword(ROOT + 16, TAG | 0xb0);
            image.dword(ROOT + 20, TAG | 0x2000);
            assert_eq!(EnumResourceTypesA(h, cb, p), FALSE);
            image.dword(0x80 + 24 + 132, u32::MAX);
            assert_eq!(EnumResourceTypesA(h, cb, p), FALSE);
            assert!(trace.records.is_empty());
        }
    }
}
