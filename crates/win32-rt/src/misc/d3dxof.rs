// Ported from Wine 11.23 dlls/d3dxof/ (LGPL-2.1-or-later)
//! `d3dxof.dll`: DirectX `.x` File runtime — `DirectXFileCreate`, `IClassFactory`,
//! `IDirectXFile`, `IDirectXFileEnumObject`, `IDirectXFileData`,
//! `IDirectXFileDataReference`, template registration, and text/binary `.x` parser.

#![allow(non_camel_case_types, non_snake_case)]

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_guid,
    write_null_out, ComObj, Guid, IID_IClassFactory,
};
use crate::misc::d3dx9_43::image::read_win_file_a;
use crate::strings::{from_ansi, from_ansi_opt};
use crate::types::{E_INVALIDARG, E_NOTIMPL, HRESULT, S_FALSE, S_OK};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const CLSID_CDirectXFile: Guid = guid("4516ec43-8f20-11d0-9b6d-0000c0781bc3");
pub const IID_IDirectXFile: Guid = guid("3d82ab40-62da-11cf-ab39-0020af71e433");
pub const IID_IDirectXFileEnumObject: Guid = guid("3d82ab41-62da-11cf-ab39-0020af71e433");
pub const IID_IDirectXFileSaveObject: Guid = guid("3d82ab42-62da-11cf-ab39-0020af71e433");
pub const IID_IDirectXFileObject: Guid = guid("3d82ab43-62da-11cf-ab39-0020af71e433");
pub const IID_IDirectXFileData: Guid = guid("3d82ab44-62da-11cf-ab39-0020af71e433");
pub const IID_IDirectXFileDataReference: Guid = guid("3d82ab45-62da-11cf-ab39-0020af71e433");
pub const IID_IDirectXFileBinary: Guid = guid("3d82ab46-62da-11cf-ab39-0020af71e433");
pub const TID_DXFILEHeader: Guid = guid("3d82ab43-62da-11cf-ab39-0020af71e433");

const fn make_dxfile_err(code: u32) -> HRESULT {
    (0x8876_0000u32 | code) as i32
}

pub const DXFILEERR_BADOBJECT: HRESULT = make_dxfile_err(850);
pub const DXFILEERR_BADVALUE: HRESULT = make_dxfile_err(851);
pub const DXFILEERR_BADTYPE: HRESULT = make_dxfile_err(852);
pub const DXFILEERR_NOTFOUND: HRESULT = make_dxfile_err(855);
pub const DXFILEERR_FILENOTFOUND: HRESULT = make_dxfile_err(857);
pub const DXFILEERR_RESOURCENOTFOUND: HRESULT = make_dxfile_err(858);
pub const DXFILEERR_BADFILETYPE: HRESULT = make_dxfile_err(861);
pub const DXFILEERR_BADFILEVERSION: HRESULT = make_dxfile_err(862);
pub const DXFILEERR_BADFILEFLOATSIZE: HRESULT = make_dxfile_err(863);
pub const DXFILEERR_BADFILE: HRESULT = make_dxfile_err(865);
pub const DXFILEERR_PARSEERROR: HRESULT = make_dxfile_err(866);
pub const DXFILEERR_NOTEMPLATE: HRESULT = make_dxfile_err(867);
pub const DXFILEERR_BADDATAREFERENCE: HRESULT = make_dxfile_err(869);
pub const DXFILEERR_NOMOREOBJECTS: HRESULT = make_dxfile_err(871);

pub const DXFILELOAD_FROMFILE: u32 = 0x00;
pub const DXFILELOAD_FROMRESOURCE: u32 = 0x01;
pub const DXFILELOAD_FROMMEMORY: u32 = 0x02;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DXFILELOADMEMORY {
    pub lpMemory: *const c_void,
    pub dSize: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DXFILELOADRESOURCE {
    pub hModule: *mut c_void,
    pub lpName: *const u8,
    pub lpType: *const u8,
}

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

// ============================================================================
// Parsed .x File Model (Templates, Objects, References)
// ============================================================================

#[derive(Clone, Debug)]
struct XTemplateField {
    ty: String,
    name: String,
}

#[derive(Clone, Debug)]
struct XTemplate {
    guid: Guid,
    fields: Vec<XTemplateField>,
}

#[derive(Clone, Debug)]
struct XMemberSpan {
    name: String,
    offset: usize,
    size: usize,
}

#[derive(Clone, Debug)]
enum XChild {
    Data(Arc<XObject>),
    Ref {
        name: String,
        target_id: Option<Guid>,
    },
}

#[derive(Clone, Debug)]
struct XObject {
    name: String,
    id: Guid,
    type_guid: Guid,
    data: Vec<u8>,
    members: Vec<XMemberSpan>,
    children: Vec<XChild>,
}

// ============================================================================
// .x File Header + Text / Binary Parser
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum XFormat {
    Text,
    Binary,
}

fn parse_xof_header(data: &[u8]) -> Result<(XFormat, usize, usize), HRESULT> {
    if data.len() < 16 || &data[0..4] != b"xof " {
        return Err(DXFILEERR_BADFILETYPE);
    }
    let ver = &data[4..8];
    if ver != b"0302" && ver != b"0303" {
        return Err(DXFILEERR_BADFILEVERSION);
    }
    let fmt = match &data[8..12] {
        b"txt " => XFormat::Text,
        b"bin " => XFormat::Binary,
        _ => return Err(DXFILEERR_BADFILETYPE),
    };
    let float_bits = match &data[12..16] {
        b"0032" => 32usize,
        b"0064" => 64usize,
        _ => return Err(DXFILEERR_BADFILEFLOATSIZE),
    };
    Ok((fmt, float_bits, 16))
}

fn parse_guid_text(s: &str) -> Option<Guid> {
    let trimmed = s.trim().trim_start_matches('<').trim_end_matches('>');
    let parts: Vec<&str> = trimmed.split('-').collect();
    if parts.len() != 5 {
        return None;
    }
    let d1 = u32::from_str_radix(parts[0], 16).ok()?;
    let d2 = u16::from_str_radix(parts[1], 16).ok()?;
    let d3 = u16::from_str_radix(parts[2], 16).ok()?;
    let p3 = u16::from_str_radix(parts[3], 16).ok()?;
    let p4 = u64::from_str_radix(parts[4], 16).ok()?;
    Some(Guid {
        d1,
        d2,
        d3,
        d4: [
            (p3 >> 8) as u8,
            p3 as u8,
            (p4 >> 40) as u8,
            (p4 >> 32) as u8,
            (p4 >> 24) as u8,
            (p4 >> 16) as u8,
            (p4 >> 8) as u8,
            p4 as u8,
        ],
    })
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String),
    Guid(Guid),
    Str(String),
    Num(String),
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Semi,
    Comma,
    Dot,
}

