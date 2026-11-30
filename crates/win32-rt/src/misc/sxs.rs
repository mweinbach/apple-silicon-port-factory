// Ported from Wine 11.23 dlls/sxs/ (LGPL-2.1-or-later)
//! `sxs.dll`: Side-by-Side (WinSxS) Assembly Cache, Assembly Name, and CLR GUID lookup.
//!
//! Implements `CreateAssemblyCache` (`IAssemblyCache`), `CreateAssemblyNameObject`
//! (`IAssemblyName`), `SxspGenerateManifestPathOnAssemblyIdentity`, and `SxsLookupClrGuid`.

use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_from_iface, com_release, guid, qi_helper, read_guid, register_vtable_once,
    write_null_out, ComObj, Guid,
};
use crate::strings::{read_wide_z_opt, write_wide_z};
use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants, IIDs & ABI structures (winsxs.idl)
// ---------------------------------------------------------------------------

pub const IID_IAssemblyCache: Guid = guid("e707dcde-d1cd-11d2-bab9-00c04f8eceae");
pub const IID_IAssemblyCacheItem: Guid = guid("9e3aaeb4-d1cd-11d2-bab9-00c04f8eceae");
pub const IID_IAssemblyName: Guid = guid("cd193bc0-b4bc-11d2-9833-00c04fc31d2e");

pub const CANOF_PARSE_DISPLAY_NAME: u32 = 0x1;
pub const CANOF_SET_DEFAULT_VALUES: u32 = 0x2;

pub const ASSEMBLYINFO_FLAG_INSTALLED: u32 = 0x1;

const ERROR_SXS_MANIFEST_FORMAT_ERROR: u32 = 14004;
const ERROR_SXS_MISSING_ASSEMBLY_IDENTITY_ATTRIBUTE: u32 = 14079;
const ERROR_SXS_INVALID_ASSEMBLY_IDENTITY_ATTRIBUTE_NAME: u32 = 14080;
const ERROR_SXS_INVALID_IDENTITY_ATTRIBUTE_VALUE: u32 = 14081;

const SXS_LOOKUP_CLR_GUID_USE_ACTCTX: u32 = 0x0000_0001;
const SXS_LOOKUP_CLR_GUID_FIND_SURROGATE: u32 = 0x0001_0000;
const SXS_LOOKUP_CLR_GUID_FIND_CLR_CLASS: u32 = 0x0002_0000;
const SXS_GUID_INFORMATION_CLR_FLAG_IS_SURROGATE: u32 = 0x1;
const SXS_GUID_INFORMATION_CLR_FLAG_IS_CLASS: u32 = 0x2;

#[inline]
const fn hresult_from_win32(err: u32) -> HRESULT {
    if err == 0 {
        0
    } else {
        (0x8007_0000u32 | (err & 0xFFFF)) as i32
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ASSEMBLY_INFO {
    pub cbAssemblyInfo: u32,
    pub dwAssemblyFlags: u32,
    pub uliAssemblySizeInKB: u64,
    pub pszCurrentAssemblyPathBuf: LPWSTR,
    pub cchBuf: u32,
    pub _pad: u32,
}
const _: () = assert!(std::mem::size_of::<ASSEMBLY_INFO>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SXS_GUID_INFORMATION_CLR {
    pub cbSize: u32,
    pub dwFlags: u32,
    pub pcwszRuntimeVersion: LPCWSTR,
    pub pcwszTypeName: LPCWSTR,
    pub pcwszAssemblyIdentity: LPCWSTR,
}
const _: () = assert!(std::mem::size_of::<SXS_GUID_INFORMATION_CLR>() == 32);

// ---------------------------------------------------------------------------
// XML escaping / unescaping & WinSxS identity helpers (from Wine dlls/sxs/)
// ---------------------------------------------------------------------------

fn escape_sxs(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '.' | '_') {
            out.push(ch);
        } else {
            match ch {
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '&' => out.push_str("&amp;"),
                '"' => out.push_str("&quot;"),
                '\'' => out.push_str("&apos;"),
                c => {
                    use std::fmt::Write as _;
                    let _ = write!(&mut out, "&#x{:x};", c as u32);
                }
            }
        }
    }
    out
}

fn unescape_sxs(s: &str) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'&' {
            let ch = s.get(i..)?.chars().next()?;
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let rest = s.get(i..)?;
        if rest.starts_with("&lt;") {
            out.push('<');
            i += 4;
        } else if rest.starts_with("&gt;") {
            out.push('>');
            i += 4;
        } else if rest.starts_with("&amp;") {
            out.push('&');
            i += 5;
        } else if rest.starts_with("&quot;") {
            out.push('"');
            i += 6;
        } else if rest.starts_with("&apos;") {
            out.push('\'');
            i += 6;
        } else if let Some(after_hash) = rest.strip_prefix("&#") {
            let semi = after_hash.find(';')?;
            let num_str = &after_hash[..semi];
            let code = if let Some(hex) = num_str
                .strip_prefix('x')
                .or_else(|| num_str.strip_prefix('X'))
            {
                u32::from_str_radix(hex, 16).ok()?
            } else {
                num_str.parse::<u32>().ok()?
            };
            out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
            i += 2 + semi + 1;
        } else {
            let semi = rest.find(';')?;
            if semi > 2 {
                return None;
            }
            i += semi + 1;
        }
    }
    Some(out)
}

