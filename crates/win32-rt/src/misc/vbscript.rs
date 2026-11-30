// Ported from Wine 11.23 dlls/vbscript/ (LGPL-2.1-or-later)
//! `vbscript.dll`: Microsoft VBScript ActiveScript COM engine (`IActiveScript`,
//! `IActiveScriptParse64`, `IActiveScriptProperty`, `IObjectSafety`) and
//! `VBScript.RegExp` (`IRegExp` / `IRegExp2`, `IMatch2`, `IMatchCollection2`, `ISubMatches`).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_call_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once,
    write_null_out, ComObj, Guid, IID_IClassFactory, IID_IDispatch, IID_IUnknown,
};
use crate::misc::dispex::{DispatchExStore, ScriptVal};
use crate::misc::jscript::{create_active_script_engine, ActiveScriptConfig};
use crate::misc::oleaut32::{SysAllocString, SysFreeString, VariantInit};
use crate::strings::{from_wide, to_wide_z};
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs & IIDs (Wine 11.23 dlls/vbscript/vbscript_classes.idl & vbsregexp55.idl)
// ---------------------------------------------------------------------------

pub const CLSID_VBScript: Guid = guid("b54f3741-5b07-11cf-a4b0-00aa004a55e8");
pub const CLSID_VBScriptAuthor: Guid = guid("b54f3742-5b07-11cf-a4b0-00aa004a55e8");
pub const CLSID_VBScriptEncode: Guid = guid("b54f3743-5b07-11cf-a4b0-00aa004a55e8");
pub const CLSID_VBScriptRegExp: Guid = guid("3f4daca4-160d-11d2-a8e9-00104b365c9f");

pub const IID_IRegExp: Guid = guid("3f4daca0-160d-11d2-a8e9-00104b365c9f");
pub const IID_IMatch: Guid = guid("3f4daca1-160d-11d2-a8e9-00104b365c9f");
pub const IID_IMatchCollection: Guid = guid("3f4daca2-160d-11d2-a8e9-00104b365c9f");
pub const IID_IRegExp2: Guid = guid("3f4dacb0-160d-11d2-a8e9-00104b365c9f");
pub const IID_IMatch2: Guid = guid("3f4dacb1-160d-11d2-a8e9-00104b365c9f");
pub const IID_IMatchCollection2: Guid = guid("3f4dacb2-160d-11d2-a8e9-00104b365c9f");
pub const IID_ISubMatches: Guid = guid("3f4dacb3-160d-11d2-a8e9-00104b365c9f");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const DISP_E_UNKNOWNNAME: HRESULT = 0x8002_0006u32 as i32;
const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as i32;
const CTL_E_INVALIDPROCEDURECALL: HRESULT = 0x800A_0005u32 as i32;

const VARIANT_TRUE: i16 = -1;
const VARIANT_FALSE: i16 = 0;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

unsafe fn alloc_bstr(s: &str) -> *mut u16 {
    let w = to_wide_z(s);
    SysAllocString(w.as_ptr())
}

unsafe fn write_bstr_out(out: *mut *mut u16, s: &str) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let b = alloc_bstr(s);
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(out, b);
    S_OK
}

// Generic IDispatch defaults.
unsafe extern "win64" fn disp_get_type_info_count<T>(
    _this: *mut ComObj<T>,
    pctinfo: *mut u32,
) -> HRESULT {
    if pctinfo.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pctinfo, 0);
    S_OK
}
unsafe extern "win64" fn disp_get_type_info<T>(
    _this: *mut ComObj<T>,
    _i: u32,
    _lcid: u32,
    ppt: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppt);
    E_NOTIMPL
}
unsafe extern "win64" fn disp_get_ids_of_names_none<T>(
    _this: *mut ComObj<T>,
    _riid: *const Guid,
    _names: *mut *mut u16,
    cnames: u32,
    _lcid: u32,
    rgdispid: *mut i32,
) -> HRESULT {
    if !rgdispid.is_null() {
        for i in 0..cnames as usize {
            std::ptr::write_unaligned(rgdispid.add(i), -1);
        }
    }
    DISP_E_UNKNOWNNAME
}
unsafe extern "win64" fn disp_invoke_none<T>(
    _this: *mut ComObj<T>,
    _dispid: i32,
    _riid: *const Guid,
    _lcid: u32,
    _flags: u16,
    _params: *mut c_void,
    _res: *mut u8,
    _excep: *mut c_void,
    _arg_err: *mut u32,
) -> HRESULT {
    DISP_E_MEMBERNOTFOUND
}

// ---------------------------------------------------------------------------
// Lightweight Pure-Rust VBScript Evaluator (case-insensitive)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum VbsTok {
    Ident(String),
    Num(f64),
    Str(String),
    Plus,
    Minus,
    Star,
    Slash,
    Backslash,
    Amp,
    LParen,
    RParen,
    Comma,
    Colon,
    Newline,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

fn lex_vbs(src: &str) -> Result<Vec<VbsTok>, String> {
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < chars.len() {
        let c = chars[i];
        if c == '\r' || c == '\n' {
            out.push(VbsTok::Newline);
            i += 1;
            continue;
        }
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        // VBScript line comment '
        if c == '\'' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        // String literal "..." with "" escape
        if c == '"' {
            i += 1;
            let mut s = String::new();
            while i < chars.len() {
                if chars[i] == '"' {
                    if i + 1 < chars.len() && chars[i + 1] == '"' {
                        s.push('"');
                        i += 2;
                    } else {
                        i += 1;
                        break;
                    }
                } else {
                    s.push(chars[i]);
                    i += 1;
                }
            }
            out.push(VbsTok::Str(s));
            continue;
        }
        // Hex literal &H...
        if c == '&' && i + 1 < chars.len() && (chars[i + 1] == 'h' || chars[i + 1] == 'H') {
            i += 2;
            let start = i;
            while i < chars.len() && chars[i].is_ascii_hexdigit() {
                i += 1;
            }
            let hs: String = chars[start..i].iter().collect();
            let v = u64::from_str_radix(&hs, 16).map_err(|e| e.to_string())?;
            out.push(VbsTok::Num(v as f64));
            continue;
        }
        // Number
        if c.is_ascii_digit() {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            let ns: String = chars[start..i].iter().collect();
            let v = ns.parse::<f64>().map_err(|e| e.to_string())?;
            out.push(VbsTok::Num(v));
            continue;
        }
        // Identifier
        if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let id: String = chars[start..i].iter().collect();
            if id.eq_ignore_ascii_case("rem") {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            out.push(VbsTok::Ident(id));
            continue;
        }
        let next = chars.get(i + 1).copied();
        match (c, next) {
            ('<', Some('>')) => {
                out.push(VbsTok::Ne);
                i += 2;
            }
            ('<', Some('=')) => {
                out.push(VbsTok::Le);
                i += 2;
            }
            ('>', Some('=')) => {
                out.push(VbsTok::Ge);
                i += 2;
            }
            ('+', _) => {
                out.push(VbsTok::Plus);
                i += 1;
            }
            ('-', _) => {
                out.push(VbsTok::Minus);
                i += 1;
            }
            ('*', _) => {
                out.push(VbsTok::Star);
                i += 1;
            }
            ('/', _) => {
                out.push(VbsTok::Slash);
                i += 1;
            }
            ('\\', _) => {
                out.push(VbsTok::Backslash);
                i += 1;
            }
            ('&', _) => {
                out.push(VbsTok::Amp);
                i += 1;
            }
            ('(', _) => {
                out.push(VbsTok::LParen);
                i += 1;
            }
            (')', _) => {
                out.push(VbsTok::RParen);
                i += 1;
            }
            (',', _) => {
                out.push(VbsTok::Comma);
                i += 1;
            }
            (':', _) => {
                out.push(VbsTok::Colon);
                i += 1;
            }
            ('=', _) => {
                out.push(VbsTok::Eq);
                i += 1;
            }
            ('<', _) => {
                out.push(VbsTok::Lt);
                i += 1;
            }
            ('>', _) => {
                out.push(VbsTok::Gt);
                i += 1;
            }
            _ => return Err(format!("unexpected character '{c}'")),
        }
    }
    Ok(out)
}

