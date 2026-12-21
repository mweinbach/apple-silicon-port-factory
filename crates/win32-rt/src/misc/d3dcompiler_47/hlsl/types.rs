//! Resolved HLSL types plus constant-buffer (16-byte) and tight (4-byte)
//! structured-buffer layout helpers.

use super::ast::{TypeArg, TypeSpec};
use super::{HlslError, Span};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Scalar {
    Bool,
    Int,
    Uint,
    Float,
}

impl Scalar {
    pub(super) fn is_int(self) -> bool {
        matches!(self, Self::Int | Self::Uint | Self::Bool)
    }

    pub(super) fn sig_component(self) -> u32 {
        match self {
            Self::Float => 3,
            Self::Int => 2,
            Self::Uint | Self::Bool => 1,
        }
    }

    pub(super) fn res_return_word(self) -> u32 {
        match self {
            Self::Float => 0x5555,
            Self::Uint | Self::Bool => 0x4444,
            Self::Int => 0x3333,
        }
    }

    pub(super) fn rdef_return_type(self) -> u32 {
        match self {
            Self::Int => 3,
            Self::Uint | Self::Bool => 4,
            Self::Float => 5,
        }
    }

    pub(super) fn rdef_var_type(self) -> u16 {
        match self {
            Self::Bool => 1,
            Self::Int => 2,
            Self::Float => 3,
            Self::Uint => 19,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ResKind {
    Buffer { elem: Scalar, comps: u8 },
    Texture2D { elem: Scalar, comps: u8 },
    Texture2DArray { elem: Scalar, comps: u8 },
    TextureCube { elem: Scalar, comps: u8 },
    StructuredBuffer { elem: Box<Type> },
    ByteAddressBuffer,
    RwBuffer { elem: Scalar, comps: u8 },
    RwTexture2D { elem: Scalar, comps: u8 },
    RwTexture2DArray { elem: Scalar, comps: u8 },
    RwStructuredBuffer { elem: Box<Type> },
    AppendStructuredBuffer { elem: Box<Type> },
    ConsumeStructuredBuffer { elem: Box<Type> },
    RwByteAddressBuffer,
    Sampler,
    SamplerComparison,
    Stream { topo: u32, elem: Box<Type> },
    InputPatch { elem: Box<Type>, count: u32 },
    OutputPatch { elem: Box<Type>, count: u32 },
}

impl ResKind {
    pub(super) fn reg_prefix(&self) -> char {
        match self {
            Self::Sampler | Self::SamplerComparison => 's',
            Self::Stream { .. } | Self::InputPatch { .. } | Self::OutputPatch { .. } => '\0',
            Self::Buffer { .. }
            | Self::Texture2D { .. }
            | Self::Texture2DArray { .. }
            | Self::TextureCube { .. }
            | Self::StructuredBuffer { .. }
            | Self::ByteAddressBuffer => 't',
            Self::RwBuffer { .. }
            | Self::RwTexture2D { .. }
            | Self::RwTexture2DArray { .. }
            | Self::RwStructuredBuffer { .. }
            | Self::AppendStructuredBuffer { .. }
            | Self::ConsumeStructuredBuffer { .. }
            | Self::RwByteAddressBuffer => 'u',
        }
    }

    pub(super) fn is_uav(&self) -> bool {
        self.reg_prefix() == 'u'
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Type {
    Void,
    Scalar(Scalar),
    Vec(Scalar, u8),
    /// Always stored as `rows` row-vectors of length `cols` in registers.
    Mat(Scalar, u8, u8),
    Array(Box<Type>, u32),
    Struct(usize),
    Resource(ResKind),
}

impl Type {
    pub(super) fn vec(s: Scalar, n: u8) -> Self {
        if n <= 1 { Self::Scalar(s) } else { Self::Vec(s, n) }
    }

    pub(super) fn scalar(&self) -> Option<Scalar> {
        match *self {
            Self::Scalar(s) | Self::Vec(s, _) | Self::Mat(s, _, _) => Some(s),
            _ => None,
        }
    }

    pub(super) fn lanes(&self) -> Option<u8> {
        match *self {
            Self::Scalar(_) => Some(1),
            Self::Vec(_, n) => Some(n),
            _ => None,
        }
    }

    pub(super) fn is_numeric(&self) -> bool {
        matches!(self, Self::Scalar(_) | Self::Vec(..) | Self::Mat(..))
    }

    pub(super) fn is_scalar_or_vec(&self) -> bool {
        matches!(self, Self::Scalar(_) | Self::Vec(..))
    }

    pub(super) fn scalar_count(&self, env: &TypeEnv) -> u32 {
        match self {
            Self::Void | Self::Resource(_) => 0,
            Self::Scalar(_) => 1,
            Self::Vec(_, n) => u32::from(*n),
            Self::Mat(_, r, c) => u32::from(*r) * u32::from(*c),
            Self::Array(e, n) => e.scalar_count(env) * *n,
            Self::Struct(id) => env.structs[*id].fields.iter().map(|f| f.ty.scalar_count(env)).sum(),
        }
    }

    /// Number of 4-lane temporary registers required when stored in registers.
    pub(super) fn reg_slots(&self, env: &TypeEnv) -> u32 {
        match self {
            Self::Void | Self::Resource(_) => 0,
            Self::Scalar(_) | Self::Vec(_, _) => 1,
            Self::Mat(_, r, _) => u32::from(*r),
            Self::Array(e, n) => e.reg_slots(env) * *n,
            Self::Struct(id) => env.structs[*id].fields.iter().map(|f| f.ty.reg_slots(env)).sum(),
        }
    }

    /// Tight byte size for structured buffers (4 bytes per scalar lane).
    pub(super) fn tight_bytes(&self, env: &TypeEnv) -> u32 {
        self.scalar_count(env) * 4
    }

    /// HLSL constant-buffer byte size (unpadded for final scalar/vec, 16-byte
    /// aligned stride for array elements, matrices and structs).
    pub(super) fn cb_size(&self, env: &TypeEnv, row_major: bool) -> u32 {
        match self {
            Self::Void | Self::Resource(_) => 0,
            Self::Scalar(_) => 4,
            Self::Vec(_, n) => u32::from(*n) * 4,
            Self::Mat(_, r, c) => {
                let (major, minor) = if row_major { (u32::from(*r), u32::from(*c)) } else { (u32::from(*c), u32::from(*r)) };
                (major - 1) * 16 + minor * 4
            }
            Self::Array(e, n) => {
                if *n == 0 {
                    0
                } else {
                    let elem = e.cb_size(env, row_major);
                    let stride = elem.next_multiple_of(16);
                    (*n - 1) * stride + elem
                }
            }
            Self::Struct(id) => {
                let mut off = 0u32;
                for f in &env.structs[*id].fields {
                    let rm = f.row_major.unwrap_or(row_major);
                    off = align_cb(off, &f.ty, env, rm);
                    off += f.ty.cb_size(env, rm);
                }
                off
            }
        }
    }

    /// Tight byte offsets of every scalar/vec/mat leaf (for structured buffer load/store).
    pub(super) fn flatten_tight(&self, env: &TypeEnv, base_off: u32, base_reg: u32, out: &mut Vec<(u32, u32, u8)>) {
        match self {
            Self::Scalar(_) => out.push((base_off, base_reg, 1)),
            Self::Vec(_, n) => out.push((base_off, base_reg, *n)),
            Self::Mat(_, r, c) => {
                for row in 0..u32::from(*r) {
                    out.push((base_off + row * u32::from(*c) * 4, base_reg + row, *c));
                }
            }
            Self::Array(e, n) => {
                let es = e.tight_bytes(env);
                let er = e.reg_slots(env);
                for i in 0..*n {
                    e.flatten_tight(env, base_off + i * es, base_reg + i * er, out);
                }
            }
            Self::Struct(id) => {
                let mut off = base_off;
                let mut reg = base_reg;
                let fields: Vec<Type> = env.structs[*id].fields.iter().map(|f| f.ty.clone()).collect();
                for ft in fields {
                    ft.flatten_tight(env, off, reg, out);
                    off += ft.tight_bytes(env);
                    reg += ft.reg_slots(env);
                }
            }
            Self::Void | Self::Resource(_) => {}
        }
    }
}

pub(super) fn align_cb(off: u32, ty: &Type, env: &TypeEnv, row_major: bool) -> u32 {
    match ty {
        Type::Scalar(_) | Type::Vec(_, _) => {
            let sz = ty.cb_size(env, row_major);
            let rem = 16 - (off % 16);
            if sz > rem { off.next_multiple_of(16) } else { off }
        }
        Type::Mat(..) | Type::Array(..) | Type::Struct(_) => off.next_multiple_of(16),
        Type::Void | Type::Resource(_) => off,
    }
}

#[derive(Clone, Debug)]
pub(super) struct StructFieldInfo {
    pub name: String,
    pub ty: Type,
    pub semantic: Option<String>,
    pub interp: super::ast::Interp,
    pub row_major: Option<bool>,
    pub reg_offset: u32,
}

#[derive(Clone, Debug)]
pub(super) struct StructInfo {
    pub name: String,
    pub fields: Vec<StructFieldInfo>,
}

#[derive(Default)]
pub(super) struct TypeEnv {
    pub structs: Vec<StructInfo>,
    pub struct_ids: HashMap<String, usize>,
    pub typedefs: HashMap<String, Type>,
}

pub(super) fn parse_scalar(name: &str) -> Option<Scalar> {
    match name {
        "bool" => Some(Scalar::Bool),
        "int" | "min16int" | "min12int" => Some(Scalar::Int),
        "uint" | "dword" | "min16uint" => Some(Scalar::Uint),
        "float" | "half" | "min16float" | "min10float" => Some(Scalar::Float),
        _ => None,
    }
}

pub(super) fn parse_builtin_numeric(name: &str) -> Option<Type> {
    if let Some(s) = parse_scalar(name) {
        return Some(Type::Scalar(s));
    }
    if name == "matrix" {
        return Some(Type::Mat(Scalar::Float, 4, 4));
    }
    if name == "vector" {
        return Some(Type::Vec(Scalar::Float, 4));
    }
    for (prefix, s) in [
        ("min16float", Scalar::Float),
        ("min10float", Scalar::Float),
        ("min16int", Scalar::Int),
        ("min12int", Scalar::Int),
        ("min16uint", Scalar::Uint),
        ("float", Scalar::Float),
        ("half", Scalar::Float),
        ("dword", Scalar::Uint),
        ("uint", Scalar::Uint),
        ("bool", Scalar::Bool),
        ("int", Scalar::Int),
    ] {
        if let Some(rest) = name.strip_prefix(prefix) {
            let b = rest.as_bytes();
            if b.len() == 1 && (b'1'..=b'4').contains(&b[0]) {
                return Some(Type::vec(s, b[0] - b'0'));
            }
            if b.len() == 3 && (b'1'..=b'4').contains(&b[0]) && b[1] == b'x' && (b'1'..=b'4').contains(&b[2]) {
                let r = b[0] - b'0';
                let c = b[2] - b'0';
                return Some(if r == 1 { Type::vec(s, c) } else { Type::Mat(s, r, c) });
            }
        }
    }
    None
}

impl TypeEnv {
    pub(super) fn resolve(&self, spec: &TypeSpec) -> Result<Type, HlslError> {
        let name = spec.name.as_str();
        if name == "void" {
            return Ok(Type::Void);
        }
        if name == "double" || name.starts_with("double") {
            return Err(HlslError::unsupported(&spec.span, "double precision type"));
        }
        if name == "vector" && spec.args.len() == 2 {
            let TypeArg::Type(t) = &spec.args[0] else {
                return Err(HlslError::diag(&spec.span, "expected scalar type in vector<T, N>"));
            };
            let TypeArg::Int(n) = spec.args[1] else {
                return Err(HlslError::diag(&spec.span, "expected integer width in vector<T, N>"));
            };
            let Type::Scalar(s) = self.resolve(t)? else {
                return Err(HlslError::diag(&spec.span, "vector element must be scalar"));
            };
            if !(1..=4).contains(&n) {
                return Err(HlslError::diag(&spec.span, "vector width must be 1..4"));
            }
            return Ok(Type::vec(s, n as u8));
        }
        if name == "matrix" && spec.args.len() == 3 {
            let TypeArg::Type(t) = &spec.args[0] else {
                return Err(HlslError::diag(&spec.span, "expected scalar type in matrix<T, R, C>"));
            };
            let (TypeArg::Int(r), TypeArg::Int(c)) = (&spec.args[1], &spec.args[2]) else {
                return Err(HlslError::diag(&spec.span, "expected integer dimensions in matrix<T, R, C>"));
            };
            let Type::Scalar(s) = self.resolve(t)? else {
                return Err(HlslError::diag(&spec.span, "matrix element must be scalar"));
            };
            if !(1..=4).contains(r) || !(1..=4).contains(c) {
                return Err(HlslError::diag(&spec.span, "matrix dimensions must be 1..4"));
            }
            return Ok(if *r == 1 { Type::vec(s, *c as u8) } else { Type::Mat(s, *r as u8, *c as u8) });
        }
        if let Some(t) = parse_builtin_numeric(name) {
            return Ok(t);
        }
        let tex_elem = |args: &[TypeArg], span: &Span| -> Result<(Scalar, u8), HlslError> {
            if args.is_empty() {
                return Ok((Scalar::Float, 4));
            }
            let TypeArg::Type(t) = &args[0] else {
                return Err(HlslError::diag(span, "expected element type"));
            };
            match self.resolve(t)? {
                Type::Scalar(s) => Ok((s, 1)),
                Type::Vec(s, n) => Ok((s, n)),
                _ => Err(HlslError::unsupported(span, "non-vector texture/buffer element type")),
            }
        };
        let struct_elem = |args: &[TypeArg], span: &Span| -> Result<Box<Type>, HlslError> {
            let Some(TypeArg::Type(t)) = args.first() else {
                return Err(HlslError::diag(span, "structured buffer requires element type"));
            };
            let ty = self.resolve(t)?;
            if ty.scalar_count(self) == 0 || matches!(ty, Type::Resource(_)) {
                return Err(HlslError::diag(span, "invalid structured buffer element type"));
            }
            Ok(Box::new(ty))
        };
        let res = match name {
            "Buffer" => { let (elem, comps) = tex_elem(&spec.args, &spec.span)?; Some(ResKind::Buffer { elem, comps }) }
            "Texture2D" => { let (elem, comps) = tex_elem(&spec.args, &spec.span)?; Some(ResKind::Texture2D { elem, comps }) }
            "Texture2DArray" => { let (elem, comps) = tex_elem(&spec.args, &spec.span)?; Some(ResKind::Texture2DArray { elem, comps }) }
            "TextureCube" => { let (elem, comps) = tex_elem(&spec.args, &spec.span)?; Some(ResKind::TextureCube { elem, comps }) }
            "StructuredBuffer" => Some(ResKind::StructuredBuffer { elem: struct_elem(&spec.args, &spec.span)? }),
            "ByteAddressBuffer" => Some(ResKind::ByteAddressBuffer),
            "RWBuffer" => { let (elem, comps) = tex_elem(&spec.args, &spec.span)?; Some(ResKind::RwBuffer { elem, comps }) }
            "RWTexture2D" => { let (elem, comps) = tex_elem(&spec.args, &spec.span)?; Some(ResKind::RwTexture2D { elem, comps }) }
            "RWTexture2DArray" => { let (elem, comps) = tex_elem(&spec.args, &spec.span)?; Some(ResKind::RwTexture2DArray { elem, comps }) }
            "RWStructuredBuffer" => Some(ResKind::RwStructuredBuffer { elem: struct_elem(&spec.args, &spec.span)? }),
            "AppendStructuredBuffer" => Some(ResKind::AppendStructuredBuffer { elem: struct_elem(&spec.args, &spec.span)? }),
            "ConsumeStructuredBuffer" => Some(ResKind::ConsumeStructuredBuffer { elem: struct_elem(&spec.args, &spec.span)? }),
            "RWByteAddressBuffer" => Some(ResKind::RwByteAddressBuffer),
            "SamplerState" | "sampler" | "sampler1D" | "sampler2D" | "sampler3D" | "samplerCUBE" => Some(ResKind::Sampler),
            "SamplerComparisonState" => Some(ResKind::SamplerComparison),
            "PointStream" | "LineStream" | "TriangleStream" => {
                let topo = match name {
                    "PointStream" => 1,
                    "LineStream" => 3,
                    _ => 5,
                };
                Some(ResKind::Stream { topo, elem: struct_elem(&spec.args, &spec.span)? })
            }
            "InputPatch" | "OutputPatch" => {
                if spec.args.len() != 2 {
                    return Err(HlslError::diag(&spec.span, format!("{name} requires <Type, Count>")));
                }
                let elem = struct_elem(&spec.args[..1], &spec.span)?;
                let TypeArg::Int(count) = spec.args[1] else {
                    return Err(HlslError::diag(&spec.span, format!("{name} requires integer control point count")));
                };
                if !(1..=32).contains(&count) {
                    return Err(HlslError::diag(&spec.span, "patch control point count must be 1..32"));
                }
                Some(if name == "InputPatch" {
                    ResKind::InputPatch { elem, count }
                } else {
                    ResKind::OutputPatch { elem, count }
                })
            }
            "Texture1D" | "Texture1DArray" | "Texture3D" | "TextureCubeArray"
            | "Texture2DMS" | "Texture2DMSArray" | "RWTexture1D" | "RWTexture1DArray" | "RWTexture3D" => {
                return Err(HlslError::unsupported(&spec.span, format!("resource type '{name}'")));
            }
            _ => None,
        };
        if let Some(r) = res {
            return Ok(Type::Resource(r));
        }
        if let Some(&id) = self.struct_ids.get(name) {
            return Ok(Type::Struct(id));
        }
        if let Some(t) = self.typedefs.get(name) {
            return Ok(t.clone());
        }
        Err(HlslError::diag(&spec.span, format!("unknown type '{name}'")))
    }

    pub(super) fn promote_scalar(a: Scalar, b: Scalar) -> Scalar {
        use Scalar::*;
        match (a, b) {
            (Float, _) | (_, Float) => Float,
            (Uint, _) | (_, Uint) => Uint,
            (Int, _) | (_, Int) => Int,
            (Bool, Bool) => Bool,
        }
    }
}

pub(super) fn split_semantic(raw: &str) -> (String, u32) {
    let trimmed = raw.trim();
    let split = trimmed
        .bytes()
        .rposition(|b| !b.is_ascii_digit())
        .map_or(0, |i| i + 1);
    if split < trimmed.len() && split > 0 {
        if let Ok(idx) = trimmed[split..].parse::<u32>() {
            return (trimmed[..split].to_owned(), idx);
        }
    }
    (trimmed.to_owned(), 0)
}
