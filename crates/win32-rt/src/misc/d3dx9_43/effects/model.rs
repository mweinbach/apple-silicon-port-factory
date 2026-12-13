//! The subset shared by the FX9 source reader, compiled effect reader,
//! parameter reflection, and device state application. Numeric type and
//! class IDs match the DirectX SDK d3dx9shader.h enums.

use super::state::State;
use std::ffi::CString;

pub(super) type Parse<T> = Result<T, &'static str>;
pub(super) const MAX_INPUT: usize = 32 * 1024 * 1024;
pub(super) const BAD: &str = "malformed effect";
pub(super) const LARGE: &str = "effect exceeds the supported size";
pub(super) const UNSUPPORTED: &str = "unsupported FX9 type, expression or state";

/// Account for expanded arrays and repeated references to an offset in
/// compiled FX9. Input byte length alone does not bound either cost.
#[derive(Default)]
pub(super) struct Budget(usize);

impl Budget {
    pub fn charge(&mut self, n: usize) -> Parse<()> {
        self.0 = self
            .0
            .checked_add(n)
            .filter(|&i| i <= MAX_INPUT)
            .ok_or(LARGE)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(super) struct Type {
    pub kind: u32,
    pub class: u32,
    pub rows: u32,
    pub cols: u32,
    pub elements: u32,
}

impl Type {
    pub fn validate(self, budget: &mut Budget) -> Parse<()> {
        if self.elements > 65536 {
            return Err(LARGE);
        }
        match (self.kind, self.class) {
            (1..=3, 0) if self.rows == 1 && self.cols == 1 => (),
            (1..=3, 1) if self.rows == 1 && (1..=4).contains(&self.cols) => (),
            (1..=3, 2 | 3) if (1..=4).contains(&self.rows) && (1..=4).contains(&self.cols) => (),
            (4..=9 | 15 | 16, 4) if self.rows == 0 && self.cols == 0 && self.elements == 0 => (),
            _ => return Err(UNSUPPORTED),
        }
        budget.charge(256 + self.len() * (16 + self.width() * 4))
    }
    pub fn len(self) -> usize {
        self.elements.max(1) as usize
    }
    pub fn width(self) -> usize {
        (self.rows * self.cols) as usize
    }
    pub fn words(self) -> usize {
        self.width() * self.len()
    }
    pub fn bytes(self) -> usize {
        if self.class == 4 {
            8
        } else {
            self.words() * 4
        }
    }
    pub fn label(self) -> String {
        let base = match self.kind {
            1 => "bool",
            2 => "int",
            3 => "float",
            4 => "string",
            5 => "texture",
            6 => "texture1D",
            7 => "texture2D",
            8 => "texture3D",
            9 => "textureCube",
            15 => "pixelshader",
            16 => "vertexshader",
            _ => "void",
        };
        match self.class {
            1 => format!("{base}{}", self.cols),
            2 | 3 => format!(
                "{} {base}{}x{}",
                if self.class == 2 {
                    "row_major"
                } else {
                    "column_major"
                },
                self.rows,
                self.cols
            ),
            _ => base.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Initial {
    Words(Vec<u32>),
    Text(CString),
    Null,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Param {
    pub name: CString,
    pub semantic: CString,
    pub ty: Type,
    pub flags: u32,
    pub initial: Initial,
    pub annotations: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Value {
    Constant(u32),
    Parameter(usize),
    Shader(Vec<u32>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Assignment {
    pub state: State,
    pub index: u32,
    pub value: Value,
}

impl Assignment {
    pub fn check(&self, p: &Program) -> Parse<()> {
        if !self.state.allows_index(self.index) {
            return Err(BAD);
        }
        match &self.value {
            Value::Constant(c) if self.state.kind < 4 || *c == 0 => Ok(()),
            Value::Parameter(i) => {
                let ty = p.params.get(*i).ok_or(BAD)?.ty;
                match self.state.kind {
                    2 | 3 if ty.words() == 1 => Ok(()),
                    5 if (5..=9).contains(&ty.kind) => Ok(()),
                    15 | 16 if self.state.kind == ty.kind => Ok(()),
                    _ => Err(UNSUPPORTED),
                }
            }
            Value::Shader(code) if valid_shader(self.state.kind, code) => Ok(()),
            _ => Err(UNSUPPORTED),
        }
    }
}

/// Validate the instruction stream before passing it to a device API
/// that accepts a version-word pointer with no separate length argument.
fn valid_shader(kind: u32, code: &[u32]) -> bool {
    let Some((&version, mut body)) = code.split_first() else {
        return false;
    };
    let tag = match kind {
        15 => 0xffff,
        16 => 0xfffe,
        _ => return false,
    };
    if version >> 16 != tag || !matches!((version >> 8) & 0xff, 2 | 3) {
        return false;
    }
    while let Some((&op, rest)) = body.split_first() {
        if op == 0xffff {
            return rest.is_empty();
        }
        let n = if op & 0xffff == 0xfffe {
            // A shader with bound effect parameters needs CTAB binding
            // before it can safely be used by a pass.
            if rest.first() == Some(&u32::from_le_bytes(*b"CTAB")) && rest.get(4) != Some(&0) {
                return false;
            }
            (op >> 16) & 0x7fff
        } else {
            (op >> 24) & 15
        };
        let Some(tail) = rest.get(n as usize..) else {
            return false;
        };
        body = tail;
    }
    false
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Pass {
    pub name: CString,
    pub annotations: Vec<usize>,
    pub states: Vec<Assignment>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Technique {
    pub name: CString,
    pub annotations: Vec<usize>,
    pub passes: Vec<Pass>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Program {
    pub params: Vec<Param>,
    pub globals: Vec<usize>,
    pub techniques: Vec<Technique>,
    pub functions: Vec<CString>,
}

impl Program {
    pub fn global(&self, name: &[u8]) -> Option<usize> {
        self.globals
            .iter()
            .copied()
            .find(|&i| self.params[i].name.as_bytes() == name)
    }

    pub fn disassemble(&self, color: bool) -> String {
        use std::fmt::Write;
        fn number(kind: u32, v: u32) -> String {
            match kind {
                1 => (v != 0).to_string(),
                3 => format!("{:?}", f32::from_bits(v)),
                _ => format!("0x{v:08x}"),
            }
        }
        fn param(p: &Program, i: usize, dst: &mut String) {
            let parm = &p.params[i];
            if parm.flags & 1 != 0 {
                dst.push_str("shared ")
            }
            if parm.flags & 2 != 0 {
                dst.push_str("const ")
            }
            let _ = write!(dst, "{} {}", parm.ty.label(), parm.name.to_string_lossy());
            if parm.ty.elements != 0 {
                let _ = write!(dst, "[{}]", parm.ty.elements);
            }
            if !parm.semantic.as_bytes().is_empty() {
                let _ = write!(dst, " : {}", parm.semantic.to_string_lossy());
            }
            annotations(p, &parm.annotations, dst);
            match &parm.initial {
                Initial::Words(vals) => {
                    dst.push_str(" = { ");
                    for (j, &v) in vals.iter().enumerate() {
                        if j != 0 {
                            dst.push_str(", ")
                        }
                        dst.push_str(&number(parm.ty.kind, v));
                    }
                    dst.push_str(" }");
                }
                Initial::Text(text) => {
                    let _ = write!(dst, " = {:?}", text.to_string_lossy());
                }
                Initial::Null => (),
            }
            dst.push(';');
        }
        fn annotations(p: &Program, list: &[usize], dst: &mut String) {
            if !list.is_empty() {
                dst.push_str(" < ");
                for &i in list {
                    param(p, i, dst);
                    dst.push(' ');
                }
                dst.push('>');
            }
        }
        let mut out = String::new();
        for &i in &self.globals {
            param(self, i, &mut out);
            out.push('\n');
        }
        for tech in &self.techniques {
            let _ = write!(out, "technique {}", tech.name.to_string_lossy());
            annotations(self, &tech.annotations, &mut out);
            out.push_str(" {\n");
            for pass in &tech.passes {
                let _ = write!(out, "    pass {}", pass.name.to_string_lossy());
                annotations(self, &pass.annotations, &mut out);
                out.push_str(" {\n");
                for a in &pass.states {
                    let _ = write!(out, "        {}", a.state.name);
                    if a.state.limit > 1 {
                        let _ = write!(out, "[{}]", a.index);
                    }
                    out.push_str(" = ");
                    match &a.value {
                        Value::Constant(v) => out.push_str(&number(a.state.kind, *v)),
                        Value::Parameter(i) => {
                            let _ = write!(out, "<{}>", self.params[*i].name.to_string_lossy());
                        }
                        Value::Shader(words) => {
                            out.push_str("asm { /* bytecode");
                            for word in words {
                                let _ = write!(out, " {word:08x}");
                            }
                            out.push_str(" */ }");
                        }
                    }
                    out.push_str(";\n");
                }
                out.push_str("    }\n");
            }
            out.push_str("}\n");
        }
        if color {
            let text = out
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            format!("<pre><font color=\"#0000ff\">{text}</font></pre>")
        } else {
            out
        }
    }
}

pub(super) fn convert(word: u32, from: u32, to: u32) -> u32 {
    match (from, to) {
        (3, 1) => u32::from(f32::from_bits(word) != 0.0),
        (2, 1) | (1, 2) => u32::from(word != 0),
        (1, 3) => (u32::from(word != 0) as f32).to_bits(),
        (2, 3) => (word as i32 as f32).to_bits(),
        (3, 2) => (f32::from_bits(word) as i32) as u32,
        _ => word,
    }
}
