//! Definition-file syntax from the Windows SDK MakeCat documentation and
//! Wine 12.0-rc2 dlls/wintrust/tests/crypt.c. Copyright 2007 Paul Vriens
//! and 2008 Hans Leidekker for CodeWeavers. LGPL-2.1-or-later.

use super::*;
use std::collections::HashSet;

const MAX_CDF: usize = 2 * 1024 * 1024;
const MAX_LINE: usize = 32_768;

pub(super) struct Definition {
    pub(super) directory: String,
    pub(super) destination: String,
    pub(super) version: u32,
    pub(super) algorithm: Digest,
    pub(super) attributes: Vec<Entry>,
    pub(super) members: Vec<Item>,
}

#[derive(Debug)]
pub(super) struct Entry {
    pub(super) key: String,
    pub(super) value: String,
    pub(super) line: String,
    pub(super) begin: u32,
    pub(super) end: u32,
    pub(super) result: usize,
}

pub(super) struct Item {
    pub(super) entry: Entry,
    pub(super) tag: Box<[u16]>,
    pub(super) attributes: Vec<Entry>,
}

fn number(text: &str) -> Option<u32> {
    if let Some(rest) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u32::from_str_radix(rest, 16).ok()
    } else {
        text.parse().ok()
    }
}

pub(super) fn relative(parent: &str, path: &str) -> Result<String> {
    if path.is_empty() || path.starts_with(['/', '\\', '~']) {
        return Err(err::ERROR_INVALID_NAME);
    }
    if path.contains(':') {
        guest_path(path)
    } else {
        guest_path(&format!(r"{parent}\{path}"))
    }
}

fn lines(bytes: &[u8]) -> Result<Vec<(u32, u32, String)>> {
    if bytes.len() > MAX_CDF {
        return Err(CRYPT_E_ASN1_LARGE);
    }
    let utf16 = bytes.starts_with(&[0xff, 0xfe]);
    let width = if utf16 { 2 } else { 1 };
    let mut start = if utf16 {
        2
    } else if bytes.starts_with(&[0xef, 0xbb, 0xbf]) {
        3
    } else {
        0
    };
    if bytes.len() % width != 0 {
        return Err(err::ERROR_INVALID_DATA);
    }
    let at = |p: usize| -> Option<u16> {
        if utf16 {
            Some(u16::from_le_bytes([*bytes.get(p)?, *bytes.get(p + 1)?]))
        } else {
            Some(*bytes.get(p)? as u16)
        }
    };
    let mut lines = Vec::new();
    while start < bytes.len() {
        let mut end = start;
        while !matches!(at(end), None | Some(10 | 13)) {
            end += width;
        }
        if end - start > MAX_LINE * width || lines.len() > MAX_CTL_SUBJECTS * 4 {
            return Err(CRYPT_E_ASN1_LARGE);
        }
        let raw = &bytes[start..end];
        let line = if utf16 {
            let wide: Vec<_> = raw
                .chunks_exact(2)
                .map(|w| u16::from_le_bytes([w[0], w[1]]))
                .collect();
            String::from_utf16(&wide).map_err(|_| err::ERROR_INVALID_DATA)?
        } else {
            std::str::from_utf8(raw)
                .map_err(|_| err::ERROR_INVALID_DATA)?
                .to_owned()
        };
        if line.contains('\0') {
            return Err(err::ERROR_INVALID_DATA);
        }
        if at(end) == Some(13) {
            end += width;
        }
        if at(end) == Some(10) {
            end += width;
        }
        let trimmed = line.trim();
        if !trimmed.is_empty() && !trimmed.starts_with(';') {
            lines.push((start as u32, end as u32, line));
        }
        start = end;
    }
    Ok(lines)
}

