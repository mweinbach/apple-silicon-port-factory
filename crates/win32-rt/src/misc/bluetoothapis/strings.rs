//! SDP LanguageBaseAttributeIDList and text conversion. The language ID is
//! two network-order ISO 639 letters. The encoding is an IANA MIBenum, not
//! a Windows code page (Bluetooth Core, Vol. 3, Part B, section 5.1.7).
//!
//! See Microsoft Learn BluetoothSdpGetString and SDP_STRING_TYPE_DATA,
//! and https://www.iana.org/assignments/character-sets/character-sets.xhtml.

use super::*;
use crate::kernel32::string::{mb_to_wide, GetLocaleInfoW, GetThreadLocale};

const LANGUAGE_BASE_ATTRIBUTE_ID_LIST: u16 = 6;
const LOCALE_SISO639LANGNAME: u32 = 0x59;
const MB_ERR_INVALID_CHARS: u32 = 8;

unsafe fn thread_language() -> Option<u16> {
    let mut iso = [0u16; 4];
    if GetLocaleInfoW(
        GetThreadLocale(),
        LOCALE_SISO639LANGNAME,
        iso.as_mut_ptr(),
        4,
    ) != 3
    {
        return None;
    }
    Some(u16::from_be_bytes([
        u8::try_from(iso[0]).ok()?,
        u8::try_from(iso[1]).ok()?,
    ]))
}

pub(super) unsafe fn language_base(record: *const u8, length: u32) -> Result<(u16, u16), DWORD> {
    let mut list = SdpElementData {
        type_: 0,
        specific_type: 0,
        data: [0; 16],
    };
    let status =
        BluetoothSdpGetAttributeValue(record, length, LANGUAGE_BASE_ATTRIBUTE_ID_LIST, &mut list);
    match status {
        // A record with no language list uses the primary UTF-8 string range.
        ERROR_FILE_NOT_FOUND => return Ok((0x0100, 106)),
        ERROR_SUCCESS if list.type_ == SDP_TYPE_SEQUENCE => (),
        _ => return Err(ERROR_INVALID_PARAMETER),
    }
    let sequence = usize::from_ne_bytes(list.data[..8].try_into().unwrap()) as *const u8;
    let size = u32::from_ne_bytes(list.data[8..12].try_into().unwrap());
    let mut cursor = ptr::null_mut();
    let mut selected = None;
    let wanted = thread_language();
    loop {
        let mut triple = [0u16; 3];
        for (index, value) in triple.iter_mut().enumerate() {
            let mut element = SdpElementData {
                type_: 0,
                specific_type: 0,
                data: [0; 16],
            };
            let status =
                BluetoothSdpGetContainerElementData(sequence, size, &mut cursor, &mut element);
            if status == ERROR_NO_MORE_ITEMS && index == 0 {
                return selected.ok_or(ERROR_INVALID_PARAMETER);
            }
            if status != ERROR_SUCCESS
                || element.type_ != SDP_TYPE_UINT
                || element.specific_type != SDP_ST_UINT16
            {
                return Err(ERROR_INVALID_PARAMETER);
            }
            *value = u16::from_ne_bytes([element.data[0], element.data[1]]);
        }
        let [language, mib, base] = triple;
        if selected.is_none() || Some(language) == wanted {
            selected = Some((base, mib));
        }
    }
}

