//! Minimal Apple XML plist 1.0 parser/serializer (with `plutil` conversion for binary plists).
use crate::bundle_codesign::{base64_decode, base64_encode};
use anyhow::{anyhow, bail, ensure, Context, Result};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub type Dictionary = BTreeMap<String, Value>;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Dictionary(Dictionary),
    Array(Vec<Value>),
    String(String),
    Data(Vec<u8>),
    Date(SystemTime),
    Integer(i64),
    Real(f64),
    Boolean(bool),
}

impl From<String> for Value {
    fn from(s: String) -> Self {
        Self::String(s)
    }
}
impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Self::String(s.to_owned())
    }
}
impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Self::Boolean(b)
    }
}
impl From<i64> for Value {
    fn from(n: i64) -> Self {
        Self::Integer(n)
    }
}
impl From<SystemTime> for Value {
    fn from(t: SystemTime) -> Self {
        Self::Date(t)
    }
}
impl From<Dictionary> for Value {
    fn from(d: Dictionary) -> Self {
        Self::Dictionary(d)
    }
}

impl Value {
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let bytes = fs::read(path).with_context(|| format!("reading plist {}", path.display()))?;
        Self::from_bytes(&bytes)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.starts_with(b"bplist") {
            let mut child = Command::new("/usr/bin/plutil")
                .args(["-convert", "xml1", "-o", "-", "-"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .context("spawning plutil for binary plist")?;
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(bytes)?;
            }
            let out = child.wait_with_output()?;
            ensure!(
                out.status.success(),
                "plutil failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
            return Self::from_reader_xml(&out.stdout);
        }
        Self::from_reader_xml(bytes)
    }

    pub fn from_reader_xml(bytes: &[u8]) -> Result<Self> {
        let s = std::str::from_utf8(bytes).context("plist XML is not UTF-8")?;
        let s = s.strip_prefix('\u{feff}').unwrap_or(s);
        let mut p = Parser { src: s, pos: 0 };
        p.skip_prolog()?;
        let (tag, attrs_self_close) = p.read_open_tag()?;
        ensure!(tag == "plist", "expected <plist>, got <{tag}>");
        if attrs_self_close {
            bail!("empty <plist/> element");
        }
        p.skip_ws_and_comments()?;
        let val = p.parse_value(0)?;
        p.skip_ws_and_comments()?;
        p.expect_close_tag("plist")?;
        Ok(val)
    }

    pub fn to_file_xml(&self, path: impl AsRef<Path>) -> Result<()> {
        fs::write(path, self.to_xml_string())?;
        Ok(())
    }

    pub fn to_xml_string(&self) -> String {
        let mut out = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\">\n",
        );
        self.write_xml(&mut out, 0);
        out.push_str("</plist>\n");
        out
    }

    fn write_xml(&self, out: &mut String, depth: usize) {
        let indent = |o: &mut String, d: usize| {
            for _ in 0..d {
                o.push('\t');
            }
        };
        indent(out, depth);
        match self {
            Self::Dictionary(map) => {
                if map.is_empty() {
                    out.push_str("<dict/>\n");
                    return;
                }
                out.push_str("<dict>\n");
                for (k, v) in map {
                    indent(out, depth + 1);
                    out.push_str("<key>");
                    write_escaped(out, k);
                    out.push_str("</key>\n");
                    v.write_xml(out, depth + 1);
                }
                indent(out, depth);
                out.push_str("</dict>\n");
            }
            Self::Array(items) => {
                if items.is_empty() {
                    out.push_str("<array/>\n");
                    return;
                }
                out.push_str("<array>\n");
                for v in items {
                    v.write_xml(out, depth + 1);
                }
                indent(out, depth);
                out.push_str("</array>\n");
            }
            Self::String(s) => {
                out.push_str("<string>");
                write_escaped(out, s);
                out.push_str("</string>\n");
            }
            Self::Data(b) => {
                out.push_str("<data>");
                out.push_str(&base64_encode(b));
                out.push_str("</data>\n");
            }
            Self::Date(t) => {
                out.push_str("<date>");
                out.push_str(&format_iso_date(*t));
                out.push_str("</date>\n");
            }
            Self::Integer(n) => {
                out.push_str(&format!("<integer>{n}</integer>\n"));
            }
            Self::Real(x) => {
                out.push_str(&format!("<real>{x}</real>\n"));
            }
            Self::Boolean(true) => out.push_str("<true/>\n"),
            Self::Boolean(false) => out.push_str("<false/>\n"),
        }
    }