fn attr_prefix(key: &str) -> Option<&str> {
    let (prefix, n) = key.rsplit_once("attr")?;
    (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then_some(prefix)
}

pub(super) fn definition(bytes: &[u8], parent: &str) -> Parsed<Definition> {
    let mut header = false;
    let mut files = false;
    let mut keys = HashSet::new();
    let mut name = String::new();
    let mut directory = parent.to_owned();
    let mut version = 1;
    let mut algorithm = None;
    let mut attributes = Vec::new();
    let mut entries = Vec::new();
    for (begin, end, line) in lines(bytes)? {
        let text = line.trim();
        if text.eq_ignore_ascii_case("[CatalogHeader]") {
            if header {
                return Err(Fault::new(0, 2, &line, err::ERROR_INVALID_DATA));
            }
            header = true;
            continue;
        }
        if !header {
            continue;
        }
        if text.eq_ignore_ascii_case("[CatalogFiles]") {
            files = true;
            continue;
        }
        let Some((key, value)) = text.split_once('=') else {
            return Err(Fault::new(0, 1, &line, err::ERROR_INVALID_DATA));
        };
        let key = key.trim();
        let value = value.trim();
        let lower = key.to_ascii_lowercase();
        if !keys.insert((files, lower.clone())) {
            // A repeated entry with the same key is visited only once.
            continue;
        }
        let entry = || Entry {
            key: key.to_owned(),
            value: value.to_owned(),
            line: line.clone(),
            begin,
            end,
            result: 0,
        };
        if files {
            entries.push(entry());
            continue;
        }
        match lower.as_str() {
            "name" => name = value.to_owned(),
            "resultdir" if !value.is_empty() => directory = relative(parent, value)?,
            "publicversion" if number(value) == Some(1) => (),
            "encodingtype" if number(value) == Some(ENCODING) => (),
            "catalogversion" if matches!(number(value), Some(1 | 2)) => {
                version = number(value).unwrap()
            }
            "hashalgorithms" if value.eq_ignore_ascii_case("SHA1") => {
                algorithm = Some(Digest::Sha1)
            }
            "hashalgorithms" if value.eq_ignore_ascii_case("SHA256") => {
                algorithm = Some(Digest::Sha256)
            }
            "pagehashes" if value == "0" || value.eq_ignore_ascii_case("false") => (),
            "resultdir" | "publicversion" | "encodingtype" | "catalogversion"
            | "hashalgorithms" | "pagehashes"
                if value.is_empty() =>
            {
                ()
            }
            _ if attr_prefix(&lower) == Some("cat") => attributes.push(entry()),
            _ => return Err(Fault::new(0, 1, &line, err::ERROR_NOT_SUPPORTED)),
        }
    }
    if !header {
        return Err(Fault::new(0, 4, "[CatalogHeader]", err::ERROR_SUCCESS));
    }
    if name.is_empty() {
        return Err(err::ERROR_SHARING_VIOLATION.into());
    }
    if name.contains(['/', '\\', ':'])
        || name.len() <= 4
        || !name.to_ascii_lowercase().ends_with(".cat")
    {
        return Err(err::ERROR_INVALID_NAME.into());
    }
    if attributes.len() > MAX_CMS_AUTH_ATTRS {
        return Err(CRYPT_E_ASN1_LARGE.into());
    }
    let destination = relative(&directory, &name)?;
    let mut members: Vec<Item> = Vec::new();
    let mut indices = std::collections::HashMap::new();
    let mut member_attrs = Vec::new();
    for entry in entries {
        let key = entry.key.to_ascii_lowercase();
        if let Some(prefix) = attr_prefix(&key) {
            if keys.contains(&(true, prefix.to_owned())) {
                member_attrs.push((prefix.to_owned(), entry));
                continue;
            }
        }
        if members.len() >= MAX_CTL_SUBJECTS {
            return Err(CRYPT_E_ASN1_LARGE.into());
        }
        indices.insert(key, members.len());
        members.push(Item {
            tag: entry.key.encode_utf16().chain([0]).collect(),
            entry,
            attributes: Vec::new(),
        });
    }
    for (owner, entry) in member_attrs {
        let Some(&index) = indices.get(&owner) else {
            return Err(err::ERROR_INVALID_DATA.into());
        };
        let attrs = &mut members[index].attributes;
        if attrs.len() >= MAX_CMS_AUTH_ATTRS {
            return Err(CRYPT_E_ASN1_LARGE.into());
        }
        attrs.push(entry);
    }
    let algorithm = algorithm.unwrap_or(if version == 2 {
        Digest::Sha256
    } else {
        Digest::Sha1
    });
    if version == 2 && !matches!(algorithm, Digest::Sha256) {
        return Err(err::ERROR_NOT_SUPPORTED.into());
    }
    Ok(Definition {
        directory,
        destination,
        version: version << 8,
        algorithm,
        attributes,
        members,
    })
}

fn binary(value: &str) -> Result<Vec<u8>> {
    let wide: Vec<_> = value.encode_utf16().collect();
    if wide.is_empty() {
        return Ok(Vec::new());
    }
    let mut result = vec![0; wide.len()];
    let mut count = result.len() as u32;
    if unsafe {
        crate::misc::crypt32::CryptStringToBinaryW(
            wide.as_ptr(),
            count,
            0x2000_0001,
            result.as_mut_ptr(),
            &mut count,
            null_mut(),
            null_mut(),
        )
    } == 0
    {
        return Err(last_error());
    }
    result.truncate(count as usize);
    Ok(result)
}

pub(super) fn attribute(entry: &Entry) -> Parsed<(u32, &str, Vec<u8>)> {
    let mut fields = entry.value.splitn(3, ':');
    let flags = fields.next().and_then(|text| number(text.trim()));
    let (Some(name), Some(value)) = (fields.next(), fields.next()) else {
        return Err(Fault::new(
            ATTRIBUTE,
            0x20002,
            &entry.line,
            err::ERROR_INVALID_DATA,
        ));
    };
    let unsupported = |code| Fault::new(ATTRIBUTE, 0x20004, &entry.line, code);
    let flags = flags.ok_or_else(|| unsupported(err::ERROR_INVALID_DATA))?;
    if flags & 0x3000_0003 != 0x1000_0001 || name.is_empty() {
        return Err(unsupported(err::ERROR_NOT_SUPPORTED));
    }
    let bytes = match flags & 0x30000 {
        0x10000 => value
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect(),
        0x20000 => binary(value).map_err(unsupported)?,
        _ => return Err(unsupported(err::ERROR_NOT_SUPPORTED)),
    };
    Ok((flags, name, bytes))
}
