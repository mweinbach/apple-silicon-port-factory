//! Long-term Exchange Store Object EntryIDs, MS-OXCDATA §2.2.4.3.
//! Wine 12.0-rc2 mapi32.spec and mapistub.spec reserve ordinal 73.
//! The SDK mapiutil.h declaration supplies the six Win64 parameters.
//! Conversion is local. This code neither loads a provider nor contacts
//! the server named in an identifier.

use super::*;
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};

const MAPI_E_INVALID_ENTRYID: HRESULT = 0x8004_0107u32 as i32;
const MAILBOX: [u8; 16] = [
    0x1b, 0x55, 0xfa, 0x20, 0xaa, 0x66, 0x11, 0xcd, 0x9b, 0xc8, 0x00, 0xaa, 0x00, 0x2f, 0xc4, 0x5a,
];
const PUBLIC: [u8; 16] = [
    0x1c, 0x83, 0x02, 0x10, 0xaa, 0x66, 0x11, 0xcd, 0x9b, 0xc8, 0x00, 0xaa, 0x00, 0x2f, 0xc4, 0x5a,
];
// Flags, provider UID, version, flag, zero-padded 14-byte DLL name.
const EMSMDB_HEADER: [u8; 36] = [
    0, 0, 0, 0, 0x38, 0xa1, 0xbb, 0x10, 0x05, 0xe5, 0x10, 0x1a, 0xa1, 0xbb, 0x08, 0x00, 0x2b, 0x2a,
    0x56, 0xc2, 0, 0, b'E', b'M', b'S', b'M', b'D', b'B', b'.', b'D', b'L', b'L', 0, 0, 0, 0,
];

fn check_provider(address: usize, wide: bool) -> Result<(), HRESULT> {
    let name = if wide {
        let raw = read_terminated_bytes::<2>(address, 32768).map_err(|_| E_INVALIDARG)?;
        let units = raw
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]));
        char::decode_utf16(units)
            .collect::<Result<String, _>>()
            .map_err(|_| E_INVALIDARG)?
            .into_bytes()
    } else {
        read_terminated_bytes::<1>(address, 32768).map_err(|_| E_INVALIDARG)?
    };
    if name.is_empty() {
        return Err(E_INVALIDARG);
    }
    if !name.eq_ignore_ascii_case(b"EMSMDB.DLL") {
        log::warn!("WrapStoreEntryID supports the MS-OXCDATA EMSMDB.DLL store header only");
        return Err(MAPI_E_NO_SUPPORT);
    }
    Ok(())
}

fn validate(original: &[u8]) -> Result<(), HRESULT> {
    if original.len() < 25 {
        return Err(MAPI_E_INVALID_ENTRYID);
    }
    if original[..4] != [0; 4] {
        log::warn!("WrapStoreEntryID cannot wrap short-term entry identifiers");
        return Err(MAPI_E_NO_SUPPORT);
    }
    let mailbox = if original[4..20] == MAILBOX {
        true
    } else if original[4..20] == PUBLIC {
        false
    } else {
        return Err(MAPI_E_INVALID_ENTRYID);
    };
    if original[20..24] != (if mailbox { 12u32 } else { 6u32 }).to_le_bytes() {
        return Err(MAPI_E_INVALID_ENTRYID);
    }
    let mut tail = &original[24..];
    // The wire format carries a server name and, for mailbox stores only,
    // the mailbox distinguished name. Preserve their original byte values.
    for _ in 0..if mailbox { 2 } else { 1 } {
        let Some(end) = tail.iter().position(|&b| b == 0) else {
            return Err(MAPI_E_INVALID_ENTRYID);
        };
        if end == 0 {
            return Err(MAPI_E_INVALID_ENTRYID);
        }
        tail = &tail[end + 1..];
    }
    if !tail.is_empty() {
        log::warn!("WrapStoreEntryID cannot encode provider-specific extension bytes");
        return Err(MAPI_E_NO_SUPPORT);
    }
    Ok(())
}

