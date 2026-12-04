//! Translation of the original SHDR/SHEX token stream. This module has no host
//! tool or GPU dependency. Compile the returned MSL with fast math disabled.
//! Keep the input container for guest reflection (including RDEF and signatures).

mod tokens;

use crate::{CompileRequest, DescriptorRangeType, ShaderReflection, ShaderStage, StageInfo};
use std::fmt;

/// The registers are bit containers. Types come from operations and signatures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scalar {
    Float,
    Int,
    Uint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resource {
    ConstantBuffer { vectors: u32 },
    RawBuffer,
    StructuredBuffer { stride: u32 },
    TypedBuffer(Scalar),
    Texture2D(Scalar),
    Sampler,
}

/// Location in the runtime's argument image at Metal buffer 2. All offsets
/// are bytes. Table indices count 24-byte DescriptorTableEntry records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Location {
    Table { offset: u32, index: u32 },
    StaticSampler { offset: u32, index: u32 },
    RootDescriptor { offset: u32 },
    Constants { offset: u32, words: u32 },
}

/// Potential accesses, including conditional paths. SM4/5.0 registers use space 0.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub class: DescriptorRangeType,
    pub register: u32,
    pub resource: Resource,
    pub location: Location,
    pub read: bool,
    pub write: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Translation {
    pub msl: String,
    /// Use function_name to select the Metal entry. json is empty because
    /// native reflection cannot be passed to MSC's stage-in synthesizer.
    pub reflection: ShaderReflection,
    pub bindings: Vec<Binding>,
}

/// Only Unsupported permits a caller to try a compatibility compiler.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid(String),
    Unsupported(String),
}

impl Error {
    pub fn is_unsupported(&self) -> bool {
        matches!(self, Self::Unsupported(_))
    }

    fn at(self, word: usize, opcode: u32) -> Self {
        let context = |msg: String| format!("word {word} (opcode {opcode:#x}): {msg}");
        match self {
            Self::Invalid(s) => Self::Invalid(context(s)),
            Self::Unsupported(s) => Self::Unsupported(context(s)),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(s) => write!(f, "invalid DXBC: {s}"),
            Self::Unsupported(s) => write!(f, "unsupported native DXBC: {s}"),
        }
    }
}

impl std::error::Error for Error {}

/// Translate a single legacy entry, deriving the stage from the program token.
/// The root signature can be created with RootSignature::new_deferred.
pub fn translate(req: &CompileRequest<'_>) -> Result<Translation, Error> {
    let container =
        crate::dxbc::Container::parse(req.dxil).map_err(|e| Error::Invalid(e.to_string()))?;
    let (stage, words) = tokens::program(&container, req.expected_stage)?;
    if !matches!(req.entry_point, None | Some("main")) {
        return Err(Error::Invalid(
            "legacy bytecode has one implicit entry (main)".into(),
        ));
    }
    let opts = req.options;
    if req.local_root_signature.is_some()
        || opts.ray_tracing.is_some()
        || opts.hit_group_type.is_some()
        || opts.geometry_tessellation_emulation
        || opts.function_constant_space.is_some()
        || opts.framebuffer_fetch_space.is_some()
        || opts.compatibility_flags != 0
        || opts.validation_flags != 0
    {
        return Err(Error::Unsupported(
            "requested compiler options require the reference path".into(),
        ));
    }
    let entry = opts
        .metal_function_name
        .as_deref()
        .unwrap_or("port_dxbc_main");
    if !entry.starts_with(|c: char| c.is_ascii_alphabetic())
        || !entry
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(Error::Invalid(format!(
            "invalid Metal entry identifier {entry:?}"
        )));
    }
    let instructions = tokens::instructions(&words)?;
    if stage != ShaderStage::Compute {
        return Err(Error::Unsupported(format!("{stage:?} program")));
    }
    let mut group = None;
    let mut body = String::new();
    for i in instructions {
        match i.words {
            [0x0400009b, x, y, z] if group.is_none() => {
                group = Some(tokens::group_size([*x, *y, *z])?)
            }
            [0x0100003e] => body.push_str("  return;\n"),
            [0x0100003a] => (),
            _ => return Err(Error::Unsupported("instruction".into()).at(i.word, i.opcode())),
        }
    }
    let threadgroup_size =
        group.ok_or_else(|| Error::Invalid("missing dcl_thread_group".into()))?;
    Ok(Translation {
        msl: format!(
            "#include <metal_stdlib>\nusing namespace metal;\nkernel void {entry}() {{\n{body}}}\n"
        ),
        reflection: ShaderReflection {
            stage,
            function_name: entry.into(),
            resources: vec![],
            needs_function_constants: false,
            function_constants: vec![],
            info: StageInfo::Compute { threadgroup_size },
            json: String::new(),
        },
        bindings: vec![],
    })
}
