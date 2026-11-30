// Ported from Wine 11.23 dlls/webservices/ (LGPL-2.1-or-later)
//! Internal XML parser, serializer, Base64 codec, and URL encoder/decoder
//! backing `crates/win32-rt/src/misc/webservices.rs`.

use std::collections::HashMap;

pub const WS_XML_NODE_TYPE_ELEMENT: u32 = 1;
pub const WS_XML_NODE_TYPE_TEXT: u32 = 2;
pub const WS_XML_NODE_TYPE_END_ELEMENT: u32 = 3;
pub const WS_XML_NODE_TYPE_COMMENT: u32 = 4;
pub const WS_XML_NODE_TYPE_CDATA: u32 = 6;
pub const WS_XML_NODE_TYPE_END_CDATA: u32 = 7;
pub const WS_XML_NODE_TYPE_EOF: u32 = 8;
pub const WS_XML_NODE_TYPE_BOF: u32 = 9;

#[derive(Clone, Debug)]
pub struct ParsedAttr {
    pub prefix: String,
    pub local_name: String,
    pub ns: String,
    pub value: String,
    pub is_xmlns: bool,
    pub single_quote: bool,
}

#[derive(Clone, Debug)]
pub enum XmlEvent {
    Bof,
    StartElement {
        prefix: String,
        local_name: String,
        ns: String,
        attrs: Vec<ParsedAttr>,
        is_empty: bool,
    },
    EndElement,
    Text(String),
    Comment(String),
    CDataStart,
    CDataEnd,
    Eof,
}

pub fn xml_escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

pub fn xml_escape_attr(s: &str, quote: char) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if quote == '"' => out.push_str("&quot;"),
            '\'' if quote == '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

pub fn xml_unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp + 1..];
        if let Some(semi) = rest.find(';') {
            let ent = &rest[..semi];
            rest = &rest[semi + 1..];
            match ent {
                "amp" => out.push('&'),
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    if let Ok(cp) = u32::from_str_radix(&ent[2..], 16) {
                        if let Some(ch) = char::from_u32(cp) {
                            out.push(ch);
                        }
                    }
                }
                _ if ent.starts_with('#') => {
                    if let Ok(cp) = ent[1..].parse::<u32>() {
                        if let Some(ch) = char::from_u32(cp) {
                            out.push(ch);
                        }
                    }
                }
                _ => {
                    out.push('&');
                    out.push_str(ent);
                    out.push(';');
                }
            }
        } else {
            out.push('&');
            break;
        }
    }
    out.push_str(rest);
    out
}

fn split_qname(qname: &str) -> (String, String) {
    match qname.split_once(':') {
        Some((p, l)) => (p.to_string(), l.to_string()),
        None => (String::new(), qname.to_string()),
    }
}

/// Decode raw UTF-8 or UTF-16LE/BE (with optional BOM) XML bytes into a UTF-8 `String`.
pub fn decode_xml_bytes(bytes: &[u8], charset: u32) -> Result<String, ()> {
    if bytes.is_empty() {
        return Ok(String::new());
    }
    // charset: 0=AUTO, 1=UTF8, 2=UTF16LE, 3=UTF16BE
    let effective = if charset == 0 {
        if bytes.starts_with(&[0xFF, 0xFE]) {
            2
        } else if bytes.starts_with(&[0xFE, 0xFF]) {
            3
        } else if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
            1
        } else if bytes.len() >= 2 && bytes[1] == 0 {
            2
        } else if bytes.len() >= 2 && bytes[0] == 0 {
            3
        } else {
            1
        }
    } else {
        charset
    };
    match effective {
        2 => {
            let slice = if bytes.starts_with(&[0xFF, 0xFE]) {
                &bytes[2..]
            } else {
                bytes
            };
            if slice.len() % 2 != 0 {
                return Err(());
            }
            let units: Vec<u16> = slice
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16(&units).map_err(|_| ())
        }
        3 => {
            let slice = if bytes.starts_with(&[0xFE, 0xFF]) {
                &bytes[2..]
            } else {
                bytes
            };
            if slice.len() % 2 != 0 {
                return Err(());
            }
            let units: Vec<u16> = slice
                .chunks_exact(2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16(&units).map_err(|_| ())
        }
        _ => {
            let slice = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
                &bytes[3..]
            } else {
                bytes
            };
            std::str::from_utf8(slice).map(|s| s.to_string()).map_err(|_| ())
        }
    }
}

