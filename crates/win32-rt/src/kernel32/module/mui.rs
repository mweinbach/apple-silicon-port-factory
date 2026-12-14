//! FILEMUIINFO and RC Config layout follow Wine 12.0-rc2
//! dlls/kernelbase/locale.c, dlls/kernel32/tests/resource.c and include/winnls.h.
//! Copyright 1995 Martin von Loewis, 1998 David Lee Lambert, 2000 Julio
//! César Gázquez, 2002, 2019 Alexandre Julliard, 2003 Jon Griffiths,
//! 2005 Dmitry Timoshkov, 2006 Mike McCormack. Adapted portions LGPL-2.1-or-later.

use super::*;
use crate::kernel32::memory;
use crate::ntdll::{nul_terminated, ResourceImage, ResourceKey};

pub(super) mod paths;

const QUERY_TYPE: u32 = 1;
const QUERY_CHECKSUM: u32 = 2;
const QUERY_LANGUAGE: u32 = 4;
const QUERY_RESOURCE_TYPES: u32 = 8;
const FILE_ORDINARY: u32 = 1;
const FILE_MAIN: u32 = 2;
const FILE_MUI: u32 = 4;
const VERSION: u32 = 1;
const ERROR_MUI_INVALID_RC_CONFIG: u32 = 15102;
const SIGNATURE: u32 = 0xfecd_fecd;
const INFO_SIZE: usize = 80;
const BUFFER: usize = 72;
const CONFIG_HEADER: usize = 132;
const BAD_FORMAT: u32 = err::ERROR_BAD_EXE_FORMAT;
const INVALID: u32 = err::ERROR_INVALID_PARAMETER;

// FILEMUIINFO, length fields and the path enumerator can be unaligned or
// share a 16 KiB host page with a protected 4 KiB guest page.
unsafe fn copy_in<const N: usize>(from: *const u8) -> Result<[u8; N], u32> {
    let mut raw = [0u8; N];
    if !memory::guest_io_accessible(from as usize, N, false)
        || memory::read_guest_io_bytes(from, &mut raw).is_err()
    {
        return Err(INVALID);
    }
    Ok(raw)
}

unsafe fn copy_out(to: *mut u8, bytes: &[u8]) -> Result<(), u32> {
    if !memory::guest_io_accessible(to as usize, bytes.len(), true)
        || memory::write_guest_io_bytes(to, bytes).is_err()
    {
        return Err(INVALID);
    }
    Ok(())
}