fn tokenize_text_x(bytes: &[u8]) -> Vec<Tok> {
    let mut toks = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Comments: // ... or # ...
        if b == b'#' || (b == b'/' && bytes.get(i + 1) == Some(&b'/')) {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        match b {
            b'{' => {
                toks.push(Tok::LBrace);
                i += 1;
            }
            b'}' => {
                toks.push(Tok::RBrace);
                i += 1;
            }
            b'[' => {
                toks.push(Tok::LBracket);
                i += 1;
            }
            b']' => {
                toks.push(Tok::RBracket);
                i += 1;
            }
            b';' => {
                toks.push(Tok::Semi);
                i += 1;
            }
            b',' => {
                toks.push(Tok::Comma);
                i += 1;
            }
            b'.' => {
                toks.push(Tok::Dot);
                i += 1;
            }
            b'<' => {
                let start = i;
                i += 1;
                while i < bytes.len() && bytes[i] != b'>' {
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
                if let Ok(s) = std::str::from_utf8(&bytes[start..i]) {
                    if let Some(g) = parse_guid_text(s) {
                        toks.push(Tok::Guid(g));
                    }
                }
            }
            b'"' => {
                i += 1;
                let start = i;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += 1;
                }
                let s = String::from_utf8_lossy(&bytes[start..i]).into_owned();
                if i < bytes.len() {
                    i += 1;
                }
                toks.push(Tok::Str(s));
            }
            b'-' | b'+' | b'0'..=b'9' => {
                let start = i;
                i += 1;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric()
                        || bytes[i] == b'.'
                        || bytes[i] == b'+'
                        || bytes[i] == b'-')
                {
                    i += 1;
                }
                let s = String::from_utf8_lossy(&bytes[start..i]).into_owned();
                toks.push(Tok::Num(s));
            }
            _ if b.is_ascii_alphabetic() || b == b'_' => {
                let start = i;
                i += 1;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-')
                {
                    i += 1;
                }
                let s = String::from_utf8_lossy(&bytes[start..i]).into_owned();
                toks.push(Tok::Ident(s));
            }
            _ => {
                i += 1;
            }
        }
    }
    toks
}

struct TextParser<'a> {
    toks: &'a [Tok],
    pos: usize,
    templates: &'a mut HashMap<String, XTemplate>,
}

