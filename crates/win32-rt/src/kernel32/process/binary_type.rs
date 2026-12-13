//! Read-only executable classification for GetBinaryType.
//!
//! Adapted from Wine 12.0-rc2 dlls/kernel32/module.c, server/mapping.c
//! (Copyright 1995, 1999 Alexandre Julliard) and dlls/kernel32/tests/loader.c
//! (Copyright 2006, 2011 Dmitry Timoshkov). LGPL-2.1-or-later.
//! Inspect only the DOS and image headers. No section is mapped or executed.

use crate::types::{err, errno_to_win32};
use pe_image::consts::{
    IMAGE_DLLCHARACTERISTICS_DYNAMIC_BASE, IMAGE_FILE_DLL, IMAGE_FILE_MACHINE_AMD64,
    IMAGE_FILE_MACHINE_ARM64, IMAGE_FILE_MACHINE_I386, IMAGE_NT_OPTIONAL_HDR32_MAGIC,
    IMAGE_NT_OPTIONAL_HDR64_MAGIC,
};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::OpenOptionsExt;

const SCS_32BIT_BINARY: u32 = 0;
const SCS_DOS_BINARY: u32 = 1;
const SCS_WOW_BINARY: u32 = 2;
const SCS_PIF_BINARY: u32 = 3;
const SCS_OS216_BINARY: u32 = 5;
const SCS_64BIT_BINARY: u32 = 6;
const IMAGE_FILE_MACHINE_ARMNT: u16 = 0x01c4;
const IMAGE_DLLCHARACTERISTICS_NX_COMPAT: u16 = 0x0100;
const RTL_IMAGE_MAX_DOS_HEADER: u64 = 256 * 1024 * 1024;

fn io_error(error: io::Error) -> u32 {
    error
        .raw_os_error()
        .map(errno_to_win32)
        .unwrap_or(err::ERROR_BAD_EXE_FORMAT)
}

