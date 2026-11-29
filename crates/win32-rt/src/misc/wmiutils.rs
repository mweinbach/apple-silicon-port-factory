// Ported from Wine 11.23 dlls/wmiutils/ (LGPL-2.1-or-later)
//! `wmiutils.dll`: WMI object path parser/builder (`CLSID_WbemDefPath`,
//! `IWbemPath`, `IWbemPathKeyList`) and WMI status code text formatter
//! (`CLSID_WbemStatusCode`, `IWbemStatusCodeText`).

use crate::com::{
    com_add_ref, com_call_release, com_release, guid, qi_helper, read_guid, register_vtable_once,
    write_null_out, ComObj, Guid, IID_IClassFactory,
};
use crate::misc::oleaut32::{SysAllocString, VariantInit};
use crate::strings::{from_wide, to_wide_z};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs, IIDs, Constants (wmiutils.idl / wbemcli.idl)
// ---------------------------------------------------------------------------

pub const CLSID_WbemDefPath: Guid = guid("cf4cc405-e2c5-4ddd-b3ce-5e7582d8c9fa");
pub const CLSID_WbemStatusCode: Guid = guid("eb87e1bd-3233-11d2-aec9-00c04fb68820");

pub const IID_IWbemPath: Guid = guid("3bc15af2-736c-477e-9e51-238af8667dcc");
pub const IID_IWbemPathKeyList: Guid = guid("9ae62877-7544-4bb0-aa26-a13824659ed6");
pub const IID_IWbemStatusCodeText: Guid = guid("eb87e1bc-3233-11d2-aec9-00c04fb68820");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

const WBEM_E_INVALID_PARAMETER: HRESULT = 0x8004_1008u32 as i32;
const WBEM_E_NOT_AVAILABLE: HRESULT = 0x8004_1009u32 as i32;
const WBEM_E_INVALID_OBJECT_PATH: HRESULT = 0x8004_103Au32 as i32;
const WBEM_E_BUFFER_TOO_SMALL: HRESULT = 0x8004_103Cu32 as i32;

pub const WBEMPATH_INFO_ANON_LOCAL_MACHINE: u64 = 0x1;
pub const WBEMPATH_INFO_HAS_MACHINE_NAME: u64 = 0x2;
pub const WBEMPATH_INFO_IS_CLASS_REF: u64 = 0x4;
pub const WBEMPATH_INFO_IS_INST_REF: u64 = 0x8;
pub const WBEMPATH_INFO_HAS_SUBSCOPES: u64 = 0x10;
pub const WBEMPATH_INFO_HAS_IMPLIED_KEY: u64 = 0x80;
pub const WBEMPATH_INFO_V1_COMPLIANT: u64 = 0x200;
pub const WBEMPATH_INFO_V2_COMPLIANT: u64 = 0x400;
pub const WBEMPATH_INFO_CIM_COMPLIANT: u64 = 0x800;
pub const WBEMPATH_INFO_IS_SINGLETON: u64 = 0x1000;
pub const WBEMPATH_INFO_SERVER_NAMESPACE_ONLY: u64 = 0x4000;
pub const WBEMPATH_INFO_PATH_HAD_SERVER: u64 = 0x20000;

pub const WBEMPATH_COMPRESSED: i32 = 0x1;
pub const WBEMPATH_GET_RELATIVE_ONLY: i32 = 0x2;
pub const WBEMPATH_GET_SERVER_TOO: i32 = 0x4;
pub const WBEMPATH_GET_SERVER_AND_NAMESPACE_ONLY: i32 = 0x8;
pub const WBEMPATH_GET_NAMESPACE_ONLY: i32 = 0x10;
pub const WBEMPATH_GET_ORIGINAL: i32 = 0x20;

const CIM_STRING: u32 = 8;
const CIM_UINT32: u32 = 19;
const VT_BSTR: u16 = 8;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

unsafe fn write_wstr_buf(s: &str, out_len: *mut u32, buf: *mut u16) -> HRESULT {
    let w = to_wide_z(s);
    let needed = w.len() as u32; // includes NUL
    let cap = std::ptr::read_unaligned(out_len);
    std::ptr::write_unaligned(out_len, needed);
    if cap < needed {
        return S_OK; // Wine & Windows IWbemPath::GetText / GetServer return S_OK with needed length
    }
    if buf.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    std::ptr::copy_nonoverlapping(w.as_ptr() as *const u8, buf as *mut u8, w.len() * 2);
    S_OK
}

// ---------------------------------------------------------------------------
// Path Data Model & Parser
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct PathKey {
    name: String,
    value: String,
    cim_type: u32,
}

#[derive(Default)]
struct PathState {
    original_text: Option<String>,
    server: Option<String>,
    namespaces: Vec<String>,
    scopes: Vec<String>,
    class_name: Option<String>,
    keys: Vec<PathKey>,
    singleton: bool,
    flags: u64,
}

impl PathState {
    fn clear(&mut self) {
        *self = Self::default();
    }

