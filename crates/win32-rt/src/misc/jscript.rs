// Ported from Wine 11.23 dlls/jscript/ (LGPL-2.1-or-later)
//! `jscript.dll`: Microsoft JScript ActiveScript COM engine (`IActiveScript`,
//! `IActiveScriptParse64`, `IActiveScriptProperty`, `IObjectSafety`) with an
//! embedded pure-Rust JS expression/statement evaluator backed by `IDispatchEx`.

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw,
    com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out, ComObj, ComPtr,
    Guid, IID_IClassFactory, IID_IDispatch, IID_IUnknown,
};
use crate::misc::dispex::{
    create_dispatch_ex_with_store, DispatchExStore, ScriptVal, IID_IDispatchEx,
};
use crate::misc::oleaut32::{SysAllocString, VariantInit};
use crate::strings::{from_wide, to_wide_z};
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs & IIDs (Wine 11.23 dlls/jscript/jscript_classes.idl & include/activscp.idl)
// ---------------------------------------------------------------------------

pub const CLSID_JScript: Guid = guid("f414c260-6ac0-11cf-b6d1-00aa00bbbb58");
pub const CLSID_JScriptAuthor: Guid = guid("f414c261-6ac0-11cf-b6d1-00aa00bbbb58");
pub const CLSID_JScriptEncode: Guid = guid("f414c262-6ac0-11cf-b6d1-00aa00bbbb58");
pub const CLSID_JScript9: Guid = guid("16d51579-a30b-4c8b-a276-0ff4dc41e755");

pub const IID_IActiveScript: Guid = guid("bb1a2ae1-a4f9-11cf-8f20-00805f2cd064");
pub const IID_IActiveScriptParse64: Guid = guid("c7ef7658-e1ee-480e-97ea-d52cb4d76d17");
pub const IID_IActiveScriptProperty: Guid = guid("4954e0d0-fbc7-11d1-8410-006008c3fbfc");
pub const IID_IObjectSafety: Guid = guid("cb5bdc81-93c1-11cf-8f20-00805f2cd064");

pub const SCRIPTSTATE_UNINITIALIZED: i32 = 0;
pub const SCRIPTSTATE_STARTED: i32 = 1;
pub const SCRIPTSTATE_CONNECTED: i32 = 2;
pub const SCRIPTSTATE_DISCONNECTED: i32 = 3;
pub const SCRIPTSTATE_CLOSED: i32 = 4;
pub const SCRIPTSTATE_INITIALIZED: i32 = 5;

pub const SCRIPTTHREADSTATE_NOTINSCRIPT: i32 = 0;

pub const SCRIPTPROP_NAME: u32 = 0x0000_0000;
pub const SCRIPTPROP_MAJORVERSION: u32 = 0x0000_0001;
pub const SCRIPTPROP_MINORVERSION: u32 = 0x0000_0002;
pub const SCRIPTPROP_BUILDNUMBER: u32 = 0x0000_0003;
pub const SCRIPTPROP_INVOKEVERSIONING: u32 = 0x0000_4000;

pub const SCRIPTTEXT_ISEXPRESSION: u32 = 0x0000_0020;

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;
const SCRIPT_E_REPORTED: HRESULT = 0x8002_0101u32 as i32;

const IACTIVESCRIPTSITE_GET_ITEM_INFO: usize = 4;
const IACTIVESCRIPTSITE_ON_STATE_CHANGE: usize = 7;
const IACTIVESCRIPTSITE_ON_ENTER_SCRIPT: usize = 9;
const IACTIVESCRIPTSITE_ON_LEAVE_SCRIPT: usize = 10;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

// ---------------------------------------------------------------------------
// Lightweight Pure-Rust JavaScript Expression & Statement Evaluator
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum JsTok {
    Ident(String),
    Num(f64),
    Str(String),
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    LParen,
    RParen,
    LBrace,
    RBrace,
    Comma,
    Semi,
    Dot,
    Question,
    Colon,
    Assign,
    EqEq,
    EqEqEq,
    NotEq,
    NotEqEq,
    Lt,
    Le,
    Gt,
    Ge,
    AndAnd,
    OrOr,
    Bang,
}