fn word(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn set(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

#[derive(Clone, Copy, Default)]
struct Field {
    start: usize,
    len: usize,
}

struct Config {
    kind: u32,
    checksum: [u8; 16],
    service_checksum: [u8; 16],
    language: Field,
    main_ids: Field,
    main_names: Field,
    satellite_ids: Field,
    satellite_names: Field,
}

impl Config {
    fn ordinary() -> Self {
        Self {
            kind: FILE_ORDINARY,
            checksum: [0; 16],
            service_checksum: [0; 16],
            language: Field::default(),
            main_ids: Field::default(),
            main_names: Field::default(),
            satellite_ids: Field::default(),
            satellite_names: Field::default(),
        }
    }

    fn parse(header: &[u8], resource_len: usize) -> Result<Self, u32> {
        if header.len() >= 4 && word(header, 0) != SIGNATURE {
            return Err(ERROR_MUI_INVALID_RC_CONFIG);
        }
        if header.len() < CONFIG_HEADER {
            return Err(BAD_FORMAT);
        }
        let extent = resource_len.min(word(header, 4) as usize);
        if extent < CONFIG_HEADER {
            return Err(BAD_FORMAT);
        }
        let section = |offset| {
            let start = word(header, offset) as usize;
            let len = word(header, offset + 4) as usize;
            if start >= extent || len > extent - start {
                return Err(BAD_FORMAT);
            }
            Ok(if start == 0 {
                Field::default()
            } else {
                Field { start, len }
            })
        };
        // The offsets are relative to the start of RC Config. Even fields
        // omitted by the query must be inside the declared resource length.
        let local_names = section(84)?;
        let local_ids = section(92)?;
        let mui_names = section(100)?;
        let mui_ids = section(108)?;
        let language = section(116)?;
        let fallback = section(124)?;
        let kind = word(header, 16);
        let mut result = Self::ordinary();
        if kind & (FILE_MAIN >> 1) != 0 {
            result.kind = FILE_MAIN;
            result.main_names = local_names;
            result.main_ids = local_ids;
            result.satellite_names = mui_names;
            result.satellite_ids = mui_ids;
            result.language = fallback;
        } else if kind & (FILE_MUI >> 1) != 0 {
            // In a satellite, its own type list is the localized list.
            result.kind = FILE_MUI;
            result.satellite_names = local_names;
            result.satellite_ids = local_ids;
            result.language = language;
        } else {
            return Ok(result);
        }
        result.checksum.copy_from_slice(&header[44..60]);
        result.service_checksum.copy_from_slice(&header[28..44]);
        Ok(result)
    }

    /// FILEMUIINFO uses byte offsets even when a list of DWORDs follows
    /// a UTF-16 MULTI_SZ of odd word count. Do not round up to alignment.
    unsafe fn write(
        &self,
        base: usize,
        flags: u32,
        info: *mut u8,
        capacity: u32,
        size: *mut u32,
    ) -> Result<(), u32> {
        let flags = if flags == 0 {
            QUERY_TYPE | QUERY_CHECKSUM
        } else {
            flags
        };
        let sections = [
            (QUERY_LANGUAGE, 44, self.language),
            (QUERY_RESOURCE_TYPES, 52, self.main_ids),
            (QUERY_RESOURCE_TYPES, 56, self.main_names),
            (QUERY_RESOURCE_TYPES, 64, self.satellite_ids),
            (QUERY_RESOURCE_TYPES, 68, self.satellite_names),
        ];
        let extent = sections
            .iter()
            .filter(|(mask, _, _)| flags & mask != 0)
            .try_fold(BUFFER, |off, (_, _, section)| off.checked_add(section.len))
            .ok_or(BAD_FORMAT)?
            .max(INFO_SIZE);
        let required = u32::try_from(extent).map_err(|_| BAD_FORMAT)?;
        if info.is_null() || capacity < required {
            copy_out(size.cast(), &required.to_le_bytes())?;
            if info.is_null() && self.kind == FILE_ORDINARY {
                return Ok(());
            }
            return Err(err::ERROR_INSUFFICIENT_BUFFER);
        }
        if !memory::guest_io_accessible(info as usize, extent, true) {
            return Err(INVALID);
        }
        // Build privately before publication so that a corrupt payload,
        // short buffer or aliased source cannot leave a partial result.
        let mut out = Vec::new();
        out.try_reserve_exact(extent)
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        out.resize(extent, 0u8);
        set(&mut out, 0, capacity);
        set(&mut out, 4, VERSION);
        if flags & QUERY_TYPE != 0 {
            set(&mut out, 8, self.kind);
        }
        if flags & QUERY_CHECKSUM != 0 {
            out[12..28].copy_from_slice(&self.checksum);
            out[28..44].copy_from_slice(&self.service_checksum);
        }
        let mut off = BUFFER;
        for (mask, field, section) in sections {
            if flags & mask == 0 || section.start == 0 || section.len == 0 {
                continue;
            }
            set(&mut out, field, off as u32);
            if field == 52 || field == 64 {
                set(&mut out, field - 4, (section.len / 4) as u32);
            }
            let address = base.checked_add(section.start).ok_or(BAD_FORMAT)?;
            if !crate::crash::safe_read(address as u64, &mut out[off..off + section.len]) {
                return Err(BAD_FORMAT);
            }
            off += section.len;
        }
        copy_out(info, &out)
    }
}

unsafe fn rc_config(image: &ResourceImage) -> Result<(usize, Config), u32> {
    let ty = ResourceKey::Name("MUI".encode_utf16().collect());
    let entry = match image.find_resource(&ty, &ResourceKey::Id(1), 0) {
        Ok(entry) => entry,
        Err(status) => match crate::ntdll::ntstatus_to_win32(status as u32) {
            err::ERROR_RESOURCE_TYPE_NOT_FOUND | err::ERROR_RESOURCE_NAME_NOT_FOUND | 1815 => {
                return Ok((0, Config::ordinary()))
            }
            _ => return Err(BAD_FORMAT),
        },
    };
    let (base, len) = image.payload(entry).map_err(|_| BAD_FORMAT)?;
    let mut header = [0; CONFIG_HEADER];
    let header = &mut header[..len.min(CONFIG_HEADER)];
    if !crate::crash::safe_read(base as u64, header) {
        return Err(BAD_FORMAT);
    }
    Ok((base, Config::parse(header, len)?))
}

unsafe fn query_image(
    module: HMODULE,
    flags: u32,
    info: *mut u8,
    capacity: u32,
    size: *mut u32,
) -> Result<(), u32> {
    let Some(image) = ResourceImage::open_optional(module).map_err(|_| BAD_FORMAT)? else {
        return Config::ordinary().write(0, flags, info, capacity, size);
    };
    let (base, config) = rc_config(&image)?;
    config.write(base, flags, info, capacity, size)
}

pub(crate) use paths::alternate_path;

pub(crate) unsafe fn matching_satellite(
    source: &ResourceImage,
    satellite: &ResourceImage,
    language: &str,
) -> bool {
    let (Ok((_, main)), Ok((base, alt))) = (rc_config(source), rc_config(satellite)) else {
        return false;
    };
    if main.kind != FILE_MAIN || alt.kind != FILE_MUI || main.checksum != alt.checksum {
        return false;
    }
    let field = alt.language;
    if field.start == 0 || !(2..=170).contains(&field.len) || field.len % 2 != 0 {
        return false;
    }
    let mut raw = [0u8; 170];
    if !crate::crash::safe_read((base + field.start) as u64, &mut raw[..field.len]) {
        return false;
    }
    let units: Vec<_> = raw[..field.len].chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]])).collect();
    units.strip_suffix(&[0]).is_some_and(|name| {
        String::from_utf16(name).is_ok_and(|s| s.eq_ignore_ascii_case(language))
    })
}