impl<'a> TextParser<'a> {
    fn peek(&self) -> Option<&'a Tok> {
        self.toks.get(self.pos)
    }
    fn next(&mut self) -> Option<&'a Tok> {
        let t = self.toks.get(self.pos)?;
        self.pos += 1;
        Some(t)
    }

    fn parse_template(&mut self) -> Result<(), HRESULT> {
        let name = match self.next() {
            Some(Tok::Ident(s)) => s.clone(),
            _ => return Err(DXFILEERR_PARSEERROR),
        };
        if self.next() != Some(&Tok::LBrace) {
            return Err(DXFILEERR_PARSEERROR);
        }
        let g = match self.next() {
            Some(Tok::Guid(g)) => *g,
            _ => return Err(DXFILEERR_PARSEERROR),
        };
        let mut fields = Vec::new();
        while let Some(tok) = self.peek() {
            match tok {
                Tok::RBrace => {
                    self.next();
                    break;
                }
                Tok::LBracket => {
                    // [ ... ] restriction block
                    self.next();
                    while let Some(t) = self.next() {
                        if *t == Tok::RBracket {
                            break;
                        }
                    }
                }
                Tok::Ident(tname) => {
                    let ty = tname.clone();
                    self.next();
                    if ty.eq_ignore_ascii_case("array") {
                        // array TYPE name[dim];
                        let elem_ty = match self.next() {
                            Some(Tok::Ident(et)) => et.clone(),
                            _ => String::new(),
                        };
                        let fname = match self.next() {
                            Some(Tok::Ident(fnm)) => fnm.clone(),
                            _ => String::new(),
                        };
                        while let Some(t) = self.next() {
                            if *t == Tok::Semi || *t == Tok::RBrace {
                                break;
                            }
                        }
                        if !fname.is_empty() {
                            fields.push(XTemplateField {
                                ty: format!("array:{elem_ty}"),
                                name: fname,
                            });
                        }
                    } else if let Some(Tok::Ident(fname)) = self.peek() {
                        let fname = fname.clone();
                        self.next();
                        if self.peek() == Some(&Tok::Semi) {
                            self.next();
                        }
                        fields.push(XTemplateField { ty, name: fname });
                    }
                }
                _ => {
                    self.next();
                }
            }
        }
        let key = name.to_ascii_lowercase();
        self.templates.insert(
            key,
            XTemplate {
                guid: g,
                fields,
            },
        );
        Ok(())
    }

    fn parse_data_object(&mut self, type_name: String) -> Result<XObject, HRESULT> {
        let key = type_name.to_ascii_lowercase();
        let tmpl = self.templates.get(&key).cloned();
        let type_guid = tmpl
            .as_ref()
            .map(|t| t.guid)
            .ok_or(DXFILEERR_NOTEMPLATE)?;

        let obj_name = if let Some(Tok::Ident(n)) = self.peek() {
            let s = n.clone();
            self.next();
            s
        } else {
            String::new()
        };

        if self.next() != Some(&Tok::LBrace) {
            return Err(DXFILEERR_PARSEERROR);
        }

        let obj_id = if let Some(Tok::Guid(g)) = self.peek() {
            let gg = *g;
            self.next();
            gg
        } else {
            Guid::default()
        };

        let mut data = Vec::new();
        let mut members = Vec::new();
        let mut children = Vec::new();
        let mut field_idx = 0usize;
        let fields = tmpl.map(|t| t.fields).unwrap_or_default();

        while let Some(tok) = self.peek() {
            match tok {
                Tok::RBrace => {
                    self.next();
                    break;
                }
                Tok::Semi | Tok::Comma => {
                    self.next();
                }
                Tok::LBrace => {
                    // Data reference: { Name } or { <GUID> } or { Name <GUID> }
                    self.next();
                    let mut ref_name = String::new();
                    let mut ref_id = None;
                    while let Some(rt) = self.next() {
                        match rt {
                            Tok::RBrace => break,
                            Tok::Ident(s) => ref_name = s.clone(),
                            Tok::Guid(g) => ref_id = Some(*g),
                            _ => {}
                        }
                    }
                    children.push(XChild::Ref {
                        name: ref_name,
                        target_id: ref_id,
                    });
                }
                Tok::Ident(child_type) => {
                    let ct = child_type.clone();
                    if self.templates.contains_key(&ct.to_ascii_lowercase()) {
                        self.next();
                        let child = self.parse_data_object(ct)?;
                        children.push(XChild::Data(Arc::new(child)));
                    } else {
                        self.next();
                    }
                }
                Tok::Num(ns) => {
                    let s = ns.clone();
                    self.next();
                    let start = data.len();
                    let hint = fields.get(field_idx).map(|f| f.ty.as_str()).unwrap_or("");
                    let is_float = hint.eq_ignore_ascii_case("FLOAT")
                        || hint.eq_ignore_ascii_case("DOUBLE")
                        || s.contains('.')
                        || s.contains('e')
                        || s.contains('E');
                    if hint.eq_ignore_ascii_case("DOUBLE") {
                        let v: f64 = s.parse().unwrap_or(0.0);
                        data.extend_from_slice(&v.to_le_bytes());
                    } else if is_float {
                        let v: f32 = s.parse().unwrap_or(0.0);
                        data.extend_from_slice(&v.to_le_bytes());
                    } else if hint.eq_ignore_ascii_case("WORD") {
                        let v: u16 = s.parse().unwrap_or(0);
                        data.extend_from_slice(&v.to_le_bytes());
                    } else if hint.eq_ignore_ascii_case("BYTE") || hint.eq_ignore_ascii_case("CHAR") {
                        let v: u8 = s.parse().unwrap_or(0);
                        data.push(v);
                    } else if let Ok(v) = s.parse::<i32>() {
                        data.extend_from_slice(&(v as u32).to_le_bytes());
                    } else if let Ok(v) = s.parse::<u32>() {
                        data.extend_from_slice(&v.to_le_bytes());
                    } else if let Ok(v) = s.parse::<f32>() {
                        data.extend_from_slice(&v.to_le_bytes());
                    }
                    if let Some(f) = fields.get(field_idx) {
                        if !f.ty.starts_with("array:") {
                            members.push(XMemberSpan {
                                name: f.name.clone(),
                                offset: start,
                                size: data.len() - start,
                            });
                            field_idx += 1;
                        }
                    }
                }
                Tok::Str(st) => {
                    let s = st.clone();
                    self.next();
                    let start = data.len();
                    data.extend_from_slice(s.as_bytes());
                    data.push(0);
                    if let Some(f) = fields.get(field_idx) {
                        members.push(XMemberSpan {
                            name: f.name.clone(),
                            offset: start,
                            size: data.len() - start,
                        });
                        field_idx += 1;
                    }
                }
                _ => {
                    self.next();
                }
            }
        }

        Ok(XObject {
            name: obj_name,
            id: obj_id,
            type_guid,
            data,
            members,
            children,
        })
    }

    fn parse_all(&mut self, templates_only: bool) -> Result<Vec<Arc<XObject>>, HRESULT> {
        let mut objects = Vec::new();
        while let Some(tok) = self.next() {
            if let Tok::Ident(word) = tok {
                if word.eq_ignore_ascii_case("template") {
                    self.parse_template()?;
                } else if !templates_only {
                    let obj = self.parse_data_object(word.clone())?;
                    objects.push(Arc::new(obj));
                }
            }
        }
        Ok(objects)
    }
}

// Binary .x token parser (standard DirectX XOF binary token stream)
const BIN_TOK_NAME: u16 = 1;
const BIN_TOK_STRING: u16 = 2;
const BIN_TOK_INTEGER: u16 = 3;
const BIN_TOK_GUID: u16 = 5;
const BIN_TOK_INTEGER_LIST: u16 = 6;
const BIN_TOK_FLOAT_LIST: u16 = 7;
const BIN_TOK_OBRACE: u16 = 10;
const BIN_TOK_CBRACE: u16 = 11;
const BIN_TOK_TEMPLATE: u16 = 31;

struct BinParser<'a> {
    data: &'a [u8],
    pos: usize,
    float_bits: usize,
    templates: &'a mut HashMap<String, XTemplate>,
}