fn lex_js(src: &str) -> Result<Vec<JsTok>, String> {
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        // Line comment //
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            i += 2;
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        // Block comment /* ... */
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(chars.len());
            continue;
        }
        // String literal
        if c == '"' || c == '\'' {
            let quote = c;
            i += 1;
            let mut s = String::new();
            while i < chars.len() && chars[i] != quote {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    i += 1;
                    match chars[i] {
                        'n' => s.push('\n'),
                        'r' => s.push('\r'),
                        't' => s.push('\t'),
                        '\\' => s.push('\\'),
                        '\'' => s.push('\''),
                        '"' => s.push('"'),
                        other => s.push(other),
                    }
                } else {
                    s.push(chars[i]);
                }
                i += 1;
            }
            if i >= chars.len() {
                return Err("unterminated string".to_string());
            }
            i += 1;
            out.push(JsTok::Str(s));
            continue;
        }
        // Number literal
        if c.is_ascii_digit() || (c == '.' && i + 1 < chars.len() && chars[i + 1].is_ascii_digit()) {
            let start = i;
            if c == '0' && i + 1 < chars.len() && (chars[i + 1] == 'x' || chars[i + 1] == 'X') {
                i += 2;
                let hex_start = i;
                while i < chars.len() && chars[i].is_ascii_hexdigit() {
                    i += 1;
                }
                let hex_str: String = chars[hex_start..i].iter().collect();
                let v = u64::from_str_radix(&hex_str, 16).map_err(|e| e.to_string())?;
                out.push(JsTok::Num(v as f64));
                continue;
            }
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
                i += 1;
                if i < chars.len() && (chars[i] == '+' || chars[i] == '-') {
                    i += 1;
                }
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
            }
            let num_str: String = chars[start..i].iter().collect();
            let v = num_str.parse::<f64>().map_err(|e| e.to_string())?;
            out.push(JsTok::Num(v));
            continue;
        }
        // Identifier
        if c.is_ascii_alphabetic() || c == '_' || c == '$' {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '_' || chars[i] == '$')
            {
                i += 1;
            }
            let id: String = chars[start..i].iter().collect();
            out.push(JsTok::Ident(id));
            continue;
        }
        // Multi-char operators
        let next = chars.get(i + 1).copied();
        let next2 = chars.get(i + 2).copied();
        match (c, next, next2) {
            ('=', Some('='), Some('=')) => {
                out.push(JsTok::EqEqEq);
                i += 3;
            }
            ('!', Some('='), Some('=')) => {
                out.push(JsTok::NotEqEq);
                i += 3;
            }
            ('=', Some('='), _) => {
                out.push(JsTok::EqEq);
                i += 2;
            }
            ('!', Some('='), _) => {
                out.push(JsTok::NotEq);
                i += 2;
            }
            ('<', Some('='), _) => {
                out.push(JsTok::Le);
                i += 2;
            }
            ('>', Some('='), _) => {
                out.push(JsTok::Ge);
                i += 2;
            }
            ('&', Some('&'), _) => {
                out.push(JsTok::AndAnd);
                i += 2;
            }
            ('|', Some('|'), _) => {
                out.push(JsTok::OrOr);
                i += 2;
            }
            ('+', _, _) => {
                out.push(JsTok::Plus);
                i += 1;
            }
            ('-', _, _) => {
                out.push(JsTok::Minus);
                i += 1;
            }
            ('*', _, _) => {
                out.push(JsTok::Star);
                i += 1;
            }
            ('/', _, _) => {
                out.push(JsTok::Slash);
                i += 1;
            }
            ('%', _, _) => {
                out.push(JsTok::Percent);
                i += 1;
            }
            ('(', _, _) => {
                out.push(JsTok::LParen);
                i += 1;
            }
            (')', _, _) => {
                out.push(JsTok::RParen);
                i += 1;
            }
            ('{', _, _) => {
                out.push(JsTok::LBrace);
                i += 1;
            }
            ('}', _, _) => {
                out.push(JsTok::RBrace);
                i += 1;
            }
            (',', _, _) => {
                out.push(JsTok::Comma);
                i += 1;
            }
            (';', _, _) => {
                out.push(JsTok::Semi);
                i += 1;
            }
            ('.', _, _) => {
                out.push(JsTok::Dot);
                i += 1;
            }
            ('?', _, _) => {
                out.push(JsTok::Question);
                i += 1;
            }
            (':', _, _) => {
                out.push(JsTok::Colon);
                i += 1;
            }
            ('=', _, _) => {
                out.push(JsTok::Assign);
                i += 1;
            }
            ('<', _, _) => {
                out.push(JsTok::Lt);
                i += 1;
            }
            ('>', _, _) => {
                out.push(JsTok::Gt);
                i += 1;
            }
            ('!', _, _) => {
                out.push(JsTok::Bang);
                i += 1;
            }
            _ => return Err(format!("unexpected character '{c}'")),
        }
    }
    Ok(out)
}

fn num_to_val(v: f64) -> ScriptVal {
    if v.is_finite() && v.fract() == 0.0 && v >= i32::MIN as f64 && v <= i32::MAX as f64 {
        ScriptVal::Int(v as i32)
    } else {
        ScriptVal::Float(v)
    }
}

struct JsEval<'a> {
    toks: Vec<JsTok>,
    pos: usize,
    globals: &'a Arc<Mutex<DispatchExStore>>,
}