unsafe fn query(flags: u32, path: LPCWSTR, info: *mut u8, size: *mut u32) -> Result<(), u32> {
    if size.is_null() || !memory::guest_io_accessible(size as usize, 4, true) {
        return Err(INVALID);
    }
    let capacity = u32::from_le_bytes(copy_in(size.cast())?);
    if path.is_null()
        || (info.is_null() && capacity != 0)
        || (!info.is_null()
            && (capacity < INFO_SIZE as u32
                || !copy_in::<8>(info)
                    .is_ok_and(|bytes| word(&bytes, 0) == capacity && word(&bytes, 4) == VERSION)))
    {
        copy_out(size.cast(), &0u32.to_le_bytes())?;
        return Err(INVALID);
    }
    let raw = nul_terminated::<2>(path as usize, 2 * 0x8000).ok_or(INVALID)?;
    let path = String::from_utf16_lossy(
        &raw.chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect::<Vec<_>>(),
    );
    let loader = crate::try_loader().ok_or(err::ERROR_FILE_NOT_FOUND)?;
    let options = LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE;
    let module = loader.load_library(&path, options).map_err(|e| {
        if e == err::ERROR_MOD_NOT_FOUND {
            err::ERROR_FILE_NOT_FOUND
        } else {
            e
        }
    })?;
    let result = query_image(module as HMODULE, flags, info, capacity, size);
    loader.free_library(module);
    result
}

