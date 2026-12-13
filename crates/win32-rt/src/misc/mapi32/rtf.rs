//! Synchronize ordinary plain message bodies and RTF text. Compression
//! headers, CRC and the preload dictionary follow MS-OXRTFCP §§2.1–2.2.
//! Emit the standard uncompressed variant. Never discard an unfamiliar
//! destination, mismatched formatted body or provider synchronization tag.
use super::values::{self as v, Property, Result, CORRUPT};
use super::*;

const BODY: u32 = 0x1000_0000;
const COMPRESSED: u32 = 0x1009_0102;
const IN_SYNC: u32 = 0x0e1f_000b;
const RTF_CHANGED: u32 = 1;
const BODY_CHANGED: u32 = 2;
const PRELOAD:&[u8;207]=b"{\\rtf1\\ansi\\mac\\deff0\\deftab720{\\fonttbl;}{\\f0\\fnil \\froman \\fswiss \\fmodern \\fscript \\fdecor MS Sans SerifSymbolArialTimes New RomanCourier{\\colortbl\\red0\\green0\\blue0\r\n\\par \\pard\\plain\\f0\\fs20\\b\\i\\u\\tab\\tx";

fn crc(raw: &[u8]) -> u32 {
    let mut c = 0u32;
    for &byte in raw {
        c ^= byte as u32;
        for _ in 0..8 {
            c = (c >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(c & 1));
        }
    }
    c
}

fn decompress(raw: &[u8]) -> Result<Vec<u8>> {
    if raw.len() < 16 || raw.len() > v::LIMIT {
        return Err(CORRUPT);
    }
    let word = |off| u32::from_le_bytes(raw[off..off + 4].try_into().unwrap());
    let content = &raw[16..];
    if &raw[8..12] == b"MELA" {
        return Ok(content.to_vec());
    }
    if &raw[8..12] != b"LZFu" || word(0) as usize + 4 != raw.len() || word(12) != crc(content) {
        return Err(CORRUPT);
    }
    let expected = word(4) as usize;
    if expected > v::LIMIT {
        return Err(E_OUTOFMEMORY);
    }
    let mut output = Vec::new();
    output
        .try_reserve_exact(expected)
        .map_err(|_| E_OUTOFMEMORY)?;
    let mut dict = [0u8; 4096];
    dict[..PRELOAD.len()].copy_from_slice(PRELOAD);
    let mut pos = PRELOAD.len();
    let mut input = content.iter().copied();
    while let Some(control) = input.next() {
        for bit in 0..8 {
            let byte = input.next().ok_or(CORRUPT)?;
            let (start, n) = if control & (1 << bit) == 0 {
                (None, 1usize)
            } else {
                let code = u16::from_be_bytes([byte, input.next().ok_or(CORRUPT)?]) as usize;
                let off = code >> 4;
                if off == pos {
                    return if output.len() == expected {
                        Ok(output)
                    } else {
                        Err(CORRUPT)
                    };
                }
                if off >= PRELOAD.len() + output.len() {
                    return Err(CORRUPT);
                }
                (Some(off), 2 + (code & 15))
            };
            if output.len() + n > expected {
                return Err(CORRUPT);
            }
            for i in 0..n {
                let value = start.map_or(byte, |offset| dict[(offset + i) & 4095]);
                output.push(value);
                dict[pos] = value;
                pos = (pos + 1) & 4095;
            }
        }
    }
    Err(CORRUPT)
}

fn encode(units: &[u16]) -> Result<Vec<u8>> {
    use std::fmt::Write;
    let mut text = String::from(r"{\rtf1\ansi\ansicpg1252\uc1 ");
    let mut i = 0;
    while i < units.len() {
        let unit = units[i];
        if unit == 13 && units.get(i + 1) == Some(&10) {
            text.push_str(r"\par ");
            i += 1;
        } else {
            match unit {
                9 => text.push_str(r"\tab "),
                92 | 123 | 125 => {
                    text.push('\\');
                    text.push(unit as u8 as char);
                }
                32..=126 => text.push(unit as u8 as char),
                0 => return Err(CORRUPT),
                _ => write!(text, "\\u{}?", unit as i16).map_err(|_| E_OUTOFMEMORY)?,
            }
        }
        i += 1;
        if text.len() + 17 > v::LIMIT {
            return Err(E_OUTOFMEMORY);
        }
    }
    text.push('}');
    let size = text.len() as u32;
    let mut packed = Vec::with_capacity(text.len() + 16);
    packed.extend_from_slice(&(size + 12).to_le_bytes());
    packed.extend_from_slice(&size.to_le_bytes());
    packed.extend_from_slice(b"MELA\0\0\0\0");
    packed.extend_from_slice(text.as_bytes());
    Ok(packed)
}