impl<'a> JsEval<'a> {
    fn peek(&self) -> Option<&JsTok> {
        self.toks.get(self.pos)
    }
    fn bump(&mut self) -> Option<JsTok> {
        let t = self.toks.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }
    fn eval_program(&mut self) -> Result<ScriptVal, String> {
        let mut last = ScriptVal::Empty;
        while self.pos < self.toks.len() {
            while matches!(self.peek(), Some(JsTok::Semi)) {
                self.bump();
            }
            if self.pos >= self.toks.len() {
                break;
            }
            last = self.eval_stmt()?;
            while matches!(self.peek(), Some(JsTok::Semi)) {
                self.bump();
            }
        }
        Ok(last)
    }
    fn eval_stmt(&mut self) -> Result<ScriptVal, String> {
        if let Some(JsTok::Ident(kw)) = self.peek().cloned() {
            if kw == "var" || kw == "let" || kw == "const" {
                self.bump();
                let Some(JsTok::Ident(name)) = self.bump() else {
                    return Err("expected identifier after var".to_string());
                };
                let val = if matches!(self.peek(), Some(JsTok::Assign)) {
                    self.bump();
                    self.eval_expr()?
                } else {
                    ScriptVal::Empty
                };
                let old = self.globals.lock().unwrap_or_else(|e| e.into_inner()).set_by_name(&name, val.clone());
                drop(old);
                return Ok(val);
            }
            if kw == "return" {
                self.bump();
                if matches!(self.peek(), None | Some(JsTok::Semi) | Some(JsTok::RBrace)) {
                    return Ok(ScriptVal::Empty);
                }
                return self.eval_expr();
            }
        }
        self.eval_expr()
    }
    fn eval_expr(&mut self) -> Result<ScriptVal, String> {
        // Check assignment: ident = expr
        if let (Some(JsTok::Ident(name)), Some(JsTok::Assign)) =
            (self.toks.get(self.pos).cloned(), self.toks.get(self.pos + 1))
        {
            self.pos += 2;
            let val = self.eval_expr()?;
            let old = self.globals.lock().unwrap_or_else(|e| e.into_inner()).set_by_name(&name, val.clone());
            drop(old);
            return Ok(val);
        }
        let cond = self.eval_or()?;
        if matches!(self.peek(), Some(JsTok::Question)) {
            self.bump();
            let t_val = self.eval_expr()?;
            if !matches!(self.bump(), Some(JsTok::Colon)) {
                return Err("expected ':' in ternary expression".to_string());
            }
            let f_val = self.eval_expr()?;
            return Ok(if cond.as_bool() { t_val } else { f_val });
        }
        Ok(cond)
    }
    fn eval_or(&mut self) -> Result<ScriptVal, String> {
        let mut lhs = self.eval_and()?;
        while matches!(self.peek(), Some(JsTok::OrOr)) {
            self.bump();
            let rhs = self.eval_and()?;
            if !lhs.as_bool() {
                lhs = rhs;
            }
        }
        Ok(lhs)
    }
    fn eval_and(&mut self) -> Result<ScriptVal, String> {
        let mut lhs = self.eval_eq()?;
        while matches!(self.peek(), Some(JsTok::AndAnd)) {
            self.bump();
            let rhs = self.eval_eq()?;
            if lhs.as_bool() {
                lhs = rhs;
            }
        }
        Ok(lhs)
    }
    fn eval_eq(&mut self) -> Result<ScriptVal, String> {
        let mut lhs = self.eval_rel()?;
        while let Some(op @ (JsTok::EqEq | JsTok::EqEqEq | JsTok::NotEq | JsTok::NotEqEq)) =
            self.peek().cloned()
        {
            self.bump();
            let rhs = self.eval_rel()?;
            let eq = match (&lhs, &rhs) {
                (ScriptVal::Empty, ScriptVal::Empty) | (ScriptVal::Null, ScriptVal::Null) => true,
                (ScriptVal::Empty, ScriptVal::Null) | (ScriptVal::Null, ScriptVal::Empty) => {
                    matches!(op, JsTok::EqEq | JsTok::NotEq)
                }
                (ScriptVal::Bool(a), ScriptVal::Bool(b)) => a == b,
                (ScriptVal::Str(a), ScriptVal::Str(b)) => a == b,
                (ScriptVal::Int(a), ScriptVal::Int(b)) => a == b,
                (ScriptVal::Int(_) | ScriptVal::Float(_), ScriptVal::Int(_) | ScriptVal::Float(_)) => {
                    lhs.as_f64() == rhs.as_f64()
                }
                _ if matches!(op, JsTok::EqEq | JsTok::NotEq) => lhs.to_js_string() == rhs.to_js_string(),
                _ => false,
            };
            let res = if matches!(op, JsTok::NotEq | JsTok::NotEqEq) { !eq } else { eq };
            lhs = ScriptVal::Bool(res);
        }
        Ok(lhs)
    }
    fn eval_rel(&mut self) -> Result<ScriptVal, String> {
        let mut lhs = self.eval_add()?;
        while let Some(op @ (JsTok::Lt | JsTok::Le | JsTok::Gt | JsTok::Ge)) = self.peek().cloned() {
            self.bump();
            let rhs = self.eval_add()?;
            let b = match (&lhs, &rhs) {
                (ScriptVal::Str(a), ScriptVal::Str(b)) => match op {
                    JsTok::Lt => a < b,
                    JsTok::Le => a <= b,
                    JsTok::Gt => a > b,
                    JsTok::Ge => a >= b,
                    _ => false,
                },
                _ => {
                    let (a, b) = (lhs.as_f64(), rhs.as_f64());
                    match op {
                        JsTok::Lt => a < b,
                        JsTok::Le => a <= b,
                        JsTok::Gt => a > b,
                        JsTok::Ge => a >= b,
                        _ => false,
                    }
                }
            };
            lhs = ScriptVal::Bool(b);
        }
        Ok(lhs)
    }
    fn eval_add(&mut self) -> Result<ScriptVal, String> {
        let mut lhs = self.eval_mul()?;
        while let Some(op @ (JsTok::Plus | JsTok::Minus)) = self.peek().cloned() {
            self.bump();
            let rhs = self.eval_mul()?;
            lhs = match op {
                JsTok::Plus => {
                    if matches!(lhs, ScriptVal::Str(_)) || matches!(rhs, ScriptVal::Str(_)) {
                        ScriptVal::Str(format!("{}{}", lhs.to_js_string(), rhs.to_js_string()))
                    } else {
                        num_to_val(lhs.as_f64() + rhs.as_f64())
                    }
                }
                JsTok::Minus => num_to_val(lhs.as_f64() - rhs.as_f64()),
                _ => unreachable!(),
            };
        }
        Ok(lhs)
    }
    fn eval_mul(&mut self) -> Result<ScriptVal, String> {
        let mut lhs = self.eval_unary()?;
        while let Some(op @ (JsTok::Star | JsTok::Slash | JsTok::Percent)) = self.peek().cloned() {
            self.bump();
            let rhs = self.eval_unary()?;
            let (a, b) = (lhs.as_f64(), rhs.as_f64());
            lhs = match op {
                JsTok::Star => num_to_val(a * b),
                JsTok::Slash => num_to_val(a / b),
                JsTok::Percent => num_to_val(a % b),
                _ => unreachable!(),
            };
        }
        Ok(lhs)
    }
    fn eval_unary(&mut self) -> Result<ScriptVal, String> {
        match self.peek().cloned() {
            Some(JsTok::Minus) => {
                self.bump();
                Ok(num_to_val(-self.eval_unary()?.as_f64()))
            }
            Some(JsTok::Plus) => {
                self.bump();
                Ok(num_to_val(self.eval_unary()?.as_f64()))
            }
            Some(JsTok::Bang) => {
                self.bump();
                Ok(ScriptVal::Bool(!self.eval_unary()?.as_bool()))
            }
            Some(JsTok::Ident(ref kw)) if kw == "typeof" => {
                self.bump();
                let v = self.eval_unary()?;
                let t = match v {
                    ScriptVal::Empty => "undefined",
                    ScriptVal::Null => "object",
                    ScriptVal::Bool(_) => "boolean",
                    ScriptVal::Int(_) | ScriptVal::Float(_) => "number",
                    ScriptVal::Str(_) => "string",
                    ScriptVal::Dispatch(_) | ScriptVal::Unknown(_) => "object",
                };
                Ok(ScriptVal::Str(t.to_string()))
            }
            _ => self.eval_postfix(),
        }
    }
    fn eval_args(&mut self) -> Result<Vec<ScriptVal>, String> {
        let mut args = Vec::new();
        if !matches!(self.peek(), Some(JsTok::RParen)) {
            loop {
                args.push(self.eval_expr()?);
                if matches!(self.peek(), Some(JsTok::Comma)) {
                    self.bump();
                } else {
                    break;
                }
            }
        }
        if !matches!(self.bump(), Some(JsTok::RParen)) {
            return Err("expected ')'".to_string());
        }
        Ok(args)
    }
    fn eval_postfix(&mut self) -> Result<ScriptVal, String> {
        let mut val = self.eval_primary()?;
        while matches!(self.peek(), Some(JsTok::Dot)) {
            self.bump();
            let Some(JsTok::Ident(prop)) = self.bump() else {
                return Err("expected property name".to_string());
            };
            if matches!(self.peek(), Some(JsTok::LParen)) {
                self.bump();
                let args = self.eval_args()?;
                val = eval_method_call(&val, &prop, &args);
            } else {
                val = match (&val, prop.as_str()) {
                    (ScriptVal::Str(s), "length") => ScriptVal::Int(s.encode_utf16().count() as i32),
                    _ => ScriptVal::Empty,
                };
            }
        }
        Ok(val)
    }
    fn eval_primary(&mut self) -> Result<ScriptVal, String> {
        match self.bump() {
            Some(JsTok::Num(n)) => Ok(num_to_val(n)),
            Some(JsTok::Str(s)) => Ok(ScriptVal::Str(s)),
            Some(JsTok::LParen) => {
                let v = self.eval_expr()?;
                if !matches!(self.bump(), Some(JsTok::RParen)) {
                    return Err("expected ')'".to_string());
                }
                Ok(v)
            }
            Some(JsTok::Ident(id)) => {
                // Math.<fn>(...)
                if id == "Math" && matches!(self.peek(), Some(JsTok::Dot)) {
                    self.bump();
                    let Some(JsTok::Ident(m)) = self.bump() else {
                        return Err("expected Math property".to_string());
                    };
                    if matches!(self.peek(), Some(JsTok::LParen)) {
                        self.bump();
                        let args = self.eval_args()?;
                        let a0 = args.first().map(ScriptVal::as_f64).unwrap_or(f64::NAN);
                        let a1 = args.get(1).map(ScriptVal::as_f64).unwrap_or(f64::NAN);
                        let r = match m.as_str() {
                            "abs" => a0.abs(),
                            "floor" => a0.floor(),
                            "ceil" => a0.ceil(),
                            "round" => a0.round(),
                            "sqrt" => a0.sqrt(),
                            "pow" => a0.powf(a1),
                            "min" => args.iter().map(ScriptVal::as_f64).fold(f64::INFINITY, f64::min),
                            "max" => args.iter().map(ScriptVal::as_f64).fold(f64::NEG_INFINITY, f64::max),
                            _ => f64::NAN,
                        };
                        return Ok(num_to_val(r));
                    }
                    return Ok(match m.as_str() {
                        "PI" => ScriptVal::Float(std::f64::consts::PI),
                        "E" => ScriptVal::Float(std::f64::consts::E),
                        _ => ScriptVal::Empty,
                    });
                }
                // Builtin global function calls
                if matches!(self.peek(), Some(JsTok::LParen)) {
                    self.bump();
                    let args = self.eval_args()?;
                    return Ok(match id.as_str() {
                        "parseInt" => {
                            let s = args.first().map(ScriptVal::to_js_string).unwrap_or_default();
                            let radix = args.get(1).map(|v| v.as_f64() as u32).unwrap_or(10);
                            let radix = if (2..=36).contains(&radix) { radix } else { 10 };
                            match i64::from_str_radix(s.trim(), radix) {
                                Ok(n) => num_to_val(n as f64),
                                Err(_) => ScriptVal::Float(f64::NAN),
                            }
                        }
                        "parseFloat" => {
                            let s = args.first().map(ScriptVal::to_js_string).unwrap_or_default();
                            ScriptVal::Float(s.trim().parse::<f64>().unwrap_or(f64::NAN))
                        }
                        "Number" => num_to_val(args.first().map(ScriptVal::as_f64).unwrap_or(0.0)),
                        "String" => ScriptVal::Str(args.first().map(ScriptVal::to_js_string).unwrap_or_default()),
                        "Boolean" => ScriptVal::Bool(args.first().map(ScriptVal::as_bool).unwrap_or(false)),
                        "isNaN" => ScriptVal::Bool(args.first().map(ScriptVal::as_f64).unwrap_or(f64::NAN).is_nan()),
                        _ => ScriptVal::Empty,
                    });
                }
                match id.as_str() {
                    "true" => Ok(ScriptVal::Bool(true)),
                    "false" => Ok(ScriptVal::Bool(false)),
                    "null" => Ok(ScriptVal::Null),
                    "undefined" => Ok(ScriptVal::Empty),
                    "NaN" => Ok(ScriptVal::Float(f64::NAN)),
                    "Infinity" => Ok(ScriptVal::Float(f64::INFINITY)),
                    _ => Ok(self
                        .globals
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get_by_name(&id)
                        .unwrap_or(ScriptVal::Empty)),
                }
            }
            _ => Err("unexpected token".to_string()),
        }
    }
}

