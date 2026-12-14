//! Local Extended MAPI Form Manager (`MAPIOpenFormMgr`, `IMAPIFormMgr`),
//! Form Container (`MAPIOpenLocalFormContainer`, `IMAPIFormContainer`), and
//! Form Info (`IMAPIFormInfo : IMAPIProp`).
//!
//! ABI, GUIDs, property tags, and struct layouts from MinGW-w64 public-domain
//! `mapiform.h`, `mapiguid.h`, `mapitags.h`, and `mapicode.h`, plus Microsoft
//! Learn Outlook MAPI Reference (`MAPIOpenFormMgr`, `IMAPIFormMgr`,
//! `IMAPIFormContainer`, `IMAPIFormInfo`, and Form Configuration Files `.cfg`).
//!
//! Operates strictly on guest-local VFS `.cfg` files (`crate::path::to_host`)
//! and in-memory process-local form registries (`HFRMREG_LOCAL` /
//! `HFRMREG_PERSONAL`). Interactive form selection dialogs (`SelectForm`,
//! `SelectMultipleForms`, `SelectFormContainer`), external COM form server
//! activation (`LoadForm`, `CreateForm`), icon extraction
//! (`MakeIconFromBinary`), and folder-stored form libraries (`HFRMREG_FOLDER`)
//! remain unsupported and return documented MAPI errors.

use super::values::{self as v, out};
use super::*;
use crate::com::ComPtr;
use crate::kernel32::memory::read_terminated_bytes;
use std::collections::BTreeMap;
use std::mem::{offset_of, size_of};

const IID_IMAPIFORMMGR: Guid = guid("00020322-0000-0000-c000-000000000046");
const IID_IMAPIFORMINFO: Guid = guid("00020324-0000-0000-c000-000000000046");
const IID_IMAPIFORMCONTAINER: Guid = guid("0002032E-0000-0000-c000-000000000046");
const PS_PUBLIC_STRINGS: Guid = guid("00020329-0000-0000-c000-000000000046");

const MAPI_E_UNKNOWN_FLAGS: HRESULT = 0x8004_0106u32 as i32;
const MAPI_E_COLLISION: HRESULT = 0x8004_0604u32 as i32;

const HFRMREG_DEFAULT: ULONG = 0;
const HFRMREG_LOCAL: ULONG = 1;
const HFRMREG_PERSONAL: ULONG = 2;
const HFRMREG_FOLDER: ULONG = 3;

const FORMPROPSET_UNION: ULONG = 0;
const FORMPROPSET_INTERSECTION: ULONG = 1;

const MAPIFORM_EXACTMATCH: ULONG = 0x0020;
const MAPIFORM_INSTALL_DIALOG: ULONG = 0x0008;
const MAPIFORM_INSTALL_OVERWRITEONCONFLICT: ULONG = 0x0010;

const FPST_VANILLA: ULONG = 0;
const MSGSTATUS_IN_CONFLICT: ULONG = 0x0000_0800;

const PR_MESSAGE_CLASS_A: ULONG = (0x001A << 16) | PT_STRING8;
const PR_MESSAGE_CLASS_W: ULONG = (0x001A << 16) | PT_UNICODE;
const PR_DISPLAY_NAME_A: ULONG = (0x3001 << 16) | PT_STRING8;
const PR_DISPLAY_NAME_W: ULONG = (0x3001 << 16) | PT_UNICODE;
const PR_COMMENT_A: ULONG = (0x3004 << 16) | PT_STRING8;
const PR_COMMENT_W: ULONG = (0x3004 << 16) | PT_UNICODE;
const PR_FORM_VERSION_A: ULONG = (0x3301 << 16) | PT_STRING8;
const PR_FORM_VERSION_W: ULONG = (0x3301 << 16) | PT_UNICODE;
const PR_FORM_CLSID: ULONG = (0x3302 << 16) | PT_CLSID;
const PR_FORM_CONTACT_NAME_A: ULONG = (0x3303 << 16) | PT_STRING8;
const PR_FORM_CONTACT_NAME_W: ULONG = (0x3303 << 16) | PT_UNICODE;
const PR_FORM_CATEGORY_A: ULONG = (0x3304 << 16) | PT_STRING8;
const PR_FORM_CATEGORY_W: ULONG = (0x3304 << 16) | PT_UNICODE;
const PR_FORM_CATEGORY_SUB_A: ULONG = (0x3305 << 16) | PT_STRING8;
const PR_FORM_CATEGORY_SUB_W: ULONG = (0x3305 << 16) | PT_UNICODE;
const PR_FORM_HIDDEN: ULONG = (0x3307 << 16) | PT_BOOLEAN;
const PR_FORM_DESIGNER_NAME_A: ULONG = (0x3308 << 16) | PT_STRING8;
const PR_FORM_DESIGNER_NAME_W: ULONG = (0x3308 << 16) | PT_UNICODE;
const PR_FORM_MESSAGE_BEHAVIOR: ULONG = (0x330A << 16) | PT_LONG;

const MAX_CFG_BYTES: usize = 512 * 1024;
const MAX_FORM_ITEMS: usize = 1024;

