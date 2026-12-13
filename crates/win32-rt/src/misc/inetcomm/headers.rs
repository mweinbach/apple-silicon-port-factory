//! MIME encoded-word support. The function signatures and RFC1522INFO layout
//! follow Wine 12.0-rc2 include/mimeole.idl, Copyright 2007 Robert Shearman
//! for CodeWeavers, LGPL-2.1-or-later. The wire grammar is RFC 2047 §§2–6.
//! Microsoft Learn's IMimeInternational EncodeHeader and DecodeHeader specify
//! the override charset, defaults, allocator and in/out information fields.

use super::*;
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::kernel32::string::{mb_to_wide, wide_to_mb};
use crate::misc::webservices::xml::{base64_decode, base64_encode};
use crate::types::{err, E_FAIL};

const MIME_E_CHARSET_TRANSLATE: HRESULT = 0x800cce0au32 as HRESULT;

#[repr(C)]
pub struct Rfc1522Info {
    pub allowed: BOOL,
    pub used: BOOL,
    pub allow_8bit: BOOL,
    pub charset: HCHARSET,
}

#[derive(Clone, Copy)]
struct Charset {
    handle: HCHARSET,
    name: &'static str,
    internet: u32,
    windows: u32,
}

fn lookup(handle: HCHARSET) -> Result<Charset, HRESULT> {
    let state = charset_state().lock().unwrap_or_else(|e| e.into_inner());
    let handle = if handle.is_null() {
        state.default_handle as HCHARSET
    } else {
        handle
    };
    let info = state.get_info(handle).ok_or(MIME_E_INVALID_HANDLE)?;
    let entry = BUILTIN_CHARSETS
        .iter()
        .find(|c| c.cpi_internet == info.cpiInternet)
        .ok_or(E_FAIL)?;
    Ok(Charset {
        handle,
        name: entry.name,
        internet: entry.cpi_internet,
        // A narrow Windows string cannot be a byte sequence of UTF-16.
        windows: if entry.cpi_windows == 1200 {
            65001
        } else {
            entry.cpi_windows
        },
    })
}

fn named(label: &str) -> Result<Charset, HRESULT> {
    let handle = charset_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .find_by_name(label)
        .ok_or(E_FAIL)?;
    lookup(handle)
}

pub(super) fn decode_text(bytes: &[u8], cp: u32) -> Result<String, HRESULT> {
    let value = match cp {
        65001 => std::str::from_utf8(bytes)
            .map_err(|_| MIME_E_CHARSET_TRANSLATE)?
            .to_owned(),
        28591 => bytes.iter().copied().map(char::from).collect(),
        20127 if !bytes.is_ascii() => return Err(MIME_E_CHARSET_TRANSLATE),
        20127 => String::from_utf8(bytes.to_vec()).map_err(|_| MIME_E_CHARSET_TRANSLATE)?,
        1200 | 1201 => {
            log::warn!("inetcomm header decoding does not support Internet code page {cp}");
            return Err(MIME_E_CHARSET_TRANSLATE);
        }
        _ => {
            // MB_ERR_INVALID_CHARS. Avoid a lossy substitution inside a word.
            let units =
                unsafe { mb_to_wide(cp, 8, bytes) }.map_err(|_| MIME_E_CHARSET_TRANSLATE)?;
            String::from_utf16(&units).map_err(|_| MIME_E_CHARSET_TRANSLATE)?
        }
    };
    Ok(value)
}

fn decode_bytes(bytes: &[u8], cp: u32) -> Result<String, HRESULT> {
    let value = decode_text(bytes, cp)?;
    if value.contains(['\0', '\r', '\n']) {
        return Err(E_INVALIDARG);
    }
    Ok(value)
}