impl<'a> BinParser<'a> {
    fn rd_u16(&mut self) -> Option<u16> {
        let s = self.data.get(self.pos..self.pos + 2)?;
        self.pos += 2;
        Some(u16::from_le_bytes([s[0], s[1]]))
    }
    fn rd_u32(&mut self) -> Option<u32> {
        let s = self.data.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn peek_u16(&self) -> Option<u16> {
        let s = self.data.get(self.pos..self.pos + 2)?;
        Some(u16::from_le_bytes([s[0], s[1]]))
    }
    fn rd_str(&mut self) -> Option<String> {
        let len = self.rd_u32()? as usize;
        let s = self.data.get(self.pos..self.pos + len)?;
        self.pos += len;
        Some(String::from_utf8_lossy(s).into_owned())
    }
    fn rd_guid(&mut self) -> Option<Guid> {
        let b = self.data.get(self.pos..self.pos + 16)?;
        self.pos += 16;
        let mut arr = [0u8; 16];
        arr.copy_from_slice(b);
        Some(Guid::from_bytes(arr))
    }

    fn parse_template(&mut self) -> Result<(), HRESULT> {
        if self.rd_u16() != Some(BIN_TOK_NAME) {
            return Err(DXFILEERR_PARSEERROR);
        }
        let name = self.rd_str().ok_or(DXFILEERR_PARSEERROR)?;
        if self.rd_u16() != Some(BIN_TOK_OBRACE) {
            return Err(DXFILEERR_PARSEERROR);
        }
        if self.rd_u16() != Some(BIN_TOK_GUID) {
            return Err(DXFILEERR_PARSEERROR);
        }
        let g = self.rd_guid().ok_or(DXFILEERR_PARSEERROR)?;
        let mut depth = 1u32;
        while depth > 0 {
            let Some(t) = self.rd_u16() else {
                return Err(DXFILEERR_PARSEERROR);
            };
            match t {
                BIN_TOK_OBRACE => depth += 1,
                BIN_TOK_CBRACE => depth -= 1,
                BIN_TOK_NAME | BIN_TOK_STRING => {
                    let _ = self.rd_str();
                }
                BIN_TOK_INTEGER => {
                    let _ = self.rd_u32();
                }
                BIN_TOK_GUID => {
                    let _ = self.rd_guid();
                }
                BIN_TOK_INTEGER_LIST => {
                    let n = self.rd_u32().unwrap_or(0) as usize;
                    self.pos = self.pos.saturating_add(n * 4);
                }
                BIN_TOK_FLOAT_LIST => {
                    let n = self.rd_u32().unwrap_or(0) as usize;
                    self.pos = self.pos.saturating_add(n * (self.float_bits / 8));
                }
                _ => {}
            }
        }
        self.templates.insert(
            name.to_ascii_lowercase(),
            XTemplate {
                guid: g,
                fields: Vec::new(),
            },
        );
        Ok(())
    }

    fn parse_object(&mut self, type_name: String) -> Result<XObject, HRESULT> {
        let type_guid = self
            .templates
            .get(&type_name.to_ascii_lowercase())
            .map(|t| t.guid)
            .ok_or(DXFILEERR_NOTEMPLATE)?;
        let obj_name = if self.peek_u16() == Some(BIN_TOK_NAME) {
            self.rd_u16();
            self.rd_str().ok_or(DXFILEERR_PARSEERROR)?
        } else {
            String::new()
        };
        if self.rd_u16() != Some(BIN_TOK_OBRACE) {
            return Err(DXFILEERR_PARSEERROR);
        }
        let obj_id = if self.peek_u16() == Some(BIN_TOK_GUID) {
            self.rd_u16();
            self.rd_guid().ok_or(DXFILEERR_PARSEERROR)?
        } else {
            Guid::default()
        };
        let mut payload = Vec::new();
        let mut children = Vec::new();
        while let Some(t) = self.rd_u16() {
            match t {
                BIN_TOK_CBRACE => break,
                BIN_TOK_INTEGER => {
                    let v = self.rd_u32().ok_or(DXFILEERR_PARSEERROR)?;
                    payload.extend_from_slice(&v.to_le_bytes());
                }
                BIN_TOK_INTEGER_LIST => {
                    let n = self.rd_u32().ok_or(DXFILEERR_PARSEERROR)? as usize;
                    let bytes = self
                        .data
                        .get(self.pos..self.pos + n * 4)
                        .ok_or(DXFILEERR_PARSEERROR)?;
                    self.pos += n * 4;
                    payload.extend_from_slice(bytes);
                }
                BIN_TOK_FLOAT_LIST => {
                    let n = self.rd_u32().ok_or(DXFILEERR_PARSEERROR)? as usize;
                    let elem_sz = self.float_bits / 8;
                    let bytes = self
                        .data
                        .get(self.pos..self.pos + n * elem_sz)
                        .ok_or(DXFILEERR_PARSEERROR)?;
                    self.pos += n * elem_sz;
                    payload.extend_from_slice(bytes);
                }
                BIN_TOK_STRING => {
                    let s = self.rd_str().ok_or(DXFILEERR_PARSEERROR)?;
                    payload.extend_from_slice(s.as_bytes());
                    payload.push(0);
                    let _ = self.rd_u16(); // terminator token
                }
                BIN_TOK_NAME => {
                    let cname = self.rd_str().ok_or(DXFILEERR_PARSEERROR)?;
                    if self.templates.contains_key(&cname.to_ascii_lowercase()) {
                        let child = self.parse_object(cname)?;
                        children.push(XChild::Data(Arc::new(child)));
                    }
                }
                BIN_TOK_OBRACE => {
                    let mut ref_name = String::new();
                    let mut ref_id = None;
                    while let Some(rt) = self.rd_u16() {
                        match rt {
                            BIN_TOK_CBRACE => break,
                            BIN_TOK_NAME => {
                                ref_name = self.rd_str().unwrap_or_default();
                            }
                            BIN_TOK_GUID => {
                                ref_id = self.rd_guid();
                            }
                            _ => {}
                        }
                    }
                    children.push(XChild::Ref {
                        name: ref_name,
                        target_id: ref_id,
                    });
                }
                _ => {}
            }
        }
        Ok(XObject {
            name: obj_name,
            id: obj_id,
            type_guid,
            data: payload,
            members: Vec::new(),
            children,
        })
    }

    fn parse_all(&mut self, templates_only: bool) -> Result<Vec<Arc<XObject>>, HRESULT> {
        let mut objs = Vec::new();
        while let Some(t) = self.rd_u16() {
            if t == BIN_TOK_TEMPLATE {
                self.parse_template()?;
            } else if t == BIN_TOK_NAME && !templates_only {
                let name = self.rd_str().ok_or(DXFILEERR_PARSEERROR)?;
                let obj = self.parse_object(name)?;
                objs.push(Arc::new(obj));
            }
        }
        Ok(objs)
    }
}

fn parse_xof_buffer(
    bytes: &[u8],
    templates: &mut HashMap<String, XTemplate>,
    templates_only: bool,
) -> Result<Vec<Arc<XObject>>, HRESULT> {
    let (fmt, float_bits, off) = parse_xof_header(bytes)?;
    match fmt {
        XFormat::Text => {
            let toks = tokenize_text_x(&bytes[off..]);
            let mut p = TextParser {
                toks: &toks,
                pos: 0,
                templates,
            };
            p.parse_all(templates_only)
        }
        XFormat::Binary => {
            let mut p = BinParser {
                data: &bytes[off..],
                pos: 0,
                float_bits,
                templates,
            };
            p.parse_all(templates_only)
        }
    }
}

// ============================================================================
// COM Objects: IDirectXFileData, IDirectXFileDataReference, Enum, File
// ============================================================================

struct XFileDataInner {
    obj: Arc<XObject>,
    all_objects: Arc<Vec<Arc<XObject>>>,
    child_cursor: Mutex<usize>,
}

impl Drop for XFileDataInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PXFileData = *mut ComObj<XFileDataInner>;

unsafe fn copy_name_out(name: &str, buf: *mut u8, len_ptr: *mut u32) -> HRESULT {
    if len_ptr.is_null() {
        return DXFILEERR_BADVALUE;
    }
    let needed = (name.len() + 1) as u32;
    if buf.is_null() {
        len_ptr.write_unaligned(needed);
        return S_OK;
    }
    let cap = len_ptr.read_unaligned();
    if cap < needed {
        len_ptr.write_unaligned(needed);
        return DXFILEERR_BADVALUE;
    }
    if !name.is_empty() {
        std::ptr::copy_nonoverlapping(name.as_bytes().as_ptr(), buf, name.len());
    }
    buf.add(name.len()).write_unaligned(0);
    len_ptr.write_unaligned(needed);
    S_OK
}

unsafe extern "win64" fn data_qi(
    this: PXFileData,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    static IIDS: [Guid; 2] = [IID_IDirectXFileData, IID_IDirectXFileObject];
    qi_helper(this, riid, ppv, &IIDS)
}

unsafe extern "win64" fn data_get_name(
    this: PXFileData,
    buf: *mut u8,
    len_ptr: *mut u32,
) -> HRESULT {
    let o = ComObj::inner(this);
    copy_name_out(&o.obj.name, buf, len_ptr)
}

unsafe extern "win64" fn data_get_id(this: PXFileData, out_id: *mut Guid) -> HRESULT {
    if out_id.is_null() {
        return DXFILEERR_BADVALUE;
    }
    let o = ComObj::inner(this);
    write_guid(out_id, o.obj.id);
    S_OK
}

unsafe extern "win64" fn data_get_data(
    this: PXFileData,
    member_name: *const u8,
    out_size: *mut u32,
    out_ptr: *mut *mut c_void,
) -> HRESULT {
    if out_size.is_null() || out_ptr.is_null() {
        return DXFILEERR_BADVALUE;
    }
    let o = ComObj::inner(this);
    if member_name.is_null() {
        out_size.write_unaligned(o.obj.data.len() as u32);
        out_ptr.write_unaligned(o.obj.data.as_ptr() as *mut c_void);
        return S_OK;
    }
    let Some(mname) = from_ansi_opt(member_name) else {
        return DXFILEERR_BADVALUE;
    };
    if let Some(m) = o
        .obj
        .members
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(&mname))
    {
        out_size.write_unaligned(m.size as u32);
        out_ptr.write_unaligned(o.obj.data.as_ptr().add(m.offset) as *mut c_void);
        S_OK
    } else {
        out_size.write_unaligned(0);
        out_ptr.write_unaligned(std::ptr::null_mut());
        DXFILEERR_BADVALUE
    }
}

