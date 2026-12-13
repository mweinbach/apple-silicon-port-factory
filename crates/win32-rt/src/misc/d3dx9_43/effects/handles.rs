//! Effect-local handle storage and D3DX descriptor layouts. Guest handles
//! are either a token from this instance or (unless LARGEADDRESSAWARE) a
//! bounded ANSI name. Do not interpret arbitrary pointers as Rust objects.

use super::*;

#[derive(Clone, Copy)]
pub(super) struct Selection {
    pub id: usize,
    pub ty: Type,
    pub offset: usize,
}

#[derive(Clone, Copy)]
enum Target {
    Parameter(usize, Option<usize>),
    Technique(usize),
    Pass(usize, usize),
    Function(usize),
}

#[repr(C)]
struct Token {
    prefix: u64,
    target: Target,
}

#[derive(Default)]
pub(super) struct Handles {
    tokens: Vec<Token>,
    parameters: Vec<usize>,
    techniques: Vec<usize>,
    functions: Vec<usize>,
}

impl Handles {
    pub fn new(p: &Program, compiler: bool) -> Self {
        let mut h = Self::default();
        for (id, param) in p.params.iter().enumerate() {
            h.parameters.push(h.tokens.len());
            h.push(Target::Parameter(id, None));
            for index in 0..param.ty.elements as usize {
                h.push(Target::Parameter(id, Some(index)));
            }
        }
        for (i, t) in p.techniques.iter().enumerate() {
            h.techniques.push(h.tokens.len());
            h.push(Target::Technique(i));
            for j in 0..t.passes.len() {
                h.push(Target::Pass(i, j));
            }
        }
        if compiler {
            for i in 0..p.functions.len() {
                h.functions.push(h.tokens.len());
                h.push(Target::Function(i));
            }
        }
        h
    }
    fn push(&mut self, target: Target) {
        self.tokens.push(Token { prefix: 0, target });
    }
    fn resolve(&self, handle: Handle) -> Option<Target> {
        let bytes = (handle as usize).checked_sub(self.tokens.as_ptr() as usize)?;
        let size = std::mem::size_of::<Token>();
        if bytes % size != 0 {
            return None;
        }
        self.tokens.get(bytes / size).map(|t| t.target)
    }
    fn token(&self, index: usize) -> Handle {
        self.tokens
            .get(index)
            .map_or(null(), |t| (t as *const Token).cast())
    }
    fn param(&self, i: usize) -> Handle {
        self.token(self.parameters[i])
    }
    pub fn technique(&self, i: usize) -> Handle {
        self.token(self.techniques[i])
    }
}

impl Fx {
    fn named_parameter(&self, name: &[u8]) -> Option<(usize, Option<usize>)> {
        let (name, element) = if let Some(pos) = name.iter().position(|&c| c == b'[') {
            let index = name[pos + 1..].strip_suffix(b"]")?;
            if !index.iter().all(u8::is_ascii_digit) {
                return None;
            }
            (
                &name[..pos],
                Some(std::str::from_utf8(index).ok()?.parse::<usize>().ok()?),
            )
        } else {
            (name, None)
        };
        let id = self.p.global(name)?;
        if element.is_some_and(|e| e >= self.p.params[id].ty.elements as usize) {
            return None;
        }
        Some((id, element))
    }
    unsafe fn resolve(&self, handle: Handle) -> Hr<Target> {
        if let Some(t) = self.handles.resolve(handle) {
            return Ok(t);
        }
        if self.flags & 0x20000 != 0 {
            return Err(INVALID);
        }
        let name = read_string(handle)?;
        let (i, e) = self.named_parameter(name.as_bytes()).ok_or(INVALID)?;
        Ok(Target::Parameter(i, e))
    }
    pub(super) unsafe fn parameter(&self, handle: Handle) -> Hr<Selection> {
        let Target::Parameter(id, element) = self.resolve(handle)? else {
            return Err(INVALID);
        };
        let mut ty = self.p.params[id].ty;
        if element.is_some() {
            ty.elements = 0;
        }
        Ok(Selection {
            id,
            ty,
            offset: element.unwrap_or(0) * ty.width(),
        })
    }
    pub(super) unsafe fn technique(&self, handle: Handle) -> Hr<usize> {
        match self.handles.resolve(handle) {
            Some(Target::Technique(i)) => Ok(i),
            None if self.flags & 0x20000 == 0 => {
                let name = read_string(handle)?;
                self.p
                    .techniques
                    .iter()
                    .position(|t| t.name == name)
                    .ok_or(INVALID)
            }
            _ => Err(INVALID),
        }
    }
    pub(super) fn function(&self, handle: Handle) -> Hr<usize> {
        if let Some(Target::Function(i)) = self.handles.resolve(handle) {
            Ok(i)
        } else {
            Err(INVALID)
        }
    }
    unsafe fn annotations(&self, handle: Handle) -> Hr<&[usize]> {
        Ok(match self.resolve(handle)? {
            Target::Technique(i) => &self.p.techniques[i].annotations,
            Target::Pass(i, j) => &self.p.techniques[i].passes[j].annotations,
            Target::Parameter(i, None) => &self.p.params[i].annotations,
            _ => &[],
        })
    }
}

