//! Retail Windows x64 `vssapi.dll` guest-local implementations replacing
//! remaining Wine 12 stub rows and `E_NOTIMPL` metadata COM constructors.
//!
//! # Static verification (`vssapi.dll`, SHA-256 `0f055538fa94073ddd2a047ad68ec69718cc98998df85ee282f5bed57b98d398`)
//! Verified via read-only `xcrun llvm-objdump` against the Microsoft x64
//! `vssapi.dll` reference binary (ImageBase `0x180000000`) and WinSDK VSS
//! headers (`<vss.h>`, `<vswriter.h>`, `<vsbackup.h>`, `<vsprov.h>`):
//!
//! - **Implemented (24 exports / COM entrypoints — strictly guest-local in-memory)**:
//!   1. All 18 remaining `CVssJetWriter::On*` virtual hooks in `db/wine12_exports.tsv`
//!      (retail `#43,#44,#47,#48,#51..#53,#56..#58,#61,#62,#64..#69`, RVAs
//!      `0x2d4d0..0x2df23`):
//!      - `OnAbortBegin`, `OnAbortEnd`: `void` (validates `this`).
//!      - `OnFreezeEnd`, `OnPrepareSnapshotEnd`, `OnThawEnd`, `OnPrepareBackupEnd`:
//!        return the `fJet*Succeeded` `bool` argument when `this` is valid.
//!      - `OnIdentify`, `OnPrepareBackupBegin`, `OnPrepareSnapshotBegin`,
//!        `OnFreezeBegin`, `OnThawBegin`, `OnPostSnapshot`,
//!        `OnBackupCompleteBegin`, `OnBackupCompleteEnd`, `OnPreRestoreBegin`,
//!        `OnPreRestoreEnd`, `OnPostRestoreBegin`, `OnPostRestoreEnd`:
//!        return `true` (`1`) when `this` is valid (`0` otherwise).
//!   2. Snapshot set description COM constructors (retail `#16` RVA `0x29c40`,
//!      `#42` RVA `0x2af30`):
//!      - `?CreateVssSnapshotSetDescription@@YAJU_GUID@@JPEAPEAVIVssSnapshotSetDescription@@@Z`
//!      - `?LoadVssSnapshotSetDescription@@YAJPEBGPEAPEAVIVssSnapshotSetDescription@@U_GUID@@@Z`
//!      Back in-memory `SNAPSHOT_SET_DESCRIPTION` XML via `IVssSnapshotSetDescription`
//!      (18 slots), `IVssSnapshotDescription` (29 slots), `IVssLunMapping` (12 slots),
//!      and `IVssLunInformation` (12 slots).
//!   3. Writer metadata COM constructors (retail `#15`/`#78` RVA `0x2b800`,
//!      `#79` RVA `0x2bdb0`):
//!      - `CreateVssExamineWriterMetadataInternal` /
//!        `?CreateVssExamineWriterMetadata@@YAJPEAGPEAPEAVIVssExamineWriterMetadata@@@Z`:
//!        in-memory `WRITER_METADATA` XML parser implementing
//!        `IVssExamineWriterMetadata`/`Ex`/`Ex2` (18 slots, IIDs
//!        `902fcf7f-b7fd-42f8-81f1-b2e400b1e5bd`,
//!        `0c0e5ec0-ca44-472b-b702-e652db1c0451`,
//!        `ce115780-a611-431b-b57f-c38303ab6aee`), `IVssWMComponent` (9 slots,
//!        72-byte `VSS_COMPONENTINFO`), `IVssWMFiledesc` (8 slots), and
//!        `IVssWMDependency` (6 slots).
//!      - `CreateVssExpressWriterInternal`: in-memory `IVssExpressWriter` (7 slots,
//!        IID `e33affdc-59c7-47b1-97d5-4266598f6235`) and
//!        `IVssCreateExpressWriterMetadata` (10 slots, IID
//!        `9c772e77-b26e-427f-92dd-c996f41ea5e3`). `Register`/`Unregister`
//!        honestly return `E_ACCESSDENIED` with zero host mutations.
//!
//! - **Withheld / unchanged**:
//!   - `?CreateVssSnapshotSetDescription@@YGJU_GUID@@JPAPAVIVssSnapshotSetDescription@@@Z`
//!     and `?LoadVssSnapshotSetDescription@@YGJPBGPAPAVIVssSnapshotSetDescription@@U_GUID@@@Z`
//!     in `db/wine12_exports.tsv` are Win32 (`__stdcall`, 32-bit `PAPAV`) manglings
//!     from Wine `vssapi.spec` omitting `-arch=win32`; retail x64 exports only the
//!     `@@YAJ...PEAPEAV...` symbols above.
//!   - `CreateVssBackupComponentsInternal`, `GetProviderMgmtInterface*`,
//!     `CreateWriter*`, `DllGetClassObject`: require live host VSS service /
//!     EventSystem / coordinator; remain `E_NOTIMPL` / `CLASS_E_CLASSNOTAVAILABLE`
//!     to avoid fake backups or host mutations.

use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_guid, ComObj,
    Guid,
};
use crate::kernel32::memory::inaccessible;
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::misc::oleaut32::{SysAllocStringLen, SysFreeString};
use crate::strings::{read_wide_units_z, to_wide};
use crate::types::*;

// ---------------------------------------------------------------------------
// Verified VSS HRESULTs, IIDs, and enum constants
// ---------------------------------------------------------------------------

pub const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
pub const VSS_E_OBJECT_NOT_FOUND: HRESULT = 0x8004_2308u32 as i32;
pub const VSS_E_OBJECT_ALREADY_EXISTS: HRESULT = 0x8004_230Du32 as i32;
pub const VSS_E_INVALID_XML_DOCUMENT: HRESULT = 0x8004_2311u32 as i32;
pub const VSS_E_NOT_SUPPORTED: HRESULT = 0x8004_232Fu32 as i32;

pub const IID_IVssExamineWriterMetadata: Guid = guid("902fcf7f-b7fd-42f8-81f1-b2e400b1e5bd");
pub const IID_IVssExamineWriterMetadataEx: Guid = guid("0c0e5ec0-ca44-472b-b702-e652db1c0451");
pub const IID_IVssExamineWriterMetadataEx2: Guid = guid("ce115780-a611-431b-b57f-c38303ab6aee");
pub const IID_IVssExpressWriter: Guid = guid("e33affdc-59c7-47b1-97d5-4266598f6235");
pub const IID_IVssCreateExpressWriterMetadata: Guid = guid("9c772e77-b26e-427f-92dd-c996f41ea5e3");

const VSS_CT_DATABASE: u32 = 1;
const VSS_CT_FILEGROUP: u32 = 2;
const VSS_WRE_NEVER: u32 = 1;
const VSS_FSBT_ALL_BACKUP_REQUIRED: u32 = 0x0000_000F;
const VSS_FSBT_ALL_SNAPSHOT_REQUIRED: u32 = 0x0000_0F00;
const VSS_CF_EXPRESS_DISALLOWED_MASK: u32 = 0x0000_0003;

const MAX_XML_CHARS: usize = 1024 * 1024;
const MAX_SHORT_CHARS: usize = 32 * 1024;
const MAX_BLOB_BYTES: usize = 4 * 1024 * 1024;
const MAX_XML_DEPTH: usize = 64;
const MAX_XML_NODES: usize = 16_384;

// ---------------------------------------------------------------------------
// Checked unaligned guest memory & allocation helpers
// ---------------------------------------------------------------------------

#[inline]
unsafe fn checked_read<T: Copy>(ptr: *const T) -> Option<T> {
    if ptr.is_null() || inaccessible(ptr as usize, std::mem::size_of::<T>(), false).is_some() {
        return None;
    }
    Some(std::ptr::read_unaligned(ptr))
}

#[inline]
unsafe fn checked_write<T>(ptr: *mut T, val: T) -> bool {
    if ptr.is_null() || inaccessible(ptr as usize, std::mem::size_of::<T>(), true).is_some() {
        return false;
    }
    std::ptr::write_unaligned(ptr, val);
    true
}

#[inline]
unsafe fn checked_write_null<T>(pp: *mut *mut T) -> bool {
    checked_write(pp, std::ptr::null_mut())
}

#[inline]
unsafe fn checked_read_guid(p: *const Guid) -> Option<Guid> {
    if p.is_null() || inaccessible(p as usize, 16, false).is_some() {
        return None;
    }
    read_guid(p)
}

#[inline]
unsafe fn checked_write_guid(p: *mut Guid, g: Guid) -> bool {
    if p.is_null() || inaccessible(p as usize, 16, true).is_some() {
        return false;
    }
    write_guid(p, g);
    true
}

unsafe fn checked_read_wide(p: LPCWSTR, max_chars: usize) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let cap = inaccessible(p as usize, max_chars.saturating_mul(2), false)
        .map_or(max_chars, |end| end.saturating_sub(p as usize) / 2);
    if cap == 0 {
        return None;
    }
    let units = read_wide_units_z(p, cap);
    if units.len() == cap {
        return None;
    }
    Some(String::from_utf16_lossy(&units))
}

unsafe fn checked_read_wide_opt(p: LPCWSTR, max_chars: usize) -> Result<Option<String>, HRESULT> {
    if p.is_null() {
        return Ok(None);
    }
    checked_read_wide(p, max_chars)
        .map(Some)
        .ok_or(E_INVALIDARG)
}

unsafe fn checked_read_ansi_opt(p: LPCSTR, max_bytes: usize) -> Result<Option<String>, HRESULT> {
    if p.is_null() {
        return Ok(None);
    }
    let cap = inaccessible(p as usize, max_bytes, false)
        .map_or(max_bytes, |end| end.saturating_sub(p as usize));
    if cap == 0 {
        return Err(E_INVALIDARG);
    }
    let mut bytes = Vec::new();
    for i in 0..cap {
        let b = std::ptr::read_unaligned(p.add(i));
        if b == 0 {
            return Ok(Some(String::from_utf8_lossy(&bytes).into_owned()));
        }
        bytes.push(b);
    }
    Err(E_INVALIDARG)
}

unsafe fn checked_read_bytes(p: *const u8, len: usize, max_len: usize) -> Option<Vec<u8>> {
    if len == 0 {
        return Some(Vec::new());
    }
    if len > max_len || p.is_null() || inaccessible(p as usize, len, false).is_some() {
        return None;
    }
    let mut out = vec![0u8; len];
    std::ptr::copy_nonoverlapping(p, out.as_mut_ptr(), len);
    Some(out)
}

unsafe fn alloc_bstr(s: &str) -> Result<LPWSTR, HRESULT> {
    let w = to_wide(s);
    if w.len() > u32::MAX as usize {
        return Err(E_OUTOFMEMORY);
    }
    let b = SysAllocStringLen(w.as_ptr(), w.len() as u32);
    if b.is_null() {
        Err(E_OUTOFMEMORY)
    } else {
        Ok(b)
    }
}

unsafe fn alloc_cotask_bytes(bytes: &[u8]) -> Result<*mut u8, HRESULT> {
    let alloc_len = bytes.len().max(1);
    let raw = CoTaskMemAlloc(alloc_len) as *mut u8;
    if raw.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), raw, bytes.len());
    } else {
        *raw = 0;
    }
    Ok(raw)
}

unsafe fn alloc_cotask_ansi(s: &str) -> Result<LPSTR, HRESULT> {
    let bytes = s.as_bytes();
    let raw = CoTaskMemAlloc(bytes.len() + 1) as *mut u8;
    if raw.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), raw, bytes.len());
    }
    *raw.add(bytes.len()) = 0;
    Ok(raw)
}

#[inline]
unsafe fn obj_from_iface<'a, T>(
    this: *mut ComObj<T>,
    expected_vtbl: *const usize,
) -> Option<&'a ComObj<T>> {
    if this.is_null() || inaccessible(this as usize, 8, false).is_some() {
        return None;
    }
    ComObj::from_iface(this as *mut c_void, expected_vtbl)
}

unsafe extern "win64" fn com_qi_notimpl(
    _this: *mut c_void,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let _ = checked_write_null(ppv);
    E_NOTIMPL
}

// ---------------------------------------------------------------------------
// GUID, Base64, and strict bounded XML helpers
// ---------------------------------------------------------------------------

fn format_guid_braced(g: Guid) -> String {
    format!(
        "{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}",
        g.d1,
        g.d2,
        g.d3,
        g.d4[0],
        g.d4[1],
        g.d4[2],
        g.d4[3],
        g.d4[4],
        g.d4[5],
        g.d4[6],
        g.d4[7],
    )
}

fn parse_guid_str(s: &str) -> Option<Guid> {
    let t = s.trim();
    let inner = if t.starts_with('{') && t.ends_with('}') {
        &t[1..t.len() - 1]
    } else {
        t
    };
    let b = inner.as_bytes();
    if b.len() != 36 || b[8] != b'-' || b[13] != b'-' || b[18] != b'-' || b[23] != b'-' {
        return None;
    }
    let hex_byte = |hi: u8, lo: u8| -> Option<u8> {
        let hv = |c: u8| -> Option<u8> {
            match c {
                b'0'..=b'9' => Some(c - b'0'),
                b'a'..=b'f' => Some(c - b'a' + 10),
                b'A'..=b'F' => Some(c - b'A' + 10),
                _ => None,
            }
        };
        Some((hv(hi)? << 4) | hv(lo)?)
    };
    let d1 = u32::from_str_radix(&inner[0..8], 16).ok()?;
    let d2 = u16::from_str_radix(&inner[9..13], 16).ok()?;
    let d3 = u16::from_str_radix(&inner[14..18], 16).ok()?;
    let mut d4 = [0u8; 8];
    d4[0] = hex_byte(b[19], b[20])?;
    d4[1] = hex_byte(b[21], b[22])?;
    for i in 0..6 {
        d4[2 + i] = hex_byte(b[24 + 2 * i], b[25 + 2 * i])?;
    }
    Some(Guid::new(d1, d2, d3, d4))
}

fn b64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let mut vals = Vec::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' => vals.push(b - b'A'),
            b'a'..=b'z' => vals.push(b - b'a' + 26),
            b'0'..=b'9' => vals.push(b - b'0' + 52),
            b'+' => vals.push(62),
            b'/' => vals.push(63),
            b'=' => vals.push(64),
            b' ' | b'\t' | b'\r' | b'\n' => {}
            _ => return None,
        }
    }
    if vals.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity((vals.len() / 4) * 3);
    for (idx, chunk) in vals.chunks_exact(4).enumerate() {
        let is_last = idx + 1 == vals.len() / 4;
        if chunk[0] >= 64 || chunk[1] >= 64 {
            return None;
        }
        if !is_last && (chunk[2] >= 64 || chunk[3] >= 64) {
            return None;
        }
        let a = chunk[0] as u32;
        let b = chunk[1] as u32;
        let c = if chunk[2] < 64 { chunk[2] as u32 } else { 0 };
        let d = if chunk[3] < 64 { chunk[3] as u32 } else { 0 };
        out.push(((a << 2) | (b >> 4)) as u8);
        if chunk[2] < 64 {
            out.push((((b & 0xf) << 4) | (c >> 2)) as u8);
            if chunk[3] < 64 {
                out.push((((c & 0x3) << 6) | d) as u8);
            }
        } else if chunk[3] != 64 {
            return None;
        }
        if out.len() > MAX_BLOB_BYTES {
            return None;
        }
    }
    Some(out)
}

fn xml_escape_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn xml_unescape(s: &str) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp + 1..];
        let semi = rest.find(';')?;
        let ent = &rest[..semi];
        match ent {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                let code = u32::from_str_radix(&ent[2..], 16).ok()?;
                out.push(char::from_u32(code)?);
            }
            _ if ent.starts_with('#') => {
                let code = ent[1..].parse::<u32>().ok()?;
                out.push(char::from_u32(code)?);
            }
            _ => return None,
        }
        rest = &rest[semi + 1..];
    }
    out.push_str(rest);
    Some(out)
}

#[derive(Clone, Debug)]
struct XmlNode {
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<XmlNode>,
}

impl XmlNode {
    fn attr(&self, key: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

struct XmlParser<'a> {
    src: &'a str,
    pos: usize,
    nodes: usize,
}

impl<'a> XmlParser<'a> {
    fn new(src: &'a str) -> Self {
        Self { src, pos: 0, nodes: 0 }
    }

    fn rem(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn skip_ws_and_misc(&mut self) -> Result<(), ()> {
        loop {
            let trimmed = self.rem().trim_start_matches([' ', '\t', '\r', '\n']);
            self.pos = self.src.len() - trimmed.len();
            if self.rem().starts_with("<?") {
                let end = self.rem().find("?>").ok_or(())?;
                self.pos += end + 2;
            } else if self.rem().starts_with("<!--") {
                let end = self.rem().find("-->").ok_or(())?;
                self.pos += end + 3;
            } else {
                break;
            }
        }
        Ok(())
    }

    fn parse_name(&mut self) -> Result<String, ()> {
        let start = self.pos;
        for (i, ch) in self.rem().char_indices() {
            let ok = if i == 0 {
                ch.is_ascii_alphabetic() || ch == '_' || ch == ':'
            } else {
                ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | ':')
            };
            if !ok {
                break;
            }
            self.pos = start + i + ch.len_utf8();
        }
        if self.pos == start {
            return Err(());
        }
        Ok(self.src[start..self.pos].to_string())
    }

    fn parse_element(&mut self, depth: usize) -> Result<XmlNode, ()> {
        if depth > MAX_XML_DEPTH || self.nodes >= MAX_XML_NODES {
            return Err(());
        }
        self.nodes += 1;
        self.skip_ws_and_misc()?;
        if !self.rem().starts_with('<') || self.rem().starts_with("</") {
            return Err(());
        }
        self.pos += 1;
        let name = self.parse_name()?;
        let mut attrs = Vec::new();
        loop {
            let trimmed = self.rem().trim_start_matches([' ', '\t', '\r', '\n']);
            self.pos = self.src.len() - trimmed.len();
            if self.rem().starts_with("/>") {
                self.pos += 2;
                return Ok(XmlNode { name, attrs, children: Vec::new() });
            }
            if self.rem().starts_with('>') {
                self.pos += 1;
                break;
            }
            let key = self.parse_name()?;
            let trimmed = self.rem().trim_start_matches([' ', '\t', '\r', '\n']);
            self.pos = self.src.len() - trimmed.len();
            if !self.rem().starts_with('=') {
                return Err(());
            }
            self.pos += 1;
            let trimmed = self.rem().trim_start_matches([' ', '\t', '\r', '\n']);
            self.pos = self.src.len() - trimmed.len();
            let quote = self.rem().chars().next().ok_or(())?;
            if quote != '"' && quote != '\'' {
                return Err(());
            }
            self.pos += 1;
            let end_q = self.rem().find(quote).ok_or(())?;
            let raw_val = &self.rem()[..end_q];
            let val = xml_unescape(raw_val).ok_or(())?;
            self.pos += end_q + 1;
            attrs.push((key, val));
        }

        let mut children = Vec::new();
        loop {
            self.skip_ws_and_misc()?;
            if self.rem().starts_with("</") {
                self.pos += 2;
                let close = self.parse_name()?;
                let trimmed = self.rem().trim_start_matches([' ', '\t', '\r', '\n']);
                self.pos = self.src.len() - trimmed.len();
                if !self.rem().starts_with('>') || close != name {
                    return Err(());
                }
                self.pos += 1;
                break;
            } else if self.rem().starts_with('<') {
                children.push(self.parse_element(depth + 1)?);
            } else if let Some(lt) = self.rem().find('<') {
                // Skip text content between tags while rejecting raw stray characters without close tag.
                self.pos += lt;
            } else {
                return Err(());
            }
        }
        Ok(XmlNode { name, attrs, children })
    }
}

fn parse_xml_root(xml: &str) -> Result<XmlNode, HRESULT> {
    let mut p = XmlParser::new(xml);
    let node = p.parse_element(0).map_err(|_| VSS_E_INVALID_XML_DOCUMENT)?;
    p.skip_ws_and_misc().map_err(|_| VSS_E_INVALID_XML_DOCUMENT)?;
    if !p.rem().is_empty() {
        return Err(VSS_E_INVALID_XML_DOCUMENT);
    }
    Ok(node)
}

fn unwrap_optional_root<'a>(node: &'a XmlNode, expected: &str) -> Option<&'a XmlNode> {
    if node.name == expected {
        Some(node)
    } else if node.name == "root" {
        node.children.iter().find(|c| c.name == expected)
    } else {
        None
    }
}

