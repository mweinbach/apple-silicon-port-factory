// Ported from Wine 11.23 dlls/wbemprox/ (LGPL-2.1-or-later)
//! WQL (WMI Query Language) lexer, recursive-descent parser, and predicate evaluator.

use std::collections::HashMap;

/// CIM property type codes matching `wbemcli.idl` (`CIMTYPE_ENUMERATION`).
pub const CIM_EMPTY: u32 = 0;
pub const CIM_SINT16: u32 = 2;
pub const CIM_SINT32: u32 = 3;
pub const CIM_REAL32: u32 = 4;
pub const CIM_REAL64: u32 = 5;
pub const CIM_STRING: u32 = 8;
pub const CIM_BOOLEAN: u32 = 11;
pub const CIM_SINT8: u32 = 16;
pub const CIM_UINT8: u32 = 17;
pub const CIM_UINT16: u32 = 18;
pub const CIM_UINT32: u32 = 19;
pub const CIM_SINT64: u32 = 20;
pub const CIM_UINT64: u32 = 21;
pub const CIM_DATETIME: u32 = 101;
pub const CIM_REFERENCE: u32 = 102;
pub const CIM_FLAG_ARRAY: u32 = 0x2000;

/// Typed property value stored on a WMI object row.
#[derive(Clone, Debug, PartialEq)]
pub enum WmiVal {
    Null,
    Bool(bool),
    SInt8(i8),
    UInt8(u8),
    SInt16(i16),
    UInt16(u16),
    SInt32(i32),
    UInt32(u32),
    SInt64(i64),
    UInt64(u64),
    Real32(f32),
    Real64(f64),
    String(String),
    DateTime(String),
    Reference(String),
    StringArray(Vec<String>),
    UInt8Array(Vec<u8>),
    UInt16Array(Vec<u16>),
    UInt32Array(Vec<u32>),
}