    fn parse_text(&mut self, text: &str) -> Result<(), HRESULT> {
        self.clear();
        if text.is_empty() {
            return Ok(());
        }
        let mut rest = text;
        if let Some(after) = rest.strip_prefix("\\\\").or_else(|| rest.strip_prefix("//")) {
            let end = after.find(['\\', '/']).unwrap_or(after.len());
            self.server = Some(after[..end].to_string());
            self.flags |= WBEMPATH_INFO_PATH_HAD_SERVER;
            rest = &after[end..];
        }

        // Only recognize `:` and `\`/`/` as namespace separators when they appear before
        // any `.`, `=`, `"`, or `'` (so key values like `DeviceID="C:"` or
        // `Name="C:\\Windows"` are never misparsed as namespaces).
        let head_end = rest.find(['.', '=', '"', '\'']).unwrap_or(rest.len());
        let head = &rest[..head_end];
        let (ns_part, class_part) = if let Some(colon) = head.find(':') {
            (&rest[..colon], Some(&rest[colon + 1..]))
        } else if head.contains('\\') || head.contains('/') {
            (rest, None)
        } else {
            ("", Some(rest))
        };

        if !ns_part.is_empty() {
            for seg in ns_part.split(['\\', '/']) {
                if !seg.is_empty() {
                    self.namespaces.push(seg.to_string());
                }
            }
        }

        if let Some(cp) = class_part {
            if !cp.is_empty() {
                if let Some(dot_idx) = cp.find('.') {
                    self.class_name = Some(cp[..dot_idx].to_string());
                    let kstr = &cp[dot_idx + 1..];
                    self.parse_keys(kstr)?;
                } else if let Some(eq_idx) = cp.find('=') {
                    let cls = &cp[..eq_idx];
                    let val = &cp[eq_idx + 1..];
                    self.class_name = Some(cls.to_string());
                    if val == "@" {
                        self.singleton = true;
                        self.flags |= WBEMPATH_INFO_IS_SINGLETON;
                    } else if !val.is_empty() {
                        self.keys.push(PathKey {
                            name: String::new(),
                            value: val.to_string(),
                            cim_type: infer_cim_type(val),
                        });
                    } else {
                        return Err(WBEM_E_INVALID_PARAMETER);
                    }
                } else {
                    self.class_name = Some(cp.to_string());
                }
            }
        }

        self.original_text = Some(text.to_string());
        self.flags |= WBEMPATH_INFO_CIM_COMPLIANT | WBEMPATH_INFO_V2_COMPLIANT;
        Ok(())
    }

    fn parse_keys(&mut self, s: &str) -> Result<(), HRESULT> {
        if s == "@" {
            self.singleton = true;
            self.flags |= WBEMPATH_INFO_IS_SINGLETON;
            return Ok(());
        }
        // Split on commas outside quotes
        let mut parts = Vec::new();
        let mut start = 0usize;
        let mut in_quote: Option<char> = None;
        let mut prev_bs = false;
        for (idx, ch) in s.char_indices() {
            if let Some(q) = in_quote {
                if ch == q && !prev_bs {
                    in_quote = None;
                }
                prev_bs = ch == '\\' && !prev_bs;
            } else if ch == '"' || ch == '\'' {
                in_quote = Some(ch);
                prev_bs = false;
            } else if ch == ',' {
                parts.push(&s[start..idx]);
                start = idx + 1;
            }
        }
        parts.push(&s[start..]);

        for part in parts {
            let Some((k, v)) = part.split_once('=') else {
                return Err(WBEM_E_INVALID_PARAMETER);
            };
            if k.chars().any(|c| c.is_whitespace()) || v.is_empty() {
                return Err(WBEM_E_INVALID_PARAMETER);
            }
            self.keys.push(PathKey {
                name: k.to_string(),
                value: v.to_string(),
                cim_type: infer_cim_type(v),
            });
        }
        Ok(())
    }

    fn build_namespace(&self, leading_slash: bool) -> String {
        if self.namespaces.is_empty() {
            return String::new();
        }
        let joined = self.namespaces.join("\\");
        if leading_slash {
            format!("\\{joined}")
        } else {
            joined
        }
    }

    fn build_server(&self) -> String {
        match &self.server {
            Some(s) if !s.is_empty() => format!("\\\\{s}"),
            _ => "\\\\.".to_string(),
        }
    }

    fn build_keylist(&self) -> String {
        if self.singleton {
            return "=@".to_string();
        }
        let mut out = String::new();
        for (i, k) in self.keys.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&k.name);
            out.push('=');
            out.push_str(&k.value);
        }
        out
    }

    fn build_relative(&self) -> Option<String> {
        let cls = self.class_name.as_ref()?;
        if cls.is_empty() {
            return None;
        }
        let mut s = cls.clone();
        if self.singleton {
            s.push_str("=@");
        } else if !self.keys.is_empty() {
            let kl = self.build_keylist();
            if !kl.starts_with('=') {
                s.push('.');
            }
            s.push_str(&kl);
        }
        Some(s)
    }

    fn build_text(&self, flags: i32) -> Option<String> {
        match flags {
            0 | WBEMPATH_COMPRESSED => {
                let ns = self.build_namespace(false);
                if let Some(rel) = self.build_relative() {
                    if ns.is_empty() {
                        Some(rel)
                    } else {
                        Some(format!("{ns}:{rel}"))
                    }
                } else {
                    Some(ns)
                }
            }
            WBEMPATH_GET_RELATIVE_ONLY => self.build_relative(),
            WBEMPATH_GET_SERVER_TOO => {
                let srv = self.build_server();
                let ns = self.build_namespace(true);
                let mut out = format!("{srv}{ns}");
                if let Some(rel) = self.build_relative() {
                    out.push(':');
                    out.push_str(&rel);
                }
                Some(out)
            }
            WBEMPATH_GET_SERVER_AND_NAMESPACE_ONLY => {
                Some(format!("{}{}", self.build_server(), self.build_namespace(true)))
            }
            WBEMPATH_GET_NAMESPACE_ONLY => Some(self.build_namespace(false)),
            WBEMPATH_GET_ORIGINAL => self.original_text.clone(),
            _ => None,
        }
    }
}