fn encode_bytes(value: &str, cp: u32) -> Result<Vec<u8>, HRESULT> {
    if value.contains(['\0', '\r', '\n']) {
        return Err(E_INVALIDARG);
    }
    match cp {
        65001 => Ok(value.as_bytes().to_vec()),
        28591 => value
            .chars()
            .map(|c| u8::try_from(c as u32).map_err(|_| MIME_E_CHARSET_TRANSLATE))
            .collect(),
        20127 if value.is_ascii() => Ok(value.as_bytes().to_vec()),
        20127 => Err(MIME_E_CHARSET_TRANSLATE),
        1200 | 1201 => {
            log::warn!("inetcomm header encoding does not support Internet code page {cp}");
            Err(MIME_E_CHARSET_TRANSLATE)
        }
        _ => {
            let units: Vec<_> = value.encode_utf16().collect();
            let (bytes, replaced) =
                unsafe { wide_to_mb(cp, 0, &units, None) }.map_err(|_| MIME_E_CHARSET_TRANSLATE)?;
            if replaced || bytes.contains(&0) {
                return Err(MIME_E_CHARSET_TRANSLATE);
            }
            Ok(bytes)
        }
    }
}

fn encode_words(mut value: &str, charset: Charset) -> Result<String, HRESULT> {
    let mut output = String::new();
    // Each B-word must be self-contained, including any shift sequences.
    // Re-encode the selected scalar boundary instead of splitting raw bytes.
    let limit = (75 - charset.name.len() - 7) / 4 * 3;
    while !value.is_empty() {
        let mut end = if charset.internet == 65001 {
            // The byte count is exact for UTF-8. Avoid repeatedly encoding
            // a multi-byte prefix only to trim one scalar per iteration.
            let mut boundary = value.len().min(limit);
            while !value.is_char_boundary(boundary) {
                boundary -= 1;
            }
            boundary
        } else {
            value
                .char_indices()
                .nth(limit)
                .map_or(value.len(), |(i, _)| i)
        };
        let encoded = loop {
            let bytes = encode_bytes(&value[..end], charset.internet)?;
            if bytes.len() <= limit {
                break base64_encode(&bytes);
            }
            end = value[..end].char_indices().next_back().ok_or(E_FAIL)?.0;
            if end == 0 {
                return Err(MIME_E_CHARSET_TRANSLATE);
            }
        };
        if !output.is_empty() {
            output.push_str("\r\n ");
        }
        output.push_str("=?");
        output.push_str(charset.name);
        output.push_str("?B?");
        output.push_str(&encoded);
        output.push_str("?=");
        value = &value[end..];
    }
    Ok(output)
}

fn decode_q(encoded: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut bytes = encoded.iter().copied();
    while let Some(b) = bytes.next() {
        out.push(match b {
            b'_' => b' ',
            b'=' => {
                let hi = char::from(bytes.next()?).to_digit(16)?;
                let lo = char::from(bytes.next()?).to_digit(16)?;
                ((hi << 4) | lo) as u8
            }
            b'?' => return None,
            0x21..=0x7e => b,
            _ => return None,
        });
    }
    Some(out)
}

fn word(token: &[u8]) -> Option<(&str, Vec<u8>)> {
    if token.len() > 75 || !token.is_ascii() {
        return None;
    }
    let inner = std::str::from_utf8(token.strip_prefix(b"=?")?.strip_suffix(b"?=")?).ok()?;
    let mut parts = inner.splitn(3, '?');
    let charset = parts.next()?;
    let kind = parts.next()?;
    let data = parts.next()?;
    if charset.is_empty() || data.is_empty() {
        return None;
    }
    let bytes = if kind.eq_ignore_ascii_case("q") {
        decode_q(data.as_bytes())?
    } else if kind.eq_ignore_ascii_case("b") {
        let bytes = base64_decode(data).ok()?;
        if base64_encode(&bytes) != data {
            return None;
        }
        bytes
    } else {
        return None;
    };
    Some((charset, bytes))
}