// ---------------------------------------------------------------------------
// Win64 LLP64 ABI layouts (mapiform.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct SMAPIFormPropEnumVal {
    psz_display_name: LPVOID,
    n_val: ULONG,
    _pad: ULONG,
}
const _: () = assert!(size_of::<SMAPIFormPropEnumVal>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct SMAPIFormProp {
    ul_flags: ULONG,
    n_prop_type: ULONG,
    nmid: MAPINAMEID,
    psz_display_name: LPVOID,
    n_special_type: ULONG,
    _pad0: ULONG,
    nmid_idx: MAPINAMEID,
    cfpev_available: ULONG,
    _pad1: ULONG,
    pfpev_available: *mut SMAPIFormPropEnumVal,
}
const _: () = assert!(size_of::<SMAPIFormProp>() == 88);
const _: () = assert!(offset_of!(SMAPIFormProp, nmid) == 8);
const _: () = assert!(offset_of!(SMAPIFormProp, psz_display_name) == 32);
const _: () = assert!(offset_of!(SMAPIFormProp, n_special_type) == 40);
const _: () = assert!(offset_of!(SMAPIFormProp, nmid_idx) == 48);
const _: () = assert!(offset_of!(SMAPIFormProp, cfpev_available) == 72);
const _: () = assert!(offset_of!(SMAPIFormProp, pfpev_available) == 80);

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct SMAPIVerb {
    l_verb: LONG,
    _pad0: ULONG,
    sz_verbname: LPVOID,
    fu_flags: DWORD,
    grf_attribs: DWORD,
    ul_flags: ULONG,
    _pad1: ULONG,
}
const _: () = assert!(size_of::<SMAPIVerb>() == 32);
const _: () = assert!(offset_of!(SMAPIVerb, sz_verbname) == 8);
const _: () = assert!(offset_of!(SMAPIVerb, fu_flags) == 16);
const _: () = assert!(offset_of!(SMAPIVerb, ul_flags) == 24);

// ---------------------------------------------------------------------------
// Owned local form records and process-local registry
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum FormNmidKey {
    Id(u32),
    Name(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FormPropDef {
    flags: u32,
    prop_type: u32,
    propset: Guid,
    nmid: FormNmidKey,
    display_name: String,
    special_type: u32,
}

impl FormPropDef {
    fn identity_key(&self) -> ([u8; 16], u32, FormNmidKey) {
        (self.propset.to_bytes(), self.prop_type, self.nmid.clone())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FormVerbDef {
    code: i32,
    name: String,
    fu_flags: u32,
    grf_attribs: u32,
    ul_flags: u32,
}

#[derive(Clone, Debug)]
struct FormRecord {
    message_class: String,
    display_name: String,
    comment: String,
    category: String,
    subcategory: String,
    version: String,
    contact_name: String,
    designer_name: String,
    clsid: Guid,
    hidden: bool,
    message_behavior: u32,
    handles_conflict: bool,
    verbs: Vec<FormVerbDef>,
    props: Vec<FormPropDef>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FormBucket {
    Local,
    Personal,
}

#[derive(Default)]
struct FormRegistry {
    local: BTreeMap<String, FormRecord>,
    personal: BTreeMap<String, FormRecord>,
}

impl FormRegistry {
    fn bucket(&self, which: FormBucket) -> &BTreeMap<String, FormRecord> {
        match which {
            FormBucket::Local => &self.local,
            FormBucket::Personal => &self.personal,
        }
    }

    fn bucket_mut(&mut self, which: FormBucket) -> &mut BTreeMap<String, FormRecord> {
        match which {
            FormBucket::Local => &mut self.local,
            FormBucket::Personal => &mut self.personal,
        }
    }
}

fn form_registry() -> &'static Mutex<FormRegistry> {
    static REG: OnceLock<Mutex<FormRegistry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(FormRegistry::default()))
}

// ---------------------------------------------------------------------------
// .cfg INI parser & serializer (Microsoft Learn Form Configuration Files)
// ---------------------------------------------------------------------------

fn parse_guid_braced(raw: &str) -> Option<Guid> {
    let s = raw.trim().trim_start_matches('{').trim_end_matches('}');
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() != 5
        || parts[0].len() != 8
        || parts[1].len() != 4
        || parts[2].len() != 4
        || parts[3].len() != 4
        || parts[4].len() != 12
    {
        return None;
    }
    let d1 = u32::from_str_radix(parts[0], 16).ok()?;
    let d2 = u16::from_str_radix(parts[1], 16).ok()?;
    let d3 = u16::from_str_radix(parts[2], 16).ok()?;
    let d4_hi = u16::from_str_radix(parts[3], 16).ok()?;
    let mut d4 = [0u8; 8];
    d4[0] = (d4_hi >> 8) as u8;
    d4[1] = (d4_hi & 0xFF) as u8;
    for i in 0..6 {
        d4[2 + i] = u8::from_str_radix(&parts[4][i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(Guid {
        d1,
        d2,
        d3,
        d4,
    })
}

fn format_guid_braced(g: &Guid) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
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

fn parse_u32_auto(s: &str) -> Option<u32> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        t.parse::<u32>().ok()
    }
}

fn parse_i32_auto(s: &str) -> Option<i32> {
    let t = s.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        i32::from_str_radix(hex, 16).ok()
    } else {
        t.parse::<i32>().ok()
    }
}

fn parse_cfg(text: &str) -> Result<FormRecord, HRESULT> {
    let mut sections: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut current = String::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if let Some(sec) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            current = sec.trim().to_ascii_lowercase();
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            sections
                .entry(current.clone())
                .or_default()
                .push((k.trim().to_string(), v.trim().to_string()));
        }
    }

    let desc = sections.get("description").ok_or(MAPI_E_INVALID_PARAMETER)?;
    let get_desc = |name: &str| -> Option<String> {
        desc.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
    };
    let message_class = get_desc("MessageClass").unwrap_or_default();
    if message_class.is_empty() || message_class.ends_with('.') || message_class.starts_with('.') {
        return Err(MAPI_E_INVALID_PARAMETER);
    }
    let display_name = get_desc("DisplayName").unwrap_or_else(|| message_class.clone());
    let comment = get_desc("Comment").unwrap_or_default();
    let category = get_desc("Category").unwrap_or_default();
    let subcategory = get_desc("Subcategory").unwrap_or_default();
    let version = get_desc("Version").unwrap_or_default();
    let contact_name = get_desc("Contact")
        .or_else(|| get_desc("ContactName"))
        .unwrap_or_default();
    let designer_name = get_desc("DesignerName").unwrap_or_default();
    let clsid = get_desc("Clsid")
        .and_then(|s| parse_guid_braced(&s))
        .unwrap_or(Guid::ZERO);
    let hidden = get_desc("Hidden")
        .and_then(|s| parse_u32_auto(&s))
        .unwrap_or(0)
        != 0;
    let message_behavior = get_desc("ComposeInFolder")
        .and_then(|s| parse_u32_auto(&s))
        .map(|v| if v != 0 { 1 } else { 0 })
        .unwrap_or(0);
    let handles_conflict = get_desc("ResolveConflict")
        .and_then(|s| parse_u32_auto(&s))
        .unwrap_or(0)
        != 0;

    let mut verbs = Vec::new();
    if let Some(verb_list) = sections.get("verbs") {
        for (_, verb_key) in verb_list {
            let sec_name = format!("verb.{}", verb_key.to_ascii_lowercase());
            if let Some(kvs) = sections.get(&sec_name) {
                let get = |n: &str| {
                    kvs.iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case(n))
                        .map(|(_, v)| v.as_str())
                };
                let name = get("DisplayName").unwrap_or(verb_key.as_str()).to_string();
                let code = get("Code").and_then(parse_i32_auto).unwrap_or(0);
                let fu_flags = get("Flags").and_then(parse_u32_auto).unwrap_or(0);
                let grf_attribs = get("Attribs").and_then(parse_u32_auto).unwrap_or(0);
                verbs.push(FormVerbDef {
                    code,
                    name,
                    fu_flags,
                    grf_attribs,
                    ul_flags: 0,
                });
            }
        }
    }

    let mut props = Vec::new();
    if let Some(prop_list) = sections.get("properties") {
        for (_, prop_key) in prop_list {
            let sec_name = format!("property.{}", prop_key.to_ascii_lowercase());
            if let Some(kvs) = sections.get(&sec_name) {
                let get = |n: &str| {
                    kvs.iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case(n))
                        .map(|(_, v)| v.as_str())
                };
                let prop_type = get("Type").and_then(parse_u32_auto).unwrap_or(PT_STRING8);
                let propset = get("NmidPropset")
                    .and_then(parse_guid_braced)
                    .unwrap_or(PS_PUBLIC_STRINGS);
                let nmid = if let Some(s) = get("NmidString") {
                    FormNmidKey::Name(s.to_string())
                } else {
                    let id = get("NmidInteger")
                        .and_then(parse_u32_auto)
                        .or_else(|| get("Tag").and_then(parse_u32_auto))
                        .unwrap_or(0);
                    FormNmidKey::Id(id)
                };
                let display_name = get("DisplayName").unwrap_or(prop_key.as_str()).to_string();
                let special_type = get("SpecialType")
                    .and_then(parse_u32_auto)
                    .unwrap_or(FPST_VANILLA);
                let flags = get("Flags").and_then(parse_u32_auto).unwrap_or(0);
                props.push(FormPropDef {
                    flags,
                    prop_type,
                    propset,
                    nmid,
                    display_name,
                    special_type,
                });
            }
        }
    }

    Ok(FormRecord {
        message_class,
        display_name,
        comment,
        category,
        subcategory,
        version,
        contact_name,
        designer_name,
        clsid,
        hidden,
        message_behavior,
        handles_conflict,
        verbs,
        props,
    })
}

fn serialize_cfg(rec: &FormRecord) -> String {
    let mut out = String::new();
    out.push_str("[Description]\r\n");
    out.push_str(&format!("MessageClass={}\r\n", rec.message_class));
    out.push_str(&format!("DisplayName={}\r\n", rec.display_name));
    if rec.clsid != Guid::ZERO {
        out.push_str(&format!("Clsid={}\r\n", format_guid_braced(&rec.clsid)));
    }
    if !rec.comment.is_empty() {
        out.push_str(&format!("Comment={}\r\n", rec.comment));
    }
    if !rec.category.is_empty() {
        out.push_str(&format!("Category={}\r\n", rec.category));
    }
    if !rec.subcategory.is_empty() {
        out.push_str(&format!("Subcategory={}\r\n", rec.subcategory));
    }
    if !rec.version.is_empty() {
        out.push_str(&format!("Version={}\r\n", rec.version));
    }
    if !rec.contact_name.is_empty() {
        out.push_str(&format!("Contact={}\r\n", rec.contact_name));
    }
    if !rec.designer_name.is_empty() {
        out.push_str(&format!("DesignerName={}\r\n", rec.designer_name));
    }
    if rec.hidden {
        out.push_str("Hidden=1\r\n");
    }
    if rec.message_behavior != 0 {
        out.push_str("ComposeInFolder=1\r\n");
    }
    if rec.handles_conflict {
        out.push_str("ResolveConflict=1\r\n");
    }
    if !rec.verbs.is_empty() {
        out.push_str("\r\n[Verbs]\r\n");
        for (i, _) in rec.verbs.iter().enumerate() {
            out.push_str(&format!("Verb{}={}\r\n", i + 1, i + 1));
        }
        for (i, verb) in rec.verbs.iter().enumerate() {
            out.push_str(&format!("\r\n[Verb.{}]\r\n", i + 1));
            out.push_str(&format!("DisplayName={}\r\n", verb.name));
            out.push_str(&format!("Code={}\r\n", verb.code));
            out.push_str(&format!("Flags={}\r\n", verb.fu_flags));
            out.push_str(&format!("Attribs={}\r\n", verb.grf_attribs));
        }
    }
    if !rec.props.is_empty() {
        out.push_str("\r\n[Properties]\r\n");
        for (i, _) in rec.props.iter().enumerate() {
            out.push_str(&format!("Property{}=P{}\r\n", i + 1, i + 1));
        }
        for (i, p) in rec.props.iter().enumerate() {
            out.push_str(&format!("\r\n[Property.P{}]\r\n", i + 1));
            out.push_str(&format!("Type={}\r\n", p.prop_type));
            out.push_str(&format!("NmidPropset={}\r\n", format_guid_braced(&p.propset)));
            match &p.nmid {
                FormNmidKey::Id(id) => out.push_str(&format!("NmidInteger={id}\r\n")),
                FormNmidKey::Name(name) => out.push_str(&format!("NmidString={name}\r\n")),
            }
            out.push_str(&format!("DisplayName={}\r\n", p.display_name));
            out.push_str(&format!("SpecialType={}\r\n", p.special_type));
        }
    }
    out
}

fn resolve_in_map(
    map: &BTreeMap<String, FormRecord>,
    msg_class: &str,
    exact: bool,
) -> Option<FormRecord> {
    let mut cur = msg_class.to_ascii_lowercase();
    loop {
        if let Some(rec) = map.get(&cur) {
            return Some(rec.clone());
        }
        if exact {
            return None;
        }
        let dot = cur.rfind('.')?;
        cur.truncate(dot);
        if cur.is_empty() {
            return None;
        }
    }
}

