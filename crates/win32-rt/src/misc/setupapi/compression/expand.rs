//! Adapted from Wine 12.0-rc2 dlls/setupapi/misc.c and tests/misc.c.
//! Copyright 2005 Eric Kohl, 2007 James Hawkins and Hans Leidekker.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::kernel32::file::CopyFileW;
use crate::kernel32::lz::{LZClose, LZCopy, LZOpenFileW};
use crate::misc::setupapi::{
    cfgmgr,
    inf::store::{component, mapped},
    staged::{target_path, Pending},
};
use std::os::unix::fs::MetadataExt;

const FILE_COMPRESSION_NTCAB: u32 = 3;

fn lz(input: &str, output: &str, expected: u32) -> Result<(), u32> {
    if expected > i32::MAX as u32 {
        return Err(ERROR_FILE_TOO_LARGE);
    }
    unsafe {
        let mut ofs = [0u8; 136];
        let source = LZOpenFileW(to_wide_z(input).as_ptr(), ofs.as_mut_ptr(), 0);
        if source < 0 {
            return Err(match source {
                -1 => io_error(),
                -5 => ERROR_NOT_ENOUGH_MEMORY,
                -8 => ERROR_NOT_SUPPORTED,
                _ => ERROR_INVALID_DATA,
            });
        }
        let dest = LZOpenFileW(to_wide_z(output).as_ptr(), ofs.as_mut_ptr(), 0x1000);
        if dest < 0 {
            let error = io_error();
            LZClose(source);
            return Err(error);
        }
        let size = LZCopy(source, dest);
        LZClose(dest);
        LZClose(source);
        if size < 0 || size as u32 != expected {
            return Err(ERROR_INVALID_DATA);
        }
    }
    Ok(())
}

// Setup decompresses only the first member, independent of the requested
// output name. Redirect it to a private staging directory. Reject ambiguous
// member names instead of letting a later entry replace the first one.
fn cabinet(source: &Source, target: &str, size: u32) -> Result<Pending, u32> {
    let (_, entries) = source.directory(size, "SetupDecompressOrCopyFile")?;
    let member = entries.first().ok_or(ERROR_INVALID_DATA)?;
    // read_cabinet_directory already validated and removed the final NUL.
    let name = std::str::from_utf8(&member.name).map_err(|_| ERROR_INVALID_DATA)?;
    if !component(name)
        || entries[1..]
            .iter()
            .any(|other| other.name.eq_ignore_ascii_case(&member.name))
    {
        return Err(ERROR_INVALID_DATA);
    }
    let pending = Pending::new(target, name)?;
    let hr = crate::misc::cabinet::extract_files(
        &source.path,
        &pending.directory,
        vec![name.to_owned()],
    );
    if hr < 0 {
        return Err(if hr as u32 >> 16 == 0x8007 {
            hr as u32 & 0xffff
        } else {
            ERROR_INVALID_DATA
        });
    }
    if Source::open(pending.file.clone())?.size()? != member.size {
        return Err(ERROR_INVALID_DATA);
    }
    Ok(pending)
}