fn vbs_num(v: f64) -> ScriptVal {
    if v.is_finite() && v.fract() == 0.0 && v >= i32::MIN as f64 && v <= i32::MAX as f64 {
        ScriptVal::Int(v as i32)
    } else {
        ScriptVal::Float(v)
    }
}

fn vbs_str(v: &ScriptVal) -> String {
    match v {
        ScriptVal::Empty => String::new(),
        ScriptVal::Null => String::new(),
        ScriptVal::Bool(b) => if *b { "True".to_string() } else { "False".to_string() },
        ScriptVal::Int(n) => n.to_string(),
        ScriptVal::Float(f) => format!("{f}"),
        ScriptVal::Str(s) => s.clone(),
        ScriptVal::Dispatch(_) | ScriptVal::Unknown(_) => String::new(),
    }
}

struct VbsEval<'a> {
    toks: Vec<VbsTok>,
    pos: usize,
    globals: &'a Arc<Mutex<DispatchExStore>>,
}

impl<'a> VbsEval<'a> {
    fn peek(&self) -> Option<&VbsTok> {
        self.toks.get(self.pos)
    }
    fn bump(&mut self) -> Option<VbsTok> {
        let t = self.toks.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }
    fn eval_program(&mut self) -> Result<ScriptVal, String> {
        let mut last = ScriptVal::Empty;
        while self.pos < self.toks.len() {
            while matches!(self.peek(), Some(VbsTok::Newline | VbsTok::Colon)) {
                self.bump();
            }
            if self.pos >= self.toks.len() {
                break;
            }
            last = self.eval_stmt()?;
            while matches!(self.peek(), Some(VbsTok::Newline | VbsTok::Colon)) {
                self.bump();
            }
        }
        Ok(last)
    }
    fn eval_stmt(&mut self) -> Result<ScriptVal, String> {
        if let Some(VbsTok::Ident(kw)) = self.peek().cloned() {
            if kw.eq_ignore_ascii_case("dim") || kw.eq_ignore_ascii_case("option") {
                self.bump();
                if kw.eq_ignore_ascii_case("option") {
                    while let Some(t) = self.peek() {
                        if matches!(t, VbsTok::Newline | VbsTok::Colon) {
                            break;
                        }
                        self.bump();
                    }
                    return Ok(ScriptVal::Empty);
                }
                loop {
                    if let Some(VbsTok::Ident(name)) = self.bump() {
                        let old = self
                            .globals
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .set_by_name(&name, ScriptVal::Empty);
                        drop(old);
                    }
                    if matches!(self.peek(), Some(VbsTok::Comma)) {
                        self.bump();
                    } else {
                        break;
                    }
                }
                return Ok(ScriptVal::Empty);
            }
            if kw.eq_ignore_ascii_case("set") || kw.eq_ignore_ascii_case("let") {
                self.bump();
            }
        }
        if let (Some(VbsTok::Ident(name)), Some(VbsTok::Eq)) =
            (self.toks.get(self.pos).cloned(), self.toks.get(self.pos + 1))
        {
            self.pos += 2;
            let val = self.eval_or()?;
            let old = self
                .globals
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_by_name(&name, val.clone());
            drop(old);
            return Ok(val);
        }
        self.eval_or()
    }
    fn eval_or(&mut self) -> Result<ScriptVal, String> {
        let mut lhs = self.eval_and()?;
        while matches!(self.peek(), Some(VbsTok::Ident(s)) if s.eq_ignore_ascii_case("or")) {
            self.bump();
            let rhs = self.eval_and()?;
            lhs = ScriptVal::Bool(lhs.as_bool() || rhs.as_bool());
        }
        Ok(lhs)
    }
    fn eval_and(&mut self) -> Result<ScriptVal, String> {
        let mut lhs = self.eval_not()?;
        while matches!(self.peek(), Some(VbsTok::Ident(s)) if s.eq_ignore_ascii_case("and")) {
            self.bump();
            let rhs = self.eval_not()?;
            lhs = ScriptVal::Bool(lhs.as_bool() && rhs.as_bool());
        }
        Ok(lhs)
    }
    fn eval_not(&mut self) -> Result<ScriptVal, String> {
        if matches!(self.peek(), Some(VbsTok::Ident(s)) if s.eq_ignore_ascii_case("not")) {
            self.bump();
            return Ok(ScriptVal::Bool(!self.eval_not()?.as_bool()));
        }
        self.eval_cmp()
    }
    fn eval_cmp(&mut self) -> Result<ScriptVal, String> {
        let mut lhs = self.eval_concat()?;
        while let Some(op @ (VbsTok::Eq | VbsTok::Ne | VbsTok::Lt | VbsTok::Le | VbsTok::Gt | VbsTok::Ge)) =
            self.peek().cloned()
        {
            self.bump();
            let rhs = self.eval_concat()?;
            let b = match (&lhs, &rhs) {
                (ScriptVal::Str(a), ScriptVal::Str(b)) => match op {
                    VbsTok::Eq => a == b,
                    VbsTok::Ne => a != b,
                    VbsTok::Lt => a < b,
                    VbsTok::Le => a <= b,
                    VbsTok::Gt => a > b,
                    VbsTok::Ge => a >= b,
                    _ => false,
                },
                _ => {
                    let (a, b) = (lhs.as_f64(), rhs.as_f64());
                    match op {
                        VbsTok::Eq => a == b,
                        VbsTok::Ne => a != b,
                        VbsTok::Lt => a < b,
                        VbsTok::Le => a <= b,
                        VbsTok::Gt => a > b,
                        VbsTok::Ge => a >= b,
                        _ => false,
                    }
                }
            };
            lhs = ScriptVal::Bool(b);
        }
        Ok(lhs)
    }
    fn eval_concat(&mut self) -> Result<ScriptVal, String> {
        let mut lhs = self.eval_add()?;
        while matches!(self.peek(), Some(VbsTok::Amp)) {
            self.bump();
            let rhs = self.eval_add()?;
            lhs = ScriptVal::Str(format!("{}{}", vbs_str(&lhs), vbs_str(&rhs)));
        }
        Ok(lhs)
    }
    fn eval_add(&mut self) -> Result<ScriptVal, String> {
        let mut lhs = self.eval_mul()?;
        while let Some(op @ (VbsTok::Plus | VbsTok::Minus)) = self.peek().cloned() {
            self.bump();
            let rhs = self.eval_mul()?;
            lhs = match op {
                VbsTok::Plus => {
                    if matches!(lhs, ScriptVal::Str(_)) && matches!(rhs, ScriptVal::Str(_)) {
                        ScriptVal::Str(format!("{}{}", vbs_str(&lhs), vbs_str(&rhs)))
                    } else {
                        vbs_num(lhs.as_f64() + rhs.as_f64())
                    }
                }
                VbsTok::Minus => vbs_num(lhs.as_f64() - rhs.as_f64()),
                _ => unreachable!(),
            };
        }
        Ok(lhs)
    }
    fn eval_mul(&mut self) -> Result<ScriptVal, String> {
        let mut lhs = self.eval_unary()?;
        loop {
            match self.peek().cloned() {
                Some(VbsTok::Star) => {
                    self.bump();
                    let rhs = self.eval_unary()?;
                    lhs = vbs_num(lhs.as_f64() * rhs.as_f64());
                }
                Some(VbsTok::Slash) => {
                    self.bump();
                    let rhs = self.eval_unary()?;
                    lhs = vbs_num(lhs.as_f64() / rhs.as_f64());
                }
                Some(VbsTok::Backslash) => {
                    self.bump();
                    let rhs = self.eval_unary()?;
                    let a = lhs.as_f64() as i64;
                    let b = rhs.as_f64() as i64;
                    let q = a
                        .checked_div(b)
                        .ok_or_else(|| "division overflow or by zero".to_string())?;
                    lhs = vbs_num(q as f64);
                }
                Some(VbsTok::Ident(ref s)) if s.eq_ignore_ascii_case("mod") => {
                    self.bump();
                    let rhs = self.eval_unary()?;
                    let a = lhs.as_f64() as i64;
                    let b = rhs.as_f64() as i64;
                    let r = a
                        .checked_rem(b)
                        .ok_or_else(|| "modulo overflow or by zero".to_string())?;
                    lhs = vbs_num(r as f64);
                }
                _ => break,
            }
        }
        Ok(lhs)
    }
    fn eval_unary(&mut self) -> Result<ScriptVal, String> {
        match self.peek().cloned() {
            Some(VbsTok::Minus) => {
                self.bump();
                Ok(vbs_num(-self.eval_unary()?.as_f64()))
            }
            Some(VbsTok::Plus) => {
                self.bump();
                Ok(vbs_num(self.eval_unary()?.as_f64()))
            }
            _ => self.eval_primary(),
        }
    }
    fn eval_args(&mut self) -> Result<Vec<ScriptVal>, String> {
        let mut args = Vec::new();
        if !matches!(self.peek(), Some(VbsTok::RParen)) {
            loop {
                args.push(self.eval_or()?);
                if matches!(self.peek(), Some(VbsTok::Comma)) {
                    self.bump();
                } else {
                    break;
                }
            }
        }
        if !matches!(self.bump(), Some(VbsTok::RParen)) {
            return Err("expected ')'".to_string());
        }
        Ok(args)
    }
    fn eval_primary(&mut self) -> Result<ScriptVal, String> {
        match self.bump() {
            Some(VbsTok::Num(n)) => Ok(vbs_num(n)),
            Some(VbsTok::Str(s)) => Ok(ScriptVal::Str(s)),
            Some(VbsTok::LParen) => {
                let v = self.eval_or()?;
                if !matches!(self.bump(), Some(VbsTok::RParen)) {
                    return Err("expected ')'".to_string());
                }
                Ok(v)
            }
            Some(VbsTok::Ident(id)) => {
                if matches!(self.peek(), Some(VbsTok::LParen)) {
                    self.bump();
                    let args = self.eval_args()?;
                    let lower = id.to_ascii_lowercase();
                    return Ok(match lower.as_str() {
                        "len" => {
                            let s = args.first().map(vbs_str).unwrap_or_default();
                            ScriptVal::Int(s.chars().count() as i32)
                        }
                        "ucase" => ScriptVal::Str(args.first().map(vbs_str).unwrap_or_default().to_uppercase()),
                        "lcase" => ScriptVal::Str(args.first().map(vbs_str).unwrap_or_default().to_lowercase()),
                        "trim" => ScriptVal::Str(args.first().map(vbs_str).unwrap_or_default().trim().to_string()),
                        "left" => {
                            let s = args.first().map(vbs_str).unwrap_or_default();
                            let n = args.get(1).map(|v| v.as_f64().max(0.0) as usize).unwrap_or(0);
                            ScriptVal::Str(s.chars().take(n).collect())
                        }
                        "right" => {
                            let s = args.first().map(vbs_str).unwrap_or_default();
                            let chars: Vec<char> = s.chars().collect();
                            let n = args.get(1).map(|v| v.as_f64().max(0.0) as usize).unwrap_or(0);
                            let start = chars.len().saturating_sub(n);
                            ScriptVal::Str(chars[start..].iter().collect())
                        }
                        "mid" => {
                            let s = args.first().map(vbs_str).unwrap_or_default();
                            let chars: Vec<char> = s.chars().collect();
                            let start1 = args.get(1).map(|v| v.as_f64().max(1.0) as usize).unwrap_or(1);
                            let start = start1.saturating_sub(1).min(chars.len());
                            let len = args.get(2).map(|v| v.as_f64().max(0.0) as usize).unwrap_or(chars.len() - start);
                            let end = start.saturating_add(len).min(chars.len());
                            ScriptVal::Str(chars[start..end].iter().collect())
                        }
                        "cstr" => ScriptVal::Str(args.first().map(vbs_str).unwrap_or_default()),
                        "cint" | "clng" => ScriptVal::Int(args.first().map(|v| v.as_f64().round() as i32).unwrap_or(0)),
                        "cdbl" => ScriptVal::Float(args.first().map(ScriptVal::as_f64).unwrap_or(0.0)),
                        "abs" => vbs_num(args.first().map(ScriptVal::as_f64).unwrap_or(0.0).abs()),
                        _ => ScriptVal::Empty,
                    });
                }
                match id.to_ascii_lowercase().as_str() {
                    "true" => Ok(ScriptVal::Bool(true)),
                    "false" => Ok(ScriptVal::Bool(false)),
                    "empty" => Ok(ScriptVal::Empty),
                    "null" => Ok(ScriptVal::Null),
                    "vbcrlf" => Ok(ScriptVal::Str("\r\n".to_string())),
                    "vblf" => Ok(ScriptVal::Str("\n".to_string())),
                    "vbcr" => Ok(ScriptVal::Str("\r".to_string())),
                    "vbtab" => Ok(ScriptVal::Str("\t".to_string())),
                    _ => Ok(self
                        .globals
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get_by_name(&id)
                        .unwrap_or(ScriptVal::Empty)),
                }
            }
            _ => Err("unexpected token in VBScript".to_string()),
        }
    }
}