unsafe fn read_ansi_cstr(p: LPCSTR) -> Result<String, HRESULT> {
    if p.is_null() {
        return Err(MAPI_E_INVALID_PARAMETER);
    }
    let bytes = read_terminated_bytes::<1>(p as usize, 4096).map_err(|_| MAPI_E_INVALID_PARAMETER)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

unsafe fn read_tstr(p: LPVOID, unicode: bool) -> Result<String, HRESULT> {
    if p.is_null() {
        return Err(MAPI_E_INVALID_PARAMETER);
    }
    if unicode {
        let bytes = read_terminated_bytes::<2>(p as usize, 8192).map_err(|_| MAPI_E_INVALID_PARAMETER)?;
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        Ok(String::from_utf16_lossy(&units))
    } else {
        read_ansi_cstr(p.cast())
    }
}

unsafe fn alloc_tstr_more(buf: &mailbox::Buffer, s: &str, unicode: bool) -> Option<LPVOID> {
    if unicode {
        let w = strings::to_wide_z(s);
        let p = buf.more::<u16>(w.len())?;
        copy_bytes(w.as_ptr().cast(), p.cast(), w.len() * 2);
        Some(p.cast())
    } else {
        buf.text(s.as_bytes()).map(|p| p.cast())
    }
}

unsafe fn alloc_prop_array(props: &[FormPropDef], unicode: bool) -> Result<LPVOID, HRESULT> {
    let total_bytes = 8usize
        .checked_add(props.len().checked_mul(size_of::<SMAPIFormProp>()).ok_or(E_OUTOFMEMORY)?)
        .ok_or(E_OUTOFMEMORY)?;
    let Some(buf) = mailbox::Buffer::new::<u8>(total_bytes) else {
        return Err(E_OUTOFMEMORY);
    };
    ptr::write_unaligned(buf.0.cast::<ULONG>(), props.len() as ULONG);
    ptr::write_unaligned(buf.0.cast::<u8>().add(4).cast::<ULONG>(), 0);
    let arr = buf.0.cast::<u8>().add(8).cast::<SMAPIFormProp>();
    for (i, def) in props.iter().enumerate() {
        let Some(gptr) = buf.more::<Guid>(1) else {
            return Err(E_OUTOFMEMORY);
        };
        ptr::write_unaligned(gptr, def.propset);
        let (ul_kind, kind_raw) = match &def.nmid {
            FormNmidKey::Id(id) => (MNID_ID, *id as u64),
            FormNmidKey::Name(name) => {
                let w = strings::to_wide_z(name);
                let Some(wp) = buf.more::<u16>(w.len()) else {
                    return Err(E_OUTOFMEMORY);
                };
                copy_bytes(w.as_ptr().cast(), wp.cast(), w.len() * 2);
                (MNID_STRING, wp as usize as u64)
            }
        };
        let Some(disp) = alloc_tstr_more(&buf, &def.display_name, unicode) else {
            return Err(E_OUTOFMEMORY);
        };
        ptr::write_unaligned(
            arr.add(i),
            SMAPIFormProp {
                ul_flags: if unicode { def.flags | MAPI_UNICODE } else { def.flags & !MAPI_UNICODE },
                n_prop_type: def.prop_type,
                nmid: MAPINAMEID {
                    lpguid: gptr.cast::<GUID>(),
                    ulKind: ul_kind,
                    _pad: 0,
                    kind_raw,
                },
                psz_display_name: disp,
                n_special_type: def.special_type,
                _pad0: 0,
                nmid_idx: MAPINAMEID {
                    lpguid: ptr::null_mut(),
                    ulKind: 0,
                    _pad: 0,
                    kind_raw: 0,
                },
                cfpev_available: 0,
                _pad1: 0,
                pfpev_available: ptr::null_mut(),
            },
        );
    }
    let raw = buf.0;
    std::mem::forget(buf);
    Ok(raw)
}

unsafe fn alloc_verb_array(verbs: &[FormVerbDef], unicode: bool) -> Result<LPVOID, HRESULT> {
    let total_bytes = 8usize
        .checked_add(verbs.len().checked_mul(size_of::<SMAPIVerb>()).ok_or(E_OUTOFMEMORY)?)
        .ok_or(E_OUTOFMEMORY)?;
    let Some(buf) = mailbox::Buffer::new::<u8>(total_bytes) else {
        return Err(E_OUTOFMEMORY);
    };
    ptr::write_unaligned(buf.0.cast::<ULONG>(), verbs.len() as ULONG);
    ptr::write_unaligned(buf.0.cast::<u8>().add(4).cast::<ULONG>(), 0);
    let arr = buf.0.cast::<u8>().add(8).cast::<SMAPIVerb>();
    for (i, verb) in verbs.iter().enumerate() {
        let Some(name_ptr) = alloc_tstr_more(&buf, &verb.name, unicode) else {
            return Err(E_OUTOFMEMORY);
        };
        ptr::write_unaligned(
            arr.add(i),
            SMAPIVerb {
                l_verb: verb.code,
                _pad0: 0,
                sz_verbname: name_ptr,
                fu_flags: verb.fu_flags,
                grf_attribs: verb.grf_attribs,
                ul_flags: if unicode { verb.ul_flags | MAPI_UNICODE } else { verb.ul_flags & !MAPI_UNICODE },
                _pad1: 0,
            },
        );
    }
    let raw = buf.0;
    std::mem::forget(buf);
    Ok(raw)
}

unsafe fn capture_form_props_from_array(raw: LPVOID) -> Result<Vec<FormPropDef>, HRESULT> {
    if raw.is_null() || !validation::readable(raw as usize, 8) {
        return Err(MAPI_E_INVALID_PARAMETER);
    }
    let count = ptr::read_unaligned(raw.cast::<ULONG>()) as usize;
    if count > MAX_FORM_ITEMS {
        return Err(MAPI_E_INVALID_PARAMETER);
    }
    let total = 8usize
        .checked_add(count.checked_mul(size_of::<SMAPIFormProp>()).ok_or(MAPI_E_INVALID_PARAMETER)?)
        .ok_or(MAPI_E_INVALID_PARAMETER)?;
    if !validation::readable(raw as usize, total) {
        return Err(MAPI_E_INVALID_PARAMETER);
    }
    let arr = raw.cast::<u8>().add(8).cast::<SMAPIFormProp>();
    let mut out_props = Vec::with_capacity(count);
    for i in 0..count {
        let item = ptr::read_unaligned(arr.add(i));
        let propset = if !item.nmid.lpguid.is_null()
            && validation::readable(item.nmid.lpguid as usize, 16)
        {
            ptr::read_unaligned(item.nmid.lpguid.cast::<Guid>())
        } else {
            PS_PUBLIC_STRINGS
        };
        let nmid = match item.nmid.ulKind {
            MNID_ID => FormNmidKey::Id(item.nmid.kind_raw as u32),
            MNID_STRING => {
                let name = read_tstr(item.nmid.kind_raw as usize as LPVOID, true)
                    .unwrap_or_default();
                FormNmidKey::Name(name)
            }
            _ => FormNmidKey::Id(0),
        };
        let unicode = (item.ul_flags & MAPI_UNICODE) != 0;
        let display_name = if item.psz_display_name.is_null() {
            String::new()
        } else {
            read_tstr(item.psz_display_name, unicode).unwrap_or_default()
        };
        out_props.push(FormPropDef {
            flags: item.ul_flags & !MAPI_UNICODE,
            prop_type: item.n_prop_type,
            propset,
            nmid,
            display_name,
            special_type: item.n_special_type,
        });
    }
    Ok(out_props)
}

// ---------------------------------------------------------------------------
// IMAPIFormInfo COM object (mapiform.h, 19 slots: IUnknown + IMAPIProp + 5)
// ---------------------------------------------------------------------------

struct FormInfoInner {
    record: FormRecord,
    bucket: FormBucket,
}

impl Drop for FormInfoInner {
    fn drop(&mut self) {
        MAPI_OBJECT_COUNT.fetch_sub(1, Ordering::Relaxed);
    }
}

type InfoThis = *mut ComObj<FormInfoInner>;

impl FormRecord {
    fn all_prop_tags(&self, unicode: bool) -> Vec<ULONG> {
        let mut tags = vec![
            if unicode { PR_MESSAGE_CLASS_W } else { PR_MESSAGE_CLASS_A },
            if unicode { PR_DISPLAY_NAME_W } else { PR_DISPLAY_NAME_A },
            PR_FORM_CLSID,
            PR_FORM_HIDDEN,
            PR_FORM_MESSAGE_BEHAVIOR,
        ];
        if !self.comment.is_empty() {
            tags.push(if unicode { PR_COMMENT_W } else { PR_COMMENT_A });
        }
        if !self.version.is_empty() {
            tags.push(if unicode { PR_FORM_VERSION_W } else { PR_FORM_VERSION_A });
        }
        if !self.contact_name.is_empty() {
            tags.push(if unicode { PR_FORM_CONTACT_NAME_W } else { PR_FORM_CONTACT_NAME_A });
        }
        if !self.category.is_empty() {
            tags.push(if unicode { PR_FORM_CATEGORY_W } else { PR_FORM_CATEGORY_A });
        }
        if !self.subcategory.is_empty() {
            tags.push(if unicode { PR_FORM_CATEGORY_SUB_W } else { PR_FORM_CATEGORY_SUB_A });
        }
        if !self.designer_name.is_empty() {
            tags.push(if unicode { PR_FORM_DESIGNER_NAME_W } else { PR_FORM_DESIGNER_NAME_A });
        }
        tags
    }

    unsafe fn fill_prop(
        &self,
        req_tag: ULONG,
        unicode: bool,
        buf: &mailbox::Buffer,
    ) -> Result<Option<SPropValue>, HRESULT> {
        let id = prop_id(req_tag);
        let req_ty = prop_type(req_tag);
        let want_wide = req_ty == PT_UNICODE || (req_ty == PT_UNSPECIFIED && unicode);
        let string_prop = |base_id: ULONG, text: &str| -> Result<Option<SPropValue>, HRESULT> {
            if req_ty != PT_UNSPECIFIED && req_ty != PT_STRING8 && req_ty != PT_UNICODE {
                return Ok(None);
            }
            let tag = (base_id << 16) | if want_wide { PT_UNICODE } else { PT_STRING8 };
            let Some(p) = alloc_tstr_more(buf, text, want_wide) else {
                return Err(E_OUTOFMEMORY);
            };
            let mut val = SPropValue {
                ulPropTag: tag,
                dwAlignPad: 0,
                value: [0u8; 16],
            };
            val.set_ptr0(p);
            Ok(Some(val))
        };
        match id {
            0x001A => string_prop(0x001A, &self.message_class),
            0x3001 => string_prop(0x3001, &self.display_name),
            0x3004 if !self.comment.is_empty() => string_prop(0x3004, &self.comment),
            0x3301 if !self.version.is_empty() => string_prop(0x3301, &self.version),
            0x3303 if !self.contact_name.is_empty() => string_prop(0x3303, &self.contact_name),
            0x3304 if !self.category.is_empty() => string_prop(0x3304, &self.category),
            0x3305 if !self.subcategory.is_empty() => string_prop(0x3305, &self.subcategory),
            0x3308 if !self.designer_name.is_empty() => string_prop(0x3308, &self.designer_name),
            0x3302 if req_ty == PT_UNSPECIFIED || req_ty == PT_CLSID => {
                let Some(gp) = buf.more::<Guid>(1) else {
                    return Err(E_OUTOFMEMORY);
                };
                ptr::write_unaligned(gp, self.clsid);
                let mut val = SPropValue {
                    ulPropTag: PR_FORM_CLSID,
                    dwAlignPad: 0,
                    value: [0u8; 16],
                };
                val.set_ptr0(gp.cast());
                Ok(Some(val))
            }
            0x3307 if req_ty == PT_UNSPECIFIED || req_ty == PT_BOOLEAN => {
                let mut val = SPropValue {
                    ulPropTag: PR_FORM_HIDDEN,
                    dwAlignPad: 0,
                    value: [0u8; 16],
                };
                let b: u16 = if self.hidden { 1 } else { 0 };
                val.value[0..2].copy_from_slice(&b.to_le_bytes());
                Ok(Some(val))
            }
            0x330A if req_ty == PT_UNSPECIFIED || req_ty == PT_LONG => {
                let mut val = SPropValue {
                    ulPropTag: PR_FORM_MESSAGE_BEHAVIOR,
                    dwAlignPad: 0,
                    value: [0u8; 16],
                };
                val.value[0..4].copy_from_slice(&self.message_behavior.to_le_bytes());
                Ok(Some(val))
            }
            _ => Ok(None),
        }
    }
}

unsafe extern "win64" fn info_query_interface(
    this: InfoThis,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !out(ppv) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() || !mailbox::readable(riid) {
        return E_INVALIDARG;
    }
    let id = ptr::read_unaligned(riid);
    if id == IID_IUnknown || id == IID_IMAPIProp || id == IID_IMAPIFORMINFO {
        ComObj::add_ref(this);
        ptr::write_unaligned(ppv, this.cast());
        return S_OK;
    }
    MAPI_E_INTERFACE_NOT_SUPPORTED
}

unsafe extern "win64" fn info_add_ref(this: InfoThis) -> ULONG {
    ComObj::add_ref(this)
}

unsafe extern "win64" fn info_release(this: InfoThis) -> ULONG {
    ComObj::release(this)
}

unsafe extern "win64" fn info_get_last_error(
    this: InfoThis,
    _h_res: HRESULT,
    ul_flags: ULONG,
    lpp_err: *mut LPVOID,
) -> HRESULT {
    if this.is_null() || !out(lpp_err) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lpp_err);
    if (ul_flags & !MAPI_UNICODE) != 0 {
        return MAPI_E_UNKNOWN_FLAGS;
    }
    S_OK
}

