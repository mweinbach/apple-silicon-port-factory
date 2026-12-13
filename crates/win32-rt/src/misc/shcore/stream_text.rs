//! IStream_ReadStr, IStream_WriteStr, IStream_ReadStrLong, and IStream_WriteStrLong.
//! SDK signatures for ReadStr/WriteStr from Shlwapi.h; wire format documented in
//! Microsoft's WIL com.h (`WORD` UTF-16 unit count, no terminator on wire).
//! `IStream_ReadStrLong` (SHCORE #107) and `IStream_WriteStrLong` (SHCORE #108)
//! use a 32-bit `UINT` UTF-16 unit count prefix (Airesoft / Geoff Chappell SHLWAPI
//! #644/#645 -> SHCORE #107/#108).

use super::{IStream_Read, IStream_Write};
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::misc::shell32::{accessible, checked_units};
use crate::types::*;
use std::ptr::null_mut;

unsafe fn check(stream: LPVOID, slot: usize) -> Result<(), HRESULT> {
    let object = stream.cast::<*const usize>();
    if !accessible(object, 1, false) {
        return Err(E_POINTER);
    }
    let table = object.read_unaligned();
    if !accessible(table, slot + 1, false) {
        return Err(E_POINTER);
    }
    if table.add(slot).read_unaligned() == 0 {
        return Err(E_NOTIMPL);
    }
    Ok(())
}

pub unsafe extern "win64" fn IStream_WriteStr(stream: LPVOID, text: LPCWSTR) -> HRESULT {
    if let Err(hr) = check(stream, 4) {
        return hr;
    }
    let units = if text.is_null() {
        Vec::new()
    } else {
        let Ok(units) = checked_units(text, 65536) else {
            return E_POINTER;
        };
        units
    };
    // Reject a nonrepresentable count before writing a partial header.
    let Ok(count) = u16::try_from(units.len()) else {
        return E_INVALIDARG;
    };
    let header = count.to_le();
    let hr = IStream_Write(stream, (&raw const header).cast(), 2);
    if hr < 0 || count == 0 {
        return hr;
    }
    IStream_Write(stream, units.as_ptr().cast(), u32::from(count) * 2)
}

pub unsafe extern "win64" fn IStream_ReadStr(stream: LPVOID, result: *mut LPWSTR) -> HRESULT {
    if !accessible(result, 1, true) {
        return E_POINTER;
    }
    result.write_unaligned(null_mut());
    if let Err(hr) = check(stream, 3) {
        return hr;
    }
    let mut header = 0u16;
    let hr = IStream_Read(stream, (&raw mut header).cast(), 2);
    if hr < 0 {
        return hr;
    }
    let count = usize::from(u16::from_le(header));
    let data = CoTaskMemAlloc((count + 1) * 2).cast::<u16>();
    if data.is_null() {
        return E_OUTOFMEMORY;
    }
    if count != 0 {
        let hr = IStream_Read(stream, data.cast(), (count * 2) as u32);
        if hr < 0 {
            CoTaskMemFree(data.cast());
            return hr;
        }
    }
    data.add(count).write_unaligned(0);
    result.write_unaligned(data);
    S_OK
}

// Cap long stream strings at 256M UTF-16 units (512 MiB) so `count * 2` fits
// in `IStream_Read`/`IStream_Write`'s 32-bit byte count without overflow.
const MAX_LONG_STR_UNITS: usize = 0x1000_0000;

pub(super) unsafe extern "win64" fn IStream_WriteStrLong(
    stream: LPVOID,
    text: LPCWSTR,
) -> HRESULT {
    if let Err(hr) = check(stream, 4) {
        return hr;
    }
    let units = if text.is_null() {
        Vec::new()
    } else {
        let Ok(units) = checked_units(text, MAX_LONG_STR_UNITS + 1) else {
            return E_POINTER;
        };
        units
    };
    if units.len() > MAX_LONG_STR_UNITS {
        return E_INVALIDARG;
    }
    let count = units.len() as u32;
    let header = count.to_le();
    let hr = IStream_Write(stream, (&raw const header).cast(), 4);
    if hr < 0 || count == 0 {
        return hr;
    }
    IStream_Write(stream, units.as_ptr().cast(), count * 2)
}

