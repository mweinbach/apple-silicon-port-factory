// SPDX-License-Identifier: LGPL-2.1-or-later
// Installer field and property formatting adapted from Wine 12.0-rc2
// dlls/msi/{format.c,tests/format.c}, copyright 2005 Mike McCormack
// and Aric Stewart for CodeWeavers.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! The Formatted data type uses inner-to-outer substitutions. Text introduced
//! by a replacement is a value, not another template to execute recursively.

use super::*;
use std::borrow::Cow;

const MAX_NESTING: usize = 64;
const MAX_RESULT: usize = 16 * 1024 * 1024;
const MAX_WORK: usize = MAX_RESULT * 4;

#[derive(Default)]
struct Frame {
    opener: u8,
    value: String,
    substituted: bool,
    missing: bool,
    literal: bool,
    nonnumeric: bool,
}

impl Frame {
    fn append(&mut self, text: &str, budget: &mut usize) -> Result<(), u32> {
        *budget = budget.checked_sub(text.len()).ok_or(ERROR_OUTOFMEMORY)?;
        if text.len() > MAX_RESULT - self.value.len() {
            return Err(ERROR_OUTOFMEMORY);
        }
        self.value
            .try_reserve(text.len())
            .map_err(|_| ERROR_OUTOFMEMORY)?;
        self.value.push_str(text);
        Ok(())
    }

    fn literal_marker(&mut self, token: &str, budget: &mut usize) -> Result<(), u32> {
        self.literal = true;
        self.nonnumeric = true;
        self.append("[", budget)?;
        self.append(token, budget)?;
        self.append("]", budget)
    }

    fn resolve(
        &mut self,
        marker: Frame,
        fields: &[Option<Cow<'_, str>>],
        install: Option<&MsiInstall>,
        budget: &mut usize,
    ) -> Result<(), u32> {
        let token = marker.value.as_str();
        let number = !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit());
        if token.is_empty() || (number && marker.nonnumeric) {
            return self.literal_marker(token, budget);
        }
        if number && !fields.is_empty() {
            let value = token
                .parse::<usize>()
                .ok()
                .and_then(|idx| fields.get(idx))
                .and_then(Option::as_deref);
            if let Some(value) = value {
                self.substituted = true;
                self.append(value, budget)?;
            } else {
                self.missing = true;
            }
            return Ok(());
        }
        let Some(session) = install else {
            // With no installation handle, only record fields are formatted.
            return self.literal_marker(token, budget);
        };
        self.nonnumeric = true;
        let value = match token.as_bytes()[0] {
            b'%' => crate::process::get_env(&token[1..]).map(Cow::Owned),
            b'#' | b'!' | b'$' => {
                feature::format_path(session, char::from(token.as_bytes()[0]), &token[1..])
                    .map(Cow::Owned)
            }
            b'~' if token == "~" => Some(Cow::Borrowed("\0")),
            _ => session
                .properties
                .get(token)
                .map(|s| Cow::Borrowed(s.as_str())),
        };
        match value {
            Some(value) => {
                self.substituted = true;
                self.append(&value, budget)?;
            }
            None => self.missing = true,
        }
        Ok(())
    }

    fn group(&mut self, body: Frame, nested: bool, budget: &mut usize) -> Result<(), u32> {
        self.nonnumeric = true;
        if body.value.is_empty() || (body.missing && !body.literal) {
            return Ok(());
        }
        // In the MSI message resources, double braces enclose optional
        // diagnostic material which is omitted by MsiFormatRecord.
        if body.value.starts_with('{') && body.value.ends_with('}') && body.literal {
            return Ok(());
        }
        if !nested && body.substituted && !body.literal {
            self.append(&body.value, budget)
        } else {
            self.literal = true;
            self.append("{", budget)?;
            self.append(&body.value, budget)?;
            self.append("}", budget)
        }
    }
}