    pub fn into_dictionary(self) -> Option<Dictionary> {
        match self {
            Self::Dictionary(d) => Some(d),
            _ => None,
        }
    }
    pub fn as_dictionary(&self) -> Option<&Dictionary> {
        match self {
            Self::Dictionary(d) => Some(d),
            _ => None,
        }
    }
    pub fn as_dictionary_mut(&mut self) -> Option<&mut Dictionary> {
        match self {
            Self::Dictionary(d) => Some(d),
            _ => None,
        }
    }
    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Self::Array(a) => Some(a),
            _ => None,
        }
    }
    pub fn as_string(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_data(&self) -> Option<&[u8]> {
        match self {
            Self::Data(b) => Some(b),
            _ => None,
        }
    }
    pub fn as_date(&self) -> Option<SystemTime> {
        match self {
            Self::Date(t) => Some(*t),
            _ => None,
        }
    }
    pub fn as_boolean(&self) -> Option<bool> {
        match self {
            Self::Boolean(b) => Some(*b),
            _ => None,
        }
    }
}

fn write_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
}

fn unescape(raw: &str) -> Result<String> {
    if !raw.contains('&') {
        return Ok(raw.to_owned());
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let semi = after
            .find(';')
            .ok_or_else(|| anyhow!("unterminated XML entity in plist"))?;
        let ent = &after[..semi];
        match ent {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            s if s.starts_with("#x") || s.starts_with("#X") => {
                let cp = u32::from_str_radix(&s[2..], 16).context("invalid hex XML entity")?;
                out.push(char::from_u32(cp).context("invalid Unicode code point")?);
            }
            s if s.starts_with('#') => {
                let cp = s[1..].parse::<u32>().context("invalid decimal XML entity")?;
                out.push(char::from_u32(cp).context("invalid Unicode code point")?);
            }
            other => bail!("unknown XML entity &{other};"),
        }
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = m as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

fn parse_iso_date(s: &str) -> Result<SystemTime> {
    let s = s.trim();
    ensure!(s.len() >= 20, "invalid plist date: {s}");
    let b = s.as_bytes();
    ensure!(
        b[4] == b'-' && b[7] == b'-' && b[10] == b'T' && b[13] == b':' && b[16] == b':',
        "invalid plist date: {s}"
    );
    let y: i64 = s[0..4].parse()?;
    let mo: u32 = s[5..7].parse()?;
    let d: u32 = s[8..10].parse()?;
    let h: u64 = s[11..13].parse()?;
    let mi: u64 = s[14..16].parse()?;
    let se: u64 = s[17..19].parse()?;
    ensure!(
        (1..=12).contains(&mo) && (1..=31).contains(&d) && h < 24 && mi < 60 && se <= 60,
        "out-of-range plist date: {s}"
    );
    let mut tail = &s[19..];
    let mut nanos = 0u32;
    if let Some(after_dot) = tail.strip_prefix('.') {
        let digits = after_dot
            .bytes()
            .take_while(u8::is_ascii_digit)
            .count();
        ensure!(digits > 0, "invalid fractional seconds in plist date: {s}");
        let mut scale = 100_000_000u32;
        for &c in &after_dot.as_bytes()[..digits.min(9)] {
            nanos += u32::from(c - b'0') * scale;
            scale /= 10;
        }
        tail = &after_dot[digits..];
    }
    let offset_secs: i64 = if tail == "Z" {
        0
    } else if tail.len() == 6
        && (tail.starts_with('+') || tail.starts_with('-'))
        && tail.as_bytes()[3] == b':'
    {
        let oh: i64 = tail[1..3].parse()?;
        let om: i64 = tail[4..6].parse()?;
        let sign = if tail.starts_with('-') { -1 } else { 1 };
        sign * (oh * 3600 + om * 60)
    } else {
        bail!("invalid timezone in plist date: {s}");
    };
    let secs = days_from_civil(y, mo, d) * 86_400 + (h * 3600 + mi * 60 + se) as i64 - offset_secs;
    if secs >= 0 {
        UNIX_EPOCH
            .checked_add(Duration::new(secs as u64, nanos))
            .context("plist date overflow")
    } else {
        let back = Duration::new((-secs) as u64, 0) - Duration::from_nanos(nanos as u64);
        UNIX_EPOCH.checked_sub(back).context("plist date underflow")
    }
}

pub(crate) fn format_iso_date(t: SystemTime) -> String {
    let dur = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = dur.as_secs();
    let days = (secs / 86_400) as i64;
    let sod = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        sod / 3_600,
        (sod % 3_600) / 60,
        sod % 60
    )
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn skip_ws_and_comments(&mut self) -> Result<()> {
        loop {
            let trimmed = self.rest().trim_start();
            self.pos = self.src.len() - trimmed.len();
            if let Some(after) = self.rest().strip_prefix("<!--") {
                let end = after.find("-->").context("unterminated XML comment")?;
                self.pos += 4 + end + 3;
            } else {
                return Ok(());
            }
        }
    }

    fn skip_prolog(&mut self) -> Result<()> {
        loop {
            self.skip_ws_and_comments()?;
            if let Some(after) = self.rest().strip_prefix("<?") {
                let end = after.find("?>").context("unterminated XML processing instruction")?;
                self.pos += 2 + end + 2;
            } else if let Some(after) = self.rest().strip_prefix("<!DOCTYPE") {
                let end = after.find('>').context("unterminated DOCTYPE")?;
                self.pos += 9 + end + 1;
            } else {
                return Ok(());
            }
        }
    }

    fn read_open_tag(&mut self) -> Result<(&'a str, bool)> {
        self.skip_ws_and_comments()?;
        let rest = self
            .rest()
            .strip_prefix('<')
            .ok_or_else(|| anyhow!("expected '<' at byte {}", self.pos))?;
        ensure!(!rest.starts_with('/'), "unexpected closing tag at byte {}", self.pos);
        let gt = rest.find('>').context("unterminated XML tag")?;
        let inner = &rest[..gt];
        let (inner, self_close) = match inner.strip_suffix('/') {
            Some(s) => (s.trim(), true),
            None => (inner.trim(), false),
        };
        let name_len = inner
            .bytes()
            .take_while(|b| !b.is_ascii_whitespace())
            .count();
        ensure!(name_len > 0, "empty XML tag");
        self.pos += 1 + gt + 1;
        Ok((&inner[..name_len], self_close))
    }

    fn expect_close_tag(&mut self, expected: &str) -> Result<()> {
        let rest = self
            .rest()
            .strip_prefix("</")
            .ok_or_else(|| anyhow!("expected </{expected}> at byte {}", self.pos))?;
        let gt = rest.find('>').context("unterminated closing tag")?;
        let name = rest[..gt].trim();
        ensure!(name == expected, "expected </{expected}>, got </{name}>");
        self.pos += 2 + gt + 1;
        Ok(())
    }

    fn read_text(&mut self, tag: &str) -> Result<String> {
        let lt = self
            .rest()
            .find('<')
            .ok_or_else(|| anyhow!("unterminated <{tag}>"))?;
        let raw = &self.rest()[..lt];
        self.pos += lt;
        self.expect_close_tag(tag)?;
        unescape(raw)
    }

    fn parse_value(&mut self, depth: usize) -> Result<Value> {
        ensure!(depth < 64, "plist nesting too deep");
        let (tag, self_close) = self.read_open_tag()?;
        match tag {
            "true" => {
                ensure!(self_close, "<true> must be self-closing");
                Ok(Value::Boolean(true))
            }
            "false" => {
                ensure!(self_close, "<false> must be self-closing");
                Ok(Value::Boolean(false))
            }
            "string" => Ok(Value::String(if self_close {
                String::new()
            } else {
                self.read_text("string")?
            })),
            "data" => Ok(Value::Data(if self_close {
                Vec::new()
            } else {
                base64_decode(&self.read_text("data")?)?
            })),
            "date" => {
                ensure!(!self_close, "empty <date/>");
                Ok(Value::Date(parse_iso_date(&self.read_text("date")?)?))
            }
            "integer" => {
                ensure!(!self_close, "empty <integer/>");
                let text = self.read_text("integer")?;
                let t = text.trim();
                let n = if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                    u64::from_str_radix(hex, 16)? as i64
                } else {
                    t.parse::<i64>()?
                };
                Ok(Value::Integer(n))
            }
            "real" => {
                ensure!(!self_close, "empty <real/>");
                Ok(Value::Real(self.read_text("real")?.trim().parse::<f64>()?))
            }
            "array" => {
                if self_close {
                    return Ok(Value::Array(Vec::new()));
                }
                let mut items = Vec::new();
                loop {
                    self.skip_ws_and_comments()?;
                    if self.rest().starts_with("</array") {
                        self.expect_close_tag("array")?;
                        return Ok(Value::Array(items));
                    }
                    items.push(self.parse_value(depth + 1)?);
                }
            }
            "dict" => {
                if self_close {
                    return Ok(Value::Dictionary(Dictionary::new()));
                }
                let mut map = Dictionary::new();
                loop {
                    self.skip_ws_and_comments()?;
                    if self.rest().starts_with("</dict") {
                        self.expect_close_tag("dict")?;
                        return Ok(Value::Dictionary(map));
                    }
                    let (kt, kself) = self.read_open_tag()?;
                    ensure!(kt == "key", "expected <key> inside <dict>, got <{kt}>");
                    let key = if kself {
                        String::new()
                    } else {
                        self.read_text("key")?
                    };
                    let val = self.parse_value(depth + 1)?;
                    map.insert(key, val);
                }
            }
            other => bail!("unsupported plist tag <{other}>"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle_common::TempDirGuard;

    #[test]
    fn roundtrips_xml_and_reads_binary_plist() -> Result<()> {
        let xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <!-- comment -->
  <key>App</key><string>A &amp; B &lt;1&gt;</string>
  <key>Empty</key><string/>
  <key>Flag</key><true/>
  <key>Off</key><false/>
  <key>Num</key><integer>42</integer>
  <key>Hex</key><integer>0x10</integer>
  <key>Data</key><data>
    aGVsbG8=
  </data>
  <key>When</key><date>2026-01-06T01:20:42Z</date>
  <key>List</key><array><string>x</string><dict/></array>
</dict>
</plist>"#;
        let v = Value::from_reader_xml(xml)?;
        let d = v.as_dictionary().unwrap();
        assert_eq!(d["App"].as_string(), Some("A & B <1>"));
        assert_eq!(d["Empty"].as_string(), Some(""));
        assert_eq!(d["Flag"].as_boolean(), Some(true));
        assert_eq!(d["Off"].as_boolean(), Some(false));
        assert_eq!(d["Num"], Value::Integer(42));
        assert_eq!(d["Hex"], Value::Integer(16));
        assert_eq!(d["Data"].as_data(), Some(b"hello".as_slice()));
        assert_eq!(d["When"].as_date(), Some(UNIX_EPOCH + Duration::from_secs(1_767_662_442)));
        assert_eq!(d["List"].as_array().unwrap().len(), 2);

        let re = Value::from_reader_xml(v.to_xml_string().as_bytes())?;
        assert_eq!(re, v);

        #[cfg(target_os = "macos")]
        {
            let tmp = TempDirGuard::create_private("plist-test")?;
            let path = tmp.path().join("Info.plist");
            v.to_file_xml(&path)?;
            assert!(Command::new("/usr/bin/plutil").args(["-lint"]).arg(&path).status()?.success());
            let bin = tmp.path().join("Info.bplist");
            assert!(Command::new("/usr/bin/plutil")
                .args(["-convert", "binary1", "-o"])
                .arg(&bin)
                .arg(&path)
                .status()?
                .success());
            assert_eq!(Value::from_file(&bin)?, v);
        }
        Ok(())
    }
}
