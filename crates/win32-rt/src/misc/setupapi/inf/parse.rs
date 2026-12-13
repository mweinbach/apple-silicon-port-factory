//! Read-only INF grammar and field expansion adapted from Wine 12.0-rc2
//! dlls/setupapi/parser.c and tests/parser.c. Copyright (C) 2002, 2005
//! Alexandre Julliard for CodeWeavers. LGPL-2.1-or-later.
use super::*;

const EXPECTED_SECTION_NAME: u32 = 0xe000_0000;
const BAD_SECTION_NAME_LINE: u32 = 0xe000_0001;
const SECTION_NAME_TOO_LONG: u32 = 0xe000_0002;
const WRONG_INF_STYLE: u32 = 0xe000_0100;
const CLASS_MISMATCH: u32 = 0xe000_0201;

// Limit parsed objects as well as input bytes. A line of only commas can
// otherwise make the allocation for empty fields dwarf the source file.
pub(super) const MAX_ENTRIES: usize = 1 << 19;

pub(super) struct Field {
    pub text: String,
    wide: OnceLock<Vec<u16>>,
}

impl Field {
    fn new(text: &str) -> Self {
        Self {
            text: truncate(text, 511).to_owned(),
            wide: OnceLock::new(),
        }
    }
    pub fn raw_wide(&self) -> LPCWSTR {
        self.wide
            .get_or_init(|| crate::strings::to_wide_z(&self.text))
            .as_ptr()
    }
}

pub(super) struct Line {
    key: Option<Field>,
    pub values: Vec<Field>,
}

impl Line {
    pub fn field(&self, index: u32) -> Option<&Field> {
        match index {
            0 => self
                .key
                .as_ref()
                .or_else(|| (self.values.len() == 1).then(|| &self.values[0])),
            _ => self.values.get((index - 1) as usize),
        }
    }
}

pub(super) struct Section {
    pub name: String,
    pub lines: Vec<Line>,
}

pub(super) struct InfFile {
    pub id: usize,
    pub input_bytes: usize,
    pub entry_count: usize,
    pub filename: String,
    pub style: u32,
    pub user_dirs: Arc<Mutex<HashMap<u32, String>>>,
    pub sections: Vec<Section>,
    section_map: HashMap<String, usize>,
    strings: HashMap<String, String>,
}

// Keep boundaries on complete Unicode scalars when a field is too long.
fn truncate(text: &str, max_units: usize) -> &str {
    if text.len() <= max_units {
        return text;
    }
    let mut left = max_units;
    for (i, c) in text.char_indices() {
        if c.len_utf16() > left {
            return &text[..i];
        }
        left -= c.len_utf16();
    }
    text
}

fn decode(bytes: &[u8]) -> String {
    let wide = bytes.starts_with(&[0xff, 0xfe])
        || (bytes.len() >= 4
            && bytes.len() % 2 == 0
            && bytes
                .iter()
                .take(128)
                .skip(1)
                .step_by(2)
                .filter(|&&c| c == 0)
                .count()
                > bytes.len().min(128) / 4);
    let text = if wide {
        let raw = bytes.strip_prefix(&[0xff, 0xfe]).unwrap_or(bytes);
        let units: Vec<_> = raw
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes))
            .into_owned()
    };
    text.split('\u{1a}')
        .next()
        .unwrap_or_default()
        .replace('\0', " ")
}

// Comments and continuation marks are significant only outside quotes.
// Consecutive quotes inside a quoted field cancel for the purpose of this pass.
fn physical_line(text: &str) -> (&str, bool) {
    let mut quoted = false;
    let mut part = text.trim_start();
    for (i, ch) in part.char_indices() {
        match ch {
            '"' => quoted = !quoted,
            ';' if !quoted => {
                part = &part[..i];
                break;
            }
            _ => (),
        }
    }
    if quoted {
        return (part.trim_end_matches('\r'), false);
    }
    let part = part.trim_end();
    if part.ends_with('\\') {
        (
            part.trim_end_matches(|c: char| c.is_whitespace() || c == '\\'),
            true,
        )
    } else {
        (part, false)
    }
}

