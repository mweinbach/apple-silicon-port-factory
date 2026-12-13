//! Bounded FX9 readers and writers. Layout adapted from Wine 12
//! dlls/d3dx9_36/effect.c (Christian Costa and Rico Schüller) and vkd3d's
//! libs/vkd3d-shader/fx.c (Nikolay Sivov for CodeWeavers), LGPL-2.1-or-later.
//! All offsets count bytes from just after the version and directory offset.

use super::{model::*, state::STATES};
use std::{collections::HashMap, ffi::CString};

pub(super) const MAGIC: u32 = 0xfeff0901;

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn at(data: &'a [u8], offset: u32) -> Parse<Self> {
        Ok(Self(data.get(offset as usize..).ok_or(BAD)?))
    }
    fn word(&mut self) -> Parse<u32> {
        let (first, rest) = self.0.split_first_chunk::<4>().ok_or(BAD)?;
        self.0 = rest;
        Ok(u32::from_le_bytes(*first))
    }
    fn data(&mut self) -> Parse<&'a [u8]> {
        let len = self.word()? as usize;
        let bytes = self.0.get(..len).ok_or(BAD)?;
        self.0 = self.0.get((len + 3) & !3..).ok_or(BAD)?;
        Ok(bytes)
    }
}

fn string(bytes: &[u8]) -> Parse<CString> {
    if bytes.is_empty() {
        return Ok(CString::default());
    }
    let no_nul = bytes.strip_suffix(&[0]).ok_or(BAD)?;
    CString::new(no_nul).map_err(|_| BAD)
}

struct Decoder<'a> {
    raw: &'a [u8],
    body: Reader<'a>,
    object_count: u32,
    strings: HashMap<u32, usize>,
    names: HashMap<CString, usize>,
    p: Program,
    budget: Budget,
}