unsafe extern "win64" fn info_save_changes(_this: InfoThis, _ul_flags: ULONG) -> HRESULT {
    MAPI_E_NO_ACCESS
}

unsafe extern "win64" fn info_get_props(
    this: InfoThis,
    lp_tags: *const SPropTagArray,
    ul_flags: ULONG,
    lpc_values: *mut ULONG,
    lpp_props: *mut *mut SPropValue,
) -> HRESULT {
    if this.is_null() || !out(lpc_values) || !out(lpp_props) {
        return MAPI_E_INVALID_PARAMETER;
    }
    ptr::write_unaligned(lpc_values, 0);
    write_null_out(lpp_props);
    if (ul_flags & !MAPI_UNICODE) != 0 {
        return MAPI_E_UNKNOWN_FLAGS;
    }
    let unicode = (ul_flags & MAPI_UNICODE) != 0;
    let rec = &(*this).inner.record;
    let requested = if lp_tags.is_null() {
        rec.all_prop_tags(unicode)
    } else {
        match v::tags(lp_tags) {
            Ok(t) => t,
            Err(hr) => return hr,
        }
    };
    if requested.is_empty() {
        return S_OK;
    }
    let Some(buf) = mailbox::Buffer::new::<SPropValue>(requested.len()) else {
        return E_OUTOFMEMORY;
    };
    let arr = buf.0.cast::<SPropValue>();
    let mut hr = S_OK;
    for (i, tag) in requested.iter().copied().enumerate() {
        match rec.fill_prop(tag, unicode, &buf) {
            Ok(Some(val)) => ptr::write_unaligned(arr.add(i), val),
            Ok(None) => {
                hr = MAPI_W_ERRORS_RETURNED;
                let mut err_val = SPropValue {
                    ulPropTag: change_prop_type(tag, PT_ERROR),
                    dwAlignPad: 0,
                    value: [0u8; 16],
                };
                err_val.value[0..4].copy_from_slice(&(MAPI_E_NOT_FOUND as u32).to_le_bytes());
                ptr::write_unaligned(arr.add(i), err_val);
            }
            Err(e) => return e,
        }
    }
    ptr::write_unaligned(lpc_values, requested.len() as ULONG);
    buf.publish(lpp_props);
    hr
}

unsafe extern "win64" fn info_get_prop_list(
    this: InfoThis,
    ul_flags: ULONG,
    lpp_tags: *mut *mut SPropTagArray,
) -> HRESULT {
    if this.is_null() || !out(lpp_tags) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lpp_tags);
    if (ul_flags & !MAPI_UNICODE) != 0 {
        return MAPI_E_UNKNOWN_FLAGS;
    }
    let tags = (*this).inner.record.all_prop_tags((ul_flags & MAPI_UNICODE) != 0);
    let Some(buf) = mailbox::Buffer::new::<ULONG>(1 + tags.len()) else {
        return E_OUTOFMEMORY;
    };
    let dst = buf.0.cast::<ULONG>();
    ptr::write_unaligned(dst, tags.len() as ULONG);
    for (i, t) in tags.iter().copied().enumerate() {
        ptr::write_unaligned(dst.add(1 + i), t);
    }
    buf.publish(lpp_tags);
    S_OK
}