fn parse_line(text: &str, budget: &mut usize) -> Result<Line, u32> {
    let mut key = None;
    let mut values = Vec::new();
    let mut field = String::new();
    let mut end = 0;
    let mut quoted = false;
    let mut iter = text.chars().peekable();
    let mut complete = |field: &str| {
        *budget = budget.checked_sub(1).ok_or(8u32)?;
        Ok::<_, u32>(Field::new(field))
    };
    while let Some(ch) = iter.next() {
        match ch {
            '"' if quoted && iter.peek() == Some(&'"') => {
                iter.next();
                field.push('"');
                end = field.len();
            }
            '"' => {
                quoted = !quoted;
                end = field.len();
            }
            ',' | '=' if !quoted && (ch == ',' || (key.is_none() && values.is_empty())) => {
                let parsed = complete(&field[..end])?;
                if ch == '=' {
                    key = Some(parsed);
                } else {
                    values.push(parsed);
                }
                field.clear();
                end = 0;
            }
            ch if !quoted && ch.is_whitespace() => {
                if !field.is_empty() {
                    field.push(ch);
                }
            }
            ch => {
                field.push(ch);
                end = field.len();
            }
        }
    }
    values.push(complete(&field[..end])?);
    Ok(Line { key, values })
}

impl InfFile {
    pub fn parse(
        filename: String,
        data: &[u8],
        class: Option<&str>,
        style: u32,
    ) -> Result<Self, (u32, u32)> {
        let mut file = Self {
            id: next_id(),
            input_bytes: data.len(),
            entry_count: 0,
            user_dirs: Arc::default(),
            filename,
            style: 1,
            sections: Vec::new(),
            section_map: HashMap::new(),
            strings: HashMap::new(),
        };
        let text = decode(data);
        let mut source = text.split('\n').enumerate();
        let mut section = None;
        let mut first_stray = None;
        let mut budget = MAX_ENTRIES;
        while let Some((i, raw)) = source.next() {
            let line_no = i as u32 + 1;
            let trimmed = raw.trim_start();
            if let Some(rest) = trimmed.strip_prefix('[') {
                let (name, _) = rest
                    .split_once(']')
                    .ok_or((BAD_SECTION_NAME_LINE, line_no))?;
                if name.encode_utf16().count() > 255 {
                    return Err((SECTION_NAME_TOO_LONG, line_no));
                }
                let index = *file
                    .section_map
                    .entry(name.to_lowercase())
                    .or_insert_with(|| {
                        file.sections.push(Section {
                            name: name.to_owned(),
                            lines: Vec::new(),
                        });
                        file.sections.len() - 1
                    });
                budget = budget.checked_sub(1).ok_or((8, line_no))?;
                section = Some(index);
                continue;
            }
            let (first, mut more) = physical_line(raw);
            if first.is_empty() && !more {
                continue;
            }
            let mut text = first.to_owned();
            while more {
                let Some((_, next)) = source.next() else {
                    break;
                };
                let (next, continued) = physical_line(next);
                text.push_str(next);
                more = continued;
            }
            if text.is_empty() {
                continue;
            }
            let Some(index) = section else {
                first_stray.get_or_insert(line_no);
                continue;
            };
            let line = parse_line(&text, &mut budget).map_err(|e| (e, line_no))?;
            file.sections[index].lines.push(line);
        }
        if let Some(idx) = file.section_index("strings") {
            for line in &file.sections[idx].lines {
                if let (Some(key), Some(value)) = (line.field(0), line.field(1)) {
                    file.strings
                        .entry(key.text.to_lowercase())
                        .or_insert_with(|| value.text.clone());
                }
            }
        } else if let Some(line) = first_stray {
            return Err((EXPECTED_SECTION_NAME, line));
        }
        let signature = file.value("version", "signature").unwrap_or_default();
        if ["$Chicago$", "$Windows NT$", "$Windows 95$"]
            .iter()
            .any(|s| s.eq_ignore_ascii_case(&signature))
        {
            file.style = 2;
        } else if style & 2 != 0 {
            return Err((WRONG_INF_STYLE, 0));
        }
        if let Some(expected) = class {
            if !file
                .value("version", "class")
                .is_some_and(|name| name.eq_ignore_ascii_case(expected))
            {
                return Err((CLASS_MISMATCH, 0));
            }
        }
        file.entry_count = MAX_ENTRIES - budget;
        Ok(file)
    }

    pub fn section_index(&self, name: &str) -> Option<usize> {
        self.section_map.get(&name.to_lowercase()).copied()
    }

    pub fn matches(&self, line: &Line, key: &str) -> bool {
        line.field(0)
            .is_some_and(|field| self.expand(&field.text).eq_ignore_ascii_case(key))
    }

    pub fn value(&self, section: &str, key: &str) -> Option<String> {
        let lines = &self.sections[self.section_index(section)?].lines;
        let field = lines.iter().find(|l| self.matches(l, key))?.field(1)?;
        Some(self.expand(&field.text))
    }