unsafe extern "win64" fn data_get_type(this: PXFileData, out_type: *mut *const Guid) -> HRESULT {
    if out_type.is_null() {
        return DXFILEERR_BADVALUE;
    }
    let o = ComObj::inner(this);
    out_type.write_unaligned(&o.obj.type_guid as *const Guid);
    S_OK
}

unsafe extern "win64" fn data_get_next_object(
    this: PXFileData,
    out_child: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_child);
    if out_child.is_null() {
        return DXFILEERR_BADVALUE;
    }
    let o = ComObj::inner(this);
    let idx = {
        let mut cur = o.child_cursor.lock().unwrap_or_else(|e| e.into_inner());
        let i = *cur;
        if i >= o.obj.children.len() {
            return DXFILEERR_NOMOREOBJECTS;
        }
        *cur += 1;
        i
    };
    match &o.obj.children[idx] {
        XChild::Data(child) => {
            out_child.write_unaligned(new_xfile_data(child.clone(), o.all_objects.clone()));
            S_OK
        }
        XChild::Ref { name, target_id } => {
            out_child.write_unaligned(new_xfile_ref(
                name.clone(),
                *target_id,
                o.all_objects.clone(),
            ));
            S_OK
        }
    }
}

unsafe extern "win64" fn data_not_impl() -> HRESULT {
    E_NOTIMPL
}

fn data_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            data_qi as *const () as usize,
            com_add_ref::<XFileDataInner> as *const () as usize,
            com_release::<XFileDataInner> as *const () as usize,
            data_get_name as *const () as usize,
            data_get_id as *const () as usize,
            data_get_data as *const () as usize,
            data_get_type as *const () as usize,
            data_get_next_object as *const () as usize,
            data_not_impl as *const () as usize, // AddDataObject
            data_not_impl as *const () as usize, // AddDataReference
            data_not_impl as *const () as usize, // AddBinaryObject
        ]
    })
}

