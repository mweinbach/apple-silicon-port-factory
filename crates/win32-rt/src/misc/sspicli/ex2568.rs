//! SSPI client 10.0.26100.712 AMD64. The public wrapper (13800) zeros R9
//! and jumps to eeb0. The EX2 branch (eef3..ef84) copies a self-relative
//! record into LocalAlloc(LPTR, cb + 2) and optionally publishes cb.
//! Support only contiguous Unicode metadata without packed credentials.
use crate::heap::{OutputSpan, ResultOwner};
use crate::kernel32::{guest::RecordInput, memory};
use std::ffi::c_void;
use std::ptr::null_mut;

const HEADER: usize = 48;
const MAX_BYTES: usize = 0xfff7;
// Status conversion at 8030: STATUS_INVALID_PARAMETER -> 8123,
// STATUS_NO_MEMORY -> 8119.
const INVALID_TOKEN: i32 = 0x8009_0308u32 as i32;
const NO_MEMORY: i32 = 0x8009_0300u32 as i32;
const UNSUPPORTED: i32 = 0x8009_0302u32 as i32;
const BAD_OUTPUT: i32 = 0x8009_035du32 as i32;

fn metadata_header(header: &[u8; HEADER], len: usize) -> Result<(), i32> {
    let word = |i| u16::from_le_bytes([header[i], header[i + 1]]) as usize;
    let dword = |i| word(i) | (word(i + 2) << 16);
    match dword(0) {
        0x201 => {}
        0x200 => return Err(UNSUPPORTED),
        _ => return Err(INVALID_TOKEN),
    }
    // SspiValidateAuthIdentity (fab0..fc01). Do not inspect a packed
    // field or read any payload until the entire header is accepted.
    let size = dword(8);
    if word(4) < HEADER || size < word(4) || size > len || size > MAX_BYTES {
        return Err(INVALID_TOKEN);
    }
    for i in [12, 20, 28, 40] {
        if dword(i) + word(i + 4) > size {
            return Err(INVALID_TOKEN);
        }
    }
    if (dword(28) == 0 && word(32) != 0) || (dword(28) != 0 && word(32) < 28) {
        return Err(INVALID_TOKEN);
    }
    if dword(28) != 0 || !matches!(dword(36), 2 | 6) || word(4) != HEADER || size != len {
        return Err(UNSUPPORTED);
    }
    let mut end = HEADER;
    for i in [12, 20, 40] {
        let (offset, bytes) = (dword(i), word(i + 4));
        if offset == 0 && bytes == 0 {
            continue;
        }
        if offset < HEADER || bytes % 2 != 0 {
            return Err(INVALID_TOKEN);
        }
        if offset != end {
            return Err(UNSUPPORTED);
        }
        end += bytes;
    }
    if end != len {
        return Err(UNSUPPORTED);
    }
    Ok(())
}

fn writable(addr: usize, len: usize) -> bool {
    // Publish both slots together. Never write directly to a rearmable
    // write-watch page or to a staged host subpage.
    addr > u16::MAX as usize
        && !memory::write_watch_allocation(addr)
        && !memory::needs_io_write_staging(addr, len)
        && memory::inaccessible(addr, len, true).is_none()
}

