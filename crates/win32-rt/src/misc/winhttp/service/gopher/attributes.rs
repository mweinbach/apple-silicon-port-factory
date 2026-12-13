//! Gopher+ ! requests and caller-owned GOPHER_ATTRIBUTE_TYPE buffers.
//! The callback's second argument is the parsing status, not dwContext.
use super::*;

const BASE: u32 = 0xabcc_cc00;
const HEADER: usize = 32;

fn names(text: &str) -> Result<Vec<String>, u32> {
    let mut result = Vec::new();
    for item in text.split_ascii_whitespace() {
        let name = item.trim_start_matches('+').trim_end_matches(':');
        if name.is_empty()
            || name.len() > 128
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        result.push(name.to_ascii_uppercase());
    }
    Ok(result)
}

struct Block<'a> {
    name: String,
    raw: &'a str,
}

// Servers may ignore the suggested list of categories. Select complete
// blocks here and preserve the original text, indentation and CRLF pairs.
fn blocks<'a>(raw: &'a str, filters: &[String]) -> Result<Vec<Block<'a>>, u32> {
    let mut blocks = Vec::new();
    let mut pos = 0;
    let mut count = 0;
    while pos < raw.len() {
        count += 1;
        if count > MAX_ITEMS {
            return Err(err::ERROR_NOT_ENOUGH_MEMORY);
        }
        let left = &raw[pos..];
        let (tag, _) = left
            .strip_prefix('+')
            .and_then(|s| s.split_once(':'))
            .ok_or(DATA_ERROR)?;
        if tag.is_empty()
            || tag.len() > 128
            || !tag.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(DATA_ERROR);
        }
        let end = left.find("\r\n+").map_or(left.len(), |i| i + 2);
        let raw = &left[..end];
        if !raw.ends_with("\r\n")
            || raw.split_terminator("\r\n").enumerate().any(|(i, line)| {
                line.len() > MAX_LINE
                    || line.contains(['\r', '\n', '\0'])
                    || (i > 0 && !line.starts_with(' '))
            })
        {
            return Err(DATA_ERROR);
        }
        let name = tag.to_ascii_uppercase();
        if filters.is_empty() || filters.contains(&name) {
            blocks.push(Block { name, raw });
        }
        pos += end;
    }
    if blocks.is_empty() {
        return Err(ATTRIBUTE_NOT_FOUND);
    }
    Ok(blocks)
}

enum Value<'a> {
    Text(&'a str, Option<&'a str>),
    Word(u32),
}

fn attribute<'a>(category: &str, line: &'a str) -> (u32, Value<'a>) {
    let (name, text) = line
        .split_once(':')
        .map_or(("", line), |(a, b)| (a, b.trim()));
    match (category, name.to_ascii_lowercase().as_str()) {
        ("ADMIN", "admin") => {
            if let Some((comment, address)) =
                text.strip_suffix('>').and_then(|s| s.rsplit_once('<'))
            {
                return (10, Value::Text(comment.trim_end(), Some(address)));
            }
        }
        ("ADMIN", "ttl") => {
            if let Ok(ttl) = text.parse() {
                return (12, Value::Word(ttl));
            }
        }
        ("ADMIN", "score") => {
            if let Ok(score) = text.parse::<i32>() {
                return (13, Value::Word(score as u32));
            }
        }
        ("ADMIN", "site") => return (15, Value::Text(text, None)),
        ("ADMIN", "org") => return (16, Value::Text(text, None)),
        ("ADMIN", "loc") => return (17, Value::Text(text, None)),
        ("ADMIN", "provider") => return (20, Value::Text(text, None)),
        ("ADMIN", "version") => return (21, Value::Text(text, None)),
        ("ABSTRACT", _) => return (22, Value::Text(line, None)),
        ("VERONICA", "treewalk") => match text.to_ascii_lowercase().as_str() {
            "yes" | "true" => return (24, Value::Word(1)),
            "no" | "false" => return (24, Value::Word(0)),
            _ => (),
        },
        _ => (),
    }
    // Preserve unsupported and vendor-specific fields with the SDK's
    // explicit UNKNOWN discriminant, never a synthetic typed value.
    (25, Value::Text(line, None))
}

