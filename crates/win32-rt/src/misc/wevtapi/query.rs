//! Structured XML `<QueryList>` parser and lightweight XPath matcher for `wevtapi`.

use super::{EvtRecord, ERROR_EVT_INVALID_QUERY};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SelectClause {
    pub query_id: u32,
    pub path: String,
    pub xpath: Predicate,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SuppressClause {
    pub query_id: u32,
    pub path: String,
    pub xpath: Predicate,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ParsedQueryList {
    pub selects: Vec<SelectClause>,
    pub suppresses: Vec<SuppressClause>,
}

pub(super) fn is_structured_xml_query(q: &str) -> bool {
    q.trim_start().starts_with('<')
}

fn skip_ws_and_comments(mut s: &str) -> Result<&str, u32> {
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix("<!--") {
            let Some(end) = rest.find("-->") else {
                return Err(ERROR_EVT_INVALID_QUERY);
            };
            s = &rest[end + 3..];
        } else {
            return Ok(s);
        }
    }
}

/// Parse an attribute value (`Name="value"` or `Name='value'`) case-insensitively on `Name`.
fn parse_attr(attrs: &str, name: &str) -> Result<Option<String>, u32> {
    let mut rem = attrs;
    while !rem.is_empty() {
        rem = rem.trim_start();
        if rem.is_empty() {
            break;
        }
        let name_end = rem
            .find(|c: char| c.is_ascii_whitespace() || c == '=')
            .ok_or(ERROR_EVT_INVALID_QUERY)?;
        let key = &rem[..name_end];
        if key.is_empty() {
            return Err(ERROR_EVT_INVALID_QUERY);
        }
        rem = rem[name_end..].trim_start();
        let Some(after_eq) = rem.strip_prefix('=') else {
            return Err(ERROR_EVT_INVALID_QUERY);
        };
        rem = after_eq.trim_start();
        let mut chars = rem.chars();
        let quote = match chars.next() {
            Some('"') => '"',
            Some('\'') => '\'',
            _ => return Err(ERROR_EVT_INVALID_QUERY),
        };
        let rest = chars.as_str();
        let close = rest.find(quote).ok_or(ERROR_EVT_INVALID_QUERY)?;
        let val = &rest[..close];
        rem = &rest[close + 1..];
        if key.eq_ignore_ascii_case(name) {
            return Ok(Some(val.to_string()));
        }
    }
    Ok(None)
}

/// Find the end of an XML opening/self-closing tag (`>`), respecting quoted attribute values.
fn find_tag_end(s: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (idx, ch) in s.char_indices() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                } else if ch == '>' {
                    return Some(idx);
                }
            }
        }
    }
    None
}

/// Find a closing tag `</TagName>` case-insensitively, returning `(content_end, after_close_tag)`.
fn find_closing_tag(s: &str, tag: &str) -> Option<(usize, usize)> {
    let mut pos = 0usize;
    while let Some(rel) = s[pos..].find("</") {
        let start = pos + rel;
        let after = &s[start + 2..];
        if after.get(..tag.len()).is_some_and(|prefix| prefix.eq_ignore_ascii_case(tag)) {
            let tail = &after[tag.len()..];
            let trimmed = tail.trim_start();
            if trimmed.starts_with('>') {
                let ws_len = tail.len() - trimmed.len();
                let end = start + 2 + tag.len() + ws_len + 1;
                return Some((start, end));
            }
        }
        pos = start + 2;
    }
    None
}

fn strip_tag_prefix<'a>(s: &'a str, tag: &str) -> Option<&'a str> {
    if !s.starts_with('<') {
        return None;
    }
    let after = &s[1..];
    if !after.get(..tag.len())?.eq_ignore_ascii_case(tag) {
        return None;
    }
    let rest = &after[tag.len()..];
    match rest.chars().next() {
        Some(c) if matches!(c, '>' | '/') || c.is_ascii_whitespace() => Some(rest),
        _ => None,
    }
}