fn eval_method_call(recv: &ScriptVal, method: &str, args: &[ScriptVal]) -> ScriptVal {
    match (recv, method) {
        (ScriptVal::Str(s), "toUpperCase") => ScriptVal::Str(s.to_uppercase()),
        (ScriptVal::Str(s), "toLowerCase") => ScriptVal::Str(s.to_lowercase()),
        (ScriptVal::Str(s), "trim") => ScriptVal::Str(s.trim().to_string()),
        (ScriptVal::Str(s), "indexOf") => {
            let needle = args.first().map(ScriptVal::to_js_string).unwrap_or_default();
            match s.find(&needle) {
                Some(byte_idx) => ScriptVal::Int(s[..byte_idx].encode_utf16().count() as i32),
                None => ScriptVal::Int(-1),
            }
        }
        (ScriptVal::Str(s), "substring" | "slice") => {
            let units: Vec<u16> = s.encode_utf16().collect();
            let len = units.len() as i32;
            let a = args.first().map(|v| v.as_f64() as i32).unwrap_or(0).clamp(0, len) as usize;
            let b = args.get(1).map(|v| v.as_f64() as i32).unwrap_or(len).clamp(0, len) as usize;
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            ScriptVal::Str(String::from_utf16_lossy(&units[lo..hi]))
        }
        _ => ScriptVal::Empty,
    }
}

pub(crate) fn eval_js_source(
    src: &str,
    globals: &Arc<Mutex<DispatchExStore>>,
) -> Result<ScriptVal, String> {
    let toks = lex_js(src)?;
    let mut ev = JsEval {
        toks,
        pos: 0,
        globals,
    };
    ev.eval_program()
}

// ---------------------------------------------------------------------------
// Reusable Multi-Interface ActiveScript Engine (shared with chakra.rs)
// ---------------------------------------------------------------------------