impl Decoder<'_> {
    fn name(&mut self, offset: u32) -> Parse<CString> {
        let data = Reader::at(self.raw, offset)?.data()?;
        if data.len() > 1025 {
            return Err(LARGE);
        }
        self.budget.charge(data.len())?;
        string(data)
    }
    fn descriptor(&mut self) -> Parse<(Type, CString, CString, u32)> {
        let mut raw = Reader::at(self.raw, self.body.word()?)?;
        let value = self.body.word()?;
        let kind = raw.word()?;
        let class = raw.word()?;
        let name = self.name(raw.word()?)?;
        let semantic = self.name(raw.word()?)?;
        let elements = raw.word()?;
        let (rows, cols) = match class {
            0 | 2 | 3 => (raw.word()?, raw.word()?),
            1 => {
                let cols = raw.word()?;
                (raw.word()?, cols)
            }
            4 => (0, 0),
            _ => return Err(UNSUPPORTED),
        };
        let ty = Type {
            kind,
            class,
            rows,
            cols,
            elements,
        };
        ty.validate(&mut self.budget)?;
        Ok((ty, name, semantic, value))
    }
    fn parameter(&mut self, annotation: bool) -> Parse<usize> {
        let (ty, name, semantic, offset) = self.descriptor()?;
        if name.as_bytes().is_empty() {
            return Err(BAD);
        }
        let (flags, count) = if annotation {
            (4, 0)
        } else {
            (self.body.word()?, self.body.word()?)
        };
        let annotations = self.annotations(count)?;
        let i = self.p.params.len();
        let mut reader = Reader::at(self.raw, offset)?;
        let initial = if ty.class == 4 {
            let id = reader.word()?;
            if id >= self.object_count {
                return Err(BAD);
            }
            if id != 0 && self.strings.insert(id, i).is_some() {
                return Err(BAD);
            }
            Initial::Null
        } else {
            let mut words = Vec::with_capacity(ty.words());
            for _ in 0..ty.words() {
                words.push(reader.word()?);
            }
            Initial::Words(words)
        };
        if !annotation && self.names.insert(name.clone(), i).is_some() {
            return Err(BAD);
        }
        self.p.params.push(Param {
            name,
            semantic,
            ty,
            initial,
            flags,
            annotations,
        });
        Ok(i)
    }
    fn annotations(&mut self, n: u32) -> Parse<Vec<usize>> {
        let mut ids = Vec::new();
        for _ in 0..n {
            ids.push(self.parameter(true)?);
        }
        Ok(ids)
    }
    fn assignment(&mut self) -> Parse<Assignment> {
        let op = self.body.word()?;
        let state = *STATES.iter().find(|s| s.op == op).ok_or(UNSUPPORTED)?;
        let index = self.body.word()?;
        let (ty, _, _, offset) = self.descriptor()?;
        let bits = Reader::at(self.raw, offset)?.word()?;
        let value = if ty.class == 4 {
            if bits >= self.object_count || state.kind < 4 {
                return Err(BAD);
            }
            Value::Constant(0)
        } else if ty.words() == 1 {
            Value::Constant(convert(bits, ty.kind, state.kind))
        } else {
            return Err(UNSUPPORTED);
        };
        Ok(Assignment {
            state,
            index,
            value,
        })
    }
    fn technique(&mut self) -> Parse<Technique> {
        self.budget.charge(128)?;
        let offset = self.body.word()?;
        let name = self.name(offset)?;
        let acount = self.body.word()?;
        let count = self.body.word()?;
        let annotations = self.annotations(acount)?;
        let mut passes = Vec::new();
        for _ in 0..count {
            self.budget.charge(128)?;
            let offset = self.body.word()?;
            let name = self.name(offset)?;
            let acount = self.body.word()?;
            let scount = self.body.word()?;
            let annotations = self.annotations(acount)?;
            let mut states = Vec::new();
            for _ in 0..scount {
                states.push(self.assignment()?);
            }
            passes.push(Pass {
                name,
                annotations,
                states,
            });
        }
        Ok(Technique {
            name,
            annotations,
            passes,
        })
    }
    fn object(&mut self) -> Parse<()> {
        let id = self.body.word()?;
        let data = self.body.data()?;
        if id >= self.object_count {
            return Err(BAD);
        }
        if let Some(i) = self.strings.remove(&id) {
            let param = &mut self.p.params[i];
            if param.ty.kind == 4 && !data.is_empty() {
                self.budget.charge(data.len())?;
                param.initial = Initial::Text(string(data)?);
            } else if !data.is_empty() {
                return Err(UNSUPPORTED);
            }
        } else if !data.is_empty() {
            return Err(UNSUPPORTED);
        }
        Ok(())
    }
    fn resource(&mut self) -> Parse<()> {
        let technique = self.body.word()? as usize;
        let pass = self.body.word()? as usize;
        let _element = self.body.word()?;
        let state = self.body.word()? as usize;
        let usage = self.body.word()?;
        let bytes = self.body.data()?;
        let a = self
            .p
            .techniques
            .get_mut(technique)
            .and_then(|t| t.passes.get_mut(pass))
            .and_then(|p| p.states.get_mut(state))
            .ok_or(BAD)?;
        match usage {
            1 => {
                let name = string(bytes)?;
                a.value = Value::Parameter(*self.names.get(&name).ok_or(BAD)?);
            }
            0 if matches!(a.state.kind, 15 | 16) && bytes.len() % 4 == 0 => {
                self.budget.charge(bytes.len())?;
                if !bytes.is_empty() {
                    let mut data = Reader(bytes);
                    let mut code = Vec::with_capacity(bytes.len() / 4);
                    while !data.0.is_empty() {
                        code.push(data.word()?);
                    }
                    a.value = Value::Shader(code);
                }
            }
            _ => return Err(UNSUPPORTED),
        }
        Ok(())
    }
}

pub(super) fn decode(bytes: &[u8]) -> Parse<Program> {
    if bytes.len() > MAX_INPUT {
        return Err(LARGE);
    }
    let mut reader = Reader(bytes);
    if reader.word()? != MAGIC {
        return Err("not an FX9 program");
    }
    let size = reader.word()? as usize;
    let (raw, rest) = reader.0.split_at_checked(size).ok_or(BAD)?;
    let mut body = Reader(rest);
    let params = body.word()?;
    let techniques = body.word()?;
    let _shaders = body.word()?;
    let object_count = body.word()?;
    let mut d = Decoder {
        raw,
        body,
        object_count,
        strings: HashMap::new(),
        names: HashMap::new(),
        p: Program::default(),
        budget: Budget::default(),
    };
    for _ in 0..params {
        let id = d.parameter(false)?;
        d.p.globals.push(id);
    }
    for _ in 0..techniques {
        let t = d.technique()?;
        d.p.techniques.push(t);
    }
    let objects = d.body.word()?;
    let resources = d.body.word()?;
    for _ in 0..objects {
        d.object()?;
    }
    for _ in 0..resources {
        d.resource()?;
    }
    for t in &d.p.techniques {
        for pass in &t.passes {
            for a in &pass.states {
                a.check(&d.p)?;
            }
        }
    }
    Ok(d.p)
}