fn eval_vbs_source(
    src: &str,
    globals: &Arc<Mutex<DispatchExStore>>,
) -> Result<ScriptVal, String> {
    let toks = lex_vbs(src)?;
    let mut ev = VbsEval {
        toks,
        pos: 0,
        globals,
    };
    ev.eval_program()
}

// ---------------------------------------------------------------------------
// Pure-Rust Lightweight RegExp Matcher (for VBScript.RegExp)
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum Atom {
    Any,
    Lit(char),
    Digit,
    Word,
    Space,
    Class { chars: Vec<char>, ranges: Vec<(char, char)>, negated: bool },
}

#[derive(Clone)]
struct Token {
    atom: Atom,
    min: usize,
    max: Option<usize>,
}

fn parse_simple_regex(pat: &str) -> (bool, bool, Vec<Token>) {
    let mut chars: Vec<char> = pat.chars().collect();
    let anchored_start = chars.first() == Some(&'^');
    if anchored_start {
        chars.remove(0);
    }
    let anchored_end = chars.last() == Some(&'$')
        && !(chars.len() >= 2 && chars[chars.len() - 2] == '\\');
    if anchored_end {
        chars.pop();
    }
    let mut toks = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let atom = match chars[i] {
            '.' => {
                i += 1;
                Atom::Any
            }
            '\\' if i + 1 < chars.len() => {
                let nc = chars[i + 1];
                i += 2;
                match nc {
                    'd' => Atom::Digit,
                    'w' => Atom::Word,
                    's' => Atom::Space,
                    other => Atom::Lit(other),
                }
            }
            '[' => {
                i += 1;
                let negated = if i < chars.len() && chars[i] == '^' {
                    i += 1;
                    true
                } else {
                    false
                };
                let mut set_chars = Vec::new();
                let mut ranges = Vec::new();
                while i < chars.len() && chars[i] != ']' {
                    let c0 = chars[i];
                    if i + 2 < chars.len() && chars[i + 1] == '-' && chars[i + 2] != ']' {
                        ranges.push((c0, chars[i + 2]));
                        i += 3;
                    } else {
                        set_chars.push(c0);
                        i += 1;
                    }
                }
                if i < chars.len() && chars[i] == ']' {
                    i += 1;
                }
                Atom::Class { chars: set_chars, ranges, negated }
            }
            '(' | ')' => {
                i += 1;
                continue;
            }
            c => {
                i += 1;
                Atom::Lit(c)
            }
        };
        let (min, max) = if i < chars.len() {
            match chars[i] {
                '*' => {
                    i += 1;
                    (0, None)
                }
                '+' => {
                    i += 1;
                    (1, None)
                }
                '?' => {
                    i += 1;
                    (0, Some(1))
                }
                _ => (1, Some(1)),
            }
        } else {
            (1, Some(1))
        };
        toks.push(Token { atom, min, max });
    }
    (anchored_start, anchored_end, toks)
}