impl WmiVal {
    pub fn is_null(&self) -> bool {
        matches!(self, WmiVal::Null)
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            WmiVal::Bool(b) => Some(if *b { -1 } else { 0 }),
            WmiVal::SInt8(v) => Some(*v as i64),
            WmiVal::UInt8(v) => Some(*v as i64),
            WmiVal::SInt16(v) => Some(*v as i64),
            WmiVal::UInt16(v) => Some(*v as i64),
            WmiVal::SInt32(v) => Some(*v as i64),
            WmiVal::UInt32(v) => Some(*v as i64),
            WmiVal::SInt64(v) => Some(*v),
            WmiVal::UInt64(v) => i64::try_from(*v).ok(),
            WmiVal::String(s) => s.trim().parse::<i64>().ok(),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            WmiVal::Bool(b) => Some(*b),
            WmiVal::SInt8(v) => Some(*v != 0),
            WmiVal::UInt8(v) => Some(*v != 0),
            WmiVal::SInt16(v) => Some(*v != 0),
            WmiVal::UInt16(v) => Some(*v != 0),
            WmiVal::SInt32(v) => Some(*v != 0),
            WmiVal::UInt32(v) => Some(*v != 0),
            WmiVal::SInt64(v) => Some(*v != 0),
            WmiVal::UInt64(v) => Some(*v != 0),
            WmiVal::String(s) => {
                if s.eq_ignore_ascii_case("true") || s == "1" || s == "-1" {
                    Some(true)
                } else if s.eq_ignore_ascii_case("false") || s == "0" {
                    Some(false)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    pub fn as_cmp_string(&self) -> Option<String> {
        match self {
            WmiVal::Null => None,
            WmiVal::String(s) | WmiVal::DateTime(s) | WmiVal::Reference(s) => Some(s.clone()),
            WmiVal::Bool(b) => Some(if *b { "True".into() } else { "False".into() }),
            WmiVal::SInt8(v) => Some(v.to_string()),
            WmiVal::UInt8(v) => Some(v.to_string()),
            WmiVal::SInt16(v) => Some(v.to_string()),
            WmiVal::UInt16(v) => Some(v.to_string()),
            WmiVal::SInt32(v) => Some(v.to_string()),
            WmiVal::UInt32(v) => Some(v.to_string()),
            WmiVal::SInt64(v) => Some(v.to_string()),
            WmiVal::UInt64(v) => Some(v.to_string()),
            WmiVal::Real32(v) => Some(v.to_string()),
            WmiVal::Real64(v) => Some(v.to_string()),
            _ => None,
        }
    }

    pub fn to_mof_literal(&self) -> String {
        match self {
            WmiVal::Null => "NULL".to_string(),
            WmiVal::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
            WmiVal::SInt8(v) => v.to_string(),
            WmiVal::UInt8(v) => v.to_string(),
            WmiVal::SInt16(v) => v.to_string(),
            WmiVal::UInt16(v) => v.to_string(),
            WmiVal::SInt32(v) => v.to_string(),
            WmiVal::UInt32(v) => v.to_string(),
            WmiVal::SInt64(v) => format!("\"{v}\""),
            WmiVal::UInt64(v) => format!("\"{v}\""),
            WmiVal::Real32(v) => format!("{v}"),
            WmiVal::Real64(v) => format!("{v}"),
            WmiVal::String(s) | WmiVal::DateTime(s) | WmiVal::Reference(s) => {
                let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
                format!("\"{escaped}\"")
            }
            WmiVal::StringArray(items) => {
                let inner: Vec<String> = items
                    .iter()
                    .map(|s| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")))
                    .collect();
                format!("{{{}}}", inner.join(", "))
            }
            WmiVal::UInt8Array(items) => {
                let inner: Vec<String> = items.iter().map(|v| v.to_string()).collect();
                format!("{{{}}}", inner.join(", "))
            }
            WmiVal::UInt16Array(items) => {
                let inner: Vec<String> = items.iter().map(|v| v.to_string()).collect();
                format!("{{{}}}", inner.join(", "))
            }
            WmiVal::UInt32Array(items) => {
                let inner: Vec<String> = items.iter().map(|v| v.to_string()).collect();
                format!("{{{}}}", inner.join(", "))
            }
        }
    }
}

/// Property definition + value on a WMI object.
#[derive(Clone, Debug)]
pub struct WmiProperty {
    pub name: String,
    pub cim_type: u32,
    pub value: WmiVal,
    pub is_key: bool,
}

/// Parsed WQL query.
#[derive(Clone, Debug)]
pub enum WqlQuery {
    Select {
        /// `None` means `SELECT *` (or `SELECT FROM ...`).
        columns: Option<Vec<String>>,
        class_name: String,
        where_clause: Option<WqlExpr>,
    },
    AssociatorsOf {
        object_path: String,
        keywords: HashMap<String, Option<String>>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Like,
}

#[derive(Clone, Debug)]
pub enum WqlAtom {
    Property { name: String },
    Int(i64),
    String(String),
    Bool(bool),
}

#[derive(Clone, Debug)]
pub enum WqlExpr {
    Or(Box<WqlExpr>, Box<WqlExpr>),
    And(Box<WqlExpr>, Box<WqlExpr>),
    Not(Box<WqlExpr>),
    Cmp(WqlAtom, CmpOp, WqlAtom),
    IsNull(WqlAtom),
    IsNotNull(WqlAtom),
}

// ---------------------------------------------------------------------------
// Lexer
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Select,
    From,
    Where,
    And,
    Or,
    Not,
    Is,
    Null,
    True,
    False,
    Like,
    Associators,
    Of,
    Star,
    Comma,
    Dot,
    LParen,
    RParen,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Minus,
    Ident(String),
    Int(i64),
    Str(String),
    Path(String),
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || (c as u32) >= 0x80
}

fn is_ident_cont(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-' || (c as u32) >= 0x80
}

fn tokenize(input: &str) -> Result<Vec<Token>, &'static str> {
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();

    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '*' => {
                out.push(Token::Star);
                i += 1;
            }
            ',' => {
                out.push(Token::Comma);
                i += 1;
            }
            '.' => {
                out.push(Token::Dot);
                i += 1;
            }
            '(' => {
                out.push(Token::LParen);
                i += 1;
            }
            ')' => {
                out.push(Token::RParen);
                i += 1;
            }
            '=' => {
                out.push(Token::Eq);
                i += 1;
            }
            '-' => {
                out.push(Token::Minus);
                i += 1;
            }
            '<' => {
                if i + 1 < chars.len() && chars[i + 1] == '=' {
                    out.push(Token::Le);
                    i += 2;
                } else if i + 1 < chars.len() && chars[i + 1] == '>' {
                    out.push(Token::Ne);
                    i += 2;
                } else {
                    out.push(Token::Lt);
                    i += 1;
                }
            }
            '>' => {
                if i + 1 < chars.len() && chars[i + 1] == '=' {
                    out.push(Token::Ge);
                    i += 2;
                } else {
                    out.push(Token::Gt);
                    i += 1;
                }
            }
            '!' => {
                if i + 1 < chars.len() && chars[i + 1] == '=' {
                    out.push(Token::Ne);
                    i += 2;
                } else {
                    return Err("unexpected '!'");
                }
            }
            '{' => {
                i += 1;
                let start = i;
                while i < chars.len() && chars[i] != '}' {
                    i += 1;
                }
                if i >= chars.len() {
                    return Err("unterminated '{path}'");
                }
                let p: String = chars[start..i].iter().collect();
                i += 1;
                out.push(Token::Path(p));
            }
            '\'' | '"' => {
                let quote = c;
                i += 1;
                let mut s = String::new();
                let mut closed = false;
                while i < chars.len() {
                    let ch = chars[i];
                    if ch == '\\' && i + 1 < chars.len() {
                        let next = chars[i + 1];
                        if next == quote || next == '\\' {
                            s.push(next);
                            i += 2;
                            continue;
                        }
                    }
                    if ch == quote {
                        i += 1;
                        closed = true;
                        break;
                    }
                    s.push(ch);
                    i += 1;
                }
                if !closed {
                    return Err("unterminated string literal");
                }
                out.push(Token::Str(s));
            }
            d if d.is_ascii_digit() => {
                let start = i;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
                let s: String = chars[start..i].iter().collect();
                let v = s.parse::<i64>().map_err(|_| "invalid integer literal")?;
                out.push(Token::Int(v));
            }
            ch if is_ident_start(ch) => {
                let start = i;
                while i < chars.len() && is_ident_cont(chars[i]) {
                    i += 1;
                }
                let s: String = chars[start..i].iter().collect();
                let tok = match s.to_ascii_uppercase().as_str() {
                    "SELECT" => Token::Select,
                    "FROM" => Token::From,
                    "WHERE" => Token::Where,
                    "AND" => Token::And,
                    "OR" => Token::Or,
                    "NOT" => Token::Not,
                    "IS" => Token::Is,
                    "NULL" => Token::Null,
                    "TRUE" => Token::True,
                    "FALSE" => Token::False,
                    "LIKE" => Token::Like,
                    "ASSOCIATORS" => Token::Associators,
                    "OF" => Token::Of,
                    _ => Token::Ident(s),
                };
                out.push(tok);
            }
            _ => return Err("unexpected character in WQL query"),
        }
    }

    Ok(out)
}

// ---------------------------------------------------------------------------
// Recursive-descent Parser
// ---------------------------------------------------------------------------

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<Token> {
        if self.pos < self.tokens.len() {
            let t = self.tokens[self.pos].clone();
            self.pos += 1;
            Some(t)
        } else {
            None
        }
    }