pub(crate) unsafe extern "win64" fn WrapStoreEntryID(
    flags: ULONG,
    provider: *const u8,
    original_size: ULONG,
    original: *const u8,
    size: *mut ULONG,
    result: *mut *mut u8,
) -> HRESULT {
    if result.is_null()
        || size.is_null()
        || inaccessible(size as usize, size_of::<ULONG>(), true).is_some()
        || inaccessible(result as usize, size_of::<*mut u8>(), true).is_some()
    {
        return MAPI_E_INVALID_PARAMETER;
    }
    result.write_unaligned(ptr::null_mut());
    size.write_unaligned(0);
    if provider.is_null() || original.is_null() || flags & !MAPI_UNICODE != 0 {
        return MAPI_E_INVALID_PARAMETER;
    }
    let Some(total) = original_size.checked_add(EMSMDB_HEADER.len() as u32) else {
        return MAPI_E_INVALID_ENTRYID;
    };
    if let Err(hr) = check_provider(provider as usize, flags & MAPI_UNICODE != 0) {
        return hr;
    }
    if original_size < 25
        || inaccessible(original as usize, original_size as usize, false).is_some()
    {
        return MAPI_E_INVALID_ENTRYID;
    }
    if let Err(hr) = validate(std::slice::from_raw_parts(original, original_size as usize)) {
        return hr;
    }
    let mut allocation = ptr::null_mut();
    let hr = MAPIAllocateBuffer(total, &mut allocation);
    if hr < 0 {
        return hr;
    }
    let out = allocation.cast::<u8>();
    ptr::copy_nonoverlapping(EMSMDB_HEADER.as_ptr(), out, EMSMDB_HEADER.len());
    ptr::copy_nonoverlapping(
        original,
        out.add(EMSMDB_HEADER.len()),
        original_size as usize,
    );
    size.write_unaligned(total);
    result.write_unaligned(out);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    type Wrap = unsafe extern "win64" fn(
        ULONG,
        *const u8,
        ULONG,
        *const u8,
        *mut ULONG,
        *mut *mut u8,
    ) -> HRESULT;

    #[test]
    fn long_term_public_and_mailbox_store_ids_are_mapi_owned() {
        let wrap: Wrap = WrapStoreEntryID;
        for dll in ["mapi32.dll", "mapistub.dll"] {
            assert_eq!(
                crate::lookup(dll, "WrapStoreEntryID@24"),
                Some(wrap as *const ())
            );
            assert_eq!(crate::lookup_ordinal(dll, 73), Some(wrap as *const ()));
            assert_eq!(crate::lookup(dll, "WrapStoreEntryID"), None);
        }
        unsafe {
            let mut name = vec![0u8; 1];
            for word in "EmsMdb.dll".encode_utf16().chain([0]) {
                name.extend(word.to_le_bytes());
            }
            for (uid, kind, tail, flags) in [
                (PUBLIC, 6u32, &b"Store\0"[..], 0),
                (
                    MAILBOX,
                    12u32,
                    &b"Store\0/o=Local/cn=Example\0"[..],
                    MAPI_UNICODE,
                ),
            ] {
                let mut src = vec![0; 5];
                src.extend(uid);
                src.extend(kind.to_le_bytes());
                src.extend(tail);
                let mut outputs = [0xa5u8; 15];
                let size = outputs.as_mut_ptr().add(1).cast::<u32>();
                let result = outputs.as_mut_ptr().add(6).cast::<*mut u8>();
                let provider = if flags != 0 {
                    name.as_ptr().add(1)
                } else {
                    b"emsmdb.dll\0".as_ptr()
                };
                assert_eq!(
                    wrap(
                        flags,
                        provider,
                        (src.len() - 1) as u32,
                        src.as_ptr().add(1),
                        size,
                        result
                    ),
                    S_OK
                );
                let n = size.read_unaligned() as usize;
                let p = result.read_unaligned();
                assert_eq!(n, 36 + src.len() - 1);
                let bytes = std::slice::from_raw_parts(p, n);
                assert_eq!(&bytes[..4], &[0; 4]);
                assert_eq!(&bytes[4..8], &[0x38, 0xa1, 0xbb, 0x10]);
                assert_eq!(&bytes[20..36], b"\0\0EMSMDB.DLL\0\0\0\0");
                assert_eq!(&bytes[36..], &src[1..]);
                assert_eq!((outputs[0], outputs[5], outputs[14]), (0xa5, 0xa5, 0xa5));
                assert_eq!(MAPIFreeBuffer(p.cast()), 0);
            }
        }
    }

    #[test]
    fn invalid_types_truncation_and_unverified_providers_are_rejected() {
        unsafe {
            let mut original = vec![0; 4];
            original.extend(PUBLIC);
            original.extend(6u32.to_le_bytes());
            original.extend(*b"S\0");
            let mut n = 1u32;
            let mut result = 1usize as *mut u8;
            let name = b"EMSMDB.DLL\0".as_ptr();
            for (provider, length, hr) in [
                (b"Other.DLL\0".as_ptr(), 26, MAPI_E_NO_SUPPORT),
                (name, 25, MAPI_E_INVALID_ENTRYID),
                (name, u32::MAX, MAPI_E_INVALID_ENTRYID),
            ] {
                assert_eq!(
                    WrapStoreEntryID(0, provider, length, original.as_ptr(), &mut n, &mut result),
                    hr
                );
                assert_eq!(n, 0);
                assert!(result.is_null());
            }
            original[20] = 12;
            assert_eq!(validate(&original), Err(MAPI_E_INVALID_ENTRYID));
            original[20] = 6;
            original[0] = 0x80;
            assert_eq!(validate(&original), Err(MAPI_E_NO_SUPPORT));
            original[0] = 0;
            original.push(1);
            assert_eq!(validate(&original), Err(MAPI_E_NO_SUPPORT));
        }
    }
}
