//! RFC 2045 §§6.7–6.8 body transfer encodings. Unlike RFC 2047 Q-words,
//! a body preserves underscores and supports soft line breaks.

use super::*;
use crate::misc::webservices::xml::{base64_decode, base64_encode};

const IET_BASE64: DWORD = 1;
const IET_QP: DWORD = 3;
pub(super) const IET_CURRENT: DWORD = 10;
pub(super) const IET_UNKNOWN: DWORD = 11;

const TYPES: &[(DWORD, &str)] = &[
    (IET_BINARY, "binary"),
    (IET_BASE64, "base64"),
    (IET_QP, "quoted-printable"),
    (IET_7BIT, "7bit"),
    (IET_8BIT, "8bit"),
];

pub(super) fn from_header(text: &str) -> DWORD {
    let value = properties::without_comments(text);
    TYPES
        .iter()
        .find(|(_, name)| value.eq_ignore_ascii_case(name))
        .map_or(IET_UNKNOWN, |(id, _)| *id)
}

pub(super) fn label(id: DWORD) -> Option<&'static str> {
    TYPES
        .iter()
        .find(|(code, _)| *code == id)
        .map(|(_, name)| *name)
}

fn decode_base64(bytes: &[u8]) -> Result<Vec<u8>, HRESULT> {
    // RFC 2045 permits ignoring characters outside the Base64 alphabet,
    // not only line breaks. Keep padding in the final quartet only.
    let filtered: Vec<_> = bytes
        .iter()
        .copied()
        .filter(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
        .collect();
    let text = std::str::from_utf8(&filtered).map_err(|_| MIME_E_INVALID_ENCTYPE)?;
    let data = text.trim_end_matches('=');
    if data.contains('=') || text.len() - data.len() > 2 {
        return Err(MIME_E_INVALID_ENCTYPE);
    }
    base64_decode(text).map_err(|_| MIME_E_INVALID_ENCTYPE)
}

fn encode_base64(bytes: &[u8]) -> Result<Vec<u8>, HRESULT> {
    let mut out = Vec::new();
    let len = bytes.len().div_ceil(3) * 4 + bytes.len().div_ceil(57).saturating_sub(1) * 2;
    if len > ULONG::MAX as usize {
        return Err(E_OUTOFMEMORY);
    }
    out.try_reserve_exact(len).map_err(|_| E_OUTOFMEMORY)?;
    for line in bytes.chunks(57) {
        if !out.is_empty() {
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(base64_encode(line).as_bytes());
    }
    Ok(out)
}

fn decode_qp(mut bytes: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(bytes.len());
    while let Some((&byte, rest)) = bytes.split_first() {
        bytes = rest;
        if byte == b'=' {
            if let Some(after) = bytes.strip_prefix(b"\r\n") {
                bytes = after;
                continue;
            }
            if let [a, b, tail @ ..] = bytes {
                if let (Some(high), Some(low)) =
                    ((*a as char).to_digit(16), (*b as char).to_digit(16))
                {
                    result.push((high * 16 + low) as u8);
                    bytes = tail;
                    continue;
                }
            }
            // RFC 2045 §6.7 permits retaining malformed escapes literally.
        }
        result.push(byte);
    }
    result
}

fn encode_qp(mut bytes: &[u8]) -> Result<Vec<u8>, HRESULT> {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut result = Vec::new();
    let mut column = 0;
    while let Some((&byte, rest)) = bytes.split_first() {
        result.try_reserve(6).map_err(|_| E_OUTOFMEMORY)?;
        if let Some(after) = bytes.strip_prefix(b"\r\n") {
            result.extend_from_slice(b"\r\n");
            column = 0;
            bytes = after;
            continue;
        }
        let escape = match byte {
            b'\t' | b' ' => rest.is_empty() || rest.starts_with(b"\r\n"),
            33..=60 | 62..=126 => false,
            _ => true,
        };
        let width = if escape { 3 } else { 1 };
        // Reserve the last column of a wrapped line for '='.
        if column + width > 75 {
            result.extend_from_slice(b"=\r\n");
            column = 0;
        }
        if escape {
            result.extend_from_slice(&[b'=', HEX[(byte >> 4) as usize], HEX[(byte & 15) as usize]]);
        } else {
            result.push(byte);
        }
        if result.len() > ULONG::MAX as usize {
            return Err(E_OUTOFMEMORY);
        }
        column += width;
        bytes = rest;
    }
    Ok(result)
}

pub(super) fn convert<'a>(
    bytes: Cow<'a, [u8]>,
    current: DWORD,
    target: DWORD,
) -> Result<Cow<'a, [u8]>, HRESULT> {
    if current == target || target == IET_CURRENT {
        return Ok(bytes);
    }
    let decoded = match current {
        IET_BINARY | IET_7BIT | IET_8BIT | IET_UNKNOWN => bytes,
        IET_BASE64 => Cow::Owned(decode_base64(&bytes)?),
        IET_QP => Cow::Owned(decode_qp(&bytes)),
        _ => {
            log::warn!("inetcomm unsupported MIME transfer encoding {current}");
            return Err(MIME_E_INVALID_ENCTYPE);
        }
    };
    match target {
        IET_BINARY => Ok(decoded),
        IET_7BIT | IET_8BIT => {
            if (target == IET_7BIT && !decoded.is_ascii()) || decoded.contains(&0) {
                return Err(MIME_E_INVALID_ENCTYPE);
            }
            Ok(decoded)
        }
        IET_BASE64 => encode_base64(&decoded).map(Cow::Owned),
        IET_QP => encode_qp(&decoded).map(Cow::Owned),
        _ => {
            log::warn!("inetcomm unsupported requested transfer encoding {target}");
            Err(MIME_E_INVALID_ENCTYPE)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime_line_wrapping_and_binary_bytes_round_trip() {
        let input: Vec<u8> = (0u8..=255)
            .chain(b"line \r\nends\t".iter().copied())
            .collect();
        for encoding in [IET_BASE64, IET_QP] {
            let output = convert(Cow::Borrowed(&input), IET_BINARY, encoding).unwrap();
            assert!(output.is_ascii());
            for line in std::str::from_utf8(&output).unwrap().split("\r\n") {
                assert!(line.len() <= 76);
                assert!(!line.ends_with([' ', '\t']));
            }
            assert_eq!(
                convert(output, encoding, IET_BINARY).unwrap().as_ref(),
                input
            );
        }
        assert_eq!(decode_base64(b"AA\r\n|\tECAw==").unwrap(), [0, 1, 2, 3]);
        assert_eq!(decode_base64(b"AA==AA=="), Err(MIME_E_INVALID_ENCTYPE));
        assert_eq!(decode_qp(b"abc=3d=\r\n_1=20=XX"), b"abc=_1 =XX");
        assert_eq!(
            convert(Cow::Borrowed(&input), IET_BINARY, IET_7BIT),
            Err(MIME_E_INVALID_ENCTYPE)
        );
        assert_eq!(
            convert(Cow::Borrowed(&input), IET_BINARY, 2),
            Err(MIME_E_INVALID_ENCTYPE)
        );
        assert_eq!(
            convert(Cow::Borrowed(&input), 2, IET_BINARY),
            Err(MIME_E_INVALID_ENCTYPE)
        );
    }
}