fn unfolded(data: &[u8]) -> Result<Vec<u8>, HRESULT> {
    let mut bytes = data.iter().copied().peekable();
    let mut out = Vec::new();
    while let Some(byte) = bytes.next() {
        match byte {
            b'\r' if bytes.next() == Some(b'\n') && matches!(bytes.peek(), Some(b' ' | b'\t')) => {}
            b'\r' | b'\n' | 0 => return Err(E_INVALIDARG),
            _ => out.push(byte),
        }
    }
    Ok(out)
}

// Intentionally handle unstructured header values. Per RFC 2047 a malformed
// encoded-word remains visible as ordinary text. Adjacent valid encoded words
// discard intervening linear white space but preserve encoded spaces.
fn decode_header(input: &[u8], handle: HCHARSET) -> Result<(String, Option<Charset>), HRESULT> {
    let default = lookup(handle)?;
    let data = unfolded(input)?;
    let mut first = None;
    let mut prior_encoded = false;
    let mut offset = 0;
    let mut out = String::new();
    while offset < data.len() {
        let space = offset;
        while offset < data.len() && matches!(data[offset], b' ' | b'\t') {
            offset += 1;
        }
        let start = offset;
        while offset < data.len() && !matches!(data[offset], b' ' | b'\t') {
            offset += 1;
        }
        let token = &data[start..offset];
        let decoded = word(token);
        if !(prior_encoded && decoded.is_some()) {
            out.push_str(std::str::from_utf8(&data[space..start]).map_err(|_| E_INVALIDARG)?);
        }
        if let Some((label, bytes)) = decoded {
            let declared = named(label)?;
            let actual = if handle.is_null() { declared } else { default };
            out.push_str(&decode_bytes(&bytes, actual.internet)?);
            first.get_or_insert(declared);
            prior_encoded = true;
        } else {
            if !token.is_empty() {
                out.push_str(&decode_bytes(token, default.internet)?);
            }
            prior_encoded = false;
        }
    }
    Ok((out, first))
}

fn read_error(error: u32) -> HRESULT {
    if error == err::ERROR_NOT_ENOUGH_MEMORY {
        E_OUTOFMEMORY
    } else {
        E_INVALIDARG
    }
}

pub(super) fn read_raw(ptr: LPCSTR) -> Result<Vec<u8>, HRESULT> {
    read_terminated_bytes::<1>(ptr as usize, strings::DEFAULT_MAX_STR_LEN).map_err(read_error)
}

pub(super) fn decode_property(bytes: &[u8]) -> Result<String, HRESULT> {
    decode_header(bytes, ptr::null_mut()).map(|(text, _)| text)
}

pub(super) fn encode_property_as(
    text: &str,
    handle: HCHARSET,
    encoding: DWORD,
) -> Result<String, HRESULT> {
    if text.is_ascii() && encoding != 8 {
        if text.contains(['\r', '\n']) {
            return Err(E_INVALIDARG);
        }
        return Ok(text.to_owned());
    }
    encode_words(text, lookup(handle)?)
}

pub(super) unsafe fn owned_bytes(data: &[u8]) -> Result<LPSTR, HRESULT> {
    let buffer = CoTaskMemAlloc(data.len() + 1).cast::<u8>();
    if buffer.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    ptr::copy_nonoverlapping(data.as_ptr(), buffer, data.len());
    buffer.add(data.len()).write(0);
    Ok(buffer)
}

unsafe fn read_variant(data: *const PROPVARIANT_MINI, charset: Charset) -> Result<String, HRESULT> {
    if data.is_null() || inaccessible(data as usize, 24, false).is_some() {
        return Err(E_INVALIDARG);
    }
    let kind = ptr::addr_of!((*data).vt).read_unaligned();
    if !matches!(kind, VT_LPSTR | VT_LPWSTR) {
        return Err(E_INVALIDARG);
    }
    let address = ptr::addr_of!((*data).val_lo).read_unaligned() as usize;
    if kind == VT_LPWSTR {
        let bytes = read_terminated_bytes::<2>(address, strings::DEFAULT_MAX_STR_LEN)
            .map_err(read_error)?;
        let words: Vec<_> = bytes
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        String::from_utf16(&words).map_err(|_| MIME_E_CHARSET_TRANSLATE)
    } else {
        decode_bytes(&read_raw(address as LPCSTR)?, charset.windows)
    }
}

