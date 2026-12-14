//! Message formatting, standard Winmeta.xml tables, insert expansion, and `<RenderingInfo>` XML
//! helpers for `EvtFormatMessage`.

use super::{
    EvtRecord, ERROR_EVT_UNRESOLVED_VALUE_INSERT, EVT_VARIANT, EVT_VARIANT_TYPE_ARRAY,
    EVT_VARIANT_TYPE_MASK, EVT_VAR_TYPE_ANSI_STRING, EVT_VAR_TYPE_BINARY, EVT_VAR_TYPE_BOOLEAN,
    EVT_VAR_TYPE_BYTE, EVT_VAR_TYPE_DOUBLE, EVT_VAR_TYPE_EVT_XML, EVT_VAR_TYPE_FILETIME,
    EVT_VAR_TYPE_GUID, EVT_VAR_TYPE_HEX_INT32, EVT_VAR_TYPE_HEX_INT64, EVT_VAR_TYPE_INT16,
    EVT_VAR_TYPE_INT32, EVT_VAR_TYPE_INT64, EVT_VAR_TYPE_NULL, EVT_VAR_TYPE_SBYTE,
    EVT_VAR_TYPE_SINGLE, EVT_VAR_TYPE_SIZE_T, EVT_VAR_TYPE_STRING, EVT_VAR_TYPE_SYSTIME,
    EVT_VAR_TYPE_UINT16, EVT_VAR_TYPE_UINT32, EVT_VAR_TYPE_UINT64,
};
use crate::strings::{from_ansi, from_wide};
use crate::types::err::ERROR_INVALID_PARAMETER;
use crate::types::{EPOCH_DIFF_100NS, GUID, LPCSTR, LPCWSTR, SYSTEMTIME};

/// Standard `Winmeta.xml` event level names (`WINEVENT_LEVEL_*`).
pub(super) fn winmeta_level(level: u8) -> Option<&'static str> {
    match level {
        0 => Some("LogAlways"),
        1 => Some("Critical"),
        2 => Some("Error"),
        3 => Some("Warning"),
        4 => Some("Information"),
        5 => Some("Verbose"),
        _ => None,
    }
}

/// Standard `Winmeta.xml` event opcode names (`WINEVENT_OPCODE_*`).
pub(super) fn winmeta_opcode(opcode: u8) -> Option<&'static str> {
    match opcode {
        0 => Some("Info"),
        1 => Some("Start"),
        2 => Some("Stop"),
        3 => Some("DC_Start"),
        4 => Some("DC_Stop"),
        5 => Some("Extension"),
        6 => Some("Reply"),
        7 => Some("Resume"),
        8 => Some("Suspend"),
        9 => Some("Send"),
        240 => Some("Receive"),
        _ => None,
    }
}

/// Standard `Winmeta.xml` reserved keyword bit names (bits 48..55, `WINEVENT_KEYWORD_*`).
pub(super) fn winmeta_keywords(mask: u64) -> Vec<&'static str> {
    const TABLE: &[(u64, &str)] = &[
        (0x0001_0000_0000_0000, "Response Time"),
        (0x0002_0000_0000_0000, "WDI Context"),
        (0x0004_0000_0000_0000, "WDI Diag"),
        (0x0008_0000_0000_0000, "SQM"),
        (0x0010_0000_0000_0000, "Audit Failure"),
        (0x0020_0000_0000_0000, "Audit Success"),
        (0x0040_0000_0000_0000, "Correlation Hint"),
        (0x0080_0000_0000_0000, "Classic"),
    ];
    let mut out = Vec::new();
    for &(bit, name) in TABLE {
        if (mask & bit) != 0 {
            out.push(name);
        }
    }
    out
}

/// Encode keyword names as a double-NUL terminated UTF-16 multi-string (`k1\0k2\0\0`).
pub(super) fn encode_keyword_multi_sz(keywords: &[&str]) -> Vec<u16> {
    let mut out = Vec::new();
    for &kw in keywords {
        out.extend(kw.encode_utf16());
        out.push(0);
    }
    out.push(0);
    out
}

fn format_filetime_utc(ft: u64) -> String {
    if ft < EPOCH_DIFF_100NS {
        return ft.to_string();
    }
    let ticks_since_unix = ft - EPOCH_DIFF_100NS;
    let total_secs = ticks_since_unix / 10_000_000;
    let millis = (ticks_since_unix % 10_000_000) / 10_000;
    let days = (total_secs / 86_400) as i64;
    let rem_secs = total_secs % 86_400;
    let hour = rem_secs / 3600;
    let minute = (rem_secs % 3600) / 60;
    let second = rem_secs % 60;

    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

unsafe fn format_guid_ptr(ptr: *const u8) -> String {
    let mut b = [0u8; 16];
    std::ptr::copy_nonoverlapping(ptr, b.as_mut_ptr(), 16);
    let g = GUID {
        data1: u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        data2: u16::from_le_bytes([b[4], b[5]]),
        data3: u16::from_le_bytes([b[6], b[7]]),
        data4: [b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]],
    };
    format!("{g:?}")
}