fn new_xfile_data(obj: Arc<XObject>, all_objects: Arc<Vec<Arc<XObject>>>) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    ComObj::new(
        data_vtable(),
        XFileDataInner {
            obj,
            all_objects,
            child_cursor: Mutex::new(0),
        },
    ) as *mut c_void
}

// IDirectXFileDataReference (6 slots)

struct XFileRefInner {
    name: String,
    target_id: Option<Guid>,
    all_objects: Arc<Vec<Arc<XObject>>>,
}

impl Drop for XFileRefInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PXFileRef = *mut ComObj<XFileRefInner>;

unsafe extern "win64" fn ref_qi(
    this: PXFileRef,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    static IIDS: [Guid; 2] = [IID_IDirectXFileDataReference, IID_IDirectXFileObject];
    qi_helper(this, riid, ppv, &IIDS)
}

unsafe extern "win64" fn ref_get_name(
    this: PXFileRef,
    buf: *mut u8,
    len_ptr: *mut u32,
) -> HRESULT {
    let o = ComObj::inner(this);
    copy_name_out(&o.name, buf, len_ptr)
}

unsafe extern "win64" fn ref_get_id(this: PXFileRef, out_id: *mut Guid) -> HRESULT {
    if out_id.is_null() {
        return DXFILEERR_BADVALUE;
    }
    let o = ComObj::inner(this);
    write_guid(out_id, o.target_id.unwrap_or_default());
    S_OK
}

fn find_obj_recursive(objs: &[Arc<XObject>], name: &str, id: Option<Guid>) -> Option<Arc<XObject>> {
    for o in objs {
        if let Some(g) = id {
            if o.id == g {
                return Some(o.clone());
            }
        }
        if !name.is_empty() && o.name == name {
            return Some(o.clone());
        }
        for c in &o.children {
            if let XChild::Data(ch) = c {
                if let Some(found) = find_obj_recursive(std::slice::from_ref(ch), name, id) {
                    return Some(found);
                }
            }
        }
    }
    None
}

unsafe extern "win64" fn ref_resolve(this: PXFileRef, out_data: *mut *mut c_void) -> HRESULT {
    write_null_out(out_data);
    if out_data.is_null() {
        return DXFILEERR_BADVALUE;
    }
    let o = ComObj::inner(this);
    if let Some(target) = find_obj_recursive(&o.all_objects, &o.name, o.target_id) {
        out_data.write_unaligned(new_xfile_data(target, o.all_objects.clone()));
        S_OK
    } else {
        DXFILEERR_NOTFOUND
    }
}

fn ref_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ref_qi as *const () as usize,
            com_add_ref::<XFileRefInner> as *const () as usize,
            com_release::<XFileRefInner> as *const () as usize,
            ref_get_name as *const () as usize,
            ref_get_id as *const () as usize,
            ref_resolve as *const () as usize,
        ]
    })
}

fn new_xfile_ref(
    name: String,
    target_id: Option<Guid>,
    all_objects: Arc<Vec<Arc<XObject>>>,
) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    ComObj::new(
        ref_vtable(),
        XFileRefInner {
            name,
            target_id,
            all_objects,
        },
    ) as *mut c_void
}

// IDirectXFileEnumObject (6 slots)

struct XFileEnumInner {
    objects: Arc<Vec<Arc<XObject>>>,
    cursor: Mutex<usize>,
}

impl Drop for XFileEnumInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PXFileEnum = *mut ComObj<XFileEnumInner>;

unsafe extern "win64" fn enum_qi(
    this: PXFileEnum,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    static IIDS: [Guid; 1] = [IID_IDirectXFileEnumObject];
    qi_helper(this, riid, ppv, &IIDS)
}

unsafe extern "win64" fn enum_get_next(this: PXFileEnum, out_data: *mut *mut c_void) -> HRESULT {
    write_null_out(out_data);
    if out_data.is_null() {
        return DXFILEERR_BADVALUE;
    }
    let o = ComObj::inner(this);
    let idx = {
        let mut cur = o.cursor.lock().unwrap_or_else(|e| e.into_inner());
        let i = *cur;
        if i >= o.objects.len() {
            return DXFILEERR_NOMOREOBJECTS;
        }
        *cur += 1;
        i
    };
    out_data.write_unaligned(new_xfile_data(o.objects[idx].clone(), o.objects.clone()));
    S_OK
}

unsafe extern "win64" fn enum_get_by_id(
    this: PXFileEnum,
    id: *const Guid,
    out_data: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_data);
    let Some(g) = read_guid(id) else {
        return DXFILEERR_BADVALUE;
    };
    if out_data.is_null() {
        return DXFILEERR_BADVALUE;
    }
    let o = ComObj::inner(this);
    if let Some(found) = find_obj_recursive(&o.objects, "", Some(g)) {
        out_data.write_unaligned(new_xfile_data(found, o.objects.clone()));
        S_OK
    } else {
        DXFILEERR_NOTFOUND
    }
}

unsafe extern "win64" fn enum_get_by_name(
    this: PXFileEnum,
    name: *const u8,
    out_data: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_data);
    if name.is_null() || out_data.is_null() {
        return DXFILEERR_BADVALUE;
    }
    let n = from_ansi(name);
    let o = ComObj::inner(this);
    if let Some(found) = find_obj_recursive(&o.objects, &n, None) {
        out_data.write_unaligned(new_xfile_data(found, o.objects.clone()));
        S_OK
    } else {
        DXFILEERR_NOTFOUND
    }
}

fn enum_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            enum_qi as *const () as usize,
            com_add_ref::<XFileEnumInner> as *const () as usize,
            com_release::<XFileEnumInner> as *const () as usize,
            enum_get_next as *const () as usize,
            enum_get_by_id as *const () as usize,
            enum_get_by_name as *const () as usize,
        ]
    })
}

// IDirectXFile (6 slots)

struct DirectXFileInner {
    templates: Mutex<HashMap<String, XTemplate>>,
}

impl Drop for DirectXFileInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PDirectXFile = *mut ComObj<DirectXFileInner>;

