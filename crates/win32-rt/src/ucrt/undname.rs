//! MSVC C++ symbol demangler (`__unDName`, `__unDNameEx`).
//!
//! Decodes MSVC decorated names — both RTTI `TypeDescriptor` names (`.?AV...`,
//! `.?AU...`, `.PEAV...`, primitives) and decorated function/method/data symbols
//! (`?foo@ns@@YAXH@Z`, `??0Cls@@QEAA@XZ`, `?$Vec@H@std@@`, back-references `0..9`).
//! Unparseable or plain C names are copied verbatim, matching Microsoft `undname.cxx`.

use std::ffi::c_void;

const UNDNAME_NO_LEADING_UNDERSCORES: u32 = 0x0001;
const UNDNAME_NO_MS_KEYWORDS: u32 = 0x0002;
const UNDNAME_NO_FUNCTION_RETURNS: u32 = 0x0004;
const UNDNAME_NO_ALLOCATION_LANGUAGE: u32 = 0x0010;
// Member qualifiers, operator names, arrays and templates adapted from Wine 12.0-rc2
// dlls/msvcrt/undname.c, Copyright 2000 Jon Griffiths, 2004 Eric Pouech.
// LGPL-2.1-or-later.
const UNDNAME_NO_THISTYPE: u32 = 0x0060;
const UNDNAME_NO_ACCESS_SPECIFIERS: u32 = 0x0080;
const UNDNAME_NO_MEMBER_TYPE: u32 = 0x0200;
const UNDNAME_NAME_ONLY: u32 = 0x1000;
const UNDNAME_TYPE_ONLY: u32 = 0x2000;
const UNDNAME_NO_ECSU: u32 = 0x8000;
// IDiaSymbol::get_undecoratedNameEx and MSVC 14.16 undname.cxx.
// These options require the extended entry's 32-bit flags argument.
const UNDNAME_NO_IDENT_CHAR_CHECK: u32 = 0x10000;
const UNDNAME_NO_PTR64: u32 = 0x20000;

const MAX_DEPTH: usize = 64;
const MAX_OUT: usize = 65_536;

const CV_CONST: u8 = 1;
const CV_VOLATILE: u8 = 2;