fn cp(byte: u8) -> Result<u16> {
    strings::decode_cp(1252, &[byte])
        .map_err(|_| CORRUPT)?
        .encode_utf16()
        .next()
        .ok_or(CORRUPT)
}

// Deliberately accept only text controls with known lossless conversion.
// In particular, no destination group can leak font or object bytes into
// the message body, and formatted content cannot be overwritten.
fn plain(raw: &[u8]) -> Result<(Vec<u16>, bool)> {
    if !raw.starts_with(br"{\rtf1") {
        return Err(CORRUPT);
    }
    let mut output = Vec::new();
    let mut stack = Vec::new();
    let mut formatted = false;
    let mut i = 0;
    let mut fallback = 1usize;
    while i < raw.len() {
        let b = raw[i];
        i += 1;
        if stack.is_empty() && i != 1 && !matches!(b, 10 | 13 | 0) {
            return Err(CORRUPT);
        }
        match b {
            b'{' => {
                if stack.len() >= 256 {
                    return Err(CORRUPT);
                }
                stack.push(fallback);
            }
            b'}' => fallback = stack.pop().ok_or(CORRUPT)?,
            10 | 13 => (),
            0 if stack.is_empty() => (),
            b'\\' => {
                let c = *raw.get(i).ok_or(CORRUPT)?;
                if matches!(c, b'\\' | b'{' | b'}') {
                    output.push(c as u16);
                    i += 1;
                    continue;
                }
                if c == b'\'' {
                    let hi = hex_nibble(*raw.get(i + 1).ok_or(CORRUPT)?).ok_or(CORRUPT)?;
                    let lo = hex_nibble(*raw.get(i + 2).ok_or(CORRUPT)?).ok_or(CORRUPT)?;
                    output.push(cp(hi * 16 + lo)?);
                    i += 3;
                    continue;
                }
                if !c.is_ascii_alphabetic() {
                    return Err(MAPI_E_NO_SUPPORT);
                }
                let start = i;
                while raw.get(i).is_some_and(u8::is_ascii_alphabetic) {
                    i += 1;
                }
                let control = &raw[start..i];
                let start = i;
                if raw.get(i) == Some(&b'-') {
                    i += 1;
                }
                while raw.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
                let argument = if i == start {
                    None
                } else {
                    Some(
                        std::str::from_utf8(&raw[start..i])
                            .ok()
                            .and_then(|s| s.parse::<i32>().ok())
                            .ok_or(CORRUPT)?,
                    )
                };
                if raw.get(i) == Some(&b' ') {
                    i += 1;
                }
                match control {
                    b"rtf" if argument == Some(1) => (),
                    b"ansi" | b"pard" | b"plain" => (),
                    b"ansicpg" if argument == Some(1252) => (),
                    b"b" | b"i" | b"ul" | b"ulnone" | b"fs" | b"strike" => formatted = true,
                    b"tab" => output.push(9),
                    b"par" | b"line" => output.extend([13, 10]),
                    b"uc" => {
                        fallback = match argument {
                            Some(n @ 0..=1) => n as usize,
                            _ => return Err(MAPI_E_NO_SUPPORT),
                        }
                    }
                    b"u" => {
                        let n = argument.ok_or(CORRUPT)?;
                        if !(i16::MIN as i32..=65535).contains(&n) {
                            return Err(CORRUPT);
                        }
                        output.push(n as u16);
                        if fallback != 0 {
                            if raw.get(i).is_none_or(|c| matches!(*c, b'{' | b'}' | b'\\')) {
                                return Err(MAPI_E_NO_SUPPORT);
                            }
                            i += 1;
                        }
                    }
                    _ => return Err(MAPI_E_NO_SUPPORT),
                }
            }
            0..=31 => return Err(MAPI_E_NO_SUPPORT),
            32..=126 => output.push(b as u16),
            _ => output.push(cp(b)?),
        }
    }
    if !stack.is_empty() || output.contains(&0) {
        return Err(CORRUPT);
    }
    Ok((output, formatted))
}

