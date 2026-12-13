//! Local distinguished-name transforms for WinLDAP. Wine 12.0-rc2
//! dlls/wldap32/dn.c delegates the DN projections to its bundled LDAP library.
//! Parse the RFC 4514 syntax here, also accepting LDAPv2 quotes and semicolons.
//! UFN type inference uses the default schema from RFC 1781 section 2.
//! No directory lookup or contextual schema is available to these functions.
//! Wine WinLDAP contract reference, Copyright 2005 Hans Leidekker,
//! LGPL-2.1-or-later. See LICENSE-LGPL-2.1.

struct Attribute<'a> {
    kind: &'a str,
    value: String,
}

type RelativeName<'a> = Vec<Attribute<'a>>;

const WHITESPACE: [char; 4] = [' ', '\t', '\n', '\r'];

fn valid_type(name: &str) -> bool {
    if name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
        return name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    }
    name.contains('.')
        && name.split('.').all(|part| {
            !part.is_empty()
                && part.bytes().all(|b| b.is_ascii_digit())
                && (part.len() == 1 || !part.starts_with('0'))
        })
}

// Trim optional separator whitespace without stripping a final escaped space.
fn trim_value(text: &str) -> &str {
    let text = text.trim_start_matches(WHITESPACE);
    let trimmed = text.trim_end_matches(WHITESPACE);
    if trimmed.len() < text.len()
        && trimmed.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1
    {
        &text[..trimmed.len() + 1]
    } else {
        trimmed
    }
}

fn normalized_value(value: &str) -> Option<String> {
    let value = trim_value(value);
    if let Some(hex) = value.strip_prefix('#') {
        if hex.is_empty() || hex.len() % 2 != 0 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        return Some(value.to_ascii_uppercase());
    }
    let quoted = value.starts_with('"');
    let value = if quoted {
        value.strip_prefix('"')?.strip_suffix('"')?
    } else {
        value
    };
    let mut bytes = value.bytes();
    let mut raw = Vec::with_capacity(value.len());
    while let Some(b) = bytes.next() {
        match b {
            b'\\' => {
                let c = bytes.next()?;
                if c.is_ascii_hexdigit() {
                    let high = (c as char).to_digit(16)?;
                    let low = (bytes.next()? as char).to_digit(16)?;
                    raw.push((high * 16 + low) as u8);
                } else if b" \t\r\n\"#+,;<>\\=".contains(&c) {
                    raw.push(c);
                } else {
                    return None;
                }
            }
            b'"' => return None,
            b'<' | b'>' if !quoted => return None,
            _ => raw.push(b),
        }
    }

    // Non-text octets use the leading '#' hexadecimal representation.
    // Reject malformed UTF-8 in string values instead of returning a
    // truncated array if one relative name cannot be represented.
    std::str::from_utf8(&raw).ok()?;

    // Like Wine's LDAPv3 and UFN projections, canonicalize special characters
    // and non-ASCII UTF-8 octets as uppercase hex pairs, including escaped NUL.
    let mut result = String::with_capacity(raw.len());
    for (i, &b) in raw.iter().enumerate() {
        if b == 0
            || !b.is_ascii()
            || b"\"+,;<>\\=".contains(&b)
            || (WHITESPACE.contains(&(b as char)) && (i == 0 || i + 1 == raw.len()))
            || (b == b'#' && i == 0)
        {
            let [hi, lo] = super::hex_pair(b);
            result.push('\\');
            result.push(hi as char);
            result.push(lo as char);
        } else {
            result.push(b as char);
        }
        if result.len() > super::MAX_BER_LEN {
            return None;
        }
    }
    Some(result)
}

fn parse_type(text: &str) -> Option<&str> {
    // In the permissive LDAP syntax, strip attribute description options
    // (such as ;lang-en) when converting to the LDAPv3 name representation.
    let mut parts = text.trim_matches(WHITESPACE).split(';');
    let kind = parts.next()?;
    if !valid_type(kind)
        || parts.any(|option| {
            option.is_empty()
                || !option
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return None;
    }
    Some(kind)
}

fn parse(text: &str, allow_untyped: bool) -> Option<Vec<RelativeName<'_>>> {
    parse_bounded(text, allow_untyped, super::MAX_BER_LEN)
}