fn parse_xml_bool(s: &str) -> Option<bool> {
    match s {
        "yes" | "true" | "TRUE" | "1" => Some(true),
        "no" | "false" | "FALSE" | "0" => Some(false),
        _ => None,
    }
}

fn xml_bool(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

// ---------------------------------------------------------------------------
// 1. CVssJetWriter::On* virtual hooks (18 exports from db/wine12_exports.tsv)
// ---------------------------------------------------------------------------

#[inline]
unsafe fn valid_writer_this(writer: LPVOID) -> bool {
    !writer.is_null() && inaccessible(writer as usize, 8, false).is_none()
}

pub unsafe extern "win64" fn jet_on_abort_begin(writer: LPVOID) {
    let _ = valid_writer_this(writer);
}

pub unsafe extern "win64" fn jet_on_abort_end(writer: LPVOID) {
    let _ = valid_writer_this(writer);
}

pub unsafe extern "win64" fn jet_on_true_0(writer: LPVOID) -> u8 {
    u8::from(valid_writer_this(writer))
}

pub unsafe extern "win64" fn jet_on_true_1(writer: LPVOID, _arg: LPVOID) -> u8 {
    u8::from(valid_writer_this(writer))
}

pub unsafe extern "win64" fn jet_on_true_2(
    writer: LPVOID,
    _arg: LPVOID,
    _succeeded: u8,
) -> u8 {
    u8::from(valid_writer_this(writer))
}

pub unsafe extern "win64" fn jet_on_propagate_1(writer: LPVOID, succeeded: u8) -> u8 {
    u8::from(valid_writer_this(writer) && succeeded != 0)
}

pub unsafe extern "win64" fn jet_on_propagate_2(
    writer: LPVOID,
    _components: LPVOID,
    succeeded: u8,
) -> u8 {
    u8::from(valid_writer_this(writer) && succeeded != 0)
}

// ---------------------------------------------------------------------------
// 2. Snapshot Set Description model + COM interfaces
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct InterconnectAddr {
    addr_type: u32,
    port: Vec<u8>,
    address: Vec<u8>,
}

#[derive(Clone, Default)]
struct LunInfoData {
    has_basic: bool,
    device_type: u8,
    device_type_modifier: u8,
    command_queueing: bool,
    vendor_id: Option<String>,
    product_id: Option<String>,
    product_revision: Option<String>,
    serial_number: Option<String>,
    bus_type: u32,
    disk_signature: Option<Guid>,
    interconnects: Vec<InterconnectAddr>,
    storage_device_id: Option<Vec<u8>>,
}

#[derive(Clone, Default)]
struct LunMappingData {
    source_device: Option<String>,
    lun_id: Option<Guid>,
    extents: Vec<(u64, u64)>,
    source_lun: LunInfoData,
    dest_lun: LunInfoData,
}

#[derive(Clone)]
struct SnapshotDescData {
    snapshot_id: Guid,
    provider_id: Guid,
    timestamp: Option<i64>,
    attributes: Option<i32>,
    originating_machine: Option<String>,
    original_volume_name: Option<String>,
    is_dynamic_volume: Option<bool>,
    service_machine: Option<String>,
    device_name: Option<String>,
    exposed_name: Option<String>,
    exposed_path: Option<String>,
    mapped_snapshot_id: Option<Guid>,
    mapped_volume_name: Option<String>,
    mapped_path_from_root: Option<String>,
    luns: Vec<LunMappingData>,
}

impl SnapshotDescData {
    fn new(snapshot_id: Guid, provider_id: Guid) -> Self {
        Self {
            snapshot_id,
            provider_id,
            timestamp: None,
            attributes: None,
            originating_machine: None,
            original_volume_name: None,
            is_dynamic_volume: None,
            service_machine: None,
            device_name: None,
            exposed_name: None,
            exposed_path: None,
            mapped_snapshot_id: None,
            mapped_volume_name: None,
            mapped_path_from_root: None,
            luns: Vec::new(),
        }
    }
}

struct SnapshotSetDoc {
    snapshot_set_id: Guid,
    context: i32,
    description: Option<String>,
    metadata: Option<String>,
    original_count: i32,
    snapshots: Vec<SnapshotDescData>,
}

fn serialize_lun_info(tag: &str, lun: &LunInfoData, out: &mut String) {
    out.push('<');
    out.push_str(tag);
    if lun.has_basic {
        out.push_str(&format!(
            " deviceType=\"{}\" deviceTypeModifier=\"{}\" commandQueueing=\"{}\" busType=\"{}\"",
            lun.device_type,
            lun.device_type_modifier,
            xml_bool(lun.command_queueing),
            lun.bus_type
        ));
        if let Some(ref v) = lun.vendor_id {
            out.push_str(&format!(" vendorId=\"{}\"", xml_escape_attr(v)));
        }
        if let Some(ref v) = lun.product_id {
            out.push_str(&format!(" productId=\"{}\"", xml_escape_attr(v)));
        }
        if let Some(ref v) = lun.product_revision {
            out.push_str(&format!(" productRevision=\"{}\"", xml_escape_attr(v)));
        }
        if let Some(ref v) = lun.serial_number {
            out.push_str(&format!(" serialNumber=\"{}\"", xml_escape_attr(v)));
        }
    }
    if let Some(sig) = lun.disk_signature {
        out.push_str(&format!(" diskSignature=\"{}\"", format_guid_braced(sig)));
    }
    if let Some(ref desc) = lun.storage_device_id {
        out.push_str(&format!(" deviceIdentification=\"{}\"", b64_encode(desc)));
    }
    if lun.interconnects.is_empty() {
        out.push_str("/>");
    } else {
        out.push('>');
        for ic in &lun.interconnects {
            out.push_str(&format!(
                "<INTERCONNECT_DESCRIPTION interconnectAddressType=\"{}\"",
                ic.addr_type
            ));
            if !ic.port.is_empty() {
                out.push_str(&format!(" port=\"{}\"", b64_encode(&ic.port)));
            }
            if !ic.address.is_empty() {
                out.push_str(&format!(
                    " interconnectAddress=\"{}\"",
                    b64_encode(&ic.address)
                ));
            }
            out.push_str("/>");
        }
        out.push_str("</");
        out.push_str(tag);
        out.push('>');
    }
}

fn serialize_snapshot_set_xml(doc: &SnapshotSetDoc) -> String {
    let mut out = String::from(
        "<SNAPSHOT_SET_DESCRIPTION xmlns=\"x-schema:#VssComponentMetadata\"",
    );
    out.push_str(&format!(
        " snapshotSetId=\"{}\" context=\"{}\" originalCount=\"{}\"",
        format_guid_braced(doc.snapshot_set_id),
        doc.context,
        doc.original_count
    ));
    if let Some(ref desc) = doc.description {
        out.push_str(&format!(" description=\"{}\"", xml_escape_attr(desc)));
    }
    if let Some(ref meta) = doc.metadata {
        out.push_str(&format!(" metadata=\"{}\"", xml_escape_attr(meta)));
    }
    out.push('>');
    for snap in &doc.snapshots {
        out.push_str(&format!(
            "<SNAPSHOT_DESCRIPTION snapshotId=\"{}\" providerId=\"{}\"",
            format_guid_braced(snap.snapshot_id),
            format_guid_braced(snap.provider_id)
        ));
        if let Some(ts) = snap.timestamp {
            out.push_str(&format!(" timestamp=\"{ts}\""));
        }
        if let Some(attr) = snap.attributes {
            out.push_str(&format!(" snapshotAttributes=\"{attr}\""));
        }
        if let Some(ref m) = snap.originating_machine {
            out.push_str(&format!(" originatingMachine=\"{}\"", xml_escape_attr(m)));
        }
        if let Some(ref v) = snap.original_volume_name {
            out.push_str(&format!(" originalVolumeName=\"{}\"", xml_escape_attr(v)));
        }
        if let Some(dyn_v) = snap.is_dynamic_volume {
            out.push_str(&format!(" isDynamicVolume=\"{}\"", xml_bool(dyn_v)));
        }
        if let Some(ref sm) = snap.service_machine {
            out.push_str(&format!(" serviceMachine=\"{}\"", xml_escape_attr(sm)));
        }
        if let Some(ref dn) = snap.device_name {
            out.push_str(&format!(" deviceName=\"{}\"", xml_escape_attr(dn)));
        }
        if let Some(ref en) = snap.exposed_name {
            out.push_str(&format!(" exposedName=\"{}\"", xml_escape_attr(en)));
        }
        if let Some(ref ep) = snap.exposed_path {
            out.push_str(&format!(" exposedPath=\"{}\"", xml_escape_attr(ep)));
        }
        if let Some(msid) = snap.mapped_snapshot_id {
            out.push_str(&format!(
                " mappedSnapshotId=\"{}\"",
                format_guid_braced(msid)
            ));
        }
        if let Some(ref mv) = snap.mapped_volume_name {
            out.push_str(&format!(" mappedVolumeName=\"{}\"", xml_escape_attr(mv)));
        }
        if let Some(ref mp) = snap.mapped_path_from_root {
            out.push_str(&format!(
                " mappedPathFromRoot=\"{}\"",
                xml_escape_attr(mp)
            ));
        }
        out.push('>');
        for lun in &snap.luns {
            out.push_str("<LUN_MAPPING");
            if let Some(ref sd) = lun.source_device {
                out.push_str(&format!(" sourceDevice=\"{}\"", xml_escape_attr(sd)));
            }
            if let Some(lid) = lun.lun_id {
                out.push_str(&format!(" lunID=\"{}\"", format_guid_braced(lid)));
            }
            out.push('>');
            for &(off, len) in &lun.extents {
                out.push_str(&format!(
                    "<DISK_EXTENT startingOffset=\"{off}\" extentLength=\"{len}\"/>"
                ));
            }
            serialize_lun_info("SOURCE_LUN", &lun.source_lun, &mut out);
            serialize_lun_info("DESTINATION_LUN", &lun.dest_lun, &mut out);
            out.push_str("</LUN_MAPPING>");
        }
        out.push_str("</SNAPSHOT_DESCRIPTION>");
    }
    out.push_str("</SNAPSHOT_SET_DESCRIPTION>");
    out
}

fn parse_lun_info_node(node: &XmlNode) -> Result<LunInfoData, HRESULT> {
    let mut lun = LunInfoData::default();
    if let Some(dt) = node.attr("deviceType") {
        lun.device_type = dt.parse::<u8>().map_err(|_| VSS_E_INVALID_XML_DOCUMENT)?;
        lun.has_basic = true;
    }
    if let Some(dtm) = node.attr("deviceTypeModifier") {
        lun.device_type_modifier = dtm.parse::<u8>().map_err(|_| VSS_E_INVALID_XML_DOCUMENT)?;
        lun.has_basic = true;
    }
    if let Some(cq) = node.attr("commandQueueing") {
        lun.command_queueing = parse_xml_bool(cq).ok_or(VSS_E_INVALID_XML_DOCUMENT)?;
        lun.has_basic = true;
    }
    if let Some(bt) = node.attr("busType") {
        lun.bus_type = bt.parse::<u32>().map_err(|_| VSS_E_INVALID_XML_DOCUMENT)?;
        lun.has_basic = true;
    }
    lun.vendor_id = node.attr("vendorId").map(str::to_string);
    lun.product_id = node.attr("productId").map(str::to_string);
    lun.product_revision = node.attr("productRevision").map(str::to_string);
    lun.serial_number = node.attr("serialNumber").map(str::to_string);
    if let Some(sig) = node.attr("diskSignature") {
        lun.disk_signature = Some(parse_guid_str(sig).ok_or(VSS_E_INVALID_XML_DOCUMENT)?);
    }
    if let Some(dev_id) = node.attr("deviceIdentification") {
        lun.storage_device_id = Some(b64_decode(dev_id).ok_or(VSS_E_INVALID_XML_DOCUMENT)?);
    }
    for child in &node.children {
        if child.name == "INTERCONNECT_DESCRIPTION" {
            let addr_type = child
                .attr("interconnectAddressType")
                .ok_or(VSS_E_INVALID_XML_DOCUMENT)?
                .parse::<u32>()
                .map_err(|_| VSS_E_INVALID_XML_DOCUMENT)?;
            let port = match child.attr("port") {
                Some(p) => b64_decode(p).ok_or(VSS_E_INVALID_XML_DOCUMENT)?,
                None => Vec::new(),
            };
            let address = match child.attr("interconnectAddress") {
                Some(a) => b64_decode(a).ok_or(VSS_E_INVALID_XML_DOCUMENT)?,
                None => Vec::new(),
            };
            lun.interconnects.push(InterconnectAddr { addr_type, port, address });
        }
    }
    Ok(lun)
}

fn parse_snapshot_set_xml(xml: &str) -> Result<SnapshotSetDoc, HRESULT> {
    let root = parse_xml_root(xml)?;
    let set_node = unwrap_optional_root(&root, "SNAPSHOT_SET_DESCRIPTION")
        .ok_or(VSS_E_INVALID_XML_DOCUMENT)?;
    let snapshot_set_id = parse_guid_str(
        set_node
            .attr("snapshotSetId")
            .ok_or(VSS_E_INVALID_XML_DOCUMENT)?,
    )
    .ok_or(VSS_E_INVALID_XML_DOCUMENT)?;
    let context = set_node
        .attr("context")
        .ok_or(VSS_E_INVALID_XML_DOCUMENT)?
        .parse::<i32>()
        .map_err(|_| VSS_E_INVALID_XML_DOCUMENT)?;
    let original_count = match set_node.attr("originalCount") {
        Some(v) => v.parse::<i32>().map_err(|_| VSS_E_INVALID_XML_DOCUMENT)?,
        None => 0,
    };
    let mut snapshots = Vec::new();
    for child in &set_node.children {
        if child.name != "SNAPSHOT_DESCRIPTION" {
            continue;
        }
        let snapshot_id = parse_guid_str(
            child
                .attr("snapshotId")
                .ok_or(VSS_E_INVALID_XML_DOCUMENT)?,
        )
        .ok_or(VSS_E_INVALID_XML_DOCUMENT)?;
        let provider_id = parse_guid_str(
            child
                .attr("providerId")
                .ok_or(VSS_E_INVALID_XML_DOCUMENT)?,
        )
        .ok_or(VSS_E_INVALID_XML_DOCUMENT)?;
        let mut snap = SnapshotDescData::new(snapshot_id, provider_id);
        if let Some(ts) = child.attr("timestamp") {
            snap.timestamp = Some(ts.parse::<i64>().map_err(|_| VSS_E_INVALID_XML_DOCUMENT)?);
        }
        if let Some(attr) = child.attr("snapshotAttributes") {
            snap.attributes = Some(attr.parse::<i32>().map_err(|_| VSS_E_INVALID_XML_DOCUMENT)?);
        }
        snap.originating_machine = child.attr("originatingMachine").map(str::to_string);
        snap.original_volume_name = child.attr("originalVolumeName").map(str::to_string);
        if let Some(dv) = child.attr("isDynamicVolume") {
            snap.is_dynamic_volume = Some(parse_xml_bool(dv).ok_or(VSS_E_INVALID_XML_DOCUMENT)?);
        }
        snap.service_machine = child.attr("serviceMachine").map(str::to_string);
        snap.device_name = child.attr("deviceName").map(str::to_string);
        snap.exposed_name = child.attr("exposedName").map(str::to_string);
        snap.exposed_path = child.attr("exposedPath").map(str::to_string);
        if let Some(msid) = child.attr("mappedSnapshotId") {
            snap.mapped_snapshot_id =
                Some(parse_guid_str(msid).ok_or(VSS_E_INVALID_XML_DOCUMENT)?);
        }
        snap.mapped_volume_name = child.attr("mappedVolumeName").map(str::to_string);
        snap.mapped_path_from_root = child.attr("mappedPathFromRoot").map(str::to_string);
        for lc in &child.children {
            if lc.name != "LUN_MAPPING" {
                continue;
            }
            let mut lm = LunMappingData::default();
            lm.source_device = lc.attr("sourceDevice").map(str::to_string);
            if let Some(lid) = lc.attr("lunID") {
                lm.lun_id = Some(parse_guid_str(lid).ok_or(VSS_E_INVALID_XML_DOCUMENT)?);
            }
            for gc in &lc.children {
                match gc.name.as_str() {
                    "DISK_EXTENT" => {
                        let off = gc
                            .attr("startingOffset")
                            .ok_or(VSS_E_INVALID_XML_DOCUMENT)?
                            .parse::<u64>()
                            .map_err(|_| VSS_E_INVALID_XML_DOCUMENT)?;
                        let len = gc
                            .attr("extentLength")
                            .ok_or(VSS_E_INVALID_XML_DOCUMENT)?
                            .parse::<u64>()
                            .map_err(|_| VSS_E_INVALID_XML_DOCUMENT)?;
                        lm.extents.push((off, len));
                    }
                    "SOURCE_LUN" => lm.source_lun = parse_lun_info_node(gc)?,
                    "DESTINATION_LUN" => lm.dest_lun = parse_lun_info_node(gc)?,
                    _ => {}
                }
            }
            snap.luns.push(lm);
        }
        snapshots.push(snap);
    }
    Ok(SnapshotSetDoc {
        snapshot_set_id,
        context,
        description: set_node.attr("description").map(str::to_string),
        metadata: set_node.attr("metadata").map(str::to_string),
        original_count,
        snapshots,
    })
}

// --- IVssSnapshotSetDescription (18 slots) ---

struct SnapshotSetObj {
    doc: Arc<Mutex<SnapshotSetDoc>>,
}

struct SnapshotDescObj {
    doc: Arc<Mutex<SnapshotSetDoc>>,
    snapshot_id: Guid,
}

struct LunMappingObj {
    doc: Arc<Mutex<SnapshotSetDoc>>,
    snapshot_id: Guid,
    lun_index: usize,
}

struct LunInfoObj {
    doc: Arc<Mutex<SnapshotSetDoc>>,
    snapshot_id: Guid,
    lun_index: usize,
    is_dest: bool,
}

fn snapshot_set_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            com_qi_notimpl as usize,
            com_add_ref::<SnapshotSetObj> as usize,
            com_release::<SnapshotSetObj> as usize,
            sset_save_as_xml as usize,
            sset_get_toplevel_node as usize,
            sset_get_snapshot_set_id as usize,
            sset_get_description as usize,
            sset_set_description as usize,
            sset_get_metadata as usize,
            sset_set_metadata as usize,
            sset_get_context as usize,
            sset_get_snapshot_count as usize,
            sset_get_original_snapshot_count as usize,
            sset_set_original_snapshot_count as usize,
            sset_get_snapshot_description as usize,
            sset_find_snapshot_description as usize,
            sset_add_snapshot_description as usize,
            sset_delete_snapshot_description as usize,
        ]
    })
}

fn snapshot_desc_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 29]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            com_qi_notimpl as usize,
            com_add_ref::<SnapshotDescObj> as usize,
            com_release::<SnapshotDescObj> as usize,
            sdesc_get_snapshot_id as usize,
            sdesc_get_provider_id as usize,
            sdesc_set_provider_id as usize,
            sdesc_get_timestamp as usize,
            sdesc_set_timestamp as usize,
            sdesc_get_attributes as usize,
            sdesc_set_attributes as usize,
            sdesc_get_origin as usize,
            sdesc_set_origin as usize,
            sdesc_is_dynamic_volume as usize,
            sdesc_set_is_dynamic_volume as usize,
            sdesc_get_service_machine as usize,
            sdesc_set_service_machine as usize,
            sdesc_get_device_name as usize,
            sdesc_set_device_name as usize,
            sdesc_get_exposure as usize,
            sdesc_set_exposure as usize,
            sdesc_get_lun_count as usize,
            sdesc_add_lun_mapping as usize,
            sdesc_get_lun_mapping as usize,
            sdesc_get_mapped_snapshot_id as usize,
            sdesc_set_mapped_snapshot_id as usize,
            sdesc_get_mapped_origin as usize,
            sdesc_set_mapped_origin as usize,
            sdesc_get_mapped_origin_path as usize,
            sdesc_set_mapped_origin_path as usize,
        ]
    })
}