unsafe fn enumerate(
    blocks: &[Block<'_>],
    buffer: *mut u8,
    cap: usize,
    wide: bool,
    callback: usize,
) -> Result<usize, u32> {
    let width = if wide { 2 } else { 1 };
    let mut last = 0;
    for block in blocks {
        let category = match block.name.as_str() {
            "INFO" => 2,
            "ADMIN" => 3,
            "VIEWS" => 4,
            "ABSTRACT" => 5,
            "VERONICA" => 6,
            "ASK" => 7,
            _ => 8,
        };
        let (_, tail) = block.raw.split_once(':').ok_or(DATA_ERROR)?;
        for line in tail
            .split_terminator("\r\n")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let (id, value) = attribute(&block.name, line);
            let mut header = [0u8; HEADER];
            header[..4].copy_from_slice(&(BASE + category).to_le_bytes());
            header[4..8].copy_from_slice(&(BASE + id).to_le_bytes());
            last = HEADER / width;
            match value {
                Value::Word(n) => header[8..12].copy_from_slice(&n.to_le_bytes()),
                Value::Text(first, second) => {
                    let need = last + first.len() + 1 + second.map_or(0, |s| s.len() + 1);
                    if need > cap {
                        return Err(err::ERROR_INSUFFICIENT_BUFFER);
                    }
                    for (i, text) in [Some(first), second].into_iter().flatten().enumerate() {
                        let dest = buffer.add(last * width);
                        if wide {
                            crate::strings::write_wide_z(dest.cast(), text.len() + 1, text);
                        } else {
                            crate::strings::write_ansi_z(dest, text.len() + 1, text);
                        }
                        last += text.len() + 1;
                        header[8 + i * 8..16 + i * 8].copy_from_slice(&(dest as u64).to_le_bytes());
                    }
                }
            }
            std::ptr::copy_nonoverlapping(header.as_ptr(), buffer, HEADER);
            if crate::call_guest8(callback, buffer as u64, 0, 0, 0, 0, 0, 0, 0) as u32 == 0 {
                return Ok(last);
            }
        }
    }
    Ok(last)
}

pub(super) unsafe fn get(
    h: usize,
    locator: *const u8,
    name: *const u8,
    out: *mut u8,
    size: u32,
    count: *mut u32,
    enumerator: usize,
    wide: bool,
) -> Result<(), u32> {
    let peer = gopher_session(h, 0)?;
    if count.is_null() || out.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if size < 256 {
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    let entry = Entry::new(guest_text(locator, wide)?)?;
    let selector = entry.selector(peer)?;
    if entry.kind & PLUS == 0 {
        return Err(NOT_PLUS);
    }
    let filters = if name.is_null() {
        Vec::new()
    } else {
        names(&field(name, wide)?)?
    };
    let mut query = selector.to_string();
    if entry.kind & INDEX != 0 {
        query.push('\t');
    }
    query.push_str("\t!");
    for filter in &filters {
        query.push('+');
        query.push_str(filter);
    }
    let data = plus_block(request(peer, &query)?)?;
    if !data.is_ascii() {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let raw = std::str::from_utf8(&data).map_err(|_| DATA_ERROR)?;
    let blocks = blocks(raw, &filters)?;
    let cap = size as usize;
    let chars = if enumerator == 0 {
        let text = blocks.iter().map(|b| b.raw).collect::<String>();
        if text.len() >= cap {
            count.write_unaligned(text.len() as u32 + 1);
            return Err(err::ERROR_INSUFFICIENT_BUFFER);
        }
        if wide {
            crate::strings::write_wide_z(out.cast(), cap, &text);
        } else {
            crate::strings::write_ansi_z(out, cap, &text);
        }
        text.len()
    } else {
        enumerate(&blocks, out, cap, wide, enumerator)?
    };
    count.write_unaligned(chars as u32);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gopher_plus_attributes_select_complete_blocks_and_type_known_values() {
        let raw = "+INFO: 0item\t/\tlocalhost\t70\t+\r\n+ADMIN:\r\n TTL: 90\r\n+ABSTRACT:\r\n content\r\n";
        let selected = blocks(raw, &names("+admin").unwrap()).unwrap();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].raw, "+ADMIN:\r\n TTL: 90\r\n");
        assert!(matches!(
            attribute("ADMIN", "TTL: 90"),
            (12, Value::Word(90))
        ));
        assert!(matches!(
            attribute("ADMIN", "TTL: unknown"),
            (25, Value::Text(_, None))
        ));
        assert_eq!(
            blocks(raw, &names("views").unwrap()).err(),
            Some(ATTRIBUTE_NOT_FOUND)
        );
        assert!(blocks("+ADMIN:\r\nbad\r\n", &[]).is_err());
        assert!(names("admin!").is_err());
    }
}
