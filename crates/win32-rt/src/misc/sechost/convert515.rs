//! AMD64 sechost 26100.863: CredpConvertTargetInfo (5d400), its callers
//! CredGetTargetInfoA/W (5bf4a/5c02a), and CredpConvertString (1f0a8).
//! All input is caller-provided metadata. No account lookup or session state.

use crate::heap::{OutputSpan, ResultOwner};
use crate::kernel32::{guest, memory};
use crate::ntdll::{self, ANSI_STRING, UNICODE_STRING};
use crate::types::err::{ERROR_INVALID_PARAMETER as INVALID, ERROR_NOT_ENOUGH_MEMORY as OOM};
use std::ptr::null_mut;

const HEADER: usize = 0x48;
const MAX_TYPES: usize = 1007; // Same bound as advapi32::credential_session::TargetInfo.
const MAX_NAME: usize = 1024;

// Capture once and convert private bytes. Size the destination for the
// largest representation so a simultaneous ACP change cannot overrun it.
unsafe fn text(mode: u32, ptr: *const u8) -> Result<Vec<u8>, u32> {
    if mode == 2 {
        let mut src = guest::ansi(ptr, MAX_NAME).map_err(|_| INVALID)?;
        let len = src.len() as u16;
        let input = ANSI_STRING {
            len,
            max: len,
            buf: src.as_mut_ptr(),
        };
        let mut bytes = vec![0; 2 * MAX_NAME];
        let mut dst = UNICODE_STRING {
            len: 0,
            max: bytes.len() as u16,
            buf: bytes.as_mut_ptr().cast(),
        };
        let status = ntdll::RtlAnsiStringToUnicodeString(&mut dst, &input, 0);
        if status < 0 {
            return Err(ntdll::RtlNtStatusToDosError(status));
        }
        bytes.truncate(dst.len as usize + 2);
        return Ok(bytes);
    }
    let mut src = guest::wide(ptr.cast(), MAX_NAME).map_err(|_| INVALID)?;
    if mode == 3 {
        src.push(0);
        return Ok(src.into_iter().flat_map(u16::to_le_bytes).collect());
    }
    let len = (src.len() * 2) as u16;
    let input = UNICODE_STRING {
        len,
        max: len,
        buf: src.as_mut_ptr(),
    };
    let mut bytes = vec![0; 4 * MAX_NAME];
    let mut dst = ANSI_STRING {
        len: 0,
        max: bytes.len() as u16,
        buf: bytes.as_mut_ptr(),
    };
    let status = ntdll::RtlUnicodeStringToAnsiString(&mut dst, &input, 0);
    if status < 0 {
        return Err(ntdll::RtlNtStatusToDosError(status));
    }
    bytes.truncate(dst.len as usize + 1);
    Ok(bytes)
}

struct Packed {
    bytes: Vec<u8>,
    links: Vec<(usize, usize)>,
}

impl Packed {
    unsafe fn append_text(&mut self, mode: u32, at: usize, name: *const u8) -> Result<(), u32> {
        if !name.is_null() {
            self.links.push((at, self.bytes.len()));
            self.bytes.extend(text(mode, name)?);
        }
        Ok(())
    }

    unsafe fn allocate(mut self) -> Result<*mut u8, u32> {
        let block = memory::LocalAlloc(0x40, self.bytes.len()).cast::<u8>();
        if block.is_null() {
            return Err(OOM);
        }
        for (at, offset) in self.links {
            self.bytes[at..at + 8].copy_from_slice(&(block.add(offset) as usize).to_le_bytes());
        }
        std::ptr::copy_nonoverlapping(self.bytes.as_ptr(), block, self.bytes.len());
        ResultOwner::CredFree.register(block as usize);
        Ok(block)
    }
}

fn pointer(raw: &[u8], at: usize) -> *const u8 {
    usize::from_le_bytes(raw[at..at + 8].try_into().unwrap()) as *const u8
}

unsafe fn pack(mode: u32, info: *const u8) -> Result<Packed, u32> {
    if !(1..=3).contains(&mode) {
        return Err(INVALID);
    }
    let raw = guest::read::<HEADER>(info).map_err(|_| INVALID)?;
    let count = u32::from_le_bytes(raw[60..64].try_into().unwrap()) as usize;
    if count > MAX_TYPES {
        return Err(INVALID);
    }
    // Retail 5d4cb..5d51e puts the DWORD array *before* the seven strings.
    // Leave each absent pointer zero, including a zero-length type list.
    let mut bytes = vec![0; HEADER + count * 4];
    bytes[56..64].copy_from_slice(&raw[56..64]);
    let mut links = Vec::new();
    if count != 0 {
        let types = pointer(&raw, 64);
        for (i, slot) in bytes[HEADER..].chunks_exact_mut(4).enumerate() {
            slot.copy_from_slice(
                &guest::read::<4>(types.wrapping_add(i * 4)).map_err(|_| INVALID)?,
            );
        }
        links.push((64, HEADER));
    }
    let mut packed = Packed { bytes, links };
    for at in (0..56).step_by(8) {
        packed.append_text(mode, at, pointer(&raw, at))?;
    }
    Ok(packed)
}