pub(crate) struct ActiveScriptConfig {
    pub engine_name: &'static str,
    pub major_version: i32,
    pub minor_version: i32,
    pub build_number: i32,
    pub case_insensitive: bool,
    pub eval_fn: fn(&str, &Arc<Mutex<DispatchExStore>>) -> Result<ScriptVal, String>,
}

struct ActiveScriptState {
    script_state: i32,
    site: Option<Arc<ComPtr>>,
    named_items: HashMap<String, u32>,
    props: HashMap<u32, ScriptVal>,
    owner_tid: u32,
    pending_code: Vec<String>,
}

#[repr(C)]
pub(crate) struct ActiveScriptComObj {
    script_vtbl: *const usize,
    parse_vtbl: *const usize,
    prop_vtbl: *const usize,
    safety_vtbl: *const usize,
    refs: AtomicU32,
    cfg: ActiveScriptConfig,
    state: Mutex<ActiveScriptState>,
    globals: Arc<Mutex<DispatchExStore>>,
    counter: &'static AtomicU32,
}

impl ActiveScriptComObj {
    unsafe fn from_parse(p: *mut c_void) -> *mut Self {
        if p.is_null() {
            return std::ptr::null_mut();
        }
        (p as *mut u8).sub(std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn from_prop(p: *mut c_void) -> *mut Self {
        if p.is_null() {
            return std::ptr::null_mut();
        }
        (p as *mut u8).sub(2 * std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn from_safety(p: *mut c_void) -> *mut Self {
        if p.is_null() {
            return std::ptr::null_mut();
        }
        (p as *mut u8).sub(3 * std::mem::size_of::<usize>()) as *mut Self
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
            let boxed = Box::from_raw(this);
            let old_site = boxed.state.lock().unwrap_or_else(|e| e.into_inner()).site.take();
            let counter = boxed.counter;
            drop(old_site);
            drop(boxed);
            counter.fetch_sub(1, Ordering::AcqRel);
            0
        } else {
            prev - 1
        }
    }
    pub(crate) unsafe fn query_interface(
        this: *mut Self,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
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
        if iid == IID_IUnknown || iid == IID_IActiveScript {
            Self::add_ref(this);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else if iid == IID_IActiveScriptParse64 {
            Self::add_ref(this);
            let p = std::ptr::addr_of_mut!((*this).parse_vtbl) as *mut c_void;
            std::ptr::write_unaligned(ppv, p);
            S_OK
        } else if iid == IID_IActiveScriptProperty {
            Self::add_ref(this);
            let p = std::ptr::addr_of_mut!((*this).prop_vtbl) as *mut c_void;
            std::ptr::write_unaligned(ppv, p);
            S_OK
        } else if iid == IID_IObjectSafety {
            Self::add_ref(this);
            let p = std::ptr::addr_of_mut!((*this).safety_vtbl) as *mut c_void;
            std::ptr::write_unaligned(ppv, p);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
}

type PScript = *mut ActiveScriptComObj;

unsafe fn notify_site_state(site: &Option<Arc<ComPtr>>, new_state: i32) {
    if let Some(s) = site {
        let _ = com_call_slot(s.as_ptr(), IACTIVESCRIPTSITE_ON_STATE_CHANGE, new_state as u64, 0, 0);
    }
}

// --- IActiveScript (16 slots) ---

unsafe extern "win64" fn as_qi(this: PScript, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    ActiveScriptComObj::query_interface(this, riid, ppv)
}
unsafe extern "win64" fn as_add_ref(this: PScript) -> u32 {
    ActiveScriptComObj::add_ref(this)
}
unsafe extern "win64" fn as_release(this: PScript) -> u32 {
    ActiveScriptComObj::release(this)
}

unsafe extern "win64" fn as_set_script_site(this: PScript, pass: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if pass.is_null() {
        return E_POINTER;
    }
    com_call_add_ref(pass);
    let new_site = ComPtr::from_raw(pass).map(Arc::new);
    let (old_site, became_init, site_for_cb) = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if g.script_state == SCRIPTSTATE_CLOSED {
            drop(g);
            drop(new_site);
            return E_UNEXPECTED;
        }
        let old = std::mem::replace(&mut g.site, new_site);
        let changed = if g.script_state == SCRIPTSTATE_UNINITIALIZED {
            g.script_state = SCRIPTSTATE_INITIALIZED;
            true
        } else {
            false
        };
        (old, changed, g.site.clone())
    };
    drop(old_site);
    if became_init {
        notify_site_state(&site_for_cb, SCRIPTSTATE_INITIALIZED);
    }
    S_OK
}

unsafe extern "win64" fn as_get_script_site(
    this: PScript,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let site = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).site.clone();
    let Some(s) = site else {
        return S_FALSE;
    };
    com_call_qi(s.as_ptr(), riid, ppv)
}

unsafe extern "win64" fn as_set_script_state(this: PScript, ss: i32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (site, pending) = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if g.script_state == SCRIPTSTATE_CLOSED {
            return E_UNEXPECTED;
        }
        g.script_state = ss;
        let p = if ss == SCRIPTSTATE_STARTED || ss == SCRIPTSTATE_CONNECTED {
            std::mem::take(&mut g.pending_code)
        } else {
            Vec::new()
        };
        (g.site.clone(), p)
    };
    notify_site_state(&site, ss);
    for code in pending {
        if let Some(ref s) = site {
            let _ = com_call_slot(s.as_ptr(), IACTIVESCRIPTSITE_ON_ENTER_SCRIPT, 0, 0, 0);
        }
        let _ = ((*this).cfg.eval_fn)(&code, &(*this).globals);
        if let Some(ref s) = site {
            let _ = com_call_slot(s.as_ptr(), IACTIVESCRIPTSITE_ON_LEAVE_SCRIPT, 0, 0, 0);
        }
    }
    S_OK
}

unsafe extern "win64" fn as_get_script_state(this: PScript, pss: *mut i32) -> HRESULT {
    if this.is_null() || pss.is_null() {
        return E_POINTER;
    }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).script_state;
    std::ptr::write_unaligned(pss, st);
    S_OK
}

unsafe extern "win64" fn as_close(this: PScript) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let old_site = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        g.script_state = SCRIPTSTATE_CLOSED;
        g.named_items.clear();
        g.pending_code.clear();
        g.site.take()
    };
    notify_site_state(&old_site, SCRIPTSTATE_CLOSED);
    drop(old_site);
    S_OK
}