fn lun_mapping_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            com_qi_notimpl as usize,
            com_add_ref::<LunMappingObj> as usize,
            com_release::<LunMappingObj> as usize,
            lm_add_disk_extent as usize,
            lm_get_disk_extent_count as usize,
            lm_get_disk_extent as usize,
            lm_get_source_device as usize,
            lm_set_source_device as usize,
            lm_get_source_lun as usize,
            lm_get_destination_lun as usize,
            lm_get_lun_id as usize,
            lm_set_lun_id as usize,
        ]
    })
}

fn lun_info_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            com_qi_notimpl as usize,
            com_add_ref::<LunInfoObj> as usize,
            com_release::<LunInfoObj> as usize,
            li_set_lun_basic_type as usize,
            li_get_lun_basic_type as usize,
            li_get_disk_signature as usize,
            li_set_disk_signature as usize,
            li_add_interconnect_address as usize,
            li_get_interconnect_address_count as usize,
            li_get_interconnect_address as usize,
            li_set_storage_device_id_descriptor as usize,
            li_get_storage_device_id_descriptor as usize,
        ]
    })
}

unsafe fn write_optional_bstr(out: *mut LPWSTR, val: Option<String>, required: bool) -> HRESULT {
    if !checked_write_null(out) {
        return E_INVALIDARG;
    }
    match val {
        Some(s) => match alloc_bstr(&s) {
            Ok(b) => {
                let _ = checked_write(out, b);
                S_OK
            }
            Err(hr) => hr,
        },
        None => {
            if required {
                VSS_E_INVALID_XML_DOCUMENT
            } else {
                S_FALSE
            }
        }
    }
}

unsafe extern "win64" fn sset_save_as_xml(
    this: *mut ComObj<SnapshotSetObj>,
    out_xml: *mut LPWSTR,
) -> HRESULT {
    if !checked_write_null(out_xml) {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, snapshot_set_vtbl()) else {
        return E_INVALIDARG;
    };
    let xml = {
        let doc = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        serialize_snapshot_set_xml(&doc)
    };
    match alloc_bstr(&xml) {
        Ok(b) => {
            let _ = checked_write(out_xml, b);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn sset_get_toplevel_node(
    this: *mut ComObj<SnapshotSetObj>,
    out_node: *mut *mut c_void,
) -> HRESULT {
    if !checked_write_null(out_node) {
        return E_INVALIDARG;
    }
    if obj_from_iface(this, snapshot_set_vtbl()).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn sset_get_snapshot_set_id(
    this: *mut ComObj<SnapshotSetObj>,
    out_id: *mut Guid,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_set_vtbl()) else {
        return E_INVALIDARG;
    };
    let id = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner()).snapshot_set_id;
    if !checked_write_guid(out_id, id) {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn sset_get_description(
    this: *mut ComObj<SnapshotSetObj>,
    out_desc: *mut LPWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_set_vtbl()) else {
        let _ = checked_write_null(out_desc);
        return E_INVALIDARG;
    };
    let val = obj
        .inner
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .description
        .clone();
    write_optional_bstr(out_desc, val, false)
}

unsafe extern "win64" fn sset_set_description(
    this: *mut ComObj<SnapshotSetObj>,
    desc: LPCWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_set_vtbl()) else {
        return E_INVALIDARG;
    };
    let Some(text) = checked_read_wide(desc, MAX_SHORT_CHARS) else {
        return E_INVALIDARG;
    };
    obj.inner
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .description = Some(text);
    S_OK
}

unsafe extern "win64" fn sset_get_metadata(
    this: *mut ComObj<SnapshotSetObj>,
    out_meta: *mut LPWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_set_vtbl()) else {
        let _ = checked_write_null(out_meta);
        return E_INVALIDARG;
    };
    let val = obj
        .inner
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .metadata
        .clone();
    write_optional_bstr(out_meta, val, false)
}

unsafe extern "win64" fn sset_set_metadata(
    this: *mut ComObj<SnapshotSetObj>,
    meta: LPCWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_set_vtbl()) else {
        return E_INVALIDARG;
    };
    let Some(text) = checked_read_wide(meta, MAX_XML_CHARS) else {
        return E_INVALIDARG;
    };
    obj.inner
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .metadata = Some(text);
    S_OK
}

unsafe extern "win64" fn sset_get_context(
    this: *mut ComObj<SnapshotSetObj>,
    out_ctx: *mut LONG,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_set_vtbl()) else {
        return E_INVALIDARG;
    };
    let ctx = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner()).context;
    if !checked_write(out_ctx, ctx) {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn sset_get_snapshot_count(
    this: *mut ComObj<SnapshotSetObj>,
    out_count: *mut UINT,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_set_vtbl()) else {
        return E_INVALIDARG;
    };
    let cnt = obj
        .inner
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .snapshots
        .len() as u32;
    if !checked_write(out_count, cnt) {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn sset_get_original_snapshot_count(
    this: *mut ComObj<SnapshotSetObj>,
    out_count: *mut LONG,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_set_vtbl()) else {
        return E_INVALIDARG;
    };
    let cnt = obj
        .inner
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .original_count;
    if !checked_write(out_count, cnt) {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn sset_set_original_snapshot_count(
    this: *mut ComObj<SnapshotSetObj>,
    count: LONG,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_set_vtbl()) else {
        return E_INVALIDARG;
    };
    if count < 0 {
        return E_INVALIDARG;
    }
    obj.inner
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .original_count = count;
    S_OK
}

unsafe extern "win64" fn sset_get_snapshot_description(
    this: *mut ComObj<SnapshotSetObj>,
    index: UINT,
    out_snap: *mut *mut c_void,
) -> HRESULT {
    if !checked_write_null(out_snap) {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, snapshot_set_vtbl()) else {
        return E_INVALIDARG;
    };
    let snap_id = {
        let doc = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        match doc.snapshots.get(index as usize) {
            Some(s) => s.snapshot_id,
            None => return VSS_E_OBJECT_NOT_FOUND,
        }
    };
    let child = ComObj::new(
        snapshot_desc_vtbl(),
        SnapshotDescObj {
            doc: Arc::clone(&obj.inner.doc),
            snapshot_id: snap_id,
        },
    );
    let _ = checked_write(out_snap, child as *mut c_void);
    S_OK
}

unsafe extern "win64" fn sset_find_snapshot_description(
    this: *mut ComObj<SnapshotSetObj>,
    snapshot_id: *const Guid,
    out_snap: *mut *mut c_void,
) -> HRESULT {
    if !checked_write_null(out_snap) {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, snapshot_set_vtbl()) else {
        return E_INVALIDARG;
    };
    let Some(sid) = checked_read_guid(snapshot_id) else {
        return E_INVALIDARG;
    };
    let found = {
        let doc = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        doc.snapshots.iter().any(|s| s.snapshot_id == sid)
    };
    if !found {
        return VSS_E_OBJECT_NOT_FOUND;
    }
    let child = ComObj::new(
        snapshot_desc_vtbl(),
        SnapshotDescObj {
            doc: Arc::clone(&obj.inner.doc),
            snapshot_id: sid,
        },
    );
    let _ = checked_write(out_snap, child as *mut c_void);
    S_OK
}

unsafe extern "win64" fn sset_add_snapshot_description(
    this: *mut ComObj<SnapshotSetObj>,
    snapshot_id: *const Guid,
    provider_id: *const Guid,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_set_vtbl()) else {
        return E_INVALIDARG;
    };
    let (Some(sid), Some(pid)) = (checked_read_guid(snapshot_id), checked_read_guid(provider_id))
    else {
        return E_INVALIDARG;
    };
    let mut doc = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    if doc.snapshots.iter().any(|s| s.snapshot_id == sid) {
        return VSS_E_OBJECT_ALREADY_EXISTS;
    }
    doc.snapshots.push(SnapshotDescData::new(sid, pid));
    S_OK
}

unsafe extern "win64" fn sset_delete_snapshot_description(
    this: *mut ComObj<SnapshotSetObj>,
    snapshot_id: *const Guid,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_set_vtbl()) else {
        return E_INVALIDARG;
    };
    let Some(sid) = checked_read_guid(snapshot_id) else {
        return E_INVALIDARG;
    };
    let mut doc = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    let Some(pos) = doc.snapshots.iter().position(|s| s.snapshot_id == sid) else {
        return VSS_E_OBJECT_NOT_FOUND;
    };
    doc.snapshots.remove(pos);
    S_OK
}

// --- IVssSnapshotDescription (29 slots) ---

fn with_snap<R>(
    obj: &ComObj<SnapshotDescObj>,
    f: impl FnOnce(&SnapshotDescData) -> R,
) -> Result<R, HRESULT> {
    let doc = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    let snap = doc
        .snapshots
        .iter()
        .find(|s| s.snapshot_id == obj.inner.snapshot_id)
        .ok_or(VSS_E_OBJECT_NOT_FOUND)?;
    Ok(f(snap))
}

fn with_snap_mut<R>(
    obj: &ComObj<SnapshotDescObj>,
    f: impl FnOnce(&mut SnapshotDescData) -> R,
) -> Result<R, HRESULT> {
    let mut doc = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    let snap = doc
        .snapshots
        .iter_mut()
        .find(|s| s.snapshot_id == obj.inner.snapshot_id)
        .ok_or(VSS_E_OBJECT_NOT_FOUND)?;
    Ok(f(snap))
}