fn atom_matches(atom: &Atom, c: char, ignore_case: bool) -> bool {
    let cmp = |a: char, b: char| {
        if ignore_case {
            a.to_ascii_lowercase() == b.to_ascii_lowercase()
        } else {
            a == b
        }
    };
    match atom {
        Atom::Any => c != '\n' && c != '\r',
        Atom::Lit(l) => cmp(*l, c),
        Atom::Digit => c.is_ascii_digit(),
        Atom::Word => c.is_ascii_alphanumeric() || c == '_',
        Atom::Space => c.is_whitespace(),
        Atom::Class { chars, ranges, negated } => {
            let mut hit = chars.iter().any(|&x| cmp(x, c));
            if !hit {
                let lc = if ignore_case { c.to_ascii_lowercase() } else { c };
                hit = ranges.iter().any(|&(lo, hi)| {
                    let lo = if ignore_case { lo.to_ascii_lowercase() } else { lo };
                    let hi = if ignore_case { hi.to_ascii_lowercase() } else { hi };
                    lc >= lo && lc <= hi
                });
            }
            if *negated { !hit } else { hit }
        }
    }
}

fn match_from(
    toks: &[Token],
    ti: usize,
    text: &[char],
    pos: usize,
    anchored_end: bool,
    ignore_case: bool,
) -> Option<usize> {
    if ti == toks.len() {
        if !anchored_end || pos == text.len() {
            return Some(pos);
        }
        return None;
    }
    let tok = &toks[ti];
    let mut max_count = 0usize;
    let cap = tok.max.unwrap_or(text.len().saturating_sub(pos));
    while max_count < cap && pos + max_count < text.len() && atom_matches(&tok.atom, text[pos + max_count], ignore_case) {
        max_count += 1;
    }
    if max_count < tok.min {
        return None;
    }
    // Greedy backtracking
    for count in (tok.min..=max_count).rev() {
        if let Some(end) = match_from(toks, ti + 1, text, pos + count, anchored_end, ignore_case) {
            return Some(end);
        }
    }
    None
}

#[derive(Clone)]
struct MatchRec {
    value: String,
    first_index: i32,
    length: i32,
}

