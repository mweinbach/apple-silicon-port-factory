//! FX10 constant data and empty-pass techniques. The section layout follows
//! Wine 12 dlls/d3d10/effect.c (LGPL-2.1-or-later), copyright 2009 Henri
//! Verbeet for CodeWeavers and 2009 Rico Schüller. The restricted source
//! grammar and serializer reject shader/state assignments and annotations.

use super::dxbc::{build_dxbc_container, ParsedDxbc};
use std::collections::HashSet;
use std::fmt::Write;

const VERSION_40: u32 = 0xfeff_1001;
const VERSION_41: u32 = 0xfeff_1011;
const HEADER: usize = 19;
const MAX_ITEMS: usize = 16384;
const MAX_BUFFER: u32 = 4096 * 16;
const MAX_IDENTIFIER: usize = 255;
const MAX_SOURCE: usize = 8 << 20;
const INVALID: &str = "invalid FX10 bytecode";
const UNSUPPORTED: &str = "unsupported FX10 layout, state assignment, shader, annotation or object";
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Debug, Clone, PartialEq)]
pub(in crate::misc) struct Program {
    version: u32,
    pub buffers: Vec<Buffer>,
    pub techniques: Vec<Technique>,
}

#[derive(Debug, Clone, PartialEq)]
pub(in crate::misc) struct Technique {
    pub name: String,
    pub passes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub(in crate::misc) struct Buffer {
    pub name: String,
    pub bind: u32,
    pub size: u32,
    pub members: Vec<Member>,
}

#[derive(Debug, Clone, PartialEq)]
pub(in crate::misc) struct Member {
    pub name: String,
    pub semantic: String,
    pub offset: u32,
    pub default: Option<Vec<u8>>,
    pub ty: Numeric,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::misc) struct Numeric {
    pub base: u32,
    pub columns: u32,
}

impl Numeric {
    pub fn name(&self) -> String {
        let base = ["", "float", "int", "uint", "bool"][self.base as usize];
        if self.columns == 1 {
            base.to_owned()
        } else {
            format!("{base}{}", self.columns)
        }
    }

    fn parse(token: &str) -> Result<Self> {
        let (ty, columns) = match token.as_bytes().last().copied() {
            Some(c @ b'1'..=b'4') => (&token[..token.len() - 1], (c - b'0') as u32),
            _ => (token, 1),
        };
        let base = match ty {
            "float" => 1,
            "int" => 2,
            "uint" => 3,
            "bool" => 4,
            _ => return Err("expected a scalar or vector FX10 data type"),
        };
        Ok(Self { base, columns })
    }