fn name_ptr(s: &CString) -> Handle {
    if s.as_bytes().is_empty() {
        null()
    } else {
        s.as_ptr().cast()
    }
}

#[repr(C)]
struct EffectDesc {
    creator: Handle,
    parameters: u32,
    techniques: u32,
    functions: u32,
}
#[repr(C)]
struct ParameterDesc {
    name: Handle,
    semantic: Handle,
    class: u32,
    kind: u32,
    rows: u32,
    columns: u32,
    elements: u32,
    annotations: u32,
    members: u32,
    flags: u32,
    bytes: u32,
}
#[repr(C)]
struct TechniqueDesc {
    name: Handle,
    passes: u32,
    annotations: u32,
}
#[repr(C)]
struct PassDesc {
    name: Handle,
    annotations: u32,
    vertex: *const u32,
    pixel: *const u32,
}
#[repr(C)]
struct FunctionDesc {
    name: Handle,
    annotations: u32,
}

unsafe extern "win64" fn desc(this: This, out: *mut EffectDesc) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        store(
            out,
            EffectDesc {
                creator: if fx.compiler() {
                    null()
                } else {
                    c"D3DX Effect Compiler".as_ptr().cast()
                },
                parameters: fx.p.globals.len() as u32,
                techniques: fx.p.techniques.len() as u32,
                functions: fx.handles.functions.len() as u32,
            },
        )
    })
}

unsafe extern "win64" fn parameter_desc(this: This, h: Handle, out: *mut ParameterDesc) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        let Selection { id, ty, .. } = fx.parameter(h)?;
        let p = &fx.p.params[id];
        let flags = if fx.compiler() {
            (p.flags & !2) | (u32::from(lock(&fx.literals)[id]) << 1)
        } else {
            p.flags
        };
        store(
            out,
            ParameterDesc {
                name: name_ptr(&p.name),
                semantic: name_ptr(&p.semantic),
                class: ty.class,
                kind: ty.kind,
                rows: ty.rows,
                columns: ty.cols,
                elements: ty.elements,
                annotations: if ty.elements == p.ty.elements {
                    p.annotations.len() as u32
                } else {
                    0
                },
                members: 0,
                flags,
                bytes: ty.bytes() as u32,
            },
        )
    })
}

unsafe extern "win64" fn technique_desc(this: This, h: Handle, out: *mut TechniqueDesc) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        let t = &fx.p.techniques[fx.technique(h)?];
        store(
            out,
            TechniqueDesc {
                name: name_ptr(&t.name),
                passes: t.passes.len() as u32,
                annotations: t.annotations.len() as u32,
            },
        )
    })
}

unsafe extern "win64" fn pass_desc(this: This, h: Handle, out: *mut PassDesc) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        let Some(Target::Pass(i, j)) = fx.handles.resolve(h) else {
            return Err(INVALID);
        };
        let p = &fx.p.techniques[i].passes[j];
        let mut desc = PassDesc {
            name: name_ptr(&p.name),
            annotations: p.annotations.len() as u32,
            vertex: null(),
            pixel: null(),
        };
        if fx.flags & 0x800 == 0 {
            for a in &p.states {
                let words = if let model::Value::Shader(data) = &a.value {
                    data.as_ptr()
                } else {
                    null()
                };
                match a.state.op {
                    146 => desc.vertex = words,
                    147 => desc.pixel = words,
                    _ => (),
                }
            }
        }
        store(out, desc)
    })
}

unsafe extern "win64" fn function_desc(this: This, h: Handle, out: *mut FunctionDesc) -> HRESULT {
    let fx = ComObj::inner(this);
    run(|| {
        let i = fx.function(h)?;
        store(
            out,
            FunctionDesc {
                name: name_ptr(&fx.p.functions[i]),
                annotations: 0,
            },
        )
    })
}

unsafe extern "win64" fn parameter(this: This, parent: Handle, index: u32) -> Handle {
    if !parent.is_null() {
        return null();
    }
    let fx = ComObj::inner(this);
    fx.p.globals
        .get(index as usize)
        .map_or(null(), |&id| fx.handles.param(id))
}