fn append_sxs_component(out: &mut String, s: &str, max_len: usize) {
    if s.is_empty() {
        return;
    }
    let filtered: String = s
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if filtered.len() > max_len && max_len >= 4 {
        let pos = max_len / 2;
        if let (Some(head), Some(tail)) = (
            filtered.get(..pos - 1),
            filtered.get(filtered.len() - (pos - 1)..),
        ) {
            out.push_str(head);
            out.push_str("..");
            out.push_str(tail);
        }
    } else {
        out.push_str(&filtered);
    }
    out.push('_');
}

fn build_sxs_assembly_dir_name(
    arch: Option<&str>,
    name: &str,
    token: Option<&str>,
    version: &str,
    language: Option<&str>,
) -> String {
    let arch = arch.unwrap_or("none");
    let token = token.unwrap_or("none");
    let lang = match language {
        None => "none",
        Some(l) if l.eq_ignore_ascii_case("neutral") || l == "*" => "none",
        Some(l) => l,
    };
    let mut out = String::new();
    append_sxs_component(&mut out, arch, 16);
    append_sxs_component(&mut out, name, 40);
    out.push_str(&token.to_ascii_lowercase());
    out.push('_');
    out.push_str(version);
    out.push('_');
    append_sxs_component(&mut out, lang, 8);
    out.push_str("deadbeef");
    out
}

fn winsxs_root() -> String {
    "C:\\Windows\\winsxs\\".to_string()
}

// ---------------------------------------------------------------------------
// IAssemblyName (WinSxS)
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct SxsAssemblyNameData {
    name: String,
    arch: Option<String>,
    token: Option<String>,
    asm_type: Option<String>,
    version: Option<String>,
    language: Option<String>,
}

impl SxsAssemblyNameData {
    fn parse(display: &str) -> Result<Self, HRESULT> {
        let mut data = Self::default();
        let bytes = display.as_bytes();
        let first_comma = bytes.iter().position(|&b| b == b',').unwrap_or(bytes.len());
        let name_raw = display.get(..first_comma).ok_or(E_INVALIDARG)?;
        data.name = unescape_sxs(name_raw).ok_or(E_INVALIDARG)?;
        if first_comma == bytes.len() {
            return Ok(data);
        }
        let mut pos = first_comma + 1;
        while pos < bytes.len() {
            let eq_rel = bytes[pos..].iter().position(|&b| b == b'=').ok_or(E_INVALIDARG)?;
            let key = display.get(pos..pos + eq_rel).ok_or(E_INVALIDARG)?.trim();
            pos += eq_rel + 1;
            if bytes.get(pos) != Some(&b'"') {
                return Err(E_INVALIDARG);
            }
            pos += 1;
            let q_rel = bytes[pos..].iter().position(|&b| b == b'"').ok_or(E_INVALIDARG)?;
            let val_raw = display.get(pos..pos + q_rel).ok_or(E_INVALIDARG)?;
            let val = unescape_sxs(val_raw).ok_or(E_INVALIDARG)?;
            pos += q_rel + 1;

            match key {
                "processorArchitecture" => data.arch = Some(val),
                "publicKeyToken" => data.token = Some(val),
                "type" => data.asm_type = Some(val),
                "version" => data.version = Some(val),
                "language" => data.language = Some(val),
                _ => return Err(hresult_from_win32(ERROR_SXS_INVALID_ASSEMBLY_IDENTITY_ATTRIBUTE_NAME)),
            }

            while pos < bytes.len() && bytes[pos] != b',' {
                pos += 1;
            }
            if pos < bytes.len() && bytes[pos] == b',' {
                pos += 1;
            }
        }
        Ok(data)
    }