    fn bits(self) -> u32 {
        let class = if self.columns == 1 { 1 } else { 2 };
        class | self.base << 3 | 1 << 8 | self.columns << 11
    }
}

fn ident(s: &str) -> bool {
    let mut chars = s.bytes();
    s.len() <= MAX_IDENTIFIER
        && chars
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && chars.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn words<const N: usize>(bytes: &mut &[u8]) -> Result<[u32; N]> {
    let (front, tail) = bytes.split_at_checked(N * 4).ok_or(INVALID)?;
    *bytes = tail;
    Ok(std::array::from_fn(|i| {
        u32::from_le_bytes(front[i * 4..i * 4 + 4].try_into().unwrap())
    }))
}

fn put(dst: &mut Vec<u8>, words: &[u32]) {
    dst.extend(words.iter().flat_map(|v| v.to_le_bytes()));
}

fn add_string(pool: &mut Vec<u8>, name: &str) -> u32 {
    if name.is_empty() {
        return 0;
    }
    let offset = pool.len() as u32;
    pool.extend_from_slice(name.as_bytes());
    pool.push(0);
    offset
}

fn string(pool: &[u8], off: u32, required: bool) -> Result<String> {
    if off == 0 && !required {
        return Ok(String::new());
    }
    let rest = pool.get(off as usize..).ok_or(INVALID)?;
    let len = rest
        .iter()
        .take(MAX_IDENTIFIER + 1)
        .position(|&x| x == 0)
        .ok_or(INVALID)?;
    let name = std::str::from_utf8(&rest[..len]).map_err(|_| INVALID)?;
    if !ident(name) && name != "$Globals" && name != "$Params" {
        return Err(INVALID);
    }
    Ok(name.to_owned())
}

impl Program {
    pub fn decode(container: &[u8]) -> Result<Self> {
        let mut section = if container.starts_with(b"DXBC") {
            let parsed = ParsedDxbc::parse_signed(container).ok_or(INVALID)?;
            if parsed
                .parts
                .iter()
                .filter(|(tag, _)| tag == b"FX10")
                .count()
                != 1
            {
                return Err(INVALID);
            }
            parsed.part(b"FX10").ok_or(INVALID)?
        } else {
            container
        };
        let h = words::<HEADER>(&mut section)?;
        if !matches!(h[0], VERSION_40 | VERSION_41) {
            return Err(INVALID);
        }
        if h[3..7].iter().chain(&h[9..]).any(|&x| x != 0) {
            return Err(UNSUPPORTED);
        }
        let (pool, mut records) = section.split_at_checked(h[8] as usize).ok_or(INVALID)?;
        if h[1] > 256 || h[1] as usize + h[2] as usize + h[7] as usize > MAX_ITEMS {
            return Err(INVALID);
        }
        let mut buffers = Vec::new();
        let mut variables = 0;
        let mut names = HashSet::new();
        let mut total_bytes = 0;
        for _ in 0..h[1] {
            let [name, size, flags, count, bind, annotations] = words(&mut records)?;
            if flags != 0 || annotations != 0 {
                return Err(UNSUPPORTED);
            }
            let name = string(pool, name, true)?;
            total_bytes += size as usize;
            if !names.insert(name.clone())
                || size > MAX_BUFFER
                || size % 16 != 0
                || total_bytes > MAX_SOURCE
                || count > h[2] - variables
            {
                return Err(INVALID);
            }
            variables += count;
            let mut members = Vec::new();
            let mut end = 0;
            for _ in 0..count {
                let [name, type_off, semantic, offset, init, flags, annotations] =
                    words(&mut records)?;
                if flags != 0 || annotations != 0 {
                    return Err(UNSUPPORTED);
                }
                let name = string(pool, name, true)?;
                if !names.insert(name.clone()) {
                    return Err(INVALID);
                }
                let semantic = string(pool, semantic, false)?;
                let mut ty_bytes = pool.get(type_off as usize..).ok_or(INVALID)?;
                let [ty_name, kind, elements, unpacked, stride, packed, bits] =
                    words(&mut ty_bytes)?;
                if kind != 1 || elements != 0 {
                    return Err(UNSUPPORTED);
                }
                let ty = Numeric::parse(&string(pool, ty_name, true)?)?;
                if bits != ty.bits()
                    || packed != ty.columns * 4
                    || unpacked != packed
                    || stride != 16
                {
                    return Err(UNSUPPORTED);
                }
                if offset % 4 != 0
                    || offset < end
                    || offset % 16 + packed > 16
                    || offset > size
                    || packed > size - offset
                {
                    return Err(INVALID);
                }
                end = offset + packed;
                let default = if init == 0 {
                    None
                } else {
                    Some(
                        pool.get(init as usize..init as usize + packed as usize)
                            .ok_or(INVALID)?
                            .to_owned(),
                    )
                };
                members.push(Member {
                    name,
                    semantic,
                    offset,
                    default,
                    ty,
                });
            }
            buffers.push(Buffer {
                name,
                size,
                bind,
                members,
            });
        }
        if variables != h[2] {
            return Err(INVALID);
        }

        let mut techniques = Vec::new();
        let mut pass_budget = MAX_ITEMS - h[1] as usize - h[2] as usize - h[7] as usize;
        for _ in 0..h[7] {
            let [name, count, annotations] = words(&mut records)?;
            if annotations != 0 {
                return Err(UNSUPPORTED);
            }
            pass_budget = pass_budget.checked_sub(count as usize).ok_or(INVALID)?;
            let name = string(pool, name, true)?;
            if !names.insert(name.clone()) {
                return Err(INVALID);
            }
            let mut seen = HashSet::new();
            let mut passes = Vec::new();
            for _ in 0..count {
                let [p, objects, annotations] = words(&mut records)?;
                if objects != 0 || annotations != 0 {
                    return Err(UNSUPPORTED);
                }
                let p = string(pool, p, false)?;
                if !p.is_empty() && !seen.insert(p.clone()) {
                    return Err(INVALID);
                }
                passes.push(p);
            }
            techniques.push(Technique { name, passes });
        }
        if !records.is_empty() {
            return Err(INVALID);
        }
        Ok(Self {
            version: h[0],
            buffers,
            techniques,
        })
    }

    fn encode(&self) -> Result<Vec<u8>> {
        let mut pool = vec![0; 4];
        let mut records = Vec::new();
        let mut head = [0; HEADER];
        head[0] = self.version;
        head[1] = self.buffers.len() as u32;
        head[7] = self.techniques.len() as u32;
        for b in &self.buffers {
            let count = b.members.len() as u32;
            put(
                &mut records,
                &[add_string(&mut pool, &b.name), b.size, 0, count, b.bind, 0],
            );
            head[2] += count;
            for m in &b.members {
                let ty_name = add_string(&mut pool, &m.ty.name());
                let type_off = pool.len() as u32;
                let width = m.ty.columns * 4;
                put(&mut pool, &[ty_name, 1, 0, width, 16, width, m.ty.bits()]);
                let init = if let Some(value) = &m.default {
                    let start = pool.len() as u32;
                    pool.extend_from_slice(value);
                    start
                } else {
                    0
                };
                put(
                    &mut records,
                    &[
                        add_string(&mut pool, &m.name),
                        type_off,
                        add_string(&mut pool, &m.semantic),
                        m.offset,
                        init,
                        0,
                        0,
                    ],
                );
            }
        }
        for t in &self.techniques {
            put(
                &mut records,
                &[add_string(&mut pool, &t.name), t.passes.len() as u32, 0],
            );
            for p in &t.passes {
                put(&mut records, &[add_string(&mut pool, p), 0, 0]);
            }
        }
        head[8] = pool.len() as u32;
        let mut section = Vec::new();
        put(&mut section, &head);
        section.extend(pool);
        section.extend(records);
        build_dxbc_container(1u32.to_le_bytes(), &[(*b"FX10", &section)]).ok_or("effect too large")
    }

    pub fn disassemble(&self, color: bool) -> String {
        let minor = u32::from(self.version == VERSION_41);
        let mut result = format!("// FX10 fx_4_{minor}\n");
        for b in &self.buffers {
            let _ = write!(result, "cbuffer {}", b.name);
            if b.bind != u32::MAX {
                let _ = write!(result, " : register(b{})", b.bind);
            }
            let _ = writeln!(result, " // {} bytes\n{{", b.size);
            for m in &b.members {
                let _ = write!(result, "    {} {}", m.ty.name(), m.name);
                if !m.semantic.is_empty() {
                    let _ = write!(result, " : {}", m.semantic);
                }
                let _ = write!(result, "; // offset {}", m.offset);
                if let Some(bytes) = &m.default {
                    result.push_str(", initializer");
                    for word in bytes.chunks_exact(4) {
                        let _ = write!(
                            result,
                            " {:#010x}",
                            u32::from_le_bytes(word.try_into().unwrap())
                        );
                    }
                }
                result.push('\n');
            }
            result.push_str("}\n");
        }
        for t in &self.techniques {
            let _ = writeln!(result, "technique10 {}\n{{", t.name);
            for p in &t.passes {
                let _ = writeln!(result, "    pass {p} {{}}");
            }
            result.push_str("}\n");
        }
        if color {
            let mut html = String::from("<pre>");
            for line in result.lines() {
                let (before, comment) = line.split_once("//").unwrap_or((line, ""));
                if let Some((keyword, rest)) = before.trim_start().split_once(' ') {
                    let _ = write!(
                        html,
                        "{}<font color=\"#0000ff\">{keyword}</font> {rest}",
                        &before[..before.len() - before.trim_start().len()]
                    );
                } else {
                    html.push_str(before);
                }
                if !comment.is_empty() {
                    let _ = write!(html, "<font color=\"#008000\">//{comment}</font>");
                }
                html.push('\n');
            }
            html.push_str("</pre>");
            html
        } else {
            result
        }
    }
}

struct Tokens<'a> {
    rest: &'a str,
    names: HashSet<String>,
    budget: usize,
}

impl<'a> Tokens<'a> {
    fn peek(&self) -> &'a str {
        let remaining = self.rest.trim_start();
        let n = remaining
            .bytes()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_')
            .count();
        if n > 0 {
            &remaining[..n]
        } else {
            remaining.get(..1).unwrap_or("")
        }
    }
    fn take(&mut self) -> Result<&'a str> {
        let token = self.peek();
        if token.is_empty() {
            return Err("unexpected end of FX10 source");
        }
        self.rest = &self.rest.trim_start()[token.len()..];
        Ok(token)
    }
    fn accept(&mut self, s: &str) -> bool {
        if self.peek() == s {
            let _ = self.take();
            true
        } else {
            false
        }
    }
    fn expect(&mut self, s: &str) -> Result<()> {
        if self.accept(s) {
            Ok(())
        } else {
            Err("unrecognized or unsupported FX10 expression")
        }
    }

    fn identifier(&mut self) -> Result<String> {
        let word = self.take()?;
        if !ident(word) {
            return Err("invalid FX10 identifier");
        }
        Ok(word.into())
    }
    fn item(&mut self) -> Result<()> {
        self.budget = self
            .budget
            .checked_sub(1)
            .ok_or("too many FX10 declarations")?;
        Ok(())
    }
    fn name(&mut self) -> Result<String> {
        self.item()?;
        let name = self.identifier()?;
        if !self.names.insert(name.clone()) {
            return Err("duplicate FX10 identifier");
        }
        Ok(name)
    }
    fn literal(&mut self, base: u32) -> Result<[u8; 4]> {
        let tail = self.rest.trim_start();
        let length = tail
            .bytes()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'+'))
            .count();
        let value = &tail[..length];
        self.rest = &tail[length..];
        let err = "expected FX10 literal initializer";
        Ok(match base {
            1 => {
                let v: f32 = value
                    .trim_end_matches(['f', 'F'])
                    .parse()
                    .map_err(|_| err)?;
                if !v.is_finite() {
                    return Err(err);
                }
                v.to_le_bytes()
            }
            2 => value.parse::<i32>().map_err(|_| err)?.to_le_bytes(),
            3 => value
                .trim_end_matches(['u', 'U'])
                .parse::<u32>()
                .map_err(|_| err)?
                .to_le_bytes(),
            4 => match value {
                "true" | "1" => [255; 4],
                "false" | "0" => [0; 4],
                _ => return Err(err),
            },
            _ => return Err(err),
        })
    }
    fn member(&mut self, buffer: &mut Buffer) -> Result<()> {
        let ty = Numeric::parse(self.take()?)?;
        let name = self.name()?;
        let semantic = if self.accept(":") {
            self.identifier()?
        } else {
            String::new()
        };
        let default = if self.accept("=") {
            let mut value = Vec::new();
            if ty.columns > 1 {
                self.expect(&ty.name())?;
                self.expect("(")?;
            }
            for i in 0..ty.columns {
                if i != 0 {
                    self.expect(",")?;
                }
                value.extend(self.literal(ty.base)?);
            }
            if ty.columns > 1 {
                self.expect(")")?;
            }
            Some(value)
        } else {
            None
        };
        self.expect(";")?;
        let width = ty.columns * 4;
        let offset = if buffer.size % 16 + width > 16 {
            buffer.size.next_multiple_of(16)
        } else {
            buffer.size
        };
        if offset + width > MAX_BUFFER {
            return Err("FX10 constant buffer exceeds 64 KiB");
        }
        buffer.size = offset + width;
        buffer.members.push(Member {
            name,
            semantic,
            default,
            offset,
            ty,
        });
        Ok(())
    }

    fn buffer(&mut self) -> Result<Buffer> {
        let name = self.name()?;
        let bind = if self.accept(":") {
            self.expect("register")?;
            self.expect("(")?;
            let id = self
                .take()?
                .strip_prefix('b')
                .and_then(|n| n.parse::<u32>().ok())
                .filter(|&n| n < 14)
                .ok_or("invalid FX10 buffer register")?;
            self.expect(")")?;
            id
        } else {
            u32::MAX
        };
        self.expect("{")?;
        let mut buffer = Buffer {
            name,
            bind,
            size: 0,
            members: Vec::new(),
        };
        while !self.accept("}") {
            self.member(&mut buffer)?;
        }
        buffer.size = buffer.size.next_multiple_of(16);
        Ok(buffer)
    }

    fn technique(&mut self) -> Result<Technique> {
        let name = self.name()?;
        self.expect("{")?;
        let mut passes = Vec::new();
        let mut names = HashSet::new();
        while !self.accept("}") {
            self.item()?;
            self.expect("pass")?;
            let p = if self.peek() != "{" {
                let n = self.identifier()?;
                if !names.insert(n.clone()) {
                    return Err("duplicate FX10 pass");
                }
                n
            } else {
                String::new()
            };
            self.expect("{")?;
            if !self.accept("}") {
                return Err(UNSUPPORTED);
            }
            passes.push(p);
            self.accept(";");
        }
        Ok(Technique { name, passes })
    }
}