fn infer_cim_type(val: &str) -> u32 {
    if (val.starts_with('"') && val.ends_with('"')) || (val.starts_with('\'') && val.ends_with('\''))
    {
        CIM_STRING
    } else if val.parse::<u32>().is_ok() {
        CIM_UINT32
    } else {
        CIM_STRING
    }
}

// ---------------------------------------------------------------------------
// IWbemPathKeyList
// ---------------------------------------------------------------------------

struct KeyListInner {
    state: Arc<Mutex<PathState>>,
}

impl Drop for KeyListInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn kl_qi(
    this: *mut ComObj<KeyListInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWbemPathKeyList])
}

unsafe extern "win64" fn kl_get_count(
    this: *mut ComObj<KeyListInner>,
    pcount: *mut u32,
) -> HRESULT {
    if this.is_null() || pcount.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pcount, st.keys.len() as u32);
    S_OK
}

unsafe extern "win64" fn kl_set_key(
    this: *mut ComObj<KeyListInner>,
    name: LPCWSTR,
    flags: u32,
    cim_type: u32,
    key_val: LPVOID,
) -> HRESULT {
    if this.is_null() || flags != 0 || key_val.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let kname = if name.is_null() {
        String::new()
    } else {
        from_wide(name)
    };
    let val_str = match cim_type {
        CIM_STRING => format!("\"{}\"", from_wide(key_val as *const u16)),
        CIM_UINT32 => std::ptr::read_unaligned(key_val as *const u32).to_string(),
        _ => std::ptr::read_unaligned(key_val as *const i32).to_string(),
    };
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = st.keys.iter_mut().find(|k| k.name.eq_ignore_ascii_case(&kname)) {
        existing.value = val_str;
        existing.cim_type = cim_type;
    } else {
        st.keys.push(PathKey {
            name: kname,
            value: val_str,
            cim_type,
        });
    }
    st.singleton = false;
    S_OK
}

unsafe extern "win64" fn kl_set_key2(
    this: *mut ComObj<KeyListInner>,
    name: LPCWSTR,
    flags: u32,
    cim_type: u32,
    pval: *mut u8,
) -> HRESULT {
    if this.is_null() || flags != 0 || pval.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let kname = if name.is_null() {
        String::new()
    } else {
        from_wide(name)
    };
    let vt = std::ptr::read_unaligned(pval as *const u16);
    let val_str = match vt {
        VT_BSTR => {
            let b = std::ptr::read_unaligned(pval.add(8) as *const *const u16);
            format!("\"{}\"", if b.is_null() { String::new() } else { from_wide(b) })
        }
        3 => std::ptr::read_unaligned(pval.add(8) as *const i32).to_string(),
        19 => std::ptr::read_unaligned(pval.add(8) as *const u32).to_string(),
        _ => return WBEM_E_INVALID_PARAMETER,
    };
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = st.keys.iter_mut().find(|k| k.name.eq_ignore_ascii_case(&kname)) {
        existing.value = val_str;
        existing.cim_type = cim_type;
    } else {
        st.keys.push(PathKey {
            name: kname,
            value: val_str,
            cim_type,
        });
    }
    st.singleton = false;
    S_OK
}

unsafe extern "win64" fn kl_get_key(
    this: *mut ComObj<KeyListInner>,
    idx: u32,
    _flags: u32,
    pname_len: *mut u32,
    pname: LPWSTR,
    pval_len: *mut u32,
    pval: LPVOID,
    pcim: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let key = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.keys.get(idx as usize).cloned()
    };
    let Some(k) = key else {
        return WBEM_E_INVALID_PARAMETER;
    };
    if !pname_len.is_null() {
        let hr = write_wstr_buf(&k.name, pname_len, pname);
        if hr != S_OK {
            return hr;
        }
    }
    if !pcim.is_null() {
        std::ptr::write_unaligned(pcim, k.cim_type);
    }
    if !pval_len.is_null() {
        let clean = k.value.trim_matches('"').trim_matches('\'');
        let w = to_wide_z(clean);
        let needed = (w.len() * 2) as u32;
        let cap = std::ptr::read_unaligned(pval_len);
        std::ptr::write_unaligned(pval_len, needed);
        if cap >= needed && !pval.is_null() {
            std::ptr::copy_nonoverlapping(w.as_ptr() as *const u8, pval as *mut u8, w.len() * 2);
        } else if cap < needed && !pval.is_null() {
            return WBEM_E_BUFFER_TOO_SMALL;
        }
    }
    S_OK
}