    fn format_display(&self) -> String {
        let mut out = escape_sxs(&self.name);
        if let Some(ref lang) = self.language {
            out.push_str(",language=\"");
            out.push_str(&escape_sxs(lang));
            out.push('"');
        }
        if let Some(ref arch) = self.arch {
            out.push_str(",processorArchitecture=\"");
            out.push_str(&escape_sxs(arch));
            out.push('"');
        }
        if let Some(ref tok) = self.token {
            out.push_str(",publicKeyToken=\"");
            out.push_str(&escape_sxs(tok));
            out.push('"');
        }
        if let Some(ref ty) = self.asm_type {
            out.push_str(",type=\"");
            out.push_str(&escape_sxs(ty));
            out.push('"');
        }
        if let Some(ref ver) = self.version {
            out.push_str(",version=\"");
            out.push_str(&escape_sxs(ver));
            out.push('"');
        }
        out
    }

    fn parse_version_parts(&self) -> Option<(u32, u32)> {
        let v = self.version.as_deref()?;
        let mut parts = [0u16; 4];
        for (i, tok) in v.split('.').take(4).enumerate() {
            parts[i] = tok.parse::<u16>().unwrap_or(0);
        }
        let hi = ((parts[0] as u32) << 16) | (parts[1] as u32);
        let lo = ((parts[2] as u32) << 16) | (parts[3] as u32);
        Some((hi, lo))
    }
}

struct SxsAssemblyName {
    inner: Mutex<SxsAssemblyNameData>,
}

unsafe extern "win64" fn sxs_name_qi(
    this: *mut ComObj<SxsAssemblyName>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IAssemblyName])
}