    fn expect(&mut self, expected: &Token) -> Result<(), &'static str> {
        match self.next() {
            Some(ref t) if t == expected => Ok(()),
            _ => Err("unexpected token"),
        }
    }

    fn parse_ident(&mut self) -> Result<String, &'static str> {
        match self.next() {
            Some(Token::Ident(s)) => Ok(s),
            _ => Err("expected identifier"),
        }
    }

    fn parse_query(&mut self) -> Result<WqlQuery, &'static str> {
        let q = match self.peek() {
            Some(Token::Select) => self.parse_select()?,
            Some(Token::Associators) => self.parse_associators()?,
            _ => return Err("expected SELECT or ASSOCIATORS"),
        };
        if self.pos != self.tokens.len() {
            return Err("trailing tokens in WQL query");
        }
        Ok(q)
    }

    fn parse_associators(&mut self) -> Result<WqlQuery, &'static str> {
        self.expect(&Token::Associators)?;
        self.expect(&Token::Of)?;
        let object_path = match self.next() {
            Some(Token::Path(p)) => p.trim().to_string(),
            _ => return Err("expected {object_path}"),
        };
        let mut keywords = HashMap::new();
        if matches!(self.peek(), Some(Token::Where)) {
            self.next();
            while self.peek().is_some() {
                let key = self.parse_ident()?.to_ascii_lowercase();
                let val = if matches!(self.peek(), Some(Token::Eq)) {
                    self.next();
                    match self.next() {
                        Some(Token::Ident(s)) | Some(Token::Str(s)) => Some(s),
                        _ => return Err("expected keyword value"),
                    }
                } else {
                    None
                };
                keywords.insert(key, val);
            }
        }
        Ok(WqlQuery::AssociatorsOf { object_path, keywords })
    }

    fn parse_select(&mut self) -> Result<WqlQuery, &'static str> {
        self.expect(&Token::Select)?;
        let columns = if matches!(self.peek(), Some(Token::From)) {
            None
        } else if matches!(self.peek(), Some(Token::Star)) {
            self.next();
            None
        } else {
            let mut cols = Vec::new();
            loop {
                let first = self.parse_ident()?;
                let name = if matches!(self.peek(), Some(Token::Dot)) {
                    self.next();
                    self.parse_ident()?
                } else {
                    first
                };
                cols.push(name);
                if matches!(self.peek(), Some(Token::Comma)) {
                    self.next();
                } else {
                    break;
                }
            }
            Some(cols)
        };
        self.expect(&Token::From)?;
        let class_name = self.parse_ident()?;
        let where_clause = if matches!(self.peek(), Some(Token::Where)) {
            self.next();
            Some(self.parse_or()?)
        } else {
            None
        };
        Ok(WqlQuery::Select { columns, class_name, where_clause })
    }

    fn parse_or(&mut self) -> Result<WqlExpr, &'static str> {
        let mut left = self.parse_and()?;
        while matches!(self.peek(), Some(Token::Or)) {
            self.next();
            let right = self.parse_and()?;
            left = WqlExpr::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<WqlExpr, &'static str> {
        let mut left = self.parse_not()?;
        while matches!(self.peek(), Some(Token::And)) {
            self.next();
            let right = self.parse_not()?;
            left = WqlExpr::And(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_not(&mut self) -> Result<WqlExpr, &'static str> {
        if matches!(self.peek(), Some(Token::Not)) {
            self.next();
            let inner = self.parse_not()?;
            return Ok(WqlExpr::Not(Box::new(inner)));
        }
        if matches!(self.peek(), Some(Token::LParen)) {
            self.next();
            let inner = self.parse_or()?;
            self.expect(&Token::RParen)?;
            return Ok(inner);
        }
        self.parse_predicate()
    }

    fn parse_atom(&mut self) -> Result<WqlAtom, &'static str> {
        match self.next() {
            Some(Token::Ident(first)) => {
                if matches!(self.peek(), Some(Token::Dot)) {
                    self.next();
                    let name = self.parse_ident()?;
                    Ok(WqlAtom::Property { name })
                } else {
                    Ok(WqlAtom::Property { name: first })
                }
            }
            Some(Token::Int(v)) => Ok(WqlAtom::Int(v)),
            Some(Token::Minus) => match self.next() {
                Some(Token::Int(v)) => Ok(WqlAtom::Int(v.wrapping_neg())),
                _ => Err("expected integer after '-'"),
            },
            Some(Token::Str(s)) => Ok(WqlAtom::String(s)),
            Some(Token::True) => Ok(WqlAtom::Bool(true)),
            Some(Token::False) => Ok(WqlAtom::Bool(false)),
            _ => Err("expected operand in WHERE clause"),
        }
    }

    fn parse_predicate(&mut self) -> Result<WqlExpr, &'static str> {
        // Handle `NULL = prop` / `NULL != prop`
        if matches!(self.peek(), Some(Token::Null)) {
            self.next();
            let op = self.next();
            let atom = self.parse_atom()?;
            return match op {
                Some(Token::Eq) => Ok(WqlExpr::IsNull(atom)),
                Some(Token::Ne) => Ok(WqlExpr::IsNotNull(atom)),
                _ => Err("expected = or != after NULL"),
            };
        }

        let left = self.parse_atom()?;
        match self.next() {
            Some(Token::Is) => {
                if matches!(self.peek(), Some(Token::Not)) {
                    self.next();
                    self.expect(&Token::Null)?;
                    Ok(WqlExpr::IsNotNull(left))
                } else {
                    self.expect(&Token::Null)?;
                    Ok(WqlExpr::IsNull(left))
                }
            }
            Some(Token::Eq) => {
                if matches!(self.peek(), Some(Token::Null)) {
                    self.next();
                    Ok(WqlExpr::IsNull(left))
                } else {
                    let right = self.parse_atom()?;
                    Ok(WqlExpr::Cmp(left, CmpOp::Eq, right))
                }
            }
            Some(Token::Ne) => {
                if matches!(self.peek(), Some(Token::Null)) {
                    self.next();
                    Ok(WqlExpr::IsNotNull(left))
                } else {
                    let right = self.parse_atom()?;
                    Ok(WqlExpr::Cmp(left, CmpOp::Ne, right))
                }
            }
            Some(Token::Lt) => Ok(WqlExpr::Cmp(left, CmpOp::Lt, self.parse_atom()?)),
            Some(Token::Le) => Ok(WqlExpr::Cmp(left, CmpOp::Le, self.parse_atom()?)),
            Some(Token::Gt) => Ok(WqlExpr::Cmp(left, CmpOp::Gt, self.parse_atom()?)),
            Some(Token::Ge) => Ok(WqlExpr::Cmp(left, CmpOp::Ge, self.parse_atom()?)),
            Some(Token::Like) => Ok(WqlExpr::Cmp(left, CmpOp::Like, self.parse_atom()?)),
            _ => Err("expected comparison operator in WHERE clause"),
        }
    }
}