fn run_regex_find(pat: &str, src: &str, ignore_case: bool, global: bool) -> Vec<MatchRec> {
    let (anc_s, anc_e, toks) = parse_simple_regex(pat);
    let chars: Vec<char> = src.chars().collect();
    let mut results = Vec::new();
    let mut pos = 0usize;
    while pos <= chars.len() {
        if anc_s && pos > 0 {
            break;
        }
        if let Some(end) = match_from(&toks, 0, &chars, pos, anc_e, ignore_case) {
            let val: String = chars[pos..end].iter().collect();
            results.push(MatchRec {
                value: val,
                first_index: pos as i32,
                length: (end - pos) as i32,
            });
            if !global {
                break;
            }
            pos = if end > pos { end } else { pos + 1 };
        } else {
            pos += 1;
        }
    }
    results
}

// ---------------------------------------------------------------------------
// ISubMatches, IMatch2, IMatchCollection2, IRegExp2 COM Objects
// ---------------------------------------------------------------------------

struct SubMatchesInner;
impl Drop for SubMatchesInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PSubM = *mut ComObj<SubMatchesInner>;
unsafe extern "win64" fn subm_qi(this: PSubM, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_ISubMatches])
}
unsafe extern "win64" fn subm_item(_this: PSubM, _idx: i32, out: *mut u8) -> HRESULT {
    if !out.is_null() {
        VariantInit(out);
    }
    CTL_E_INVALIDPROCEDURECALL
}
unsafe extern "win64" fn subm_count(_this: PSubM, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn subm_new_enum(_this: PSubM, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
fn sub_matches_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            subm_qi as *const () as usize,
            com_add_ref::<SubMatchesInner> as *const () as usize,
            com_release::<SubMatchesInner> as *const () as usize,
            disp_get_type_info_count::<SubMatchesInner> as *const () as usize,
            disp_get_type_info::<SubMatchesInner> as *const () as usize,
            disp_get_ids_of_names_none::<SubMatchesInner> as *const () as usize,
            disp_invoke_none::<SubMatchesInner> as *const () as usize,
            subm_item as *const () as usize,
            subm_count as *const () as usize,
            subm_new_enum as *const () as usize,
        ]
    })
}

struct MatchInner {
    rec: MatchRec,
}
impl Drop for MatchInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PMatch = *mut ComObj<MatchInner>;
unsafe extern "win64" fn match_qi(this: PMatch, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IMatch, IID_IMatch2])
}
unsafe extern "win64" fn match_get_value(this: PMatch, out: *mut *mut u16) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    write_bstr_out(out, &ComObj::inner(this).rec.value)
}
unsafe extern "win64" fn match_get_first_index(this: PMatch, out: *mut i32) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).rec.first_index);
    S_OK
}
unsafe extern "win64" fn match_get_length(this: PMatch, out: *mut i32) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).rec.length);
    S_OK
}
unsafe extern "win64" fn match_get_submatches(_this: PMatch, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let sm = ComObj::new(sub_matches_vtbl(), SubMatchesInner) as *mut c_void;
    std::ptr::write_unaligned(out, sm);
    S_OK
}
fn match_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            match_qi as *const () as usize,
            com_add_ref::<MatchInner> as *const () as usize,
            com_release::<MatchInner> as *const () as usize,
            disp_get_type_info_count::<MatchInner> as *const () as usize,
            disp_get_type_info::<MatchInner> as *const () as usize,
            disp_get_ids_of_names_none::<MatchInner> as *const () as usize,
            disp_invoke_none::<MatchInner> as *const () as usize,
            match_get_value as *const () as usize,
            match_get_first_index as *const () as usize,
            match_get_length as *const () as usize,
            match_get_submatches as *const () as usize,
        ]
    })
}

struct MatchColInner {
    items: Vec<MatchRec>,
}
impl Drop for MatchColInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PMatchCol = *mut ComObj<MatchColInner>;
unsafe extern "win64" fn mcol_qi(this: PMatchCol, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IMatchCollection, IID_IMatchCollection2])
}
unsafe extern "win64" fn mcol_item(this: PMatchCol, idx: i32, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if idx < 0 {
        return CTL_E_INVALIDPROCEDURECALL;
    }
    let Some(rec) = ComObj::inner(this).items.get(idx as usize).cloned() else {
        return CTL_E_INVALIDPROCEDURECALL;
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let m = ComObj::new(match_vtbl(), MatchInner { rec }) as *mut c_void;
    std::ptr::write_unaligned(out, m);
    S_OK
}
unsafe extern "win64" fn mcol_count(this: PMatchCol, out: *mut i32) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).items.len() as i32);
    S_OK
}
unsafe extern "win64" fn mcol_new_enum(_this: PMatchCol, out: *mut *mut c_void) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}
fn match_col_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mcol_qi as *const () as usize,
            com_add_ref::<MatchColInner> as *const () as usize,
            com_release::<MatchColInner> as *const () as usize,
            disp_get_type_info_count::<MatchColInner> as *const () as usize,
            disp_get_type_info::<MatchColInner> as *const () as usize,
            disp_get_ids_of_names_none::<MatchColInner> as *const () as usize,
            disp_invoke_none::<MatchColInner> as *const () as usize,
            mcol_item as *const () as usize,
            mcol_count as *const () as usize,
            mcol_new_enum as *const () as usize,
        ]
    })
}

struct RegExpState {
    pattern: String,
    ignore_case: bool,
    global: bool,
    multiline: bool,
}

#[repr(C)]
struct RegExpComObj {
    regexp2_vtbl: *const usize,
    regexp1_vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<RegExpState>,
}