unsafe extern "win64" fn xfile_qi(
    this: PDirectXFile,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    static IIDS: [Guid; 1] = [IID_IDirectXFile];
    qi_helper(this, riid, ppv, &IIDS)
}

unsafe extern "win64" fn xfile_create_enum_object(
    this: PDirectXFile,
    src: *mut c_void,
    options: u32,
    out_enum: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_enum);
    if src.is_null() || out_enum.is_null() {
        return DXFILEERR_BADVALUE;
    }
    let load_mode = options & 0xF;
    let raw: Vec<u8> = match load_mode {
        DXFILELOAD_FROMMEMORY => {
            let mem = (src as *const DXFILELOADMEMORY).read_unaligned();
            if mem.lpMemory.is_null() || mem.dSize == 0 {
                return DXFILEERR_BADVALUE;
            }
            std::slice::from_raw_parts(mem.lpMemory as *const u8, mem.dSize as usize).to_vec()
        }
        DXFILELOAD_FROMFILE => match read_win_file_a(src as *const u8) {
            Ok(b) => b,
            Err(_) => return DXFILEERR_FILENOTFOUND,
        },
        DXFILELOAD_FROMRESOURCE => {
            let r = (src as *const DXFILELOADRESOURCE).read_unaligned();
            let hrsrc = crate::kernel32::module::FindResourceA(r.hModule, r.lpName, r.lpType);
            if hrsrc.is_null() {
                return DXFILEERR_RESOURCENOTFOUND;
            }
            let sz = crate::kernel32::module::SizeofResource(r.hModule, hrsrc) as usize;
            let hg = crate::kernel32::module::LoadResource(r.hModule, hrsrc);
            if hg.is_null() || sz == 0 {
                return DXFILEERR_RESOURCENOTFOUND;
            }
            let ptr = crate::kernel32::module::LockResource(hg);
            if ptr.is_null() {
                return DXFILEERR_RESOURCENOTFOUND;
            }
            std::slice::from_raw_parts(ptr as *const u8, sz).to_vec()
        }
        _ => return DXFILEERR_BADVALUE,
    };

    let o = ComObj::inner(this);
    let mut tmpls = o.templates.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let objs = match parse_xof_buffer(&raw, &mut tmpls, false) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let enum_ptr = ComObj::new(
        enum_vtable(),
        XFileEnumInner {
            objects: Arc::new(objs),
            cursor: Mutex::new(0),
        },
    ) as *mut c_void;
    out_enum.write_unaligned(enum_ptr);
    S_OK
}

unsafe extern "win64" fn xfile_create_save_object(
    _this: PDirectXFile,
    filename: *const u8,
    _format: u32,
    out_save: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_save);
    if filename.is_null() || out_save.is_null() {
        return DXFILEERR_BADVALUE;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn xfile_register_templates(
    this: PDirectXFile,
    data: *const c_void,
    size: u32,
) -> HRESULT {
    if data.is_null() || size == 0 {
        return DXFILEERR_BADVALUE;
    }
    let slice = std::slice::from_raw_parts(data as *const u8, size as usize);
    let o = ComObj::inner(this);
    let mut guard = o.templates.lock().unwrap_or_else(|e| e.into_inner());
    match parse_xof_buffer(slice, &mut guard, true) {
        Ok(_) => S_OK,
        Err(hr) => hr,
    }
}

fn xfile_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            xfile_qi as *const () as usize,
            com_add_ref::<DirectXFileInner> as *const () as usize,
            com_release::<DirectXFileInner> as *const () as usize,
            xfile_create_enum_object as *const () as usize,
            xfile_create_save_object as *const () as usize,
            xfile_register_templates as *const () as usize,
        ]
    })
}

fn create_xfile_instance() -> PDirectXFile {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let mut initial = HashMap::new();
    initial.insert(
        "header".to_string(),
        XTemplate {
            guid: TID_DXFILEHeader,
            fields: vec![
                XTemplateField { ty: "WORD".to_string(), name: "major".to_string() },
                XTemplateField { ty: "WORD".to_string(), name: "minor".to_string() },
                XTemplateField { ty: "DWORD".to_string(), name: "flags".to_string() },
            ],
        },
    );
    ComObj::new(
        xfile_vtable(),
        DirectXFileInner {
            templates: Mutex::new(initial),
        },
    )
}

// ============================================================================
// DLL Exports
// ============================================================================

pub unsafe extern "win64" fn DirectXFileCreate(out_dxf: *mut *mut c_void) -> HRESULT {
    write_null_out(out_dxf);
    if out_dxf.is_null() {
        return E_INVALIDARG;
    }
    out_dxf.write_unaligned(create_xfile_instance() as *mut c_void);
    S_OK
}

struct XofClassFactoryInner;
type PXofClassFactory = *mut ComObj<XofClassFactoryInner>;

unsafe extern "win64" fn cf_qi(
    this: PXofClassFactory,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    static IIDS: [Guid; 1] = [IID_IClassFactory];
    qi_helper(this, riid, ppv, &IIDS)
}

unsafe extern "win64" fn cf_create_instance(
    _this: PXofClassFactory,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let inst = create_xfile_instance();
    let hr = xfile_qi(inst, riid, ppv);
    ComObj::release(inst);
    hr
}

unsafe extern "win64" fn cf_lock_server(_this: PXofClassFactory, _lock: i32) -> HRESULT {
    S_OK
}

