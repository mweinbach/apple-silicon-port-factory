//! Resource directory enumeration for images mapped at their PE RVAs.
//! Adapted from Wine 12.0-rc2 dlls/kernelbase/loader.c and
//! dlls/kernel32/resource.c. Copyright 1993 Robert J. Amstadt, 2006 Mike
//! McCormack, 1995, 2003, 2019 Alexandre Julliard.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::kernel32::memory;
use std::collections::BTreeMap;
use std::sync::Arc;

const MISSING: u32 = err::ERROR_RESOURCE_DATA_NOT_FOUND;
const TAG: u32 = 0x8000_0000;
const RESOURCE_ENUM_LN: u32 = 1;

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
    fn matches(&self, id: &ResId) -> bool {
        match (self, id) {
            (Self::Number(a), ResId::Int(b)) => a == b,
            (Self::Text(a), ResId::Str(b)) => a
                .iter()
                .copied()
                .map(crate::ntdll::upcase_unit)
                .eq(b.encode_utf16().map(crate::ntdll::upcase_unit)),
            _ => false,
        }
    }
}

struct Directory {
    root: usize,
    size: usize,
    image_size: usize,
}

impl Directory {
    unsafe fn open(module: usize) -> Result<Self, u32> {
        // Both LOAD_LIBRARY_AS_DATAFILE and AS_IMAGE_RESOURCE use section
        // RVAs in this loader. The low two bits are tags on the public handle.
        let base = module & !3;
        if base < 0x10000
            || memory::inaccessible(base, 64, false).is_some()
            || (base as *const u16).read_unaligned() != 0x5a4d
        {
            return Err(MISSING);
        }
        let offset = ((base + 0x3c) as *const u32).read_unaligned() as usize;
        let end = offset + 24 + 136;
        if offset < 64 || memory::inaccessible(base, end, false).is_some() {
            return Err(MISSING);
        }
        let nt = base + offset;
        let opt = nt + 24;
        if (nt as *const u32).read_unaligned() != 0x4550
            || ((nt + 20) as *const u16).read_unaligned() < 136
            || (opt as *const u16).read_unaligned() != 0x20b
            || ((opt + 108) as *const u32).read_unaligned() < 3
        {
            return Err(MISSING);
        }
        let image_size = ((opt + 56) as *const u32).read_unaligned() as usize;
        let rva = ((opt + 128) as *const u32).read_unaligned() as usize;
        let size = ((opt + 132) as *const u32).read_unaligned() as usize;
        let root = base.checked_add(rva).ok_or(MISSING)?;
        if image_size < end
            || rva == 0
            || size < 16
            || rva + size > image_size
            || memory::inaccessible(root, size, false).is_some()
        {
            return Err(MISSING);
        }
        Ok(Self {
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

    unsafe fn descend(&self, dir: usize, id: &ResId, error: u32) -> Result<usize, u32> {
        self.entries(dir, false)?
            .into_iter()
            .find_map(|(key, target)| key.matches(id).then_some(target))
            .ok_or(error)
    }

    unsafe fn snapshot(&self, level: Level, wide: bool) -> Result<Vec<(Key, usize)>, u32> {
        let id = |ptr: usize| -> Result<ResId, u32> {
            let id = if wide {
                res_id_w(ptr as LPCWSTR)
            } else {
                res_id_a(ptr as LPCSTR)
            };
            if matches!(&id, ResId::Str(value) if value.starts_with('#')) {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
            Ok(id)
        };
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
    fn corrupt_offsets_and_missing_resource_levels_never_reach_callbacks() {
        let _dispatcher = crate::tests::install_test_guest_dispatcher(None);
        let mut image = Image::new();
        let h = image.module(1);
        let mut trace = Trace::default();
        let p = std::ptr::addr_of_mut!(trace) as isize;
        unsafe {
            assert_eq!(EnumResourceTypesA(h, 0, p), FALSE);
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