#[derive(Default)]
struct Block(Vec<u8>);

impl Block {
    fn offset(&self) -> u32 {
        self.0.len() as u32
    }
    fn write(&mut self, words: &[u32]) -> u32 {
        let offset = self.offset();
        for w in words {
            self.0.extend_from_slice(&w.to_le_bytes());
        }
        offset
    }
    fn data(&mut self, bytes: &[u8]) -> u32 {
        let start = self.write(&[bytes.len() as u32]);
        self.0.extend_from_slice(bytes);
        while self.0.len() % 4 != 0 {
            self.0.push(0);
        }
        start
    }
    fn name(&mut self, n: &CString) -> u32 {
        if n.as_bytes().is_empty() {
            0
        } else {
            self.data(n.as_bytes_with_nul())
        }
    }
}

#[derive(Default)]
struct Encoder {
    raw: Block,
    body: Block,
    object_data: Block,
    resources: Block,
    objects: u32,
    extra: u32,
    shaders: u32,
}

impl Encoder {
    fn descriptor(&mut self, p: &Param) {
        let name = self.raw.name(&p.name);
        let semantic = self.raw.name(&p.semantic);
        let t = p.ty;
        let offset = self
            .raw
            .write(&[t.kind, t.class, name, semantic, t.elements]);
        match t.class {
            1 => {
                self.raw.write(&[t.cols, t.rows]);
            }
            4 => (),
            _ => {
                self.raw.write(&[t.rows, t.cols]);
            }
        }
        let init = match &p.initial {
            Initial::Words(w) => self.raw.write(w),
            obj => {
                self.objects += 1;
                self.object_data.write(&[self.objects + self.extra]);
                self.object_data.data(match obj {
                    Initial::Text(s) => s.as_bytes_with_nul(),
                    _ => &[],
                });
                self.raw.write(&[self.objects + self.extra])
            }
        };
        self.body.write(&[offset, init]);
    }
    fn annotations(&mut self, p: &Program, ids: &[usize]) {
        for &i in ids {
            self.descriptor(&p.params[i]);
        }
    }
    fn assignment(
        &mut self,
        p: &Program,
        t: usize,
        pass: usize,
        id: usize,
        a: &Assignment,
    ) -> Parse<()> {
        let mut ty = a.state.kind;
        let mut data = 0;
        match &a.value {
            Value::Constant(v) => {
                data = *v;
                if ty >= 4 {
                    ty = 2;
                }
            }
            other => {
                let usage = u32::from(matches!(other, Value::Parameter(_)));
                self.resources
                    .write(&[t as u32, pass as u32, u32::MAX, id as u32, usage]);
                self.extra += 1;
                match other {
                    Value::Parameter(i) => {
                        self.resources.data(p.params[*i].name.as_bytes_with_nul());
                    }
                    Value::Shader(words) => {
                        self.resources.write(&[(words.len() * 4) as u32]);
                        self.resources.write(words);
                    }
                    _ => return Err(BAD),
                }
                if ty >= 4 {
                    data = self.objects + self.extra;
                }
                if self.resources.0.len() > MAX_INPUT {
                    return Err(LARGE);
                }
            }
        }
        let def = if ty >= 4 {
            self.raw.write(&[ty, 4, 0, 0, 0])
        } else {
            self.raw.write(&[ty, 2, 0, 0, 1, 1, 1])
        };
        let val = self.raw.write(&[data]);
        self.body.write(&[a.state.op, a.index, def, val]);
        Ok(())
    }
}

