//! Read-only image checksum APIs adapted from Wine 12.0-rc2
//! dlls/imagehlp/modify.c, copyright 1998 Patrik Stridvall. The non-PE
//! output cases follow the Windows expectations in tests/integrity.c,
//! copyright 2009 Owen Rudge for CodeWeavers. LGPL-2.1-or-later.

use crate::types::*;
use std::ptr::null_mut;

const CHECKSUM_OPEN_FAILURE: u32 = 1;
const CHECKSUM_MAP_FAILURE: u32 = 2;
const CHECKSUM_MAPVIEW_FAILURE: u32 = 3;

struct Checksums {
    nt_offset: Option<usize>,
    original: u32,
    calculated: u32,
}

fn calculate(length: u32, mut read: impl FnMut(usize, &mut [u8]) -> bool) -> Option<Checksums> {
    let len = length as usize;
    let mut dos = [0u8; 64];
    let mut nt = [0u8; 24 + 68];
    let mut nt_offset = None;
    let mut original = 0;
    if len >= dos.len() {
        if !read(0, &mut dos) {
            return None;
        }
        if dos.starts_with(b"MZ") {
            let at = u32::from_le_bytes(dos[60..64].try_into().ok()?) as usize;
            if at != 0 && at.checked_add(nt.len())? <= len {
                if !read(at, &mut nt) {
                    return None;
                }
                if nt.starts_with(b"PE\0\0")
                    && matches!(u16::from_le_bytes([nt[24], nt[25]]), 0x10b | 0x20b)
                {
                    nt_offset = Some(at);
                    original = u32::from_le_bytes(nt[88..92].try_into().ok()?);
                }
            }
        }
    }

    // Work in bounded, even-sized chunks. The sum of all 16-bit words in
    // a DWORD-sized file fits in 48 bits. An odd final byte is zero-extended
    // without reading beyond the caller's mapping.
    let mut buffer = [0u8; 16 * 1024];
    let mut sum = 0u64;
    let mut pos = 0;
    while pos < len {
        let take = (len - pos).min(buffer.len());
        if !read(pos, &mut buffer[..take]) {
            return None;
        }
        if let Some(nt) = nt_offset {
            // The checksum field has the same offset for PE32 and PE32+.
            let first = (nt + 88).saturating_sub(pos).min(take);
            let end = (nt + 92).saturating_sub(pos).min(take);
            buffer[first..end].fill(0);
        }
        let mut words = buffer[..take].chunks_exact(2);
        for word in &mut words {
            sum += u64::from(u16::from_le_bytes([word[0], word[1]]));
        }
        if let [last] = words.remainder() {
            sum += u64::from(*last);
        }
        pos += take;
    }
    while sum > 0xffff {
        sum = (sum >> 16) + (sum & 0xffff);
    }
    Some(Checksums {
        nt_offset,
        original,
        calculated: (sum as u32).wrapping_add(length),
    })
}

pub(super) fn bytes_checksum(bytes: &[u8]) -> Option<u32> {
    let calculated = calculate(u32::try_from(bytes.len()).ok()?, |offset, dst| {
        dst.copy_from_slice(&bytes[offset..offset + dst.len()]);
        true
    })?;
    calculated.nt_offset?;
    Some(calculated.calculated)
}

/// Compute the stored and calculated PE checksums without reopening a path
/// or disturbing the file position. MSI uses this for REINSTALLMODE=c.
pub(crate) fn file_checksums(file: &std::fs::File) -> Option<(u32, u32)> {
    use std::os::unix::fs::FileExt;
    let info = file.metadata().ok()?;
    if !info.is_file() {
        return None;
    }
    let length = u32::try_from(info.len()).ok()?;
    let sums = calculate(length, |offset, dst| {
        file.read_exact_at(dst, offset as u64).is_ok()
    })?;
    sums.nt_offset?;
    Some((sums.original, sums.calculated))
}

pub unsafe extern "win64" fn CheckSumMappedFile(
    base: LPVOID,
    file_length: u32,
    header_sum: *mut u32,
    checksum: *mut u32,
) -> LPVOID {
    if base.is_null() || file_length == 0 || header_sum.is_null() || checksum.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let Some(result) = calculate(file_length, |offset, buf| {
        (base as usize)
            .checked_add(offset)
            .is_some_and(|start| crate::crash::safe_read(start as u64, buf))
    }) else {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    };
    header_sum.write_unaligned(result.original);
    checksum.write_unaligned(result.calculated);
    result.nt_offset.map_or(null_mut(), |at| base.byte_add(at))
}

unsafe fn checksum_file(file: HANDLE) -> Result<Checksums, u32> {
    let file = crate::kernel32::file::get_file(file).ok_or(CHECKSUM_OPEN_FAILURE)?;
    let fd = file.fd();
    let mut stat: libc::stat = std::mem::zeroed();
    if libc::fstat(fd, &mut stat) != 0
        || stat.st_size <= 0
        || stat.st_mode & libc::S_IFMT != libc::S_IFREG
    {
        return Err(CHECKSUM_MAP_FAILURE);
    }
    let length = u32::try_from(stat.st_size).map_err(|_| CHECKSUM_MAP_FAILURE)?;
    calculate(length, |at, bytes| {
        super::pread_exact_at(fd, at as u64, bytes)
    })
    .ok_or(CHECKSUM_MAPVIEW_FAILURE)
}