pub unsafe extern "win64" fn SspiUnmarshalAuthIdentityInternal(
    len: u32,
    src: *const u8,
    out: *mut *mut c_void,
    copied: *mut u32,
) -> i32 {
    if crate::shadow::heap_on() {
        return UNSUPPORTED;
    }
    let Some(result) = OutputSpan::capture(out as usize, 8, writable) else {
        return BAD_OUTPUT;
    };
    if !result.publish(None, || out.write_unaligned(null_mut())) {
        return BAD_OUTPUT;
    }
    let size_out = if copied.is_null() {
        None
    } else {
        if (out as usize) < (copied as usize).saturating_add(4)
            && (copied as usize) < (out as usize).saturating_add(8)
        {
            return BAD_OUTPUT;
        }
        let Some(span) = OutputSpan::capture(copied as usize, 4, writable) else {
            return BAD_OUTPUT;
        };
        Some(span)
    };
    let size = len as usize;
    if !(HEADER..=MAX_BYTES).contains(&size) || src.is_null() {
        return INVALID_TOKEN;
    }
    let Some(input) = RecordInput::new(src as usize, HEADER) else {
        return INVALID_TOKEN;
    };
    let mut header = [0; HEADER];
    if !input.copy(src, &mut header) {
        return INVALID_TOKEN;
    }
    if let Err(status) = metadata_header(&header, size) {
        return status;
    }
    let mut bytes = vec![0; size];
    bytes[..HEADER].copy_from_slice(&header);
    if !input.copy(src.wrapping_add(HEADER), &mut bytes[HEADER..]) {
        return INVALID_TOKEN;
    }
    let block = memory::LocalAlloc(0x40, size + 2);
    if block.is_null() {
        return NO_MEMORY;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), block.cast(), size);
    ResultOwner::SspiIdentity.register_with_wipe(block as usize, size + 2);
    if !result.publish(size_out.as_ref(), || {
        out.write_unaligned(block);
        if !copied.is_null() {
            copied.write_unaligned(len);
        }
    }) {
        memory::free_local_result(block, ResultOwner::SspiIdentity);
        return BAD_OUTPUT;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::secur32::{SspiFreeAuthIdentity, SspiValidateAuthIdentity};

    fn sample() -> [u8; 50] {
        let mut bytes = [0; 50];
        bytes[..4].copy_from_slice(&0x201u32.to_le_bytes());
        bytes[4] = 48;
        bytes[8] = 50;
        bytes[12] = 48;
        bytes[16] = 2;
        bytes[36] = 2;
        bytes[48] = b'x';
        bytes
    }

    #[test]
    fn ex2_metadata_has_independent_lifetime_and_private_release_identity() {
        unsafe {
            let bytes = sample();
            let mut id = null_mut();
            for operation in 0..3 {
                let mut written = 0;
                assert_eq!(
                    SspiUnmarshalAuthIdentityInternal(50, bytes.as_ptr(), &mut id, &mut written),
                    0
                );
                assert_eq!(written, 50);
                assert_eq!(memory::LocalSize(id), 52);
                assert_eq!(SspiValidateAuthIdentity(id), 0);
                let addr = id as usize;
                assert!(ResultOwner::SspiIdentity.owns(addr));
                memory::free_local_result(id, ResultOwner::CredFree);
                assert!(ResultOwner::SspiIdentity.owns(addr));
                match operation {
                    0 => SspiFreeAuthIdentity(id),
                    1 => assert!(memory::LocalFree(id).is_null()),
                    _ => {
                        let changed = memory::LocalReAlloc(id, 90, 2);
                        assert!(!changed.is_null());
                        SspiFreeAuthIdentity(changed);
                        assert_eq!(memory::LocalSize(changed), 90);
                        assert!(memory::LocalFree(changed).is_null());
                    }
                }
                assert!(!ResultOwner::SspiIdentity.owns(addr));
            }
        }
    }

    #[test]
    fn malformed_and_unsupported_fields_leave_length_untouched() {
        for (offset, value, status) in [
            (12, u32::MAX, INVALID_TOKEN),
            (8, 49, INVALID_TOKEN),
            (32, 2, INVALID_TOKEN),
            (36, 0x12, UNSUPPORTED),
            (28, 48, INVALID_TOKEN),
        ] {
            let mut data = sample();
            data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            let mut len = 99;
            let mut out = 1usize as *mut c_void;
            unsafe {
                assert_eq!(
                    SspiUnmarshalAuthIdentityInternal(50, data.as_ptr(), &mut out, &mut len),
                    status
                );
            }
            assert!(out.is_null());
            assert_eq!(len, 99);
        }
    }
}