fn classify(mut file: impl Read + Seek, size: u64, name: &str) -> Result<u32, u32> {
    let mut dos = [0u8; 64];
    if size == 0 {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    if size >= dos.len() as u64 {
        file.read_exact(&mut dos).map_err(io_error)?;
    }
    if &dos[..2] != b"MZ" {
        // Only STATUS_INVALID_IMAGE_NOT_MZ falls back to the file extension.
        return match name.rsplit_once('.') {
            Some((_, ext)) if ext.eq_ignore_ascii_case("com") => Ok(SCS_DOS_BINARY),
            Some((_, ext)) if ext.eq_ignore_ascii_case("pif") => Ok(SCS_PIF_BINARY),
            _ => Err(err::ERROR_BAD_EXE_FORMAT),
        };
    }

    let offset = u32::from_le_bytes(dos[60..64].try_into().unwrap()) as u64;
    if offset >= RTL_IMAGE_MAX_DOS_HEADER || size.saturating_sub(offset) < 24 {
        return Ok(SCS_DOS_BINARY);
    }
    // Signature, COFF header and the first 72 optional header bytes cover
    // every field consumed here. e_lfanew never controls an allocation.
    let mut header = [0u8; 24 + 72];
    let available = (size - offset).min(header.len() as u64) as usize;
    file.seek(SeekFrom::Start(offset)).map_err(io_error)?;
    file.read_exact(&mut header[..available])
        .map_err(io_error)?;
    if &header[..4] != b"PE\0\0" {
        if &header[..2] != b"NE" {
            return Ok(SCS_DOS_BINARY);
        }
        return Ok(match header[0x36] {
            // IMAGE_OS2_HEADER.ne_exetyp
            2 => SCS_WOW_BINARY,
            5 => SCS_DOS_BINARY,
            _ => SCS_OS216_BINARY,
        });
    }

    let word = |i: usize| u16::from_le_bytes([header[i], header[i + 1]]);
    let dword = |i: usize| u32::from_le_bytes(header[i..i + 4].try_into().unwrap());
    let machine = word(4);
    let section_count = u64::from(word(6));
    let optional_size = u64::from(word(20));
    if word(22) & IMAGE_FILE_DLL != 0 || optional_size < 72 {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    let kind = match (machine, word(24)) {
        (IMAGE_FILE_MACHINE_I386 | IMAGE_FILE_MACHINE_ARMNT, IMAGE_NT_OPTIONAL_HDR32_MAGIC) => {
            SCS_32BIT_BINARY
        }
        (IMAGE_FILE_MACHINE_AMD64 | IMAGE_FILE_MACHINE_ARM64, IMAGE_NT_OPTIONAL_HDR64_MAGIC) => {
            SCS_64BIT_BINARY
        }
        _ => return Err(err::ERROR_BAD_EXE_FORMAT),
    };
    let alignment = u64::from(dword(24 + 32));
    let image_size = u64::from(dword(24 + 56));
    if matches!(machine, IMAGE_FILE_MACHINE_ARMNT | IMAGE_FILE_MACHINE_ARM64) {
        let required = IMAGE_DLLCHARACTERISTICS_DYNAMIC_BASE | IMAGE_DLLCHARACTERISTICS_NX_COMPAT;
        if alignment & 0xfff != 0 || word(24 + 70) & required != required {
            return Err(err::ERROR_BAD_EXE_FORMAT);
        }
    }

    // These calculations use 64 bits for a 32-bit RVA and two 16-bit fields.
    // The table must fit both on disk and inside the rounded image extent.
    let table_end = offset + 24 + optional_size + section_count * 40;
    let mask = alignment.max(4096) - 1;
    let mapped_size = (image_size + mask) & !mask;
    if !alignment.is_power_of_two() || table_end > size || table_end > mapped_size {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    Ok(kind)
}

// Wine 12.0-rc2 include/winnt.h, IMAGE_OPTIONAL_HEADER64. Only a
// mapped AMD64 main executable can supply the running guest's defaults.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct ExecutableInfo {
    pub subsystem_version: u32,
    pub stack_reserve: usize,
    pub stack_commit: usize,
}

pub(super) fn executable_info(
    size: u32,
    mut copy: impl FnMut(usize, &mut [u8]) -> bool,
) -> Result<ExecutableInfo, u32> {
    let mut read = |offset: usize, bytes: &mut [u8]| {
        if offset + bytes.len() > size as usize {
            Err(err::ERROR_BAD_EXE_FORMAT)
        } else if !copy(offset, bytes) {
            Err(err::ERROR_PARTIAL_COPY)
        } else {
            Ok(())
        }
    };
    let mut dos = [0u8; 64];
    read(0, &mut dos)?;
    let nt = u32::from_le_bytes(dos[60..64].try_into().unwrap()) as usize;
    if &dos[..2] != b"MZ" || nt < dos.len() {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    let mut header = [0u8; 24 + 88];
    read(nt, &mut header)?;
    let word = |i: usize| u16::from_le_bytes([header[i], header[i + 1]]);
    let opt_size = word(20) as usize;
    if &header[..4] != b"PE\0\0"
        || opt_size < 88
        || nt + 24 + opt_size > size as usize
        || word(4) != IMAGE_FILE_MACHINE_AMD64
        || word(22) & IMAGE_FILE_DLL != 0
        || word(24) != IMAGE_NT_OPTIONAL_HDR64_MAGIC
    {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    let qword = |i: usize| u64::from_le_bytes(header[i..i + 8].try_into().unwrap());
    Ok(ExecutableInfo {
        subsystem_version: (u32::from(word(24 + 48)) << 16) | u32::from(word(24 + 50)),
        stack_reserve: qword(24 + 72) as usize,
        stack_commit: qword(24 + 80) as usize,
    })
}

pub(super) fn for_name(name: &str) -> Result<u32, u32> {
    if name.is_empty() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if crate::path::device_name(name).is_some() {
        return Err(err::ERROR_BAD_EXE_FORMAT);
    }
    let host = crate::kernel32::file::host_path(name)?;
    let info = host.metadata().map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound && !host.parent().is_some_and(|p| p.is_dir()) {
            err::ERROR_PATH_NOT_FOUND
        } else {
            io_error(e)
        }
    })?;
    if !info.is_file() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    // Never connect a guest named pipe or block opening a replaced FIFO.
    let file = std::fs::File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&host)
        .map_err(io_error)?;
    let info = file.metadata().map_err(io_error)?;
    if !info.is_file() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    classify(file, info.len(), name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn image(machine: u16, magic: u16) -> [u8; 512] {
        let mut file = [0u8; 512];
        file[..2].copy_from_slice(b"MZ");
        file[60..64].copy_from_slice(&64u32.to_le_bytes());
        let nt = &mut file[64..];
        nt[..4].copy_from_slice(b"PE\0\0");
        nt[4..6].copy_from_slice(&machine.to_le_bytes());
        nt[6..8].copy_from_slice(&1u16.to_le_bytes());
        nt[20..22].copy_from_slice(&(if magic == 0x10b { 224u16 } else { 240 }).to_le_bytes());
        nt[22..24].copy_from_slice(&2u16.to_le_bytes());
        let opt = &mut nt[24..];
        opt[..2].copy_from_slice(&magic.to_le_bytes());
        opt[32..36].copy_from_slice(&4096u32.to_le_bytes());
        opt[56..60].copy_from_slice(&8192u32.to_le_bytes());
        opt[70..72].copy_from_slice(&0x140u16.to_le_bytes());
        file
    }

    fn probe(bytes: &[u8], name: &str) -> Result<u32, u32> {
        classify(Cursor::new(bytes), bytes.len() as u64, name)
    }

    #[test]
    fn mapped_executable_bounds_version_and_stack_fields() {
        fn read(data: &[u8]) -> Result<ExecutableInfo, u32> {
            executable_info(data.len() as u32, |off, bytes| {
                bytes.copy_from_slice(&data[off..off + bytes.len()]);
                true
            })
        }
        let mut file = image(0x8664, 0x20b);
        let opt = &mut file[64 + 24..];
        opt[48..52].copy_from_slice(&[6, 0, 3, 0]);
        opt[72..80].copy_from_slice(&0x1_0000_8000u64.to_le_bytes());
        opt[80..88].copy_from_slice(&0x4000u64.to_le_bytes());
        assert_eq!(
            read(&file),
            Ok(ExecutableInfo {
                subsystem_version: 0x0006_0003,
                stack_reserve: 0x1_0000_8000,
                stack_commit: 0x4000,
            })
        );
        for len in [63, 100, 175, 200] {
            assert_eq!(read(&file[..len]), Err(err::ERROR_BAD_EXE_FORMAT));
        }
        assert_eq!(read(&image(0x14c, 0x10b)), Err(err::ERROR_BAD_EXE_FORMAT));
        let mut dll = file;
        dll[64 + 23] |= 0x20;
        assert_eq!(read(&dll), Err(err::ERROR_BAD_EXE_FORMAT));
        file[60..64].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(read(&file), Err(err::ERROR_BAD_EXE_FORMAT));
        assert_eq!(
            executable_info(512, |_, _| false),
            Err(err::ERROR_PARTIAL_COPY)
        );
    }

    #[test]
    fn pe_machine_magic_dll_and_section_bounds() {
        for (machine, magic, result) in [
            (0x14c, 0x10b, 0),
            (0x1c4, 0x10b, 0),
            (0x8664, 0x20b, 6),
            (0xaa64, 0x20b, 6),
        ] {
            let mut file = image(machine, magic);
            assert_eq!(probe(&file, "image.pif"), Ok(result));
            assert_eq!(probe(&file[..200], "image"), Err(err::ERROR_BAD_EXE_FORMAT));
            file[64 + 23] |= 0x20;
            assert_eq!(probe(&file, "image.com"), Err(err::ERROR_BAD_EXE_FORMAT));
        }
        for (machine, magic) in [(0x14c, 0x20b), (0x8664, 0x10b), (0xaa64, 0x107), (0, 0x20b)] {
            assert_eq!(
                probe(&image(machine, magic), "image"),
                Err(err::ERROR_BAD_EXE_FORMAT)
            );
        }
        let mut arm = image(0xaa64, 0x20b);
        arm[64 + 24 + 70] = 0;
        assert_eq!(probe(&arm, "image"), Err(err::ERROR_BAD_EXE_FORMAT));
        let mut short = image(0x8664, 0x20b);
        short[64 + 6..64 + 8].copy_from_slice(&u16::MAX.to_le_bytes());
        assert_eq!(probe(&short, "image"), Err(err::ERROR_BAD_EXE_FORMAT));
    }

    #[test]
    fn dos_ne_and_extension_paths_are_distinct() {
        assert_eq!(probe(b"x", "program.CoM"), Ok(1));
        assert_eq!(probe(b"x", "shortcut.PIF"), Ok(3));
        assert_eq!(probe(b"x", "program.exe"), Err(err::ERROR_BAD_EXE_FORMAT));
        assert_eq!(probe(b"", "shortcut.pif"), Err(err::ERROR_BAD_EXE_FORMAT));

        let mut bytes = image(0x14c, 0x10b);
        bytes[64..68].copy_from_slice(b"NE\0\0");
        for target in 0..16 {
            bytes[64 + 0x36] = target;
            let expected = match target {
                2 => 2,
                5 => 1,
                _ => 5,
            };
            assert_eq!(probe(&bytes, "old.pif"), Ok(expected));
        }
        bytes[60..64].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(probe(&bytes, "old.pif"), Ok(1));
        assert_eq!(probe(&bytes[..64], "old"), Ok(1));
    }

    #[test]
    fn binary_type_exports_read_only_the_guest_path_and_keep_failures_intact() {
        use super::super::{GetBinaryType, GetBinaryTypeA, GetBinaryTypeW};
        use crate::strings::to_wide_z;
        use crate::types::{FALSE, LPCSTR, TRUE};
        let narrow: unsafe extern "win64" fn(LPCSTR, *mut u32) -> i32 = GetBinaryTypeA;
        let wide_export: unsafe extern "win64" fn(*const u16, *mut u32) -> i32 = GetBinaryTypeW;
        assert_eq!(
            crate::lookup("kernel32.dll", "GetBinaryTypeW"),
            Some(wide_export as *const ())
        );
        for name in ["GetBinaryType", "GetBinaryTypeA"] {
            assert_eq!(
                crate::lookup("kernel32.dll", name),
                Some(narrow as *const ())
            );
        }
        let dir = std::env::temp_dir().join(format!(
            "port-binary-type-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        struct Fixture<'a> {
            dir: &'a std::path::Path,
            error: u32,
        }
        impl Drop for Fixture<'_> {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(self.dir.join("sample.dat"));
                let _ = std::fs::remove_dir(self.dir);
                crate::teb::set_last_error(self.error);
            }
        }
        std::fs::create_dir(&dir).unwrap();
        let _fixture = Fixture {
            dir: &dir,
            error: crate::teb::last_error(),
        };
        let file = dir.join("sample.dat");
        std::fs::write(&file, image(0x8664, 0x20b)).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\ImageTypes", &dir);
        let ansi = b"Q:\\ImageTypes\\sample.dat\0";
        let wide = to_wide_z(r"Q:\ImageTypes\sample.dat");
        let mut data = [0x5au8; 6];
        unsafe {
            let out = data.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(GetBinaryTypeW(wide.as_ptr(), out), TRUE);
            assert_eq!(out.read_unaligned(), 6);
            std::fs::write(&file, image(0x14c, 0x10b)).unwrap();
            assert_eq!(GetBinaryType(ansi.as_ptr(), out), TRUE);
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!((data[0], data[5]), (0x5a, 0x5a));

            out.write_unaligned(0x1234);
            assert_eq!(wide_export([0xd800, 0].as_ptr(), out), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NO_UNICODE_TRANSLATION);
            let mut ansi_long = [b'x'; 262];
            ansi_long[261] = 0;
            assert_eq!(narrow(ansi_long.as_ptr(), out), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
            std::fs::write(&file, b"data").unwrap();
            assert_eq!(GetBinaryTypeA(ansi.as_ptr(), out), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_BAD_EXE_FORMAT);
            assert_eq!(GetBinaryTypeW(wide.as_ptr(), std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            std::fs::remove_file(&file).unwrap();
            assert_eq!(GetBinaryTypeW(wide.as_ptr(), out), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(out.read_unaligned(), 0x1234);
        }
    }
}