unsafe fn format_systime_ptr(ptr: *const SYSTEMTIME) -> String {
    let st = std::ptr::read_unaligned(ptr);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
    )
}

unsafe fn format_variant(v: &EVT_VARIANT) -> String {
    let base = v.Type & EVT_VARIANT_TYPE_MASK;
    let is_arr = (v.Type & EVT_VARIANT_TYPE_ARRAY) != 0;

    if is_arr {
        if v.val == 0 || v.Count == 0 {
            return String::new();
        }
        let n = v.Count as usize;
        let mut parts = Vec::with_capacity(n.min(64));
        match base {
            EVT_VAR_TYPE_STRING | EVT_VAR_TYPE_EVT_XML => {
                let p = v.val as *const LPCWSTR;
                for i in 0..n {
                    let s = std::ptr::read_unaligned(p.add(i));
                    parts.push(if s.is_null() { String::new() } else { from_wide(s) });
                }
            }
            EVT_VAR_TYPE_ANSI_STRING => {
                let p = v.val as *const LPCSTR;
                for i in 0..n {
                    let s = std::ptr::read_unaligned(p.add(i));
                    parts.push(if s.is_null() { String::new() } else { from_ansi(s) });
                }
            }
            EVT_VAR_TYPE_SBYTE => {
                let p = v.val as *const i8;
                for i in 0..n {
                    parts.push(std::ptr::read_unaligned(p.add(i)).to_string());
                }
            }
            EVT_VAR_TYPE_BYTE => {
                let p = v.val as *const u8;
                for i in 0..n {
                    parts.push(std::ptr::read_unaligned(p.add(i)).to_string());
                }
            }
            EVT_VAR_TYPE_INT16 => {
                let p = v.val as *const i16;
                for i in 0..n {
                    parts.push(std::ptr::read_unaligned(p.add(i)).to_string());
                }
            }
            EVT_VAR_TYPE_UINT16 => {
                let p = v.val as *const u16;
                for i in 0..n {
                    parts.push(std::ptr::read_unaligned(p.add(i)).to_string());
                }
            }
            EVT_VAR_TYPE_INT32 => {
                let p = v.val as *const i32;
                for i in 0..n {
                    parts.push(std::ptr::read_unaligned(p.add(i)).to_string());
                }
            }
            EVT_VAR_TYPE_UINT32 => {
                let p = v.val as *const u32;
                for i in 0..n {
                    parts.push(std::ptr::read_unaligned(p.add(i)).to_string());
                }
            }
            EVT_VAR_TYPE_INT64 => {
                let p = v.val as *const i64;
                for i in 0..n {
                    parts.push(std::ptr::read_unaligned(p.add(i)).to_string());
                }
            }
            EVT_VAR_TYPE_UINT64 | EVT_VAR_TYPE_SIZE_T => {
                let p = v.val as *const u64;
                for i in 0..n {
                    parts.push(std::ptr::read_unaligned(p.add(i)).to_string());
                }
            }
            EVT_VAR_TYPE_HEX_INT32 => {
                let p = v.val as *const u32;
                for i in 0..n {
                    parts.push(format!("0x{:x}", std::ptr::read_unaligned(p.add(i))));
                }
            }
            EVT_VAR_TYPE_HEX_INT64 => {
                let p = v.val as *const u64;
                for i in 0..n {
                    parts.push(format!("0x{:x}", std::ptr::read_unaligned(p.add(i))));
                }
            }
            EVT_VAR_TYPE_BOOLEAN => {
                let p = v.val as *const i32;
                for i in 0..n {
                    let b = std::ptr::read_unaligned(p.add(i)) != 0;
                    parts.push(if b { "true".to_string() } else { "false".to_string() });
                }
            }
            EVT_VAR_TYPE_GUID => {
                let p = v.val as *const u8;
                for i in 0..n {
                    parts.push(format_guid_ptr(p.add(i * 16)));
                }
            }
            _ => return String::new(),
        }
        return parts.join(", ");
    }

    match base {
        EVT_VAR_TYPE_NULL => String::new(),
        EVT_VAR_TYPE_STRING | EVT_VAR_TYPE_EVT_XML => {
            if v.val == 0 {
                String::new()
            } else {
                from_wide(v.val as LPCWSTR)
            }
        }
        EVT_VAR_TYPE_ANSI_STRING => {
            if v.val == 0 {
                String::new()
            } else {
                from_ansi(v.val as LPCSTR)
            }
        }
        EVT_VAR_TYPE_SBYTE => (v.val as i8).to_string(),
        EVT_VAR_TYPE_BYTE => (v.val as u8).to_string(),
        EVT_VAR_TYPE_INT16 => (v.val as i16).to_string(),
        EVT_VAR_TYPE_UINT16 => (v.val as u16).to_string(),
        EVT_VAR_TYPE_INT32 => (v.val as i32).to_string(),
        EVT_VAR_TYPE_UINT32 => (v.val as u32).to_string(),
        EVT_VAR_TYPE_INT64 => (v.val as i64).to_string(),
        EVT_VAR_TYPE_UINT64 | EVT_VAR_TYPE_SIZE_T => v.val.to_string(),
        EVT_VAR_TYPE_SINGLE => format!("{}", f32::from_bits(v.val as u32)),
        EVT_VAR_TYPE_DOUBLE => format!("{}", f64::from_bits(v.val)),
        EVT_VAR_TYPE_BOOLEAN => {
            if v.val != 0 {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        EVT_VAR_TYPE_BINARY => {
            if v.val == 0 || v.Count == 0 {
                return String::new();
            }
            let p = v.val as *const u8;
            let mut hex = String::with_capacity((v.Count as usize) * 2);
            for i in 0..v.Count as usize {
                let byte = std::ptr::read_unaligned(p.add(i));
                use std::fmt::Write as _;
                let _ = write!(hex, "{byte:02X}");
            }
            hex
        }
        EVT_VAR_TYPE_GUID => {
            if v.val == 0 {
                String::new()
            } else {
                format_guid_ptr(v.val as *const u8)
            }
        }
        EVT_VAR_TYPE_FILETIME => format_filetime_utc(v.val),
        EVT_VAR_TYPE_SYSTIME => {
            if v.val == 0 {
                String::new()
            } else {
                format_systime_ptr(v.val as *const SYSTEMTIME)
            }
        }
        EVT_VAR_TYPE_HEX_INT32 => format!("0x{:x}", v.val as u32),
        EVT_VAR_TYPE_HEX_INT64 => format!("0x{:x}", v.val),
        _ => String::new(),
    }
}

pub(super) unsafe fn read_insert_values(
    count: u32,
    values: *const EVT_VARIANT,
) -> Result<Vec<String>, u32> {
    if count == 0 {
        return Ok(Vec::new());
    }
    if values.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut out = Vec::with_capacity((count as usize).min(64));
    for i in 0..count as usize {
        let var = std::ptr::read_unaligned(values.add(i));
        out.push(format_variant(&var));
    }
    Ok(out)
}

/// Expand `%1`..`%99`, `%%`, `%n`, and `%t` placeholders in a message template.
pub(super) fn expand_inserts(template: &str, inserts: &[String]) -> Result<String, u32> {
    let bytes = template.as_bytes();
    let mut out = String::with_capacity(template.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 1 < bytes.len() {
            let next = bytes[i + 1];
            match next {
                b'%' => {
                    out.push('%');
                    i += 2;
                    continue;
                }
                b'n' => {
                    out.push_str("\r\n");
                    i += 2;
                    continue;
                }
                b't' => {
                    out.push('\t');
                    i += 2;
                    continue;
                }
                b'0' => return Err(ERROR_EVT_UNRESOLVED_VALUE_INSERT),
                b'1'..=b'9' => {
                    let mut idx = (next - b'0') as usize;
                    let mut consumed = 2usize;
                    if i + 2 < bytes.len() && bytes[i + 2].is_ascii_digit() {
                        idx = idx * 10 + (bytes[i + 2] - b'0') as usize;
                        consumed = 3;
                    }
                    let Some(val) = inserts.get(idx - 1) else {
                        return Err(ERROR_EVT_UNRESOLVED_VALUE_INSERT);
                    };
                    out.push_str(val);
                    i += consumed;
                    continue;
                }
                _ => {}
            }
        }
        let ch = template[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    Ok(out)
}

pub(super) fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\'' => out.push_str("&apos;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Format the full event XML augmented with `<RenderingInfo Culture='en-US'>...</RenderingInfo>`.
pub(super) fn format_event_xml(rec: &EvtRecord, formatted_message: Option<&str>) -> String {
    let mut ri = String::from("<RenderingInfo Culture='en-US'>");
    if let Some(msg) = formatted_message {
        if !msg.is_empty() {
            ri.push_str("<Message>");
            ri.push_str(&xml_escape(msg));
            ri.push_str("</Message>");
        }
    }
    if let Some(lvl) = winmeta_level(rec.level) {
        ri.push_str("<Level>");
        ri.push_str(lvl);
        ri.push_str("</Level>");
    }
    if let Some(op) = winmeta_opcode(rec.opcode) {
        ri.push_str("<Opcode>");
        ri.push_str(op);
        ri.push_str("</Opcode>");
    }
    if !rec.channel.is_empty() {
        ri.push_str("<Channel>");
        ri.push_str(&xml_escape(&rec.channel));
        ri.push_str("</Channel>");
    }
    if !rec.provider_name.is_empty() {
        ri.push_str("<Provider>");
        ri.push_str(&xml_escape(&rec.provider_name));
        ri.push_str("</Provider>");
    }
    let kws = winmeta_keywords(rec.keywords);
    if !kws.is_empty() {
        ri.push_str("<Keywords>");
        for kw in kws {
            ri.push_str("<Keyword>");
            ri.push_str(kw);
            ri.push_str("</Keyword>");
        }
        ri.push_str("</Keywords>");
    }
    ri.push_str("</RenderingInfo>");

    let base = rec.to_xml();
    if let Some(prefix) = base.strip_suffix("</Event>") {
        format!("{prefix}{ri}</Event>")
    } else {
        format!("{base}{ri}")
    }
}