fn writable(addr: usize, len: usize) -> bool {
    addr != 0 && memory::inaccessible(addr, len, true).is_none()
}

pub unsafe extern "win64" fn CredpConvertTargetInfo(
    mode: u32,
    info: *const u8,
    out: *mut *mut u8,
    size: *mut u32,
) -> u32 {
    let Some(result) = OutputSpan::capture(out as usize, 8, writable) else {
        return INVALID;
    };
    if !result.publish(None, || out.write_unaligned(null_mut())) {
        return INVALID;
    }
    let length = if size.is_null() {
        None
    } else {
        let Some(length) = OutputSpan::capture(size as usize, 4, writable) else {
            return INVALID;
        };
        if (size as usize) < (out as usize) + 8 && (out as usize) < (size as usize) + 4 {
            return INVALID;
        }
        Some(length)
    };
    let packed = match pack(mode, info) {
        Ok(value) => value,
        Err(code) => return code,
    };
    let bytes = packed.bytes.len() as u32;
    let block = match packed.allocate() {
        Ok(value) => value,
        Err(code) => return code,
    };
    if !result.publish(length.as_ref(), || {
        if !size.is_null() {
            size.write_unaligned(bytes);
        }
        out.write_unaligned(block);
    }) {
        memory::LocalFree(block.cast());
        return INVALID;
    }
    0
}

// 26100.863 1bb50 (size), 1c530 (allocation), 1bd0c (layout).
// For an empty blob the internal converter reads only the public 80 bytes,
// ignores BlobAction and zeroes the additional eight bytes in the result.
unsafe fn metadata(mode: u32, input: *const u8, copy_values: bool) -> Result<Packed, u32> {
    const INTERNAL: usize = 88;
    const ATTRIBUTE: usize = 24;
    const OVERFLOW: u32 = 534;
    if !(1..=3).contains(&mode) {
        return Err(INVALID);
    }
    let raw = guest::read::<80>(input).map_err(|_| INVALID)?;
    if raw[32..36] != [0; 4] {
        return Err(crate::types::err::ERROR_NOT_SUPPORTED);
    }
    let count = u32::from_le_bytes(raw[52..56].try_into().unwrap()) as usize;
    if count > (u32::MAX as usize - INTERNAL) / ATTRIBUTE {
        return Err(OVERFLOW);
    }
    if count > 64 {
        return Err(INVALID);
    }
    let mut bytes = vec![0; INTERNAL + count * ATTRIBUTE];
    for at in [0, 24, 48] {
        bytes[at..at + 8].copy_from_slice(&raw[at..at + 8]);
    }
    let mut links = Vec::new();
    let mut keywords = Vec::with_capacity(count);
    if count != 0 {
        links.push((56, INTERNAL));
    }
    for i in 0..count {
        let at = INTERNAL + i * ATTRIBUTE;
        let attr = guest::read::<ATTRIBUTE>(pointer(&raw, 56).wrapping_add(i * ATTRIBUTE))
            .map_err(|_| INVALID)?;
        let len = u32::from_le_bytes(attr[12..16].try_into().unwrap()) as usize;
        if len > 256 {
            return Err(INVALID);
        }
        bytes[at + 8..at + 16].copy_from_slice(&attr[8..16]);
        keywords.push((at, pointer(&attr, 0)));
        if len != 0 {
            let start = bytes.len();
            links.push((at + 16, start));
            bytes.resize(start + len.next_multiple_of(8), 0);
            if copy_values {
                let src = pointer(&attr, 16);
                if !memory::guest_io_accessible(src as usize, len, false) {
                    return Err(INVALID);
                }
                memory::read_guest_io_bytes(src, &mut bytes[start..start + len])
                    .map_err(|_| INVALID)?;
            }
        }
    }
    let mut packed = Packed { bytes, links };
    for at in [8, 16, 64, 72] {
        packed.append_text(mode, at, pointer(&raw, at))?;
    }
    for (at, name) in keywords {
        packed.append_text(mode, at, name)?;
    }
    packed
        .bytes
        .resize(packed.bytes.len().next_multiple_of(8), 0);
    Ok(packed)
}

pub unsafe extern "win64" fn CredpConvertOneCredentialSize(mode: u32, input: *const u8) -> u32 {
    metadata(mode, input, false).map_or(0, |p| p.bytes.len() as u32)
}