unsafe extern "win64" fn as_add_named_item(
    this: PScript,
    name: LPCWSTR,
    flags: u32,
) -> HRESULT {
    if this.is_null() || name.is_null() {
        return E_INVALIDARG;
    }
    let item_name = from_wide(name);
    let site = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        g.named_items.insert(item_name.clone(), flags);
        g.site.clone()
    };
    // Try to query host IActiveScriptSite::GetItemInfo(name, SCRIPTINFO_IUNKNOWN=1, &unk, NULL)
    if let Some(s) = site {
        let mut unk: *mut c_void = std::ptr::null_mut();
        let w = to_wide_z(&item_name);
        let hr = com_call_slot_raw(
            s.as_ptr(),
            IACTIVESCRIPTSITE_GET_ITEM_INFO,
            &[w.as_ptr() as u64, 1, &mut unk as *mut _ as u64, 0],
        )
        .map(|r| r as HRESULT)
        .unwrap_or(E_FAIL);
        if hr == S_OK && !unk.is_null() {
            if let Some(cp) = ComPtr::from_raw(unk).map(Arc::new) {
                let old = (*this)
                    .globals
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .set_by_name(&item_name, ScriptVal::Unknown(cp));
                drop(old);
            }
        }
    }
    S_OK
}

unsafe extern "win64" fn as_add_typelib(
    _this: PScript,
    _guid: *const Guid,
    _major: u32,
    _minor: u32,
    _flags: u32,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn as_get_script_dispatch(
    this: PScript,
    _item_name: LPCWSTR,
    ppdisp: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || ppdisp.is_null() {
        return E_POINTER;
    }
    let disp = create_dispatch_ex_with_store(Arc::clone(&(*this).globals));
    std::ptr::write_unaligned(ppdisp, disp);
    S_OK
}

unsafe extern "win64" fn as_get_current_tid(this: PScript, ptid: *mut u32) -> HRESULT {
    if this.is_null() || ptid.is_null() {
        return E_POINTER;
    }
    let tid = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).owner_tid;
    std::ptr::write_unaligned(ptid, tid);
    S_OK
}

unsafe extern "win64" fn as_get_script_tid(
    _this: PScript,
    win32_tid: u32,
    ptid: *mut u32,
) -> HRESULT {
    if ptid.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ptid, win32_tid);
    S_OK
}

unsafe extern "win64" fn as_get_script_thread_state(
    _this: PScript,
    _tid: u32,
    psts: *mut i32,
) -> HRESULT {
    if psts.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(psts, SCRIPTTHREADSTATE_NOTINSCRIPT);
    S_OK
}

unsafe extern "win64" fn as_interrupt_script_thread(
    _this: PScript,
    _tid: u32,
    _excep: *const c_void,
    _flags: u32,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn as_clone(_this: PScript, ppscript: *mut *mut c_void) -> HRESULT {
    write_null_out(ppscript);
    E_NOTIMPL
}

fn active_script_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 16]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            as_qi as *const () as usize,                         // 0
            as_add_ref as *const () as usize,                    // 1
            as_release as *const () as usize,                    // 2
            as_set_script_site as *const () as usize,            // 3
            as_get_script_site as *const () as usize,            // 4
            as_set_script_state as *const () as usize,           // 5
            as_get_script_state as *const () as usize,           // 6
            as_close as *const () as usize,                      // 7
            as_add_named_item as *const () as usize,             // 8
            as_add_typelib as *const () as usize,                // 9
            as_get_script_dispatch as *const () as usize,        // 10
            as_get_current_tid as *const () as usize,            // 11
            as_get_script_tid as *const () as usize,             // 12
            as_get_script_thread_state as *const () as usize,    // 13
            as_interrupt_script_thread as *const () as usize,    // 14
            as_clone as *const () as usize,                      // 15
        ]
    })
}

// --- IActiveScriptParse64 (6 slots) ---

unsafe extern "win64" fn asp_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    ActiveScriptComObj::query_interface(ActiveScriptComObj::from_parse(p), riid, ppv)
}
unsafe extern "win64" fn asp_add_ref(p: *mut c_void) -> u32 {
    ActiveScriptComObj::add_ref(ActiveScriptComObj::from_parse(p))
}
unsafe extern "win64" fn asp_release(p: *mut c_void) -> u32 {
    ActiveScriptComObj::release(ActiveScriptComObj::from_parse(p))
}

unsafe extern "win64" fn asp_init_new(p: *mut c_void) -> HRESULT {
    let this = ActiveScriptComObj::from_parse(p);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (site, changed) = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if g.script_state == SCRIPTSTATE_CLOSED {
            return E_UNEXPECTED;
        }
        let c = if g.script_state == SCRIPTSTATE_UNINITIALIZED && g.site.is_some() {
            g.script_state = SCRIPTSTATE_INITIALIZED;
            true
        } else {
            false
        };
        (g.site.clone(), c)
    };
    if changed {
        notify_site_state(&site, SCRIPTSTATE_INITIALIZED);
    }
    S_OK
}

unsafe extern "win64" fn asp_add_scriptlet(
    p: *mut c_void,
    default_name: LPCWSTR,
    _code: LPCWSTR,
    _item_name: LPCWSTR,
    _sub_item_name: LPCWSTR,
    _event_name: LPCWSTR,
    _delimiter: LPCWSTR,
    _ctx_cookie: u64,
    _start_line: u32,
    _flags: u32,
    pbstr_name: *mut *mut u16,
    _excep: *mut c_void,
) -> HRESULT {
    if p.is_null() {
        return E_INVALIDARG;
    }
    if !pbstr_name.is_null() {
        let name = if default_name.is_null() {
            "scriptlet".to_string()
        } else {
            from_wide(default_name)
        };
        let w = to_wide_z(&name);
        std::ptr::write_unaligned(pbstr_name, SysAllocString(w.as_ptr()));
    }
    S_OK
}