unsafe extern "win64" fn sdesc_get_snapshot_id(
    this: *mut ComObj<SnapshotDescObj>,
    out_id: *mut Guid,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        return E_INVALIDARG;
    };
    match with_snap(obj, |s| s.snapshot_id) {
        Ok(id) if checked_write_guid(out_id, id) => S_OK,
        Ok(_) => E_INVALIDARG,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn sdesc_get_provider_id(
    this: *mut ComObj<SnapshotDescObj>,
    out_id: *mut Guid,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        return E_INVALIDARG;
    };
    match with_snap(obj, |s| s.provider_id) {
        Ok(id) if checked_write_guid(out_id, id) => S_OK,
        Ok(_) => E_INVALIDARG,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn sdesc_set_provider_id(
    this: *mut ComObj<SnapshotDescObj>,
    provider_id: *const Guid,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        return E_INVALIDARG;
    };
    let Some(pid) = checked_read_guid(provider_id) else {
        return E_INVALIDARG;
    };
    with_snap_mut(obj, |s| s.provider_id = pid).map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn sdesc_get_timestamp(
    this: *mut ComObj<SnapshotDescObj>,
    out_ts: *mut LONGLONG,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        return E_INVALIDARG;
    };
    if !checked_write(out_ts, 0) {
        return E_INVALIDARG;
    }
    match with_snap(obj, |s| s.timestamp) {
        Ok(Some(ts)) => {
            let _ = checked_write(out_ts, ts);
            S_OK
        }
        Ok(None) => S_FALSE,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn sdesc_set_timestamp(
    this: *mut ComObj<SnapshotDescObj>,
    ts: LONGLONG,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        return E_INVALIDARG;
    };
    with_snap_mut(obj, |s| s.timestamp = Some(ts)).map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn sdesc_get_attributes(
    this: *mut ComObj<SnapshotDescObj>,
    out_attr: *mut LONG,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        return E_INVALIDARG;
    };
    if !checked_write(out_attr, 0) {
        return E_INVALIDARG;
    }
    match with_snap(obj, |s| s.attributes) {
        Ok(Some(v)) => {
            let _ = checked_write(out_attr, v);
            S_OK
        }
        Ok(None) => S_FALSE,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn sdesc_set_attributes(
    this: *mut ComObj<SnapshotDescObj>,
    attrs: LONG,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        return E_INVALIDARG;
    };
    with_snap_mut(obj, |s| s.attributes = Some(attrs)).map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn sdesc_get_origin(
    this: *mut ComObj<SnapshotDescObj>,
    out_machine: *mut LPWSTR,
    out_volume: *mut LPWSTR,
) -> HRESULT {
    let ok_m = checked_write_null(out_machine);
    let ok_v = checked_write_null(out_volume);
    if !ok_m || !ok_v {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        return E_INVALIDARG;
    };
    let (machine, volume) = match with_snap(obj, |s| {
        (s.originating_machine.clone(), s.original_volume_name.clone())
    }) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let (Some(m), Some(v)) = (machine, volume) else {
        return VSS_E_INVALID_XML_DOCUMENT;
    };
    let bm = match alloc_bstr(&m) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let bv = match alloc_bstr(&v) {
        Ok(b) => b,
        Err(hr) => {
            SysFreeString(bm);
            return hr;
        }
    };
    let _ = checked_write(out_machine, bm);
    let _ = checked_write(out_volume, bv);
    S_OK
}

unsafe extern "win64" fn sdesc_set_origin(
    this: *mut ComObj<SnapshotDescObj>,
    machine: LPCWSTR,
    volume: LPCWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        return E_INVALIDARG;
    };
    let (Some(m), Some(v)) = (
        checked_read_wide(machine, MAX_SHORT_CHARS),
        checked_read_wide(volume, MAX_SHORT_CHARS),
    ) else {
        return E_INVALIDARG;
    };
    with_snap_mut(obj, |s| {
        s.originating_machine = Some(m);
        s.original_volume_name = Some(v);
    })
    .map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn sdesc_is_dynamic_volume(
    this: *mut ComObj<SnapshotDescObj>,
    out_dyn: *mut u8,
) -> HRESULT {
    if !checked_write(out_dyn, 0) {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        return E_INVALIDARG;
    };
    match with_snap(obj, |s| s.is_dynamic_volume) {
        Ok(Some(v)) => {
            let _ = checked_write(out_dyn, u8::from(v));
            S_OK
        }
        Ok(None) => S_FALSE,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn sdesc_set_is_dynamic_volume(
    this: *mut ComObj<SnapshotDescObj>,
    is_dyn: u8,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        return E_INVALIDARG;
    };
    with_snap_mut(obj, |s| s.is_dynamic_volume = Some(is_dyn != 0)).map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn sdesc_get_service_machine(
    this: *mut ComObj<SnapshotDescObj>,
    out_sm: *mut LPWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        let _ = checked_write_null(out_sm);
        return E_INVALIDARG;
    };
    match with_snap(obj, |s| s.service_machine.clone()) {
        Ok(v) => write_optional_bstr(out_sm, v, false),
        Err(hr) => {
            let _ = checked_write_null(out_sm);
            hr
        }
    }
}

unsafe extern "win64" fn sdesc_set_service_machine(
    this: *mut ComObj<SnapshotDescObj>,
    sm: LPCWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        return E_INVALIDARG;
    };
    let Some(v) = checked_read_wide(sm, MAX_SHORT_CHARS) else {
        return E_INVALIDARG;
    };
    with_snap_mut(obj, |s| s.service_machine = Some(v)).map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn sdesc_get_device_name(
    this: *mut ComObj<SnapshotDescObj>,
    out_dev: *mut LPWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        let _ = checked_write_null(out_dev);
        return E_INVALIDARG;
    };
    match with_snap(obj, |s| s.device_name.clone()) {
        Ok(v) => write_optional_bstr(out_dev, v, false),
        Err(hr) => {
            let _ = checked_write_null(out_dev);
            hr
        }
    }
}

unsafe extern "win64" fn sdesc_set_device_name(
    this: *mut ComObj<SnapshotDescObj>,
    dev: LPCWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        return E_INVALIDARG;
    };
    let Some(v) = checked_read_wide(dev, MAX_SHORT_CHARS) else {
        return E_INVALIDARG;
    };
    with_snap_mut(obj, |s| s.device_name = Some(v)).map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn sdesc_get_exposure(
    this: *mut ComObj<SnapshotDescObj>,
    out_name: *mut LPWSTR,
    out_path: *mut LPWSTR,
) -> HRESULT {
    let ok_n = checked_write_null(out_name);
    let ok_p = checked_write_null(out_path);
    if !ok_n || !ok_p {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        return E_INVALIDARG;
    };
    let (name, path) = match with_snap(obj, |s| (s.exposed_name.clone(), s.exposed_path.clone())) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    if name.is_none() && path.is_none() {
        return S_FALSE;
    }
    let bn = match name {
        Some(n) => match alloc_bstr(&n) {
            Ok(b) => b,
            Err(hr) => return hr,
        },
        None => std::ptr::null_mut(),
    };
    let bp = match path {
        Some(p) => match alloc_bstr(&p) {
            Ok(b) => b,
            Err(hr) => {
                SysFreeString(bn);
                return hr;
            }
        },
        None => std::ptr::null_mut(),
    };
    let _ = checked_write(out_name, bn);
    let _ = checked_write(out_path, bp);
    S_OK
}

unsafe extern "win64" fn sdesc_set_exposure(
    this: *mut ComObj<SnapshotDescObj>,
    name: LPCWSTR,
    path: LPCWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        return E_INVALIDARG;
    };
    let name_opt = match checked_read_wide_opt(name, MAX_SHORT_CHARS) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let path_opt = match checked_read_wide_opt(path, MAX_SHORT_CHARS) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    with_snap_mut(obj, |s| {
        s.exposed_name = name_opt;
        s.exposed_path = path_opt;
    })
    .map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn sdesc_get_lun_count(
    this: *mut ComObj<SnapshotDescObj>,
    out_cnt: *mut UINT,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        return E_INVALIDARG;
    };
    match with_snap(obj, |s| s.luns.len() as u32) {
        Ok(c) if checked_write(out_cnt, c) => S_OK,
        Ok(_) => E_INVALIDARG,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn sdesc_add_lun_mapping(this: *mut ComObj<SnapshotDescObj>) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        return E_INVALIDARG;
    };
    with_snap_mut(obj, |s| s.luns.push(LunMappingData::default())).map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn sdesc_get_lun_mapping(
    this: *mut ComObj<SnapshotDescObj>,
    index: UINT,
    out_lm: *mut *mut c_void,
) -> HRESULT {
    if !checked_write_null(out_lm) {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        return E_INVALIDARG;
    };
    let ok = match with_snap(obj, |s| (index as usize) < s.luns.len()) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    if !ok {
        return VSS_E_OBJECT_NOT_FOUND;
    }
    let child = ComObj::new(
        lun_mapping_vtbl(),
        LunMappingObj {
            doc: Arc::clone(&obj.inner.doc),
            snapshot_id: obj.inner.snapshot_id,
            lun_index: index as usize,
        },
    );
    let _ = checked_write(out_lm, child as *mut c_void);
    S_OK
}

unsafe extern "win64" fn sdesc_get_mapped_snapshot_id(
    this: *mut ComObj<SnapshotDescObj>,
    out_id: *mut Guid,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        return E_INVALIDARG;
    };
    if !checked_write_guid(out_id, Guid::ZERO) {
        return E_INVALIDARG;
    }
    match with_snap(obj, |s| s.mapped_snapshot_id) {
        Ok(Some(id)) => {
            let _ = checked_write_guid(out_id, id);
            S_OK
        }
        Ok(None) => S_FALSE,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn sdesc_set_mapped_snapshot_id(
    this: *mut ComObj<SnapshotDescObj>,
    mapped_id: *const Guid,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        return E_INVALIDARG;
    };
    let Some(id) = checked_read_guid(mapped_id) else {
        return E_INVALIDARG;
    };
    with_snap_mut(obj, |s| s.mapped_snapshot_id = Some(id)).map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn sdesc_get_mapped_origin(
    this: *mut ComObj<SnapshotDescObj>,
    out_vol: *mut LPWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        let _ = checked_write_null(out_vol);
        return E_INVALIDARG;
    };
    match with_snap(obj, |s| s.mapped_volume_name.clone()) {
        Ok(v) => write_optional_bstr(out_vol, v, false),
        Err(hr) => {
            let _ = checked_write_null(out_vol);
            hr
        }
    }
}

unsafe extern "win64" fn sdesc_set_mapped_origin(
    this: *mut ComObj<SnapshotDescObj>,
    vol: LPCWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        return E_INVALIDARG;
    };
    let Some(v) = checked_read_wide(vol, MAX_SHORT_CHARS) else {
        return E_INVALIDARG;
    };
    with_snap_mut(obj, |s| s.mapped_volume_name = Some(v)).map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn sdesc_get_mapped_origin_path(
    this: *mut ComObj<SnapshotDescObj>,
    out_path: *mut LPWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        let _ = checked_write_null(out_path);
        return E_INVALIDARG;
    };
    match with_snap(obj, |s| s.mapped_path_from_root.clone()) {
        Ok(v) => write_optional_bstr(out_path, v, false),
        Err(hr) => {
            let _ = checked_write_null(out_path);
            hr
        }
    }
}

unsafe extern "win64" fn sdesc_set_mapped_origin_path(
    this: *mut ComObj<SnapshotDescObj>,
    path: LPCWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, snapshot_desc_vtbl()) else {
        return E_INVALIDARG;
    };
    let Some(v) = checked_read_wide(path, MAX_SHORT_CHARS) else {
        return E_INVALIDARG;
    };
    with_snap_mut(obj, |s| s.mapped_path_from_root = Some(v)).map_or_else(|hr| hr, |_| S_OK)
}

// --- IVssLunMapping (12 slots) ---

fn with_lm<R>(
    obj: &ComObj<LunMappingObj>,
    f: impl FnOnce(&LunMappingData) -> R,
) -> Result<R, HRESULT> {
    let doc = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    let snap = doc
        .snapshots
        .iter()
        .find(|s| s.snapshot_id == obj.inner.snapshot_id)
        .ok_or(VSS_E_OBJECT_NOT_FOUND)?;
    let lm = snap
        .luns
        .get(obj.inner.lun_index)
        .ok_or(VSS_E_OBJECT_NOT_FOUND)?;
    Ok(f(lm))
}

fn with_lm_mut<R>(
    obj: &ComObj<LunMappingObj>,
    f: impl FnOnce(&mut LunMappingData) -> R,
) -> Result<R, HRESULT> {
    let mut doc = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    let snap = doc
        .snapshots
        .iter_mut()
        .find(|s| s.snapshot_id == obj.inner.snapshot_id)
        .ok_or(VSS_E_OBJECT_NOT_FOUND)?;
    let lm = snap
        .luns
        .get_mut(obj.inner.lun_index)
        .ok_or(VSS_E_OBJECT_NOT_FOUND)?;
    Ok(f(lm))
}

unsafe extern "win64" fn lm_add_disk_extent(
    this: *mut ComObj<LunMappingObj>,
    starting_offset: ULONGLONG,
    length: ULONGLONG,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, lun_mapping_vtbl()) else {
        return E_INVALIDARG;
    };
    with_lm_mut(obj, |lm| lm.extents.push((starting_offset, length)))
        .map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn lm_get_disk_extent_count(
    this: *mut ComObj<LunMappingObj>,
    out_cnt: *mut UINT,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, lun_mapping_vtbl()) else {
        return E_INVALIDARG;
    };
    match with_lm(obj, |lm| lm.extents.len() as u32) {
        Ok(c) if checked_write(out_cnt, c) => S_OK,
        Ok(_) => E_INVALIDARG,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn lm_get_disk_extent(
    this: *mut ComObj<LunMappingObj>,
    index: UINT,
    out_offset: *mut ULONGLONG,
    out_len: *mut ULONGLONG,
) -> HRESULT {
    let ok_o = checked_write(out_offset, 0);
    let ok_l = checked_write(out_len, 0);
    if !ok_o || !ok_l {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, lun_mapping_vtbl()) else {
        return E_INVALIDARG;
    };
    match with_lm(obj, |lm| lm.extents.get(index as usize).copied()) {
        Ok(Some((off, len))) => {
            let _ = checked_write(out_offset, off);
            let _ = checked_write(out_len, len);
            S_OK
        }
        Ok(None) => VSS_E_OBJECT_NOT_FOUND,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn lm_get_source_device(
    this: *mut ComObj<LunMappingObj>,
    out_dev: *mut LPWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, lun_mapping_vtbl()) else {
        let _ = checked_write_null(out_dev);
        return E_INVALIDARG;
    };
    match with_lm(obj, |lm| lm.source_device.clone()) {
        Ok(v) => write_optional_bstr(out_dev, v, false),
        Err(hr) => {
            let _ = checked_write_null(out_dev);
            hr
        }
    }
}

unsafe extern "win64" fn lm_set_source_device(
    this: *mut ComObj<LunMappingObj>,
    dev: LPCWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, lun_mapping_vtbl()) else {
        return E_INVALIDARG;
    };
    let Some(v) = checked_read_wide(dev, MAX_SHORT_CHARS) else {
        return E_INVALIDARG;
    };
    with_lm_mut(obj, |lm| lm.source_device = Some(v)).map_or_else(|hr| hr, |_| S_OK)
}

unsafe fn lm_get_lun_common(
    this: *mut ComObj<LunMappingObj>,
    is_dest: bool,
    out_lun: *mut *mut c_void,
) -> HRESULT {
    if !checked_write_null(out_lun) {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, lun_mapping_vtbl()) else {
        return E_INVALIDARG;
    };
    if let Err(hr) = with_lm(obj, |_| ()) {
        return hr;
    }
    let child = ComObj::new(
        lun_info_vtbl(),
        LunInfoObj {
            doc: Arc::clone(&obj.inner.doc),
            snapshot_id: obj.inner.snapshot_id,
            lun_index: obj.inner.lun_index,
            is_dest,
        },
    );
    let _ = checked_write(out_lun, child as *mut c_void);
    S_OK
}

unsafe extern "win64" fn lm_get_source_lun(
    this: *mut ComObj<LunMappingObj>,
    out_lun: *mut *mut c_void,
) -> HRESULT {
    lm_get_lun_common(this, false, out_lun)
}

unsafe extern "win64" fn lm_get_destination_lun(
    this: *mut ComObj<LunMappingObj>,
    out_lun: *mut *mut c_void,
) -> HRESULT {
    lm_get_lun_common(this, true, out_lun)
}

unsafe extern "win64" fn lm_get_lun_id(
    this: *mut ComObj<LunMappingObj>,
    out_id: *mut Guid,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, lun_mapping_vtbl()) else {
        return E_INVALIDARG;
    };
    if !checked_write_guid(out_id, Guid::ZERO) {
        return E_INVALIDARG;
    }
    match with_lm(obj, |lm| lm.lun_id) {
        Ok(Some(id)) => {
            let _ = checked_write_guid(out_id, id);
            S_OK
        }
        Ok(None) => S_FALSE,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn lm_set_lun_id(
    this: *mut ComObj<LunMappingObj>,
    lun_id: *const Guid,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, lun_mapping_vtbl()) else {
        return E_INVALIDARG;
    };
    let Some(id) = checked_read_guid(lun_id) else {
        return E_INVALIDARG;
    };
    with_lm_mut(obj, |lm| lm.lun_id = Some(id)).map_or_else(|hr| hr, |_| S_OK)
}

// --- IVssLunInformation (12 slots) ---

fn with_li<R>(obj: &ComObj<LunInfoObj>, f: impl FnOnce(&LunInfoData) -> R) -> Result<R, HRESULT> {
    let doc = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    let snap = doc
        .snapshots
        .iter()
        .find(|s| s.snapshot_id == obj.inner.snapshot_id)
        .ok_or(VSS_E_OBJECT_NOT_FOUND)?;
    let lm = snap
        .luns
        .get(obj.inner.lun_index)
        .ok_or(VSS_E_OBJECT_NOT_FOUND)?;
    let li = if obj.inner.is_dest {
        &lm.dest_lun
    } else {
        &lm.source_lun
    };
    Ok(f(li))
}

fn with_li_mut<R>(
    obj: &ComObj<LunInfoObj>,
    f: impl FnOnce(&mut LunInfoData) -> R,
) -> Result<R, HRESULT> {
    let mut doc = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    let snap = doc
        .snapshots
        .iter_mut()
        .find(|s| s.snapshot_id == obj.inner.snapshot_id)
        .ok_or(VSS_E_OBJECT_NOT_FOUND)?;
    let lm = snap
        .luns
        .get_mut(obj.inner.lun_index)
        .ok_or(VSS_E_OBJECT_NOT_FOUND)?;
    let li = if obj.inner.is_dest {
        &mut lm.dest_lun
    } else {
        &mut lm.source_lun
    };
    Ok(f(li))
}

unsafe extern "win64" fn li_set_lun_basic_type(
    this: *mut ComObj<LunInfoObj>,
    device_type: BYTE,
    device_type_modifier: BYTE,
    command_queueing: BOOL,
    vendor_id: LPCSTR,
    product_id: LPCSTR,
    product_revision: LPCSTR,
    serial_number: LPCSTR,
    bus_type: u32,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, lun_info_vtbl()) else {
        return E_INVALIDARG;
    };
    let vid = match checked_read_ansi_opt(vendor_id, MAX_SHORT_CHARS) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let pid = match checked_read_ansi_opt(product_id, MAX_SHORT_CHARS) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let rev = match checked_read_ansi_opt(product_revision, MAX_SHORT_CHARS) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let ser = match checked_read_ansi_opt(serial_number, MAX_SHORT_CHARS) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    with_li_mut(obj, |li| {
        li.has_basic = true;
        li.device_type = device_type;
        li.device_type_modifier = device_type_modifier;
        li.command_queueing = command_queueing != 0;
        li.vendor_id = vid;
        li.product_id = pid;
        li.product_revision = rev;
        li.serial_number = ser;
        li.bus_type = bus_type;
    })
    .map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn li_get_lun_basic_type(
    this: *mut ComObj<LunInfoObj>,
    out_dt: *mut BYTE,
    out_dtm: *mut BYTE,
    out_cq: *mut BOOL,
    out_vendor: *mut LPSTR,
    out_product: *mut LPSTR,
    out_rev: *mut LPSTR,
    out_serial: *mut LPSTR,
    out_bus: *mut u32,
) -> HRESULT {
    let ok = checked_write(out_dt, 0)
        & checked_write(out_dtm, 0)
        & checked_write(out_cq, FALSE)
        & checked_write_null(out_vendor)
        & checked_write_null(out_product)
        & checked_write_null(out_rev)
        & checked_write_null(out_serial)
        & checked_write(out_bus, 0);
    if !ok {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, lun_info_vtbl()) else {
        return E_INVALIDARG;
    };
    let data = match with_li(obj, Clone::clone) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    if !data.has_basic {
        return S_FALSE;
    }
    let mut allocs: [LPSTR; 4] = [std::ptr::null_mut(); 4];
    let fields = [
        data.vendor_id.as_deref(),
        data.product_id.as_deref(),
        data.product_revision.as_deref(),
        data.serial_number.as_deref(),
    ];
    for (i, field) in fields.into_iter().enumerate() {
        if let Some(s) = field {
            match alloc_cotask_ansi(s) {
                Ok(p) => allocs[i] = p,
                Err(hr) => {
                    for prev in &allocs[..i] {
                        if !prev.is_null() {
                            CoTaskMemFree(*prev as *mut c_void);
                        }
                    }
                    return hr;
                }
            }
        }
    }
    let _ = checked_write(out_dt, data.device_type);
    let _ = checked_write(out_dtm, data.device_type_modifier);
    let _ = checked_write(out_cq, if data.command_queueing { TRUE } else { FALSE });
    let _ = checked_write(out_vendor, allocs[0]);
    let _ = checked_write(out_product, allocs[1]);
    let _ = checked_write(out_rev, allocs[2]);
    let _ = checked_write(out_serial, allocs[3]);
    let _ = checked_write(out_bus, data.bus_type);
    S_OK
}

unsafe extern "win64" fn li_get_disk_signature(
    this: *mut ComObj<LunInfoObj>,
    out_sig: *mut Guid,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, lun_info_vtbl()) else {
        return E_INVALIDARG;
    };
    if !checked_write_guid(out_sig, Guid::ZERO) {
        return E_INVALIDARG;
    }
    match with_li(obj, |li| li.disk_signature) {
        Ok(Some(sig)) => {
            let _ = checked_write_guid(out_sig, sig);
            S_OK
        }
        Ok(None) => S_FALSE,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn li_set_disk_signature(
    this: *mut ComObj<LunInfoObj>,
    sig: *const Guid,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, lun_info_vtbl()) else {
        return E_INVALIDARG;
    };
    let Some(g) = checked_read_guid(sig) else {
        return E_INVALIDARG;
    };
    with_li_mut(obj, |li| li.disk_signature = Some(g)).map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn li_add_interconnect_address(
    this: *mut ComObj<LunInfoObj>,
    addr_type: ULONG,
    cb_port: ULONG,
    pb_port: *const BYTE,
    cb_address: ULONG,
    pb_address: *const BYTE,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, lun_info_vtbl()) else {
        return E_INVALIDARG;
    };
    let Some(port) = checked_read_bytes(pb_port, cb_port as usize, MAX_BLOB_BYTES) else {
        return E_INVALIDARG;
    };
    let Some(address) = checked_read_bytes(pb_address, cb_address as usize, MAX_BLOB_BYTES) else {
        return E_INVALIDARG;
    };
    with_li_mut(obj, |li| {
        li.interconnects
            .push(InterconnectAddr { addr_type, port, address });
    })
    .map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn li_get_interconnect_address_count(
    this: *mut ComObj<LunInfoObj>,
    out_cnt: *mut UINT,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, lun_info_vtbl()) else {
        return E_INVALIDARG;
    };
    match with_li(obj, |li| li.interconnects.len() as u32) {
        Ok(c) if checked_write(out_cnt, c) => S_OK,
        Ok(_) => E_INVALIDARG,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn li_get_interconnect_address(
    this: *mut ComObj<LunInfoObj>,
    index: UINT,
    out_type: *mut ULONG,
    out_cb_port: *mut ULONG,
    out_pb_port: *mut *mut BYTE,
    out_cb_addr: *mut ULONG,
    out_pb_addr: *mut *mut BYTE,
) -> HRESULT {
    let ok = checked_write(out_type, 0)
        & checked_write(out_cb_port, 0)
        & checked_write_null(out_pb_port)
        & checked_write(out_cb_addr, 0)
        & checked_write_null(out_pb_addr);
    if !ok {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, lun_info_vtbl()) else {
        return E_INVALIDARG;
    };
    let ic = match with_li(obj, |li| li.interconnects.get(index as usize).cloned()) {
        Ok(Some(v)) => v,
        Ok(None) => return VSS_E_OBJECT_NOT_FOUND,
        Err(hr) => return hr,
    };
    let p_port = if ic.port.is_empty() {
        std::ptr::null_mut()
    } else {
        match alloc_cotask_bytes(&ic.port) {
            Ok(p) => p,
            Err(hr) => return hr,
        }
    };
    let p_addr = if ic.address.is_empty() {
        std::ptr::null_mut()
    } else {
        match alloc_cotask_bytes(&ic.address) {
            Ok(p) => p,
            Err(hr) => {
                if !p_port.is_null() {
                    CoTaskMemFree(p_port as *mut c_void);
                }
                return hr;
            }
        }
    };
    let _ = checked_write(out_type, ic.addr_type);
    let _ = checked_write(out_cb_port, ic.port.len() as u32);
    let _ = checked_write(out_pb_port, p_port);
    let _ = checked_write(out_cb_addr, ic.address.len() as u32);
    let _ = checked_write(out_pb_addr, p_addr);
    S_OK
}

unsafe extern "win64" fn li_set_storage_device_id_descriptor(
    this: *mut ComObj<LunInfoObj>,
    desc: *const BYTE,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, lun_info_vtbl()) else {
        return E_INVALIDARG;
    };
    if desc.is_null() || inaccessible(desc as usize, 12, false).is_some() {
        return E_INVALIDARG;
    }
    // STORAGE_DEVICE_ID_DESCRIPTOR: DWORD Version (+0x00), DWORD Size (+0x04), DWORD NumberOfIdentifiers (+0x08).
    let Some(size) = checked_read(desc.add(4) as *const u32) else {
        return E_INVALIDARG;
    };
    if size < 12 || (size as usize) > MAX_BLOB_BYTES {
        return E_INVALIDARG;
    }
    let Some(bytes) = checked_read_bytes(desc, size as usize, MAX_BLOB_BYTES) else {
        return E_INVALIDARG;
    };
    with_li_mut(obj, |li| li.storage_device_id = Some(bytes)).map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn li_get_storage_device_id_descriptor(
    this: *mut ComObj<LunInfoObj>,
    out_desc: *mut *mut BYTE,
) -> HRESULT {
    if !checked_write_null(out_desc) {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, lun_info_vtbl()) else {
        return E_INVALIDARG;
    };
    let bytes = match with_li(obj, |li| li.storage_device_id.clone()) {
        Ok(Some(b)) => b,
        Ok(None) => return S_FALSE,
        Err(hr) => return hr,
    };
    match alloc_cotask_bytes(&bytes) {
        Ok(p) => {
            let _ = checked_write(out_desc, p);
            S_OK
        }
        Err(hr) => hr,
    }
}

/// Retail Win64 `#16` (`?CreateVssSnapshotSetDescription@@YAJU_GUID@@JPEAPEAVIVssSnapshotSetDescription@@@Z`).
pub unsafe extern "win64" fn create_vss_snapshot_set_description(
    snapshot_set_id: *const Guid,
    context: LONG,
    out_desc: *mut *mut c_void,
) -> HRESULT {
    if !checked_write_null(out_desc) {
        return E_INVALIDARG;
    }
    let Some(id) = checked_read_guid(snapshot_set_id) else {
        return E_INVALIDARG;
    };
    let doc = Arc::new(Mutex::new(SnapshotSetDoc {
        snapshot_set_id: id,
        context,
        description: None,
        metadata: None,
        original_count: 0,
        snapshots: Vec::new(),
    }));
    let obj = ComObj::new(snapshot_set_vtbl(), SnapshotSetObj { doc });
    let _ = checked_write(out_desc, obj as *mut c_void);
    S_OK
}

/// Retail Win64 `#42` (`?LoadVssSnapshotSetDescription@@YAJPEBGPEAPEAVIVssSnapshotSetDescription@@U_GUID@@@Z`).
pub unsafe extern "win64" fn load_vss_snapshot_set_description(
    xml: LPCWSTR,
    out_desc: *mut *mut c_void,
    provider_id: *const Guid,
) -> HRESULT {
    if !checked_write_null(out_desc) {
        return E_INVALIDARG;
    }
    let Some(xml_str) = checked_read_wide(xml, MAX_XML_CHARS) else {
        return E_INVALIDARG;
    };
    let Some(filter_provider) = checked_read_guid(provider_id) else {
        return E_INVALIDARG;
    };
    let doc = match parse_snapshot_set_xml(&xml_str) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    if filter_provider != Guid::ZERO
        && !doc
            .snapshots
            .iter()
            .any(|s| s.provider_id == filter_provider)
    {
        return VSS_E_OBJECT_NOT_FOUND;
    }
    let obj = ComObj::new(
        snapshot_set_vtbl(),
        SnapshotSetObj { doc: Arc::new(Mutex::new(doc)) },
    );
    let _ = checked_write(out_desc, obj as *mut c_void);
    S_OK
}

// ---------------------------------------------------------------------------
// 3. Writer Metadata model + IVssExamineWriterMetadata / IVssExpressWriter
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct FileDescData {
    path: String,
    filespec: String,
    recursive: bool,
    alternate_location: Option<String>,
    backup_type_mask: u32,
}

#[derive(Clone, Default)]
struct DependencyData {
    writer_id: Guid,
    logical_path: Option<String>,
    component_name: String,
}

#[derive(Clone, Default)]
struct ComponentData {
    comp_type: u32,
    logical_path: Option<String>,
    component_name: String,
    caption: Option<String>,
    icon: Vec<u8>,
    restore_metadata: bool,
    notify_on_backup_complete: bool,
    selectable: bool,
    selectable_for_restore: bool,
    component_flags: u32,
    files: Vec<FileDescData>,
    database_files: Vec<FileDescData>,
    database_log_files: Vec<FileDescData>,
    dependencies: Vec<DependencyData>,
}

#[derive(Clone)]
struct RestoreMethodData {
    method: u32,
    service: Option<String>,
    user_procedure: Option<String>,
    writer_restore: u32,
    reboot_required: bool,
    alternate_mappings: Vec<FileDescData>,
}

impl Default for RestoreMethodData {
    fn default() -> Self {
        Self {
            method: 0,
            service: None,
            user_procedure: None,
            writer_restore: 0,
            reboot_required: false,
            alternate_mappings: Vec::new(),
        }
    }
}

#[derive(Clone, Default)]
struct WriterMetadataDoc {
    instance_id: Guid,
    writer_id: Guid,
    friendly_name: String,
    instance_name: Option<String>,
    usage_type: u32,
    source_type: u32,
    major_version: u32,
    minor_version: u32,
    backup_schema: u32,
    include_files: Vec<FileDescData>,
    exclude_files: Vec<FileDescData>,
    exclude_from_snapshot: Vec<FileDescData>,
    components: Vec<ComponentData>,
    restore_method: Option<RestoreMethodData>,
}

fn usage_to_xml(v: u32) -> &'static str {
    match v {
        1 => "BOOTABLE_SYSTEM_STATE",
        2 => "SYSTEM_SERVICE",
        3 => "USER_DATA",
        4 => "OTHER",
        _ => "OTHER",
    }
}

fn usage_from_xml(s: &str) -> Option<u32> {
    match s {
        "BOOTABLE_SYSTEM_STATE" | "BootableSystemState" => Some(1),
        "SYSTEM_SERVICE" | "SystemService" => Some(2),
        "USER_DATA" | "UserData" => Some(3),
        "OTHER" | "Other" => Some(4),
        "UNDEFINED" => Some(0),
        _ => s.parse::<u32>().ok(),
    }
}

fn source_to_xml(v: u32) -> &'static str {
    match v {
        1 => "TRANSACTION_DB",
        2 => "NONTRANSACTIONAL_DB",
        3 => "OTHER",
        _ => "OTHER",
    }
}

fn source_from_xml(s: &str) -> Option<u32> {
    match s {
        "TRANSACTION_DB" | "TransactionDb" => Some(1),
        "NONTRANSACTIONAL_DB" | "NonTransactionDb" => Some(2),
        "OTHER" | "Other" => Some(3),
        "UNDEFINED" => Some(0),
        _ => s.parse::<u32>().ok(),
    }
}

fn comp_type_to_xml(v: u32) -> &'static str {
    match v {
        VSS_CT_DATABASE => "database",
        VSS_CT_FILEGROUP => "filegroup",
        _ => "filegroup",
    }
}

fn comp_type_from_xml(s: &str) -> Option<u32> {
    match s {
        "database" | "DATABASE" => Some(VSS_CT_DATABASE),
        "filegroup" | "FILE_GROUP" => Some(VSS_CT_FILEGROUP),
        "UNDEFINED" => Some(0),
        _ => s.parse::<u32>().ok(),
    }
}

fn restore_method_to_xml(v: u32) -> &'static str {
    match v {
        1 => "RESTORE_IF_NONE_THERE",
        2 => "RESTORE_IF_CAN_BE_REPLACED",
        3 => "STOP_RESTART_SERVICE",
        4 => "RESTORE_TO_ALTERNATE_LOCATION",
        5 => "REPLACE_AT_REBOOT",
        6 => "REPLACE_AT_REBOOT_IF_CANNOT_REPLACE",
        7 => "CUSTOM",
        8 => "RESTORE_STOP_START_SERVICE",
        _ => "CUSTOM",
    }
}

fn restore_method_from_xml(s: &str) -> Option<u32> {
    match s {
        "RESTORE_IF_NONE_THERE" => Some(1),
        "RESTORE_IF_CAN_BE_REPLACED" => Some(2),
        "STOP_RESTART_SERVICE" => Some(3),
        "RESTORE_TO_ALTERNATE_LOCATION" => Some(4),
        "REPLACE_AT_REBOOT" => Some(5),
        "REPLACE_AT_REBOOT_IF_CANNOT_REPLACE" => Some(6),
        "CUSTOM" => Some(7),
        "RESTORE_STOP_START_SERVICE" => Some(8),
        "UNDEFINED" => Some(0),
        _ => s.parse::<u32>().ok(),
    }
}

fn writer_restore_to_xml(v: u32) -> &'static str {
    match v {
        1 => "never",
        2 => "ifReplaceFails",
        3 => "always",
        _ => "never",
    }
}