pub unsafe extern "win64" fn MimeOleEncodeHeader(
    handle: HCHARSET,
    input: *const PROPVARIANT_MINI,
    output: *mut LPSTR,
    info: *mut Rfc1522Info,
) -> HRESULT {
    if output.is_null()
        || inaccessible(output as usize, 8, true).is_some()
        || (!info.is_null() && inaccessible(info as usize, 12, true).is_some())
    {
        return E_INVALIDARG;
    }
    output.write_unaligned(ptr::null_mut());
    let charset = match lookup(handle) {
        Ok(cs) => cs,
        Err(hr) => return hr,
    };
    let value = match read_variant(input, charset) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    let allowed = info.is_null()
        || (ptr::addr_of!((*info).allowed).read_unaligned() != 0
            && ptr::addr_of!((*info).allow_8bit).read_unaligned() == 0);
    // MimeOLE always uses RFC 1522 for UTF-7/UTF-8, overriding both input flags.
    let use_words = !value.is_empty()
        && (matches!(charset.internet, 65000 | 65001) || (allowed && !value.is_ascii()));
    let encoded = if use_words {
        encode_words(&value, charset).map(String::into_bytes)
    } else {
        encode_bytes(&value, charset.internet)
    };
    let owned = match encoded.and_then(|v| owned_bytes(&v)) {
        Ok(owned) => owned,
        Err(hr) => return hr,
    };
    if !info.is_null() {
        ptr::addr_of_mut!((*info).used).write_unaligned(BOOL::from(use_words));
    }
    output.write_unaligned(owned);
    S_OK
}