// The text alone is a poor bound on memory consumption. Even "a=," creates
// a separate Vec, Attribute and String. Charge both decoded data and records.
fn parse_bounded(
    text: &str,
    allow_untyped: bool,
    mut budget: usize,
) -> Option<Vec<RelativeName<'_>>> {
    if text.len() > budget {
        return None;
    }
    if text.is_empty() {
        return Some(Vec::new());
    }
    let mut names = Vec::new();
    let mut fields = Vec::new();
    let mut start = 0;
    let mut equals = None;
    let mut quoted = false;
    let mut escaped = false;
    // A synthetic final separator closes the last field. Only unescaped
    // ASCII punctuation outside quotes is structural, so slicing by these
    // byte offsets is valid even when the name contains UTF-8.
    for (i, b) in text.bytes().chain([b',']).enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        match b {
            b'\\' => escaped = true,
            b'"' => quoted = !quoted,
            _ if quoted => {}
            b'=' if equals.is_none() => equals = Some(i),
            b';' if equals.is_none() && !allow_untyped => {}
            b',' | b';' | b'+' => {
                let (kind, value) = if let Some(eq) = equals.take() {
                    (parse_type(&text[start..eq])?, &text[eq + 1..i])
                } else if allow_untyped && !text[start..i].trim().is_empty() {
                    ("", &text[start..i])
                } else {
                    return None;
                };
                budget = budget.checked_sub(std::mem::size_of::<Attribute<'_>>())?;
                let value = normalized_value(value)?;
                budget = budget.checked_sub(value.len())?;
                if fields.is_empty() {
                    // Most RDNs have just one attribute.
                    fields.try_reserve_exact(1).ok()?;
                } else {
                    fields.try_reserve(1).ok()?;
                }
                fields.push(Attribute { kind, value });
                if b != b'+' {
                    budget = budget.checked_sub(std::mem::size_of::<RelativeName<'_>>())?;
                    names.try_reserve(1).ok()?;
                    names.push(std::mem::take(&mut fields));
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    // A dangling slash or open quote would have consumed the sentinel.
    (start == text.len() + 1).then_some(names)
}

fn render_rdn(fields: &[Attribute<'_>], omit_types: bool) -> String {
    let mut text = String::new();
    for (i, field) in fields.iter().enumerate() {
        if i != 0 {
            text.push_str(if omit_types { " + " } else { "+" });
        }
        if !omit_types {
            text.push_str(field.kind);
            text.push('=');
        }
        text.push_str(&field.value);
    }
    text
}

pub(super) fn explode(text: &str, omit_types: bool) -> Option<Vec<String>> {
    Some(
        parse(text, false)?
            .iter()
            .map(|rdn| render_rdn(rdn, omit_types))
            .collect(),
    )
}

pub(super) fn to_ufn(text: &str) -> Option<String> {
    let names = parse(text, false)?;
    // Wine groups a suffix of single-valued domain components into one name.
    let domain_start = names
        .iter()
        .rposition(|rdn| {
            rdn.len() != 1
                || !rdn[0].kind.eq_ignore_ascii_case("dc")
                || rdn[0].value.starts_with('#')
        })
        .map_or(0, |i| i + 1);
    let mut result = String::new();
    for (i, rdn) in names.iter().enumerate() {
        if i != 0 {
            result.push_str(if i > domain_start { "." } else { ", " });
        }
        if i < domain_start {
            result.push_str(&render_rdn(rdn, true));
        } else {
            // The domain suffix is emitted as display text, not escaped RDNs.
            // Wine's bundled libldap/getdn.c requires printable LDIF values
            // here. An empty or binary label cannot form that representation.
            let label = super::unescape_ldap_value(&rdn[0].value).ok()?;
            if label.is_empty()
                || matches!(label[0], b' ' | b':' | b'<')
                || label.last() == Some(&b' ')
                || !label.iter().all(|b| (b' '..=b'~').contains(b))
            {
                return None;
            }
            result.push_str(std::str::from_utf8(&label).ok()?);
        }
    }
    Some(result)
}

// WinLDAP returns an owned copy of the original string when normalization
// fails. Apply only the RFC's local default schema. Ambiguous multi-valued
// names and contextual defaults cannot be resolved from the string alone.
pub(super) fn from_ufn(text: &str) -> Option<String> {
    // An option in a fully typed name (cn;lang-en=...) is not a separator
    // between two user-friendly names. Preserve the caller's spelling.
    if text.contains(';') && parse(text, false).is_some() {
        return Some(text.to_owned());
    }
    let mut names = parse(text, true)?;
    if names
        .iter()
        .all(|rdn| rdn.iter().all(|a| !a.kind.is_empty()))
    {
        return Some(text.to_owned());
    }
    if names
        .iter()
        .any(|rdn| rdn.len() > 1 && rdn.iter().any(|a| a.kind.is_empty()))
    {
        return None;
    }
    if names.first()?[0].kind.is_empty() {
        names.first_mut()?[0].kind = "CN";
    }
    if names.last()?[0].kind.is_empty() {
        names.last_mut()?[0].kind = "C";
    }
    if !names
        .iter()
        .flatten()
        .any(|a| a.kind.eq_ignore_ascii_case("O"))
    {
        if let Some(a) = names.iter_mut().flatten().rfind(|a| a.kind.is_empty()) {
            a.kind = "O";
        }
    }
    let mut has_parent = false;
    for rdn in names.iter_mut().rev() {
        if rdn[0].kind.is_empty() {
            if !has_parent {
                return None;
            }
            rdn[0].kind = "OU";
        }
        has_parent |= rdn
            .iter()
            .any(|a| a.kind.eq_ignore_ascii_case("O") || a.kind.eq_ignore_ascii_case("OU"));
    }
    Some(
        names
            .iter()
            .map(|rdn| render_rdn(rdn, false))
            .collect::<Vec<_>>()
            .join(","),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_accounts_for_each_field_and_each_relative_name() {
        let record = std::mem::size_of::<Attribute<'_>>();
        let rdn = std::mem::size_of::<RelativeName<'_>>();
        let two = 2 * record + rdn + 1;
        assert!(parse_bounded("a=+b=x", false, two).is_some());
        assert!(parse_bounded("a=+b=x", false, two - 1).is_none());
        assert!(parse_bounded("a=,b=x", false, two).is_none());
        assert!(parse_bounded("a=,b=x", false, two + rdn).is_some());
        // UTF-8's two bytes become two hex escape sequences.
        assert!(parse_bounded("a=é", false, record + rdn + 5).is_none());
        assert!(parse_bounded("a=é", false, record + rdn + 6).is_some());
    }
}