pub(super) unsafe fn decode(bytes: &[u8], mib: u16) -> Result<Vec<u16>, DWORD> {
    let mut wide = match mib {
        3 if bytes.is_ascii() => bytes.iter().map(|&b| u16::from(b)).collect(),
        4 => bytes.iter().map(|&b| u16::from(b)).collect(),
        106 => std::str::from_utf8(bytes)
            .map_err(|_| ERROR_INVALID_DATA)?
            .encode_utf16()
            .collect(),
        1013..=1015 => {
            // RFC 2781: UTF-16 without a byte order mark defaults to big-endian.
            let (little_endian, content) = match (mib, bytes) {
                (1015, [0xfe, 0xff, rest @ ..]) => (false, rest),
                (1015, [0xff, 0xfe, rest @ ..]) => (true, rest),
                _ => (mib == 1014, bytes),
            };
            if content.len() % 2 != 0 {
                return Err(ERROR_INVALID_DATA);
            }
            let units: Vec<u16> = content
                .chunks_exact(2)
                .map(|chunk| {
                    let pair = [chunk[0], chunk[1]];
                    if little_endian {
                        u16::from_le_bytes(pair)
                    } else {
                        u16::from_be_bytes(pair)
                    }
                })
                .collect();
            if char::decode_utf16(units.iter().copied()).any(|c| c.is_err()) {
                return Err(ERROR_INVALID_DATA);
            }
            units
        }
        _ => {
            let cp = match mib {
                5..=12 => 28591 + u32::from(mib - 4),
                17 => 932,
                2026 => 950,
                2250..=2258 => u32::from(mib) - 1000,
                _ => return Err(ERROR_INVALID_DATA),
            };
            mb_to_wide(cp, MB_ERR_INVALID_CHARS, bytes).map_err(|_| ERROR_INVALID_DATA)?
        }
    };
    if wide.last() != Some(&0) {
        wide.push(0);
    }
    Ok(wide)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::string::SetThreadLocale;

    #[test]
    fn sdp_text_uses_thread_language_and_iana_encoding_and_measures_in_characters() {
        // Two language triples, French ISO-8859-1 and English UTF-8, followed by names.
        let mut record = vec![
            0x35, 0, 0x09, 0, 6, 0x35, 18, 0x09, b'f', b'r', 0x09, 0, 4, 0x09, 1, 0, 0x09, b'e',
            b'n', 0x09, 0, 106, 0x09, 2, 0, 0x09, 1, 0, 0x25, 4, b'C', b'a', b'f', 0xe9, 0x09, 2,
            0, 0x25, 5, b'X', 0xf0, 0x9f, 0x8e, 0xae,
        ];
        record[1] = (record.len() - 2) as u8;
        unsafe {
            let old = GetThreadLocale();
            let mut raw = [0xa5u8; 16];
            let out = raw.as_mut_ptr().add(1).cast::<u16>();
            let mut count_raw = [0x5au8; 6];
            let count = count_raw.as_mut_ptr().add(1).cast::<u32>();
            let get = |data, dest| {
                BluetoothSdpGetString(record.as_ptr(), record.len() as u32, data, 0, dest, count)
            };
            assert_eq!(SetThreadLocale(0x0409), TRUE);
            let probe = get(ptr::null(), ptr::null_mut());
            let needed = ptr::read_unaligned(count);
            ptr::write_unaligned(count, 3);
            let short = get(ptr::null(), out);
            let untouched = raw;
            let full = get(ptr::null(), out);
            SetThreadLocale(old);
            assert_eq!(
                (probe, needed, short, full),
                (ERROR_MORE_DATA, 4, ERROR_MORE_DATA, ERROR_SUCCESS)
            );
            assert_eq!(untouched, [0xa5; 16]);
            assert_eq!(
                (raw[0], raw[9], count_raw[0], count_raw[5]),
                (0xa5, 0xa5, 0x5a, 0x5a)
            );
            assert_eq!(
                ptr::read_unaligned(out.cast::<[u16; 4]>()),
                [0x58, 0xd83c, 0xdfae, 0]
            );

            let mut data = SdpStringTypeData {
                encoding: 0,
                mibe_num: 4,
                attribute_id: 0x0100,
            };
            ptr::write_unaligned(count, 7);
            assert_eq!(get(&data, out), ERROR_SUCCESS);
            assert_eq!(ptr::read_unaligned(count), 5);
            assert_eq!(
                ptr::read_unaligned(out.cast::<[u16; 5]>()),
                [0x43, 0x61, 0x66, 0xe9, 0]
            );
            data.mibe_num = 106;
            assert_eq!(get(&data, out), ERROR_INVALID_DATA);
            data.mibe_num = 0xffff;
            assert_eq!(get(&data, out), ERROR_INVALID_DATA);
            data.attribute_id = 0xffff;
            assert_eq!(
                BluetoothSdpGetString(record.as_ptr(), record.len() as u32, &data, 1, out, count),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(decode(&[0xff, 0xfe, b'A', 0, 0, 0], 1015), Ok(vec![65, 0]));
            assert_eq!(decode(&[0xd8, 0], 1013), Err(ERROR_INVALID_DATA));
            assert_eq!(decode(&[0x41], 1014), Err(ERROR_INVALID_DATA));
            assert_eq!(decode(&[0xff], 3), Err(ERROR_INVALID_DATA));
        }
    }

    #[test]
    fn container_cursor_cannot_escape_declared_sequence_or_read_a_partial_element() {
        unsafe {
            // The second uint8 is a sibling, outside the first container.
            let data = [0x35u8, 2, 8, 7, 8, 9];
            let mut cursor = ptr::null_mut();
            let mut element = SdpElementData {
                type_: 0,
                specific_type: 0,
                data: [0; 16],
            };
            let wrapped = (usize::MAX - 1) as *const u8;
            assert_eq!(
                BluetoothSdpGetElementData(wrapped, 3, &mut element),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                BluetoothSdpGetContainerElementData(wrapped, 3, &mut cursor, &mut element),
                ERROR_INVALID_PARAMETER
            );
            assert!(cursor.is_null());
            assert_eq!(
                BluetoothSdpGetElementData(data.as_ptr(), 6, wrapped.cast_mut().cast()),
                ERROR_INVALID_PARAMETER
            );
            let next = |handle, out| {
                BluetoothSdpGetContainerElementData(data.as_ptr(), data.len() as u32, handle, out)
            };
            assert_eq!(next(&mut cursor, &mut element), ERROR_SUCCESS);
            assert_eq!(element.data[0], 7);
            assert_eq!(cursor as usize, data.as_ptr().add(4) as usize);
            assert_eq!(next(&mut cursor, &mut element), ERROR_NO_MORE_ITEMS);
            assert_eq!(element.data[0], 7);
            for invalid in [0, 1, 5, 6] {
                cursor = data.as_ptr().add(invalid) as HANDLE;
                assert_eq!(next(&mut cursor, &mut element), ERROR_INVALID_PARAMETER);
                assert_eq!(cursor as usize, data.as_ptr().add(invalid) as usize);
            }
            let short = [0x35u8, 3, 8, 7, 9, 0, 1];
            cursor = ptr::null_mut();
            assert_eq!(
                BluetoothSdpGetContainerElementData(short.as_ptr(), 7, &mut cursor, &mut element),
                ERROR_SUCCESS
            );
            assert_eq!(
                BluetoothSdpGetContainerElementData(short.as_ptr(), 7, &mut cursor, &mut element),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(cursor as usize, short.as_ptr().add(4) as usize);
        }
    }
}