fn writer_restore_from_xml(s: &str) -> Option<u32> {
    match s {
        "never" => Some(1),
        "ifReplaceFails" => Some(2),
        "always" => Some(3),
        "UNDEFINED" => Some(0),
        _ => s.parse::<u32>().ok(),
    }
}

fn serialize_file_node(tag: &str, f: &FileDescData, include_mask: bool, out: &mut String) {
    out.push('<');
    out.push_str(tag);
    out.push_str(&format!(
        " path=\"{}\" filespec=\"{}\" recursive=\"{}\"",
        xml_escape_attr(&f.path),
        xml_escape_attr(&f.filespec),
        xml_bool(f.recursive)
    ));
    if let Some(ref alt) = f.alternate_location {
        out.push_str(&format!(" alternatePath=\"{}\"", xml_escape_attr(alt)));
    }
    if include_mask {
        out.push_str(&format!(" filespecBackupType=\"{}\"", f.backup_type_mask));
    }
    out.push_str("/>");
}

fn serialize_writer_metadata_xml(doc: &WriterMetadataDoc) -> String {
    let mut out = String::from(
        "<WRITER_METADATA xmlns=\"x-schema:#VssWriterMetadataInfo\" version=\"1.2\"",
    );
    if doc.backup_schema != 0 {
        out.push_str(&format!(" backupSchema=\"{}\"", doc.backup_schema));
    }
    out.push('>');
    out.push_str(&format!(
        "<IDENTIFICATION writerId=\"{}\" instanceId=\"{}\" friendlyName=\"{}\" usage=\"{}\" dataSource=\"{}\" majorVersion=\"{}\" minorVersion=\"{}\"",
        format_guid_braced(doc.writer_id),
        format_guid_braced(doc.instance_id),
        xml_escape_attr(&doc.friendly_name),
        usage_to_xml(doc.usage_type),
        source_to_xml(doc.source_type),
        doc.major_version,
        doc.minor_version
    ));
    if let Some(ref inst_name) = doc.instance_name {
        out.push_str(&format!(" instanceName=\"{}\"", xml_escape_attr(inst_name)));
    }
    out.push_str("/>");

    out.push_str("<BACKUP_LOCATIONS>");
    for f in &doc.include_files {
        serialize_file_node("INCLUDE_FILES", f, false, &mut out);
    }
    for f in &doc.exclude_files {
        serialize_file_node("EXCLUDE_FILES", f, false, &mut out);
    }
    for f in &doc.exclude_from_snapshot {
        serialize_file_node("EXCLUDE_FILES_FROM_SNAPSHOT", f, false, &mut out);
    }
    for comp in &doc.components {
        out.push_str(&format!(
            "<COMPONENT componentType=\"{}\" componentName=\"{}\" restoreMetadata=\"{}\" notifyOnBackupComplete=\"{}\" selectable=\"{}\" selectableForRestore=\"{}\"",
            comp_type_to_xml(comp.comp_type),
            xml_escape_attr(&comp.component_name),
            xml_bool(comp.restore_metadata),
            xml_bool(comp.notify_on_backup_complete),
            xml_bool(comp.selectable),
            xml_bool(comp.selectable_for_restore)
        ));
        if let Some(ref lp) = comp.logical_path {
            out.push_str(&format!(" logicalPath=\"{}\"", xml_escape_attr(lp)));
        }
        if let Some(ref cap) = comp.caption {
            out.push_str(&format!(" caption=\"{}\"", xml_escape_attr(cap)));
        }
        if !comp.icon.is_empty() {
            out.push_str(&format!(" icon=\"{}\"", b64_encode(&comp.icon)));
        }
        if comp.component_flags != 0 {
            out.push_str(&format!(" componentFlags=\"{}\"", comp.component_flags));
        }
        out.push('>');
        for f in &comp.files {
            serialize_file_node("FILE_LIST", f, true, &mut out);
        }
        for f in &comp.database_files {
            serialize_file_node("DATABASE_FILES", f, true, &mut out);
        }
        for f in &comp.database_log_files {
            serialize_file_node("DATABASE_LOGFILES", f, true, &mut out);
        }
        for d in &comp.dependencies {
            out.push_str(&format!(
                "<DEPENDENCY onWriterId=\"{}\" onComponentName=\"{}\"",
                format_guid_braced(d.writer_id),
                xml_escape_attr(&d.component_name)
            ));
            if let Some(ref lp) = d.logical_path {
                out.push_str(&format!(" onLogicalPath=\"{}\"", xml_escape_attr(lp)));
            }
            out.push_str("/>");
        }
        out.push_str("</COMPONENT>");
    }
    out.push_str("</BACKUP_LOCATIONS>");

    if let Some(ref rm) = doc.restore_method {
        out.push_str(&format!(
            "<RESTORE_METHOD method=\"{}\" writerRestore=\"{}\" rebootRequired=\"{}\"",
            restore_method_to_xml(rm.method),
            writer_restore_to_xml(rm.writer_restore),
            xml_bool(rm.reboot_required)
        ));
        if let Some(ref svc) = rm.service {
            out.push_str(&format!(" service=\"{}\"", xml_escape_attr(svc)));
        }
        if let Some(ref up) = rm.user_procedure {
            out.push_str(&format!(" userProcedure=\"{}\"", xml_escape_attr(up)));
        }
        out.push('>');
        for m in &rm.alternate_mappings {
            serialize_file_node("ALTERNATE_LOCATION_MAPPING", m, false, &mut out);
        }
        out.push_str("</RESTORE_METHOD>");
    }
    out.push_str("</WRITER_METADATA>");
    out
}

fn parse_file_node(node: &XmlNode) -> Result<FileDescData, HRESULT> {
    let path = node
        .attr("path")
        .ok_or(VSS_E_INVALID_XML_DOCUMENT)?
        .to_string();
    let filespec = node
        .attr("filespec")
        .ok_or(VSS_E_INVALID_XML_DOCUMENT)?
        .to_string();
    let recursive = match node.attr("recursive") {
        Some(v) => parse_xml_bool(v).ok_or(VSS_E_INVALID_XML_DOCUMENT)?,
        None => false,
    };
    let alternate_location = node.attr("alternatePath").map(str::to_string);
    let backup_type_mask = match node.attr("filespecBackupType") {
        Some(v) => v.parse::<u32>().map_err(|_| VSS_E_INVALID_XML_DOCUMENT)?,
        None => VSS_FSBT_ALL_BACKUP_REQUIRED | VSS_FSBT_ALL_SNAPSHOT_REQUIRED,
    };
    Ok(FileDescData {
        path,
        filespec,
        recursive,
        alternate_location,
        backup_type_mask,
    })
}

fn parse_writer_metadata_xml(xml: &str) -> Result<WriterMetadataDoc, HRESULT> {
    let root = parse_xml_root(xml)?;
    let wm = unwrap_optional_root(&root, "WRITER_METADATA").ok_or(VSS_E_INVALID_XML_DOCUMENT)?;
    let ident = wm
        .children
        .iter()
        .find(|c| c.name == "IDENTIFICATION")
        .ok_or(VSS_E_INVALID_XML_DOCUMENT)?;

    let writer_id = parse_guid_str(ident.attr("writerId").ok_or(VSS_E_INVALID_XML_DOCUMENT)?)
        .ok_or(VSS_E_INVALID_XML_DOCUMENT)?;
    let instance_id = parse_guid_str(ident.attr("instanceId").ok_or(VSS_E_INVALID_XML_DOCUMENT)?)
        .ok_or(VSS_E_INVALID_XML_DOCUMENT)?;
    let friendly_name = ident
        .attr("friendlyName")
        .ok_or(VSS_E_INVALID_XML_DOCUMENT)?
        .to_string();
    let instance_name = ident.attr("instanceName").map(str::to_string);
    let usage_type = ident
        .attr("usage")
        .and_then(usage_from_xml)
        .ok_or(VSS_E_INVALID_XML_DOCUMENT)?;
    let source_type = ident
        .attr("dataSource")
        .and_then(source_from_xml)
        .ok_or(VSS_E_INVALID_XML_DOCUMENT)?;
    let major_version = match ident.attr("majorVersion") {
        Some(v) => v.parse::<u32>().map_err(|_| VSS_E_INVALID_XML_DOCUMENT)?,
        None => 0,
    };
    let minor_version = match ident.attr("minorVersion") {
        Some(v) => v.parse::<u32>().map_err(|_| VSS_E_INVALID_XML_DOCUMENT)?,
        None => 0,
    };
    let mut backup_schema = match wm.attr("backupSchema") {
        Some(v) => v.parse::<u32>().map_err(|_| VSS_E_INVALID_XML_DOCUMENT)?,
        None => 0,
    };

    let mut include_files = Vec::new();
    let mut exclude_files = Vec::new();
    let mut exclude_from_snapshot = Vec::new();
    let mut components = Vec::new();
    let mut restore_method = None;

    for child in &wm.children {
        match child.name.as_str() {
            "BACKUP_LOCATIONS" => {
                if let Some(bs) = child.attr("backupSchema") {
                    backup_schema = bs.parse::<u32>().map_err(|_| VSS_E_INVALID_XML_DOCUMENT)?;
                }
                for bl in &child.children {
                    match bl.name.as_str() {
                        "INCLUDE_FILES" => include_files.push(parse_file_node(bl)?),
                        "EXCLUDE_FILES" => exclude_files.push(parse_file_node(bl)?),
                        "EXCLUDE_FILES_FROM_SNAPSHOT" => {
                            exclude_from_snapshot.push(parse_file_node(bl)?);
                        }
                        "COMPONENT" => {
                            let comp_type = bl
                                .attr("componentType")
                                .and_then(comp_type_from_xml)
                                .ok_or(VSS_E_INVALID_XML_DOCUMENT)?;
                            let component_name = bl
                                .attr("componentName")
                                .ok_or(VSS_E_INVALID_XML_DOCUMENT)?
                                .to_string();
                            let logical_path = bl.attr("logicalPath").map(str::to_string);
                            let caption = bl.attr("caption").map(str::to_string);
                            let icon = match bl.attr("icon") {
                                Some(b) => b64_decode(b).ok_or(VSS_E_INVALID_XML_DOCUMENT)?,
                                None => Vec::new(),
                            };
                            let restore_metadata = match bl.attr("restoreMetadata") {
                                Some(v) => parse_xml_bool(v).ok_or(VSS_E_INVALID_XML_DOCUMENT)?,
                                None => false,
                            };
                            let notify_on_backup_complete =
                                match bl.attr("notifyOnBackupComplete") {
                                    Some(v) => {
                                        parse_xml_bool(v).ok_or(VSS_E_INVALID_XML_DOCUMENT)?
                                    }
                                    None => false,
                                };
                            let selectable = match bl.attr("selectable") {
                                Some(v) => parse_xml_bool(v).ok_or(VSS_E_INVALID_XML_DOCUMENT)?,
                                None => false,
                            };
                            let selectable_for_restore = match bl.attr("selectableForRestore") {
                                Some(v) => parse_xml_bool(v).ok_or(VSS_E_INVALID_XML_DOCUMENT)?,
                                None => false,
                            };
                            let component_flags = match bl.attr("componentFlags") {
                                Some(v) => {
                                    v.parse::<u32>().map_err(|_| VSS_E_INVALID_XML_DOCUMENT)?
                                }
                                None => 0,
                            };
                            let mut comp = ComponentData {
                                comp_type,
                                logical_path,
                                component_name,
                                caption,
                                icon,
                                restore_metadata,
                                notify_on_backup_complete,
                                selectable,
                                selectable_for_restore,
                                component_flags,
                                files: Vec::new(),
                                database_files: Vec::new(),
                                database_log_files: Vec::new(),
                                dependencies: Vec::new(),
                            };
                            for cc in &bl.children {
                                match cc.name.as_str() {
                                    "FILE_LIST" => comp.files.push(parse_file_node(cc)?),
                                    "DATABASE_FILES" => {
                                        comp.database_files.push(parse_file_node(cc)?);
                                    }
                                    "DATABASE_LOGFILES" => {
                                        comp.database_log_files.push(parse_file_node(cc)?);
                                    }
                                    "DEPENDENCY" => {
                                        let wid = parse_guid_str(
                                            cc.attr("onWriterId")
                                                .ok_or(VSS_E_INVALID_XML_DOCUMENT)?,
                                        )
                                        .ok_or(VSS_E_INVALID_XML_DOCUMENT)?;
                                        let cname = cc
                                            .attr("onComponentName")
                                            .ok_or(VSS_E_INVALID_XML_DOCUMENT)?
                                            .to_string();
                                        let lpath = cc.attr("onLogicalPath").map(str::to_string);
                                        comp.dependencies.push(DependencyData {
                                            writer_id: wid,
                                            logical_path: lpath,
                                            component_name: cname,
                                        });
                                    }
                                    _ => {}
                                }
                            }
                            components.push(comp);
                        }
                        _ => {}
                    }
                }
            }
            "RESTORE_METHOD" => {
                let method = child
                    .attr("method")
                    .and_then(restore_method_from_xml)
                    .ok_or(VSS_E_INVALID_XML_DOCUMENT)?;
                let writer_restore = match child.attr("writerRestore") {
                    Some(v) => writer_restore_from_xml(v).ok_or(VSS_E_INVALID_XML_DOCUMENT)?,
                    None => 0,
                };
                let reboot_required = match child.attr("rebootRequired") {
                    Some(v) => parse_xml_bool(v).ok_or(VSS_E_INVALID_XML_DOCUMENT)?,
                    None => false,
                };
                let mut alternate_mappings = Vec::new();
                for rc in &child.children {
                    if rc.name == "ALTERNATE_LOCATION_MAPPING" {
                        alternate_mappings.push(parse_file_node(rc)?);
                    }
                }
                restore_method = Some(RestoreMethodData {
                    method,
                    service: child.attr("service").map(str::to_string),
                    user_procedure: child.attr("userProcedure").map(str::to_string),
                    writer_restore,
                    reboot_required,
                    alternate_mappings,
                });
            }
            _ => {}
        }
    }

    Ok(WriterMetadataDoc {
        instance_id,
        writer_id,
        friendly_name,
        instance_name,
        usage_type,
        source_type,
        major_version,
        minor_version,
        backup_schema,
        include_files,
        exclude_files,
        exclude_from_snapshot,
        components,
        restore_method,
    })
}

/// Verified Win64 `VSS_COMPONENTINFO` (`0x48` = 72 bytes, `CVssWMComponentLite::GetComponentInfo`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct VssComponentInfo {
    pub comp_type: u32,
    pub _pad0: u32,
    pub bstr_logical_path: LPWSTR,
    pub bstr_component_name: LPWSTR,
    pub bstr_caption: LPWSTR,
    pub pb_icon: *mut u8,
    pub cb_icon: u32,
    pub b_restore_metadata: u8,
    pub b_notify_on_backup_complete: u8,
    pub b_selectable: u8,
    pub b_selectable_for_restore: u8,
    pub dw_component_flags: u32,
    pub c_file_count: u32,
    pub c_databases: u32,
    pub c_log_files: u32,
    pub c_dependencies: u32,
    pub _pad1: u32,
}

const _: () = assert!(std::mem::size_of::<VssComponentInfo>() == 0x48);

// --- IVssWMFiledesc (8 slots) ---

struct WmFiledescObj {
    data: FileDescData,
}

fn wm_filedesc_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            com_qi_notimpl as usize,
            com_add_ref::<WmFiledescObj> as usize,
            com_release::<WmFiledescObj> as usize,
            wmf_get_path as usize,
            wmf_get_filespec as usize,
            wmf_get_recursive as usize,
            wmf_get_alternate_location as usize,
            wmf_get_backup_type_mask as usize,
        ]
    })
}

fn new_wm_filedesc(data: FileDescData) -> *mut c_void {
    ComObj::new(wm_filedesc_vtbl(), WmFiledescObj { data }) as *mut c_void
}

unsafe extern "win64" fn wmf_get_path(
    this: *mut ComObj<WmFiledescObj>,
    out_path: *mut LPWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, wm_filedesc_vtbl()) else {
        let _ = checked_write_null(out_path);
        return E_INVALIDARG;
    };
    write_optional_bstr(out_path, Some(obj.inner.data.path.clone()), true)
}

unsafe extern "win64" fn wmf_get_filespec(
    this: *mut ComObj<WmFiledescObj>,
    out_spec: *mut LPWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, wm_filedesc_vtbl()) else {
        let _ = checked_write_null(out_spec);
        return E_INVALIDARG;
    };
    write_optional_bstr(out_spec, Some(obj.inner.data.filespec.clone()), true)
}