unsafe extern "win64" fn asp_parse_script_text(
    p: *mut c_void,
    code: LPCWSTR,
    _item_name: LPCWSTR,
    _punk_context: *mut c_void,
    _delimiter: LPCWSTR,
    _ctx_cookie: u64,
    _start_line: u32,
    flags: u32,
    pvar_result: *mut u8,
    _excep: *mut c_void,
) -> HRESULT {
    if !pvar_result.is_null() {
        VariantInit(pvar_result);
    }
    let this = ActiveScriptComObj::from_parse(p);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if code.is_null() {
        return E_POINTER;
    }
    let src = from_wide(code);
    let (site, should_run_now) = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if g.script_state == SCRIPTSTATE_CLOSED {
            return E_UNEXPECTED;
        }
        let run_now = (flags & SCRIPTTEXT_ISEXPRESSION) != 0
            || g.script_state == SCRIPTSTATE_STARTED
            || g.script_state == SCRIPTSTATE_CONNECTED
            || !pvar_result.is_null();
        if !run_now {
            g.pending_code.push(src.clone());
        }
        (g.site.clone(), run_now)
    };
    if !should_run_now {
        return S_OK;
    }
    if let Some(ref s) = site {
        let _ = com_call_slot(s.as_ptr(), IACTIVESCRIPTSITE_ON_ENTER_SCRIPT, 0, 0, 0);
    }
    let eval_res = ((*this).cfg.eval_fn)(&src, &(*this).globals);
    if let Some(ref s) = site {
        let _ = com_call_slot(s.as_ptr(), IACTIVESCRIPTSITE_ON_LEAVE_SCRIPT, 0, 0, 0);
    }
    match eval_res {
        Ok(val) => {
            if !pvar_result.is_null() {
                val.write_to_variant(pvar_result)
            } else {
                S_OK
            }
        }
        Err(_) => SCRIPT_E_REPORTED,
    }
}

fn active_script_parse_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            asp_qi as *const () as usize,
            asp_add_ref as *const () as usize,
            asp_release as *const () as usize,
            asp_init_new as *const () as usize,
            asp_add_scriptlet as *const () as usize,
            asp_parse_script_text as *const () as usize,
        ]
    })
}

// --- IActiveScriptProperty (5 slots) ---

unsafe extern "win64" fn prop_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    ActiveScriptComObj::query_interface(ActiveScriptComObj::from_prop(p), riid, ppv)
}
unsafe extern "win64" fn prop_add_ref(p: *mut c_void) -> u32 {
    ActiveScriptComObj::add_ref(ActiveScriptComObj::from_prop(p))
}
unsafe extern "win64" fn prop_release(p: *mut c_void) -> u32 {
    ActiveScriptComObj::release(ActiveScriptComObj::from_prop(p))
}

unsafe extern "win64" fn prop_get(
    p: *mut c_void,
    dw_prop: u32,
    _var_idx: *const u8,
    var_val: *mut u8,
) -> HRESULT {
    let this = ActiveScriptComObj::from_prop(p);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if var_val.is_null() {
        return E_POINTER;
    }
    let custom = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .props
        .get(&dw_prop)
        .cloned();
    if let Some(v) = custom {
        return v.write_to_variant(var_val);
    }
    match dw_prop {
        SCRIPTPROP_NAME => ScriptVal::Str((*this).cfg.engine_name.to_string()).write_to_variant(var_val),
        SCRIPTPROP_MAJORVERSION => ScriptVal::Int((*this).cfg.major_version).write_to_variant(var_val),
        SCRIPTPROP_MINORVERSION => ScriptVal::Int((*this).cfg.minor_version).write_to_variant(var_val),
        SCRIPTPROP_BUILDNUMBER => ScriptVal::Int((*this).cfg.build_number).write_to_variant(var_val),
        SCRIPTPROP_INVOKEVERSIONING => ScriptVal::Int(2).write_to_variant(var_val),
        _ => {
            VariantInit(var_val);
            E_NOTIMPL
        }
    }
}

unsafe extern "win64" fn prop_set(
    p: *mut c_void,
    dw_prop: u32,
    _var_idx: *const u8,
    var_val: *const u8,
) -> HRESULT {
    let this = ActiveScriptComObj::from_prop(p);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let val = ScriptVal::from_variant(var_val);
    let old = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).props.insert(dw_prop, val);
    drop(old);
    S_OK
}

fn active_script_prop_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            prop_qi as *const () as usize,
            prop_add_ref as *const () as usize,
            prop_release as *const () as usize,
            prop_get as *const () as usize,
            prop_set as *const () as usize,
        ]
    })
}

// --- IObjectSafety (5 slots) ---

unsafe extern "win64" fn safe_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    ActiveScriptComObj::query_interface(ActiveScriptComObj::from_safety(p), riid, ppv)
}
unsafe extern "win64" fn safe_add_ref(p: *mut c_void) -> u32 {
    ActiveScriptComObj::add_ref(ActiveScriptComObj::from_safety(p))
}
unsafe extern "win64" fn safe_release(p: *mut c_void) -> u32 {
    ActiveScriptComObj::release(ActiveScriptComObj::from_safety(p))
}
unsafe extern "win64" fn safe_get(
    p: *mut c_void,
    _riid: *const Guid,
    psup: *mut u32,
    pen: *mut u32,
) -> HRESULT {
    if p.is_null() {
        return E_INVALIDARG;
    }
    if !psup.is_null() {
        std::ptr::write_unaligned(psup, 0x3);
    }
    if !pen.is_null() {
        std::ptr::write_unaligned(pen, 0x3);
    }
    S_OK
}
unsafe extern "win64" fn safe_set(
    p: *mut c_void,
    _riid: *const Guid,
    _mask: u32,
    _en: u32,
) -> HRESULT {
    if p.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

fn object_safety_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            safe_qi as *const () as usize,
            safe_add_ref as *const () as usize,
            safe_release as *const () as usize,
            safe_get as *const () as usize,
            safe_set as *const () as usize,
        ]
    })
}

pub(crate) unsafe fn create_active_script_engine(
    cfg: ActiveScriptConfig,
    counter: &'static AtomicU32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    counter.fetch_add(1, Ordering::AcqRel);
    let globals = Arc::new(Mutex::new(DispatchExStore::new(cfg.case_insensitive)));
    let obj = Box::into_raw(Box::new(ActiveScriptComObj {
        script_vtbl: active_script_vtbl(),
        parse_vtbl: active_script_parse_vtbl(),
        prop_vtbl: active_script_prop_vtbl(),
        safety_vtbl: object_safety_vtbl(),
        refs: AtomicU32::new(1),
        cfg,
        state: Mutex::new(ActiveScriptState {
            script_state: SCRIPTSTATE_UNINITIALIZED,
            site: None,
            named_items: HashMap::new(),
            props: HashMap::new(),
            owner_tid: crate::kernel32::threads::GetCurrentThreadId(),
            pending_code: Vec::new(),
        }),
        globals,
        counter,
    }));
    let hr = ActiveScriptComObj::query_interface(obj, riid, ppv);
    ActiveScriptComObj::release(obj);
    hr
}