pub fn parse_wql(query: &str) -> Result<WqlQuery, &'static str> {
    let tokens = tokenize(query)?;
    if tokens.is_empty() {
        return Err("empty query");
    }
    let mut parser = Parser { tokens, pos: 0 };
    parser.parse_query()
}

// ---------------------------------------------------------------------------
// Evaluator
// ---------------------------------------------------------------------------

/// Case-insensitive WQL `LIKE` matcher (`%` = any 0+ chars, `_` = any 1 char).
pub fn wql_like(text: &str, pattern: &str) -> bool {
    let t: Vec<char> = text.chars().flat_map(|c| c.to_uppercase()).collect();
    let p: Vec<char> = pattern.chars().flat_map(|c| c.to_uppercase()).collect();
    wql_like_slice(&t, &p)
}

fn wql_like_slice(t: &[char], p: &[char]) -> bool {
    let mut ti = 0;
    let mut pi = 0;
    let mut star_pi: Option<usize> = None;
    let mut star_ti: usize = 0;

    while ti < t.len() {
        if pi < p.len() && p[pi] == '%' {
            while pi < p.len() && p[pi] == '%' {
                pi += 1;
            }
            star_pi = Some(pi);
            star_ti = ti;
        } else if pi < p.len() && (p[pi] == '_' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if let Some(sp) = star_pi {
            star_ti += 1;
            ti = star_ti;
            pi = sp;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '%' {
        pi += 1;
    }
    pi == p.len()
}

fn eval_atom(atom: &WqlAtom, props: &[WmiProperty]) -> WmiVal {
    match atom {
        WqlAtom::Property { name, .. } => props
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(name))
            .map(|p| p.value.clone())
            .unwrap_or(WmiVal::Null),
        WqlAtom::Int(v) => WmiVal::SInt64(*v),
        WqlAtom::String(s) => WmiVal::String(s.clone()),
        WqlAtom::Bool(b) => WmiVal::Bool(*b),
    }
}

pub fn eval_expr(expr: &WqlExpr, props: &[WmiProperty]) -> bool {
    match expr {
        WqlExpr::Or(l, r) => eval_expr(l, props) || eval_expr(r, props),
        WqlExpr::And(l, r) => eval_expr(l, props) && eval_expr(r, props),
        WqlExpr::Not(inner) => !eval_expr(inner, props),
        WqlExpr::IsNull(atom) => eval_atom(atom, props).is_null(),
        WqlExpr::IsNotNull(atom) => !eval_atom(atom, props).is_null(),
        WqlExpr::Cmp(l_atom, op, r_atom) => {
            let lv = eval_atom(l_atom, props);
            let rv = eval_atom(r_atom, props);
            if lv.is_null() || rv.is_null() {
                return false;
            }
            if *op == CmpOp::Like {
                return match (lv.as_cmp_string(), rv.as_cmp_string()) {
                    (Some(ls), Some(rs)) => wql_like(&ls, &rs),
                    _ => false,
                };
            }
            // Boolean comparison if either side is a WmiVal::Bool
            if matches!(lv, WmiVal::Bool(_)) || matches!(rv, WmiVal::Bool(_)) {
                if let (Some(lb), Some(rb)) = (lv.as_bool(), rv.as_bool()) {
                    return match op {
                        CmpOp::Eq => lb == rb,
                        CmpOp::Ne => lb != rb,
                        CmpOp::Lt => !lb && rb,
                        CmpOp::Le => lb <= rb,
                        CmpOp::Gt => lb && !rb,
                        CmpOp::Ge => lb >= rb,
                        CmpOp::Like => false,
                    };
                }
            }
            // Numeric comparison if neither side is a non-numeric string
            let either_str = matches!(lv, WmiVal::String(_) | WmiVal::DateTime(_) | WmiVal::Reference(_))
                || matches!(rv, WmiVal::String(_) | WmiVal::DateTime(_) | WmiVal::Reference(_));
            if !either_str {
                if let (Some(li), Some(ri)) = (lv.as_i64(), rv.as_i64()) {
                    return match op {
                        CmpOp::Eq => li == ri,
                        CmpOp::Ne => li != ri,
                        CmpOp::Lt => li < ri,
                        CmpOp::Le => li <= ri,
                        CmpOp::Gt => li > ri,
                        CmpOp::Ge => li >= ri,
                        CmpOp::Like => false,
                    };
                }
            }
            // Case-insensitive string comparison (matches WQL semantics)
            if let (Some(ls), Some(rs)) = (lv.as_cmp_string(), rv.as_cmp_string()) {
                let ord = ls.to_ascii_lowercase().cmp(&rs.to_ascii_lowercase());
                return match op {
                    CmpOp::Eq => ord.is_eq(),
                    CmpOp::Ne => ord.is_ne(),
                    CmpOp::Lt => ord.is_lt(),
                    CmpOp::Le => ord.is_le(),
                    CmpOp::Gt => ord.is_gt(),
                    CmpOp::Ge => ord.is_ge(),
                    CmpOp::Like => wql_like(&ls, &rs),
                };
            }
            false
        }
    }
}