unsafe extern "win64" fn wmf_get_recursive(
    this: *mut ComObj<WmFiledescObj>,
    out_rec: *mut u8,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, wm_filedesc_vtbl()) else {
        return E_INVALIDARG;
    };
    if !checked_write(out_rec, u8::from(obj.inner.data.recursive)) {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn wmf_get_alternate_location(
    this: *mut ComObj<WmFiledescObj>,
    out_alt: *mut LPWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, wm_filedesc_vtbl()) else {
        let _ = checked_write_null(out_alt);
        return E_INVALIDARG;
    };
    write_optional_bstr(out_alt, obj.inner.data.alternate_location.clone(), false)
}

unsafe extern "win64" fn wmf_get_backup_type_mask(
    this: *mut ComObj<WmFiledescObj>,
    out_mask: *mut DWORD,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, wm_filedesc_vtbl()) else {
        return E_INVALIDARG;
    };
    if !checked_write(out_mask, obj.inner.data.backup_type_mask) {
        return E_INVALIDARG;
    }
    S_OK
}

// --- IVssWMDependency (6 slots) ---

struct WmDependencyObj {
    data: DependencyData,
}

fn wm_dependency_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            com_qi_notimpl as usize,
            com_add_ref::<WmDependencyObj> as usize,
            com_release::<WmDependencyObj> as usize,
            wmd_get_writer_id as usize,
            wmd_get_logical_path as usize,
            wmd_get_component_name as usize,
        ]
    })
}

unsafe extern "win64" fn wmd_get_writer_id(
    this: *mut ComObj<WmDependencyObj>,
    out_id: *mut Guid,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, wm_dependency_vtbl()) else {
        return E_INVALIDARG;
    };
    if !checked_write_guid(out_id, obj.inner.data.writer_id) {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn wmd_get_logical_path(
    this: *mut ComObj<WmDependencyObj>,
    out_path: *mut LPWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, wm_dependency_vtbl()) else {
        let _ = checked_write_null(out_path);
        return E_INVALIDARG;
    };
    write_optional_bstr(out_path, obj.inner.data.logical_path.clone(), false)
}

unsafe extern "win64" fn wmd_get_component_name(
    this: *mut ComObj<WmDependencyObj>,
    out_name: *mut LPWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, wm_dependency_vtbl()) else {
        let _ = checked_write_null(out_name);
        return E_INVALIDARG;
    };
    write_optional_bstr(out_name, Some(obj.inner.data.component_name.clone()), true)
}

// --- IVssWMComponent (9 slots) ---

struct WmComponentObj {
    data: ComponentData,
}

fn wm_component_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            com_qi_notimpl as usize,
            com_add_ref::<WmComponentObj> as usize,
            com_release::<WmComponentObj> as usize,
            wmc_get_component_info as usize,
            wmc_free_component_info as usize,
            wmc_get_file as usize,
            wmc_get_database_file as usize,
            wmc_get_database_log_file as usize,
            wmc_get_dependency as usize,
        ]
    })
}

unsafe extern "win64" fn wmc_get_component_info(
    this: *mut ComObj<WmComponentObj>,
    out_info: *mut *mut VssComponentInfo,
) -> HRESULT {
    if !checked_write_null(out_info) {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, wm_component_vtbl()) else {
        return E_INVALIDARG;
    };
    let c = &obj.inner.data;
    let raw = CoTaskMemAlloc(std::mem::size_of::<VssComponentInfo>()) as *mut VssComponentInfo;
    if raw.is_null() {
        return E_OUTOFMEMORY;
    }
    let lp = match c.logical_path.as_deref() {
        Some(s) => match alloc_bstr(s) {
            Ok(b) => b,
            Err(hr) => {
                CoTaskMemFree(raw as *mut c_void);
                return hr;
            }
        },
        None => std::ptr::null_mut(),
    };
    let cn = match alloc_bstr(&c.component_name) {
        Ok(b) => b,
        Err(hr) => {
            SysFreeString(lp);
            CoTaskMemFree(raw as *mut c_void);
            return hr;
        }
    };
    let cap = match c.caption.as_deref() {
        Some(s) => match alloc_bstr(s) {
            Ok(b) => b,
            Err(hr) => {
                SysFreeString(lp);
                SysFreeString(cn);
                CoTaskMemFree(raw as *mut c_void);
                return hr;
            }
        },
        None => std::ptr::null_mut(),
    };
    let icon = if c.icon.is_empty() {
        std::ptr::null_mut()
    } else {
        match alloc_cotask_bytes(&c.icon) {
            Ok(p) => p,
            Err(hr) => {
                SysFreeString(lp);
                SysFreeString(cn);
                SysFreeString(cap);
                CoTaskMemFree(raw as *mut c_void);
                return hr;
            }
        }
    };
    let info = VssComponentInfo {
        comp_type: c.comp_type,
        _pad0: 0,
        bstr_logical_path: lp,
        bstr_component_name: cn,
        bstr_caption: cap,
        pb_icon: icon,
        cb_icon: c.icon.len() as u32,
        b_restore_metadata: u8::from(c.restore_metadata),
        b_notify_on_backup_complete: u8::from(c.notify_on_backup_complete),
        b_selectable: u8::from(c.selectable),
        b_selectable_for_restore: u8::from(c.selectable_for_restore),
        dw_component_flags: c.component_flags,
        c_file_count: c.files.len() as u32,
        c_databases: c.database_files.len() as u32,
        c_log_files: c.database_log_files.len() as u32,
        c_dependencies: c.dependencies.len() as u32,
        _pad1: 0,
    };
    std::ptr::write_unaligned(raw, info);
    let _ = checked_write(out_info, raw);
    S_OK
}

unsafe extern "win64" fn wmc_free_component_info(
    this: *mut ComObj<WmComponentObj>,
    info_ptr: *mut VssComponentInfo,
) -> HRESULT {
    if obj_from_iface(this, wm_component_vtbl()).is_none() {
        return E_INVALIDARG;
    }
    if info_ptr.is_null() {
        return S_OK;
    }
    let Some(info) = checked_read(info_ptr) else {
        return E_INVALIDARG;
    };
    if !info.bstr_logical_path.is_null() {
        SysFreeString(info.bstr_logical_path);
    }
    if !info.bstr_component_name.is_null() {
        SysFreeString(info.bstr_component_name);
    }
    if !info.bstr_caption.is_null() {
        SysFreeString(info.bstr_caption);
    }
    if !info.pb_icon.is_null() {
        CoTaskMemFree(info.pb_icon as *mut c_void);
    }
    CoTaskMemFree(info_ptr as *mut c_void);
    S_OK
}

unsafe extern "win64" fn wmc_get_file(
    this: *mut ComObj<WmComponentObj>,
    index: UINT,
    out_fd: *mut *mut c_void,
) -> HRESULT {
    if !checked_write_null(out_fd) {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, wm_component_vtbl()) else {
        return E_INVALIDARG;
    };
    let Some(fd) = obj.inner.data.files.get(index as usize).cloned() else {
        return VSS_E_OBJECT_NOT_FOUND;
    };
    let _ = checked_write(out_fd, new_wm_filedesc(fd));
    S_OK
}

unsafe extern "win64" fn wmc_get_database_file(
    this: *mut ComObj<WmComponentObj>,
    index: UINT,
    out_fd: *mut *mut c_void,
) -> HRESULT {
    if !checked_write_null(out_fd) {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, wm_component_vtbl()) else {
        return E_INVALIDARG;
    };
    let Some(fd) = obj.inner.data.database_files.get(index as usize).cloned() else {
        return VSS_E_OBJECT_NOT_FOUND;
    };
    let _ = checked_write(out_fd, new_wm_filedesc(fd));
    S_OK
}

unsafe extern "win64" fn wmc_get_database_log_file(
    this: *mut ComObj<WmComponentObj>,
    index: UINT,
    out_fd: *mut *mut c_void,
) -> HRESULT {
    if !checked_write_null(out_fd) {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, wm_component_vtbl()) else {
        return E_INVALIDARG;
    };
    let Some(fd) = obj.inner.data.database_log_files.get(index as usize).cloned() else {
        return VSS_E_OBJECT_NOT_FOUND;
    };
    let _ = checked_write(out_fd, new_wm_filedesc(fd));
    S_OK
}

unsafe extern "win64" fn wmc_get_dependency(
    this: *mut ComObj<WmComponentObj>,
    index: UINT,
    out_dep: *mut *mut c_void,
) -> HRESULT {
    if !checked_write_null(out_dep) {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, wm_component_vtbl()) else {
        return E_INVALIDARG;
    };
    let Some(dep) = obj.inner.data.dependencies.get(index as usize).cloned() else {
        return VSS_E_OBJECT_NOT_FOUND;
    };
    let ptr = ComObj::new(wm_dependency_vtbl(), WmDependencyObj { data: dep }) as *mut c_void;
    let _ = checked_write(out_dep, ptr);
    S_OK
}

// --- IVssExamineWriterMetadata / Ex / Ex2 (18 slots) ---

struct ExamineWriterMetaObj {
    doc: Mutex<WriterMetadataDoc>,
}

fn examine_writer_meta_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ewm_query_interface as usize,
            com_add_ref::<ExamineWriterMetaObj> as usize,
            com_release::<ExamineWriterMetaObj> as usize,
            ewm_get_identity as usize,
            ewm_get_file_counts as usize,
            ewm_get_include_file as usize,
            ewm_get_exclude_file as usize,
            ewm_get_component as usize,
            ewm_get_restore_method as usize,
            ewm_get_alternate_location_mapping as usize,
            ewm_get_backup_schema as usize,
            ewm_get_document as usize,
            ewm_save_as_xml as usize,
            ewm_load_from_xml as usize,
            ewm_get_identity_ex as usize,
            ewm_get_version as usize,
            ewm_get_exclude_from_snapshot_count as usize,
            ewm_get_exclude_from_snapshot_file as usize,
        ]
    })
}

unsafe extern "win64" fn ewm_query_interface(
    this: *mut ComObj<ExamineWriterMetaObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if obj_from_iface(this, examine_writer_meta_vtbl()).is_none() {
        let _ = checked_write_null(ppv);
        return E_INVALIDARG;
    }
    if ppv.is_null() || inaccessible(ppv as usize, 8, true).is_some() {
        return E_INVALIDARG;
    }
    if riid.is_null() || inaccessible(riid as usize, 16, false).is_some() {
        let _ = checked_write_null(ppv);
        return E_INVALIDARG;
    }
    qi_helper(
        this,
        riid,
        ppv,
        &[
            IID_IVssExamineWriterMetadata,
            IID_IVssExamineWriterMetadataEx,
            IID_IVssExamineWriterMetadataEx2,
        ],
    )
}

unsafe extern "win64" fn ewm_get_identity(
    this: *mut ComObj<ExamineWriterMetaObj>,
    out_instance: *mut Guid,
    out_writer: *mut Guid,
    out_name: *mut LPWSTR,
    out_usage: *mut u32,
    out_source: *mut u32,
) -> HRESULT {
    let ok = checked_write_guid(out_instance, Guid::ZERO)
        & checked_write_guid(out_writer, Guid::ZERO)
        & checked_write_null(out_name)
        & checked_write(out_usage, 0)
        & checked_write(out_source, 0);
    if !ok {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, examine_writer_meta_vtbl()) else {
        return E_INVALIDARG;
    };
    let (iid, wid, name, usage, source) = {
        let d = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        (
            d.instance_id,
            d.writer_id,
            d.friendly_name.clone(),
            d.usage_type,
            d.source_type,
        )
    };
    let bname = match alloc_bstr(&name) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let _ = checked_write_guid(out_instance, iid);
    let _ = checked_write_guid(out_writer, wid);
    let _ = checked_write(out_name, bname);
    let _ = checked_write(out_usage, usage);
    let _ = checked_write(out_source, source);
    S_OK
}

unsafe extern "win64" fn ewm_get_file_counts(
    this: *mut ComObj<ExamineWriterMetaObj>,
    out_inc: *mut UINT,
    out_exc: *mut UINT,
    out_comp: *mut UINT,
) -> HRESULT {
    let ok = checked_write(out_inc, 0) & checked_write(out_exc, 0) & checked_write(out_comp, 0);
    if !ok {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, examine_writer_meta_vtbl()) else {
        return E_INVALIDARG;
    };
    let d = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    let _ = checked_write(out_inc, d.include_files.len() as u32);
    let _ = checked_write(out_exc, d.exclude_files.len() as u32);
    let _ = checked_write(out_comp, d.components.len() as u32);
    S_OK
}

unsafe extern "win64" fn ewm_get_include_file(
    this: *mut ComObj<ExamineWriterMetaObj>,
    index: UINT,
    out_fd: *mut *mut c_void,
) -> HRESULT {
    if !checked_write_null(out_fd) {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, examine_writer_meta_vtbl()) else {
        return E_INVALIDARG;
    };
    let fd = {
        let d = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        match d.include_files.get(index as usize).cloned() {
            Some(f) => f,
            None => return VSS_E_OBJECT_NOT_FOUND,
        }
    };
    let _ = checked_write(out_fd, new_wm_filedesc(fd));
    S_OK
}

unsafe extern "win64" fn ewm_get_exclude_file(
    this: *mut ComObj<ExamineWriterMetaObj>,
    index: UINT,
    out_fd: *mut *mut c_void,
) -> HRESULT {
    if !checked_write_null(out_fd) {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, examine_writer_meta_vtbl()) else {
        return E_INVALIDARG;
    };
    let fd = {
        let d = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        match d.exclude_files.get(index as usize).cloned() {
            Some(f) => f,
            None => return VSS_E_OBJECT_NOT_FOUND,
        }
    };
    let _ = checked_write(out_fd, new_wm_filedesc(fd));
    S_OK
}

unsafe extern "win64" fn ewm_get_component(
    this: *mut ComObj<ExamineWriterMetaObj>,
    index: UINT,
    out_comp: *mut *mut c_void,
) -> HRESULT {
    if !checked_write_null(out_comp) {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, examine_writer_meta_vtbl()) else {
        return E_INVALIDARG;
    };
    let comp = {
        let d = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        match d.components.get(index as usize).cloned() {
            Some(c) => c,
            None => return VSS_E_OBJECT_NOT_FOUND,
        }
    };
    let ptr = ComObj::new(wm_component_vtbl(), WmComponentObj { data: comp }) as *mut c_void;
    let _ = checked_write(out_comp, ptr);
    S_OK
}

unsafe extern "win64" fn ewm_get_restore_method(
    this: *mut ComObj<ExamineWriterMetaObj>,
    out_method: *mut u32,
    out_service: *mut LPWSTR,
    out_user_proc: *mut LPWSTR,
    out_writer_restore: *mut u32,
    out_reboot: *mut u8,
    out_mappings: *mut UINT,
) -> HRESULT {
    let ok = checked_write(out_method, 0)
        & checked_write_null(out_service)
        & checked_write_null(out_user_proc)
        & checked_write(out_writer_restore, 0)
        & checked_write(out_reboot, 0)
        & checked_write(out_mappings, 0);
    if !ok {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, examine_writer_meta_vtbl()) else {
        return E_INVALIDARG;
    };
    let rm = {
        let d = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        d.restore_method.clone()
    };
    let Some(rm) = rm else {
        return S_FALSE;
    };
    let bsvc = match rm.service.as_deref() {
        Some(s) => match alloc_bstr(s) {
            Ok(b) => b,
            Err(hr) => return hr,
        },
        None => std::ptr::null_mut(),
    };
    let bup = match rm.user_procedure.as_deref() {
        Some(s) => match alloc_bstr(s) {
            Ok(b) => b,
            Err(hr) => {
                SysFreeString(bsvc);
                return hr;
            }
        },
        None => std::ptr::null_mut(),
    };
    let _ = checked_write(out_method, rm.method);
    let _ = checked_write(out_service, bsvc);
    let _ = checked_write(out_user_proc, bup);
    let _ = checked_write(out_writer_restore, rm.writer_restore);
    let _ = checked_write(out_reboot, u8::from(rm.reboot_required));
    let _ = checked_write(out_mappings, rm.alternate_mappings.len() as u32);
    S_OK
}

unsafe extern "win64" fn ewm_get_alternate_location_mapping(
    this: *mut ComObj<ExamineWriterMetaObj>,
    index: UINT,
    out_fd: *mut *mut c_void,
) -> HRESULT {
    if !checked_write_null(out_fd) {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, examine_writer_meta_vtbl()) else {
        return E_INVALIDARG;
    };
    let fd = {
        let d = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        match d
            .restore_method
            .as_ref()
            .and_then(|rm| rm.alternate_mappings.get(index as usize))
            .cloned()
        {
            Some(f) => f,
            None => return VSS_E_OBJECT_NOT_FOUND,
        }
    };
    let _ = checked_write(out_fd, new_wm_filedesc(fd));
    S_OK
}

unsafe extern "win64" fn ewm_get_backup_schema(
    this: *mut ComObj<ExamineWriterMetaObj>,
    out_schema: *mut DWORD,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, examine_writer_meta_vtbl()) else {
        return E_INVALIDARG;
    };
    let mask = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner()).backup_schema;
    if !checked_write(out_schema, mask) {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn ewm_get_document(
    this: *mut ComObj<ExamineWriterMetaObj>,
    out_doc: *mut *mut c_void,
) -> HRESULT {
    if !checked_write_null(out_doc) {
        return E_INVALIDARG;
    }
    if obj_from_iface(this, examine_writer_meta_vtbl()).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn ewm_save_as_xml(
    this: *mut ComObj<ExamineWriterMetaObj>,
    out_xml: *mut LPWSTR,
) -> HRESULT {
    if !checked_write_null(out_xml) {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, examine_writer_meta_vtbl()) else {
        return E_INVALIDARG;
    };
    let xml = {
        let d = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        serialize_writer_metadata_xml(&d)
    };
    match alloc_bstr(&xml) {
        Ok(b) => {
            let _ = checked_write(out_xml, b);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn ewm_load_from_xml(
    this: *mut ComObj<ExamineWriterMetaObj>,
    xml: LPCWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, examine_writer_meta_vtbl()) else {
        return E_INVALIDARG;
    };
    let Some(xml_str) = checked_read_wide(xml, MAX_XML_CHARS) else {
        return E_INVALIDARG;
    };
    let parsed = match parse_writer_metadata_xml(&xml_str) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    *obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner()) = parsed;
    S_OK
}

unsafe extern "win64" fn ewm_get_identity_ex(
    this: *mut ComObj<ExamineWriterMetaObj>,
    out_instance: *mut Guid,
    out_writer: *mut Guid,
    out_name: *mut LPWSTR,
    out_inst_name: *mut LPWSTR,
    out_usage: *mut u32,
    out_source: *mut u32,
) -> HRESULT {
    let ok = checked_write_guid(out_instance, Guid::ZERO)
        & checked_write_guid(out_writer, Guid::ZERO)
        & checked_write_null(out_name)
        & checked_write_null(out_inst_name)
        & checked_write(out_usage, 0)
        & checked_write(out_source, 0);
    if !ok {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, examine_writer_meta_vtbl()) else {
        return E_INVALIDARG;
    };
    let (iid, wid, name, inst_name, usage, source) = {
        let d = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        (
            d.instance_id,
            d.writer_id,
            d.friendly_name.clone(),
            d.instance_name.clone(),
            d.usage_type,
            d.source_type,
        )
    };
    let bname = match alloc_bstr(&name) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    let binst = match inst_name.as_deref() {
        Some(s) => match alloc_bstr(s) {
            Ok(b) => b,
            Err(hr) => {
                SysFreeString(bname);
                return hr;
            }
        },
        None => std::ptr::null_mut(),
    };
    let _ = checked_write_guid(out_instance, iid);
    let _ = checked_write_guid(out_writer, wid);
    let _ = checked_write(out_name, bname);
    let _ = checked_write(out_inst_name, binst);
    let _ = checked_write(out_usage, usage);
    let _ = checked_write(out_source, source);
    S_OK
}

unsafe extern "win64" fn ewm_get_version(
    this: *mut ComObj<ExamineWriterMetaObj>,
    out_major: *mut DWORD,
    out_minor: *mut DWORD,
) -> HRESULT {
    let ok = checked_write(out_major, 0) & checked_write(out_minor, 0);
    if !ok {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, examine_writer_meta_vtbl()) else {
        return E_INVALIDARG;
    };
    let d = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    let _ = checked_write(out_major, d.major_version);
    let _ = checked_write(out_minor, d.minor_version);
    S_OK
}

unsafe extern "win64" fn ewm_get_exclude_from_snapshot_count(
    this: *mut ComObj<ExamineWriterMetaObj>,
    out_cnt: *mut UINT,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, examine_writer_meta_vtbl()) else {
        return E_INVALIDARG;
    };
    let cnt = obj
        .inner
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .exclude_from_snapshot
        .len() as u32;
    if !checked_write(out_cnt, cnt) {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn ewm_get_exclude_from_snapshot_file(
    this: *mut ComObj<ExamineWriterMetaObj>,
    index: UINT,
    out_fd: *mut *mut c_void,
) -> HRESULT {
    if !checked_write_null(out_fd) {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, examine_writer_meta_vtbl()) else {
        return E_INVALIDARG;
    };
    let fd = {
        let d = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        match d.exclude_from_snapshot.get(index as usize).cloned() {
            Some(f) => f,
            None => return VSS_E_OBJECT_NOT_FOUND,
        }
    };
    let _ = checked_write(out_fd, new_wm_filedesc(fd));
    S_OK
}

/// Retail Win64 `#15`/`#78` (`CreateVssExamineWriterMetadataInternal` &
/// `?CreateVssExamineWriterMetadata@@YAJPEAGPEAPEAVIVssExamineWriterMetadata@@@Z`).
pub unsafe extern "win64" fn create_vss_examine_writer_metadata_internal(
    xml: LPCWSTR,
    out_metadata: *mut *mut c_void,
) -> HRESULT {
    if !checked_write_null(out_metadata) {
        return E_INVALIDARG;
    }
    let Some(xml_str) = checked_read_wide(xml, MAX_XML_CHARS) else {
        return E_INVALIDARG;
    };
    let doc = match parse_writer_metadata_xml(&xml_str) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    let obj = ComObj::new(
        examine_writer_meta_vtbl(),
        ExamineWriterMetaObj { doc: Mutex::new(doc) },
    );
    let _ = checked_write(out_metadata, obj as *mut c_void);
    S_OK
}

// --- IVssCreateExpressWriterMetadata (10 slots) & IVssExpressWriter (7 slots) ---

struct CreateExpressMetaObj {
    doc: Arc<Mutex<WriterMetadataDoc>>,
}

struct ExpressWriterObj {
    metadata: Mutex<Option<Arc<Mutex<WriterMetadataDoc>>>>,
}

fn create_express_meta_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cewm_query_interface as usize,
            com_add_ref::<CreateExpressMetaObj> as usize,
            com_release::<CreateExpressMetaObj> as usize,
            cewm_add_exclude_files as usize,
            cewm_add_component as usize,
            cewm_add_files_to_file_group as usize,
            cewm_set_restore_method as usize,
            cewm_add_component_dependency as usize,
            cewm_set_backup_schema as usize,
            cewm_save_as_xml as usize,
        ]
    })
}