pub(super) unsafe extern "win64" fn IStream_ReadStrLong(
    stream: LPVOID,
    result: *mut LPWSTR,
) -> HRESULT {
    if !accessible(result, 1, true) {
        return E_POINTER;
    }
    result.write_unaligned(null_mut());
    if let Err(hr) = check(stream, 3) {
        return hr;
    }
    let mut header = 0u32;
    let hr = IStream_Read(stream, (&raw mut header).cast(), 4);
    if hr < 0 {
        return hr;
    }
    let count = u32::from_le(header) as usize;
    if count > MAX_LONG_STR_UNITS {
        return E_OUTOFMEMORY;
    }
    let Some(alloc_bytes) = count.checked_add(1).and_then(|n| n.checked_mul(2)) else {
        return E_OUTOFMEMORY;
    };
    let data = CoTaskMemAlloc(alloc_bytes).cast::<u16>();
    if data.is_null() {
        return E_OUTOFMEMORY;
    }
    if count != 0 {
        let hr = IStream_Read(stream, data.cast(), (count * 2) as u32);
        if hr < 0 {
            CoTaskMemFree(data.cast());
            return hr;
        }
    }
    data.add(count).write_unaligned(0);
    result.write_unaligned(data);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::ComPtr;
    use crate::misc::shcore::{IStream_Reset, IStream_Size};
    use crate::misc::shlwapi::SHCreateMemStream;
    use std::ptr::null;

    #[test]
    fn strings_store_utf16_counts_and_no_trailing_nul_on_wire() {
        unsafe {
            let stream = ComPtr::from_raw(SHCreateMemStream(null(), 0)).unwrap();
            let s = stream.as_ptr();
            let bytes = [0xaau8, 65, 0, 0x3d, 0xd8, 0x80, 0xde, 0, 0];
            assert_eq!(IStream_WriteStr(s, bytes.as_ptr().add(1).cast()), S_OK);
            assert_eq!(IStream_WriteStr(s, null()), S_OK);
            assert_eq!(IStream_Reset(s), S_OK);
            let mut wire = [0u8; 10];
            assert_eq!(IStream_Read(s, wire.as_mut_ptr().cast(), 10), S_OK);
            assert_eq!(wire, [3, 0, 65, 0, 0x3d, 0xd8, 0x80, 0xde, 0, 0]);
            assert_eq!(IStream_Reset(s), S_OK);
            let mut raw = [0xccu8; 10];
            let out = raw.as_mut_ptr().add(1).cast::<LPWSTR>();
            assert_eq!(IStream_ReadStr(s, out), S_OK);
            let text = out.read_unaligned();
            assert_eq!(
                text.cast::<[u16; 4]>().read_unaligned(),
                [65, 0xd83d, 0xde80, 0]
            );
            CoTaskMemFree(text.cast());
            assert_eq!(IStream_ReadStr(s, out), S_OK);
            let empty = out.read_unaligned();
            assert!(!empty.is_null());
            assert_eq!(empty.read_unaligned(), 0);
            CoTaskMemFree(empty.cast());
            assert_eq!((raw[0], raw[9]), (0xcc, 0xcc));
            assert!(IStream_ReadStr(s, out) < 0);
            assert!(out.read_unaligned().is_null());
        }
    }

    #[test]
    fn oversized_writes_are_atomic_and_short_reads_discard_the_result() {
        unsafe {
            let stream = ComPtr::from_raw(SHCreateMemStream([4u8, 0, 65, 0].as_ptr(), 4)).unwrap();
            let s = stream.as_ptr();
            let mut out = 1usize as LPWSTR;
            assert_eq!(IStream_ReadStr(s, null_mut()), E_POINTER);
            assert!(IStream_ReadStr(s, &mut out) < 0);
            assert!(out.is_null());
            assert_eq!(IStream_Reset(s), S_OK);
            let mut text = vec![66u16; 65537];
            text[65536] = 0;
            assert_eq!(IStream_WriteStr(s, text.as_ptr()), E_INVALIDARG);
            let mut size = 0;
            assert_eq!(IStream_Size(s, &mut size), S_OK);
            assert_eq!(size, 4);
            text[65535] = 0;
            assert_eq!(IStream_WriteStr(s, text.as_ptr()), S_OK);
            assert_eq!(IStream_Size(s, &mut size), S_OK);
            assert_eq!(size, 65536 * 2);
        }
    }

    #[test]
    fn long_strings_use_32bit_counts_and_handle_over_64k_units() {
        assert_eq!(
            crate::lookup_ordinal("shcore.dll", 107),
            Some(IStream_ReadStrLong as *const ())
        );
        assert_eq!(
            crate::lookup_ordinal("shcore.dll", 108),
            Some(IStream_WriteStrLong as *const ())
        );
        assert!(crate::lookup("shcore.dll", "IStream_ReadStrLong").is_none());
        assert!(crate::lookup("shcore.dll", "IStream_WriteStrLong").is_none());
        assert!(crate::lookup("shcore.dll", "#107").is_none());
        assert!(crate::lookup("shcore.dll", "#108").is_none());

        unsafe {
            let stream = ComPtr::from_raw(SHCreateMemStream(null(), 0)).unwrap();
            let s = stream.as_ptr();
            let unaligned = [0xaau8, b'H', 0, b'i', 0, 0, 0];
            assert_eq!(IStream_WriteStrLong(s, unaligned.as_ptr().add(1).cast()), S_OK);
            assert_eq!(IStream_WriteStrLong(s, null()), S_OK);
            assert_eq!(IStream_Reset(s), S_OK);

            let mut wire = [0u8; 12];
            assert_eq!(IStream_Read(s, wire.as_mut_ptr().cast(), 12), S_OK);
            assert_eq!(wire, [2, 0, 0, 0, b'H', 0, b'i', 0, 0, 0, 0, 0]);
            assert_eq!(IStream_Reset(s), S_OK);

            let mut raw = [0xbbu8; 10];
            let out = raw.as_mut_ptr().add(1).cast::<LPWSTR>();
            assert_eq!(IStream_ReadStrLong(s, out), S_OK);
            let text = out.read_unaligned();
            assert_eq!(text.cast::<[u16; 3]>().read_unaligned(), [b'H' as u16, b'i' as u16, 0]);
            CoTaskMemFree(text.cast());

            assert_eq!(IStream_ReadStrLong(s, out), S_OK);
            let empty = out.read_unaligned();
            assert!(!empty.is_null() && empty.read_unaligned() == 0);
            CoTaskMemFree(empty.cast());
            assert_eq!((raw[0], raw[9]), (0xbb, 0xbb));
            assert!(IStream_ReadStrLong(s, out) < 0);
            assert!(out.read_unaligned().is_null());

            // Verify strings exceeding 16-bit IStream_WriteStr limit (65536 units).
            let long_stream = ComPtr::from_raw(SHCreateMemStream(null(), 0)).unwrap();
            let ls = long_stream.as_ptr();
            let mut big = vec![b'Z' as u16; 66001];
            big[66000] = 0;
            assert_eq!(IStream_WriteStrLong(ls, big.as_ptr()), S_OK);
            assert_eq!(IStream_Reset(ls), S_OK);
            let mut big_out = null_mut();
            assert_eq!(IStream_ReadStrLong(ls, &mut big_out), S_OK);
            assert_eq!(std::slice::from_raw_parts(big_out, 66001), &big[..]);
            CoTaskMemFree(big_out.cast());

            // Truncated payload and huge count fail cleanly without leaking.
            let trunc = ComPtr::from_raw(SHCreateMemStream([4u8, 0, 0, 0, b'A', 0].as_ptr(), 6)).unwrap();
            let mut out_ptr = 1usize as LPWSTR;
            assert_eq!(IStream_ReadStrLong(trunc.as_ptr(), null_mut()), E_POINTER);
            assert!(IStream_ReadStrLong(trunc.as_ptr(), &mut out_ptr) < 0);
            assert!(out_ptr.is_null());

            let huge = ComPtr::from_raw(SHCreateMemStream([0xffu8, 0xff, 0xff, 0xff].as_ptr(), 4)).unwrap();
            assert_eq!(IStream_ReadStrLong(huge.as_ptr(), &mut out_ptr), E_OUTOFMEMORY);
            assert!(out_ptr.is_null());
        }
    }
}