    pub fn directory(&self, id: u32) -> Option<String> {
        Some(match id {
            0 | 0xffff | u32::MAX => String::new(),
            1 => self.filename.rsplit_once(['\\', '/'])?.0.to_owned(),
            10 => WINDOWS_DIR.to_owned(),
            11 => SYSTEM_DIR.to_owned(),
            12 => format!(r"{}\drivers", SYSTEM_DIR),
            17 => format!(r"{}\inf", WINDOWS_DIR),
            18 => format!(r"{}\Help", WINDOWS_DIR),
            20 => format!(r"{}\Fonts", WINDOWS_DIR),
            21 => format!(r"{}\viewers", SYSTEM_DIR),
            23 => format!(r"{}\spool\drivers\color", SYSTEM_DIR),
            24 | 30 | 54 => WINDOWS_DIR[..3].to_owned(),
            25 => WINDOWS_DIR.to_owned(),
            50 => format!(r"{}\system", WINDOWS_DIR),
            51 => format!(r"{}\spool", SYSTEM_DIR),
            52 => format!(r"{}\spool\drivers", SYSTEM_DIR),
            53 => crate::process::get_env("USERPROFILE")?,
            55 => format!(r"{}\spool\prtprocs\x64", SYSTEM_DIR),
            16419 => crate::process::get_env("ProgramData")?,
            16422 => crate::process::get_env("ProgramFiles")?,
            16425 => format!(r"{}\SysWOW64", WINDOWS_DIR),
            16426 => crate::process::get_env("ProgramFiles(x86)")?,
            16427 => crate::process::get_env("CommonProgramFiles")?,
            16428 => crate::process::get_env("CommonProgramFiles(x86)")?,
            0x8000.. => self.user_dirs.lock().unwrap().get(&id)?.to_owned(),
            _ => return None,
        })
    }

    // String values are substituted once. A value containing another %name%
    // is returned literally, including self-references.
    pub fn expand(&self, text: &str) -> String {
        let mut rest = text;
        let mut out = String::new();
        while let Some((before, tail)) = rest.split_once('%') {
            let Some((key, after)) = tail.split_once('%') else {
                break;
            };
            out.push_str(before);
            if key.is_empty() {
                out.push('%');
            } else if let Some(value) = self.strings.get(&key.to_lowercase()) {
                out.push_str(value);
            } else if let Some(dir) = key.parse::<u32>().ok().and_then(|id| self.directory(id)) {
                out.push_str(if after.starts_with('\\') {
                    dir.trim_end_matches('\\')
                } else {
                    &dir
                });
            } else {
                out.push('%');
                out.push_str(key);
                out.push('%');
            }
            rest = after;
            if out.len() > 4 * 4097 {
                break;
            }
        }
        out.push_str(rest);
        truncate(&out, 4097).to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(text: &str) -> Result<InfFile, (u32, u32)> {
        InfFile::parse(r"X:\inf\fixture.inf".into(), text.as_bytes(), None, 2)
    }

    #[test]
    fn inf_reports_physical_line_numbers_and_validates_win4_signature() {
        assert_eq!(
            parse("[Version]\nSignature=bad").err(),
            Some((WRONG_INF_STYLE, 0))
        );
        assert_eq!(
            parse("bad\n[Version]\nSignature=$CHICAGO$").err(),
            Some((EXPECTED_SECTION_NAME, 1))
        );
        assert_eq!(
            parse("[Version]\nSignature=$CHICAGO$\n[Test").err(),
            Some((BAD_SECTION_NAME_LINE, 3))
        );
        assert_eq!(
            parse(&format!("[{}]", "x".repeat(256))).err(),
            Some((SECTION_NAME_TOO_LONG, 1))
        );
        let f = parse("bad\n[Version]\nSignature=$Windows NT$\n[Strings]\nabc=test").unwrap();
        assert_eq!(f.value("STRINGS", "abc").as_deref(), Some("test"));
    }

    #[test]
    fn inf_handles_quoting_repeated_sections_continuations_and_one_pass_strings() {
        let f=parse("[Version]\r\nSignature=\"$Windows NT$\"\r\n[Data]\nAb\"Cd\" = \" a,;b \"\"ok\"\" \",\\ ; comment\n  more,,x=1\n[data]\n%name%=%loop%,%%,%1%\\file,%bad%\n[Strings]\nNAME=a\nloop=%name%\n").unwrap();
        let lines = &f.sections[f.section_index("DATA").unwrap()].lines;
        assert_eq!(lines.len(), 2);
        assert!(f.matches(&lines[0], "abcd"));
        assert_eq!(
            lines[0]
                .values
                .iter()
                .map(|v| v.text.as_str())
                .collect::<Vec<_>>(),
            [" a,;b \"ok\" ", "more", "", "x=1"]
        );
        assert!(f.matches(&lines[1], "a"));
        assert_eq!(
            lines[1]
                .values
                .iter()
                .map(|v| f.expand(&v.text))
                .collect::<Vec<_>>(),
            ["%name%", "%", r"X:\inf\file", "%bad%"]
        );
    }
}