fn render(
    source: &str,
    install: Option<&MsiInstall>,
    fields: &[Option<Cow<'_, str>>],
    budget: &mut usize,
) -> Result<String, u32> {
    let mut stack = Vec::<Frame>::new();
    let mut current = Frame::default();
    let mut rest = source;
    let mut groups = 0;
    while !rest.is_empty() {
        let n = rest.find(['[', ']', '{', '}']).unwrap_or(rest.len());
        if n != 0 {
            current.append(&rest[..n], budget)?;
            rest = &rest[n..];
            continue;
        }
        if let Some(tail) = rest.strip_prefix("[\\") {
            // The escaped character may itself be '[' or ']'. The first
            // following ']' closes this escape, not an enclosing marker.
            if let Some(ch) = tail.chars().next() {
                let size = ch.len_utf8();
                if let Some(end) = tail[size..].find(']') {
                    let consumed = 2 + size + end + 1;
                    current.nonnumeric = true;
                    if install.is_some() {
                        current.append(&tail[..size], budget)?;
                    } else {
                        current.literal = true;
                        current.append(&rest[..consumed], budget)?;
                    }
                    rest = &rest[consumed..];
                    continue;
                }
            }
        }
        let ch = rest.as_bytes()[0];
        match ch {
            b'[' | b'{' => {
                if stack.len() >= MAX_NESTING {
                    return Err(ERROR_OUTOFMEMORY);
                }
                groups += usize::from(ch == b'{');
                stack.push(current);
                current = Frame {
                    opener: ch,
                    ..Frame::default()
                };
            }
            b']' if current.opener == b'[' => {
                let mut parent = stack.pop().ok_or(ERROR_FUNCTION_FAILED)?;
                parent.resolve(current, fields, install, budget)?;
                current = parent;
            }
            b'}' if current.opener == b'{' => {
                groups -= 1;
                let mut parent = stack.pop().ok_or(ERROR_FUNCTION_FAILED)?;
                parent.group(current, groups != 0, budget)?;
                current = parent;
            }
            _ => current.append(&rest[..1], budget)?,
        }
        rest = &rest[1..];
    }
    while let Some(mut parent) = stack.pop() {
        if current.opener == b'[' {
            // Wine leaves templates with an unclosed square marker intact.
            if source.len() > MAX_RESULT {
                return Err(ERROR_OUTOFMEMORY);
            }
            *budget = budget.checked_sub(source.len()).ok_or(ERROR_OUTOFMEMORY)?;
            return Ok(source.to_owned());
        }
        parent.append("{", budget)?;
        parent.append(&current.value, budget)?;
        current = parent;
    }
    Ok(current.value)
}

pub(super) fn format_msi_record_text(
    install: Option<&MsiInstall>,
    rec: &MsiRecord,
) -> Result<String, u32> {
    use std::fmt::Write;
    let mut template = rec.as_string(0);
    if template.is_empty() {
        for i in 1..rec.fields.len() {
            write!(template, "{i}: [{i}] ").map_err(|_| ERROR_OUTOFMEMORY)?;
        }
    }
    let mut budget = MAX_WORK;
    let mut fields = Vec::with_capacity(rec.fields.len());
    fields.push(Some(Cow::Borrowed(template.as_str())));
    for field in rec.fields.iter().skip(1) {
        let value = match field {
            FieldVal::Int(n) => Some(Cow::Owned(n.to_string())),
            FieldVal::Str(s) if install.is_some() && s.contains(['[', '{']) => {
                let text = render(s, install, &[], &mut budget)?;
                (!text.is_empty()).then_some(Cow::Owned(text))
            }
            FieldVal::Str(s) if !s.is_empty() => Some(Cow::Borrowed(s.as_str())),
            _ => None,
        };
        fields.push(value);
    }
    render(&template, install, &fields, &mut budget)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(session: Option<&MsiInstall>, template: &str, values: &[&str]) -> String {
        let mut rec = MsiRecord::new(values.len() as u32);
        rec.fields[0] = FieldVal::Str(template.to_owned());
        for (i, value) in values.iter().enumerate() {
            rec.fields[i + 1] = FieldVal::Str((*value).to_owned());
        }
        format_msi_record_text(session, &rec).unwrap()
    }

    #[test]
    fn field_formatting_preserves_unavailable_properties_and_parses_nested_numbers() {
        let vals = ["2", "item", "1", ""];
        for (template, expected) in [
            ("", "1: 2 2: item 3: 1 4:  "),
            ("[[1]]:[01]:[[[3]]]", "item:2:item"),
            ("[2] [0]", "item [2] [0]"),
            ("[1] [~] [2]", "2 [~] item"),
            (r"[\[]x[\]]", r"[\[]x[\]]"),
            ("{[1][3]} {[4]}[2]", "21 item"),
            ("{[1][missing]}", "{2[missing]}"),
            ("{[missing]}[][-1]", "{[missing]}[][-1]"),
            ("[[[1]] [2]", "[[[1]] [2]"),
            ("{{[1]}} [2]", " item"),
        ] {
            assert_eq!(text(None, template, &vals), expected, "{template}");
        }
    }

    #[test]
    fn installation_includes_properties_escapes_groups_and_embedded_nulls() {
        let session = MsiInstall {
            log: None,
            ui_level: INSTALLUILEVEL_NONE,
            db: Arc::new(Mutex::new(MsiDatabase::new(None, true))),
            properties: HashMap::from([
                ("A".into(), "B".into()),
                ("B".into(), "value".into()),
                ("key1".into(), "substituted".into()),
                ("Raw".into(), "[B]".into()),
            ]),
            modes: HashMap::new(),
            feature_attrs: HashMap::new(),
            feature_plan: Default::default(),
            messages: Default::default(),
        };
        for (template, expected) in [
            ("[[A]] [Raw] [2]", "value [B] value"),
            (
                "[key[1]] {name [B]} {x[missing]y}",
                "substituted name value ",
            ),
            ("{literal} {text[1]} {empty[3]}", "{literal} text1 "),
            (r"[\[]literal[\]] [\xtra]", "[literal] x"),
            ("A[~]B", "A\0B"),
            ("[#Missing][!Missing][$Missing]", ""),
            ("[B] {unclosed [B]", "value {unclosed value"),
        ] {
            assert_eq!(
                text(Some(&session), template, &["1", "[B]", ""]),
                expected,
                "{template}"
            );
        }
    }

    #[test]
    fn hostile_nesting_and_repeated_fields_have_bounded_expansion() {
        let mut rec = MsiRecord::new(1);
        rec.fields[0] = FieldVal::Str("[".repeat(MAX_NESTING + 1));
        assert_eq!(format_msi_record_text(None, &rec), Err(ERROR_OUTOFMEMORY));
        let mut budget = 6;
        assert_eq!(
            render(
                "[1][1]",
                None,
                &[None, Some(Cow::Borrowed("data"))],
                &mut budget
            ),
            Err(ERROR_OUTOFMEMORY)
        );
    }
}
