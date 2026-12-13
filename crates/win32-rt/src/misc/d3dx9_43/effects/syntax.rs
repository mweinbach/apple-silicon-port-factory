//! A bounded reader for the fixed-function subset of the FX9 grammar.
//! Preprocessing is shared with D3DCompile. Unknown assignments must fail
//! creation instead of leaving a pass in a different render state.

use super::{model::*, state::STATES};
use std::{collections::HashMap, ffi::CString};

fn tokenize(mut s: &str) -> Parse<Vec<&str>> {
    let mut result = Vec::new();
    while !s.is_empty() {
        s = s.trim_start();
        if s.is_empty() {
            break;
        }
        if s.starts_with("//") || s.starts_with("#line ") {
            s = s.split_once('\n').map_or("", |(_, rest)| rest);
            continue;
        }
        if let Some(comment) = s.strip_prefix("/*") {
            s = comment.split_once("*/").ok_or("unclosed comment")?.1;
            continue;
        }
        let b = s.as_bytes();
        let mut n = 1;
        match b[0] {
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                while n < b.len() && (b[n].is_ascii_alphanumeric() || b[n] == b'_') {
                    n += 1;
                }
            }
            b'0'..=b'9' | b'.' => {
                while n < b.len()
                    && (b[n].is_ascii_alphanumeric()
                        || b[n] == b'.'
                        || matches!(b[n], b'+' | b'-') && matches!(b[n - 1], b'e' | b'E'))
                {
                    n += 1;
                }
            }
            b'"' => {
                while n < b.len() && b[n] != b'"' {
                    if b[n] == b'\\' {
                        n += 1;
                    }
                    n += 1;
                }
                if n >= b.len() {
                    return Err("unclosed string");
                }
                n += 1;
            }
            c if !c.is_ascii_graphic() => return Err("invalid character"),
            _ => (),
        }
        if result.len() >= 1024 * 1024 || n > 65536 {
            return Err(LARGE);
        }
        result.push(&s[..n]);
        s = &s[n..];
    }
    Ok(result)
}

fn ident(word: &str) -> bool {
    word.as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
}

fn text(literal: &str) -> Parse<CString> {
    let inner = literal
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .ok_or(BAD)?;
    let mut out = Vec::new();
    let mut chars = inner.bytes();
    while let Some(mut c) = chars.next() {
        if c == b'\\' {
            c = match chars.next().ok_or(BAD)? {
                b'n' => b'\n',
                b't' => b'\t',
                b'r' => b'\r',
                x @ (b'\\' | b'"') => x,
                _ => return Err(UNSUPPORTED),
            };
        }
        out.push(c);
    }
    CString::new(out).map_err(|_| BAD)
}

fn uint(word: &str) -> Parse<u32> {
    let word = word.trim_end_matches(['u', 'U']);
    if let Some(digits) = word.strip_prefix("0x").or_else(|| word.strip_prefix("0X")) {
        u32::from_str_radix(digits, 16)
    } else {
        word.parse::<u32>()
    }
    .map_err(|_| "expected unsigned integer")
}

fn parse_type(name: &str, row_major: bool) -> Parse<Type> {
    let mut ty = Type {
        kind: 0,
        class: 4,
        rows: 0,
        cols: 0,
        elements: 0,
    };
    let name = name.to_ascii_lowercase();
    ty.kind = match name.as_str() {
        "string" => 4,
        "texture" => 5,
        "texture1d" => 6,
        "texture2d" => 7,
        "texture3d" => 8,
        "texturecube" => 9,
        "pixelshader" => 15,
        "vertexshader" => 16,
        _ => {
            let name = match name.as_str() {
                "matrix" => "float4x4",
                "vector" => "float4",
                other => other,
            };
            let (base, k) = [
                ("float", 3),
                ("half", 3),
                ("int", 2),
                ("uint", 2),
                ("bool", 1),
            ]
            .into_iter()
            .find(|(s, _)| name.starts_with(*s))
            .ok_or("unknown parameter type")?;
            let shape = &name[base.len()..];
            (ty.class, ty.rows, ty.cols) = if shape.is_empty() {
                (0, 1, 1)
            } else if let Some((r, c)) = shape.split_once('x') {
                (if row_major { 2 } else { 3 }, uint(r)?, uint(c)?)
            } else {
                (1, 1, uint(shape)?)
            };
            k
        }
    };
    Ok(ty)
}

type Assembler = fn(&str) -> Result<Vec<u32>, String>;