pub(super) fn parse_query_list(xml: &str, default_path: Option<&str>) -> Result<ParsedQueryList, u32> {
    let mut rem = skip_ws_and_comments(xml)?;
    let Some(after_ql) = strip_tag_prefix(rem, "QueryList") else {
        return Err(ERROR_EVT_INVALID_QUERY);
    };
    let ql_end = find_tag_end(after_ql).ok_or(ERROR_EVT_INVALID_QUERY)?;
    if after_ql[..ql_end].trim_end().ends_with('/') {
        // Empty self-closing `<QueryList/>` has no queries.
        return Err(ERROR_EVT_INVALID_QUERY);
    }
    let after_open = &after_ql[ql_end + 1..];
    let (body_end, after_close) =
        find_closing_tag(after_open, "QueryList").ok_or(ERROR_EVT_INVALID_QUERY)?;
    if !skip_ws_and_comments(&after_open[after_close..])?.is_empty() {
        return Err(ERROR_EVT_INVALID_QUERY);
    }

    let mut selects = Vec::new();
    let mut suppresses = Vec::new();
    rem = skip_ws_and_comments(&after_open[..body_end])?;
    while !rem.is_empty() {
        let Some(after_q) = strip_tag_prefix(rem, "Query") else {
            return Err(ERROR_EVT_INVALID_QUERY);
        };
        let q_tag_end = find_tag_end(after_q).ok_or(ERROR_EVT_INVALID_QUERY)?;
        let q_attrs_raw = &after_q[..q_tag_end];
        if q_attrs_raw.trim_end().ends_with('/') {
            return Err(ERROR_EVT_INVALID_QUERY);
        }
        let query_id = match parse_attr(q_attrs_raw, "Id")? {
            Some(v) => v.trim().parse::<u32>().map_err(|_| ERROR_EVT_INVALID_QUERY)?,
            None => 0,
        };
        let query_path = parse_attr(q_attrs_raw, "Path")?;
        let after_q_open = &after_q[q_tag_end + 1..];
        let (q_body_end, q_after_close) =
            find_closing_tag(after_q_open, "Query").ok_or(ERROR_EVT_INVALID_QUERY)?;

        let mut inner = skip_ws_and_comments(&after_q_open[..q_body_end])?;
        while !inner.is_empty() {
            let (is_select, after_child) = if let Some(r) = strip_tag_prefix(inner, "Select") {
                (true, r)
            } else if let Some(r) = strip_tag_prefix(inner, "Suppress") {
                (false, r)
            } else {
                return Err(ERROR_EVT_INVALID_QUERY);
            };
            let tag_name = if is_select { "Select" } else { "Suppress" };
            let child_end = find_tag_end(after_child).ok_or(ERROR_EVT_INVALID_QUERY)?;
            let raw_attrs = &after_child[..child_end];
            let (attrs_part, self_closing) = match raw_attrs.trim_end().strip_suffix('/') {
                Some(a) => (a, true),
                None => (raw_attrs, false),
            };
            let clause_path = parse_attr(attrs_part, "Path")?
                .or_else(|| query_path.clone())
                .or_else(|| default_path.map(str::to_string))
                .unwrap_or_default();
            if clause_path.is_empty() {
                return Err(ERROR_EVT_INVALID_QUERY);
            }
            let (xpath_raw, next_inner) = if self_closing {
                ("*", &after_child[child_end + 1..])
            } else {
                let after_child_open = &after_child[child_end + 1..];
                let (c_end, c_after) =
                    find_closing_tag(after_child_open, tag_name).ok_or(ERROR_EVT_INVALID_QUERY)?;
                (&after_child_open[..c_end], &after_child_open[c_after..])
            };
            let xpath = Predicate::parse(xpath_raw)?;
            if is_select {
                selects.push(SelectClause {
                    query_id,
                    path: clause_path,
                    xpath,
                });
            } else {
                suppresses.push(SuppressClause {
                    query_id,
                    path: clause_path,
                    xpath,
                });
            }
            inner = skip_ws_and_comments(next_inner)?;
        }
        rem = skip_ws_and_comments(&after_q_open[q_after_close..])?;
    }

    if selects.is_empty() {
        return Err(ERROR_EVT_INVALID_QUERY);
    }
    Ok(ParsedQueryList { selects, suppresses })
}

/// Reject unsupported selectors before opening a handle, including on
/// empty channels. A failed predicate must never broaden the query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Predicate {
    All,
    EventId(u32),
    Level(u8),
}

impl Predicate {
    pub(super) fn parse(xpath: &str) -> Result<Self, u32> {
        let s = xpath.trim();
        if matches!(s, "" | "*") {
            return Ok(Self::All);
        }
        let mut expr = s.strip_prefix("*[System[")
            .and_then(|r| r.strip_suffix("]]"))
            .ok_or(ERROR_EVT_INVALID_QUERY)?.trim();
        while expr.starts_with('(') && expr.ends_with(')') {
            expr = expr[1..expr.len() - 1].trim();
        }
        let (lhs, rhs) = expr.split_once('=').ok_or(ERROR_EVT_INVALID_QUERY)?;
        let rhs = rhs.trim();
        match lhs.trim() {
            "EventID" => rhs.parse().map(Self::EventId).map_err(|_| ERROR_EVT_INVALID_QUERY),
            "Level" => rhs.parse().map(Self::Level).map_err(|_| ERROR_EVT_INVALID_QUERY),
            _ => Err(ERROR_EVT_INVALID_QUERY),
        }
    }

    pub(super) fn matches(self, record: &EvtRecord) -> bool {
        match self {
            Self::All => true,
            Self::EventId(id) => u32::from(record.event_id) == id,
            Self::Level(level) => record.level == level,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unknown_predicates_and_malformed_unicode_tags() {
        for expr in ["*[System[(Level=1 or EventID=2)]]", "*[System[Level=256]]", "arbitrary"] {
            assert_eq!(Predicate::parse(expr), Err(ERROR_EVT_INVALID_QUERY));
        }
        for xml in ["<QueryLis界/>", "<QueryList></QueryLis界>"] {
            assert_eq!(parse_query_list(xml, None), Err(ERROR_EVT_INVALID_QUERY));
        }
        assert_eq!(Predicate::parse("*[System[(Level=1)]]"), Ok(Predicate::Level(1)));
    }
}