pub unsafe extern "win64" fn MapFileAndCheckSumW(
    filename: LPCWSTR,
    header_sum: *mut u32,
    checksum: *mut u32,
) -> u32 {
    if filename.is_null() {
        return CHECKSUM_OPEN_FAILURE;
    }
    if header_sum.is_null() || checksum.is_null() {
        return CHECKSUM_MAPVIEW_FAILURE;
    }
    let file = crate::kernel32::file::CreateFileW(
        filename,
        0x8000_0000,
        3,
        null_mut(),
        3,
        0x80,
        null_mut(),
    );
    if file == INVALID_HANDLE_VALUE {
        return CHECKSUM_OPEN_FAILURE;
    }
    let result = checksum_file(file);
    crate::kernel32::threads::CloseHandle(file);
    match result {
        Ok(sums) => {
            header_sum.write_unaligned(sums.original);
            checksum.write_unaligned(sums.calculated);
            0
        }
        Err(code) => code,
    }
}

pub unsafe extern "win64" fn MapFileAndCheckSumA(
    filename: LPCSTR,
    header_sum: *mut u32,
    checksum: *mut u32,
) -> u32 {
    let Some(path) = crate::strings::from_ansi_opt(filename) else {
        return CHECKSUM_OPEN_FAILURE;
    };
    MapFileAndCheckSumW(
        crate::strings::to_wide_z(&path).as_ptr(),
        header_sum,
        checksum,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_mapped_file_counts_odd_bytes_and_skips_old_checksum() {
        unsafe {
            let mut sums = [0xccu8; 10];
            let old = sums.as_mut_ptr().add(1).cast::<u32>();
            let new = sums.as_mut_ptr().add(5).cast::<u32>();
            let mut bytes = [0x22u8; 12];
            let ptr = bytes.as_mut_ptr().add(1).cast();
            assert_eq!(CheckSumMappedFile(ptr, 11, old, new), null_mut());
            assert_eq!(old.read_unaligned(), 0);
            assert_eq!(new.read_unaligned(), 0xaad7);
            assert_eq!(CheckSumMappedFile(ptr, 10, old, new), null_mut());
            assert_eq!(new.read_unaligned(), 0xaab4);

            // Put the checksum on a chunk boundary, with two bytes on each side.
            let nt = 16 * 1024 - 90;
            let mut image = vec![0u8; nt + 192];
            image[..2].copy_from_slice(b"MZ");
            image[60..64].copy_from_slice(&(nt as u32).to_le_bytes());
            image[nt..nt + 4].copy_from_slice(b"PE\0\0");
            image[nt + 24..nt + 26].copy_from_slice(&0x20bu16.to_le_bytes());
            image[nt + 88..nt + 92].copy_from_slice(&0xabcdef11u32.to_le_bytes());
            let base: LPVOID = image.as_mut_ptr().cast();
            assert_eq!(
                CheckSumMappedFile(base, image.len() as u32, old, new),
                base.byte_add(nt)
            );
            assert_eq!(old.read_unaligned(), 0xabcdef11);
            let expected = 0x5a4d + nt as u32 + 0x4550 + 0x20b + image.len() as u32;
            assert_eq!(new.read_unaligned(), expected);
            assert_eq!((sums[0], sums[9]), (0xcc, 0xcc));
            assert_eq!(CheckSumMappedFile(null_mut(), 0, old, new), null_mut());
            assert_eq!(new.read_unaligned(), expected);
        }
    }

    #[test]
    fn map_file_uses_guest_paths_and_reports_open_and_map_failures() {
        let dir = std::env::temp_dir().join(format!("pf-checksum-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"I:\Checksums", &dir);
        let file = dir.join("fixture.dat");
        let ansi = c"I:\\Checksums\\fixture.dat";
        let wide = crate::strings::to_wide_z(r"I:\Checksums\fixture.dat");
        let mut old = 1;
        let mut new = 2;
        unsafe {
            std::fs::write(&file, [0x11u8; 20]).unwrap();
            assert_eq!(MapFileAndCheckSumW(wide.as_ptr(), &mut old, &mut new), 0);
            assert_eq!((old, new), (0, 0xaabe));
            std::fs::write(&file, [0x22u8; 20]).unwrap();
            assert_eq!(
                MapFileAndCheckSumA(ansi.as_ptr().cast(), &mut old, &mut new),
                0
            );
            assert_eq!((old, new), (0, 0x5569));
            std::fs::write(&file, []).unwrap();
            assert_eq!(
                MapFileAndCheckSumW(wide.as_ptr(), &mut old, &mut new),
                CHECKSUM_MAP_FAILURE
            );
            std::fs::remove_file(&file).unwrap();
            assert_eq!(
                MapFileAndCheckSumW(wide.as_ptr(), &mut old, &mut new),
                CHECKSUM_OPEN_FAILURE
            );
            assert_eq!((old, new), (0, 0x5569));
        }
        std::fs::remove_dir(&dir).unwrap();
    }
}
