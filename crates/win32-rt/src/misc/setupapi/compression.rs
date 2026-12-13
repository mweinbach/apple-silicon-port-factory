//! File compression metadata and expansion. Adapted from Wine 12.0-rc2
//! dlls/setupapi/misc.c and tests/misc.c (Copyright 2005 Eric Kohl,
//! 2007 James Hawkins and Hans Leidekker). Compressed-name search follows Microsoft Learn's
//! SetupGetFileCompressionInfoW, with the extension rules used by LZOpenFile.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::cfgmgr::{copy_units, Unit};
use super::set_err;
use super::strings::MyMalloc;
use crate::kernel32::file::{CreateFileW, GetFileSizeEx, ReadFile};
use crate::kernel32::threads::CloseHandle;
use crate::misc::cabinet::{read_cabinet_directory, CabinetEntry, FDICABINETINFO};
use crate::strings::to_wide_z;
use crate::teb::last_error;
use crate::types::err::*;
use crate::types::*;
use std::ptr::null_mut;

mod expand;
pub(super) use expand::stage_copy;
pub use expand::{SetupDecompressOrCopyFileA, SetupDecompressOrCopyFileW};

mod iterate;
pub use iterate::{SetupIterateCabinetA, SetupIterateCabinetW};

const FILE_COMPRESSION_NONE: u32 = 0;
const FILE_COMPRESSION_WINLZA: u32 = 1;
const FILE_COMPRESSION_MSZIP: u32 = 2;
const ERROR_FILE_TOO_LARGE: u32 = 223;

struct Source {
    handle: HANDLE,
    path: String,
}

impl Drop for Source {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

fn io_error() -> u32 {
    match last_error() {
        ERROR_SUCCESS => ERROR_GEN_FAILURE,
        e => e,
    }
}

pub(super) fn locate<T>(
    source: &str,
    compressed: bool,
    check: impl Fn(String) -> Result<T, u32>,
) -> Result<T, u32> {
    if source.is_empty() {
        return Err(ERROR_FILE_NOT_FOUND);
    }
    let mut path = crate::path::absolute(source);
    match check(path.clone()) {
        Err(ERROR_FILE_NOT_FOUND) if compressed => (),
        other => return other,
    }
    let filename = path.rsplit(['\\', ':']).next().unwrap_or_default();
    if filename.is_empty() {
        return Err(ERROR_FILE_NOT_FOUND);
    }
    match filename.rsplit_once('.') {
        None => path.push('.'),
        Some((_, ext)) if ext.chars().count() >= 3 => {
            path.pop();
        }
        _ => (),
    }
    match check(format!("{path}_")) {
        Err(ERROR_FILE_NOT_FOUND) => check(format!("{path}$")),
        other => other,
    }
}

impl Source {
    fn open(path: String) -> Result<Self, u32> {
        // GENERIC_READ, FILE_SHARE_READ, OPEN_EXISTING. Keep one handle for
        // all metadata, including the CAB directory and its block lengths.
        let handle = unsafe {
            CreateFileW(
                to_wide_z(&path).as_ptr(),
                0x8000_0000,
                1,
                null_mut(),
                3,
                0,
                NULL,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io_error());
        }
        Ok(Self { handle, path })
    }

    fn size(&self) -> Result<u32, u32> {
        let mut size = 0;
        if unsafe { GetFileSizeEx(self.handle, &mut size) } == FALSE {
            return Err(io_error());
        }
        u32::try_from(size).map_err(|_| ERROR_FILE_TOO_LARGE)
    }

    fn directory(&self, size: u32, api: &str) -> Result<(FDICABINETINFO, Vec<CabinetEntry>), u32> {
        let status = unsafe { read_cabinet_directory(self.handle, size) };
        if matches!(status, Err(ERROR_NOT_SUPPORTED)) {
            log::warn!("{api} cannot follow multi-volume cabinet references");
        }
        status
    }