unsafe extern "win64" fn kl_get_key2(
    this: *mut ComObj<KeyListInner>,
    idx: u32,
    _flags: u32,
    pname_len: *mut u32,
    pname: LPWSTR,
    pval: *mut u8,
    pcim: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let key = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.keys.get(idx as usize).cloned()
    };
    let Some(k) = key else {
        return WBEM_E_INVALID_PARAMETER;
    };
    if !pname_len.is_null() {
        let hr = write_wstr_buf(&k.name, pname_len, pname);
        if hr != S_OK {
            return hr;
        }
    }
    if !pcim.is_null() {
        std::ptr::write_unaligned(pcim, k.cim_type);
    }
    if !pval.is_null() {
        VariantInit(pval);
        let clean = k.value.trim_matches('"').trim_matches('\'');
        let w = to_wide_z(clean);
        let b = SysAllocString(w.as_ptr());
        if b.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::write_unaligned(pval as *mut u16, VT_BSTR);
        std::ptr::write_unaligned(pval.add(8) as *mut *mut u16, b);
    }
    S_OK
}

unsafe extern "win64" fn kl_remove_key(
    this: *mut ComObj<KeyListInner>,
    name: LPCWSTR,
    flags: u32,
) -> HRESULT {
    if this.is_null() || name.is_null() || flags != 0 {
        return WBEM_E_INVALID_PARAMETER;
    }
    let kname = from_wide(name);
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.keys.retain(|k| !k.name.eq_ignore_ascii_case(&kname));
    S_OK
}

unsafe extern "win64" fn kl_remove_all_keys(
    this: *mut ComObj<KeyListInner>,
    flags: u32,
) -> HRESULT {
    if this.is_null() || flags != 0 {
        return WBEM_E_INVALID_PARAMETER;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.keys.clear();
    st.singleton = false;
    S_OK
}

unsafe extern "win64" fn kl_make_singleton(
    this: *mut ComObj<KeyListInner>,
    b_set: u8,
) -> HRESULT {
    if this.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.singleton = b_set != 0;
    if st.singleton {
        st.keys.clear();
        st.flags |= WBEMPATH_INFO_IS_SINGLETON;
    } else {
        st.flags &= !WBEMPATH_INFO_IS_SINGLETON;
    }
    S_OK
}

unsafe extern "win64" fn kl_get_info(
    this: *mut ComObj<KeyListInner>,
    req: u32,
    presp: *mut u64,
) -> HRESULT {
    if this.is_null() || req != 0 || presp.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut out = 0u64;
    if st.singleton {
        out |= WBEMPATH_INFO_IS_SINGLETON;
    }
    if st.keys.iter().any(|k| k.name.is_empty()) {
        out |= WBEMPATH_INFO_HAS_IMPLIED_KEY;
    }
    std::ptr::write_unaligned(presp, out);
    S_OK
}

unsafe extern "win64" fn kl_get_text(
    this: *mut ComObj<KeyListInner>,
    _flags: i32,
    pbuf_len: *mut u32,
    buf: LPWSTR,
) -> HRESULT {
    if this.is_null() || pbuf_len.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let text = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.build_keylist()
    };
    write_wstr_buf(&text, pbuf_len, buf)
}

fn keylist_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            kl_qi as *const () as usize,
            com_add_ref::<KeyListInner> as *const () as usize,
            com_release::<KeyListInner> as *const () as usize,
            kl_get_count as *const () as usize,
            kl_set_key as *const () as usize,
            kl_set_key2 as *const () as usize,
            kl_get_key as *const () as usize,
            kl_get_key2 as *const () as usize,
            kl_remove_key as *const () as usize,
            kl_remove_all_keys as *const () as usize,
            kl_make_singleton as *const () as usize,
            kl_get_info as *const () as usize,
            kl_get_text as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IWbemPath
// ---------------------------------------------------------------------------

struct PathInner {
    state: Arc<Mutex<PathState>>,
}

impl Drop for PathInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn path_qi(
    this: *mut ComObj<PathInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWbemPath])
}