unsafe extern "win64" fn info_open_property(
    _this: InfoThis,
    _tag: ULONG,
    _iid: *const Guid,
    _opts: ULONG,
    _flags: ULONG,
    lpp_unk: *mut LPVOID,
) -> HRESULT {
    if out(lpp_unk) {
        write_null_out(lpp_unk);
    }
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn info_set_props(
    _this: InfoThis,
    _c_values: ULONG,
    _lp_props: *const SPropValue,
    lpp_probs: *mut *mut SPropProblemArray,
) -> HRESULT {
    if !lpp_probs.is_null() && out(lpp_probs) {
        write_null_out(lpp_probs);
    }
    MAPI_E_NO_ACCESS
}

unsafe extern "win64" fn info_delete_props(
    _this: InfoThis,
    _lp_tags: *const SPropTagArray,
    lpp_probs: *mut *mut SPropProblemArray,
) -> HRESULT {
    if !lpp_probs.is_null() && out(lpp_probs) {
        write_null_out(lpp_probs);
    }
    MAPI_E_NO_ACCESS
}

unsafe extern "win64" fn info_copy_to(
    _this: InfoThis,
    _ciid: ULONG,
    _rgiid: *const Guid,
    _excl: *const SPropTagArray,
    _ui: ULONG_PTR,
    _progress: LPVOID,
    _iface: *const Guid,
    _dst: LPVOID,
    _flags: ULONG,
    lpp_probs: *mut *mut SPropProblemArray,
) -> HRESULT {
    if !lpp_probs.is_null() && out(lpp_probs) {
        write_null_out(lpp_probs);
    }
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn info_copy_props(
    _this: InfoThis,
    _incl: *const SPropTagArray,
    _ui: ULONG_PTR,
    _progress: LPVOID,
    _iface: *const Guid,
    _dst: LPVOID,
    _flags: ULONG,
    lpp_probs: *mut *mut SPropProblemArray,
) -> HRESULT {
    if !lpp_probs.is_null() && out(lpp_probs) {
        write_null_out(lpp_probs);
    }
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn info_get_names_from_ids(
    _this: InfoThis,
    _lpp_tags: *mut *mut SPropTagArray,
    _guid: *const Guid,
    _flags: ULONG,
    lpc_names: *mut ULONG,
    lppp_names: *mut LPVOID,
) -> HRESULT {
    if !lpc_names.is_null() && out(lpc_names) {
        ptr::write_unaligned(lpc_names, 0);
    }
    if !lppp_names.is_null() && out(lppp_names) {
        write_null_out(lppp_names);
    }
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn info_get_ids_from_names(
    _this: InfoThis,
    _c_names: ULONG,
    _lpp_names: LPVOID,
    _flags: ULONG,
    lpp_tags: *mut *mut SPropTagArray,
) -> HRESULT {
    if !lpp_tags.is_null() && out(lpp_tags) {
        write_null_out(lpp_tags);
    }
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn info_calc_form_prop_set(
    this: InfoThis,
    ul_flags: ULONG,
    pp_props: *mut LPVOID,
) -> HRESULT {
    if this.is_null() || !out(pp_props) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(pp_props);
    if (ul_flags & !MAPI_UNICODE) != 0 {
        return MAPI_E_UNKNOWN_FLAGS;
    }
    match alloc_prop_array(&(*this).inner.record.props, (ul_flags & MAPI_UNICODE) != 0) {
        Ok(p) => {
            ptr::write_unaligned(pp_props, p);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn info_calc_verb_set(
    this: InfoThis,
    ul_flags: ULONG,
    pp_verbs: *mut LPVOID,
) -> HRESULT {
    if this.is_null() || !out(pp_verbs) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(pp_verbs);
    if (ul_flags & !MAPI_UNICODE) != 0 {
        return MAPI_E_UNKNOWN_FLAGS;
    }
    match alloc_verb_array(&(*this).inner.record.verbs, (ul_flags & MAPI_UNICODE) != 0) {
        Ok(p) => {
            ptr::write_unaligned(pp_verbs, p);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn info_make_icon_from_binary(
    _this: InfoThis,
    _prop_id: ULONG,
    ph_icon: *mut LPVOID,
) -> HRESULT {
    if !ph_icon.is_null() && out(ph_icon) {
        write_null_out(ph_icon);
    }
    MAPI_E_NOT_FOUND
}

unsafe extern "win64" fn info_save_form(this: InfoThis, sz_filename: LPCSTR) -> HRESULT {
    if this.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    let win_path = match read_ansi_cstr(sz_filename) {
        Ok(s) if !s.is_empty() => s,
        _ => return MAPI_E_INVALID_PARAMETER,
    };
    let Some(host_path) = crate::path::to_host(&win_path) else {
        return MAPI_E_NO_ACCESS;
    };
    let content = serialize_cfg(&(*this).inner.record);
    std::fs::write(&host_path, content.as_bytes()).map_or(MAPI_E_CALL_FAILED, |_| S_OK)
}

unsafe extern "win64" fn info_open_form_container(
    this: InfoThis,
    pp_fcnt: *mut LPVOID,
) -> HRESULT {
    if this.is_null() || !out(pp_fcnt) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(pp_fcnt);
    let obj = create_form_container((*this).inner.bucket);
    ptr::write_unaligned(pp_fcnt, obj);
    S_OK
}

fn form_info_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 19]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            info_query_interface as *const () as usize,
            info_add_ref as *const () as usize,
            info_release as *const () as usize,
            info_get_last_error as *const () as usize,
            info_save_changes as *const () as usize,
            info_get_props as *const () as usize,
            info_get_prop_list as *const () as usize,
            info_open_property as *const () as usize,
            info_set_props as *const () as usize,
            info_delete_props as *const () as usize,
            info_copy_to as *const () as usize,
            info_copy_props as *const () as usize,
            info_get_names_from_ids as *const () as usize,
            info_get_ids_from_names as *const () as usize,
            info_calc_form_prop_set as *const () as usize,
            info_calc_verb_set as *const () as usize,
            info_make_icon_from_binary as *const () as usize,
            info_save_form as *const () as usize,
            info_open_form_container as *const () as usize,
        ]
    })
}

fn create_form_info(record: FormRecord, bucket: FormBucket) -> LPVOID {
    MAPI_OBJECT_COUNT.fetch_add(1, Ordering::Relaxed);
    ComObj::new(form_info_vtbl(), FormInfoInner { record, bucket }).cast()
}

// ---------------------------------------------------------------------------
// IMAPIFormContainer COM object (mapiform.h, 10 slots)
// ---------------------------------------------------------------------------

struct FormContainerInner {
    bucket: FormBucket,
}

impl Drop for FormContainerInner {
    fn drop(&mut self) {
        MAPI_OBJECT_COUNT.fetch_sub(1, Ordering::Relaxed);
    }
}

type ContThis = *mut ComObj<FormContainerInner>;

unsafe extern "win64" fn cont_query_interface(
    this: ContThis,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !out(ppv) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() || !mailbox::readable(riid) {
        return E_INVALIDARG;
    }
    let id = ptr::read_unaligned(riid);
    if id == IID_IUnknown || id == IID_IMAPIFORMCONTAINER {
        ComObj::add_ref(this);
        ptr::write_unaligned(ppv, this.cast());
        return S_OK;
    }
    MAPI_E_INTERFACE_NOT_SUPPORTED
}

unsafe extern "win64" fn cont_add_ref(this: ContThis) -> ULONG {
    ComObj::add_ref(this)
}

unsafe extern "win64" fn cont_release(this: ContThis) -> ULONG {
    ComObj::release(this)
}

unsafe extern "win64" fn cont_get_last_error(
    this: ContThis,
    _h_res: HRESULT,
    ul_flags: ULONG,
    lpp_err: *mut LPVOID,
) -> HRESULT {
    if this.is_null() || !out(lpp_err) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lpp_err);
    if (ul_flags & !MAPI_UNICODE) != 0 {
        return MAPI_E_UNKNOWN_FLAGS;
    }
    S_OK
}

unsafe extern "win64" fn cont_install_form(
    this: ContThis,
    _ui_param: ULONG,
    ul_flags: ULONG,
    sz_cfg_path: LPVOID,
) -> HRESULT {
    if this.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    let known = MAPI_UNICODE | MAPIFORM_INSTALL_DIALOG | MAPIFORM_INSTALL_OVERWRITEONCONFLICT;
    if (ul_flags & !known) != 0 {
        return MAPI_E_UNKNOWN_FLAGS;
    }
    if (ul_flags & MAPIFORM_INSTALL_DIALOG) != 0 && sz_cfg_path.is_null() {
        return MAPI_E_NO_SUPPORT;
    }
    let win_path = match read_tstr(sz_cfg_path, (ul_flags & MAPI_UNICODE) != 0) {
        Ok(s) if !s.is_empty() => s,
        _ => return MAPI_E_INVALID_PARAMETER,
    };
    let Some(host_path) = crate::path::to_host(&win_path) else {
        return MAPI_E_NOT_FOUND;
    };
    let bytes = match std::fs::read(&host_path) {
        Ok(b) if b.len() <= MAX_CFG_BYTES => b,
        Ok(_) => return E_OUTOFMEMORY,
        Err(_) => return MAPI_E_NOT_FOUND,
    };
    let text = String::from_utf8_lossy(&bytes);
    let record = match parse_cfg(&text) {
        Ok(r) => r,
        Err(hr) => return hr,
    };
    let key = record.message_class.to_ascii_lowercase();
    let overwrite = (ul_flags & MAPIFORM_INSTALL_OVERWRITEONCONFLICT) != 0;
    let mut reg = form_registry().lock().unwrap_or_else(|e| e.into_inner());
    let map = reg.bucket_mut((*this).inner.bucket);
    if map.contains_key(&key) && !overwrite {
        return MAPI_E_COLLISION;
    }
    map.insert(key, record);
    S_OK
}

unsafe extern "win64" fn cont_remove_form(this: ContThis, sz_msg_class: LPCSTR) -> HRESULT {
    if this.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    let class_name = match read_ansi_cstr(sz_msg_class) {
        Ok(s) if !s.is_empty() => s,
        _ => return MAPI_E_INVALID_PARAMETER,
    };
    let mut reg = form_registry().lock().unwrap_or_else(|e| e.into_inner());
    let removed = reg
        .bucket_mut((*this).inner.bucket)
        .remove(&class_name.to_ascii_lowercase());
    if removed.is_some() {
        S_OK
    } else {
        MAPI_E_NOT_FOUND
    }
}

unsafe extern "win64" fn cont_resolve_message_class(
    this: ContThis,
    sz_msg_class: LPCSTR,
    ul_flags: ULONG,
    pp_form_info: *mut LPVOID,
) -> HRESULT {
    if this.is_null() || !out(pp_form_info) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(pp_form_info);
    if (ul_flags & !MAPIFORM_EXACTMATCH) != 0 {
        return MAPI_E_UNKNOWN_FLAGS;
    }
    let class_name = match read_ansi_cstr(sz_msg_class) {
        Ok(s) if !s.is_empty() && !s.ends_with('.') => s,
        _ => return MAPI_E_INVALID_PARAMETER,
    };
    let exact = (ul_flags & MAPIFORM_EXACTMATCH) != 0;
    let bucket = (*this).inner.bucket;
    let found = {
        let reg = form_registry().lock().unwrap_or_else(|e| e.into_inner());
        resolve_in_map(reg.bucket(bucket), &class_name, exact)
    };
    match found {
        Some(rec) => {
            ptr::write_unaligned(pp_form_info, create_form_info(rec, bucket));
            S_OK
        }
        None => MAPI_E_NOT_FOUND,
    }
}

unsafe fn resolve_multiple_classes(
    msg_classes: *const u8,
    ul_flags: ULONG,
    pp_array: *mut LPVOID,
    resolver: impl Fn(&str, bool) -> Option<(FormRecord, FormBucket)>,
) -> HRESULT {
    if !out(pp_array) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(pp_array);
    if (ul_flags & !MAPIFORM_EXACTMATCH) != 0 {
        return MAPI_E_UNKNOWN_FLAGS;
    }
    if msg_classes.is_null() || !validation::readable(msg_classes as usize, 8) {
        return MAPI_E_INVALID_PARAMETER;
    }
    let count = ptr::read_unaligned(msg_classes.cast::<ULONG>()) as usize;
    if count > MAX_FORM_ITEMS
        || !validation::readable(msg_classes as usize, 8 + count * size_of::<LPCSTR>())
    {
        return MAPI_E_INVALID_PARAMETER;
    }
    let ptrs = msg_classes.add(8).cast::<LPCSTR>();
    let mut names = Vec::with_capacity(count);
    for i in 0..count {
        let p = ptr::read_unaligned(ptrs.add(i));
        let Ok(s) = read_ansi_cstr(p) else {
            return MAPI_E_INVALID_PARAMETER;
        };
        if s.is_empty() || s.ends_with('.') {
            return MAPI_E_INVALID_PARAMETER;
        }
        names.push(s);
    }
    let total_bytes = 8usize + count * size_of::<LPVOID>();
    let Some(buf) = mailbox::Buffer::new::<u8>(total_bytes) else {
        return E_OUTOFMEMORY;
    };
    ptr::write_unaligned(buf.0.cast::<ULONG>(), count as ULONG);
    ptr::write_unaligned(buf.0.cast::<u8>().add(4).cast::<ULONG>(), 0);
    let out_slots = buf.0.cast::<u8>().add(8).cast::<LPVOID>();
    let exact = (ul_flags & MAPIFORM_EXACTMATCH) != 0;
    let mut any_missing = false;
    for (i, name) in names.iter().enumerate() {
        if let Some((rec, bucket)) = resolver(name, exact) {
            ptr::write_unaligned(out_slots.add(i), create_form_info(rec, bucket));
        } else {
            ptr::write_unaligned(out_slots.add(i), ptr::null_mut());
            any_missing = true;
        }
    }
    buf.publish(pp_array);
    if any_missing {
        MAPI_W_ERRORS_RETURNED
    } else {
        S_OK
    }
}

unsafe extern "win64" fn cont_resolve_multiple(
    this: ContThis,
    p_msg_classes: *const u8,
    ul_flags: ULONG,
    pp_array: *mut LPVOID,
) -> HRESULT {
    if this.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    let bucket = (*this).inner.bucket;
    resolve_multiple_classes(p_msg_classes, ul_flags, pp_array, |name, exact| {
        let reg = form_registry().lock().unwrap_or_else(|e| e.into_inner());
        resolve_in_map(reg.bucket(bucket), name, exact).map(|r| (r, bucket))
    })
}

unsafe extern "win64" fn cont_calc_form_prop_set(
    this: ContThis,
    ul_flags: ULONG,
    pp_results: *mut LPVOID,
) -> HRESULT {
    if this.is_null() || !out(pp_results) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(pp_results);
    if (ul_flags & !MAPI_UNICODE) != 0 {
        return MAPI_E_UNKNOWN_FLAGS;
    }
    let bucket = (*this).inner.bucket;
    let mut combined: Vec<FormPropDef> = Vec::new();
    {
        let reg = form_registry().lock().unwrap_or_else(|e| e.into_inner());
        for rec in reg.bucket(bucket).values() {
            for p in &rec.props {
                let k = p.identity_key();
                if !combined.iter().any(|e| e.identity_key() == k) {
                    combined.push(p.clone());
                }
            }
        }
    }
    match alloc_prop_array(&combined, (ul_flags & MAPI_UNICODE) != 0) {
        Ok(p) => {
            ptr::write_unaligned(pp_results, p);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn cont_get_display(
    this: ContThis,
    ul_flags: ULONG,
    psz_display: *mut LPVOID,
) -> HRESULT {
    if this.is_null() || !out(psz_display) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(psz_display);
    if (ul_flags & !MAPI_UNICODE) != 0 {
        return MAPI_E_UNKNOWN_FLAGS;
    }
    let label = match (*this).inner.bucket {
        FormBucket::Local => "Local Forms",
        FormBucket::Personal => "Personal Forms",
    };
    if (ul_flags & MAPI_UNICODE) != 0 {
        let w = strings::to_wide_z(label);
        let Some(buf) = mailbox::Buffer::new::<u16>(w.len()) else {
            return E_OUTOFMEMORY;
        };
        copy_bytes(w.as_ptr().cast(), buf.0.cast(), w.len() * 2);
        buf.publish(psz_display);
    } else {
        let bytes = label.as_bytes();
        let Some(buf) = mailbox::Buffer::new::<u8>(bytes.len() + 1) else {
            return E_OUTOFMEMORY;
        };
        copy_bytes(bytes.as_ptr(), buf.0.cast(), bytes.len());
        buf.publish(psz_display);
    }
    S_OK
}

fn form_container_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cont_query_interface as *const () as usize,
            cont_add_ref as *const () as usize,
            cont_release as *const () as usize,
            cont_get_last_error as *const () as usize,
            cont_install_form as *const () as usize,
            cont_remove_form as *const () as usize,
            cont_resolve_message_class as *const () as usize,
            cont_resolve_multiple as *const () as usize,
            cont_calc_form_prop_set as *const () as usize,
            cont_get_display as *const () as usize,
        ]
    })
}

fn create_form_container(bucket: FormBucket) -> LPVOID {
    MAPI_OBJECT_COUNT.fetch_add(1, Ordering::Relaxed);
    ComObj::new(form_container_vtbl(), FormContainerInner { bucket }).cast()
}

// ---------------------------------------------------------------------------
// IMAPIFormMgr COM object (mapiform.h, 15 slots)
// ---------------------------------------------------------------------------

struct FormMgrInner {
    _session: Option<ComPtr>,
}

impl Drop for FormMgrInner {
    fn drop(&mut self) {
        MAPI_OBJECT_COUNT.fetch_sub(1, Ordering::Relaxed);
    }
}

type MgrThis = *mut ComObj<FormMgrInner>;

unsafe extern "win64" fn mgr_query_interface(
    this: MgrThis,
    riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !out(ppv) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() || !mailbox::readable(riid) {
        return E_INVALIDARG;
    }
    let id = ptr::read_unaligned(riid);
    if id == IID_IUnknown || id == IID_IMAPIFORMMGR {
        ComObj::add_ref(this);
        ptr::write_unaligned(ppv, this.cast());
        return S_OK;
    }
    MAPI_E_INTERFACE_NOT_SUPPORTED
}

unsafe extern "win64" fn mgr_add_ref(this: MgrThis) -> ULONG {
    ComObj::add_ref(this)
}

unsafe extern "win64" fn mgr_release(this: MgrThis) -> ULONG {
    ComObj::release(this)
}

unsafe extern "win64" fn mgr_get_last_error(
    this: MgrThis,
    _h_res: HRESULT,
    ul_flags: ULONG,
    lpp_err: *mut LPVOID,
) -> HRESULT {
    if this.is_null() || !out(lpp_err) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lpp_err);
    if (ul_flags & !MAPI_UNICODE) != 0 {
        return MAPI_E_UNKNOWN_FLAGS;
    }
    S_OK
}

unsafe extern "win64" fn mgr_load_form(
    _this: MgrThis,
    _ui_param: ULONG,
    _ul_flags: ULONG,
    _msg_class: LPCSTR,
    _msg_status: ULONG,
    _msg_flags: ULONG,
    _folder: LPVOID,
    _site: LPVOID,
    _msg: LPVOID,
    _view_ctx: LPVOID,
    _riid: *const Guid,
    ppv_obj: *mut LPVOID,
) -> HRESULT {
    if !ppv_obj.is_null() && out(ppv_obj) {
        write_null_out(ppv_obj);
    }
    MAPI_E_NO_SUPPORT
}

fn resolve_across_registries(name: &str, exact: bool) -> Option<(FormRecord, FormBucket)> {
    let reg = form_registry().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = resolve_in_map(&reg.personal, name, exact) {
        return Some((r, FormBucket::Personal));
    }
    resolve_in_map(&reg.local, name, exact).map(|r| (r, FormBucket::Local))
}

unsafe extern "win64" fn mgr_resolve_message_class(
    this: MgrThis,
    sz_msg_class: LPCSTR,
    ul_flags: ULONG,
    _p_folder_focus: LPVOID,
    pp_result: *mut LPVOID,
) -> HRESULT {
    if this.is_null() || !out(pp_result) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(pp_result);
    if (ul_flags & !MAPIFORM_EXACTMATCH) != 0 {
        return MAPI_E_UNKNOWN_FLAGS;
    }
    let class_name = match read_ansi_cstr(sz_msg_class) {
        Ok(s) if !s.is_empty() && !s.ends_with('.') => s,
        _ => return MAPI_E_INVALID_PARAMETER,
    };
    let exact = (ul_flags & MAPIFORM_EXACTMATCH) != 0;
    match resolve_across_registries(&class_name, exact) {
        Some((rec, bucket)) => {
            ptr::write_unaligned(pp_result, create_form_info(rec, bucket));
            S_OK
        }
        None => MAPI_E_NOT_FOUND,
    }
}

unsafe extern "win64" fn mgr_resolve_multiple(
    this: MgrThis,
    p_msg_classes: *const u8,
    ul_flags: ULONG,
    _p_folder_focus: LPVOID,
    pp_array: *mut LPVOID,
) -> HRESULT {
    if this.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    resolve_multiple_classes(p_msg_classes, ul_flags, pp_array, resolve_across_registries)
}

unsafe extern "win64" fn mgr_calc_form_prop_set(
    this: MgrThis,
    p_form_info_array: *const u8,
    ul_flags: ULONG,
    pp_results: *mut LPVOID,
) -> HRESULT {
    if this.is_null() || !out(pp_results) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(pp_results);
    let mode = ul_flags & !MAPI_UNICODE;
    if mode != FORMPROPSET_UNION && mode != FORMPROPSET_INTERSECTION {
        return MAPI_E_UNKNOWN_FLAGS;
    }
    if p_form_info_array.is_null() || !validation::readable(p_form_info_array as usize, 8) {
        return MAPI_E_INVALID_PARAMETER;
    }
    let count = ptr::read_unaligned(p_form_info_array.cast::<ULONG>()) as usize;
    if count > MAX_FORM_ITEMS
        || !validation::readable(p_form_info_array as usize, 8 + count * size_of::<LPVOID>())
    {
        return MAPI_E_INVALID_PARAMETER;
    }
    let slots = p_form_info_array.add(8).cast::<LPVOID>();
    let mut per_form: Vec<Vec<FormPropDef>> = Vec::with_capacity(count);
    for i in 0..count {
        let form = ptr::read_unaligned(slots.add(i));
        if form.is_null() {
            continue;
        }
        let mut raw_arr: LPVOID = ptr::null_mut();
        // IMAPIFormInfo::CalcFormPropSet is vtable slot 14.
        if let Err(hr) = v::call(
            form,
            14,
            &[(ul_flags & MAPI_UNICODE) as u64, ptr::addr_of_mut!(raw_arr) as u64],
        ) {
            return hr;
        }
        let parsed = capture_form_props_from_array(raw_arr);
        MAPIFreeBuffer(raw_arr);
        per_form.push(match parsed {
            Ok(v) => v,
            Err(hr) => return hr,
        });
    }

    let mut result: Vec<FormPropDef> = Vec::new();
    if mode == FORMPROPSET_UNION {
        for list in &per_form {
            for p in list {
                let k = p.identity_key();
                if !result.iter().any(|e| e.identity_key() == k) {
                    result.push(p.clone());
                }
            }
        }
    } else if let Some((first, rest)) = per_form.split_first() {
        for p in first {
            let k = p.identity_key();
            if !result.iter().any(|e| e.identity_key() == k)
                && rest
                    .iter()
                    .all(|other| other.iter().any(|o| o.identity_key() == k))
            {
                result.push(p.clone());
            }
        }
    }

    match alloc_prop_array(&result, (ul_flags & MAPI_UNICODE) != 0) {
        Ok(p) => {
            ptr::write_unaligned(pp_results, p);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn mgr_create_form(
    _this: MgrThis,
    _ui_param: ULONG,
    _ul_flags: ULONG,
    _form_info: LPVOID,
    _riid: *const Guid,
    ppv_obj: *mut LPVOID,
) -> HRESULT {
    if !ppv_obj.is_null() && out(ppv_obj) {
        write_null_out(ppv_obj);
    }
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn mgr_select_form(
    _this: MgrThis,
    _ui_param: ULONG,
    _ul_flags: ULONG,
    _psz_title: LPVOID,
    _pfld: LPVOID,
    pp_info: *mut LPVOID,
) -> HRESULT {
    if !pp_info.is_null() && out(pp_info) {
        write_null_out(pp_info);
    }
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn mgr_select_multiple_forms(
    _this: MgrThis,
    _ui_param: ULONG,
    _ul_flags: ULONG,
    _psz_title: LPVOID,
    _pfld: LPVOID,
    _p_in: LPVOID,
    pp_out: *mut LPVOID,
) -> HRESULT {
    if !pp_out.is_null() && out(pp_out) {
        write_null_out(pp_out);
    }
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn mgr_select_form_container(
    _this: MgrThis,
    _ui_param: ULONG,
    _ul_flags: ULONG,
    pp_fcnt: *mut LPVOID,
) -> HRESULT {
    if !pp_fcnt.is_null() && out(pp_fcnt) {
        write_null_out(pp_fcnt);
    }
    MAPI_E_NO_SUPPORT
}

unsafe extern "win64" fn mgr_open_form_container(
    this: MgrThis,
    hfrmreg: ULONG,
    lpunk: LPVOID,
    lpp_fcnt: *mut LPVOID,
) -> HRESULT {
    if this.is_null() || !out(lpp_fcnt) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lpp_fcnt);
    match hfrmreg {
        HFRMREG_DEFAULT | HFRMREG_LOCAL => {
            ptr::write_unaligned(lpp_fcnt, create_form_container(FormBucket::Local));
            S_OK
        }
        HFRMREG_PERSONAL => {
            ptr::write_unaligned(lpp_fcnt, create_form_container(FormBucket::Personal));
            S_OK
        }
        HFRMREG_FOLDER => {
            if lpunk.is_null() {
                MAPI_E_INVALID_PARAMETER
            } else {
                MAPI_E_NO_SUPPORT
            }
        }
        _ => MAPI_E_INVALID_PARAMETER,
    }
}

unsafe extern "win64" fn mgr_prepare_form(
    this: MgrThis,
    _ui_param: ULONG,
    ul_flags: ULONG,
    p_form_info: LPVOID,
) -> HRESULT {
    if this.is_null() || p_form_info.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    if ul_flags != 0 {
        return MAPI_E_UNKNOWN_FLAGS;
    }
    if !validation::readable(p_form_info as usize, size_of::<usize>()) {
        return MAPI_E_INVALID_PARAMETER;
    }
    S_OK
}

unsafe extern "win64" fn mgr_is_in_conflict(
    this: MgrThis,
    _msg_flags: ULONG,
    msg_status: ULONG,
    sz_msg_class: LPCSTR,
    _p_folder_focus: LPVOID,
) -> HRESULT {
    if this.is_null() {
        return MAPI_E_INVALID_PARAMETER;
    }
    let class_name = match read_ansi_cstr(sz_msg_class) {
        Ok(s) if !s.is_empty() && !s.ends_with('.') => s,
        _ => return MAPI_E_INVALID_PARAMETER,
    };
    if (msg_status & MSGSTATUS_IN_CONFLICT) == 0 {
        return S_FALSE;
    }
    if let Some((rec, _)) = resolve_across_registries(&class_name, false) {
        if rec.handles_conflict {
            return S_FALSE;
        }
    }
    S_OK
}

fn form_mgr_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mgr_query_interface as *const () as usize,
            mgr_add_ref as *const () as usize,
            mgr_release as *const () as usize,
            mgr_get_last_error as *const () as usize,
            mgr_load_form as *const () as usize,
            mgr_resolve_message_class as *const () as usize,
            mgr_resolve_multiple as *const () as usize,
            mgr_calc_form_prop_set as *const () as usize,
            mgr_create_form as *const () as usize,
            mgr_select_form as *const () as usize,
            mgr_select_multiple_forms as *const () as usize,
            mgr_select_form_container as *const () as usize,
            mgr_open_form_container as *const () as usize,
            mgr_prepare_form as *const () as usize,
            mgr_is_in_conflict as *const () as usize,
        ]
    })
}

/// MinGW-w64 `mapiform.h:41` & Microsoft Learn: opens a guest-local MAPI form
/// manager (`IMAPIFormMgr`).
pub(crate) unsafe extern "win64" fn MAPIOpenFormMgr(
    p_session: LPVOID,
    pp_mgr: *mut LPVOID,
) -> HRESULT {
    if !out(pp_mgr) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(pp_mgr);
    let session = if p_session.is_null() {
        None
    } else {
        match v::retain(p_session) {
            Ok(s) => Some(s),
            Err(hr) => return hr,
        }
    };
    MAPI_OBJECT_COUNT.fetch_add(1, Ordering::Relaxed);
    let mgr = ComObj::new(form_mgr_vtbl(), FormMgrInner { _session: session });
    ptr::write_unaligned(pp_mgr, mgr.cast());
    S_OK
}

/// Backs `MAPIOpenLocalFormContainer` (`mapiform.h:42`).
pub(crate) unsafe fn open_local_form_container(lpp_fcnt: *mut LPVOID) -> HRESULT {
    if !out(lpp_fcnt) {
        return MAPI_E_INVALID_PARAMETER;
    }
    write_null_out(lpp_fcnt);
    ptr::write_unaligned(lpp_fcnt, create_form_container(FormBucket::Local));
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cfg_round_trip_and_form_mgr_lifecycle() {
        let cfg = "\
[Description]\r\n\
MessageClass=IPM.Note.UnitTest\r\n\
DisplayName=Unit Test Form\r\n\
Clsid={12345678-1234-5678-9ABC-DEF012345678}\r\n\
Comment=Synthetic form for testing\r\n\
Category=Testing\r\n\
Subcategory=Local\r\n\
Version=1.0\r\n\
Hidden=0\r\n\
ComposeInFolder=1\r\n\
\r\n\
[Verbs]\r\n\
Verb1=1\r\n\
\r\n\
[Verb.1]\r\n\
DisplayName=&Open\r\n\
Code=0\r\n\
Flags=0\r\n\
Attribs=2\r\n\
\r\n\
[Properties]\r\n\
Property1=TagA\r\n\
Property2=Shared\r\n\
\r\n\
[Property.TagA]\r\n\
Type=3\r\n\
NmidInteger=101\r\n\
DisplayName=PropA\r\n\
\r\n\
[Property.Shared]\r\n\
Type=30\r\n\
NmidString=SharedProp\r\n\
DisplayName=Shared\r\n";

        let parsed = parse_cfg(cfg).expect("parse cfg");
        assert_eq!(parsed.message_class, "IPM.Note.UnitTest");
        assert_eq!(parsed.display_name, "Unit Test Form");
        assert_eq!(parsed.message_behavior, 1);
        assert_eq!(parsed.verbs.len(), 1);
        assert_eq!(parsed.props.len(), 2);

        let re_encoded = serialize_cfg(&parsed);
        let reparsed = parse_cfg(&re_encoded).expect("reparse serialized cfg");
        assert_eq!(reparsed.message_class, parsed.message_class);
        assert_eq!(reparsed.clsid, parsed.clsid);
        assert_eq!(reparsed.verbs, parsed.verbs);
        assert_eq!(reparsed.props, parsed.props);

        // Reject invalid .cfg without MessageClass or trailing dot.
        assert_eq!(parse_cfg("[Description]\r\nDisplayName=NoClass\r\n").unwrap_err(), MAPI_E_INVALID_PARAMETER);
        assert_eq!(parse_cfg("[Description]\r\nMessageClass=IPM.\r\n").unwrap_err(), MAPI_E_INVALID_PARAMETER);

        unsafe {
            // Register a temporary VFS mount for InstallForm / SaveForm testing.
            let dir = std::env::temp_dir().join(format!(
                "mapi_forms_unit_{}_{}",
                std::process::id(),
                crate::misc::new_guid()[0]
            ));
            let _ = std::fs::create_dir_all(&dir);
            crate::path::add_mount("Z:\\MapiFormsTest", &dir);
            let cfg_file = dir.join("unit.cfg");
            std::fs::write(&cfg_file, cfg.as_bytes()).expect("write cfg");

            // Invalid out pointer rejected cleanly.
            assert_eq!(MAPIOpenFormMgr(ptr::null_mut(), ptr::null_mut()), MAPI_E_INVALID_PARAMETER);

            let mut mgr: LPVOID = ptr::null_mut();
            assert_eq!(MAPIOpenFormMgr(ptr::null_mut(), &mut mgr), S_OK);
            assert!(!mgr.is_null());

            // Open local container via IMAPIFormMgr::OpenFormContainer (slot 12)
            let mut cont: LPVOID = ptr::null_mut();
            assert_eq!(
                v::call(mgr, 12, &[HFRMREG_LOCAL as u64, 0, ptr::addr_of_mut!(cont) as u64]),
                Ok(S_OK)
            );
            assert!(!cont.is_null());
            // Invalid registry rejected.
            let mut bad_cont: LPVOID = ptr::null_mut();
            assert_eq!(
                v::call(mgr, 12, &[99, 0, ptr::addr_of_mut!(bad_cont) as u64]),
                Err(MAPI_E_INVALID_PARAMETER)
            );

            // InstallForm (slot 4) + collision detection + overwrite.
            let path_a = b"Z:\\MapiFormsTest\\unit.cfg\0";
            let _ = v::call(cont, 5, &[b"IPM.Note.UnitTest\0".as_ptr() as u64]);
            assert_eq!(v::call(cont, 4, &[0, 0, path_a.as_ptr() as u64]), Ok(S_OK));
            assert_eq!(
                v::call(cont, 4, &[0, 0, path_a.as_ptr() as u64]),
                Err(MAPI_E_COLLISION)
            );
            assert_eq!(
                v::call(
                    cont,
                    4,
                    &[0, MAPIFORM_INSTALL_OVERWRITEONCONFLICT as u64, path_a.as_ptr() as u64],
                ),
                Ok(S_OK)
            );

            // ResolveMessageClass (slot 5 on mgr): exact and parent-prefix fallback.
            let mut info: LPVOID = ptr::null_mut();
            assert_eq!(
                v::call(
                    mgr,
                    5,
                    &[
                        b"IPM.Note.UnitTest.Child\0".as_ptr() as u64,
                        MAPIFORM_EXACTMATCH as u64,
                        0,
                        ptr::addr_of_mut!(info) as u64,
                    ],
                ),
                Err(MAPI_E_NOT_FOUND)
            );
            assert_eq!(
                v::call(
                    mgr,
                    5,
                    &[
                        b"IPM.Note.UnitTest.Child\0".as_ptr() as u64,
                        0,
                        0,
                        ptr::addr_of_mut!(info) as u64,
                    ],
                ),
                Ok(S_OK)
            );
            assert!(!info.is_null());

            // Verify IMAPIProp::GetProps via HrGetOneProp on IMAPIFormInfo.
            let mut p_cls: *mut SPropValue = ptr::null_mut();
            assert_eq!(HrGetOneProp(info, PR_MESSAGE_CLASS_A, &mut p_cls), S_OK);
            assert_eq!(
                strings::from_ansi(ptr::read_unaligned(p_cls).ptr0().cast()),
                "IPM.Note.UnitTest"
            );
            assert_eq!(MAPIFreeBuffer(p_cls.cast()), 0);

            // CalcFormPropSet (slot 14) & CalcVerbSet (slot 15) on IMAPIFormInfo.
            let mut pset: LPVOID = ptr::null_mut();
            assert_eq!(v::call(info, 14, &[0, ptr::addr_of_mut!(pset) as u64]), Ok(S_OK));
            assert_eq!(ptr::read_unaligned(pset.cast::<ULONG>()), 2);
            assert_eq!(MAPIFreeBuffer(pset), 0);

            let mut vset: LPVOID = ptr::null_mut();
            assert_eq!(v::call(info, 15, &[0, ptr::addr_of_mut!(vset) as u64]), Ok(S_OK));
            assert_eq!(ptr::read_unaligned(vset.cast::<ULONG>()), 1);
            assert_eq!(MAPIFreeBuffer(vset), 0);

            // SaveForm (slot 17) writes a valid .cfg back to guest VFS.
            let saved_a = b"Z:\\MapiFormsTest\\saved.cfg\0";
            assert_eq!(v::call(info, 17, &[saved_a.as_ptr() as u64]), Ok(S_OK));
            assert!(dir.join("saved.cfg").exists());

            // IsInConflict (slot 14 on mgr).
            assert_eq!(
                v::call(mgr, 14, &[0, 0, b"IPM.Note.UnitTest\0".as_ptr() as u64, 0]),
                Ok(S_FALSE)
            );
            assert_eq!(
                v::call(
                    mgr,
                    14,
                    &[0, MSGSTATUS_IN_CONFLICT as u64, b"IPM.Note.UnitTest\0".as_ptr() as u64, 0],
                ),
                Ok(S_OK)
            );

            // RemoveForm (slot 5 on cont) cleans up.
            assert_eq!(
                v::call(cont, 5, &[b"IPM.Note.UnitTest\0".as_ptr() as u64]),
                Ok(S_OK)
            );
            assert_eq!(
                v::call(cont, 5, &[b"IPM.Note.UnitTest\0".as_ptr() as u64]),
                Err(MAPI_E_NOT_FOUND)
            );

            assert_eq!(UlRelease(info), 0);
            assert_eq!(UlRelease(cont), 0);
            assert_eq!(UlRelease(mgr), 0);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