unsafe extern "win64" fn parameter_named(this: This, parent: Handle, name: Handle) -> Handle {
    if !parent.is_null() {
        return null();
    }
    let fx = ComObj::inner(this);
    let Ok(s) = read_string(name) else {
        return null();
    };
    let Some((id, element)) = fx.named_parameter(s.as_bytes()) else {
        return null();
    };
    fx.handles
        .token(fx.handles.parameters[id] + element.map_or(0, |e| e + 1))
}

unsafe extern "win64" fn parameter_semantic(this: This, parent: Handle, name: Handle) -> Handle {
    if !parent.is_null() {
        return null();
    }
    let fx = ComObj::inner(this);
    let Ok(s) = read_string(name) else {
        return null();
    };
    if s.as_bytes().is_empty() {
        return null();
    }
    fx.p.globals
        .iter()
        .find(|&&i| {
            fx.p.params[i]
                .semantic
                .as_bytes()
                .eq_ignore_ascii_case(s.as_bytes())
        })
        .map_or(null(), |&i| fx.handles.param(i))
}

unsafe extern "win64" fn element(this: This, parent: Handle, index: u32) -> Handle {
    if parent.is_null() {
        return parameter(this, parent, index);
    }
    let fx = ComObj::inner(this);
    let Ok(p) = fx.parameter(parent) else {
        return null();
    };
    if index >= p.ty.elements {
        return null();
    }
    fx.handles
        .token(fx.handles.parameters[p.id] + 1 + index as usize)
}

unsafe extern "win64" fn technique(this: This, index: u32) -> Handle {
    let h = &ComObj::inner(this).handles;
    h.techniques
        .get(index as usize)
        .map_or(null(), |&i| h.token(i))
}

unsafe extern "win64" fn technique_named(this: This, name: Handle) -> Handle {
    let fx = ComObj::inner(this);
    let Ok(s) = read_string(name) else {
        return null();
    };
    fx.p.techniques
        .iter()
        .position(|t| t.name == s)
        .map_or(null(), |i| fx.handles.technique(i))
}

unsafe extern "win64" fn pass(this: This, parent: Handle, index: u32) -> Handle {
    let fx = ComObj::inner(this);
    let Ok(i) = fx.technique(parent) else {
        return null();
    };
    if index as usize >= fx.p.techniques[i].passes.len() {
        return null();
    }
    fx.handles
        .token(fx.handles.techniques[i] + 1 + index as usize)
}

unsafe extern "win64" fn pass_named(this: This, parent: Handle, name: Handle) -> Handle {
    let fx = ComObj::inner(this);
    let Ok(i) = fx.technique(parent) else {
        return null();
    };
    let Ok(s) = read_string(name) else {
        return null();
    };
    fx.p.techniques[i]
        .passes
        .iter()
        .position(|p| p.name == s)
        .map_or(null(), |j| {
            fx.handles.token(fx.handles.techniques[i] + 1 + j)
        })
}

unsafe extern "win64" fn function(this: This, index: u32) -> Handle {
    let h = &ComObj::inner(this).handles;
    h.functions
        .get(index as usize)
        .map_or(null(), |&i| h.token(i))
}

unsafe extern "win64" fn function_named(this: This, name: Handle) -> Handle {
    let fx = ComObj::inner(this);
    let Ok(s) = read_string(name) else {
        return null();
    };
    fx.p.functions
        .iter()
        .position(|name| *name == s)
        .map_or(null(), |i| function(this, i as u32))
}

unsafe extern "win64" fn annotation(this: This, parent: Handle, index: u32) -> Handle {
    let fx = ComObj::inner(this);
    let Ok(list) = fx.annotations(parent) else {
        return null();
    };
    list.get(index as usize)
        .map_or(null(), |&i| fx.handles.param(i))
}

unsafe extern "win64" fn annotation_named(this: This, parent: Handle, name: Handle) -> Handle {
    let fx = ComObj::inner(this);
    let Ok(list) = fx.annotations(parent) else {
        return null();
    };
    let Ok(s) = read_string(name) else {
        return null();
    };
    list.iter()
        .find(|&&i| fx.p.params[i].name == s)
        .map_or(null(), |&i| fx.handles.param(i))
}

pub(super) fn append(table: &mut Vec<usize>) {
    table.extend([
        desc as *const () as usize,
        parameter_desc as *const () as usize,
        technique_desc as *const () as usize,
        pass_desc as *const () as usize,
        function_desc as *const () as usize,
        parameter as *const () as usize,
        parameter_named as *const () as usize,
        parameter_semantic as *const () as usize,
        element as *const () as usize,
        technique as *const () as usize,
        technique_named as *const () as usize,
        pass as *const () as usize,
        pass_named as *const () as usize,
        function as *const () as usize,
        function_named as *const () as usize,
        annotation as *const () as usize,
        annotation_named as *const () as usize,
    ]);
}