unsafe extern "win64" fn path_set_text(
    this: *mut ComObj<PathInner>,
    mode: u32,
    text: LPCWSTR,
) -> HRESULT {
    if this.is_null() || mode == 0 || text.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let s = from_wide(text);
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    match st.parse_text(&s) {
        Ok(()) => S_OK,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn path_get_text(
    this: *mut ComObj<PathInner>,
    flags: i32,
    pbuf_len: *mut u32,
    buf: LPWSTR,
) -> HRESULT {
    if this.is_null() || pbuf_len.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let text = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.build_text(flags).unwrap_or_default()
    };
    write_wstr_buf(&text, pbuf_len, buf)
}

unsafe extern "win64" fn path_get_info(
    this: *mut ComObj<PathInner>,
    req: u32,
    presp: *mut u64,
) -> HRESULT {
    if this.is_null() || req != 0 || presp.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut resp = st.flags;
    match st.server.as_deref() {
        None | Some(".") | Some("") => resp |= WBEMPATH_INFO_ANON_LOCAL_MACHINE,
        Some(_) => resp |= WBEMPATH_INFO_HAS_MACHINE_NAME,
    }
    if st.class_name.as_deref().is_none_or(|c| c.is_empty()) {
        resp |= WBEMPATH_INFO_SERVER_NAMESPACE_ONLY;
    } else {
        resp |= WBEMPATH_INFO_HAS_SUBSCOPES;
        if st.singleton {
            resp |= WBEMPATH_INFO_IS_SINGLETON | WBEMPATH_INFO_IS_INST_REF;
        } else if !st.keys.is_empty() {
            if st.keys.iter().any(|k| k.name.is_empty()) {
                resp |= WBEMPATH_INFO_HAS_IMPLIED_KEY;
            }
            resp |= WBEMPATH_INFO_IS_INST_REF;
        } else {
            resp |= WBEMPATH_INFO_IS_CLASS_REF;
        }
    }
    std::ptr::write_unaligned(presp, resp);
    S_OK
}

unsafe extern "win64" fn path_set_server(
    this: *mut ComObj<PathInner>,
    name: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    const FLAGS: u64 = WBEMPATH_INFO_PATH_HAD_SERVER
        | WBEMPATH_INFO_V1_COMPLIANT
        | WBEMPATH_INFO_V2_COMPLIANT
        | WBEMPATH_INFO_CIM_COMPLIANT;
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if name.is_null() {
        st.server = None;
        st.flags &= !FLAGS;
    } else {
        st.server = Some(from_wide(name));
        st.flags |= FLAGS;
    }
    S_OK
}

unsafe extern "win64" fn path_get_server(
    this: *mut ComObj<PathInner>,
    plen: *mut u32,
    buf: LPWSTR,
) -> HRESULT {
    if this.is_null() || plen.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let cap = std::ptr::read_unaligned(plen);
    if cap > 0 && buf.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let srv = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.server.clone()
    };
    let Some(s) = srv else {
        return WBEM_E_NOT_AVAILABLE;
    };
    write_wstr_buf(&s, plen, buf)
}

unsafe extern "win64" fn path_get_ns_count(
    this: *mut ComObj<PathInner>,
    pcount: *mut u32,
) -> HRESULT {
    if this.is_null() || pcount.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pcount, st.namespaces.len() as u32);
    S_OK
}

unsafe extern "win64" fn path_set_ns_at(
    this: *mut ComObj<PathInner>,
    idx: u32,
    name: LPCWSTR,
) -> HRESULT {
    if this.is_null() || name.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let ns = from_wide(name);
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if (idx as usize) > st.namespaces.len() {
        return WBEM_E_INVALID_PARAMETER;
    }
    st.namespaces.insert(idx as usize, ns);
    st.flags |=
        WBEMPATH_INFO_V1_COMPLIANT | WBEMPATH_INFO_V2_COMPLIANT | WBEMPATH_INFO_CIM_COMPLIANT;
    S_OK
}

unsafe extern "win64" fn path_get_ns_at(
    this: *mut ComObj<PathInner>,
    idx: u32,
    plen: *mut u32,
    buf: LPWSTR,
) -> HRESULT {
    if this.is_null() || plen.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let cap = std::ptr::read_unaligned(plen);
    if cap > 0 && buf.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let ns = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.namespaces.get(idx as usize).cloned()
    };
    let Some(s) = ns else {
        return WBEM_E_INVALID_PARAMETER;
    };
    write_wstr_buf(&s, plen, buf)
}

unsafe extern "win64" fn path_remove_ns_at(this: *mut ComObj<PathInner>, idx: u32) -> HRESULT {
    if this.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if (idx as usize) >= st.namespaces.len() {
        return WBEM_E_INVALID_PARAMETER;
    }
    st.namespaces.remove(idx as usize);
    S_OK
}

unsafe extern "win64" fn path_remove_all_ns(this: *mut ComObj<PathInner>) -> HRESULT {
    if this.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.namespaces.clear();
    S_OK
}

unsafe extern "win64" fn path_get_scope_count(
    this: *mut ComObj<PathInner>,
    pcount: *mut u32,
) -> HRESULT {
    if this.is_null() || pcount.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pcount, st.scopes.len() as u32);
    S_OK
}

unsafe extern "win64" fn path_set_scope(
    this: *mut ComObj<PathInner>,
    idx: u32,
    cls: LPWSTR,
) -> HRESULT {
    if this.is_null() || cls.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let s = from_wide(cls);
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if (idx as usize) > st.scopes.len() {
        return WBEM_E_INVALID_PARAMETER;
    }
    st.scopes.insert(idx as usize, s);
    S_OK
}

unsafe extern "win64" fn path_set_scope_from_text(
    this: *mut ComObj<PathInner>,
    idx: u32,
    text: LPWSTR,
) -> HRESULT {
    path_set_scope(this, idx, text)
}

unsafe extern "win64" fn path_get_scope(
    this: *mut ComObj<PathInner>,
    idx: u32,
    plen: *mut u32,
    buf: LPWSTR,
    pp_kl: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_kl);
    if this.is_null() || plen.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let sc = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.scopes.get(idx as usize).cloned()
    };
    let Some(s) = sc else {
        return WBEM_E_INVALID_PARAMETER;
    };
    write_wstr_buf(&s, plen, buf)
}