struct Parser<'a> {
    input: &'a str,
    tokens: &'a [&'a str],
    prog: Program,
    budget: Budget,
    globals: HashMap<CString, usize>,
    flags: u32,
    assemble: Assembler,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> &'a str {
        self.tokens.first().copied().unwrap_or("")
    }
    fn next(&mut self) -> Parse<&'a str> {
        let (&token, rest) = self
            .tokens
            .split_first()
            .ok_or("unexpected end of effect")?;
        self.tokens = rest;
        Ok(token)
    }
    fn eat(&mut self, token: &str) -> bool {
        if self.peek().eq_ignore_ascii_case(token) {
            self.tokens = &self.tokens[1..];
            true
        } else {
            false
        }
    }
    fn expect(&mut self, token: &str) -> Parse<()> {
        if self.eat(token) {
            Ok(())
        } else {
            Err("unexpected token in effect")
        }
    }
    fn name(&mut self, optional: bool) -> Parse<CString> {
        if optional && !ident(self.peek()) {
            return Ok(CString::default());
        }
        let word = self.next()?;
        if !ident(word) || word.len() > 1024 {
            return Err("expected identifier");
        }
        CString::new(word).map_err(|_| BAD)
    }
    fn number(&mut self, kind: u32) -> Parse<u32> {
        let negative = self.eat("-");
        if !negative {
            self.eat("+");
        }
        let word = self.next()?;
        let (bits, source) = if word.eq_ignore_ascii_case("true") {
            (1, 1)
        } else if word.eq_ignore_ascii_case("false") || word.eq_ignore_ascii_case("null") {
            (0, 1)
        } else if let Ok(value) = uint(word) {
            (
                if negative {
                    value.wrapping_neg()
                } else {
                    value
                },
                2,
            )
        } else {
            let f = word
                .trim_end_matches(['f', 'F', 'h', 'H'])
                .parse::<f32>()
                .map_err(|_| "expected numeric literal")?;
            if !f.is_finite() {
                return Err(BAD);
            }
            ((if negative { -f } else { f }).to_bits(), 3)
        };
        Ok(convert(bits, source, kind))
    }
    fn initializer(&mut self, ty: Type) -> Parse<Initial> {
        let explicit = self.eat("=");
        if ty.class == 4 {
            return if !explicit {
                Ok(Initial::Null)
            } else if ty.kind == 4 {
                Ok(Initial::Text(text(self.next()?)?))
            } else if self.eat("NULL") || self.eat("0") {
                Ok(Initial::Null)
            } else {
                Err(UNSUPPORTED)
            };
        }
        let mut vals = Vec::new();
        if explicit {
            let mut nesting = Vec::new();
            loop {
                if nesting.len() > 32 {
                    return Err(LARGE);
                }
                if self.eat("{") {
                    nesting.push("}");
                    continue;
                }
                if self.eat("(") {
                    nesting.push(")");
                    continue;
                }
                if ident(self.peek()) && self.tokens.get(1) == Some(&"(") {
                    let shape = parse_type(self.next()?, false)?;
                    if shape.class == 4 || shape.kind != ty.kind {
                        return Err(UNSUPPORTED);
                    }
                    continue;
                }
                vals.push(self.number(ty.kind)?);
                if vals.len() > ty.words() {
                    return Err("too many initializer components");
                }
                while let Some(&end) = nesting.last() {
                    if !self.eat(end) {
                        break;
                    }
                    nesting.pop();
                }
                if nesting.is_empty() {
                    break;
                }
                self.expect(",")?;
            }
            if vals.len() == 1 && ty.elements == 0 {
                vals.resize(ty.words(), vals[0]);
            }
            if vals.len() != ty.words() {
                return Err("incorrect initializer component count");
            }
        }
        vals.resize(ty.words(), 0);
        Ok(Initial::Words(vals))
    }
    fn annotations(&mut self) -> Parse<Vec<usize>> {
        let mut ids = Vec::new();
        if self.eat("<") {
            while !self.eat(">") {
                let id = self.declaration(true)?.ok_or(BAD)?;
                ids.push(id);
            }
        }
        Ok(ids)
    }
    fn enclosed(&mut self, start: &str, end: &str) -> Parse<&'a [&'a str]> {
        self.expect(start)?;
        let saved = self.tokens;
        let mut depth = 1u32;
        while depth != 0 {
            let word = self.next()?;
            if word == start {
                depth += 1;
            }
            if word == end {
                depth -= 1;
            }
        }
        Ok(&saved[..saved.len() - self.tokens.len() - 1])
    }
    fn declaration(&mut self, annotation: bool) -> Parse<Option<usize>> {
        let mut flags = if annotation { 4 } else { 0 };
        let mut row_major = self.flags & 8 != 0;
        loop {
            if !annotation && self.eat("shared") {
                flags |= 1;
            } else if self.eat("const") {
                flags |= 2;
            } else if self.eat("row_major") {
                row_major = true;
            } else if self.eat("column_major") {
                row_major = false;
            } else if !self.eat("uniform") && !self.eat("extern") {
                break;
            }
        }
        let typename = self.next()?;
        let name = self.name(false)?;
        if self.peek() == "(" && !annotation {
            self.enclosed("(", ")")?;
            if self.eat(":") {
                self.name(false)?;
            }
            self.enclosed("{", "}")?;
            self.prog.functions.push(name);
            self.budget.charge(128)?;
            return Ok(None);
        }
        let mut ty = parse_type(typename, row_major)?;
        if self.eat("[") {
            ty.elements = uint(self.next()?)?;
            if ty.elements == 0 {
                return Err(BAD);
            }
            self.expect("]")?;
        }
        ty.validate(&mut self.budget)?;
        let semantic = if self.eat(":") {
            self.name(false)?
        } else {
            CString::default()
        };
        let annotations = if annotation {
            Vec::new()
        } else {
            self.annotations()?
        };
        let initial = self.initializer(ty)?;
        self.expect(";")?;
        if !annotation
            && self
                .globals
                .insert(name.clone(), self.prog.params.len())
                .is_some()
        {
            return Err("duplicate parameter");
        }
        let i = self.prog.params.len();
        self.prog.params.push(Param {
            name,
            semantic,
            ty,
            flags,
            initial,
            annotations,
        });
        Ok(Some(i))
    }
    fn assignment(&mut self) -> Parse<Assignment> {
        self.budget.charge(128)?;
        let word = self.next()?;
        let state = *STATES
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(word))
            .ok_or(UNSUPPORTED)?;
        let index = if self.eat("[") {
            let n = uint(self.next()?)?;
            self.expect("]")?;
            n
        } else {
            0
        };
        self.expect("=")?;
        let value = if self.eat("<") {
            let name = self.name(false)?;
            self.expect(">")?;
            Value::Parameter(
                self.globals
                    .get(&name)
                    .copied()
                    .ok_or("unknown parameter")?,
            )
        } else if matches!(state.kind, 15 | 16) && self.eat("asm") {
            let tokens = self.enclosed("{", "}")?;
            let first = tokens.first().ok_or(BAD)?;
            let last = tokens.last().ok_or(BAD)?;
            let base = self.input.as_ptr() as usize;
            let start = first.as_ptr() as usize - base;
            let end = last.as_ptr() as usize - base + last.len();
            let source = self.input.get(start..end).ok_or(BAD)?;
            let words = (self.assemble)(source).map_err(|_| "invalid shader assembly")?;
            self.budget.charge(words.len() * 4)?;
            Value::Shader(words)
        } else if let Some(i) = self
            .globals
            .get(&CString::new(self.peek()).map_err(|_| BAD)?)
            .copied()
        {
            self.next()?;
            Value::Parameter(i)
        } else {
            let mut v = 0;
            loop {
                let n = if let Some(x) = state.named(self.peek()) {
                    self.next()?;
                    x
                } else {
                    self.number(if state.kind == 3 { 3 } else { 2 })?
                };
                v |= n;
                if state.kind != 2 || !self.eat("|") {
                    break;
                }
            }
            Value::Constant(v)
        };
        self.expect(";")?;
        let a = Assignment {
            state,
            index,
            value,
        };
        a.check(&self.prog)?;
        Ok(a)
    }
    fn technique(&mut self) -> Parse<()> {
        self.budget.charge(128)?;
        let name = self.name(true)?;
        let annotations = self.annotations()?;
        self.expect("{")?;
        let mut passes = Vec::new();
        while !self.eat("}") {
            if self.eat(";") {
                continue;
            }
            self.budget.charge(128)?;
            self.expect("pass")?;
            let name = self.name(true)?;
            let annotations = self.annotations()?;
            self.expect("{")?;
            let mut states = Vec::new();
            while !self.eat("}") {
                if !self.eat(";") {
                    states.push(self.assignment()?);
                }
            }
            passes.push(Pass {
                name,
                annotations,
                states,
            });
        }
        self.prog.techniques.push(Technique {
            name,
            annotations,
            passes,
        });
        Ok(())
    }
}

pub(super) fn source(input: &[u8], flags: u32, assemble: Assembler) -> Parse<Program> {
    if input.len() > MAX_INPUT {
        return Err(LARGE);
    }
    let src = std::str::from_utf8(input)
        .map_err(|_| "invalid source encoding")?
        .trim_start_matches('\u{feff}')
        .trim_end_matches(|c: char| c == '\0' || c.is_ascii_whitespace());
    let tokens = tokenize(src)?;
    if tokens.is_empty() {
        return Err("empty effect");
    }
    let mut parser = Parser {
        input: src,
        tokens: &tokens,
        prog: Program::default(),
        budget: Budget::default(),
        globals: HashMap::new(),
        flags,
        assemble,
    };
    while !parser.tokens.is_empty() {
        if parser.eat(";") {
            continue;
        }
        if parser.eat("technique") {
            parser.technique()?;
        } else if let Some(i) = parser.declaration(false)? {
            parser.prog.globals.push(i);
        }
    }
    Ok(parser.prog)
}