pub(super) fn encode(p: &Program) -> Parse<Vec<u8>> {
    if p.techniques.is_empty() {
        return Err("no techniques found");
    }
    let mut e = Encoder::default();
    e.raw.write(&[0]);
    for &i in &p.globals {
        let param = &p.params[i];
        e.descriptor(param);
        e.body.write(&[param.flags, param.annotations.len() as u32]);
        e.annotations(p, &param.annotations);
    }
    for (ti, t) in p.techniques.iter().enumerate() {
        let name = e.raw.name(&t.name);
        e.body
            .write(&[name, t.annotations.len() as u32, t.passes.len() as u32]);
        e.annotations(p, &t.annotations);
        for (pi, pass) in t.passes.iter().enumerate() {
            e.shaders += 1;
            let name = e.raw.name(&pass.name);
            e.body.write(&[
                name,
                pass.annotations.len() as u32,
                pass.states.len() as u32,
            ]);
            e.annotations(p, &pass.annotations);
            for (si, a) in pass.states.iter().enumerate() {
                e.assignment(p, ti, pi, si, a)?;
            }
        }
    }
    e.body.write(&[e.objects, e.extra]);
    let mut out = Block::default();
    out.write(&[MAGIC, e.raw.offset()]);
    out.0.extend(e.raw.0);
    out.write(&[
        p.globals.len() as u32,
        p.techniques.len() as u32,
        e.shaders,
        1 + e.objects + e.extra,
    ]);
    out.0.extend(e.body.0);
    out.0.extend(e.object_data.0);
    out.0.extend(e.resources.0);
    if out.0.len() > MAX_INPUT {
        return Err(LARGE);
    }
    Ok(out.0)
}

#[cfg(test)]
mod tests {
    use super::super::syntax::source;
    use super::*;
    fn parse(s: &[u8]) -> Parse<Program> {
        source(s, 0, |_| Err(String::new()))
    }

    #[test]
    fn compiled_effect_roundtrips_arrays_states_and_annotations() {
        let program = parse(
            br#"
            shared float4 Color[2] : COLOR0 <string Label="Color";> = {{1,0,0,1},{0,1,0,1}};
            bool blend = true; texture2D map;
            technique Draw <int Order=2;> {
                pass p { AlphaBlendEnable = <blend>; ColorOp[2]=Modulate; Texture[2]=<map>; }
                pass q <string test="yes";> { ZWriteEnable=false; CullMode=CW; }
            }
        "#,
        )
        .unwrap();
        assert_eq!(program.globals.len(), 3);
        assert_eq!(
            program.techniques[0].passes[0].states[1].value,
            Value::Constant(4)
        );
        let bytes = encode(&program).unwrap();
        assert_eq!(decode(&bytes), Ok(program.clone()));
        for n in 0..bytes.len() {
            assert!(
                decode(&bytes[..n]).is_err(),
                "accepted truncated program of {n} bytes"
            )
        }
        let source_text = program.disassemble(false);
        assert_eq!(parse(source_text.as_bytes()), Ok(program));
    }

    #[test]
    fn compiler_preserves_function_indices_and_allows_empty_techniques() {
        let p = parse(
            b"float4 foo() : COLOR { return 0; } float4 bar() : COLOR {return 0;} Technique {}",
        )
        .unwrap();
        assert_eq!(p.functions[1].as_bytes(), b"bar");
        assert_eq!(p.techniques.len(), 1);
        assert!(p.techniques[0].passes.is_empty());
        let binary = encode(&p).unwrap();
        assert!(decode(&binary).unwrap().functions.is_empty());
    }

    #[test]
    fn rejects_unknown_states_impossible_sizes_and_dangling_handles() {
        for src in [
            "float4 value[0xffffffff]; technique{}",
            "bool flag; technique T {pass P{Texture[0]=<flag>;}}",
            "technique T {pass P {Foo=0;}}",
            "technique T {pass P {CullMode=<missing>;}}",
            "technique T {pass P {Texture[40]=NULL;}}",
            "float3x5 invalid; technique{}",
            "string name=\"unterminated;",
        ] {
            assert!(parse(src.as_bytes()).is_err(), "accepted {src}");
        }
        let mut bytes = encode(&parse(b"float x=1;technique{}").unwrap()).unwrap();
        bytes[4..8].fill(255);
        assert!(decode(&bytes).is_err());
    }
}