/// Parse UTF-8 XML text into a flat event sequence `[Bof, ..., Eof]` with
/// full XML namespace scope resolution and attribute decoding.
pub fn parse_xml_events(input: &str) -> Result<Vec<XmlEvent>, ()> {
    let mut events = vec![XmlEvent::Bof];
    let mut ns_stack: Vec<HashMap<String, String>> = vec![HashMap::new()];
    let mut open_tags: Vec<String> = Vec::new();
    let bytes = input.as_bytes();
    let mut pos = 0usize;

    while pos < bytes.len() {
        if bytes[pos] == b'<' {
            let rem = input.get(pos..).ok_or(())?;
            if rem.starts_with("<!--") {
                let end = rem[4..].find("-->").ok_or(())?;
                let comment = rem[4..4 + end].to_string();
                events.push(XmlEvent::Comment(comment));
                pos += 4 + end + 3;
            } else if rem.starts_with("<![CDATA[") {
                let end = rem[9..].find("]]>").ok_or(())?;
                let data = rem[9..9 + end].to_string();
                events.push(XmlEvent::CDataStart);
                if !data.is_empty() {
                    events.push(XmlEvent::Text(data));
                }
                events.push(XmlEvent::CDataEnd);
                pos += 9 + end + 3;
            } else if rem.starts_with("<?") {
                let end = rem[2..].find("?>").ok_or(())?;
                pos += 2 + end + 2;
            } else if rem.starts_with("<!") {
                let end = rem[2..].find('>').ok_or(())?;
                pos += 2 + end + 1;
            } else if rem.starts_with("</") {
                let end = rem[2..].find('>').ok_or(())?;
                let tag = rem[2..2 + end].trim();
                let expected = open_tags.pop().ok_or(())?;
                if expected != tag {
                    return Err(());
                }
                ns_stack.pop();
                events.push(XmlEvent::EndElement);
                pos += 2 + end + 1;
            } else {
                // Start tag (or self-closing tag)
                let (tag_str, consumed) = scan_start_tag(rem).ok_or(())?;
                pos += consumed;
                let inner = tag_str.trim();
                let (inner, is_empty) = if let Some(stripped) = inner.strip_suffix('/') {
                    (stripped.trim_end(), true)
                } else {
                    (inner, false)
                };
                let (qname, raw_attrs) = parse_tag_and_attrs(inner).ok_or(())?;
                let mut scope = ns_stack.last().cloned().unwrap_or_default();
                let mut parsed_attrs = Vec::with_capacity(raw_attrs.len());

                // First pass: collect xmlns declarations into scope
                for (aname, aval, single_q) in &raw_attrs {
                    if aname == "xmlns" {
                        scope.insert(String::new(), aval.clone());
                        parsed_attrs.push(ParsedAttr {
                            prefix: String::new(),
                            local_name: String::new(),
                            ns: String::new(),
                            value: aval.clone(),
                            is_xmlns: true,
                            single_quote: *single_q,
                        });
                    } else if let Some(pfx) = aname.strip_prefix("xmlns:") {
                        scope.insert(pfx.to_string(), aval.clone());
                        parsed_attrs.push(ParsedAttr {
                            prefix: pfx.to_string(),
                            local_name: String::new(),
                            ns: String::new(),
                            value: aval.clone(),
                            is_xmlns: true,
                            single_quote: *single_q,
                        });
                    }
                }
                // Second pass: resolve normal attributes
                for (aname, aval, single_q) in &raw_attrs {
                    if aname == "xmlns" || aname.starts_with("xmlns:") {
                        continue;
                    }
                    let (apfx, alocal) = split_qname(aname);
                    let ans = if apfx.is_empty() {
                        String::new()
                    } else if apfx == "xml" {
                        "http://www.w3.org/XML/1998/namespace".to_string()
                    } else {
                        scope.get(&apfx).cloned().unwrap_or_default()
                    };
                    parsed_attrs.push(ParsedAttr {
                        prefix: apfx,
                        local_name: alocal,
                        ns: ans,
                        value: aval.clone(),
                        is_xmlns: false,
                        single_quote: *single_q,
                    });
                }

                let (epfx, elocal) = split_qname(&qname);
                let ens = scope.get(&epfx).cloned().unwrap_or_default();
                events.push(XmlEvent::StartElement {
                    prefix: epfx,
                    local_name: elocal,
                    ns: ens,
                    attrs: parsed_attrs,
                    is_empty,
                });
                if is_empty {
                    events.push(XmlEvent::EndElement);
                } else {
                    open_tags.push(qname);
                    ns_stack.push(scope);
                }
            }
        } else {
            let rem = input.get(pos..).ok_or(())?;
            let next_lt = rem.find('<').unwrap_or(rem.len());
            let raw_text = &rem[..next_lt];
            pos += next_lt;
            if !raw_text.is_empty() {
                let text = xml_unescape(raw_text);
                // Ignore pure whitespace outside root element.
                if !open_tags.is_empty() || !text.trim().is_empty() {
                    events.push(XmlEvent::Text(text));
                }
            }
        }
    }

    if !open_tags.is_empty() {
        return Err(());
    }
    events.push(XmlEvent::Eof);
    Ok(events)
}

