//! IStream_ReadStr and IStream_WriteStr. SDK signatures from Shlwapi.h.
//! The compatible wire format documented in Microsoft's WIL com.h,
//! stream_read_string_nothrow and stream_write_string_nothrow, uses a WORD
//! count of UTF-16 units followed by the payload without a terminator.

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
}