unsafe extern "win64" fn sxs_name_set_property(
    _this: *mut ComObj<SxsAssemblyName>,
    _id: u32,
    _prop: *mut c_void,
    _size: u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sxs_name_get_property(
    _this: *mut ComObj<SxsAssemblyName>,
    _id: u32,
    _buf: *mut c_void,
    _buflen: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sxs_name_finalize(_this: *mut ComObj<SxsAssemblyName>) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sxs_name_get_display_name(
    this: *mut ComObj<SxsAssemblyName>,
    buffer: LPWSTR,
    buflen: *mut u32,
    flags: u32,
) -> HRESULT {
    if this.is_null() || buflen.is_null() || flags != 0 {
        return E_INVALIDARG;
    }
    let disp = ComObj::inner(this)
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .format_display();
    let needed = (disp.encode_utf16().count() + 1) as u32;
    let cap = std::ptr::read_unaligned(buflen);
    if needed > cap || buffer.is_null() {
        std::ptr::write_unaligned(buflen, needed);
        return hresult_from_win32(ERROR_INSUFFICIENT_BUFFER);
    }
    write_wide_z(buffer, cap as usize, &disp);
    S_OK
}

unsafe extern "win64" fn sxs_name_reserved(
    _this: *mut ComObj<SxsAssemblyName>,
    _riid: *const Guid,
    _u1: *mut c_void,
    _u2: *mut c_void,
    _sz: LPCWSTR,
    _ll: i64,
    _pv: *mut c_void,
    _cb: u32,
    _pp: *mut *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sxs_name_get_name(
    this: *mut ComObj<SxsAssemblyName>,
    buflen: *mut u32,
    buffer: LPWSTR,
) -> HRESULT {
    if this.is_null() || buflen.is_null() || buffer.is_null() {
        return E_INVALIDARG;
    }
    let name = ComObj::inner(this)
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .name
        .clone();
    let needed = (name.encode_utf16().count() + 1) as u32;
    let cap = std::ptr::read_unaligned(buflen);
    if needed > cap {
        std::ptr::write_unaligned(buflen, needed);
        return hresult_from_win32(ERROR_INSUFFICIENT_BUFFER);
    }
    write_wide_z(buffer, cap as usize, &name);
    std::ptr::write_unaligned(buflen, needed);
    S_OK
}

unsafe extern "win64" fn sxs_name_get_version(
    this: *mut ComObj<SxsAssemblyName>,
    hi: *mut u32,
    lo: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let parts = ComObj::inner(this)
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .parse_version_parts();
    let Some((h, l)) = parts else {
        return hresult_from_win32(ERROR_NOT_FOUND);
    };
    if !hi.is_null() {
        std::ptr::write_unaligned(hi, h);
    }
    if !lo.is_null() {
        std::ptr::write_unaligned(lo, l);
    }
    S_OK
}

unsafe extern "win64" fn sxs_name_is_equal(
    this: *mut ComObj<SxsAssemblyName>,
    other: *mut c_void,
    _flags: u32,
) -> HRESULT {
    if this.is_null() || other.is_null() {
        return E_INVALIDARG;
    }
    let Some(other_obj) = com_from_iface::<SxsAssemblyName>(other, sxs_name_vtbl()) else {
        return S_FALSE;
    };
    let a = ComObj::inner(this)
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .format_display();
    let b = other_obj
        .inner
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .format_display();
    if a.eq_ignore_ascii_case(&b) {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn sxs_name_clone(
    this: *mut ComObj<SxsAssemblyName>,
    out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let cloned = ComObj::inner(this)
        .inner
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let obj = ComObj::new(sxs_name_vtbl(), SxsAssemblyName { inner: Mutex::new(cloned) });
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

fn sxs_name_vtbl() -> *const usize {
    static V: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            sxs_name_qi as *const () as usize,
            com_add_ref::<SxsAssemblyName> as *const () as usize,
            com_release::<SxsAssemblyName> as *const () as usize,
            sxs_name_set_property as *const () as usize,
            sxs_name_get_property as *const () as usize,
            sxs_name_finalize as *const () as usize,
            sxs_name_get_display_name as *const () as usize,
            sxs_name_reserved as *const () as usize,
            sxs_name_get_name as *const () as usize,
            sxs_name_get_version as *const () as usize,
            sxs_name_is_equal as *const () as usize,
            sxs_name_clone as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IAssemblyCache (WinSxS)
// ---------------------------------------------------------------------------

struct SxsAssemblyCache;

fn sxs_cache_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

unsafe extern "win64" fn sxs_cache_qi(
    this: *mut ComObj<SxsAssemblyCache>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IAssemblyCache])
}

unsafe extern "win64" fn sxs_cache_uninstall(
    this: *mut ComObj<SxsAssemblyCache>,
    _flags: u32,
    assembly_name: LPCWSTR,
    install_ref: *const c_void,
    disp: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !install_ref.is_null() {
        return E_NOTIMPL;
    }
    let Some(asm_str) = read_wide_z_opt(assembly_name, 4096) else {
        return E_INVALIDARG;
    };
    let parsed = match SxsAssemblyNameData::parse(&asm_str) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let (Some(arch), Some(tok), Some(ty), Some(ver)) =
        (parsed.arch.as_deref(), parsed.token.as_deref(), parsed.asm_type.as_deref(), parsed.version.as_deref())
    else {
        return E_INVALIDARG;
    };
    if ty != "win32" && ty != "win32-policy" {
        return E_INVALIDARG;
    }
    let _guard = sxs_cache_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dir_name = build_sxs_assembly_dir_name(
        Some(arch),
        &parsed.name,
        Some(tok),
        ver,
        parsed.language.as_deref(),
    );
    let manifest_win = format!("{}manifests\\{}.manifest", winsxs_root(), dir_name);
    let dir_win = format!("{}{}", winsxs_root(), dir_name);
    let mut removed = false;
    if let Some(host_man) = crate::path::to_host(&manifest_win) {
        if std::fs::remove_file(&host_man).is_ok() {
            removed = true;
        }
    }
    if let Some(host_dir) = crate::path::to_host(&dir_win) {
        if std::fs::remove_dir_all(&host_dir).is_ok() {
            removed = true;
        }
    }
    if !disp.is_null() {
        std::ptr::write_unaligned(disp, if removed { 1 } else { 3 });
    }
    if removed {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn sxs_cache_query_info(
    this: *mut ComObj<SxsAssemblyCache>,
    flags: u32,
    assembly_name: LPCWSTR,
    info: *mut ASSEMBLY_INFO,
) -> HRESULT {
    if this.is_null() || flags != 0 {
        return E_INVALIDARG;
    }
    if !info.is_null() {
        let cb = std::ptr::read_unaligned(info).cbAssemblyInfo;
        if cb != std::mem::size_of::<ASSEMBLY_INFO>() as u32 {
            return E_INVALIDARG;
        }
    }
    let Some(asm_str) = read_wide_z_opt(assembly_name, 4096) else {
        return E_INVALIDARG;
    };
    if asm_str.is_empty() {
        return E_INVALIDARG;
    }
    let parsed = match SxsAssemblyNameData::parse(&asm_str) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let (Some(arch), Some(tok), Some(ty), Some(ver)) =
        (parsed.arch.as_deref(), parsed.token.as_deref(), parsed.asm_type.as_deref(), parsed.version.as_deref())
    else {
        return hresult_from_win32(ERROR_SXS_MISSING_ASSEMBLY_IDENTITY_ATTRIBUTE);
    };
    if info.is_null() {
        return S_OK;
    }
    if ty != "win32" && ty != "win32-policy" {
        return hresult_from_win32(ERROR_SXS_INVALID_IDENTITY_ATTRIBUTE_VALUE);
    }

    let dir_name = build_sxs_assembly_dir_name(
        Some(arch),
        &parsed.name,
        Some(tok),
        ver,
        parsed.language.as_deref(),
    );
    let win_path = format!("{}{}\\", winsxs_root(), dir_name);
    let _guard = sxs_cache_lock().lock().unwrap_or_else(|e| e.into_inner());

    let mut cur = std::ptr::read_unaligned(info);
    if crate::path::to_host(&win_path).is_some_and(|p| p.exists()) {
        cur.dwAssemblyFlags = ASSEMBLYINFO_FLAG_INSTALLED;
    }
    let mut hr = S_OK;
    if !cur.pszCurrentAssemblyPathBuf.is_null() {
        let needed = (win_path.encode_utf16().count() + 1) as u32;
        if cur.cchBuf < needed {
            cur.cchBuf = needed;
            hr = hresult_from_win32(ERROR_INSUFFICIENT_BUFFER);
        } else {
            write_wide_z(cur.pszCurrentAssemblyPathBuf, cur.cchBuf as usize, &win_path);
        }
    }
    std::ptr::write_unaligned(info, cur);
    hr
}

unsafe extern "win64" fn sxs_cache_create_item(
    _this: *mut ComObj<SxsAssemblyCache>,
    _flags: u32,
    _reserved: *mut c_void,
    item: *mut *mut c_void,
    _name: LPCWSTR,
) -> HRESULT {
    write_null_out(item);
    E_NOTIMPL
}

unsafe extern "win64" fn sxs_cache_reserved(
    _this: *mut ComObj<SxsAssemblyCache>,
    reserved: *mut *mut c_void,
) -> HRESULT {
    write_null_out(reserved);
    E_NOTIMPL
}

fn parse_manifest_attr<'a>(tag: &'a str, attr: &str) -> Option<&'a str> {
    let bytes = tag.as_bytes();
    let ab = attr.as_bytes();
    let mut i = 0;
    while i + ab.len() + 2 < bytes.len() {
        if bytes[i..].starts_with(ab)
            && (i == 0 || bytes[i - 1].is_ascii_whitespace())
            && bytes.get(i + ab.len()) == Some(&b'=')
        {
            let qpos = i + ab.len() + 1;
            let q = *bytes.get(qpos)?;
            if q != b'"' && q != b'\'' {
                i += 1;
                continue;
            }
            let start = qpos + 1;
            let rel_end = bytes[start..].iter().position(|&b| b == q)?;
            return tag.get(start..start + rel_end);
        }
        i += 1;
    }
    None
}

unsafe extern "win64" fn sxs_cache_install(
    this: *mut ComObj<SxsAssemblyCache>,
    _flags: u32,
    manifest_path: LPCWSTR,
    _ref_data: *const c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(win_path) = read_wide_z_opt(manifest_path, 4096) else {
        return E_INVALIDARG;
    };
    let host_src =
        crate::path::to_host(&win_path).unwrap_or_else(|| std::path::PathBuf::from(&win_path));
    let Ok(xml) = std::fs::read_to_string(&host_src) else {
        return hresult_from_win32(ERROR_FILE_NOT_FOUND);
    };
    // Parse <assemblyIdentity .../> and <file name="..."/> elements.
    let mut id_tag: Option<&str> = None;
    let mut files: Vec<String> = Vec::new();
    let mut pos = 0usize;
    while let Some(open) = xml.get(pos..).and_then(|s| s.find('<')) {
        let start = pos + open;
        let Some(rel_close) = xml.get(start..).and_then(|s| s.find('>')) else {
            break;
        };
        let end = start + rel_close + 1;
        let tag = &xml[start..end];
        pos = end;
        if id_tag.is_none() && tag.starts_with("<assemblyIdentity ") {
            id_tag = Some(tag);
        } else if tag.starts_with("<file ") {
            if let Some(fname) = parse_manifest_attr(tag, "name") {
                files.push(fname.to_string());
            }
        }
    }
    let Some(tag) = id_tag else {
        return hresult_from_win32(ERROR_SXS_MANIFEST_FORMAT_ERROR);
    };
    let (Some(ty), Some(name), Some(ver), Some(arch), Some(tok)) = (
        parse_manifest_attr(tag, "type"),
        parse_manifest_attr(tag, "name"),
        parse_manifest_attr(tag, "version"),
        parse_manifest_attr(tag, "processorArchitecture"),
        parse_manifest_attr(tag, "publicKeyToken"),
    ) else {
        return hresult_from_win32(ERROR_SXS_MANIFEST_FORMAT_ERROR);
    };
    if (ty != "win32" && ty != "win32-policy") || (ty == "win32" && files.is_empty()) {
        return hresult_from_win32(ERROR_SXS_MANIFEST_FORMAT_ERROR);
    }
    let lang = parse_manifest_attr(tag, "language");
    let dir_name = build_sxs_assembly_dir_name(Some(arch), name, Some(tok), ver, lang);

    let _guard = sxs_cache_lock().lock().unwrap_or_else(|e| e.into_inner());
    let dst_man_win = format!("{}manifests\\{}.manifest", winsxs_root(), dir_name);
    if let Some(dst_man) = crate::path::to_host(&dst_man_win) {
        if let Some(parent) = dst_man.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if !dst_man.exists() {
            if std::fs::copy(&host_src, &dst_man).is_err() {
                return E_FAIL;
            }
        }
    }
    let src_dir = host_src.parent().unwrap_or_else(|| std::path::Path::new("."));
    let dst_dir_win = format!("{}{}", winsxs_root(), dir_name);
    if let Some(dst_dir) = crate::path::to_host(&dst_dir_win) {
        let _ = std::fs::create_dir_all(&dst_dir);
        for f in &files {
            let src_file = src_dir.join(f);
            let dst_file = dst_dir.join(f.to_ascii_lowercase());
            if src_file.exists() && std::fs::copy(&src_file, &dst_file).is_err() {
                return E_FAIL;
            }
        }
    }
    S_OK
}

fn sxs_cache_vtbl() -> *const usize {
    static V: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            sxs_cache_qi as *const () as usize,
            com_add_ref::<SxsAssemblyCache> as *const () as usize,
            com_release::<SxsAssemblyCache> as *const () as usize,
            sxs_cache_uninstall as *const () as usize,
            sxs_cache_query_info as *const () as usize,
            sxs_cache_create_item as *const () as usize,
            sxs_cache_reserved as *const () as usize,
            sxs_cache_install as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported WinSxS APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CreateAssemblyCache(
    obj: *mut *mut c_void,
    _reserved: u32,
) -> HRESULT {
    if obj.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(obj);
    let cache = ComObj::new(sxs_cache_vtbl(), SxsAssemblyCache);
    std::ptr::write_unaligned(obj, cache as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn CreateAssemblyNameObject(
    obj: *mut *mut c_void,
    assembly: LPCWSTR,
    flags: u32,
    _reserved: *mut c_void,
) -> HRESULT {
    if obj.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(obj);
    if flags != CANOF_PARSE_DISPLAY_NAME {
        return E_INVALIDARG;
    }
    let Some(disp) = read_wide_z_opt(assembly, 4096) else {
        return E_INVALIDARG;
    };
    if disp.is_empty() {
        return E_INVALIDARG;
    }
    let parsed = match SxsAssemblyNameData::parse(&disp) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let name = ComObj::new(sxs_name_vtbl(), SxsAssemblyName { inner: Mutex::new(parsed) });
    std::ptr::write_unaligned(obj, name as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn SxspGenerateManifestPathOnAssemblyIdentity(
    identity: LPCWSTR,
    buffer: LPWSTR,
    size: *mut u32,
    _unknown: *mut c_void,
) -> BOOL {
    if size.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(id_str) = read_wide_z_opt(identity, 4096) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let Ok(parsed) = SxsAssemblyNameData::parse(&id_str) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let Some(ver) = parsed.version.as_deref() else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if parsed.name.is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if ver.len() > 103 || parsed.token.as_deref().is_some_and(|t| t.len() > 100) {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    let path = build_sxs_assembly_dir_name(
        parsed.arch.as_deref(),
        &parsed.name,
        parsed.token.as_deref(),
        ver,
        parsed.language.as_deref(),
    );
    let len = path.encode_utf16().count() as u32;
    let cap = std::ptr::read_unaligned(size);
    if cap <= len || buffer.is_null() {
        std::ptr::write_unaligned(size, len + 1);
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    write_wide_z(buffer, cap as usize, &path);
    TRUE
}

pub unsafe extern "win64" fn SxsLookupClrGuid(
    flags: u32,
    clsid: *const Guid,
    _actctx: HANDLE,
    buffer: *mut c_void,
    buffer_len: SIZE_T,
    buffer_len_required: *mut SIZE_T,
) -> BOOL {
    let _ = (
        SXS_LOOKUP_CLR_GUID_USE_ACTCTX,
        SXS_LOOKUP_CLR_GUID_FIND_SURROGATE,
        SXS_LOOKUP_CLR_GUID_FIND_CLR_CLASS,
        SXS_GUID_INFORMATION_CLR_FLAG_IS_SURROGATE,
        SXS_GUID_INFORMATION_CLR_FLAG_IS_CLASS,
        flags,
        buffer,
        buffer_len,
    );
    if read_guid(clsid).is_none() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !buffer_len_required.is_null() {
        std::ptr::write_unaligned(buffer_len_required, 0);
    }
    // No CLR activation-context COM/surrogate registration exists for this CLSID.
    set_last_error(ERROR_NOT_FOUND);
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;
    use crate::strings::{read_wide_z, to_wide_z};

    #[test]
    fn assembly_name_parse_display_version_and_clone() {
        unsafe {
            let disp = to_wide_z(
                "Microsoft.VC90.CRT,processorArchitecture=\"amd64\",publicKeyToken=\"1fc8b3b9a1e18e3b\",type=\"win32\",version=\"9.0.30729.1\"",
            );
            let mut obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CreateAssemblyNameObject(&mut obj, disp.as_ptr(), CANOF_PARSE_DISPLAY_NAME, std::ptr::null_mut()),
                S_OK
            );
            assert!(!obj.is_null());

            let name_obj = obj as *mut ComObj<SxsAssemblyName>;
            let mut nbuf = [0u16; 64];
            let mut nlen = nbuf.len() as u32;
            assert_eq!(sxs_name_get_name(name_obj, &mut nlen, nbuf.as_mut_ptr()), S_OK);
            assert_eq!(read_wide_z(nbuf.as_ptr(), 64), "Microsoft.VC90.CRT");

            let mut hi = 0u32;
            let mut lo = 0u32;
            assert_eq!(sxs_name_get_version(name_obj, &mut hi, &mut lo), S_OK);
            assert_eq!(hi, (9 << 16) | 0);
            assert_eq!(lo, (30729 << 16) | 1);

            let mut dbuf = [0u16; 256];
            let mut dlen = dbuf.len() as u32;
            assert_eq!(sxs_name_get_display_name(name_obj, dbuf.as_mut_ptr(), &mut dlen, 0), S_OK);
            assert!(read_wide_z(dbuf.as_ptr(), 256).contains("publicKeyToken=\"1fc8b3b9a1e18e3b\""));

            let mut cloned: *mut c_void = std::ptr::null_mut();
            assert_eq!(sxs_name_clone(name_obj, &mut cloned), S_OK);
            assert_eq!(sxs_name_is_equal(name_obj, cloned, 0), S_OK);

            assert_eq!(com_call_release(cloned), 0);
            assert_eq!(com_call_release(obj), 0);
        }
    }

    #[test]
    fn assembly_cache_query_and_manifest_path() {
        unsafe {
            let mut cache: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateAssemblyCache(&mut cache, 0), S_OK);
            assert!(!cache.is_null());

            let id = to_wide_z(
                "Microsoft.Windows.Common-Controls,processorArchitecture=\"amd64\",publicKeyToken=\"6595b64144ccf1df\",type=\"win32\",version=\"6.0.0.0\"",
            );
            let mut path_buf = [0u16; 256];
            let mut info = ASSEMBLY_INFO {
                cbAssemblyInfo: std::mem::size_of::<ASSEMBLY_INFO>() as u32,
                dwAssemblyFlags: 0,
                uliAssemblySizeInKB: 0,
                pszCurrentAssemblyPathBuf: path_buf.as_mut_ptr(),
                cchBuf: path_buf.len() as u32,
                _pad: 0,
            };
            assert_eq!(
                sxs_cache_query_info(cache as *mut ComObj<SxsAssemblyCache>, 0, id.as_ptr(), &mut info),
                S_OK
            );
            let p = read_wide_z(path_buf.as_ptr(), 256);
            assert!(p.starts_with("C:\\Windows\\winsxs\\amd64_"));
            assert!(p.contains("6595b64144ccf1df_6.0.0.0"));

            let mut man_buf = [0u16; 256];
            let mut man_sz = man_buf.len() as u32;
            assert_eq!(
                SxspGenerateManifestPathOnAssemblyIdentity(
                    id.as_ptr(),
                    man_buf.as_mut_ptr(),
                    &mut man_sz,
                    std::ptr::null_mut()
                ),
                TRUE
            );
            assert!(read_wide_z(man_buf.as_ptr(), 256).contains("6595b64144ccf1df_6.0.0.0"));

            // SxsLookupClrGuid returns FALSE + ERROR_NOT_FOUND for unknown CLSID.
            let mut req = 123usize;
            assert_eq!(
                SxsLookupClrGuid(
                    SXS_LOOKUP_CLR_GUID_FIND_CLR_CLASS,
                    &Guid::ZERO,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0,
                    &mut req
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_NOT_FOUND);

            assert_eq!(com_call_release(cache), 0);
        }
    }
}