pub(super) unsafe fn info(flags: u32, path: LPCWSTR, info: *mut u8, size: *mut u32) -> BOOL {
    match query(flags, path, info, size) {
        Ok(()) => TRUE,
        Err(e) => {
            set_err(e);
            FALSE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizing_and_records_use_only_the_permitted_guest_subpage() {
        use memory::{
            VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
            PAGE_NOACCESS, PAGE_READWRITE,
        };
        use std::ptr::null_mut;
        unsafe {
            let base = VirtualAlloc(null_mut(), 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE)
                .cast::<u8>();
            assert!(!base.is_null());
            std::ptr::write_bytes(base, 0xab, 0x4000);
            let lang_len = base.add(1).cast::<u32>();
            let path_len = base.add(9).cast::<u32>();
            let cursor = base.add(17).cast::<u64>();
            let source = base.add(29).cast::<u16>();
            let record = base.add(97);
            let size = base.add(181).cast::<u32>();
            lang_len.write_unaligned(0);
            path_len.write_unaligned(0);
            cursor.write_unaligned(5);
            source.write_unaligned(b'x' as u16);
            source.add(1).write_unaligned(0);
            let guard = base.add(4096);
            let mut old = 0;
            assert_eq!(
                VirtualProtect(guard.cast(), 4096, PAGE_NOACCESS, &mut old),
                TRUE
            );
            assert_eq!(
                GetFileMUIPath(
                    0,
                    source,
                    null_mut(),
                    lang_len,
                    null_mut(),
                    path_len,
                    cursor
                ),
                TRUE
            );
            let ordinary = Config::ordinary();
            assert_eq!(ordinary.write(0, 0, null_mut(), 0, size), Ok(()));
            assert_eq!(ordinary.write(0, 0, record, INFO_SIZE as u32, size), Ok(()));
            assert_eq!(
                ordinary.write(0, 0, guard.sub(8), INFO_SIZE as u32, size),
                Err(INVALID)
            );
            assert_eq!(
                VirtualProtect(guard.cast(), 4096, PAGE_READWRITE, &mut old),
                TRUE
            );
            assert_eq!(old, PAGE_NOACCESS);
            assert_eq!(lang_len.read_unaligned(), 85);
            assert_eq!(path_len.read_unaligned(), 260);
            assert_eq!(cursor.read_unaligned(), 5);
            assert_eq!(size.read_unaligned(), INFO_SIZE as u32);
            assert_eq!(record.add(8).cast::<u32>().read_unaligned(), FILE_ORDINARY);
            for offset in [0, 5, 8, 13, 16, 25, 96, 177, 180, 185, 4088, 4095, 4096] {
                assert_eq!(base.add(offset).read(), 0xab);
            }
            assert_eq!(VirtualFree(base.cast(), 0, MEM_RELEASE), TRUE);
        }
    }

    fn fixture(kind: u32) -> Vec<u8> {
        let mut data = vec![0u8; CONFIG_HEADER];
        set(&mut data, 0, SIGNATURE);
        set(&mut data, 16, kind);
        data[28] = b's';
        data[44] = b'c';
        for (offset, bytes) in [
            (84, vec![b'M', 0, b'U', 0, b'I', 0, 0, 0, 0, 0]),
            (
                92,
                if kind == 1 { 1u32 } else { 6u32 }.to_le_bytes().to_vec(),
            ),
            (100, vec![b'M', 0, b'U', 0, b'I', 0, 0, 0, 0, 0]),
            (108, 6u32.to_le_bytes().to_vec()),
            (
                116,
                "de-DE\0"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect(),
            ),
            (
                124,
                "en-US\0"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes)
                    .collect(),
            ),
        ] {
            let start = data.len();
            set(&mut data, offset, start as u32);
            set(&mut data, offset + 4, bytes.len() as u32);
            data.extend_from_slice(&bytes);
        }
        let len = data.len();
        set(&mut data, 4, len as u32);
        data
    }

    #[test]
    fn main_and_satellite_offsets_checksums_and_odd_output() {
        for kind in [1, 2] {
            let data = fixture(kind);
            let config = Config::parse(&data, data.len()).unwrap();
            let base = data.as_ptr() as usize;
            let mut size = 0;
            let mut bytes = [0xceu8; 130];
            unsafe {
                assert_eq!(
                    config.write(base, 15, std::ptr::null_mut(), 0, &mut size),
                    Err(err::ERROR_INSUFFICIENT_BUFFER)
                );
                assert_eq!(size, if kind == 1 { 112 } else { 98 });
                let n = size as usize;
                let out = bytes.as_mut_ptr().add(1);
                let mut capacity = size - 1;
                assert_eq!(
                    config.write(base, 15, out, capacity, &mut capacity),
                    Err(err::ERROR_INSUFFICIENT_BUFFER)
                );
                assert_eq!(capacity, size);
                assert_eq!(bytes, [0xce; 130]);
                config.write(base, 15, out, 128, &mut capacity).unwrap();
                assert_eq!((bytes[0], bytes[n + 1]), (0xce, 0xce));
                let record = &bytes[1..=n];
                assert_eq!(
                    (word(record, 0), word(record, 4), word(record, 8)),
                    (128, VERSION, kind * 2)
                );
                assert_eq!((record[12], record[28]), (b'c', b's'));
                assert_eq!(word(record, 44), 72);
                assert_eq!(record[72], if kind == 1 { b'e' } else { b'd' });
                assert_eq!(word(record, 48), u32::from(kind == 1));
                if kind == 1 {
                    assert_eq!(
                        (word(record, 52), word(record, 56), word(record, 84)),
                        (84, 88, 1)
                    );
                }
                let ids = if kind == 1 { 98 } else { 84 };
                assert_eq!(
                    (word(record, 60), word(record, 64), word(record, 68)),
                    (1, ids, ids + 4)
                );
                assert_eq!(word(record, ids as usize), 6);
                assert_eq!(&record[ids as usize + 4..], b"M\0U\0I\0\0\0\0\0");
            }
        }
    }

    #[test]
    fn ordinary_size_query_invalid_headers_and_malformed_config_are_distinct() {
        let mut data = fixture(1);
        let mut packed = [0xffu8; 6];
        unsafe {
            let size = packed.as_mut_ptr().add(1).cast::<u32>();
            Config::ordinary()
                .write(0, 0, std::ptr::null_mut(), 0, size)
                .unwrap();
            assert_eq!(size.read_unaligned(), INFO_SIZE as u32);
            let mut info = [0u8; INFO_SIZE];
            set(&mut info, 0, INFO_SIZE as u32);
            let path = [b'a' as u16, 0];
            assert_eq!(
                GetFileMUIInfo(0, path.as_ptr(), info.as_mut_ptr(), size),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), INVALID);
            assert_eq!(size.read_unaligned(), 0);
            assert_eq!((packed[0], packed[5]), (0xff, 0xff));
        }
        assert!(matches!(Config::parse(&data[..4], 4), Err(BAD_FORMAT)));
        set(&mut data, 92, u32::MAX);
        assert!(matches!(Config::parse(&data, data.len()), Err(BAD_FORMAT)));
        set(&mut data, 0, 0);
        assert!(matches!(
            Config::parse(&data, data.len()),
            Err(ERROR_MUI_INVALID_RC_CONFIG)
        ));
    }
}
