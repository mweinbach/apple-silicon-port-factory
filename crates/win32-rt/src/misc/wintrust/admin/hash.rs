//! File digest calculation adapted from Wine 12.0-rc2
//! dlls/wintrust/crypt.c (pe_image_hash and catadmin_calc_hash_from_filehandle)
//! and include/winnt.h. Copyright 1996 Alexandre Julliard, 2000-2002 Stuart
//! Caie, 2002 Patrik Stridvall, 2003 Greg Turner, 2006 James Hawkins,
//! 2008 Juan Lang. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
//!
//! See also Microsoft PE/COFF, "The Attribute Certificate Table" and
//! Appendix A, https://learn.microsoft.com/windows/win32/debug/pe-format.
//! This only computes bytes. No verification or trust decision is made.

use super::{err, file, last_error, read, set_last_error, write, Digest, Result, HANDLE};
use crate::kernel32::memory::guest_io_accessible;
use crate::misc::bcrypt::IncrementalDigest;
use crate::misc::crypt32::sip_readable_file;
use std::io;
use std::ops::Range;
use std::os::unix::fs::FileExt;

const BAD_IMAGE: u32 = err::ERROR_BAD_EXE_FORMAT;

fn word(bytes: &[u8], i: usize) -> usize {
    u16::from_le_bytes([bytes[i], bytes[i + 1]]) as usize
}

fn dword(bytes: &[u8], i: usize) -> u64 {
    u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap()) as u64
}

struct Image {
    regions: [Range<u64>; 3],
    pad: usize,
}

type ReadAt<'a> = dyn FnMut(u64, &mut [u8]) -> Result<()> + 'a;