pub unsafe extern "win64" fn MimeOleDecodeHeader(
    handle: HCHARSET,
    source: LPCSTR,
    output: *mut PROPVARIANT_MINI,
    info: *mut Rfc1522Info,
) -> HRESULT {
    if output.is_null()
        || inaccessible(output as usize, 24, true).is_some()
        || (!info.is_null() && inaccessible(info as usize, 24, true).is_some())
    {
        return E_INVALIDARG;
    }
    let requested = ptr::addr_of!((*output).vt).read_unaligned();
    if !matches!(requested, VT_LPSTR | VT_LPWSTR) {
        return E_INVALIDARG;
    }
    let (value, first) = match read_raw(source).and_then(|v| decode_header(&v, handle)) {
        Ok(result) => result,
        Err(hr) => return hr,
    };
    let owned = if requested == VT_LPWSTR {
        let p = alloc_cotask_wide(&value);
        if p.is_null() {
            return E_OUTOFMEMORY;
        }
        p as u64
    } else {
        let selected = if handle.is_null() {
            first.map_or(handle, |c| c.handle)
        } else {
            handle
        };
        let bytes = lookup(selected).and_then(|c| encode_bytes(&value, c.windows));
        match bytes.and_then(|v| owned_bytes(&v)) {
            Ok(p) => p as u64,
            Err(hr) => return hr,
        }
    };
    if !info.is_null() {
        ptr::addr_of_mut!((*info).used).write_unaligned(BOOL::from(first.is_some()));
        ptr::addr_of_mut!((*info).charset)
            .write_unaligned(first.map_or(ptr::null_mut(), |c| c.handle));
    }
    output.write_unaligned(PROPVARIANT_MINI {
        vt: requested,
        r1: 0,
        r2: 0,
        r3: 0,
        val_lo: owned,
        val_hi: 0,
    });
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variant(vt: u16, data: u64) -> PROPVARIANT_MINI {
        PROPVARIANT_MINI {
            vt,
            r1: 0,
            r2: 0,
            r3: 0,
            val_lo: data,
            val_hi: 0,
        }
    }

    #[test]
    fn mixed_words_obey_override_and_preserve_unencoded_whitespace() {
        let input = b"Re: =?ISO-8859-1?Q?caf=E9_?=\r\n =?utf-8?b?4piD?=  end";
        let (value, first) = decode_header(input, ptr::null_mut()).unwrap();
        assert_eq!(value, "Re: café \u{2603}  end");
        assert_eq!(first.unwrap().name, "iso-8859-1");
        let utf8 = named("utf-8").unwrap();
        let label = b"=?iso-8859-1?q?caf=C3=A9?=";
        let (value, first) = decode_header(label, utf8.handle).unwrap();
        assert_eq!(value, "café");
        assert_eq!(first.unwrap().name, "iso-8859-1");
        assert_ne!(
            named("windows-1252").unwrap().handle,
            named("iso-8859-1").unwrap().handle
        );
        for bad in [
            "=?utf-8?Q?x=GG?=",
            "=?utf-8?B?BAD=?=",
            "=?utf-8?Q?unclosed",
            "ordinary=?utf-8?Q?word?=",
        ] {
            let (plain, marker) = decode_header(bad.as_bytes(), ptr::null_mut()).unwrap();
            assert!(marker.is_none());
            assert_eq!(plain, bad);
        }
        assert_eq!(decode_property(b"=?none?Q?text?="), Err(E_FAIL));
        assert_eq!(
            decode_property(b"=?utf-8?Q?=FF?="),
            Err(MIME_E_CHARSET_TRANSLATE)
        );
        assert_eq!(decode_property(b"=?utf-8?Q?ok=00more?="), Err(E_INVALIDARG));
        assert_eq!(decode_property(b"a\r\nBcc: b"), Err(E_INVALIDARG));
        assert_eq!(decode_property(b"=?utf-8?Q?x=0D=0A?="), Err(E_INVALIDARG));
    }

    #[test]
    fn registered_encoder_splits_at_scalars_and_decoder_tracks_metadata() {
        unsafe {
            let encode: unsafe extern "win64" fn(
                HCHARSET,
                *const PROPVARIANT_MINI,
                *mut LPSTR,
                *mut Rfc1522Info,
            ) -> HRESULT =
                std::mem::transmute(crate::lookup("inetcomm.dll", "MimeOleEncodeHeader").unwrap());
            let decode: unsafe extern "win64" fn(
                HCHARSET,
                LPCSTR,
                *mut PROPVARIANT_MINI,
                *mut Rfc1522Info,
            ) -> HRESULT =
                std::mem::transmute(crate::lookup("inetcomm.dll", "MimeOleDecodeHeader").unwrap());
            let utf8 = named("utf-8").unwrap();
            let original = "Résumé \u{1f4e7} — test ".repeat(14);
            let source = strings::to_wide_z(&original);
            let v = variant(VT_LPWSTR, source.as_ptr() as u64);
            let mut info_raw = [0xabu8; 26];
            let info = info_raw.as_mut_ptr().add(1).cast::<Rfc1522Info>();
            assert_eq!(std::mem::size_of::<Rfc1522Info>(), 24);
            assert_eq!(std::mem::offset_of!(Rfc1522Info, charset), 16);
            ptr::addr_of_mut!((*info).allowed).write_unaligned(FALSE);
            ptr::addr_of_mut!((*info).allow_8bit).write_unaligned(TRUE);
            let mut encoded = ptr::null_mut();
            assert_eq!(
                encode(usize::MAX as HCHARSET, &v, &mut encoded, info),
                MIME_E_INVALID_HANDLE
            );
            assert!(encoded.is_null());
            assert_eq!(encode(utf8.handle, &v, &mut encoded, info), S_OK);
            assert_eq!(ptr::addr_of!((*info).used).read_unaligned(), TRUE);
            assert_eq!(&info_raw[13..25], &[0xab; 12]);
            let wire = strings::from_ansi(encoded);
            assert!(wire.contains("\r\n "));
            for token in wire.split("\r\n ") {
                assert!(token.len() <= 75);
                let (charset, bytes) = word(token.as_bytes()).unwrap();
                assert_eq!(charset, "utf-8");
                std::str::from_utf8(&bytes).unwrap();
            }
            let mut raw = [0xddu8; 26];
            let out = raw.as_mut_ptr().add(1).cast::<PROPVARIANT_MINI>();
            out.write_unaligned(variant(VT_LPWSTR, 0));
            assert_eq!(decode(ptr::null_mut(), encoded, out, info), S_OK);
            let output = out.read_unaligned();
            assert_eq!(output.vt, VT_LPWSTR);
            assert_eq!(strings::from_wide(output.val_lo as *const u16), original);
            CoTaskMemFree(output.val_lo as LPVOID);
            CoTaskMemFree(encoded.cast());
            assert_eq!(ptr::addr_of!((*info).charset).read_unaligned(), utf8.handle);
            assert_eq!(info_raw[0], 0xab);
            assert_eq!(info_raw[25], 0xab);
            assert_eq!(&info_raw[13..17], &[0xab; 4]);
            assert_eq!(raw[0], 0xdd);
            assert_eq!(raw[25], 0xdd);
            out.write_unaligned(variant(VT_UI4, 123));
            assert_eq!(
                decode(utf8.handle, b"text\0".as_ptr(), out, info),
                E_INVALIDARG
            );
            assert_eq!(out.read_unaligned().val_lo, 123);
        }
    }

    #[test]
    fn raw_eight_bit_and_encoded_property_paths_remain_distinct() {
        unsafe {
            let latin = named("latin1").unwrap();
            let wide = strings::to_wide_z("café");
            let mut info = Rfc1522Info {
                allowed: TRUE,
                used: TRUE,
                allow_8bit: TRUE,
                charset: ptr::null_mut(),
            };
            let mut encoded = ptr::null_mut();
            let input = variant(VT_LPWSTR, wide.as_ptr() as u64);
            assert_eq!(
                MimeOleEncodeHeader(latin.handle, &input, &mut encoded, &mut info),
                S_OK
            );
            assert_eq!(read_raw(encoded).unwrap(), b"caf\xe9");
            assert_eq!(info.used, FALSE);
            CoTaskMemFree(encoded.cast());
            info.allow_8bit = FALSE;
            assert_eq!(
                MimeOleEncodeHeader(latin.handle, &input, &mut encoded, &mut info),
                S_OK
            );
            assert!(strings::from_ansi(encoded).starts_with("=?iso-8859-1?B?"));
            assert_eq!(info.used, TRUE);
            let mut obj = ptr::null_mut();
            assert_eq!(MimeOleCreatePropertySet(ptr::null_mut(), &mut obj), S_OK);
            let name = b"Subject\0".as_ptr();
            assert_eq!(MimeOleSetPropA(obj, name, 1, encoded), S_OK);
            CoTaskMemFree(encoded.cast());
            let mut text = ptr::null_mut();
            assert_eq!(MimeOleGetPropW(obj, name, 0, &mut text), S_OK);
            assert_eq!(strings::from_wide(text), "café");
            CoTaskMemFree(text.cast());
            assert_eq!(MimeOleGetPropA(obj, name, 1, &mut encoded), S_OK);
            assert_eq!(
                decode_property(&read_raw(encoded).unwrap()).unwrap(),
                "café"
            );
            CoTaskMemFree(encoded.cast());
            assert_eq!(com_call_release(obj), 0);
            assert_eq!(
                MimeOleEncodeHeader(
                    named("utf-16").unwrap().handle,
                    &input,
                    &mut encoded,
                    &mut info
                ),
                MIME_E_CHARSET_TRANSLATE
            );
            assert!(encoded.is_null());
        }
    }
}