    fn header(&self) -> Result<(u32, [u8; 14], u32), u32> {
        let size = self.size()?;
        let mut header = [0u8; 14];
        let bytes = size.min(header.len() as u32);
        let mut read = 0;
        if bytes != 0
            && unsafe {
                ReadFile(
                    self.handle,
                    header.as_mut_ptr().cast(),
                    bytes,
                    &mut read,
                    null_mut(),
                )
            } == FALSE
        {
            return Err(io_error());
        }
        if bytes != read {
            return Err(ERROR_HANDLE_EOF);
        }
        // Compression type is independent of whether a target size was
        // requested. A header-only query need not parse the entire directory.
        let algorithm = if &header[..8] == b"SZDD\x88\xf0\x27\x33" {
            FILE_COMPRESSION_WINLZA
        } else if bytes >= 8 && matches!(&header[..4], b"MSCF" | b"KWAJ") {
            // Wine also reports MSCF archives with LZX members as MSZIP.
            FILE_COMPRESSION_MSZIP
        } else {
            FILE_COMPRESSION_NONE
        };
        Ok((size, header, algorithm))
    }

    fn information(&self, need_target: bool) -> Result<(u32, Option<u32>, u32), u32> {
        let (size, header, algorithm) = self.header()?;
        if !need_target {
            return Ok((size, None, algorithm));
        }
        let expanded = match algorithm {
            FILE_COMPRESSION_WINLZA => {
                if size < 14 {
                    return Err(ERROR_INVALID_DATA);
                }
                // The LZ reader accepts mode A only. Do not interpret length
                // fields for unknown algorithms as an uncompressed byte count.
                if header[8] != b'A' {
                    log::warn!(
                        "SetupGetFileCompressionInfo cannot read SZDD mode {:#04x}",
                        header[8]
                    );
                    return Err(ERROR_NOT_SUPPORTED);
                }
                u32::from_le_bytes(header[10..14].try_into().unwrap())
            }
            FILE_COMPRESSION_MSZIP if &header[..4] == b"KWAJ" => {
                // KWAJ is not an MSCF directory even though the type reported
                // to the caller is the same. Never ask FDI to parse it.
                log::warn!("SetupGetFileCompressionInfo cannot determine the KWAJ target size");
                return Err(ERROR_NOT_SUPPORTED);
            }
            FILE_COMPRESSION_MSZIP => {
                let (_, entries) = self.directory(size, "SetupGetFileCompressionInfo")?;
                // Wine's FILEINCABINET callback updates the size for each member.
                entries.last().ok_or(ERROR_INVALID_DATA)?.size
            }
            _ => size,
        };
        Ok((size, Some(expanded), algorithm))
    }
}

enum Name<T> {
    Owned(*mut *mut T),
    Caller {
        output: *mut T,
        capacity: u32,
        required: *mut u32,
    },
}

unsafe fn info<T: Unit>(
    source: *const T,
    name: Name<T>,
    source_size: *mut u32,
    target_size: *mut u32,
    kind: *mut u32,
) -> Result<(), u32> {
    match name {
        Name::Owned(ptr)
            if ptr.is_null()
                || source_size.is_null()
                || target_size.is_null()
                || kind.is_null() =>
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        Name::Caller {
            output, capacity, ..
        } if output.is_null() && capacity != 0 => {
            return Err(ERROR_INVALID_PARAMETER);
        }
        _ => (),
    }
    let input = T::input(source).ok_or(ERROR_INVALID_PARAMETER)?;
    let file = locate(&input, true, Source::open)?;
    let mut path = T::encode(&file.path);
    path.push(T::default());
    if let Name::Caller {
        output,
        capacity,
        required,
    } = name
    {
        let len = u32::try_from(path.len()).map_err(|_| ERROR_INVALID_NAME)?;
        if !required.is_null() {
            required.write_unaligned(len);
        }
        // Wine's Windows tests expect FALSE and a count for a null buffer.
        if output.is_null() || capacity < len {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
    }
    let (compressed, expanded, algorithm) = file.information(!target_size.is_null())?;
    match name {
        Name::Owned(ptr) => {
            let bytes = u32::try_from(std::mem::size_of_val(&path[..]))
                .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
            let allocation = MyMalloc(bytes).cast::<T>();
            if allocation.is_null() {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            copy_units(allocation, &path);
            ptr.write_unaligned(allocation);
        }
        Name::Caller { output, .. } => copy_units(output, &path),
    }
    if !source_size.is_null() {
        source_size.write_unaligned(compressed);
    }
    if let Some(length) = expanded {
        target_size.write_unaligned(length);
    }
    if !kind.is_null() {
        kind.write_unaligned(algorithm);
    }
    Ok(())
}

unsafe fn extended<T: Unit>(
    source: *const T,
    output: *mut T,
    capacity: u32,
    required: *mut u32,
    source_size: *mut u32,
    target_size: *mut u32,
    kind: *mut u32,
) -> BOOL {
    let name = Name::Caller {
        output,
        capacity,
        required,
    };
    match info(source, name, source_size, target_size, kind) {
        Ok(()) => TRUE,
        Err(code) => {
            set_err(code);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn SetupGetFileCompressionInfoA(
    source: LPCSTR,
    name: *mut LPSTR,
    source_size: *mut u32,
    target_size: *mut u32,
    kind: *mut u32,
) -> u32 {
    info(source, Name::Owned(name), source_size, target_size, kind)
        .err()
        .unwrap_or(0)
}

pub unsafe extern "win64" fn SetupGetFileCompressionInfoW(
    source: LPCWSTR,
    name: *mut LPWSTR,
    source_size: *mut u32,
    target_size: *mut u32,
    kind: *mut u32,
) -> u32 {
    info(source, Name::Owned(name), source_size, target_size, kind)
        .err()
        .unwrap_or(0)
}

pub unsafe extern "win64" fn SetupGetFileCompressionInfoExA(
    source: LPCSTR,
    name: LPSTR,
    capacity: u32,
    required: *mut u32,
    source_size: *mut u32,
    target_size: *mut u32,
    kind: *mut u32,
) -> BOOL {
    extended(
        source,
        name,
        capacity,
        required,
        source_size,
        target_size,
        kind,
    )
}

pub unsafe extern "win64" fn SetupGetFileCompressionInfoExW(
    source: LPCWSTR,
    name: LPWSTR,
    capacity: u32,
    required: *mut u32,
    source_size: *mut u32,
    target_size: *mut u32,
    kind: *mut u32,
) -> BOOL {
    extended(
        source,
        name,
        capacity,
        required,
        source_size,
        target_size,
        kind,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::cabinet::tests::test_cabinet;
    use crate::misc::setupapi::{file_sections::tests::TestMount, MyFree};
    use crate::strings::{from_ansi, from_wide};
    use std::ptr::null;

    #[test]
    fn compression_info_lengths_and_heap_ownership_cross_ansi_and_wide() {
        let mut mount = TestMount::new();
        let path = mount.write("é.zip", b"PK\x03\x04");
        let input = to_wide_z(&path);
        let ansi = format!("{path}\0");
        unsafe {
            let mut raw = [0xcdu8; 22];
            let name = raw.as_mut_ptr().add(1).cast::<LPSTR>();
            let compressed = raw.as_mut_ptr().add(9).cast::<u32>();
            let expanded = raw.as_mut_ptr().add(13).cast::<u32>();
            let kind = raw.as_mut_ptr().add(17).cast::<u32>();
            assert_eq!(
                SetupGetFileCompressionInfoA(null(), name, compressed, expanded, kind),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                SetupGetFileCompressionInfoA(ansi.as_ptr(), name, compressed, expanded, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(raw, [0xcd; 22]);
            assert_eq!(
                SetupGetFileCompressionInfoA(ansi.as_ptr(), name, compressed, expanded, kind),
                ERROR_SUCCESS
            );
            let allocation = name.read_unaligned();
            assert_eq!(from_ansi(allocation), path);
            assert_eq!(
                (
                    compressed.read_unaligned(),
                    expanded.read_unaligned(),
                    kind.read_unaligned()
                ),
                (4, 4, FILE_COMPRESSION_NONE)
            );
            assert_eq!((raw[0], raw[21]), (0xcd, 0xcd));
            MyFree(allocation.cast());

            let mut required = 0;
            assert_eq!(
                SetupGetFileCompressionInfoExA(
                    ansi.as_ptr(),
                    null_mut(),
                    0,
                    &mut required,
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(required as usize, ansi.len());
            let mut output = vec![0xbau8; input.len() * 2 + 2];
            let wide = output.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(
                SetupGetFileCompressionInfoExW(
                    input.as_ptr(),
                    wide,
                    input.len() as u32 - 1,
                    &mut required,
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                FALSE
            );
            assert_eq!(required as usize, input.len());
            assert!(output.iter().all(|&b| b == 0xba));
            assert_eq!(
                SetupGetFileCompressionInfoExW(
                    input.as_ptr(),
                    wide,
                    required,
                    &mut required,
                    null_mut(),
                    null_mut(),
                    null_mut()
                ),
                TRUE
            );
            assert_eq!(from_wide(wide), path);
            assert_eq!((output[0], output[output.len() - 1]), (0xba, 0xba));
        }
    }

    #[test]
    fn compressed_alternates_use_real_headers_and_prefer_the_exact_name() {
        let mut mount = TestMount::new();
        // SZDD mode A, the replaced character, uncompressed length and three literals.
        let lz = b"SZDD\x88\xf0\x27\x33Ae\x03\0\0\0\x07abc";
        let input = to_wide_z(&format!(r"{}\file.exe", mount.root));
        let query = || unsafe {
            let mut name = null_mut();
            let (mut source, mut target, mut kind) = (0, 0, 0);
            let status = SetupGetFileCompressionInfoW(
                input.as_ptr(),
                &mut name,
                &mut source,
                &mut target,
                &mut kind,
            );
            if status != ERROR_SUCCESS {
                assert!(name.is_null());
                return Err(status);
            }
            let found = from_wide(name);
            MyFree(name.cast());
            Ok((found, source, target, kind))
        };
        assert_eq!(query(), Err(ERROR_FILE_NOT_FOUND));
        let last = mount.write("file.ex$", b"");
        assert_eq!(query(), Ok((last, 0, 0, FILE_COMPRESSION_NONE)));
        let compressed = mount.write("file.ex_", lz);
        assert_eq!(
            query(),
            Ok((compressed, lz.len() as u32, 3, FILE_COMPRESSION_WINLZA))
        );
        let exact = mount.write("file.exe", b"raw");
        assert_eq!(query(), Ok((exact, 3, 3, FILE_COMPRESSION_NONE)));
    }

    #[test]
    fn unsupported_unpacking_does_not_publish_an_invented_target_size() {
        let mut mount = TestMount::new();
        for (name, data, compression, code) in [
            (
                "kwaj",
                &b"KWAJ\x88\xf0\x27\xd1"[..],
                FILE_COMPRESSION_MSZIP,
                ERROR_NOT_SUPPORTED,
            ),
            (
                "short",
                &b"SZDD\x88\xf0\x27\x33"[..],
                FILE_COMPRESSION_WINLZA,
                ERROR_INVALID_DATA,
            ),
            (
                "unknown",
                &b"SZDD\x88\xf0\x27\x33Ze\x03\0\0\0"[..],
                FILE_COMPRESSION_WINLZA,
                ERROR_NOT_SUPPORTED,
            ),
        ] {
            let path = mount.write(name, data);
            let input = to_wide_z(&path);
            let (mut source, mut target, mut kind) = (91, 92, 93);
            let mut output = [0xabab_u16; 260];
            unsafe {
                let mut owned = null_mut();
                assert_eq!(
                    SetupGetFileCompressionInfoW(
                        input.as_ptr(),
                        &mut owned,
                        &mut source,
                        &mut target,
                        &mut kind
                    ),
                    code
                );
                assert!(owned.is_null());
                assert_eq!((source, target, kind), (91, 92, 93));
                // Type and stored-size queries inspect the magic independently.
                assert_eq!(
                    SetupGetFileCompressionInfoExW(
                        input.as_ptr(),
                        output.as_mut_ptr(),
                        260,
                        null_mut(),
                        &mut source,
                        null_mut(),
                        &mut kind
                    ),
                    TRUE
                );
                assert_eq!((source, kind), (data.len() as u32, compression));
                assert_eq!(from_wide(output.as_ptr()), path);
            }
        }
    }

    pub(super) fn split_cabinet() -> Vec<u8> {
        let mut first = test_cabinet(&[b"part"]);
        let next = b"second.cab\0volume 2\0";
        first[30..32].copy_from_slice(&2u16.to_le_bytes()); // CFHEAD_NEXT_CABINET
                                                            // Extend cbCabinet and adjust the absolute file and folder offsets.
        for index in [8, 16, 36] {
            let field = &mut first[index..index + 4];
            let value = u32::from_le_bytes(field.try_into().unwrap()) + next.len() as u32;
            field.copy_from_slice(&value.to_le_bytes());
        }
        first.splice(36..36, next.iter().copied());
        first
    }

    #[test]
    fn cabinet_directory_preserves_member_order_and_checks_block_extent() {
        let mut mount = TestMount::new();
        let mut cab = test_cabinet(&[b"one", b"two"]);
        let second = 44 + 16 + b"one\0".len();
        cab[second..second + 4].copy_from_slice(&2u32.to_le_bytes());
        let query = |path: String| unsafe {
            let mut name = [0u8; 260];
            let (mut source, mut target, mut kind) = (71, 72, 73);
            let input = format!("{path}\0");
            if SetupGetFileCompressionInfoExA(
                input.as_ptr(),
                name.as_mut_ptr(),
                260,
                null_mut(),
                &mut source,
                &mut target,
                &mut kind,
            ) == FALSE
            {
                assert_eq!((source, target, kind), (71, 72, 73));
                return Err(last_error());
            }
            assert_eq!(from_ansi(name.as_ptr()), path);
            Ok((source, target, kind))
        };
        assert_eq!(
            query(mount.write("good.cab", &cab)),
            Ok((cab.len() as u32, 2, FILE_COMPRESSION_MSZIP))
        );
        assert_eq!(
            query(mount.write("first.cab", &split_cabinet())),
            Err(ERROR_NOT_SUPPORTED)
        );
        let block = u32::from_le_bytes(cab[36..40].try_into().unwrap()) as usize;
        cab[block + 4..block + 6].copy_from_slice(&12u16.to_le_bytes());
        assert_eq!(query(mount.write("bad.cab", &cab)), Err(ERROR_INVALID_DATA));
        assert_eq!(
            query(mount.write("short.lz", b"SZDD\x88\xf0\x27\x33")),
            Err(ERROR_INVALID_DATA)
        );
    }

    #[test]
    fn compression_entry_points_are_registered() {
        for (name, pointer) in [
            (
                "SetupGetFileCompressionInfoA",
                SetupGetFileCompressionInfoA as *const (),
            ),
            (
                "SetupGetFileCompressionInfoW",
                SetupGetFileCompressionInfoW as *const (),
            ),
            (
                "SetupGetFileCompressionInfoExA",
                SetupGetFileCompressionInfoExA as *const (),
            ),
            (
                "SetupGetFileCompressionInfoExW",
                SetupGetFileCompressionInfoExW as *const (),
            ),
            ("SetupIterateCabinetA", SetupIterateCabinetA as *const ()),
            ("SetupIterateCabinetW", SetupIterateCabinetW as *const ()),
        ] {
            assert_eq!(crate::lookup("setupapi.dll", name), Some(pointer), "{name}");
        }
    }
}