fn certificates(start: u64, end: u64, at: &mut ReadAt<'_>) -> Result<()> {
    // Only a complete final table of aligned WIN_CERTIFICATE records
    // can be omitted. Never drop an arbitrary suffix at a claimed offset.
    if start % 8 != 0 || end % 8 != 0 || start >= end {
        return Err(BAD_IMAGE);
    }
    let mut cursor = start;
    let mut header = [0; 8];
    for _ in 0..super::super::MAX_CMS_CERTS {
        at(cursor, &mut header)?;
        let size = dword(&header, 0);
        if size <= 8 || !matches!(word(&header, 4), 0x100 | 0x200) || word(&header, 6) == 0 {
            return Err(BAD_IMAGE);
        }
        // Support the Authenticode WIN_CERT_TYPE_PKCS_SIGNED_DATA envelope.
        // The payload is opaque. Check only its placement and any external
        // padding needed to reach the next quadword-aligned record.
        if word(&header, 6) != 2 {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let next = cursor + ((size + 7) & !7);
        if next > end {
            return Err(BAD_IMAGE);
        }
        if size % 8 != 0 {
            let mut padding = [0; 7];
            at(cursor + size, &mut padding[..(8 - size % 8) as usize])?;
            if padding != [0; 7] {
                return Err(BAD_IMAGE);
            }
        }
        cursor = next;
        if cursor == end {
            return Ok(());
        }
    }
    Err(err::ERROR_NOT_SUPPORTED)
}

fn image(length: u64, at: &mut ReadAt<'_>) -> Result<Option<Image>> {
    if length < 2 {
        return Ok(None);
    }
    let mut dos = [0; 64];
    at(0, &mut dos[..2])?;
    if &dos[..2] != b"MZ" {
        return Ok(None);
    }
    // Once identified as an image, reject malformed headers. A flat
    // digest would cover a different set of bytes than the guest expects.
    if length < 64 {
        return Err(BAD_IMAGE);
    }
    at(2, &mut dos[2..])?;
    let nt = dword(&dos, 60);
    if nt < 64 || nt + 24 > length {
        return Err(BAD_IMAGE);
    }
    let mut coff = [0; 24];
    at(nt, &mut coff)?;
    let sections = word(&coff, 6);
    let opt_size = word(&coff, 20);
    let opt = nt + 24;
    let table = opt + opt_size as u64;
    let headers_end = table + sections as u64 * 40;
    if &coff[..4] != b"PE\0\0"
        || word(&coff, 4) == 0
        || !(1..=96).contains(&sections)
        || opt_size < 136
        || headers_end > length
    {
        return Err(BAD_IMAGE);
    }
    let mut header = [0; 152];
    at(opt, &mut header[..opt_size.min(152)])?;
    let directories = match word(&header, 0) {
        0x10b => 96,
        0x20b => 112,
        _ => return Err(BAD_IMAGE),
    };
    let count = dword(&header, directories - 4);
    if count < 5 || directories as u64 + count * 8 > opt_size as u64 {
        return Err(BAD_IMAGE);
    }
    let security = directories + 4 * 8;
    let signature = dword(&header, security);
    let size = dword(&header, security + 4);
    let (end, pad) = if signature == 0 && size == 0 {
        (length, ((8 - length % 8) % 8) as usize)
    } else if signature != 0 && signature + size == length {
        (signature, 0)
    } else {
        return Err(BAD_IMAGE);
    };
    let section_alignment = dword(&header, 32);
    let file_alignment = dword(&header, 36);
    let image_size = dword(&header, 56);
    let header_size = dword(&header, 60);
    if !file_alignment.is_power_of_two()
        || file_alignment > 65_536
        || section_alignment < file_alignment
        || (section_alignment < 4096 && file_alignment != section_alignment)
        || image_size < header_size
        || image_size % section_alignment != 0
        || header_size % file_alignment != 0
        || header_size < headers_end
        || header_size > end
    {
        return Err(BAD_IMAGE);
    }
    // Ensure the exclusion range never hides mapped section data.
    let mut ranges = Vec::with_capacity(sections);
    let mut section = [0; 40];
    for i in 0..sections {
        at(table + i as u64 * 40, &mut section)?;
        let bytes = dword(&section, 16);
        if bytes != 0 {
            let start = dword(&section, 20);
            if start % file_alignment != 0 {
                return Err(BAD_IMAGE);
            }
            ranges.push((start, start + bytes));
        }
    }
    ranges.sort_unstable();
    let mut previous = header_size;
    for (start, limit) in ranges {
        if start < previous || limit > end {
            return Err(BAD_IMAGE);
        }
        previous = limit;
    }
    if signature != 0 {
        certificates(signature, length, at)?;
    }
    let checksum = opt + 64;
    let directory = opt + security as u64;
    Ok(Some(Image {
        regions: [0..checksum, checksum + 4..directory, directory + 8..end],
        pad,
    }))
}

fn digest_image(algorithm: Digest, image: Image, at: &mut ReadAt<'_>) -> Result<Vec<u8>> {
    let mut hash = IncrementalDigest::new(algorithm);
    let mut buffer = vec![0; 64 * 1024];
    // Positional reads preserve the file pointer, like Wine's mapped view.
    for region in image.regions {
        let mut offset = region.start;
        while offset < region.end {
            let count = (region.end - offset).min(buffer.len() as u64) as usize;
            at(offset, &mut buffer[..count])?;
            hash.update(&buffer[..count]);
            offset += count as u64;
        }
    }
    if image.pad > 0 {
        hash.update(&[0; 7][..image.pad]);
    }
    Ok(hash.finalize_clone())
}

// The SIP provider accepts only the PE subject. Size-only queries validate
// the headers and certificate table without reading all image contents.
pub(in crate::misc::wintrust) fn read_pe_digest(
    source: &file::FileObj,
    length: u64,
    algorithm: Digest,
    dst: &mut [u8],
) -> Result<()> {
    const ERROR_BAD_FORMAT: u32 = 11;
    let mut at =
        |offset, buf: &mut [u8]| source.file().read_exact_at(buf, offset).map_err(file_error);
    let pe = match image(length, &mut at) {
        Ok(Some(pe)) => pe,
        Ok(None) | Err(BAD_IMAGE) => return Err(ERROR_BAD_FORMAT),
        Err(error) => return Err(error),
    };
    if !dst.is_empty() {
        if dst.len() != algorithm.len() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        dst.copy_from_slice(&digest_image(algorithm, pe, &mut at)?);
    }
    Ok(())
}

pub(in crate::misc::wintrust) fn digest(
    algorithm: Digest,
    length: u64,
    mut at: impl FnMut(u64, &mut [u8]) -> Result<()>,
    mut next: impl FnMut(&mut [u8]) -> Result<usize>,
) -> Result<Vec<u8>> {
    if let Some(image) = image(length, &mut at)? {
        return digest_image(algorithm, image, &mut at);
    }
    let mut hash = IncrementalDigest::new(algorithm);
    let mut buffer = vec![0; 64 * 1024];
    // Wine reads ordinary files from the current position through EOF.
    loop {
        let count = next(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(buffer.get(..count).ok_or(err::ERROR_INVALID_DATA)?);
    }
    Ok(hash.finalize_clone())
}

fn file_error(e: io::Error) -> u32 {
    if e.kind() == io::ErrorKind::UnexpectedEof {
        err::ERROR_HANDLE_EOF
    } else {
        e.raw_os_error()
            .map(crate::types::errno_to_win32)
            .unwrap_or(err::ERROR_INVALID_FUNCTION)
    }
}

pub(super) unsafe fn calculate(
    algorithm: Digest,
    handle: HANDLE,
    size: *mut u32,
    output: *mut u8,
    flags: u32,
) -> Result<()> {
    if flags != 0 || handle.is_null() || size.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let source = sip_readable_file(handle)?;
    let file = source.file();
    let metadata = file.metadata().map_err(file_error)?;
    if !metadata.is_file() {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let capacity = u32::from_le_bytes(read(size.cast())?);
    let needed = algorithm.len() as u32;
    write(size.cast(), &needed.to_le_bytes())?;
    if capacity < needed {
        // Wine's sizing probe returns TRUE with ERROR_INSUFFICIENT_BUFFER.
        set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return Ok(());
    }
    if !output.is_null() {
        if !guest_io_accessible(output as usize, needed as usize, true) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let value = digest(
            algorithm,
            metadata.len(),
            |offset, buf| file.read_exact_at(buf, offset).map_err(file_error),
            |buf| {
                let mut count = 0;
                if file::ReadFile(
                    handle,
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                    &mut count,
                    std::ptr::null_mut(),
                ) == 0
                {
                    return Err(last_error());
                }
                Ok(count as usize)
            },
        )?;
        write(output, &value)?;
    }
    set_last_error(err::ERROR_SUCCESS);
    Ok(())
}