fn cf_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<XofClassFactoryInner> as *const () as usize,
            com_release::<XofClassFactoryInner> as *const () as usize,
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
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if clsid != CLSID_CDirectXFile {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let cf = ComObj::new(cf_vtable(), XofClassFactoryInner);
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

// ============================================================================
// Unit Tests (MUST remain at the VERY BOTTOM for build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;

    #[test]
    fn parse_text_x_file_templates_objects_and_references() {
        unsafe {
            let mut dxf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DirectXFileCreate(&mut dxf), S_OK);
            assert!(!dxf.is_null());

            let vtbl = *(dxf as *const *const *const c_void);
            let create_enum: unsafe extern "win64" fn(
                *mut c_void,
                *mut c_void,
                u32,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(*vtbl.add(3));
            let reg_tmpls: unsafe extern "win64" fn(*mut c_void, *const c_void, u32) -> HRESULT =
                std::mem::transmute(*vtbl.add(5));

            let tmpl_src = concat!(
                "xof 0302txt 0032\n",
                "template Vector {\n",
                " <3d82ab5e-62da-11cf-ab39-0020af71e433>\n",
                " FLOAT x;\n",
                " FLOAT y;\n",
                " FLOAT z;\n",
                "}\n",
                "template Group {\n",
                " <11111111-2222-3333-4444-555555555555>\n",
                " DWORD id;\n",
                " [...]\n",
                "}\n",
            );
            assert_eq!(
                reg_tmpls(dxf, tmpl_src.as_ptr() as *const c_void, tmpl_src.len() as u32),
                S_OK
            );

            let doc_src = concat!(
                "xof 0302txt 0032\n",
                "Vector MyVec {\n",
                " 1.0; 2.0; 3.0;\n",
                "}\n",
                "Group MyGroup {\n",
                " 7;\n",
                " { MyVec }\n",
                "}\n",
            );
            let mut mem = DXFILELOADMEMORY {
                lpMemory: doc_src.as_ptr() as *const c_void,
                dSize: doc_src.len() as u32,
            };
            let mut enum_obj: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                create_enum(
                    dxf,
                    &mut mem as *mut DXFILELOADMEMORY as *mut c_void,
                    DXFILELOAD_FROMMEMORY,
                    &mut enum_obj
                ),
                S_OK
            );
            assert!(!enum_obj.is_null());

            let evtbl = *(enum_obj as *const *const *const c_void);
            let get_next: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(*evtbl.add(3));
            let get_by_name: unsafe extern "win64" fn(
                *mut c_void,
                *const u8,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(*evtbl.add(5));

            // First object: MyVec
            let mut obj1: *mut c_void = std::ptr::null_mut();
            assert_eq!(get_next(enum_obj, &mut obj1), S_OK);
            let dvtbl = *(obj1 as *const *const *const c_void);
            let get_name: unsafe extern "win64" fn(*mut c_void, *mut u8, *mut u32) -> HRESULT =
                std::mem::transmute(*dvtbl.add(3));
            let get_data: unsafe extern "win64" fn(
                *mut c_void,
                *const u8,
                *mut u32,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(*dvtbl.add(5));
            let get_type: unsafe extern "win64" fn(*mut c_void, *mut *const Guid) -> HRESULT =
                std::mem::transmute(*dvtbl.add(6));

            let mut nlen = 0u32;
            assert_eq!(get_name(obj1, std::ptr::null_mut(), &mut nlen), S_OK);
            assert_eq!(nlen, 6);
            let mut nbuf = vec![0u8; 6];
            assert_eq!(get_name(obj1, nbuf.as_mut_ptr(), &mut nlen), S_OK);
            assert_eq!(&nbuf[..5], b"MyVec");

            let mut ty_ptr: *const Guid = std::ptr::null();
            assert_eq!(get_type(obj1, &mut ty_ptr), S_OK);
            assert_eq!(ty_ptr.read_unaligned(), guid("3d82ab5e-62da-11cf-ab39-0020af71e433"));

            let mut sz = 0u32;
            let mut ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(get_data(obj1, std::ptr::null(), &mut sz, &mut ptr), S_OK);
            assert_eq!(sz, 12);
            let f0 = (ptr as *const f32).read_unaligned();
            let f1 = (ptr as *const f32).add(1).read_unaligned();
            let f2 = (ptr as *const f32).add(2).read_unaligned();
            assert!((f0 - 1.0).abs() < 1e-6 && (f1 - 2.0).abs() < 1e-6 && (f2 - 3.0).abs() < 1e-6);

            // Second object: MyGroup with reference child { MyVec }
            let mut grp: *mut c_void = std::ptr::null_mut();
            assert_eq!(get_by_name(enum_obj, b"MyGroup\0".as_ptr(), &mut grp), S_OK);
            let get_child: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(*dvtbl.add(7));
            let mut child_ref: *mut c_void = std::ptr::null_mut();
            assert_eq!(get_child(grp, &mut child_ref), S_OK);

            // Resolve reference -> MyVec
            let rvtbl = *(child_ref as *const *const *const c_void);
            let resolve: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(*rvtbl.add(5));
            let mut resolved: *mut c_void = std::ptr::null_mut();
            assert_eq!(resolve(child_ref, &mut resolved), S_OK);
            assert!(!resolved.is_null());

            assert_eq!(com_call_release(resolved), 0);
            assert_eq!(com_call_release(child_ref), 0);
            assert_eq!(com_call_release(grp), 0);
            assert_eq!(com_call_release(obj1), 0);
            assert_eq!(com_call_release(enum_obj), 0);
            assert_eq!(com_call_release(dxf), 0);
        }
    }

    #[test]
    fn class_factory_creates_idirectxfile() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_CDirectXFile, &IID_IClassFactory, &mut cf), S_OK);
            let vtbl = *(cf as *const *const *const c_void);
            let create: unsafe extern "win64" fn(
                *mut c_void,
                *mut c_void,
                *const Guid,
                *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(*vtbl.add(3));
            let mut inst: *mut c_void = std::ptr::null_mut();
            assert_eq!(create(cf, std::ptr::null_mut(), &IID_IDirectXFile, &mut inst), S_OK);
            assert!(!inst.is_null());
            assert_eq!(DllCanUnloadNow(), S_FALSE);
            assert_eq!(com_call_release(inst), 0);
            assert_eq!(com_call_release(cf), 0);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn exports_present_in_d3dxof_table() {
        for sym in [
            "DirectXFileCreate",
            "DllGetClassObject",
            "DllCanUnloadNow",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(crate::lookup("d3dxof.dll", sym).is_some(), "missing d3dxof.dll!{sym}");
        }
    }
}