// ---------------------------------------------------------------------------
// IClassFactory
// ---------------------------------------------------------------------------

struct JScriptFactoryInner {
    engine_name: &'static str,
    major: i32,
    minor: i32,
}

impl Drop for JScriptFactoryInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PFactory = *mut ComObj<JScriptFactoryInner>;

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
    let inner = ComObj::inner(this);
    create_active_script_engine(
        ActiveScriptConfig {
            engine_name: inner.engine_name,
            major_version: inner.major,
            minor_version: inner.minor,
            build_number: 16384,
            case_insensitive: false,
            eval_fn: eval_js_source,
        },
        &ACTIVE_OBJECTS,
        riid,
        ppv,
    )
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
            com_add_ref::<JScriptFactoryInner> as *const () as usize,
            com_release::<JScriptFactoryInner> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// DLL Exports (Wine 11.23 jscript.spec)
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
    let (name, major, minor) = if clsid == CLSID_JScript
        || clsid == CLSID_JScriptAuthor
        || clsid == CLSID_JScriptEncode
    {
        ("JScript", 5, 8)
    } else if clsid == CLSID_JScript9 {
        ("JScript", 9, 0)
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let fac = ComObj::new(
        factory_vtbl(),
        JScriptFactoryInner {
            engine_name: name,
            major,
            minor,
        },
    );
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
    let _ = com_call_release;
    let _ = IID_IDispatch;
    let _ = IID_IDispatchEx;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot};
    use crate::misc::oleaut32::{SysFreeString, VariantClear};

    #[test]
    fn exports_present_in_jscript_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "jscript.dll").expect("jscript.dll registered");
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
    fn jscript_active_script_eval_and_dispatch_ex_globals() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_JScript, &IID_IClassFactory, &mut cf), S_OK);
            let mut script: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IActiveScript as *const Guid as u64, &mut script as *mut _ as u64),
                S_OK
            );
            assert!(!script.is_null());

            // QI IActiveScriptParse64
            let mut parse: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(script, &IID_IActiveScriptParse64, &mut parse), S_OK);
            assert_eq!(com_call_slot(parse, 3, 0, 0, 0), S_OK); // InitNew

            // Transition to STARTED
            assert_eq!(com_call_slot(script, 5, SCRIPTSTATE_STARTED as u64, 0, 0), S_OK);

            // ParseScriptText (slot 5, 10 args -> call typed vtable fn directly)
            let code = to_wide_z("var x = 6 * 7; 'val=' + x");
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
            assert_eq!(std::ptr::read_unaligned(res.as_ptr() as *const u16), 8 /* VT_BSTR */);
            let b = std::ptr::read_unaligned(res.as_ptr().add(8) as *const *const u16);
            assert_eq!(from_wide(b), "val=42");
            let _ = VariantClear(res.as_mut_ptr());

            // Verify global `x` is visible via GetScriptDispatch -> IDispatchEx!
            let mut disp: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(script, 10, 0, &mut disp as *mut _ as u64, 0), S_OK);
            let mut dex: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(disp, &IID_IDispatchEx, &mut dex), S_OK);
            let xw = to_wide_z("x");
            let bx = SysAllocString(xw.as_ptr());
            let mut did = -1i32;
            assert_eq!(com_call_slot(dex, 7, bx as u64, 0, &mut did as *mut _ as u64), S_OK);
            SysFreeString(bx);
            assert!(did > 0);

            // Check IActiveScriptProperty -> SCRIPTPROP_NAME == "JScript"
            let mut prop: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(script, &IID_IActiveScriptProperty, &mut prop), S_OK);
            let mut name_var = [0u8; 24];
            assert_eq!(
                com_call_slot(prop, 3, SCRIPTPROP_NAME as u64, 0, name_var.as_mut_ptr() as u64),
                S_OK
            );
            let nb = std::ptr::read_unaligned(name_var.as_ptr().add(8) as *const *const u16);
            assert_eq!(from_wide(nb), "JScript");
            let _ = VariantClear(name_var.as_mut_ptr());

            // Close and release
            assert_eq!(com_call_slot(script, 7, 0, 0, 0), S_OK);
            com_call_release(prop);
            com_call_release(dex);
            com_call_release(disp);
            com_call_release(parse);
            com_call_release(script);
            com_call_release(cf);
        }
    }

    #[test]
    fn secondary_vtables_reject_null_this() {
        unsafe {
            let mut out: *mut c_void = 0x1 as *mut c_void;
            assert_eq!(asp_qi(std::ptr::null_mut(), &IID_IUnknown, &mut out), E_INVALIDARG);
            assert!(out.is_null());
            assert_eq!(asp_add_ref(std::ptr::null_mut()), 0);
            assert_eq!(asp_release(std::ptr::null_mut()), 0);
            assert_eq!(asp_init_new(std::ptr::null_mut()), E_INVALIDARG);
            let code = to_wide_z("1 + 1");
            assert_eq!(
                asp_parse_script_text(
                    std::ptr::null_mut(),
                    code.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    0,
                    0,
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                E_INVALIDARG
            );

            let mut var = [0u8; 24];
            assert_eq!(
                prop_get(std::ptr::null_mut(), SCRIPTPROP_NAME, std::ptr::null(), var.as_mut_ptr()),
                E_INVALIDARG
            );
            assert_eq!(
                prop_set(std::ptr::null_mut(), SCRIPTPROP_NAME, std::ptr::null(), var.as_ptr()),
                E_INVALIDARG
            );
            out = 0x1 as *mut c_void;
            assert_eq!(safe_qi(std::ptr::null_mut(), &IID_IUnknown, &mut out), E_INVALIDARG);
            assert!(out.is_null());
            assert_eq!(
                safe_get(std::ptr::null_mut(), std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut()),
                E_INVALIDARG
            );
        }
    }
}