fn express_writer_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ew_query_interface as usize,
            com_add_ref::<ExpressWriterObj> as usize,
            com_release::<ExpressWriterObj> as usize,
            ew_create_metadata as usize,
            ew_load_metadata as usize,
            ew_register as usize,
            ew_unregister as usize,
        ]
    })
}

unsafe extern "win64" fn cewm_query_interface(
    this: *mut ComObj<CreateExpressMetaObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if obj_from_iface(this, create_express_meta_vtbl()).is_none() {
        let _ = checked_write_null(ppv);
        return E_INVALIDARG;
    }
    if ppv.is_null() || inaccessible(ppv as usize, 8, true).is_some() {
        return E_POINTER;
    }
    if riid.is_null() || inaccessible(riid as usize, 16, false).is_some() {
        let _ = checked_write_null(ppv);
        return E_POINTER;
    }
    qi_helper(this, riid, ppv, &[IID_IVssCreateExpressWriterMetadata])
}

unsafe extern "win64" fn cewm_add_exclude_files(
    this: *mut ComObj<CreateExpressMetaObj>,
    path: LPCWSTR,
    filespec: LPCWSTR,
    recursive: u8,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, create_express_meta_vtbl()) else {
        return E_INVALIDARG;
    };
    let (Some(p), Some(fs)) = (
        checked_read_wide(path, MAX_SHORT_CHARS),
        checked_read_wide(filespec, MAX_SHORT_CHARS),
    ) else {
        return E_INVALIDARG;
    };
    if p.is_empty() || fs.is_empty() {
        return E_INVALIDARG;
    }
    obj.inner
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .exclude_files
        .push(FileDescData {
            path: p,
            filespec: fs,
            recursive: recursive != 0,
            alternate_location: None,
            backup_type_mask: VSS_FSBT_ALL_BACKUP_REQUIRED | VSS_FSBT_ALL_SNAPSHOT_REQUIRED,
        });
    S_OK
}

unsafe extern "win64" fn cewm_add_component(
    this: *mut ComObj<CreateExpressMetaObj>,
    comp_type: u32,
    logical_path: LPCWSTR,
    component_name: LPCWSTR,
    caption: LPCWSTR,
    pb_icon: *const BYTE,
    cb_icon: UINT,
    restore_metadata: u8,
    notify_on_backup_complete: u8,
    selectable: u8,
    selectable_for_restore: u8,
    component_flags: DWORD,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, create_express_meta_vtbl()) else {
        return E_INVALIDARG;
    };
    if comp_type != VSS_CT_FILEGROUP {
        return E_INVALIDARG;
    }
    if restore_metadata != 0
        || notify_on_backup_complete != 0
        || (component_flags & VSS_CF_EXPRESS_DISALLOWED_MASK) != 0
    {
        return VSS_E_NOT_SUPPORTED;
    }
    let lpath = match checked_read_wide_opt(logical_path, MAX_SHORT_CHARS) {
        Ok(v) => v.filter(|s| !s.is_empty()),
        Err(hr) => return hr,
    };
    let Some(cname) = checked_read_wide(component_name, MAX_SHORT_CHARS) else {
        return E_INVALIDARG;
    };
    if cname.is_empty() {
        return E_INVALIDARG;
    }
    let cap = match checked_read_wide_opt(caption, MAX_SHORT_CHARS) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let Some(icon) = checked_read_bytes(pb_icon, cb_icon as usize, MAX_BLOB_BYTES) else {
        return E_INVALIDARG;
    };
    let mut doc = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    let dup = doc.components.iter().any(|c| {
        c.component_name.eq_ignore_ascii_case(&cname)
            && c.logical_path
                .as_deref()
                .unwrap_or("")
                .eq_ignore_ascii_case(lpath.as_deref().unwrap_or(""))
    });
    if dup {
        return VSS_E_OBJECT_ALREADY_EXISTS;
    }
    doc.components.push(ComponentData {
        comp_type,
        logical_path: lpath,
        component_name: cname,
        caption: cap,
        icon,
        restore_metadata: false,
        notify_on_backup_complete: false,
        selectable: selectable != 0,
        selectable_for_restore: selectable_for_restore != 0,
        component_flags,
        files: Vec::new(),
        database_files: Vec::new(),
        database_log_files: Vec::new(),
        dependencies: Vec::new(),
    });
    S_OK
}

unsafe extern "win64" fn cewm_add_files_to_file_group(
    this: *mut ComObj<CreateExpressMetaObj>,
    logical_path: LPCWSTR,
    group_name: LPCWSTR,
    path: LPCWSTR,
    filespec: LPCWSTR,
    recursive: u8,
    alternate_location: LPCWSTR,
    backup_type_mask: DWORD,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, create_express_meta_vtbl()) else {
        return E_INVALIDARG;
    };
    if !alternate_location.is_null() {
        return VSS_E_NOT_SUPPORTED;
    }
    let lpath = match checked_read_wide_opt(logical_path, MAX_SHORT_CHARS) {
        Ok(v) => v.filter(|s| !s.is_empty()),
        Err(hr) => return hr,
    };
    let (Some(gname), Some(p), Some(fs)) = (
        checked_read_wide(group_name, MAX_SHORT_CHARS),
        checked_read_wide(path, MAX_SHORT_CHARS),
        checked_read_wide(filespec, MAX_SHORT_CHARS),
    ) else {
        return E_INVALIDARG;
    };
    if gname.is_empty() || p.is_empty() || fs.is_empty() {
        return E_INVALIDARG;
    }
    let mut doc = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    let Some(comp) = doc.components.iter_mut().find(|c| {
        c.component_name.eq_ignore_ascii_case(&gname)
            && c.logical_path
                .as_deref()
                .unwrap_or("")
                .eq_ignore_ascii_case(lpath.as_deref().unwrap_or(""))
    }) else {
        return VSS_E_OBJECT_NOT_FOUND;
    };
    comp.files.push(FileDescData {
        path: p,
        filespec: fs,
        recursive: recursive != 0,
        alternate_location: None,
        backup_type_mask,
    });
    S_OK
}

unsafe extern "win64" fn cewm_set_restore_method(
    this: *mut ComObj<CreateExpressMetaObj>,
    method: u32,
    service: LPCWSTR,
    user_procedure: LPCWSTR,
    writer_restore: u32,
    reboot_required: u8,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, create_express_meta_vtbl()) else {
        return E_INVALIDARG;
    };
    if !(1..=8).contains(&method) {
        return E_INVALIDARG;
    }
    // Retail CVssCreateExpressWriterMetadata::SetRestoreMethod requires VSS_WRE_NEVER (1).
    if writer_restore != VSS_WRE_NEVER {
        return VSS_E_NOT_SUPPORTED;
    }
    let svc = match checked_read_wide_opt(service, MAX_SHORT_CHARS) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let up = match checked_read_wide_opt(user_procedure, MAX_SHORT_CHARS) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    obj.inner
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .restore_method = Some(RestoreMethodData {
        method,
        service: svc,
        user_procedure: up,
        writer_restore,
        reboot_required: reboot_required != 0,
        alternate_mappings: Vec::new(),
    });
    S_OK
}

unsafe extern "win64" fn cewm_add_component_dependency(
    this: *mut ComObj<CreateExpressMetaObj>,
    for_logical_path: LPCWSTR,
    for_component: LPCWSTR,
    on_writer_id: *const Guid,
    on_logical_path: LPCWSTR,
    on_component_name: LPCWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, create_express_meta_vtbl()) else {
        return E_INVALIDARG;
    };
    let for_lp = match checked_read_wide_opt(for_logical_path, MAX_SHORT_CHARS) {
        Ok(v) => v.filter(|s| !s.is_empty()),
        Err(hr) => return hr,
    };
    let Some(for_cn) = checked_read_wide(for_component, MAX_SHORT_CHARS) else {
        return E_INVALIDARG;
    };
    let Some(wid) = checked_read_guid(on_writer_id) else {
        return E_INVALIDARG;
    };
    if wid == Guid::ZERO {
        return E_INVALIDARG;
    }
    let on_lp = match checked_read_wide_opt(on_logical_path, MAX_SHORT_CHARS) {
        Ok(v) => v.filter(|s| !s.is_empty()),
        Err(hr) => return hr,
    };
    let Some(on_cn) = checked_read_wide(on_component_name, MAX_SHORT_CHARS) else {
        return E_INVALIDARG;
    };
    if for_cn.is_empty() || on_cn.is_empty() {
        return E_INVALIDARG;
    }
    let mut doc = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
    let Some(comp) = doc.components.iter_mut().find(|c| {
        c.component_name.eq_ignore_ascii_case(&for_cn)
            && c.logical_path
                .as_deref()
                .unwrap_or("")
                .eq_ignore_ascii_case(for_lp.as_deref().unwrap_or(""))
    }) else {
        return VSS_E_OBJECT_NOT_FOUND;
    };
    comp.dependencies.push(DependencyData {
        writer_id: wid,
        logical_path: on_lp,
        component_name: on_cn,
    });
    S_OK
}

unsafe extern "win64" fn cewm_set_backup_schema(
    this: *mut ComObj<CreateExpressMetaObj>,
    schema_mask: DWORD,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, create_express_meta_vtbl()) else {
        return E_INVALIDARG;
    };
    obj.inner
        .doc
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .backup_schema = schema_mask;
    S_OK
}