impl RegExpComObj {
    unsafe fn from_regexp1(p: *mut c_void) -> *mut Self {
        if p.is_null() {
            return std::ptr::null_mut();
        }
        (p as *mut u8).sub(std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn add_ref(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }
    unsafe fn release(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            drop(Box::from_raw(this));
            ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
            0
        } else {
            prev - 1
        }
    }
    unsafe fn query_interface(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        if this.is_null() {
            return E_INVALIDARG;
        }
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown || iid == IID_IDispatch || iid == IID_IRegExp2 {
            Self::add_ref(this);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else if iid == IID_IRegExp {
            Self::add_ref(this);
            std::ptr::write_unaligned(
                ppv,
                std::ptr::addr_of_mut!((*this).regexp1_vtbl) as *mut c_void,
            );
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
}

type PRegExp = *mut RegExpComObj;

unsafe extern "win64" fn re_qi(this: PRegExp, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    RegExpComObj::query_interface(this, riid, ppv)
}
unsafe extern "win64" fn re_add_ref(this: PRegExp) -> u32 {
    RegExpComObj::add_ref(this)
}
unsafe extern "win64" fn re_release(this: PRegExp) -> u32 {
    RegExpComObj::release(this)
}
unsafe extern "win64" fn re_get_type_info_count(this: PRegExp, pctinfo: *mut u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pctinfo.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pctinfo, 0);
    S_OK
}
unsafe extern "win64" fn re_get_type_info(
    this: PRegExp,
    _itinfo: u32,
    _lcid: u32,
    pptinfo: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pptinfo);
    if this.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}
unsafe extern "win64" fn re_get_ids_of_names(
    this: PRegExp,
    _riid: *const Guid,
    _names: *mut *mut u16,
    cnames: u32,
    _lcid: u32,
    rgdispid: *mut i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !rgdispid.is_null() {
        for i in 0..cnames as usize {
            std::ptr::write_unaligned(rgdispid.add(i), -1);
        }
    }
    DISP_E_UNKNOWNNAME
}
unsafe extern "win64" fn re_invoke(
    this: PRegExp,
    _dispid: i32,
    _riid: *const Guid,
    _lcid: u32,
    _flags: u16,
    _dp: *mut c_void,
    _res: *mut u8,
    _ex: *mut c_void,
    _ae: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    DISP_E_MEMBERNOTFOUND
}
unsafe extern "win64" fn re_get_pattern(this: PRegExp, out: *mut *mut u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return E_POINTER;
    }
    let s = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).pattern.clone();
    write_bstr_out(out, &s)
}
unsafe extern "win64" fn re_put_pattern(this: PRegExp, pat: *const u16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).pattern =
        if pat.is_null() { String::new() } else { from_wide(pat) };
    S_OK
}
unsafe extern "win64" fn re_get_icase(this: PRegExp, out: *mut i16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return E_POINTER;
    }
    let v = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).ignore_case;
    std::ptr::write_unaligned(out, if v { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn re_put_icase(this: PRegExp, v: i16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).ignore_case = v != 0;
    S_OK
}
unsafe extern "win64" fn re_get_global(this: PRegExp, out: *mut i16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return E_POINTER;
    }
    let v = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).global;
    std::ptr::write_unaligned(out, if v { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn re_put_global(this: PRegExp, v: i16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).global = v != 0;
    S_OK
}
unsafe extern "win64" fn re_get_multiline(this: PRegExp, out: *mut i16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return E_POINTER;
    }
    let v = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).multiline;
    std::ptr::write_unaligned(out, if v { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn re_put_multiline(this: PRegExp, v: i16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).multiline = v != 0;
    S_OK
}
unsafe extern "win64" fn re_execute(
    this: PRegExp,
    src: *const u16,
    pp_matches: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pp_matches.is_null() {
        return E_POINTER;
    }
    let (pat, icase, global) = {
        let g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (g.pattern.clone(), g.ignore_case, g.global)
    };
    let s = if src.is_null() { String::new() } else { from_wide(src) };
    let items = run_regex_find(&pat, &s, icase, global);
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let col = ComObj::new(match_col_vtbl(), MatchColInner { items }) as *mut c_void;
    std::ptr::write_unaligned(pp_matches, col);
    S_OK
}
unsafe extern "win64" fn re_test(this: PRegExp, src: *const u16, pmatch: *mut i16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pmatch.is_null() {
        return E_POINTER;
    }
    let (pat, icase) = {
        let g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (g.pattern.clone(), g.ignore_case)
    };
    let s = if src.is_null() { String::new() } else { from_wide(src) };
    let matched = !run_regex_find(&pat, &s, icase, false).is_empty();
    std::ptr::write_unaligned(pmatch, if matched { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe fn re_replace_with_str(
    this: PRegExp,
    src: *const u16,
    rep: &str,
    pdest: *mut *mut u16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pdest.is_null() {
        return E_POINTER;
    }
    let (pat, icase, global) = {
        let g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (g.pattern.clone(), g.ignore_case, g.global)
    };
    let s = if src.is_null() { String::new() } else { from_wide(src) };
    let matches = run_regex_find(&pat, &s, icase, global);
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut cursor = 0usize;
    for m in matches {
        let start = m.first_index as usize;
        let end = start + m.length as usize;
        if start >= cursor && end <= chars.len() {
            for &ch in &chars[cursor..start] {
                out.push(ch);
            }
            out.push_str(rep);
            cursor = end;
        }
    }
    for &ch in &chars[cursor..] {
        out.push(ch);
    }
    write_bstr_out(pdest, &out)
}
unsafe extern "win64" fn re_replace(
    this: PRegExp,
    src: *const u16,
    replace_var: *const u8,
    pdest: *mut *mut u16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pdest.is_null() {
        return E_POINTER;
    }
    let rep_val = ScriptVal::from_variant(replace_var);
    let rep = vbs_str(&rep_val);
    re_replace_with_str(this, src, &rep, pdest)
}

fn regexp2_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            re_qi as *const () as usize,                  // 0
            re_add_ref as *const () as usize,             // 1
            re_release as *const () as usize,             // 2
            re_get_type_info_count as *const () as usize, // 3
            re_get_type_info as *const () as usize,       // 4
            re_get_ids_of_names as *const () as usize,    // 5
            re_invoke as *const () as usize,              // 6
            re_get_pattern as *const () as usize,         // 7
            re_put_pattern as *const () as usize,         // 8
            re_get_icase as *const () as usize,           // 9
            re_put_icase as *const () as usize,           // 10
            re_get_global as *const () as usize,          // 11
            re_put_global as *const () as usize,          // 12
            re_get_multiline as *const () as usize,       // 13
            re_put_multiline as *const () as usize,       // 14
            re_execute as *const () as usize,             // 15
            re_test as *const () as usize,                // 16
            re_replace as *const () as usize,             // 17
        ]
    })
}