fn format_cv(cv: u8) -> &'static str {
    match cv & (CV_CONST | CV_VOLATILE) {
        0 => "",
        CV_CONST => "const",
        CV_VOLATILE => "volatile",
        _ => "const volatile",
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SpecialKind {
    Normal,
    CtorOrDtor,
    Conversion,
    VbaseDestructor,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NameContext {
    Standalone,
    Symbol,
    Class,
}

#[derive(Clone)]
struct TypeRepr {
    prefix: String,
    suffix: String,
    cv: u8,
}

impl TypeRepr {
    fn plain(prefix: String, cv: u8) -> Self {
        Self {
            prefix,
            suffix: String::new(),
            cv,
        }
    }

    fn byte_len(&self) -> usize {
        self.prefix.len().saturating_add(self.suffix.len())
    }

    fn into_string(mut self) -> String {
        if !self.suffix.is_empty() {
            self.prefix.push_str(&self.suffix);
        }
        self.prefix
    }

    fn render(&self) -> String {
        if self.suffix.is_empty() {
            self.prefix.clone()
        } else {
            let mut s = String::with_capacity(self.byte_len());
            s.push_str(&self.prefix);
            s.push_str(&self.suffix);
            s
        }
    }
}

struct Parser<'a> {
    src: &'a [u8],
    pos: usize,
    flags: u32,
    depth: usize,
    budget: usize,
    // A nested scope restores the insertion index while existing numeric
    // references can still address the highest slot populated so far.
    names: Vec<String>,
    next_name: usize,
    types: Vec<TypeRepr>,
}

impl<'a> Parser<'a> {
    fn new(src: &'a [u8], flags: u32) -> Self {
        Self {
            src,
            pos: 0,
            flags,
            depth: 0,
            budget: MAX_OUT,
            names: Vec::new(),
            next_name: 0,
            types: Vec::new(),
        }
    }

    /// Reserve `bytes` from the cumulative expansion budget before allocating, cloning,
    /// joining, or formatting, aborting with `None` if adversarial nesting/back-references
    /// would exceed `MAX_OUT`.
    fn charge(&mut self, bytes: usize) -> Option<()> {
        self.budget = self.budget.checked_sub(bytes)?;
        Some(())
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn peek_at(&self, off: usize) -> Option<u8> {
        self.src.get(self.pos.checked_add(off)?).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        Some(b)
    }

    fn eat(&mut self, expected: u8) -> bool {
        if self.peek() == Some(expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn enter(&mut self) -> Option<()> {
        if self.depth >= MAX_DEPTH {
            return None;
        }
        self.depth += 1;
        Some(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn push_name_ref(&mut self, name: &str) -> Option<()> {
        if self.next_name < 10 {
            self.charge(name.len())?;
            if let Some(slot) = self.names.get_mut(self.next_name) {
                slot.clear();
                slot.push_str(name);
            } else {
                self.names.push(name.to_string());
            }
            self.next_name += 1;
        }
        Some(())
    }

    fn push_type_ref(&mut self, ty: &TypeRepr) -> Option<()> {
        if self.types.len() < 10 {
            self.charge(ty.byte_len())?;
            self.types.push(ty.clone());
        }
        Some(())
    }

    fn kw(&self, s: &'static str) -> &'static str {
        if (self.flags & UNDNAME_NO_MS_KEYWORDS) != 0 {
            ""
        } else if (self.flags & UNDNAME_NO_LEADING_UNDERSCORES) != 0 {
            s.trim_start_matches('_')
        } else {
            s
        }
    }

    fn parse_simple_ident(&mut self) -> Option<String> {
        if let Some(b @ b'0'..=b'9') = self.peek() {
            self.pos += 1;
            let idx = (b - b'0') as usize;
            let len = self.names.get(idx)?.len();
            self.charge(len)?;
            return self.names.get(idx).cloned();
        }
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b == b'@' {
                break;
            }
            // Match Wine's literal ASCII identifier grammar. Keep modern
            // non-ASCII identifiers when the whole spelling is valid UTF-8.
            if self.flags & UNDNAME_NO_IDENT_CHAR_CHECK == 0
                && b.is_ascii()
                && !b.is_ascii_alphanumeric()
                && !matches!(b, b'_' | b'$' | b'<' | b'>')
            {
                return None;
            }
            self.pos += 1;
        }
        if self.pos == start || !self.eat(b'@') {
            return None;
        }
        let raw = std::str::from_utf8(&self.src[start..self.pos - 1]).ok()?;
        self.charge(raw.len())?;
        let s = raw.to_string();
        self.push_name_ref(&s)?;
        Some(s)
    }

    fn parse_signed_number(&mut self) -> Option<(bool, u64)> {
        let neg = self.eat(b'?');
        let b = self.bump()?;
        let mag: u64 = if b.is_ascii_digit() {
            ((b - b'0') as u64) + 1
        } else if b == b'@' {
            0
        } else if (b'A'..=b'P').contains(&b) {
            let mut v: u64 = (b - b'A') as u64;
            let mut terminated = false;
            while let Some(c) = self.bump() {
                if c == b'@' {
                    terminated = true;
                    break;
                }
                if !(b'A'..=b'P').contains(&c) {
                    return None;
                }
                v = v.checked_mul(16)?.checked_add((c - b'A') as u64)?;
            }
            if !terminated {
                return None;
            }
            v
        } else {
            return None;
        };
        Some((neg, mag))
    }

    // MSVC encodes an array as Y, a rank, each extent and an element
    // type. Check the minimum space for every extent before looping.
    fn array_dimensions(&mut self) -> Option<String> {
        let (negative, rank) = self.parse_signed_number()?;
        let rank = usize::try_from(rank).ok()?;
        if negative || rank == 0 || rank >= self.src.len() - self.pos || rank > self.budget / 3 {
            return None;
        }
        let mut bounds = String::new();
        for _ in 0..rank {
            let (negative, size) = self.parse_signed_number()?;
            if negative {
                return None;
            }
            let size = size.to_string();
            self.charge(size.len() + 2)?;
            bounds.push('[');
            bounds.push_str(&size);
            bounds.push(']');
        }
        Some(bounds)
    }

    fn array_indirection(&mut self, cv: u8, operator: &str) -> Option<TypeRepr> {
        let bounds = self.array_dimensions()?;
        let mut element = self.parse_type_with_cv(false, 0)?;
        self.charge(
            element
                .byte_len()
                .checked_add(bounds.len())?
                .checked_add(operator.len())?
                .checked_add(24)?,
        )?;
        if element.suffix.is_empty() {
            element.prefix.push(' ');
        } else if element.suffix.starts_with(")(") && element.prefix.ends_with(" *") {
            // In an array of function pointers the inner star touches the
            // calling convention, as in "__cdecl*(* p)[4]".
            element.prefix.remove(element.prefix.len() - 2);
        }
        element.prefix.push('(');
        let qualifier = format_cv(cv);
        if !qualifier.is_empty() {
            element.prefix.push_str(qualifier);
            element.prefix.push(' ');
        }
        element.prefix.push_str(operator);
        element.suffix = format!("){bounds}{}", element.suffix);
        Some(element)
    }

    fn parse_template_name(&mut self, context: NameContext) -> Option<(String, SpecialKind)> {
        self.enter()?;
        // Template names start a fresh name/type back-reference scope in MSVC mangling.
        let saved_names = std::mem::take(&mut self.names);
        let saved_index = std::mem::take(&mut self.next_name);
        let saved_types = std::mem::take(&mut self.types);
        let res = (|| {
            let (base, kind) = if context == NameContext::Symbol && self.peek() == Some(b'?') {
                let (name, kind) = self.parse_special_name()?;
                if kind == SpecialKind::VbaseDestructor
                    || (kind == SpecialKind::Normal && !name.starts_with("operator"))
                {
                    return None;
                }
                (name, kind)
            } else {
                (self.parse_simple_ident()?, SpecialKind::Normal)
            };
            let mut args = Vec::new();
            let mut closed = false;
            while let Some(b) = self.peek() {
                if b == b'@' {
                    self.pos += 1;
                    closed = true;
                    break;
                }
                // An empty variadic argument pack contributes no comma.
                if self.src[self.pos..].starts_with(b"$$V") {
                    self.pos += 3;
                    continue;
                }
                if b == b'?' || (b == b'$' && self.peek_at(1) == Some(b'D')) {
                    // The '?' form has a literal separator before the number.
                    self.pos += if b == b'?' { 1 } else { 2 };
                    let (neg, mag) = self.parse_signed_number()?;
                    let dash = if b == b'?' { "-" } else { "" };
                    let sign = if neg { "-" } else { "" };
                    let arg = format!("`template-parameter{dash}{sign}{mag}'");
                    self.charge(arg.len())?;
                    args.push(arg);
                } else if b == b'$' && self.peek_at(1) != Some(b'$') {
                    self.pos += 1;
                    match self.bump()? {
                        b'0' => {
                            let (neg, mag) = self.parse_signed_number()?;
                            let s = if neg && mag != 0 {
                                format!("-{mag}")
                            } else {
                                mag.to_string()
                            };
                            self.charge(s.len())?;
                            args.push(s);
                        }
                        b'1' | b'H' => {
                            let sym = self.parse_symbol_or_raw()?;
                            self.charge(sym.len().checked_add(1)?)?;
                            args.push(format!("&{sym}"));
                        }
                        _ => return None,
                    }
                } else {
                    let arg = self.parse_type(true)?;
                    args.push(arg);
                }
                if args.len() > 64 {
                    return None;
                }
            }
            if !closed && context != NameContext::Standalone {
                return None;
            }
            let mut total = base.len().checked_add(3)?;
            for a in &args {
                total = total.checked_add(a.len())?.checked_add(1)?;
            }
            self.charge(total)?;
            let joined = args.join(",");
            let space = if joined.ends_with('>') { " " } else { "" };
            let name = if kind == SpecialKind::Conversion {
                format!("operator<{joined}{space}> {{conv}}")
            } else {
                format!("{base}<{joined}{space}>")
            };
            Some((name, kind))
        })();
        self.names = saved_names;
        self.next_name = saved_index;
        self.types = saved_types;
        self.leave();
        let (name, kind) = res?;
        // Function template-ids are absent from subsequent name back-references.
        // Class templates do occupy a slot, including the enclosing class.
        if context == NameContext::Class {
            self.push_name_ref(&name)?;
        }
        Some((name, kind))
    }

    fn parse_special_name(&mut self) -> Option<(String, SpecialKind)> {
        // Called after leading `?`, when next char is also `?`.
        self.eat(b'?');
        let c = self.bump()?;
        let (s, kind) = match c {
            b'0' => ("{ctor}", SpecialKind::CtorOrDtor),
            b'1' => ("{dtor}", SpecialKind::CtorOrDtor),
            b'2' => ("operator new", SpecialKind::Normal),
            b'3' => ("operator delete", SpecialKind::Normal),
            b'4' => ("operator=", SpecialKind::Normal),
            b'5' => ("operator>>", SpecialKind::Normal),
            b'6' => ("operator<<", SpecialKind::Normal),
            b'7' => ("operator!", SpecialKind::Normal),
            b'8' => ("operator==", SpecialKind::Normal),
            b'9' => ("operator!=", SpecialKind::Normal),
            b'A' => ("operator[]", SpecialKind::Normal),
            b'B' => ("operator {conv}", SpecialKind::Conversion),
            b'C' => ("operator->", SpecialKind::Normal),
            b'D' => ("operator*", SpecialKind::Normal),
            b'E' => ("operator++", SpecialKind::Normal),
            b'F' => ("operator--", SpecialKind::Normal),
            b'G' => ("operator-", SpecialKind::Normal),
            b'H' => ("operator+", SpecialKind::Normal),
            b'I' => ("operator&", SpecialKind::Normal),
            b'J' => ("operator->*", SpecialKind::Normal),
            b'K' => ("operator/", SpecialKind::Normal),
            b'L' => ("operator%", SpecialKind::Normal),
            b'M' => ("operator<", SpecialKind::Normal),
            b'N' => ("operator<=", SpecialKind::Normal),
            b'O' => ("operator>", SpecialKind::Normal),
            b'P' => ("operator>=", SpecialKind::Normal),
            b'Q' => ("operator,", SpecialKind::Normal),
            b'R' => ("operator()", SpecialKind::Normal),
            b'S' => ("operator~", SpecialKind::Normal),
            b'T' => ("operator^", SpecialKind::Normal),
            b'U' => ("operator|", SpecialKind::Normal),
            b'V' => ("operator&&", SpecialKind::Normal),
            b'W' => ("operator||", SpecialKind::Normal),
            b'X' => ("operator*=", SpecialKind::Normal),
            b'Y' => ("operator+=", SpecialKind::Normal),
            b'Z' => ("operator-=", SpecialKind::Normal),
            b'_' => {
                let c2 = self.bump()?;
                match c2 {
                    b'0' => ("operator/=", SpecialKind::Normal),
                    b'1' => ("operator%=", SpecialKind::Normal),
                    b'2' => ("operator>>=", SpecialKind::Normal),
                    b'3' => ("operator<<=", SpecialKind::Normal),
                    b'4' => ("operator&=", SpecialKind::Normal),
                    b'5' => ("operator|=", SpecialKind::Normal),
                    b'6' => ("operator^=", SpecialKind::Normal),
                    b'7' => ("`vftable'", SpecialKind::Normal),
                    b'8' => ("`vbtable'", SpecialKind::Normal),
                    b'9' => ("`vcall'", SpecialKind::Normal),
                    b'A' => ("`typeof'", SpecialKind::Normal),
                    b'B' => ("`local static guard'", SpecialKind::Normal),
                    b'D' => ("`vbase destructor'", SpecialKind::VbaseDestructor),
                    b'E' => ("`vector deleting destructor'", SpecialKind::Normal),
                    b'F' => ("`default constructor closure'", SpecialKind::Normal),
                    b'G' => ("`scalar deleting destructor'", SpecialKind::Normal),
                    b'H' => ("`vector constructor iterator'", SpecialKind::Normal),
                    b'I' => ("`vector destructor iterator'", SpecialKind::Normal),
                    b'U' => ("operator new[]", SpecialKind::Normal),
                    b'V' => ("operator delete[]", SpecialKind::Normal),
                    b'_' if self.eat(b'K') => {
                        let literal = self.parse_simple_ident()?;
                        self.charge(literal.len().checked_add(12)?)?;
                        return Some((format!("operator \"\" {literal}"), SpecialKind::Normal));
                    }
                    b'R' => {
                        let r = self.bump()?;
                        match r {
                            b'0' => {
                                let ty = self.parse_type(false)?;
                                self.charge(ty.len().checked_add(24)?)?;
                                return Some((
                                    format!("{ty} `RTTI Type Descriptor'"),
                                    SpecialKind::Normal,
                                ));
                            }
                            b'1' => {
                                // The base descriptor encodes a PMD and attributes
                                // before its class, even in name-only mode.
                                let member = self.diagnostic_number()?;
                                let vbptr = self.diagnostic_number()?;
                                let vbslot = self.diagnostic_number()?;
                                let attributes = self.diagnostic_number()?;
                                if self.peek()? == b'@' {
                                    return None;
                                }
                                self.charge(48)?;
                                return Some((
                                    format!("`RTTI Base Class Descriptor at ({member},{vbptr},{vbslot},{attributes})'"),
                                    SpecialKind::Normal,
                                ));
                            }
                            b'2' => ("`RTTI Base Class Array'", SpecialKind::Normal),
                            b'3' => ("`RTTI Class Hierarchy Descriptor'", SpecialKind::Normal),
                            b'4' => ("`RTTI Complete Object Locator'", SpecialKind::Normal),
                            _ => return None,
                        }
                    }
                    _ => return None,
                }
            }
            _ => return None,
        };
        Some((s.to_string(), kind))
    }

    fn parse_unqualified_name(&mut self, context: NameContext) -> Option<(String, SpecialKind)> {
        if self.peek() == Some(b'?') && self.peek_at(1) == Some(b'$') {
            self.pos += 2;
            return self.parse_template_name(context);
        }
        if self.peek() == Some(b'?') {
            return self.parse_special_name();
        }
        Some((self.parse_simple_ident()?, SpecialKind::Normal))
    }

    fn parse_scope_chain(&mut self) -> Option<Vec<String>> {
        let mut scopes = Vec::new();
        while let Some(b) = self.peek() {
            if b == b'@' {
                self.pos += 1;
                return Some(scopes);
            }
            if b == b'?' && self.peek_at(1) == Some(b'$') {
                self.pos += 2;
                scopes.push(self.parse_template_name(NameContext::Class)?.0);
            } else if b == b'?' && self.peek_at(1) == Some(b'A') {
                // Anonymous namespace: `?A0x...@`
                let mut closed = false;
                while let Some(c) = self.bump() {
                    if c == b'@' {
                        closed = true;
                        break;
                    }
                }
                if !closed {
                    return None;
                }
                self.charge(21)?;
                scopes.push("`anonymous namespace'".to_string());
            } else if b == b'?' {
                self.pos += 1;
                if self.peek() == Some(b'?') {
                    // A local class encodes its enclosing function, including
                    // its complete signature. The nested symbol may refer to
                    // outer names without consuming their insertion slots.
                    self.enter()?;
                    let before = self.next_name;
                    let enclosing = self.parse_symbol_or_raw();
                    self.next_name = before;
                    self.leave();
                    let enclosing = enclosing?;
                    self.charge(enclosing.len().checked_add(2)?)?;
                    scopes.push(format!("`{enclosing}'"));
                } else {
                    let (negative, ordinal) = self.parse_signed_number()?;
                    self.charge(23)?;
                    let sign = if negative { "-" } else { "" };
                    scopes.push(format!("`{sign}{ordinal}'"));
                }
            } else {
                scopes.push(self.parse_simple_ident()?);
            }
            if scopes.len() > 64 {
                return None;
            }
        }
        None
    }

    fn parse_qualified_name(&mut self, context: NameContext) -> Option<(String, SpecialKind)> {
        let (unqual, kind) = self.parse_unqualified_name(context)?;
        let mut scopes = self.parse_scope_chain()?;
        scopes.reverse();
        let leaf = if kind == SpecialKind::CtorOrDtor {
            let base = scopes.last()?.as_str();
            let (prefix, args) = if let Some(args) = unqual.strip_prefix("{ctor}") {
                ("", args)
            } else {
                ("~", unqual.strip_prefix("{dtor}")?)
            };
            self.charge(base.len().checked_add(args.len())?.checked_add(1)?)?;
            format!("{prefix}{base}{args}")
        } else {
            unqual
        };
        if scopes.is_empty() {
            Some((leaf, kind))
        } else {
            let mut total = leaf.len();
            for s in &scopes {
                total = total.checked_add(s.len())?.checked_add(2)?;
            }
            self.charge(total)?;
            scopes.push(leaf);
            Some((scopes.join("::"), kind))
        }
    }

    fn parse_cv_bits(&mut self) -> Option<u8> {
        match self.bump()? {
            b'A' => Some(0),
            b'B' => Some(CV_CONST),
            b'C' => Some(CV_VOLATILE),
            b'D' => Some(CV_CONST | CV_VOLATILE),
            _ => None,
        }
    }

    fn parse_cv(&mut self) -> Option<&'static str> {
        Some(format_cv(self.parse_cv_bits()?))
    }

    // Extensions can occur on both sides of an indirection. E and I are
    // rendered in source order after the operator. F goes before it.
    fn pointer_extensions(&mut self) -> Option<(&'static str, String)> {
        let mut left = "";
        let mut right = String::new();
        let mut seen = 0;
        while let Some(code @ (b'E' | b'F' | b'I')) = self.peek() {
            let bit = 1u8 << (code - b'E');
            if seen & bit != 0 {
                return None;
            }
            seen |= bit;
            self.pos += 1;
            let keyword = match code {
                b'E' if self.flags & UNDNAME_NO_PTR64 != 0 => continue,
                b'E' => self.kw("__ptr64"),
                b'I' => self.kw("__restrict"),
                _ => {
                    left = self.kw("__unaligned");
                    continue;
                }
            };
            if !keyword.is_empty() {
                self.charge(keyword.len() + 1)?;
                if !right.is_empty() {
                    right.push(' ');
                }
                right.push_str(keyword);
            }
        }
        Some((left, right))
    }

    fn member_class(&mut self) -> Option<String> {
        let (name, kind) = self.parse_qualified_name(NameContext::Class)?;
        (kind == SpecialKind::Normal).then_some(name)
    }

    fn member_cv(&mut self) -> Option<(u8, Option<String>)> {
        if let Some(code @ b'Q'..=b'T') = self.peek() {
            self.pos += 1;
            // Q through T encode the same const/volatile bits as A through D.
            Some((code - b'Q', Some(self.member_class()?)))
        } else {
            Some((self.parse_cv_bits()?, None))
        }
    }

    fn method_qualifier(&mut self, explicit_this: bool) -> Option<String> {
        let (unaligned, right) = self.pointer_extensions()?;
        // MSVC 14.16 undname.cxx, getExtendedDataIndirectType. The
        // implicit this pointer consumes its managed marker silently.
        let managed = self.src[self.pos..].starts_with(b"$A");
        if managed {
            self.pos += 2;
        }
        let reference = if self.eat(b'G') {
            "&"
        } else if self.eat(b'H') {
            "&&"
        } else {
            ""
        };
        let cv = self.parse_cv()?;
        self.charge(52)?;
        if !explicit_this
            && !managed
            && reference.is_empty()
            && unaligned.is_empty()
            && (right.is_empty() || right == self.kw("__ptr64"))
        {
            // Preserve the existing direct method spelling for plain CV.
            return Some(if cv.is_empty() {
                String::new()
            } else {
                format!(" {cv}")
            });
        }
        let mut qualifier = cv.to_string();
        if !unaligned.is_empty() {
            if !qualifier.is_empty() {
                qualifier.push(' ');
            }
            qualifier.push_str(unaligned);
        }
        if !qualifier.is_empty() || !right.is_empty() {
            qualifier.push(' ');
        }
        // Wine UCRT joins __ptr64 and the reference suffix directly.
        qualifier.push_str(&right);
        if !reference.is_empty() {
            qualifier.push_str(reference);
            qualifier.push(' ');
        }
        Some(qualifier)
    }

    // $$A6 encodes the function itself, e.g. std::function<void()>.
    // A calling convention within a type survives NO_ALLOCATION_LANGUAGE.
    fn function_type(&mut self) -> Option<TypeRepr> {
        let convention = self.parse_calling_conv()?;
        let cc = self.kw(convention);
        let ret = self.parse_type(false)?;
        let params = self.parse_param_list(true)?;
        self.charge(
            ret.len()
                .checked_add(cc.len())?
                .checked_add(params.len())?
                .checked_add(3)?,
        )?;
        Some(TypeRepr::plain(format!("{ret} {cc}({params})"), 0))
    }

    fn function_pointer(&mut self, cv: u8) -> Option<TypeRepr> {
        let (class, qualifier) = match self.bump()? {
            b'8' => (self.member_class()?, self.method_qualifier(true)?),
            b'6' => (String::new(), String::new()),
            _ => return None,
        };
        let cc = self.parse_calling_conv()?;
        let ret = self.parse_type_with_cv(false, 0)?;
        let params = self.parse_param_list(false)?;
        let cc = if self.flags & UNDNAME_NO_ALLOCATION_LANGUAGE == 0 {
            self.kw(cc)
        } else {
            ""
        };
        let ptr_cv = format_cv(cv);
        self.charge(
            ret.byte_len()
                .checked_add(cc.len())?
                .checked_add(params.len())?
                .checked_add(ptr_cv.len())?
                .checked_add(class.len())?
                .checked_add(qualifier.len())?
                .checked_add(12)?,
        )?;
        let mut prefix = ret.prefix;
        if ret.suffix.is_empty() {
            prefix.push(' ');
        }
        prefix.push('(');
        if !cc.is_empty() {
            prefix.push_str(cc);
            prefix.push(' ');
        }
        if !class.is_empty() {
            prefix.push_str(&class);
            prefix.push_str("::");
        }
        prefix.push('*');
        if !ptr_cv.is_empty() {
            if class.is_empty() {
                prefix.push(' ');
            }
            prefix.push_str(ptr_cv);
        }
        let suffix = format!(")({params}){qualifier}{}", ret.suffix);
        Some(TypeRepr { prefix, suffix, cv })
    }

    fn indirection(
        &mut self,
        operator: &str,
        own_cv: u8,
        outer_cv: u8,
        in_args: bool,
    ) -> Option<TypeRepr> {
        let (unaligned, right) = self.pointer_extensions()?;
        let managed = self.src[self.pos..].starts_with(b"$A");
        let operator = if managed {
            self.pos += 2;
            match operator {
                "*" => "^",
                "&" => "%",
                _ => return None,
            }
        } else {
            operator
        };
        let (pointee_cv, class) = self.member_cv()?;
        if class.is_some() && operator != "*" {
            return None;
        }
        // Member data symbols repeat their storage qualifiers after the type.
        let cv = if class.is_some() && !in_args {
            outer_cv
        } else {
            own_cv | outer_cv
        };
        let class = class.as_deref().unwrap_or("");
        self.charge(
            class
                .len()
                .checked_add(unaligned.len())?
                .checked_add(right.len())?
                .checked_add(24)?,
        )?;
        let mut declarator = String::new();
        if !unaligned.is_empty() {
            declarator.push_str(unaligned);
            declarator.push(' ');
        }
        if !class.is_empty() {
            declarator.push_str(class);
            declarator.push_str("::");
        }
        declarator.push_str(operator);
        if !right.is_empty() {
            declarator.push(' ');
            declarator.push_str(&right);
        }
        if cv != 0 {
            declarator.push(' ');
            declarator.push_str(format_cv(cv));
        }

        let mut target = if self.eat(b'Y') {
            self.array_indirection(pointee_cv, &declarator)?
        } else {
            let mut target = self.parse_type_with_cv(false, pointee_cv)?;
            self.charge(
                target
                    .byte_len()
                    .checked_add(declarator.len())?
                    .checked_add(1)?,
            )?;
            if !declarator.starts_with('*')
                || target.suffix.is_empty()
                || !target.prefix.ends_with('*')
            {
                target.prefix.push(' ');
            }
            target.prefix.push_str(&declarator);
            target
        };
        target.cv = cv;
        Some(target)
    }

    fn parse_calling_conv(&mut self) -> Option<&'static str> {
        match self.bump()? {
            b'A' | b'B' => Some("__cdecl"),
            b'C' | b'D' => Some("__pascal"),
            b'E' | b'F' => Some("__thiscall"),
            b'G' | b'H' => Some("__stdcall"),
            b'I' | b'J' => Some("__fastcall"),
            b'Q' | b'R' => Some("__vectorcall"),
            _ => None,
        }
    }

    fn parse_type(&mut self, record_backref: bool) -> Option<String> {
        self.parse_type_with_cv(record_backref, 0)
            .map(TypeRepr::into_string)
    }

    fn parse_type_with_cv(&mut self, record_backref: bool, outer_cv: u8) -> Option<TypeRepr> {
        self.enter()?;
        let res = self.parse_type_inner(record_backref, outer_cv);
        self.leave();
        res
    }

    fn parse_type_inner(&mut self, record_backref: bool, outer_cv: u8) -> Option<TypeRepr> {
        if let Some(b @ b'0'..=b'9') = self.peek() {
            self.pos += 1;
            let idx = (b - b'0') as usize;
            let (base_len, base_cv) = {
                let r = self.types.get(idx)?;
                (r.byte_len(), r.cv)
            };
            let extra = format_cv(outer_cv & !base_cv);
            self.charge(base_len.checked_add(extra.len())?.checked_add(1)?)?;
            let mut r = self.types.get(idx)?.clone();
            if !extra.is_empty() {
                r.prefix.push(' ');
                r.prefix.push_str(extra);
            }
            r.cv = base_cv | outer_cv;
            return Some(r);
        }
        let start_pos = self.pos;
        let b = self.bump()?;
        let ty = match b {
            b'C' | b'D' | b'E' | b'F' | b'G' | b'H' | b'I' | b'J' | b'K' | b'M' | b'N' | b'O'
            | b'X' => {
                let base = match b {
                    b'C' => "signed char",
                    b'D' => "char",
                    b'E' => "unsigned char",
                    b'F' => "short",
                    b'G' => "unsigned short",
                    b'H' => "int",
                    b'I' => "unsigned int",
                    b'J' => "long",
                    b'K' => "unsigned long",
                    b'M' => "float",
                    b'N' => "double",
                    b'O' => "long double",
                    b'X' => "void",
                    _ => unreachable!(),
                };
                let cv = format_cv(outer_cv);
                if cv.is_empty() {
                    TypeRepr::plain(base.to_string(), 0)
                } else {
                    self.charge(base.len().checked_add(cv.len())?.checked_add(1)?)?;
                    TypeRepr::plain(format!("{base} {cv}"), outer_cv)
                }
            }
            b'Z' => TypeRepr::plain("...".to_string(), 0),
            b'_' => {
                let base = match self.bump()? {
                    b'D' => "__int8",
                    b'E' => "unsigned __int8",
                    b'F' => "__int16",
                    b'G' => "unsigned __int16",
                    b'H' => "__int32",
                    b'I' => "unsigned __int32",
                    b'J' => "__int64",
                    b'K' => "unsigned __int64",
                    b'L' => "__int128",
                    b'M' => "unsigned __int128",
                    b'N' => "bool",
                    b'Q' => "char8_t",
                    b'S' => "char16_t",
                    b'U' => "char32_t",
                    b'W' => "wchar_t",
                    _ => return None,
                };
                let cv = format_cv(outer_cv);
                if cv.is_empty() {
                    TypeRepr::plain(base.to_string(), 0)
                } else {
                    self.charge(base.len().checked_add(cv.len())?.checked_add(1)?)?;
                    TypeRepr::plain(format!("{base} {cv}"), outer_cv)
                }
            }
            b'V' | b'U' | b'T' | b'W' => {
                let tag = match b {
                    b'V' => "class ",
                    b'U' => "struct ",
                    b'T' => "union ",
                    b'W' => {
                        let _underlying = self.bump()?;
                        "enum "
                    }
                    _ => unreachable!(),
                };
                let (qname, _) = self.parse_qualified_name(NameContext::Class)?;
                let base = if (self.flags & UNDNAME_NO_ECSU) != 0 {
                    qname
                } else {
                    self.charge(tag.len().checked_add(qname.len())?)?;
                    format!("{tag}{qname}")
                };
                let cv = format_cv(outer_cv);
                if cv.is_empty() {
                    TypeRepr::plain(base, 0)
                } else {
                    self.charge(base.len().checked_add(cv.len())?.checked_add(1)?)?;
                    TypeRepr::plain(format!("{base} {cv}"), outer_cv)
                }
            }
            b'P' | b'Q' | b'R' | b'S' | b'A' | b'B' => {
                let is_ref = matches!(b, b'A' | b'B');
                let own_cv = match b {
                    b'Q' => CV_CONST,
                    b'R' | b'B' => CV_VOLATILE,
                    b'S' => CV_CONST | CV_VOLATILE,
                    _ => 0,
                };
                if !is_ref && matches!(self.peek(), Some(b'6' | b'8')) {
                    let cv = if !record_backref && self.peek() == Some(b'8') {
                        outer_cv
                    } else {
                        own_cv | outer_cv
                    };
                    self.function_pointer(cv)?
                } else {
                    self.indirection(
                        if is_ref { "&" } else { "*" },
                        own_cv,
                        outer_cv,
                        record_backref,
                    )?
                }
            }
            b'?' => {
                // Qualified primitive or template parameter (`?A...`, `?B...`, `$$...`)
                let cv = self.parse_cv_bits()?;
                let inner = self.parse_type_with_cv(false, cv | outer_cv)?;
                if record_backref && inner.byte_len() > 0 && (self.pos - start_pos) > 1 {
                    self.push_type_ref(&inner)?;
                }
                return Some(inner);
            }
            b'$' => {
                if self.eat(b'$') {
                    match self.bump()? {
                        b'A' if outer_cv == 0 && self.eat(b'6') => self.function_type()?,
                        b'B' => {
                            let bounds = if self.eat(b'Y') {
                                Some(self.array_dimensions()?)
                            } else {
                                None
                            };
                            let mut element = self.parse_type_with_cv(false, outer_cv)?;
                            if let Some(bounds) = bounds {
                                self.charge(
                                    element
                                        .byte_len()
                                        .checked_add(bounds.len())?
                                        .checked_add(1)?,
                                )?;
                                element.prefix.push(' ');
                                element.prefix.push_str(&bounds);
                            }
                            element
                        }
                        b'C' => {
                            let cv = self.parse_cv_bits()?;
                            self.parse_type_with_cv(false, cv | outer_cv)?
                        }
                        b'Q' => self.indirection("&&", 0, 0, record_backref)?,
                        b'T' => {
                            let cv = format_cv(outer_cv);
                            if cv.is_empty() {
                                TypeRepr::plain("std::nullptr_t".to_string(), 0)
                            } else {
                                self.charge(15usize.checked_add(cv.len())?)?;
                                TypeRepr::plain(format!("std::nullptr_t {cv}"), outer_cv)
                            }
                        }
                        b'V' => TypeRepr::plain(String::new(), 0),
                        _ => return None,
                    }
                } else {
                    return None;
                }
            }
            _ => return None,
        };
        // MSVC records every non-empty parameter type whose mangled encoding is > 1 byte
        // (including 2-byte extended primitives such as `_J`, `_N`, `_W` and `$$T`).
        if record_backref && ty.byte_len() > 0 && (self.pos - start_pos) > 1 {
            self.push_type_ref(&ty)?;
        }
        Some(ty)
    }

    fn parse_param_list(&mut self, require_z: bool) -> Option<String> {
        if self.peek() == Some(b'X') {
            self.pos += 1;
            if !self.eat(b'Z') && require_z {
                return None;
            }
            return Some("void".to_string());
        }
        let mut params = Vec::new();
        let mut closed = false;
        while let Some(b) = self.peek() {
            if b == b'@' {
                self.pos += 1;
                closed = true;
                break;
            }
            if b == b'Z' {
                self.pos += 1;
                params.push("...".to_string());
                closed = true;
                break;
            }
            params.push(self.parse_type(true)?);
            if params.len() > 64 {
                return None;
            }
        }
        if !closed || (!self.eat(b'Z') && require_z) {
            return None;
        }
        if params.is_empty() {
            Some("void".to_string())
        } else {
            let mut total = 0usize;
            for p in &params {
                total = total.checked_add(p.len())?.checked_add(1)?;
            }
            self.charge(total)?;
            Some(params.join(","))
        }
    }

    // Wine 12.0-rc2 dlls/msvcrt/undname.c get_number. Both compiler
    // thunks and RTTI base descriptors encode signed displacements here.
    fn diagnostic_number(&mut self) -> Option<String> {
        // The encoded displacements have Win32 ULONG width, even on x64.
        if self.peek() == Some(b'@') || self.src[self.pos..].starts_with(b"?@") {
            return None;
        }
        let (negative, value) = self.parse_signed_number()?;
        let value = u32::try_from(value).ok()?;
        let sign = if negative { "-" } else { "" };
        self.charge(11)?;
        Some(format!("{sign}{value}"))
    }

    fn thunk_adjustment(&mut self, sc: u8, name: &mut String) -> Option<&'static str> {
        let (access, kind, count) = match sc {
            b'G' | b'H' => (0, "adjustor", 1),
            b'O' | b'P' => (1, "adjustor", 1),
            b'W' | b'X' => (2, "adjustor", 1),
            b'$' => {
                let extended = self.eat(b'R');
                let access = match self.bump()? {
                    b'0' | b'1' => 0,
                    b'2' | b'3' => 1,
                    b'4' | b'5' => 2,
                    _ => return None,
                };
                if extended {
                    (access, "vtordispex", 4)
                } else {
                    (access, "vtordisp", 2)
                }
            }
            _ => return None,
        };
        self.charge(name.len().checked_add(64)?)?;
        name.push('`');
        name.push_str(kind);
        name.push('{');
        for index in 0..count {
            if index != 0 {
                name.push(',');
            }
            name.push_str(&self.diagnostic_number()?);
        }
        name.push_str("}' ");
        Some(
            [
                "[thunk]:private: ",
                "[thunk]:protected: ",
                "[thunk]:public: ",
            ][access],
        )
    }

    fn parse_symbol_or_raw(&mut self) -> Option<String> {
        if !self.eat(b'?') {
            return None;
        }
        if self.eat(b'$') {
            // A standalone template-id can end immediately after its arguments.
            return self
                .parse_template_name(NameContext::Standalone)
                .map(|(name, _)| name);
        }
        let operator_template = self.src[self.pos..].starts_with(b"?$?");
        let (mut qname, kind) = self.parse_qualified_name(NameContext::Symbol)?;
        let name_only = self.flags & UNDNAME_NAME_ONLY != 0;
        // A nested symbol must consume its full encoding even in name-only mode.
        if name_only && self.depth == 0 && kind != SpecialKind::Conversion {
            return Some(qname);
        }
        let Some(sc) = self.bump() else {
            return if kind == SpecialKind::Conversion { None } else { Some(qname) };
        };
        // Data members / globals (`0`..`5`) and special tables (`6`, `7`)
        match sc {
            b'0'..=b'5' => {
                let (access, is_static) = match sc {
                    b'0' => ("private: ", true),
                    b'1' => ("protected: ", true),
                    b'2' => ("public: ", true),
                    _ => ("", false),
                };
                let ty = self.parse_type_with_cv(false, 0)?;
                let (unaligned, right) = self.pointer_extensions()?;
                let (storage_cv, member) = if self.peek().is_some() {
                    self.member_cv()?
                } else {
                    (0, None)
                };
                if name_only {
                    return Some(qname);
                }
                let mut cv = format_cv(storage_cv & !ty.cv).to_string();
                if member.is_some() {
                    // The trailing class is a storage marker, not part of the name.
                    for qualifier in [unaligned, &right] {
                        if !qualifier.is_empty() {
                            if !cv.is_empty() {
                                cv.push(' ');
                            }
                            cv.push_str(qualifier);
                        }
                    }
                }
                self.charge(
                    access
                        .len()
                        .checked_add(if is_static { 7 } else { 0 })?
                        .checked_add(ty.byte_len())?
                        .checked_add(cv.len())?
                        .checked_add(qname.len())?
                        .checked_add(2)?,
                )?;
                let mut out = String::new();
                if (self.flags & UNDNAME_NO_ACCESS_SPECIFIERS) == 0 && !access.is_empty() {
                    out.push_str(access);
                }
                if (self.flags & UNDNAME_NO_MEMBER_TYPE) == 0 && is_static {
                    out.push_str("static ");
                }
                out.push_str(&ty.prefix);
                if !cv.is_empty() {
                    out.push(' ');
                    out.push_str(&cv);
                }
                out.push(' ');
                out.push_str(&qname);
                out.push_str(&ty.suffix);
                return Some(out);
            }
            b'6' | b'7' => {
                let cv = self.parse_cv()?;
                // Multiple inheritance produces a separate vftable/vbtable
                // for each participating base subobject.
                if self.peek().is_some_and(|ch| ch != b'@') {
                    let class = self.member_class()?;
                    if !name_only {
                        self.charge(qname.len().checked_add(class.len())?.checked_add(8)?)?;
                        qname = format!("{qname}{{for `{class}'}}");
                    }
                }
                if name_only || cv.is_empty() {
                    return Some(qname);
                }
                self.charge(cv.len().checked_add(qname.len())?.checked_add(1)?)?;
                return Some(format!("{cv} {qname}"));
            }
            _ => {}
        }

        if sc == b'$' && self.eat(b'B') {
            // A vcall thunk has neither a return type nor an argument list.
            let slot = self.diagnostic_number()?;
            if !self.eat(b'A') {
                return None;
            }
            let convention = self.parse_calling_conv()?;
            let cc = self.kw(convention);
            self.charge(qname.len().checked_add(64)?)?;
            let mut out = String::new();
            if !name_only && self.flags & UNDNAME_NO_ACCESS_SPECIFIERS == 0 {
                out.push_str("[thunk]: ");
            }
            if !name_only && self.flags & UNDNAME_NO_ALLOCATION_LANGUAGE == 0 && !cc.is_empty() {
                out.push_str(cc);
                out.push(' ');
            }
            out.push_str(&qname);
            out.push('{');
            out.push_str(&slot);
            out.push_str(",{flat}}' }'");
            return Some(out);
        }

        // Functions and methods.
        let thunk = matches!(sc, b'G' | b'H' | b'O' | b'P' | b'W' | b'X' | b'$');
        let (access, is_static, is_virtual, is_member) = match sc {
            _ if thunk => (self.thunk_adjustment(sc, &mut qname)?, false, true, true),
            b'A' | b'B' => ("private: ", false, false, true),
            b'C' | b'D' => ("private: ", true, false, true),
            b'E' | b'F' => ("private: ", false, true, true),
            b'I' | b'J' => ("protected: ", false, false, true),
            b'K' | b'L' => ("protected: ", true, false, true),
            b'M' | b'N' => ("protected: ", false, true, true),
            b'Q' | b'R' => ("public: ", false, false, true),
            b'S' | b'T' => ("public: ", true, false, true),
            b'U' | b'V' => ("public: ", false, true, true),
            b'Y' | b'Z' => ("", false, false, false),
            _ => return Some(qname),
        };

        let this_qualifier = if is_member && !is_static {
            let explicit = operator_template || thunk || kind == SpecialKind::VbaseDestructor;
            self.method_qualifier(explicit)?
        } else {
            String::new()
        };
        let cc = self.parse_calling_conv()?;
        let ret = if kind == SpecialKind::CtorOrDtor {
            let _ = self.eat(b'@');
            None
        } else {
            Some(self.parse_type_with_cv(false, 0)?)
        };
        if kind == SpecialKind::Conversion {
            let target = ret.as_ref()?.render();
            self.charge(qname.len().checked_add(target.len())?)?;
            qname.truncate(qname.strip_suffix("{conv}")?.len());
            qname.push_str(&target);
            if name_only && self.depth == 0 {
                return Some(qname);
            }
        }
        let params = self.parse_param_list(false)?;
        if name_only {
            return Some(qname);
        }

        self.charge(
            qname
                .len()
                .checked_add(params.len())?
                .checked_add(ret.as_ref().map_or(0, TypeRepr::byte_len))?
                .checked_add(64)?,
        )?;
        let mut out = String::new();
        if (self.flags & UNDNAME_NO_ACCESS_SPECIFIERS) == 0 && !access.is_empty() {
            out.push_str(access);
        }
        if (self.flags & UNDNAME_NO_MEMBER_TYPE) == 0 {
            if is_static {
                out.push_str("static ");
            }
            if is_virtual {
                out.push_str("virtual ");
            }
        }
        let ret_suffix = if (self.flags & UNDNAME_NO_FUNCTION_RETURNS) == 0
            && !(operator_template && kind == SpecialKind::Conversion)
        {
            if let Some(r) = ret {
                out.push_str(&r.prefix);
                out.push(' ');
                r.suffix
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        if (self.flags & UNDNAME_NO_ALLOCATION_LANGUAGE) == 0 {
            let k = self.kw(cc);
            if !k.is_empty() {
                out.push_str(k);
                out.push(' ');
            }
        }
        out.push_str(&qname);
        out.push('(');
        out.push_str(&params);
        out.push(')');
        if (self.flags & UNDNAME_NO_THISTYPE) == 0 {
            out.push_str(&this_qualifier);
        }
        out.push_str(&ret_suffix);
        Some(out)
    }
}

fn parse_type_only(bytes: &[u8], flags: u32) -> Option<String> {
    let mut p = Parser::new(bytes, flags);
    let ty = p.parse_type(false)?;
    if p.pos == p.src.len() {
        Some(ty)
    } else {
        None
    }
}

/// Demangle an MSVC C++ decorated name or RTTI `TypeDescriptor` name.
/// Returns the original input unchanged if it is not a recognized MSVC decorated name.
pub(crate) fn demangle_msvc(input: &str, flags: u32) -> String {
    if input.is_empty() {
        return String::new();
    }
    // Name-only output still includes template arguments and conversion types.
    let flags = if flags & UNDNAME_NAME_ONLY != 0 {
        flags | UNDNAME_NO_ECSU
    } else {
        flags
    };
    let bytes = input.as_bytes();
    let parsed = if let Some(rest) = bytes.strip_prefix(b".") {
        // RTTI TypeDescriptor names start with `.` (e.g. `.?AVFoo@ns@@`, `.PEAX`, `.H`).
        parse_type_only(rest, flags)
    } else if (flags & UNDNAME_TYPE_ONLY) != 0 {
        // Type-only mode accepts bare MSVC type encodings (`H`, `PEAX`, `VFoo@@`, `?AVFoo@@`)
        // without requiring a leading `?` or `.`.
        parse_type_only(bytes, flags).or_else(|| {
            if bytes.starts_with(b"?") {
                let mut p = Parser::new(bytes, flags);
                p.parse_symbol_or_raw()
            } else {
                None
            }
        })
    } else if bytes.starts_with(b"?") {
        let mut p = Parser::new(bytes, flags);
        p.parse_symbol_or_raw()
    } else {
        None
    };

    let mut out = parsed.unwrap_or_else(|| input.to_string());
    if out.len() > MAX_OUT {
        let mut end = MAX_OUT;
        while end > 0 && !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
    }
    out
}

unsafe fn undname_impl(
    output: *mut u8,
    name: *const u8,
    max_len: i32,
    p_alloc: Option<usize>,
    flags: u32,
) -> *mut u8 {
    use crate::kernel32::memory::{
        guest_io_accessible, inaccessible, read_terminated_bytes, write_guest_io_bytes,
    };
    let allocate = output.is_null() || max_len == 0;
    if !allocate && max_len < 0 {
        return std::ptr::null_mut();
    }
    // Snapshot before calling the allocator or writing the result. The caller
    // can pass an in-place buffer, and unrecognized names must retain their
    // original bytes even when the source is not valid UTF-8.
    let Ok(raw) = read_terminated_bytes::<1>(name as usize, crate::strings::DEFAULT_MAX_STR_LEN)
    else {
        return std::ptr::null_mut();
    };
    let mut bytes = match std::str::from_utf8(&raw) {
        Ok(text) => demangle_msvc(text, flags).into_bytes(),
        Err(_) => raw,
    };
    let capacity = if allocate {
        MAX_OUT
    } else {
        (max_len as usize - 1).min(MAX_OUT)
    };
    bytes.truncate(capacity);
    if bytes.try_reserve(1).is_err() {
        return std::ptr::null_mut();
    }
    bytes.push(0);
    // Wine dlls/msvcrt/undname.c selects caller-owned allocation for either
    // a null buffer or zero capacity, even if a buffer address was supplied.
    let dst = if !allocate {
        output
    } else if let Some(p_alloc) = p_alloc {
        if p_alloc == 0
            || inaccessible(p_alloc, 1, false).is_some()
            || crate::is_unregistered_host_text(p_alloc)
        {
            return std::ptr::null_mut();
        }
        crate::call_guest8(p_alloc, bytes.len() as u64, 0, 0, 0, 0, 0, 0, 0) as *mut u8
    } else {
        super::heap::malloc(bytes.len()).cast()
    };
    // Stage the terminator together with the name. A writable 4 KiB
    // subpage can share its host page with a protected sibling.
    if !guest_io_accessible(dst as usize, bytes.len(), true)
        || write_guest_io_bytes(dst, &bytes).is_err()
    {
        if allocate && p_alloc.is_none() {
            super::heap::free(dst.cast());
        }
        return std::ptr::null_mut();
    }
    dst
}

// __unDNameHelper in the VC8–12 x64 release CRT uses the CRT allocator
// and substitutes the RTTI/type-only mask when the caller supplies zero.
pub(crate) unsafe extern "win64" fn legacy_helper(
    output: *mut u8, name: *const u8, max_len: i32, flags: u16,
) -> *mut u8 {
    let flags = if flags == 0 { 0x2800 } else { u32::from(flags) };
    undname_impl(output, name, max_len, None, flags)
}

pub unsafe extern "win64" fn __unDName(
    output: *mut u8,
    name: *const u8,
    max_len: i32,
    p_alloc: usize,
    _p_free: usize,
    flags: u16,
) -> *mut u8 {
    undname_impl(output, name, max_len, Some(p_alloc), flags as u32)
}

// MSVC 14.16 crt/src/vcruntime/undname.cxx declares unsigned long flags
// for the extended entry and unsigned short for the six-argument entry.
pub unsafe extern "win64" fn __unDNameEx(
    output: *mut u8,
    name: *const u8,
    max_len: i32,
    p_alloc: usize,
    _p_free: usize,
    _get_param: *const c_void,
    flags: u32,
) -> *mut u8 {
    undname_impl(output, name, max_len, Some(p_alloc), flags)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn name_only_templates_and_member_qualifiers() {
        let read = "?read@Buf@@QEBAHXZ";
        assert_eq!(
            demangle_msvc(read, 0),
            "public: int __cdecl Buf::read(void) const"
        );
        for flags in [0x0020, 0x0040, 0x0060] {
            assert_eq!(
                demangle_msvc(read, flags),
                "public: int __cdecl Buf::read(void)"
            );
        }
        let convert = "??$convert@VWidget@ui@@@util@@YAXXZ";
        assert_eq!(demangle_msvc(convert, 0x1000), "util::convert<ui::Widget>");
        assert_eq!(
            demangle_msvc(convert, 0),
            "void __cdecl util::convert<class ui::Widget>(void)"
        );
        assert_eq!(
            demangle_msvc("??0?$Box@H@ui@@QEAA@XZ", 0),
            "public: __cdecl ui::Box<int>::Box<int>(void)"
        );
        assert_eq!(
            demangle_msvc("??1?$Box@H@ui@@UEAA@XZ", 0),
            "public: virtual __cdecl ui::Box<int>::~Box<int>(void)"
        );
    }

    // ABI cases based on Wine 12.0-rc2 dlls/ucrtbase/tests/cpp.c and
    // dlls/msvcrt/tests/cpp.c. Copyright 2016 Daniel Lehman (Esri),
    // 2003 Jon Griffiths. LGPL-2.1-or-later.
    #[test]
    fn template_arguments_and_reference_qualified_members() {
        assert_eq!(
            demangle_msvc("?AU?$Iter@H$0A@$$V@@", UNDNAME_TYPE_ONLY),
            "struct Iter<int,0>"
        );
        assert_eq!(
            demangle_msvc("??$make@$$T@ns@@YAX$$T@Z", 0),
            "void __cdecl ns::make<std::nullptr_t>(std::nullptr_t)"
        );
        assert_eq!(demangle_msvc("?$Empty@", 0), "Empty<>");
        assert_eq!(
            demangle_msvc("?$Pair@VOne@ns@@VTwo@2@", 0),
            "Pair<class ns::One,class ns::Two>"
        );
        assert_eq!(
            demangle_msvc("?$Pair@$DBAB@?C@", 0),
            "Pair<`template-parameter257',`template-parameter-2'>"
        );
        let literal = "??__K_tag@@YAHI@Z";
        assert_eq!(
            demangle_msvc(literal, 0),
            "int __cdecl operator \"\" _tag(unsigned int)"
        );
        let borrow = "?read@Buf@@QEGBAHXZ";
        assert_eq!(
            demangle_msvc(borrow, 0),
            "public: int __cdecl Buf::read(void)const __ptr64& "
        );
        assert_eq!(
            demangle_msvc(borrow, UNDNAME_NO_MS_KEYWORDS),
            "public: int Buf::read(void)const & "
        );
        assert_eq!(
            demangle_msvc(borrow, UNDNAME_NO_THISTYPE),
            "public: int __cdecl Buf::read(void)"
        );
        let take = "?take@Buf@@QEHAAX$$QEAH@Z";
        assert_eq!(
            demangle_msvc(take, 0),
            "public: void __cdecl Buf::take(int && __ptr64) __ptr64&& "
        );
        assert_eq!(
            demangle_msvc(take, UNDNAME_NO_MS_KEYWORDS),
            "public: void Buf::take(int &&)&& "
        );
        for invalid in [
            "?$Invalid@$$",
            "?$Invalid@$DB",
            "??__K@@YAHI@Z",
            "?read@Buf@@QEG",
        ] {
            assert_eq!(demangle_msvc(invalid, 0), invalid);
        }
    }

    // Inputs from clang++ --target=x86_64-pc-windows-msvc, with the
    // qualifier ordering checked against Wine's msvcrt/tests/cpp.c.
    #[test]
    fn array_declarators_preserve_extent_order_and_pointer_binding() {
        assert_eq!(
            demangle_msvc("?counts@@3PEAY02HEA", 0),
            "int (* __ptr64 counts)[3]"
        );
        assert_eq!(
            demangle_msvc("?callbacks@@3PEAY03P6AXF@ZEA", 0),
            "void (__cdecl*(* __ptr64 callbacks)[4])(short)"
        );
        assert_eq!(
            demangle_msvc("?inspect@@YAXPEAY138$$CBD@Z", 0),
            "void __cdecl inspect(char const (* __ptr64)[4][9])"
        );
        assert_eq!(
            demangle_msvc("??$capture@$$BY138$$CBD@@YAXXZ", 0),
            "void __cdecl capture<char const [4][9]>(void)"
        );
        assert_eq!(
            demangle_msvc("?read@@YAXAEAY02H@Z", 0),
            "void __cdecl read(int (& __ptr64)[3])"
        );
        assert_eq!(
            demangle_msvc("?take@@YAX$$QEAY02H@Z", UNDNAME_NO_MS_KEYWORDS),
            "void take(int (&&)[3])"
        );
        assert_eq!(
            demangle_msvc("?f@T@@QAEHQCY1BE@BO@D@Z", 0),
            "public: int __thiscall T::f(char (volatile * const)[20][30])"
        );
        for invalid in [
            "?counts@@3PEAY@2HEA",
            "?counts@@3PEAY?12HEA",
            "?counts@@3PEAY0?2HEA",
            "?counts@@3PEAYPPPPPPPPPPPPPPPP@2HEA",
            "?counts@@3PEAY0PPPPPPPPPPPPPPPPP@HEA",
            "??$capture@$$BY1",
        ] {
            assert_eq!(demangle_msvc(invalid, 0), invalid);
        }
        let too_deep = format!("{}H", "$$BY02".repeat(MAX_DEPTH + 1));
        assert_eq!(demangle_msvc(&too_deep, UNDNAME_TYPE_ONLY), too_deep);
    }

    // Member-pointer examples from clang++ --target=x86_64-pc-windows-msvc
    // and the qualifier order in Wine msvcrt/tests/cpp.c, cases 129, 133, 143–151.
    #[test]
    fn member_declarators_and_pointer_extensions() {
        assert_eq!(
            demangle_msvc("?p@@3PEQNode@@IEQ1@", 0),
            "unsigned int Node::* __ptr64 __ptr64 p"
        );
        assert_eq!(
            demangle_msvc("?t@@3RETNode@@IET1@", 0),
            "unsigned int const volatile Node::* __ptr64 const volatile __ptr64 t"
        );
        assert_eq!(
            demangle_msvc("?pass@@YAXPEQNode@@Y04H@Z", 0),
            "void __cdecl pass(int (Node::* __ptr64)[5])"
        );
        assert_eq!(
            demangle_msvc("?read@@YAXP8Node@@EBAHXZ@Z", 0),
            "void __cdecl read(int (__cdecl Node::*)(void)const __ptr64)"
        );
        assert_eq!(
            demangle_msvc("?scoped@@YAXP8Box@x@@EAAHF@ZPEQ12@N@Z", 0),
            "void __cdecl scoped(int (__cdecl x::Box::*)(short) __ptr64,double x::Box::* __ptr64)"
        );
        assert_eq!(
            demangle_msvc("??$run@XVNode@@@ns@@YA?AV?$Ret@X@@PEAVNode@@P82@EAAXXZ@Z", 0),
            "class Ret<void> __cdecl ns::run<void,class Node>(class Node * __ptr64,void (__cdecl Node::*)(void) __ptr64)"
        );

        let plain = "?plain@@YAXPEIFAH@Z";
        assert_eq!(
            demangle_msvc(plain, 0),
            "void __cdecl plain(int __unaligned * __ptr64 __restrict)"
        );
        assert_eq!(
            demangle_msvc(plain, UNDNAME_NO_LEADING_UNDERSCORES),
            "void cdecl plain(int unaligned * ptr64 restrict)"
        );
        assert_eq!(
            demangle_msvc(plain, UNDNAME_NO_MS_KEYWORDS),
            "void plain(int *)"
        );
        assert_eq!(
            demangle_msvc("?read@Buf@@QFCEXXZ", 0),
            "public: void __thiscall Buf::read(void)volatile __unaligned "
        );
        assert_eq!(
            demangle_msvc("?store@@YAXP$AAVBox@@BE$AAV1@@Z", 0),
            "void __cdecl store(class Box ^,class Box % __ptr64 volatile)"
        );
        for invalid in [
            "?read@@YAXP8Node@@EB",
            "?read@@YAXP89@EBAHXZ@Z",
            "?pass@@YAXPEQNode@@Y0@",
            "?p@@3PEQNode@@IEQ9@",
            "?plain@@YAXPEIIAH@Z",
            "?store@@YAXP$A@Z",
        ] {
            assert_eq!(demangle_msvc(invalid, 0), invalid);
        }
        let too_deep = format!("{}HXZ", "P8Node@@EAA".repeat(MAX_DEPTH + 1));
        assert_eq!(demangle_msvc(&too_deep, UNDNAME_TYPE_ONLY), too_deep);
    }

    // The template and local scopes are generated by Clang's x64 MSVC ABI.
    // The shadowed back-reference form also follows Wine msvcrt/tests/cpp.c.
    #[test]
    fn operator_templates_and_local_type_scopes() {
        assert_eq!(
            demangle_msvc("??$?DH@lib@@YAHAEBUScale@0@H@Z", 0),
            "int __cdecl lib::operator*<int>(struct lib::Scale const & __ptr64,int)"
        );
        assert_eq!(
            demangle_msvc("??$?0H@?$Wrapper@N@lib@@QEAA@H@Z", 0),
            "public: __cdecl lib::Wrapper<double>::Wrapper<double><int>(int) __ptr64"
        );
        let conversion = "??$?BH@?$Wrapper@N@lib@@QEAAHXZ";
        assert_eq!(
            demangle_msvc(conversion, 0),
            "public: __cdecl lib::Wrapper<double>::operator<int> int(void) __ptr64"
        );
        assert_eq!(
            demangle_msvc(conversion, UNDNAME_NAME_ONLY),
            "lib::Wrapper<double>::operator<int> int"
        );
        let local = "?advance@Local@?1??anchor@@YAHH@Z@SAHH@Z";
        assert_eq!(
            demangle_msvc(local, 0),
            "public: static int __cdecl `int __cdecl anchor(int)'::`2'::Local::advance(int)"
        );
        assert_eq!(
            demangle_msvc(local, UNDNAME_NAME_ONLY),
            "`anchor'::`2'::Local::advance"
        );
        assert_eq!(
            demangle_msvc("?ticks@?1??anchor@@YAHH@Z@4HA", 0),
            "int `int __cdecl anchor(int)'::`2'::ticks"
        );
        let inner = "struct `private: static int __cdecl Outer::call(struct Arg * __ptr64)'::`2'::Inner & __ptr64";
        assert_eq!(
            demangle_msvc(
                "?f@@YAAEAUInner@?1??call@Outer@@CAHPEAUArg@@@Z@AEAU1?1??23@CAH0@Z@@Z",
                0
            ),
            format!("{inner} __cdecl f({inner})")
        );
        assert_eq!(
            demangle_msvc("?f@Δ@@SAHXZ", 0),
            "public: static int __cdecl Δ::f(void)"
        );
        let nested = format!(
            "{}?anchor@@YAHH@Z{}",
            "?local@?1?".repeat(MAX_DEPTH + 1),
            "@SAHH@Z".repeat(MAX_DEPTH + 1)
        );
        assert_eq!(demangle_msvc(&nested, 0), nested);
        for invalid in ["??0aa.a@@QAE@XZ", "??$?_7H@lib@@6B@", "?t@?1??fn@@YAH"] {
            assert_eq!(demangle_msvc(invalid, 0), invalid);
        }
    }

    #[test]
    fn rtti_base_descriptors_decode_offsets_before_the_class() {
        // Clang x86_64-pc-windows-msvc. The second nonvirtual base is
        // 16 bytes into the object. The virtual base uses vbtable slot 4.
        for (name, expected) in [
            (
                "??_R1BA@?0A@EA@Right@@8",
                "Right::`RTTI Base Class Descriptor at (16,-1,0,64)'",
            ),
            (
                "??_R1A@A@3FA@Root@@8",
                "Root::`RTTI Base Class Descriptor at (0,0,4,80)'",
            ),
            (
                "??_R1A@?0A@EA@exception@std@@8",
                "std::exception::`RTTI Base Class Descriptor at (0,-1,0,64)'",
            ),
        ] {
            assert_eq!(demangle_msvc(name, 0), expected);
            assert_eq!(demangle_msvc(name, UNDNAME_NAME_ONLY), expected);
        }
        for invalid in [
            "??_R1A@?0A@",
            "??_R1@?0A@EA@Right@@8",
            "??_R1A@?0A@EA@@8",
            "??_R1BAAAAAAAA@?0A@EA@Right@@8",
        ] {
            assert_eq!(demangle_msvc(invalid, 0), invalid);
        }
    }

    #[test]
    fn thunk_offsets_and_subobject_tables() {
        assert_eq!(
            demangle_msvc("??_7Box@@6BRight@@@", 0),
            "const Box::`vftable'{for `Right'}"
        );
        assert_eq!(
            demangle_msvc("??_8Box@@7BLeft@@@", 0),
            "const Box::`vbtable'{for `Left'}"
        );
        assert_eq!(
            demangle_msvc("??_9Box@@$BA@AA", 0),
            "[thunk]: __cdecl Box::`vcall'{0,{flat}}' }'"
        );
        assert_eq!(
            demangle_msvc("?value@Double@@W7EAAHXZ", 0),
            "[thunk]:public: virtual int __cdecl Double::value`adjustor{8}' (void) __ptr64"
        );
        let vtordisp = "?value@Virtual@@$4PPPPPPPM@A@EAAHXZ";
        assert_eq!(
            demangle_msvc(vtordisp, 0),
            "[thunk]:public: virtual int __cdecl Virtual::value`vtordisp{4294967292,0}' (void) __ptr64"
        );
        assert_eq!(
            demangle_msvc(
                vtordisp,
                UNDNAME_NO_MS_KEYWORDS | UNDNAME_NO_MEMBER_TYPE | UNDNAME_NO_ACCESS_SPECIFIERS
            ),
            "int Virtual::value`vtordisp{4294967292,0}' (void)"
        );
        assert_eq!(
            demangle_msvc("?dispatch@Box@@$R4CE@BA@PPPPPPPM@7AE_NXZ", 0),
            "[thunk]:public: virtual bool __thiscall Box::dispatch`vtordispex{36,16,4294967292,8}' (void)"
        );
        for invalid in [
            "??_9Box@@$BA@XA",
            "?value@Double@@W",
            "?value@Virtual@@$4@A@EAAHXZ",
            "?value@Virtual@@$4BAAAAAAAA@A@EAAHXZ",
            "?value@Virtual@@$R6CE@BA@A@A@EAAHXZ",
        ] {
            assert_eq!(demangle_msvc(invalid, 0), invalid);
        }
    }

    #[test]
    fn nested_function_types_and_extended_x64_encodings() {
        // x86_64-pc-windows-msvc C++20 output. The function type inside
        // the template argument has no pointer and retains its own ABI.
        let launch = "?launch@@YAXU?$Work@$$A6AXXZ@@_N@Z";
        assert_eq!(
            demangle_msvc(launch, 0),
            "void __cdecl launch(struct Work<void __cdecl(void)>,bool)"
        );
        assert_eq!(
            demangle_msvc(launch, UNDNAME_NO_ALLOCATION_LANGUAGE),
            "void launch(struct Work<void __cdecl(void)>,bool)"
        );
        assert_eq!(
            demangle_msvc(launch, UNDNAME_NO_MS_KEYWORDS),
            "void launch(struct Work<void (void)>,bool)"
        );
        assert_eq!(
            demangle_msvc("?inspect@@YAXAEBU?$Work@$$A6AHFI@Z@@@Z", 0),
            "void __cdecl inspect(struct Work<int __cdecl(short,unsigned int)> const & __ptr64)"
        );
        assert_eq!(
            demangle_msvc("?x64@@YAXAEBU?$Work@$$A6QHFI@Z@@@Z", 0),
            "void __cdecl x64(struct Work<int __vectorcall(short,unsigned int)> const & __ptr64)"
        );
        assert_eq!(
            demangle_msvc("?eight@@YAX_QPEB_Q@Z", 0),
            "void __cdecl eight(char8_t,char8_t const * __ptr64)"
        );
        assert_eq!(
            demangle_msvc("?wide@@YAX_L_M@Z", 0),
            "void __cdecl wide(__int128,unsigned __int128)"
        );
        assert_eq!(
            demangle_msvc("??_DDer@@QEAAXXZ", 0),
            "public: void __cdecl Der::`vbase destructor'(void) __ptr64"
        );

        // Win64 vccorlib140.spec. Only the explicit managed pointer
        // carries a caret, and NO_THISTYPE suppresses only the implicit one.
        let get_type = "?GetType@Object@Platform@@QE$AAAPE$AAVType@2@XZ";
        assert_eq!(
            demangle_msvc(get_type, 0),
            "public: class Platform::Type ^ __ptr64 __cdecl Platform::Object::GetType(void) __ptr64"
        );
        assert_eq!(
            demangle_msvc(get_type, UNDNAME_NO_THISTYPE),
            "public: class Platform::Type ^ __ptr64 __cdecl Platform::Object::GetType(void)"
        );
        assert_eq!(
            demangle_msvc("??0COMException@Platform@@QE$AAA@HPE$AAVString@1@@Z", 0),
            "public: __cdecl Platform::COMException::COMException(int,class Platform::String ^ __ptr64) __ptr64"
        );
        for invalid in [
            ".$$A6AXX",
            ".$$A8AH@Z",
            "?foo@Bar@@QE$A",
            "?foo@Bar@@QE$BAHXZ",
        ] {
            assert_eq!(demangle_msvc(invalid, 0), invalid);
        }
    }

    #[test]
    fn extended_only_flags_preserve_other_keywords_and_identifier_boundaries() {
        let name = "?parse.debug@Name@@YAXPEAH@Z";
        assert_eq!(demangle_msvc(name, 0), name);
        assert_eq!(demangle_msvc(name, UNDNAME_NO_PTR64), name);
        assert_eq!(
            demangle_msvc(name, UNDNAME_NO_IDENT_CHAR_CHECK),
            "void __cdecl Name::parse.debug(int * __ptr64)"
        );
        let both = UNDNAME_NO_IDENT_CHAR_CHECK | UNDNAME_NO_PTR64;
        assert_eq!(
            demangle_msvc(name, both),
            "void __cdecl Name::parse.debug(int *)"
        );
        assert_eq!(
            demangle_msvc(name, both | UNDNAME_NAME_ONLY),
            "Name::parse.debug"
        );
        assert_eq!(
            demangle_msvc("?parse.debug@Name", both),
            "?parse.debug@Name"
        );
        assert_eq!(
            demangle_msvc("?plain@@YAXPEIFAH@Z", UNDNAME_NO_PTR64),
            "void __cdecl plain(int __unaligned * __restrict)"
        );
        assert_eq!(demangle_msvc(".PEAPEAX", UNDNAME_NO_PTR64), "void * *");
    }

    #[test]
    fn demangles_rtti_functions_templates_and_flags() {
        // RTTI TypeDescriptors & literal Windows flag values (UNDNAME_NO_ECSU = 0x8000, UNDNAME_32_BIT_DECODE = 0x0800)
        assert_eq!(demangle_msvc(".?AVsystem_error@std@@", 0), "class std::system_error");
        assert_eq!(
            demangle_msvc(".?AVsystem_error@std@@", 0x8000),
            "std::system_error"
        );
        assert_eq!(
            demangle_msvc(".?AVsystem_error@std@@", 0x0800),
            "class std::system_error"
        );
        assert_eq!(demangle_msvc(".?AU_Mbstatet@@", 0), "struct _Mbstatet");
        assert_eq!(demangle_msvc(".?AW4MyEnum@ns@@", 0), "enum ns::MyEnum");
        assert_eq!(demangle_msvc(".PEAVFoo@@", UNDNAME_NO_MS_KEYWORDS), "class Foo *");
        assert_eq!(demangle_msvc(".H", 0), "int");

        // UNDNAME_TYPE_ONLY (0x2000) decodes bare type encodings without requiring leading '?' or '.'.
        assert_eq!(demangle_msvc("H", 0x2000), "int");
        assert_eq!(demangle_msvc("PEAX", 0x2000), "void * __ptr64");
        assert_eq!(demangle_msvc("PEAX", 0x2000 | UNDNAME_NO_MS_KEYWORDS), "void *");
        assert_eq!(demangle_msvc("VFoo@ns@@", 0x2000), "class ns::Foo");
        assert_eq!(demangle_msvc("?AVFoo@ns@@", 0x2000), "class ns::Foo");
        assert_eq!(demangle_msvc("Hello", 0x2000), "Hello");
        assert_eq!(
            demangle_msvc(
                ".?AV?$basic_string@DU?$char_traits@D@std@@V?$allocator@D@2@@std@@",
                0
            ),
            "class std::basic_string<char,struct std::char_traits<char>,class std::allocator<char> >"
        );

        // Decorated functions, methods, ctors, dtors
        assert_eq!(
            demangle_msvc("?foo@ns@@YAXH@Z", 0),
            "void __cdecl ns::foo(int)"
        );
        assert_eq!(
            demangle_msvc("?foo@ns@@YAXH@Z", UNDNAME_NAME_ONLY),
            "ns::foo"
        );
        assert_eq!(
            demangle_msvc("??0Widget@ui@@QEAA@XZ", 0),
            "public: __cdecl ui::Widget::Widget(void)"
        );
        assert_eq!(
            demangle_msvc("??1Widget@ui@@UEAA@XZ", 0),
            "public: virtual __cdecl ui::Widget::~Widget(void)"
        );

        // Decorated data symbols preserve trailing const/volatile storage qualifiers
        // and apply UNDNAME_NO_ACCESS_SPECIFIERS / UNDNAME_NO_MEMBER_TYPE independently.
        assert_eq!(demangle_msvc("?x@C@@2HA", 0), "public: static int C::x");
        assert_eq!(
            demangle_msvc("?x@C@@2HA", UNDNAME_NO_ACCESS_SPECIFIERS),
            "static int C::x"
        );
        assert_eq!(
            demangle_msvc("?x@C@@2HA", UNDNAME_NO_MEMBER_TYPE),
            "public: int C::x"
        );
        assert_eq!(
            demangle_msvc("?x@C@@2HA", UNDNAME_NO_ACCESS_SPECIFIERS | UNDNAME_NO_MEMBER_TYPE),
            "int C::x"
        );
        assert_eq!(demangle_msvc("?k@A@@2HB", 0), "public: static int const A::k");
        assert_eq!(demangle_msvc("?v@A@@2HC", 0), "public: static int volatile A::v");
        assert_eq!(
            demangle_msvc("?cv@A@@2HD", 0),
            "public: static int const volatile A::cv"
        );
        assert_eq!(demangle_msvc("?g@@3HA", 0), "int g");
        assert_eq!(
            demangle_msvc("?p@A@@2PEBHEB", UNDNAME_NO_MS_KEYWORDS),
            "public: static int const * const A::p"
        );
        assert_eq!(
            demangle_msvc("?p@A@@2QEBHEB", UNDNAME_NO_MS_KEYWORDS),
            "public: static int const * const A::p"
        );

        // Nested pointer/reference CV qualifiers are reconciled once rather than duplicated.
        assert_eq!(
            demangle_msvc("?f@@YAXPEBQEAH@Z", 0),
            "void __cdecl f(int * __ptr64 const * __ptr64)"
        );
        assert_eq!(
            demangle_msvc("?f@@YAXPEBQEAH@Z", UNDNAME_NO_MS_KEYWORDS),
            "void f(int * const *)"
        );
        assert_eq!(
            demangle_msvc("?f@@YAXPECREAH@Z", UNDNAME_NO_MS_KEYWORDS),
            "void f(int * volatile *)"
        );
        assert_eq!(
            demangle_msvc("?f@@YAXPEDSEAH@Z", UNDNAME_NO_MS_KEYWORDS),
            "void f(int * const volatile *)"
        );
        assert_eq!(
            demangle_msvc("?f@@YAXPEBQEBH@Z", UNDNAME_NO_MS_KEYWORDS),
            "void f(int const * const *)"
        );
        assert_eq!(
            demangle_msvc("?f@@YAXAEBQEAH@Z", UNDNAME_NO_MS_KEYWORDS),
            "void f(int * const &)"
        );
        assert_eq!(
            demangle_msvc("?f@@YAX$$QEBQEAH@Z", UNDNAME_NO_MS_KEYWORDS),
            "void f(int * const &&)"
        );
        assert_eq!(
            demangle_msvc("?f@@YAXPEBQEBQEAH@Z", UNDNAME_NO_MS_KEYWORDS),
            "void f(int * const * const *)"
        );
        assert_eq!(
            demangle_msvc("?f@@YAXPECREBQEAH@Z", UNDNAME_NO_MS_KEYWORDS),
            "void f(int * const * volatile *)"
        );
        assert_eq!(
            demangle_msvc("?f@@YAXPEBQEAH0@Z", UNDNAME_NO_MS_KEYWORDS),
            "void f(int * const *,int * const *)"
        );
        assert_eq!(
            demangle_msvc(".?BQEAH", UNDNAME_NO_MS_KEYWORDS),
            "int * const"
        );

        // Signed/unsigned extreme template non-type integer arguments (`i64::MIN`, >64-bit reject).
        assert_eq!(
            demangle_msvc("?n@@YAXU?$T@$0?IAAAAAAAAAAAAAAA@@@@Z", 0),
            "void __cdecl n(struct T<-9223372036854775808>)"
        );
        assert_eq!(
            demangle_msvc("?n@@YAXU?$T@$0?0@@@Z", 0),
            "void __cdecl n(struct T<-1>)"
        );
        assert_eq!(
            demangle_msvc("?n@@YAXU?$T@$0?IAAAAAAAAAAAAAAAA@@@@Z", 0),
            "?n@@YAXU?$T@$0?IAAAAAAAAAAAAAAAA@@@@Z"
        );

        // Nested function-pointer declarators keep enclosing `*`/`&`/`&&` inside parentheses.
        assert_eq!(
            demangle_msvc("?q1@@YAXPEAP6AHH@Z@Z", UNDNAME_NO_MS_KEYWORDS),
            "void q1(int (**)(int))"
        );
        assert_eq!(
            demangle_msvc("?q1@@YAXPEAP6AHH@Z@Z", 0),
            "void __cdecl q1(int (__cdecl ** __ptr64)(int))"
        );
        assert_eq!(
            demangle_msvc("?q2@@YAXPEBQ6AHH@Z@Z", UNDNAME_NO_MS_KEYWORDS),
            "void q2(int (* const *)(int))"
        );
        assert_eq!(
            demangle_msvc("?q3@@YAXAEAP6AHH@Z@Z", UNDNAME_NO_MS_KEYWORDS),
            "void q3(int (* &)(int))"
        );
        assert_eq!(
            demangle_msvc("?q4@@YAXAEBQ6AHH@Z@Z", UNDNAME_NO_MS_KEYWORDS),
            "void q4(int (* const &)(int))"
        );
        assert_eq!(
            demangle_msvc("?q5@@YAX$$QEAP6AHH@Z@Z", UNDNAME_NO_MS_KEYWORDS),
            "void q5(int (* &&)(int))"
        );
        assert_eq!(
            demangle_msvc("?q6@@YAXPEAPEAP6AHH@Z@Z", UNDNAME_NO_MS_KEYWORDS),
            "void q6(int (***)(int))"
        );
        assert_eq!(
            demangle_msvc("?q7@@YAXP6AP6AHH@ZN@Z@Z", UNDNAME_NO_MS_KEYWORDS),
            "void q7(int (*(*)(double))(int))"
        );
        assert_eq!(
            demangle_msvc("?fp@A@@2Q6AHH@ZEA", UNDNAME_NO_MS_KEYWORDS),
            "public: static int (* const A::fp)(int)"
        );
        assert_eq!(
            demangle_msvc("?make_fn@@YAP6AHH@ZN@Z", UNDNAME_NO_MS_KEYWORDS),
            "int (* make_fn(double))(int)"
        );

        // Multi-byte extended primitives (`_J`, `_N`, `$$T`) participate in parameter type back-references.
        assert_eq!(
            demangle_msvc("?mix@@YAX_JPEAH0@Z", 0),
            "void __cdecl mix(__int64,int * __ptr64,__int64)"
        );
        assert_eq!(
            demangle_msvc("?f@@YAX_NPEAH0$$T2@Z", UNDNAME_NO_MS_KEYWORDS),
            "void f(bool,int *,bool,std::nullptr_t,std::nullptr_t)"
        );

        // Variadic function-pointer parameters consume the nested throw-spec terminator cleanly.
        assert_eq!(
            demangle_msvc("?pf@@YAXP6AHHZZ@Z", 0),
            "void __cdecl pf(int (__cdecl *)(int,...))"
        );
        assert_eq!(
            demangle_msvc("?pf2@@YAXP6AHZZ@Z", 0),
            "void __cdecl pf2(int (__cdecl *)(...))"
        );

        // Conversion operators (`??B`) splice the target type into the operator name.
        assert_eq!(
            demangle_msvc("??BA@@QEBAHXZ", 0),
            "public: int __cdecl A::operator int(void) const"
        );
        assert_eq!(
            demangle_msvc("??BA@@QEBAHXZ", UNDNAME_NO_FUNCTION_RETURNS),
            "public: __cdecl A::operator int(void) const"
        );
        assert_eq!(
            demangle_msvc("??BA@@QEBAHXZ", UNDNAME_NAME_ONLY),
            "A::operator int"
        );

        // Non-mangled C names pass through unchanged; deeply nested or exponential
        // back-reference bombs abort safely within budget and fall back to verbatim input.
        assert_eq!(demangle_msvc("plain_c_symbol", 0), "plain_c_symbol");
        let deep = format!("?{}@A@@YAXH@Z", "P".repeat(200));
        let _ = demangle_msvc(&deep, 0);
        let mut bomb = "V?$V@H@@".to_string();
        for _ in 0..16 {
            bomb = format!("V?$V@{bomb}V1@V1@V1@@@");
        }
        let rtti_bomb = format!(".{bomb}");
        assert_eq!(demangle_msvc(&rtti_bomb, 0), rtti_bomb);

        // Overlong unrecognized input containing a multibyte UTF-8 character straddling MAX_OUT
        // truncates cleanly at a UTF-8 character boundary without panicking.
        let mut long_utf8 = "a".repeat(MAX_OUT - 1);
        long_utf8.push('é');
        long_utf8.push_str("tail");
        let truncated = demangle_msvc(&long_utf8, 0);
        assert_eq!(truncated.len(), MAX_OUT - 1);
        assert!(truncated.bytes().all(|b| b == b'a'));
    }

    #[test]
    fn vc_helper_selects_default_type_decoration_and_owns_allocated_result() {
        unsafe {
            let p = legacy_helper(std::ptr::null_mut(), b"H\0".as_ptr(), 0, 0);
            assert!(!p.is_null());
            assert_eq!(crate::strings::from_ansi(p), "int");
            assert!(crate::heap::is_ours(p.cast()));
            crate::ucrt::heap::free(p.cast());
            let mut data = [0xa5u8; 10];
            let buf = data.as_mut_ptr().add(1);
            assert_eq!(legacy_helper(buf, b"?read@Buf@@QEBAHXZ\0".as_ptr(), 8, 0x1000), buf);
            assert_eq!(&data[1..9], b"Buf::re\0");
            assert_eq!((data[0], data[9]), (0xa5, 0xa5));
            assert!(legacy_helper(buf, std::ptr::null(), 8, 0).is_null());
        }
    }

    #[test]
    fn undname_abi_buffer_truncation_and_guest_allocator() {
        static ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn test_alloc(n: usize) -> *mut c_void {
            ALLOC_BYTES.store(n, Ordering::SeqCst);
            crate::ucrt::heap::malloc(n)
        }
        unsafe extern "win64" fn fail_alloc(n: usize) -> *mut c_void {
            ALLOC_BYTES.store(n, Ordering::SeqCst);
            std::ptr::null_mut()
        }

        unsafe {
            assert!(crate::lookup("api-ms-win-crt-private-l1-1-0.dll", "__unDName").is_some());
            assert!(crate::lookup("ucrtbase.dll", "__unDNameEx").is_some());

            // Caller-provided buffer + truncation.
            let mut buf = [0xAAu8; 32];
            let p = __unDName(
                buf.as_mut_ptr(),
                b".?AVFoo@Bar@@\0".as_ptr(),
                buf.len() as i32,
                0,
                0,
                0,
            );
            assert_eq!(p, buf.as_mut_ptr());
            assert_eq!(crate::strings::from_ansi(p), "class Bar::Foo");

            let dotted = c"?f.x@@YAXPEAH@Z".as_ptr().cast();
            let p = __unDNameEx(
                buf.as_mut_ptr(),
                dotted,
                buf.len() as i32,
                0,
                0,
                std::ptr::null(),
                UNDNAME_NO_IDENT_CHAR_CHECK | UNDNAME_NO_PTR64,
            );
            assert_eq!(p, buf.as_mut_ptr());
            assert_eq!(crate::strings::from_ansi(p), "void __cdecl f.x(int *)");
            let p = __unDName(buf.as_mut_ptr(), dotted, buf.len() as i32, 0, 0, 0);
            assert_eq!(p, buf.as_mut_ptr());
            assert_eq!(crate::strings::from_ansi(p), "?f.x@@YAXPEAH@Z");

            let mut tiny = [0xAAu8; 6];
            let p_tiny = __unDName(
                tiny.as_mut_ptr(),
                b".?AVFoo@Bar@@\0".as_ptr(),
                tiny.len() as i32,
                0,
                0,
                0,
            );
            assert_eq!(p_tiny, tiny.as_mut_ptr());
            assert_eq!(&tiny, b"class\0");

            // NULL output allocates via caller-supplied pAlloc callback.
            ALLOC_BYTES.store(0, Ordering::SeqCst);
            let p_alloc = __unDName(
                std::ptr::null_mut(),
                b"?foo@ns@@YAXH@Z\0".as_ptr(),
                0,
                test_alloc as *const () as usize,
                0,
                UNDNAME_NAME_ONLY as u16,
            );
            assert!(!p_alloc.is_null());
            assert_eq!(ALLOC_BYTES.load(Ordering::SeqCst), "ns::foo".len() + 1);
            assert_eq!(crate::strings::from_ansi(p_alloc), "ns::foo");
            crate::ucrt::heap::free(p_alloc.cast());

            // A zero-sized destination also selects the allocation path.
            let mut guard = [0xA5u8; 2];
            let p_zero = __unDNameEx(
                guard.as_mut_ptr(),
                b"?foo@ns@@YAXH@Z\0".as_ptr(),
                0,
                test_alloc as *const () as usize,
                0,
                std::ptr::null(),
                UNDNAME_NAME_ONLY,
            );
            assert!(!p_zero.is_null());
            assert_ne!(p_zero, guard.as_mut_ptr());
            assert_eq!(guard, [0xA5; 2]);
            assert_eq!(crate::strings::from_ansi(p_zero), "ns::foo");
            crate::ucrt::heap::free(p_zero.cast());

            ALLOC_BYTES.store(0, Ordering::SeqCst);
            assert!(__unDName(
                guard.as_mut_ptr(),
                b".H\0".as_ptr(),
                0,
                fail_alloc as *const () as usize,
                0,
                0,
            )
            .is_null());
            assert_eq!(ALLOC_BYTES.load(Ordering::SeqCst), "int".len() + 1);
            assert_eq!(guard, [0xA5; 2]);

            // Null input, no allocator for allocation mode, or negative length.
            assert!(__unDName(buf.as_mut_ptr(), std::ptr::null(), 32, 0, 0, 0).is_null());
            assert!(__unDName(std::ptr::null_mut(), b".H\0".as_ptr(), 0, 0, 0, 0).is_null());
            assert!(__unDName(buf.as_mut_ptr(), b".H\0".as_ptr(), 0, 0, 0, 0).is_null());
            assert!(__unDName(buf.as_mut_ptr(), b".H\0".as_ptr(), -1, 0, 0, 0).is_null());

            // Invalid ranges must fail before writing the result or calling
            // an invalid allocator. Unknown ANSI bytes remain byte-exact.
            let mut raw = [0xfe, b'A', 0, 0xa5];
            let p = raw.as_mut_ptr();
            assert_eq!(__unDName(p, p, 3, 0, 0, 0), p);
            assert_eq!(raw, [0xfe, b'A', 0, 0xa5]);
            let bad = usize::MAX as *mut u8;
            assert!(__unDName(p, bad, 3, 0, 0, 0).is_null());
            assert!(__unDName(bad, p, 3, 0, 0, 0).is_null());
            assert!(__unDName(p, p, 0, usize::MAX, 0, 0).is_null());
            assert_eq!(raw, [0xfe, b'A', 0, 0xa5]);
        }
    }

    #[test]
    fn demangler_registrations_use_win64_flag_widths() {
        let basic: unsafe extern "win64" fn(*mut u8, *const u8, i32, usize, usize, u16) -> *mut u8 =
            __unDName;
        let extended: unsafe extern "win64" fn(
            *mut u8,
            *const u8,
            i32,
            usize,
            usize,
            *const c_void,
            u32,
        ) -> *mut u8 = __unDNameEx;
        for dll in ["ucrtbase.dll", "vcruntime140.dll"] {
            assert_eq!(crate::lookup(dll, "__unDName"), Some(basic as *const ()));
            assert_eq!(
                crate::lookup(dll, "__unDNameEx"),
                Some(extended as *const ())
            );
        }
    }

    #[test]
    fn undecoration_stages_output_beside_a_protected_subpage() {
        use crate::kernel32::memory::{
            query, VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
            PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
        };
        let last_error = crate::teb::last_error();
        unsafe {
            let base = VirtualAlloc(
                std::ptr::null_mut(),
                0x4000,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!base.is_null());
            let page = base.add(4096);
            for protection in [PAGE_READONLY, PAGE_NOACCESS] {
                let start = page.sub(8);
                start.write_bytes(0x5a, 12);
                let mut old = 0;
                assert_ne!(VirtualProtect(page.cast(), 4096, protection, &mut old), 0);
                let raw = c".H".as_ptr().cast();
                assert_eq!(__unDName(start, raw, 4, 0, 0, 0), start);
                assert!(__unDName(page.sub(3), raw, 4, 0, 0, 0).is_null());
                assert!(__unDName(page, raw, 4, 0, 0, 0).is_null());
                assert_eq!(query(page as usize).unwrap().protect, protection);
                assert_ne!(
                    VirtualProtect(page.cast(), 4096, PAGE_READWRITE, &mut old),
                    0
                );
                assert_eq!(start.cast::<[u8; 12]>().read_unaligned(), *b"int\0ZZZZZZZZ");
            }
            assert_ne!(VirtualFree(base.cast(), 0, MEM_RELEASE), 0);
        }
        crate::teb::set_last_error(last_error);
    }
}