fn scan_start_tag(rem: &str) -> Option<(&str, usize)> {
    let bytes = rem.as_bytes();
    let mut i = 1usize; // skip '<'
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some((rem.get(1..i)?, i + 1));
        }
        i += 1;
    }
    None
}

fn parse_tag_and_attrs(s: &str) -> Option<(String, Vec<(String, String, bool)>)> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let name_start = i;
    while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let qname = s.get(name_start..i)?.to_string();
    if qname.is_empty() {
        return None;
    }

    let mut attrs = Vec::new();
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let kstart = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let key = s.get(kstart..i)?.to_string();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            return None;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || (bytes[i] != b'"' && bytes[i] != b'\'') {
            return None;
        }
        let q = bytes[i];
        i += 1;
        let vstart = i;
        while i < bytes.len() && bytes[i] != q {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        let val = xml_unescape(s.get(vstart..i)?);
        i += 1;
        attrs.push((key, val, q == b'\''));
    }
    Some((qname, attrs))
}

pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(((input.len() + 2) / 3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let t = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((t >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((t >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((t >> 6) & 0x3F) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(t & 0x3F) as usize] as char } else { '=' });
    }
    out
}

pub fn base64_decode(input: &str) -> Result<Vec<u8>, ()> {
    let mut vals = Vec::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => 64,
            _ => return Err(()),
        };
        vals.push(v);
    }
    if vals.len() % 4 != 0 {
        return Err(());
    }
    let mut out = Vec::with_capacity((vals.len() / 4) * 3);
    for chunk in vals.chunks_exact(4) {
        if chunk[0] == 64 || chunk[1] == 64 {
            return Err(());
        }
        out.push((chunk[0] << 2) | (chunk[1] >> 4));
        if chunk[2] != 64 {
            out.push((chunk[1] << 4) | (chunk[2] >> 2));
            if chunk[3] != 64 {
                out.push((chunk[2] << 6) | chunk[3]);
            }
        }
    }
    Ok(out)
}

pub fn is_valid_ncname(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_' || first as u32 >= 0xC0) {
        return false;
    }
    for ch in chars {
        if ch == ':' {
            return false;
        }
        if !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || ch == '.' || ch as u32 >= 0xB7) {
            return false;
        }
    }
    true
}