// Secondary IRegExp (1.0) vtable (16 slots, Wine 11.23 vbsregexp10.idl: no Multiline, Replace takes BSTR)
unsafe extern "win64" fn re1_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    RegExpComObj::query_interface(RegExpComObj::from_regexp1(p), riid, ppv)
}
unsafe extern "win64" fn re1_add_ref(p: *mut c_void) -> u32 {
    RegExpComObj::add_ref(RegExpComObj::from_regexp1(p))
}
unsafe extern "win64" fn re1_release(p: *mut c_void) -> u32 {
    RegExpComObj::release(RegExpComObj::from_regexp1(p))
}
unsafe extern "win64" fn re1_get_type_info_count(p: *mut c_void, pctinfo: *mut u32) -> HRESULT {
    re_get_type_info_count(RegExpComObj::from_regexp1(p), pctinfo)
}
unsafe extern "win64" fn re1_get_type_info(
    p: *mut c_void,
    itinfo: u32,
    lcid: u32,
    pptinfo: *mut *mut c_void,
) -> HRESULT {
    re_get_type_info(RegExpComObj::from_regexp1(p), itinfo, lcid, pptinfo)
}
unsafe extern "win64" fn re1_get_ids_of_names(
    p: *mut c_void,
    riid: *const Guid,
    names: *mut *mut u16,
    cnames: u32,
    lcid: u32,
    rgdispid: *mut i32,
) -> HRESULT {
    re_get_ids_of_names(RegExpComObj::from_regexp1(p), riid, names, cnames, lcid, rgdispid)
}
unsafe extern "win64" fn re1_invoke(
    p: *mut c_void,
    dispid: i32,
    riid: *const Guid,
    lcid: u32,
    flags: u16,
    dp: *mut c_void,
    res: *mut u8,
    ex: *mut c_void,
    ae: *mut u32,
) -> HRESULT {
    re_invoke(RegExpComObj::from_regexp1(p), dispid, riid, lcid, flags, dp, res, ex, ae)
}
unsafe extern "win64" fn re1_get_pattern(p: *mut c_void, out: *mut *mut u16) -> HRESULT {
    re_get_pattern(RegExpComObj::from_regexp1(p), out)
}
unsafe extern "win64" fn re1_put_pattern(p: *mut c_void, pat: *const u16) -> HRESULT {
    re_put_pattern(RegExpComObj::from_regexp1(p), pat)
}
unsafe extern "win64" fn re1_get_icase(p: *mut c_void, out: *mut i16) -> HRESULT {
    re_get_icase(RegExpComObj::from_regexp1(p), out)
}
unsafe extern "win64" fn re1_put_icase(p: *mut c_void, v: i16) -> HRESULT {
    re_put_icase(RegExpComObj::from_regexp1(p), v)
}
unsafe extern "win64" fn re1_get_global(p: *mut c_void, out: *mut i16) -> HRESULT {
    re_get_global(RegExpComObj::from_regexp1(p), out)
}
unsafe extern "win64" fn re1_put_global(p: *mut c_void, v: i16) -> HRESULT {
    re_put_global(RegExpComObj::from_regexp1(p), v)
}
unsafe extern "win64" fn re1_execute(
    p: *mut c_void,
    src: *const u16,
    pp_matches: *mut *mut c_void,
) -> HRESULT {
    re_execute(RegExpComObj::from_regexp1(p), src, pp_matches)
}
unsafe extern "win64" fn re1_test(p: *mut c_void, src: *const u16, pmatch: *mut i16) -> HRESULT {
    re_test(RegExpComObj::from_regexp1(p), src, pmatch)
}
unsafe extern "win64" fn re1_replace(
    p: *mut c_void,
    src: *const u16,
    replace_bstr: *const u16,
    pdest: *mut *mut u16,
) -> HRESULT {
    let this = RegExpComObj::from_regexp1(p);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pdest.is_null() {
        return E_POINTER;
    }
    let rep = if replace_bstr.is_null() { String::new() } else { from_wide(replace_bstr) };
    re_replace_with_str(this, src, &rep, pdest)
}

fn regexp1_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 16]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            re1_qi as *const () as usize,                  // 0
            re1_add_ref as *const () as usize,             // 1
            re1_release as *const () as usize,             // 2
            re1_get_type_info_count as *const () as usize, // 3
            re1_get_type_info as *const () as usize,       // 4
            re1_get_ids_of_names as *const () as usize,    // 5
            re1_invoke as *const () as usize,              // 6
            re1_get_pattern as *const () as usize,         // 7
            re1_put_pattern as *const () as usize,         // 8
            re1_get_icase as *const () as usize,           // 9
            re1_put_icase as *const () as usize,           // 10
            re1_get_global as *const () as usize,          // 11
            re1_put_global as *const () as usize,          // 12
            re1_execute as *const () as usize,             // 13
            re1_test as *const () as usize,                // 14
            re1_replace as *const () as usize,             // 15 (BSTR, BSTR, BSTR*)
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum VbsClass {
    Engine,
    RegExp,
}

struct VbsFactoryInner {
    kind: VbsClass,
}

impl Drop for VbsFactoryInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PFactory = *mut ComObj<VbsFactoryInner>;

unsafe extern "win64" fn cf_qi(this: PFactory, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    this: PFactory,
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
        VbsClass::Engine => create_active_script_engine(
            ActiveScriptConfig {
                engine_name: "VBScript",
                major_version: 5,
                minor_version: 8,
                build_number: 16384,
                case_insensitive: true,
                eval_fn: eval_vbs_source,
            },
            &ACTIVE_OBJECTS,
            riid,
            ppv,
        ),
        VbsClass::RegExp => {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
            let obj = Box::into_raw(Box::new(RegExpComObj {
                regexp2_vtbl: regexp2_vtbl(),
                regexp1_vtbl: regexp1_vtbl(),
                refs: AtomicU32::new(1),
                state: Mutex::new(RegExpState {
                    pattern: String::new(),
                    ignore_case: false,
                    global: false,
                    multiline: false,
                }),
            }));
            let hr = RegExpComObj::query_interface(obj, riid, ppv);
            RegExpComObj::release(obj);
            hr
        }
    }
}