fn text(property: &Property) -> Result<Vec<u16>> {
    let bytes = &property.data;
    match prop_type(property.tag) {
        PT_UNICODE => Ok(bytes[..bytes.len() - 2]
            .chunks_exact(2)
            .map(|v| u16::from_le_bytes([v[0], v[1]]))
            .collect()),
        PT_STRING8 => Ok(strings::decode_cp(1252, &bytes[..bytes.len() - 1])
            .map_err(|_| CORRUPT)?
            .encode_utf16()
            .collect()),
        _ => Err(MAPI_E_NO_SUPPORT),
    }
}

unsafe fn optional(message: LPVOID, tag: u32) -> Result<Option<Property>> {
    match v::read_prop(message, tag) {
        Ok(p) => Ok(Some(p)),
        Err(MAPI_E_NOT_FOUND) => Ok(None),
        Err(e) => Err(e),
    }
}

unsafe fn sync(message: LPVOID, flags: u32) -> Result<BOOL> {
    let body = optional(message, BODY)?.as_ref().map(text).transpose()?;
    let rtf = optional(message, COMPRESSED)?
        .map(|p| decompress(&p.data).and_then(|raw| plain(&raw)))
        .transpose()?;
    let synced = optional(message, IN_SYNC)?.is_some_and(|p| p.borrowed().u16_val() != 0);
    let mut changed = Vec::new();
    if !matches!((&body,&rtf),(Some(b),Some((r,_))) if b==r) {
        if v::read_tags(message)?
            .iter()
            .any(|&tag| matches!(prop_id(tag), 0x1006..=0x1008 | 0x1010 | 0x1011))
        {
            return Err(MAPI_E_NO_SUPPORT);
        }
        match (&body, &rtf, flags) {
            (Some(units), None, BODY_CHANGED | 3)
            | (Some(units), Some((_, false)), BODY_CHANGED) => {
                changed.push(Property::new(COMPRESSED, encode(units)?)?);
            }
            (None, Some((units, _)), RTF_CHANGED | 3)
            | (Some(_), Some((units, _)), RTF_CHANGED) => {
                let data: Vec<u8> = units
                    .iter()
                    .copied()
                    .chain([0])
                    .flat_map(u16::to_le_bytes)
                    .collect();
                changed.push(Property::new(BODY | PT_UNICODE, data)?);
            }
            (None, None, _) => return Err(MAPI_E_NOT_FOUND),
            _ => return Err(MAPI_E_NO_SUPPORT),
        }
    }
    if !synced || !changed.is_empty() {
        changed.push(Property::new(IN_SYNC, vec![1, 0])?);
        v::set_props(message, &changed)?;
        return Ok(TRUE);
    }
    Ok(FALSE)
}

pub(crate) unsafe extern "win64" fn RTFSync(
    message: LPVOID,
    flags: u32,
    updated: *mut BOOL,
) -> HRESULT {
    if !v::out(updated) || message.is_null() || !(1..=3).contains(&flags) {
        return E_INVALIDARG;
    }
    match sync(message, flags) {
        Ok(changed) => {
            ptr::write_unaligned(updated, changed);
            S_OK
        }
        Err(e) => e,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_roundtrip_and_formatted_body_detection() {
        let units: Vec<_> = "A\t{B}\\\r\n☎ 😄\n".encode_utf16().collect();
        let packed = encode(&units).unwrap();
        assert_eq!(&packed[8..16], b"MELA\0\0\0\0");
        let raw = decompress(&packed).unwrap();
        assert_eq!(plain(&raw).unwrap(), (units, false));
        let (units, formatted) = plain(br"{\rtf1\ansi\b bold\b0  \'80}").unwrap();
        assert_eq!(String::from_utf16(&units).unwrap(), "bold €");
        assert!(formatted);
        assert_eq!(plain(br"{\rtf1{\pict 00}}"), Err(MAPI_E_NO_SUPPORT));
        assert_eq!(plain(br"{\rtf1\ansi"), Err(CORRUPT));
    }

    #[test]
    fn compressed_dictionary_reference_and_crc() {
        // Eight bytes taken from the dictionary prefix then an end marker
        // at dictionary offset 207+8. Both references occupy one run.
        let stream = [3u8, 0, 6, 0x0d, 0x70];
        let mut bytes = Vec::new();
        for word in [17u32, 8, 0x75465a4c, crc(&stream)] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        bytes.extend_from_slice(&stream);
        assert_eq!(decompress(&bytes).unwrap(), br"{\rtf1\a");
        bytes[18] ^= 1;
        assert_eq!(decompress(&bytes), Err(CORRUPT));
    }
}