pub unsafe extern "win64" fn CredpConvertCredential(
    mode: u32,
    _blob_action: u32,
    input: *const u8,
    out: *mut *mut u8,
) -> u32 {
    let Some(result) = OutputSpan::capture(out as usize, 8, writable) else {
        return INVALID;
    };
    let packed = match metadata(mode, input, true) {
        Ok(value) => value,
        Err(code) => return code,
    };
    let block = match packed.allocate() {
        Ok(value) => value,
        Err(code) => {
            result.publish(None, || out.write_unaligned(null_mut()));
            return code;
        }
    };
    if !result.publish(None, || out.write_unaligned(block)) {
        memory::LocalFree(block.cast());
        return INVALID;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_copy_keeps_empty_strings_distinct_from_null_and_preserves_code_units() {
        unsafe {
            let units = [0xd800u16, 0];
            let mut input = [0u8; HEADER];
            let p = units.as_ptr() as usize;
            input[..8].copy_from_slice(&p.to_le_bytes());
            input[48..56].copy_from_slice(&(p + 2).to_le_bytes());
            let mut output = null_mut();
            let mut size = 0;
            assert_eq!(
                CredpConvertTargetInfo(3, input.as_ptr(), &mut output, &mut size),
                0
            );
            assert_eq!(size, 78);
            assert_eq!(output.cast::<*mut u8>().read_unaligned(), output.add(72));
            assert_eq!(output.add(8).cast::<usize>().read_unaligned(), 0);
            assert_eq!(
                output.add(48).cast::<*mut u8>().read_unaligned(),
                output.add(76)
            );
            assert_eq!(output.add(72).cast::<u16>().read_unaligned(), 0xd800);
            assert!(memory::LocalFree(output.cast()).is_null());
            assert!(!ResultOwner::CredFree.owns(output as usize));
            assert_eq!(
                CredpConvertTargetInfo(0, input.as_ptr(), &mut output, &mut size),
                INVALID
            );
            assert!(output.is_null());
        }
    }

    #[test]
    fn metadata_size_does_not_read_attribute_values_or_internal_extension() {
        unsafe {
            let mut attr = [0u8; 24];
            attr[12] = 5;
            let mut input = [0u8; 80];
            input[52] = 1;
            input[56..64].copy_from_slice(&(attr.as_ptr() as usize).to_le_bytes());
            let mut out = null_mut();
            assert_eq!(CredpConvertOneCredentialSize(3, input.as_ptr()), 120);
            assert_eq!(
                CredpConvertCredential(3, 0, input.as_ptr(), &mut out),
                INVALID
            );
            attr[12] = 0;
            input[56..64].copy_from_slice(&(attr.as_ptr() as usize).to_le_bytes());
            assert_eq!(CredpConvertCredential(3, 0, input.as_ptr(), &mut out), 0);
            assert_eq!(memory::LocalSize(out.cast()), 112);
            crate::advapi32::CredFree(out.cast());
            assert!(!ResultOwner::CredFree.owns(out as usize));
        }
    }

    #[test]
    fn direct_heap_operations_preserve_ownership_only_on_failure() {
        unsafe {
            let mut out = null_mut();
            let input = [0u8; 80];
            let heap = crate::heap::process_heap();
            assert_eq!(CredpConvertCredential(3, 0, input.as_ptr(), &mut out), 0);
            let addr = out as usize;
            assert!(memory::HeapReAlloc(heap, crate::heap::HEAP_REALLOC_IN_PLACE_ONLY, out.cast(), 1024).is_null());
            assert!(ResultOwner::CredFree.owns(addr));
            crate::advapi32::CredFree(out.cast());
            assert!(!ResultOwner::CredFree.owns(addr));

            assert_eq!(CredpConvertCredential(3, 0, input.as_ptr(), &mut out), 0);
            let watch = crate::heap::OutputWatch::new(out as usize + 1, 8).unwrap();
            assert_ne!(memory::HeapFree(heap, 0, out.cast()), 0);
            assert!(!ResultOwner::CredFree.owns(out as usize));
            assert!(watch.with_live(|| ()).is_none());
        }
    }

    #[test]
    fn cred_free_cannot_retire_reallocated_or_unrelated_local_blocks() {
        unsafe {
            let mut out = null_mut();
            let input = [0u8; 80];
            assert_eq!(CredpConvertCredential(3, 0, input.as_ptr(), &mut out), 0);
            let shrunk = memory::LocalReAlloc(out.cast(), 24, 0);
            assert_eq!(shrunk, out.cast());
            crate::advapi32::CredFree(out.cast());
            assert_eq!(memory::LocalSize(shrunk), 24);
            assert!(memory::LocalFree(shrunk).is_null());
            let unrelated = memory::LocalAlloc(0, 88);
            crate::advapi32::CredFree(unrelated);
            assert_eq!(memory::LocalSize(unrelated), 88);
            assert!(memory::LocalFree(unrelated).is_null());
        }
    }
}