unsafe extern "win64" fn cf_lock_server(_this: PFactory, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<VbsFactoryInner> as *const () as usize,
            com_release::<VbsFactoryInner> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// DLL Exports (Wine 11.23 vbscript.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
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
        return E_INVALIDARG;
    };
    let kind = if clsid == CLSID_VBScript
        || clsid == CLSID_VBScriptAuthor
        || clsid == CLSID_VBScriptEncode
    {
        VbsClass::Engine
    } else if clsid == CLSID_VBScriptRegExp {
        VbsClass::RegExp
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let fac = ComObj::new(factory_vtbl(), VbsFactoryInner { kind });
    let hr = cf_qi(fac, riid, ppv);
    ComObj::release(fac);
    hr
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[allow(dead_code)]
fn _keep_imports() {
    let _ = com_call_add_ref;
    let _ = SysFreeString;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot};
    use crate::misc::jscript::{
        IID_IActiveScript, IID_IActiveScriptParse64, SCRIPTSTATE_STARTED, SCRIPTTEXT_ISEXPRESSION,
    };
    use crate::misc::oleaut32::VariantClear;

    #[test]
    fn exports_present_in_vbscript_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "vbscript.dll").expect("vbscript.dll registered");
        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
    }

    #[test]
    fn vbscript_eval_and_regexp_roundtrip() {
        unsafe {
            // ActiveScript VBScript
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_VBScript, &IID_IClassFactory, &mut cf), S_OK);
            let mut sc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IActiveScript as *const Guid as u64, &mut sc as *mut _ as u64),
                S_OK
            );
            let mut parse: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(sc, &IID_IActiveScriptParse64, &mut parse), S_OK);
            assert_eq!(com_call_slot(parse, 3, 0, 0, 0), S_OK);
            assert_eq!(com_call_slot(sc, 5, SCRIPTSTATE_STARTED as u64, 0, 0), S_OK);

            let code = to_wide_z("Dim a : a = 10 + 5 : UCase(\"hi-\") & CStr(A)");
            let mut res = [0u8; 24];
            VariantInit(res.as_mut_ptr());
            let parse_vtbl = std::ptr::read_unaligned(parse as *const *const usize);
            let parse_fn: unsafe extern "win64" fn(
                *mut c_void,
                LPCWSTR,
                LPCWSTR,
                *mut c_void,
                LPCWSTR,
                u64,
                u32,
                u32,
                *mut u8,
                *mut c_void,
            ) -> HRESULT = std::mem::transmute(std::ptr::read_unaligned(parse_vtbl.add(5)));
            assert_eq!(
                parse_fn(
                    parse,
                    code.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    0,
                    0,
                    SCRIPTTEXT_ISEXPRESSION,
                    res.as_mut_ptr(),
                    std::ptr::null_mut(),
                ),
                S_OK
            );
            let b = std::ptr::read_unaligned(res.as_ptr().add(8) as *const *const u16);
            assert_eq!(from_wide(b), "HI-15");
            let _ = VariantClear(res.as_mut_ptr());
            com_call_release(parse);
            com_call_release(sc);
            com_call_release(cf);

            // VBScript.RegExp
            let mut rcf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_VBScriptRegExp, &IID_IClassFactory, &mut rcf), S_OK);
            let mut re: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(rcf, 3, 0, &IID_IRegExp2 as *const Guid as u64, &mut re as *mut _ as u64),
                S_OK
            );
            let pat = alloc_bstr("[0-9]+");
            assert_eq!(com_call_slot(re, 8, pat as u64, 0, 0), S_OK); // put_Pattern
            SysFreeString(pat);
            assert_eq!(com_call_slot(re, 12, VARIANT_TRUE as u16 as u64, 0, 0), S_OK); // put_Global

            let sample = alloc_bstr("a12b345c");
            let mut matched = 0i16;
            assert_eq!(com_call_slot(re, 16, sample as u64, &mut matched as *mut _ as u64, 0), S_OK);
            assert_eq!(matched, VARIANT_TRUE);

            let mut mcol: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(re, 15, sample as u64, &mut mcol as *mut _ as u64, 0), S_OK);
            let mut cnt = 0i32;
            assert_eq!(com_call_slot(mcol, 8, &mut cnt as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(cnt, 2);

            let mut m1: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(mcol, 7, 1, &mut m1 as *mut _ as u64, 0), S_OK);
            let mut mv: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(m1, 7, &mut mv as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(from_wide(mv), "345");
            SysFreeString(mv);

            let mut rep_v = [0u8; 24];
            ScriptVal::Str("X".to_string()).write_to_variant(rep_v.as_mut_ptr());
            let mut replaced: *mut u16 = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(re, 17, sample as u64, rep_v.as_ptr() as u64, &mut replaced as *mut _ as u64),
                S_OK
            );
            assert_eq!(from_wide(replaced), "aXbXc");
            SysFreeString(replaced);
            let _ = VariantClear(rep_v.as_mut_ptr());
            SysFreeString(sample);

            com_call_release(m1);
            com_call_release(mcol);
            com_call_release(re);
            com_call_release(rcf);
        }
    }

    #[test]
    fn regexp1_vtable_and_vbs_overflow_guards() {
        unsafe {
            // IRegExp (1.0) secondary vtable: slots 13=Execute, 14=Test, 15=Replace(BSTR, BSTR, BSTR*)
            let mut rcf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_VBScriptRegExp, &IID_IClassFactory, &mut rcf), S_OK);
            let mut re1: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(rcf, 3, 0, &IID_IRegExp as *const Guid as u64, &mut re1 as *mut _ as u64),
                S_OK
            );
            let pat = alloc_bstr("[0-9]+");
            assert_eq!(com_call_slot(re1, 8, pat as u64, 0, 0), S_OK); // put_Pattern
            SysFreeString(pat);
            assert_eq!(com_call_slot(re1, 12, VARIANT_TRUE as u16 as u64, 0, 0), S_OK); // put_Global

            let sample = alloc_bstr("x10y20z");
            let mut matched = 0i16;
            assert_eq!(com_call_slot(re1, 14, sample as u64, &mut matched as *mut _ as u64, 0), S_OK); // Test
            assert_eq!(matched, VARIANT_TRUE);

            let mut mcol: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(re1, 13, sample as u64, &mut mcol as *mut _ as u64, 0), S_OK); // Execute
            let mut cnt = 0i32;
            assert_eq!(com_call_slot(mcol, 8, &mut cnt as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(cnt, 2);

            let rep = alloc_bstr("#");
            let mut replaced: *mut u16 = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(re1, 15, sample as u64, rep as u64, &mut replaced as *mut _ as u64),
                S_OK
            ); // Replace(BSTR, BSTR, BSTR*)
            assert_eq!(from_wide(replaced), "x#y#z");
            SysFreeString(replaced);
            SysFreeString(rep);
            SysFreeString(sample);

            // QI from IRegExp to IRegExp2 sees the same pattern state
            let mut re2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(re1, &IID_IRegExp2, &mut re2), S_OK);
            let mut pat_out: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(re2, 7, &mut pat_out as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(from_wide(pat_out), "[0-9]+");
            SysFreeString(pat_out);

            // Null `this` on secondary vtable returns E_INVALIDARG / 0
            assert_eq!(re1_test(std::ptr::null_mut(), std::ptr::null(), &mut matched), E_INVALIDARG);
            assert_eq!(re1_add_ref(std::ptr::null_mut()), 0);
            assert_eq!(re1_release(std::ptr::null_mut()), 0);

            com_call_release(re2);
            com_call_release(mcol);
            com_call_release(re1);
            com_call_release(rcf);
        }

        // Arithmetic overflow guards in VBScript evaluator (must not panic)
        let store = Arc::new(Mutex::new(DispatchExStore::new(true)));
        let mid_res =
            eval_vbs_source("Mid(\"abc\", 2, 99999999999999999999999)", &store).expect("Mid saturates");
        assert_eq!(vbs_str(&mid_res), "bc");
        let mid_past =
            eval_vbs_source("Mid(\"abc\", 99999999999999999999999, 10)", &store).expect("Mid past end");
        assert_eq!(vbs_str(&mid_past), "");
        assert!(eval_vbs_source("-9223372036854775808 \\ -1", &store).is_err());
        assert!(eval_vbs_source("-9223372036854775808 Mod -1", &store).is_err());
    }
}