unsafe extern "win64" fn cewm_save_as_xml(
    this: *mut ComObj<CreateExpressMetaObj>,
    out_xml: *mut LPWSTR,
) -> HRESULT {
    if !checked_write_null(out_xml) {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, create_express_meta_vtbl()) else {
        return E_INVALIDARG;
    };
    let xml = {
        let d = obj.inner.doc.lock().unwrap_or_else(|e| e.into_inner());
        serialize_writer_metadata_xml(&d)
    };
    match alloc_bstr(&xml) {
        Ok(b) => {
            let _ = checked_write(out_xml, b);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn ew_query_interface(
    this: *mut ComObj<ExpressWriterObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if obj_from_iface(this, express_writer_vtbl()).is_none() {
        let _ = checked_write_null(ppv);
        return E_INVALIDARG;
    }
    if ppv.is_null() || inaccessible(ppv as usize, 8, true).is_some() {
        return E_POINTER;
    }
    if riid.is_null() || inaccessible(riid as usize, 16, false).is_some() {
        let _ = checked_write_null(ppv);
        return E_POINTER;
    }
    qi_helper(this, riid, ppv, &[IID_IVssExpressWriter])
}

unsafe extern "win64" fn ew_create_metadata(
    this: *mut ComObj<ExpressWriterObj>,
    writer_id: *const Guid,
    writer_name: LPCWSTR,
    usage_type: u32,
    version_major: DWORD,
    version_minor: DWORD,
    reserved: DWORD,
    out_meta: *mut *mut c_void,
) -> HRESULT {
    if !checked_write_null(out_meta) {
        return E_INVALIDARG;
    }
    let Some(obj) = obj_from_iface(this, express_writer_vtbl()) else {
        return E_INVALIDARG;
    };
    let Some(wid) = checked_read_guid(writer_id) else {
        return E_INVALIDARG;
    };
    let Some(name) = checked_read_wide(writer_name, MAX_SHORT_CHARS) else {
        return E_INVALIDARG;
    };
    if wid == Guid::ZERO || name.is_empty() || reserved != 0 || !(1..=4).contains(&usage_type) {
        return E_INVALIDARG;
    }
    let doc = Arc::new(Mutex::new(WriterMetadataDoc {
        instance_id: wid,
        writer_id: wid,
        friendly_name: name,
        instance_name: None,
        usage_type,
        source_type: 3, // VSS_ST_OTHER
        major_version: version_major,
        minor_version: version_minor,
        backup_schema: 0,
        include_files: Vec::new(),
        exclude_files: Vec::new(),
        exclude_from_snapshot: Vec::new(),
        components: Vec::new(),
        restore_method: None,
    }));
    *obj.inner.metadata.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&doc));
    let child = ComObj::new(create_express_meta_vtbl(), CreateExpressMetaObj { doc });
    let _ = checked_write(out_meta, child as *mut c_void);
    S_OK
}

unsafe extern "win64" fn ew_load_metadata(
    this: *mut ComObj<ExpressWriterObj>,
    metadata_xml: LPCWSTR,
    reserved: DWORD,
) -> HRESULT {
    let Some(obj) = obj_from_iface(this, express_writer_vtbl()) else {
        return E_INVALIDARG;
    };
    if reserved != 0 {
        return E_INVALIDARG;
    }
    let Some(xml_str) = checked_read_wide(metadata_xml, MAX_XML_CHARS) else {
        return E_INVALIDARG;
    };
    let parsed = match parse_writer_metadata_xml(&xml_str) {
        Ok(d) => d,
        Err(hr) => return hr,
    };
    *obj.inner.metadata.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(Arc::new(Mutex::new(parsed)));
    S_OK
}

unsafe extern "win64" fn ew_register(this: *mut ComObj<ExpressWriterObj>) -> HRESULT {
    if obj_from_iface(this, express_writer_vtbl()).is_none() {
        return E_INVALIDARG;
    }
    // Never mutate host %SystemRoot%\System32\vss\writers or registry.
    E_ACCESSDENIED
}

unsafe extern "win64" fn ew_unregister(
    this: *mut ComObj<ExpressWriterObj>,
    writer_id: *const Guid,
) -> HRESULT {
    if obj_from_iface(this, express_writer_vtbl()).is_none() {
        return E_INVALIDARG;
    }
    let Some(wid) = checked_read_guid(writer_id) else {
        return E_INVALIDARG;
    };
    if wid == Guid::ZERO {
        return E_INVALIDARG;
    }
    // Never mutate host %SystemRoot%\System32\vss\writers or registry.
    E_ACCESSDENIED
}

/// Retail Win64 `#79` (`CreateVssExpressWriterInternal`).
pub unsafe extern "win64" fn create_vss_express_writer_internal(
    out_writer: *mut *mut c_void,
) -> HRESULT {
    if !checked_write_null(out_writer) {
        return E_INVALIDARG;
    }
    let obj = ComObj::new(
        express_writer_vtbl(),
        ExpressWriterObj { metadata: Mutex::new(None) },
    );
    let _ = checked_write(out_writer, obj as *mut c_void);
    S_OK
}

// ---------------------------------------------------------------------------
// Native unit tests (always kept at the bottom of the file)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::IID_IUnknown;
    use crate::strings::{from_ansi, from_wide, to_wide_z};
    use std::ptr::{null, null_mut};

    #[test]
    fn jet_writer_on_hooks_match_retail_bool_semantics() {
        unsafe {
            let mut storage = [0x42u8; 18];
            let this_ptr = storage.as_mut_ptr().add(1) as LPVOID;
            let before = storage;

            jet_on_abort_begin(this_ptr);
            jet_on_abort_end(this_ptr);
            jet_on_abort_begin(null_mut());

            assert_eq!(jet_on_true_0(this_ptr), 1);
            assert_eq!(jet_on_true_0(null_mut()), 0);
            assert_eq!(jet_on_true_1(this_ptr, null_mut()), 1);
            assert_eq!(jet_on_true_1(null_mut(), null_mut()), 0);
            assert_eq!(jet_on_true_2(this_ptr, null_mut(), 0), 1);
            assert_eq!(jet_on_true_2(this_ptr, null_mut(), 1), 1);
            assert_eq!(jet_on_true_2(null_mut(), null_mut(), 1), 0);

            assert_eq!(jet_on_propagate_1(this_ptr, 0), 0);
            assert_eq!(jet_on_propagate_1(this_ptr, 1), 1);
            assert_eq!(jet_on_propagate_1(this_ptr, 2), 1);
            assert_eq!(jet_on_propagate_1(null_mut(), 1), 0);

            assert_eq!(jet_on_propagate_2(this_ptr, null_mut(), 0), 0);
            assert_eq!(jet_on_propagate_2(this_ptr, null_mut(), 1), 1);
            assert_eq!(jet_on_propagate_2(null_mut(), null_mut(), 1), 0);

            assert_eq!(storage, before);
        }
    }

    #[test]
    fn snapshot_set_description_full_roundtrip_and_unaligned_io() {
        unsafe {
            let set_id = guid("a1b2c3d4-1122-3344-5566-778899aabbcc");
            let snap_id = guid("11111111-2222-3333-4444-555555555555");
            let prov_id = guid("22222222-3333-4444-5555-666666666666");
            let mapped_id = guid("33333333-4444-5555-6666-777777777777");
            let lun_id = guid("44444444-5555-6666-7777-888888888888");
            let disk_sig = guid("55555555-6666-7777-8888-999999999999");

            // Invalid arguments rejected cleanly.
            assert_eq!(create_vss_snapshot_set_description(&set_id, 0, null_mut()), E_INVALIDARG);
            let mut raw_set: *mut c_void = 0x1234 as *mut c_void;
            assert_eq!(create_vss_snapshot_set_description(null(), 0, &mut raw_set), E_INVALIDARG);
            assert!(raw_set.is_null());

            // Create via unaligned out pointer.
            let mut unaligned_out = [0xAAu8; 10];
            let out_ptr = unaligned_out.as_mut_ptr().add(1) as *mut *mut c_void;
            assert_eq!(create_vss_snapshot_set_description(&set_id, 0x10, out_ptr), S_OK);
            assert_eq!(unaligned_out[0], 0xAA);
            assert_eq!(unaligned_out[9], 0xAA);
            let sset = std::ptr::read_unaligned(out_ptr) as *mut ComObj<SnapshotSetObj>;
            assert!(!sset.is_null());

            // QI returns E_NOTIMPL as in retail vssapi.dll.
            let mut qi_out: *mut c_void = 0x99 as *mut c_void;
            assert_eq!(com_qi_notimpl(sset as *mut c_void, &IID_IUnknown, &mut qi_out), E_NOTIMPL);
            assert!(qi_out.is_null());

            let desc_w = to_wide_z("Nightly <Snapshot> & \"Set\"");
            let meta_w = to_wide_z("meta-payload");
            assert_eq!(sset_set_description(sset, desc_w.as_ptr()), S_OK);
            assert_eq!(sset_set_metadata(sset, meta_w.as_ptr()), S_OK);
            assert_eq!(sset_set_original_snapshot_count(sset, 3), S_OK);
            assert_eq!(sset_add_snapshot_description(sset, &snap_id, &prov_id), S_OK);
            assert_eq!(
                sset_add_snapshot_description(sset, &snap_id, &prov_id),
                VSS_E_OBJECT_ALREADY_EXISTS
            );

            let mut snap_raw: *mut c_void = null_mut();
            assert_eq!(sset_find_snapshot_description(sset, &snap_id, &mut snap_raw), S_OK);
            let snap = snap_raw as *mut ComObj<SnapshotDescObj>;
            assert_eq!(sdesc_set_timestamp(snap, 133_456_789_012), S_OK);
            assert_eq!(sdesc_set_attributes(snap, 0x0040_0001), S_OK);
            let orig_m = to_wide_z("HOST-A");
            let orig_v = to_wide_z("\\\\?\\Volume{01}\\");
            assert_eq!(sdesc_set_origin(snap, orig_m.as_ptr(), orig_v.as_ptr()), S_OK);
            assert_eq!(sdesc_set_is_dynamic_volume(snap, 1), S_OK);
            let svc_m = to_wide_z("SVC-B");
            let dev_n = to_wide_z("\\Device\\HarddiskVolumeShadowCopy1");
            let exp_n = to_wide_z("X:");
            let exp_p = to_wide_z("\\data");
            assert_eq!(sdesc_set_service_machine(snap, svc_m.as_ptr()), S_OK);
            assert_eq!(sdesc_set_device_name(snap, dev_n.as_ptr()), S_OK);
            assert_eq!(sdesc_set_exposure(snap, exp_n.as_ptr(), exp_p.as_ptr()), S_OK);
            assert_eq!(sdesc_set_mapped_snapshot_id(snap, &mapped_id), S_OK);
            let map_v = to_wide_z("C:\\");
            let map_p = to_wide_z("\\sub");
            assert_eq!(sdesc_set_mapped_origin(snap, map_v.as_ptr()), S_OK);
            assert_eq!(sdesc_set_mapped_origin_path(snap, map_p.as_ptr()), S_OK);

            // Add LUN mapping + extent + source LUN basic type, signature, interconnect, descriptor.
            assert_eq!(sdesc_add_lun_mapping(snap), S_OK);
            let mut lm_raw: *mut c_void = null_mut();
            assert_eq!(sdesc_get_lun_mapping(snap, 0, &mut lm_raw), S_OK);
            let lm = lm_raw as *mut ComObj<LunMappingObj>;
            assert_eq!(lm_add_disk_extent(lm, 4096, 1_048_576), S_OK);
            let src_dev = to_wide_z("\\\\.\\PhysicalDrive0");
            assert_eq!(lm_set_source_device(lm, src_dev.as_ptr()), S_OK);
            assert_eq!(lm_set_lun_id(lm, &lun_id), S_OK);

            let mut src_lun_raw: *mut c_void = null_mut();
            assert_eq!(lm_get_source_lun(lm, &mut src_lun_raw), S_OK);
            let src_lun = src_lun_raw as *mut ComObj<LunInfoObj>;
            assert_eq!(
                li_set_lun_basic_type(
                    src_lun,
                    0,
                    1,
                    TRUE,
                    b"ACME\0".as_ptr(),
                    b"DISK1\0".as_ptr(),
                    b"1.0\0".as_ptr(),
                    b"SN42\0".as_ptr(),
                    10,
                ),
                S_OK
            );
            assert_eq!(li_set_disk_signature(src_lun, &disk_sig), S_OK);
            let port_b = [0x11u8, 0x22, 0x33];
            let addr_b = [0xAAu8, 0xBB, 0xCC, 0xDD];
            assert_eq!(
                li_add_interconnect_address(
                    src_lun,
                    2,
                    port_b.len() as u32,
                    port_b.as_ptr(),
                    addr_b.len() as u32,
                    addr_b.as_ptr()
                ),
                S_OK
            );
            let mut sdid = [0u8; 16];
            sdid[0..4].copy_from_slice(&1u32.to_le_bytes()); // Version
            sdid[4..8].copy_from_slice(&16u32.to_le_bytes()); // Size
            sdid[8..12].copy_from_slice(&1u32.to_le_bytes()); // NumberOfIdentifiers
            sdid[12..16].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
            assert_eq!(li_set_storage_device_id_descriptor(src_lun, sdid.as_ptr()), S_OK);

            // Serialize to XML and reload via LoadVssSnapshotSetDescription.
            let mut xml_bstr: LPWSTR = null_mut();
            assert_eq!(sset_save_as_xml(sset, &mut xml_bstr), S_OK);
            assert!(!xml_bstr.is_null());

            // Wrong provider filter fails with VSS_E_OBJECT_NOT_FOUND.
            let other_prov = guid("99999999-9999-9999-9999-999999999999");
            let mut loaded_raw: *mut c_void = null_mut();
            assert_eq!(
                load_vss_snapshot_set_description(xml_bstr, &mut loaded_raw, &other_prov),
                VSS_E_OBJECT_NOT_FOUND
            );
            assert!(loaded_raw.is_null());

            // Matching provider filter succeeds.
            assert_eq!(
                load_vss_snapshot_set_description(xml_bstr, &mut loaded_raw, &prov_id),
                S_OK
            );
            let loaded = loaded_raw as *mut ComObj<SnapshotSetObj>;

            let mut out_set_id = Guid::ZERO;
            let mut out_ctx = 0i32;
            let mut out_cnt = 0u32;
            let mut out_orig = 0i32;
            let mut out_desc_s: LPWSTR = null_mut();
            assert_eq!(sset_get_snapshot_set_id(loaded, &mut out_set_id), S_OK);
            assert_eq!(out_set_id, set_id);
            assert_eq!(sset_get_context(loaded, &mut out_ctx), S_OK);
            assert_eq!(out_ctx, 0x10);
            assert_eq!(sset_get_snapshot_count(loaded, &mut out_cnt), S_OK);
            assert_eq!(out_cnt, 1);
            assert_eq!(sset_get_original_snapshot_count(loaded, &mut out_orig), S_OK);
            assert_eq!(out_orig, 3);
            assert_eq!(sset_get_description(loaded, &mut out_desc_s), S_OK);
            assert_eq!(from_wide(out_desc_s), "Nightly <Snapshot> & \"Set\"");
            SysFreeString(out_desc_s);

            let mut lsnap_raw: *mut c_void = null_mut();
            assert_eq!(sset_get_snapshot_description(loaded, 0, &mut lsnap_raw), S_OK);
            let lsnap = lsnap_raw as *mut ComObj<SnapshotDescObj>;
            let mut dyn_b = [0x77u8; 3];
            assert_eq!(sdesc_is_dynamic_volume(lsnap, dyn_b.as_mut_ptr().add(1)), S_OK);
            assert_eq!(dyn_b, [0x77, 1, 0x77]);

            let mut llm_raw: *mut c_void = null_mut();
            assert_eq!(sdesc_get_lun_mapping(lsnap, 0, &mut llm_raw), S_OK);
            let llm = llm_raw as *mut ComObj<LunMappingObj>;
            let mut off = 0u64;
            let mut len = 0u64;
            assert_eq!(lm_get_disk_extent(llm, 0, &mut off, &mut len), S_OK);
            assert_eq!((off, len), (4096, 1_048_576));

            let mut lli_raw: *mut c_void = null_mut();
            assert_eq!(lm_get_source_lun(llm, &mut lli_raw), S_OK);
            let lli = lli_raw as *mut ComObj<LunInfoObj>;
            let (mut dt, mut dtm, mut cq, mut bus) = (9u8, 9u8, FALSE, 0u32);
            let (mut v, mut pr, mut rv, mut sn): (LPSTR, LPSTR, LPSTR, LPSTR) =
                (null_mut(), null_mut(), null_mut(), null_mut());
            assert_eq!(
                li_get_lun_basic_type(
                    lli, &mut dt, &mut dtm, &mut cq, &mut v, &mut pr, &mut rv, &mut sn, &mut bus
                ),
                S_OK
            );
            assert_eq!((dt, dtm, cq, bus), (0, 1, TRUE, 10));
            assert_eq!(from_ansi(v), "ACME");
            assert_eq!(from_ansi(pr), "DISK1");
            assert_eq!(from_ansi(rv), "1.0");
            assert_eq!(from_ansi(sn), "SN42");
            for ptr in [v, pr, rv, sn] {
                CoTaskMemFree(ptr as *mut c_void);
            }

            let mut out_sdid: *mut u8 = null_mut();
            assert_eq!(li_get_storage_device_id_descriptor(lli, &mut out_sdid), S_OK);
            assert_eq!(std::slice::from_raw_parts(out_sdid, 16), &sdid);
            CoTaskMemFree(out_sdid as *mut c_void);

            // Delete snapshot description and confirm count drops to 0.
            assert_eq!(sset_delete_snapshot_description(loaded, &snap_id), S_OK);
            assert_eq!(sset_get_snapshot_count(loaded, &mut out_cnt), S_OK);
            assert_eq!(out_cnt, 0);

            SysFreeString(xml_bstr);
            com_release(lli);
            com_release(llm);
            com_release(lsnap);
            com_release(loaded);
            com_release(src_lun);
            com_release(lm);
            com_release(snap);
            com_release(sset);
        }
    }

    #[test]
    fn express_writer_and_examine_writer_metadata_roundtrip() {
        unsafe {
            let mut ew_raw: *mut c_void = null_mut();
            assert_eq!(create_vss_express_writer_internal(&mut ew_raw), S_OK);
            let ew = ew_raw as *mut ComObj<ExpressWriterObj>;

            // QI succeeds for IVssExpressWriter and fails for unrelated IID.
            let mut qi_ew: *mut c_void = null_mut();
            assert_eq!(ew_query_interface(ew, &IID_IVssExpressWriter, &mut qi_ew), S_OK);
            assert_eq!(qi_ew, ew as *mut c_void);
            com_release(ew);

            // Register / Unregister must never mutate host.
            let wid = guid("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee");
            assert_eq!(ew_register(ew), E_ACCESSDENIED);
            assert_eq!(ew_unregister(ew, &wid), E_ACCESSDENIED);

            // Build writer metadata via IVssCreateExpressWriterMetadata.
            let wname = to_wide_z("GuestExpressWriter");
            let mut meta_raw: *mut c_void = null_mut();
            assert_eq!(
                ew_create_metadata(ew, &wid, wname.as_ptr(), 3, 2, 7, 0, &mut meta_raw),
                S_OK
            );
            let meta = meta_raw as *mut ComObj<CreateExpressMetaObj>;

            let exc_p = to_wide_z("C:\\Temp");
            let exc_f = to_wide_z("*.tmp");
            assert_eq!(cewm_add_exclude_files(meta, exc_p.as_ptr(), exc_f.as_ptr(), 1), S_OK);

            let lp = to_wide_z("App\\Data");
            let cn = to_wide_z("MainFiles");
            let cap = to_wide_z("Main Data Files");
            let icon = [1u8, 2, 3, 4, 5];
            // Notify on backup complete is disallowed on express writers.
            assert_eq!(
                cewm_add_component(
                    meta,
                    VSS_CT_FILEGROUP,
                    lp.as_ptr(),
                    cn.as_ptr(),
                    cap.as_ptr(),
                    icon.as_ptr(),
                    icon.len() as u32,
                    0,
                    1,
                    1,
                    1,
                    0
                ),
                VSS_E_NOT_SUPPORTED
            );
            assert_eq!(
                cewm_add_component(
                    meta,
                    VSS_CT_FILEGROUP,
                    lp.as_ptr(),
                    cn.as_ptr(),
                    cap.as_ptr(),
                    icon.as_ptr(),
                    icon.len() as u32,
                    0,
                    0,
                    1,
                    1,
                    0x10
                ),
                S_OK
            );
            let fg_p = to_wide_z("C:\\App\\Data");
            let fg_f = to_wide_z("*.dat");
            assert_eq!(
                cewm_add_files_to_file_group(
                    meta,
                    lp.as_ptr(),
                    cn.as_ptr(),
                    fg_p.as_ptr(),
                    fg_f.as_ptr(),
                    1,
                    null(),
                    0x0F0F
                ),
                S_OK
            );
            let dep_wid = guid("12345678-1234-5678-9abc-def012345678");
            let dep_cn = to_wide_z("CoreDb");
            assert_eq!(
                cewm_add_component_dependency(
                    meta,
                    lp.as_ptr(),
                    cn.as_ptr(),
                    &dep_wid,
                    null(),
                    dep_cn.as_ptr()
                ),
                S_OK
            );
            assert_eq!(cewm_set_restore_method(meta, 2, null(), null(), 3, 0), VSS_E_NOT_SUPPORTED);
            assert_eq!(cewm_set_restore_method(meta, 2, null(), null(), VSS_WRE_NEVER, 1), S_OK);
            assert_eq!(cewm_set_backup_schema(meta, 0x15), S_OK);

            let mut xml_bstr: LPWSTR = null_mut();
            assert_eq!(cewm_save_as_xml(meta, &mut xml_bstr), S_OK);
            assert!(!xml_bstr.is_null());

            // Load into IVssExpressWriter::LoadMetadata and CreateVssExamineWriterMetadataInternal.
            assert_eq!(ew_load_metadata(ew, xml_bstr, 0), S_OK);

            let bad_xml = to_wide_z("<NOT_WRITER/>");
            let mut ex_raw: *mut c_void = null_mut();
            assert_eq!(
                create_vss_examine_writer_metadata_internal(bad_xml.as_ptr(), &mut ex_raw),
                VSS_E_INVALID_XML_DOCUMENT
            );
            assert!(ex_raw.is_null());

            assert_eq!(create_vss_examine_writer_metadata_internal(xml_bstr, &mut ex_raw), S_OK);
            let ex = ex_raw as *mut ComObj<ExamineWriterMetaObj>;

            // QI for Ex and Ex2 succeeds.
            let mut qi_ex2: *mut c_void = null_mut();
            assert_eq!(
                ewm_query_interface(ex, &IID_IVssExamineWriterMetadataEx2, &mut qi_ex2),
                S_OK
            );
            assert_eq!(qi_ex2, ex as *mut c_void);
            com_release(ex);

            let (mut out_iid, mut out_wid) = (Guid::ZERO, Guid::ZERO);
            let mut out_wname: LPWSTR = null_mut();
            let (mut usage, mut source) = (0u32, 0u32);
            assert_eq!(
                ewm_get_identity(
                    ex,
                    &mut out_iid,
                    &mut out_wid,
                    &mut out_wname,
                    &mut usage,
                    &mut source
                ),
                S_OK
            );
            assert_eq!(out_wid, wid);
            assert_eq!(from_wide(out_wname), "GuestExpressWriter");
            assert_eq!((usage, source), (3, 3));
            SysFreeString(out_wname);

            let (mut maj, mut min) = (0u32, 0u32);
            assert_eq!(ewm_get_version(ex, &mut maj, &mut min), S_OK);
            assert_eq!((maj, min), (2, 7));

            let (mut inc_c, mut exc_c, mut cmp_c) = (0u32, 0u32, 0u32);
            assert_eq!(ewm_get_file_counts(ex, &mut inc_c, &mut exc_c, &mut cmp_c), S_OK);
            assert_eq!((inc_c, exc_c, cmp_c), (0, 1, 1));

            let mut schema = 0u32;
            assert_eq!(ewm_get_backup_schema(ex, &mut schema), S_OK);
            assert_eq!(schema, 0x15);

            // Verify 1-byte bool write for pbRebootRequired without clobbering neighbors.
            let (mut rm_m, mut rm_wr, mut rm_maps) = (0u32, 0u32, 0u32);
            let (mut rm_svc, mut rm_up): (LPWSTR, LPWSTR) = (null_mut(), null_mut());
            let mut reboot_guard = [0x5Au8; 3];
            assert_eq!(
                ewm_get_restore_method(
                    ex,
                    &mut rm_m,
                    &mut rm_svc,
                    &mut rm_up,
                    &mut rm_wr,
                    reboot_guard.as_mut_ptr().add(1),
                    &mut rm_maps
                ),
                S_OK
            );
            assert_eq!((rm_m, rm_wr, rm_maps), (2, 1, 0));
            assert_eq!(reboot_guard, [0x5A, 1, 0x5A]);

            // Inspect IVssWMComponent + VSS_COMPONENTINFO (72 bytes) + File + Dependency.
            let mut comp_raw: *mut c_void = null_mut();
            assert_eq!(ewm_get_component(ex, 0, &mut comp_raw), S_OK);
            let comp = comp_raw as *mut ComObj<WmComponentObj>;
            let mut info_ptr: *mut VssComponentInfo = null_mut();
            assert_eq!(wmc_get_component_info(comp, &mut info_ptr), S_OK);
            let info = std::ptr::read_unaligned(info_ptr);
            assert_eq!(info.comp_type, VSS_CT_FILEGROUP);
            assert_eq!(from_wide(info.bstr_logical_path), "App\\Data");
            assert_eq!(from_wide(info.bstr_component_name), "MainFiles");
            assert_eq!(from_wide(info.bstr_caption), "Main Data Files");
            assert_eq!(info.cb_icon, 5);
            assert_eq!(std::slice::from_raw_parts(info.pb_icon, 5), &icon);
            assert_eq!(
                (
                    info.b_restore_metadata,
                    info.b_notify_on_backup_complete,
                    info.b_selectable,
                    info.b_selectable_for_restore,
                    info.dw_component_flags,
                    info.c_file_count,
                    info.c_databases,
                    info.c_log_files,
                    info.c_dependencies
                ),
                (0, 0, 1, 1, 0x10, 1, 0, 0, 1)
            );
            assert_eq!(wmc_free_component_info(comp, info_ptr), S_OK);

            let mut fd_raw: *mut c_void = null_mut();
            assert_eq!(wmc_get_file(comp, 0, &mut fd_raw), S_OK);
            let fd = fd_raw as *mut ComObj<WmFiledescObj>;
            let mut fd_path: LPWSTR = null_mut();
            let mut fd_mask = 0u32;
            let mut rec_guard = [0x33u8; 3];
            assert_eq!(wmf_get_path(fd, &mut fd_path), S_OK);
            assert_eq!(from_wide(fd_path), "C:\\App\\Data");
            SysFreeString(fd_path);
            assert_eq!(wmf_get_recursive(fd, rec_guard.as_mut_ptr().add(1)), S_OK);
            assert_eq!(rec_guard, [0x33, 1, 0x33]);
            assert_eq!(wmf_get_backup_type_mask(fd, &mut fd_mask), S_OK);
            assert_eq!(fd_mask, 0x0F0F);

            let mut dep_raw: *mut c_void = null_mut();
            assert_eq!(wmc_get_dependency(comp, 0, &mut dep_raw), S_OK);
            let dep = dep_raw as *mut ComObj<WmDependencyObj>;
            let mut out_dep_wid = Guid::ZERO;
            let mut out_dep_cn: LPWSTR = null_mut();
            assert_eq!(wmd_get_writer_id(dep, &mut out_dep_wid), S_OK);
            assert_eq!(out_dep_wid, dep_wid);
            assert_eq!(wmd_get_component_name(dep, &mut out_dep_cn), S_OK);
            assert_eq!(from_wide(out_dep_cn), "CoreDb");
            SysFreeString(out_dep_cn);

            SysFreeString(xml_bstr);
            com_release(dep);
            com_release(fd);
            com_release(comp);
            com_release(ex);
            com_release(meta);
            com_release(ew);
        }
    }
}