pub(in crate::misc) fn compile(
    source: &str,
    target: &str,
    flags: u32,
    legacy: bool,
) -> Result<Vec<u8>> {
    if flags & !3 != 0 {
        return Err("unsupported FX10 compile flags");
    }
    let version = match target {
        "fx_4_0" => VERSION_40,
        "fx_4_1" => VERSION_41,
        _ => return Err("expected fx_4_0 or fx_4_1"),
    };
    let source = source.trim_end_matches('\0');
    if source.len() > MAX_SOURCE || !source.is_ascii() || source.contains('\0') {
        return Err("invalid FX10 text or size");
    }
    let mut tokens = Tokens {
        rest: source,
        names: HashSet::new(),
        budget: MAX_ITEMS,
    };
    let mut buffers = Vec::new();
    let mut techniques = Vec::new();
    let mut globals = Buffer {
        name: "$Globals".into(),
        bind: u32::MAX,
        size: 0,
        members: Vec::new(),
    };
    let mut bindings = HashSet::new();
    while !tokens.peek().is_empty() {
        if tokens.accept(";") {
            continue;
        }
        if tokens.accept("cbuffer") {
            let buffer = tokens.buffer()?;
            if buffer.bind != u32::MAX && !bindings.insert(buffer.bind) {
                return Err("duplicate FX10 buffer register");
            }
            if legacy || !buffer.members.is_empty() {
                buffers.push(buffer);
            }
        } else if tokens.accept("technique10") {
            techniques.push(tokens.technique()?);
        } else {
            tokens.member(&mut globals)?;
        }
    }
    if legacy || !globals.members.is_empty() {
        tokens.item()?;
        globals.size = globals.size.next_multiple_of(16);
        buffers.insert(0, globals);
    }
    if buffers.len() > 256 {
        return Err("too many FX10 buffers");
    }
    Program {
        version,
        buffers,
        techniques,
    }
    .encode()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_packing_versions_and_empty_passes() {
        let source = "cbuffer Scene : register(b3) {
            float3 coord : POSITION;
            float2 scale = float2(2, 4.5f);
            int dex = -3;
        }
        technique10 Show { pass Alpha {} pass {} }";
        for legacy in [false, true] {
            let code = compile(source, "fx_4_1", 0, legacy).unwrap();
            let p = Program::decode(&code).unwrap();
            assert_eq!(p.buffers.len(), 1 + legacy as usize);
            let b = p.buffers.last().unwrap();
            assert_eq!((b.bind, b.size), (3, 32));
            assert_eq!(
                b.members.iter().map(|m| m.offset).collect::<Vec<_>>(),
                [0, 16, 24]
            );
            assert_eq!(
                b.members[2].default.as_deref(),
                Some((-3i32).to_le_bytes().as_slice())
            );
            assert!(p.disassemble(false).contains("pass Alpha {}"));
            assert!(p.disassemble(true).contains("<font"));
            assert_eq!(p.encode().unwrap(), code);
        }
    }

    #[test]
    fn malformed_effects_never_produce_empty_success() {
        for source in [
            "technique10 Broken { pass P { x = 1; } }",
            "cbuffer A { float x; float x; }",
            "uint value = -1;",
            "Texture2D Tex;",
            "float4 v[2];",
        ] {
            assert!(compile(source, "fx_4_0", 0, false).is_err());
        }
        let mut code = compile("float n;", "fx_4_0", 0, false).unwrap();
        for length in 0..code.len() {
            assert!(Program::decode(&code[..length]).is_err());
        }
        code[16] ^= 0x10;
        assert!(Program::decode(&code).is_err());
        let mut raw = code[44..].to_owned();
        assert!(Program::decode(&raw).is_ok());
        for length in 0..raw.len() {
            assert!(Program::decode(&raw[..length]).is_err());
        }
        raw[8 * 4..9 * 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(Program::decode(&raw).is_err());
    }
}