unsafe extern "win64" fn path_get_scope_as_text(
    this: *mut ComObj<PathInner>,
    idx: u32,
    plen: *mut u32,
    buf: LPWSTR,
) -> HRESULT {
    path_get_scope(this, idx, plen, buf, std::ptr::null_mut())
}

unsafe extern "win64" fn path_remove_scope(this: *mut ComObj<PathInner>, idx: u32) -> HRESULT {
    if this.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if (idx as usize) >= st.scopes.len() {
        return WBEM_E_INVALID_PARAMETER;
    }
    st.scopes.remove(idx as usize);
    S_OK
}

unsafe extern "win64" fn path_remove_all_scopes(this: *mut ComObj<PathInner>) -> HRESULT {
    if this.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.scopes.clear();
    S_OK
}

unsafe extern "win64" fn path_set_class_name(
    this: *mut ComObj<PathInner>,
    name: LPCWSTR,
) -> HRESULT {
    if this.is_null() || name.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let s = from_wide(name);
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.class_name = Some(s);
    st.flags |= WBEMPATH_INFO_V2_COMPLIANT | WBEMPATH_INFO_CIM_COMPLIANT;
    S_OK
}

unsafe extern "win64" fn path_get_class_name(
    this: *mut ComObj<PathInner>,
    plen: *mut u32,
    buf: LPWSTR,
) -> HRESULT {
    if this.is_null() || plen.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let cap = std::ptr::read_unaligned(plen);
    if cap > 0 && buf.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let cls = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.class_name.clone()
    };
    let Some(c) = cls else {
        return WBEM_E_INVALID_OBJECT_PATH;
    };
    write_wstr_buf(&c, plen, buf)
}

unsafe extern "win64" fn path_get_key_list(
    this: *mut ComObj<PathInner>,
    pp_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_out);
    if this.is_null() || pp_out.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let state = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if st.class_name.is_none() {
            return WBEM_E_INVALID_PARAMETER;
        }
        Arc::clone(&ComObj::inner(this).state)
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let kl = ComObj::new(keylist_vtbl(), KeyListInner { state }) as *mut c_void;
    std::ptr::write_unaligned(pp_out, kl);
    S_OK
}

unsafe extern "win64" fn path_create_class_part(
    this: *mut ComObj<PathInner>,
    _flags: i32,
    name: LPCWSTR,
) -> HRESULT {
    path_set_class_name(this, name)
}

unsafe extern "win64" fn path_delete_class_part(
    this: *mut ComObj<PathInner>,
    _flags: i32,
) -> HRESULT {
    if this.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.class_name = None;
    st.keys.clear();
    st.singleton = false;
    S_OK
}

unsafe extern "win64" fn path_is_relative(
    this: *mut ComObj<PathInner>,
    machine: LPWSTR,
    ns: LPWSTR,
) -> BOOL {
    if this.is_null() {
        return FALSE;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if st.server.is_some() && !machine.is_null() {
        let m = from_wide(machine);
        if st.server.as_deref().is_some_and(|s| !s.eq_ignore_ascii_case(&m)) {
            return FALSE;
        }
    }
    if !ns.is_null() {
        let target_ns = from_wide(ns).replace('/', "\\");
        let cur_ns = st.build_namespace(false);
        if !cur_ns.is_empty() && !cur_ns.eq_ignore_ascii_case(&target_ns) {
            return FALSE;
        }
    }
    TRUE
}

unsafe extern "win64" fn path_is_relative_or_child(
    this: *mut ComObj<PathInner>,
    machine: LPWSTR,
    ns: LPWSTR,
    _flags: i32,
) -> BOOL {
    path_is_relative(this, machine, ns)
}

unsafe extern "win64" fn path_is_local(
    _this: *mut ComObj<PathInner>,
    machine: LPCWSTR,
) -> BOOL {
    if machine.is_null() {
        return TRUE;
    }
    let m = from_wide(machine);
    if m.is_empty() || m == "." || m.eq_ignore_ascii_case("localhost") {
        TRUE
    } else {
        FALSE
    }
}

unsafe extern "win64" fn path_is_same_class_name(
    this: *mut ComObj<PathInner>,
    cls: LPCWSTR,
) -> BOOL {
    if this.is_null() || cls.is_null() {
        return FALSE;
    }
    let target = from_wide(cls);
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if st
        .class_name
        .as_deref()
        .is_some_and(|c| c.eq_ignore_ascii_case(&target))
    {
        TRUE
    } else {
        FALSE
    }
}

fn path_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 29]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            path_qi as *const () as usize,                    // 0
            com_add_ref::<PathInner> as *const () as usize,   // 1
            com_release::<PathInner> as *const () as usize,   // 2
            path_set_text as *const () as usize,              // 3
            path_get_text as *const () as usize,              // 4
            path_get_info as *const () as usize,              // 5
            path_set_server as *const () as usize,            // 6
            path_get_server as *const () as usize,            // 7
            path_get_ns_count as *const () as usize,          // 8
            path_set_ns_at as *const () as usize,             // 9
            path_get_ns_at as *const () as usize,             // 10
            path_remove_ns_at as *const () as usize,          // 11
            path_remove_all_ns as *const () as usize,         // 12
            path_get_scope_count as *const () as usize,       // 13
            path_set_scope as *const () as usize,             // 14
            path_set_scope_from_text as *const () as usize,   // 15
            path_get_scope as *const () as usize,             // 16
            path_get_scope_as_text as *const () as usize,     // 17
            path_remove_scope as *const () as usize,          // 18
            path_remove_all_scopes as *const () as usize,     // 19
            path_set_class_name as *const () as usize,        // 20
            path_get_class_name as *const () as usize,        // 21
            path_get_key_list as *const () as usize,          // 22
            path_create_class_part as *const () as usize,     // 23
            path_delete_class_part as *const () as usize,     // 24
            path_is_relative as *const () as usize,           // 25
            path_is_relative_or_child as *const () as usize,  // 26
            path_is_local as *const () as usize,              // 27
            path_is_same_class_name as *const () as usize,    // 28
        ]
    })
}