pub(in super::super) fn stage_copy(
    input: &str,
    target: &str,
    explicit: Option<u32>,
    overwrite: bool,
) -> Result<Pending, u32> {
    if input.is_empty() || target.is_empty() || explicit.is_some_and(|n| n > FILE_COMPRESSION_NTCAB)
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let input = crate::path::absolute(input);
    let target = crate::path::absolute(target);
    let meta = mapped(&input)?
        .symlink_metadata()
        .map_err(|_| ERROR_FILE_NOT_FOUND)?;
    if !meta.is_file() {
        return Err(ERROR_ACCESS_DENIED);
    }
    if let Ok(dst) = target_path(&target)?.symlink_metadata() {
        if (meta.dev(), meta.ino()) == (dst.dev(), dst.ino()) {
            return Err(ERROR_SHARING_VIOLATION);
        }
        if !overwrite {
            return Err(ERROR_FILE_EXISTS);
        }
    }
    let source = Source::open(input.clone())?;
    let (size, header, detected) = source.header()?;
    let algorithm = explicit.unwrap_or(detected);
    let pending = match algorithm {
        FILE_COMPRESSION_WINLZA if detected == FILE_COMPRESSION_WINLZA => {
            if size < 14 {
                return Err(ERROR_INVALID_DATA);
            }
            if header[8] != b'A' {
                return Err(ERROR_NOT_SUPPORTED);
            }
            let expected = u32::from_le_bytes(header[10..14].try_into().unwrap());
            let pending = Pending::new(&target, "expanded")?;
            drop(source);
            lz(&input, &pending.file, expected)?;
            pending
        }
        FILE_COMPRESSION_MSZIP | FILE_COMPRESSION_NTCAB => {
            if &header[..4] == b"KWAJ" {
                return Err(ERROR_NOT_SUPPORTED);
            }
            cabinet(&source, &target, size)?
        }
        FILE_COMPRESSION_WINLZA | FILE_COMPRESSION_NONE => {
            let pending = Pending::new(&target, "copy")?;
            if unsafe {
                CopyFileW(
                    to_wide_z(&input).as_ptr(),
                    to_wide_z(&pending.file).as_ptr(),
                    TRUE,
                )
            } == FALSE
            {
                return Err(io_error());
            }
            pending
        }
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    Ok(pending)
}

unsafe fn decompress<T: Unit>(
    source: *const T,
    target: *const T,
    kind: *const u32,
) -> Result<(), u32> {
    let source = T::input(source).ok_or(ERROR_INVALID_PARAMETER)?;
    let target = T::input(target).ok_or(ERROR_INVALID_PARAMETER)?;
    let explicit = if kind.is_null() {
        None
    } else if cfgmgr::accessible(kind as usize, 4, false) {
        Some(kind.read_unaligned())
    } else {
        return Err(ERROR_INVALID_PARAMETER);
    };
    stage_copy(&source, &target, explicit, true)?.publish(true)
}

pub unsafe extern "win64" fn SetupDecompressOrCopyFileA(
    source: LPCSTR,
    target: LPCSTR,
    kind: *const u32,
) -> u32 {
    decompress(source, target, kind).err().unwrap_or(0)
}
pub unsafe extern "win64" fn SetupDecompressOrCopyFileW(
    source: LPCWSTR,
    target: LPCWSTR,
    kind: *const u32,
) -> u32 {
    decompress(source, target, kind).err().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::cabinet::tests::test_cabinet;
    use crate::misc::setupapi::file_sections::tests::TestMount;
    use std::ptr::null;

    #[test]
    fn explicit_raw_copy_and_first_member_and_failed_decode() {
        let mut mount = TestMount::new();
        let lz = b"SZDD\x88\xf0\x27\x33Ae\x03\0\0\0\x07abc";
        let good = mount.write("probe.sz", lz);
        let broken = mount.write("bad.sz", &lz[..lz.len() - 1]);
        let output = mount.write("second", b"untouched");
        let read = || std::fs::read(mapped(&output).unwrap()).unwrap();
        let mut cab = test_cabinet(&[b"first", b"second"]);
        let end = cab.len();
        cab[end - 4..].copy_from_slice(b"tail");
        let cabinet = mount.write("files.cab", &cab);
        unsafe {
            let source = to_wide_z(&good);
            let dest = to_wide_z(&output);
            let kind = [0xffu8, 4, 0, 0, 0, 0xff];
            assert_eq!(
                SetupDecompressOrCopyFileW(
                    source.as_ptr(),
                    dest.as_ptr(),
                    kind.as_ptr().add(1).cast()
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_ne!(
                SetupDecompressOrCopyFileW(to_wide_z(&broken).as_ptr(), dest.as_ptr(), null()),
                0
            );
            assert_eq!(read(), b"untouched");
            assert_eq!(
                SetupDecompressOrCopyFileW(source.as_ptr(), dest.as_ptr(), null()),
                0
            );
            assert_eq!(read(), b"abc");
            assert_eq!(
                SetupDecompressOrCopyFileA(
                    format!("{good}\0").as_ptr(),
                    format!("{output}\0").as_ptr(),
                    &0
                ),
                0
            );
            assert_eq!(read(), lz);
            assert_eq!(
                SetupDecompressOrCopyFileW(to_wide_z(&cabinet).as_ptr(), dest.as_ptr(), null()),
                0
            );
            assert_eq!(read(), b"test");
            assert_eq!(
                SetupDecompressOrCopyFileW(dest.as_ptr(), dest.as_ptr(), null()),
                ERROR_SHARING_VIOLATION
            );
            assert_eq!(read(), b"test");
            assert_eq!(mapped(&mount.root).unwrap().read_dir().unwrap().count(), 4);
        }
    }
}