pub(crate) unsafe fn create_wbem_path(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = ComObj::new(
        path_vtbl(),
        PathInner {
            state: Arc::new(Mutex::new(PathState::default())),
        },
    );
    let hr = path_qi(obj, riid, ppv);
    ComObj::release(obj);
    hr
}

// ---------------------------------------------------------------------------
// IWbemStatusCodeText
// ---------------------------------------------------------------------------

struct StatusCodeInner;

impl Drop for StatusCodeInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn wbem_error_message(hr: HRESULT) -> String {
    match hr as u32 {
        0x0000_0000 => "No error".to_string(),
        0x0000_0001 => "False".to_string(),
        0x0004_0005 => "No more data".to_string(),
        0x8004_1001 => "Generic failure".to_string(),
        0x8004_1002 => "Not found".to_string(),
        0x8004_1003 => "Access denied".to_string(),
        0x8004_1004 => "Provider failure".to_string(),
        0x8004_1005 => "Type mismatch".to_string(),
        0x8004_1006 => "Out of memory".to_string(),
        0x8004_1008 => "Invalid parameter".to_string(),
        0x8004_1009 => "Not available".to_string(),
        0x8004_100C => "Not supported".to_string(),
        0x8004_100E => "Invalid namespace".to_string(),
        0x8004_1010 => "Invalid class".to_string(),
        0x8004_1015 => "Transport failure".to_string(),
        0x8004_1017 => "Invalid query".to_string(),
        0x8004_1018 => "Invalid query type".to_string(),
        0x8004_103A => "Invalid object path".to_string(),
        0x8004_103C => "Buffer too small".to_string(),
        code => format!("Error code: 0x{code:08x}"),
    }
}

unsafe extern "win64" fn sc_qi(
    this: *mut ComObj<StatusCodeInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWbemStatusCodeText])
}

unsafe extern "win64" fn sc_get_error_code_text(
    _this: *mut ComObj<StatusCodeInner>,
    hres: HRESULT,
    _lcid: LCID,
    _flags: i32,
    ptext: *mut *mut u16,
) -> HRESULT {
    if ptext.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let msg = wbem_error_message(hres);
    let w = to_wide_z(&msg);
    let b = SysAllocString(w.as_ptr());
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(ptext, b);
    S_OK
}

unsafe extern "win64" fn sc_get_facility_code_text(
    _this: *mut ComObj<StatusCodeInner>,
    hres: HRESULT,
    _lcid: LCID,
    _flags: i32,
    ptext: *mut *mut u16,
) -> HRESULT {
    if ptext.is_null() {
        return WBEM_E_INVALID_PARAMETER;
    }
    let fac = ((hres as u32) >> 16) & 0x1FFF;
    let msg = match fac {
        4 => "WMI".to_string(),
        7 => "Win32".to_string(),
        _ => format!("Facility code: 0x{:08x}", hres as u32),
    };
    let w = to_wide_z(&msg);
    let b = SysAllocString(w.as_ptr());
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(ptext, b);
    S_OK
}

fn status_code_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sc_qi as *const () as usize,
            com_add_ref::<StatusCodeInner> as *const () as usize,
            com_release::<StatusCodeInner> as *const () as usize,
            sc_get_error_code_text as *const () as usize,
            sc_get_facility_code_text as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory & DLL Exports
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum FactoryKind {
    DefPath,
    StatusCode,
}

struct FactoryInner {
    kind: FactoryKind,
}

unsafe extern "win64" fn cf_qi(
    this: *mut ComObj<FactoryInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    this: *mut ComObj<FactoryInner>,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    match ComObj::inner(this).kind {
        FactoryKind::DefPath => create_wbem_path(riid, ppv),
        FactoryKind::StatusCode => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = ComObj::new(status_code_vtbl(), StatusCodeInner);
            let hr = sc_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
    }
}

unsafe extern "win64" fn cf_lock_server(
    _this: *mut ComObj<FactoryInner>,
    _lock: BOOL,
) -> HRESULT {
    S_OK
}

fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<FactoryInner> as *const () as usize,
            com_release::<FactoryInner> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_POINTER;
    };
    let kind = if clsid == CLSID_WbemDefPath {
        FactoryKind::DefPath
    } else if clsid == CLSID_WbemStatusCode {
        FactoryKind::StatusCode
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let cf = ComObj::new(cf_vtbl(), FactoryInner { kind });
    let hr = cf_qi(cf, riid, ppv);
    ComObj::release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[allow(dead_code)]
fn _touch() {
    let _ = com_call_release;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::oleaut32::SysFreeString;

    #[test]
    fn wbem_path_parse_and_format() {
        unsafe {
            let mut path: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_wbem_path(&IID_IWbemPath, &mut path), S_OK);
            let p = path as *mut ComObj<PathInner>;

            let txt = to_wide_z("\\\\MYHOST\\root\\cimv2:Win32_LogicalDisk.DeviceID=\"C:\"");
            assert_eq!(path_set_text(p, 4, txt.as_ptr()), S_OK);

            let mut srv_len = 64u32;
            let mut srv_buf = [0u16; 64];
            assert_eq!(path_get_server(p, &mut srv_len, srv_buf.as_mut_ptr()), S_OK);
            assert_eq!(from_wide(srv_buf.as_ptr()), "MYHOST");

            let mut ns_cnt = 0u32;
            assert_eq!(path_get_ns_count(p, &mut ns_cnt), S_OK);
            assert_eq!(ns_cnt, 2);

            let mut ns_len = 64u32;
            let mut ns_buf = [0u16; 64];
            assert_eq!(
                path_get_text(p, WBEMPATH_GET_NAMESPACE_ONLY, &mut ns_len, ns_buf.as_mut_ptr()),
                S_OK
            );
            assert_eq!(from_wide(ns_buf.as_ptr()), "root\\cimv2");

            let mut rel_len = 128u32;
            let mut rel_buf = [0u16; 128];
            assert_eq!(
                path_get_text(p, WBEMPATH_GET_RELATIVE_ONLY, &mut rel_len, rel_buf.as_mut_ptr()),
                S_OK
            );
            assert_eq!(from_wide(rel_buf.as_ptr()), "Win32_LogicalDisk.DeviceID=\"C:\"");

            let mut kl: *mut c_void = std::ptr::null_mut();
            assert_eq!(path_get_key_list(p, &mut kl), S_OK);
            let mut kcnt = 0u32;
            assert_eq!(kl_get_count(kl as *mut ComObj<KeyListInner>, &mut kcnt), S_OK);
            assert_eq!(kcnt, 1);
            com_call_release(kl);

            let mut info = 0u64;
            assert_eq!(path_get_info(p, 0, &mut info), S_OK);
            assert_ne!(info & WBEMPATH_INFO_IS_INST_REF, 0);
            assert_ne!(info & WBEMPATH_INFO_HAS_MACHINE_NAME, 0);

            // Relative path with colon in key value (`Win32_LogicalDisk.DeviceID="C:"`)
            let rel_colon = to_wide_z("Win32_LogicalDisk.DeviceID=\"C:\"");
            assert_eq!(path_set_text(p, 4, rel_colon.as_ptr()), S_OK);
            let mut ns_cnt2 = 99u32;
            assert_eq!(path_get_ns_count(p, &mut ns_cnt2), S_OK);
            assert_eq!(ns_cnt2, 0);
            let mut cls_len = 64u32;
            let mut cls_buf = [0u16; 64];
            assert_eq!(path_get_class_name(p, &mut cls_len, cls_buf.as_mut_ptr()), S_OK);
            assert_eq!(from_wide(cls_buf.as_ptr()), "Win32_LogicalDisk");

            // Relative path with backslash + colon in key value (`Win32_Directory.Name="C:\\Windows"`)
            let rel_bs = to_wide_z("Win32_Directory.Name=\"C:\\\\Windows\"");
            assert_eq!(path_set_text(p, 4, rel_bs.as_ptr()), S_OK);
            let mut ns_cnt3 = 99u32;
            assert_eq!(path_get_ns_count(p, &mut ns_cnt3), S_OK);
            assert_eq!(ns_cnt3, 0);
            cls_len = 64;
            assert_eq!(path_get_class_name(p, &mut cls_len, cls_buf.as_mut_ptr()), S_OK);
            assert_eq!(from_wide(cls_buf.as_ptr()), "Win32_Directory");

            com_call_release(path);
        }
    }

    #[test]
    fn wbem_status_code_text() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_WbemStatusCode, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let mut sc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(
                    cf as *mut ComObj<FactoryInner>,
                    std::ptr::null_mut(),
                    &IID_IWbemStatusCodeText,
                    &mut sc
                ),
                S_OK
            );
            com_call_release(cf);

            let mut msg: *mut u16 = std::ptr::null_mut();
            assert_eq!(
                sc_get_error_code_text(
                    sc as *mut ComObj<StatusCodeInner>,
                    WBEM_E_INVALID_OBJECT_PATH,
                    0x0409,
                    0,
                    &mut msg
                ),
                S_OK
            );
            assert!(from_wide(msg).contains("Invalid object path"));
            SysFreeString(msg);

            let mut fac: *mut u16 = std::ptr::null_mut();
            assert_eq!(
                sc_get_facility_code_text(
                    sc as *mut ComObj<StatusCodeInner>,
                    WBEM_E_INVALID_OBJECT_PATH,
                    0x0409,
                    0,
                    &mut fac
                ),
                S_OK
            );
            assert_eq!(from_wide(fac), "WMI");
            SysFreeString(fac);

            com_call_release(sc);
        }
    }
}
