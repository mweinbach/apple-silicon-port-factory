//! Translation of the original SHDR/SHEX token stream. This module has no host
//! tool or GPU dependency. Compile the returned MSL with fast math disabled.
//! Keep the input container for guest reflection (including RDEF and signatures).
//! See `src/native_dxbc/README.md` for the binding contract and verification commands.

mod alu;
mod binding;
mod emit;
mod ir;
mod memory;
mod operand;
mod optimize;
pub mod registers;
mod resource_msl;
mod signature;
mod stage;
pub(crate) mod tess;
mod tokens;
mod typed;

pub use optimize::Optimizations;
pub use signature::{validate_pair, SignatureElement};

use crate::{
    CompileRequest, DescriptorRangeType, RootSignature, RootSignatureDesc, ShaderReflection, StageInMode, Tristate,
};
use std::fmt;

type Key = (DescriptorRangeType, u32);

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
    Texture2DArray(Scalar),
    TextureCube(Scalar),
    Sampler,
}

/// Location in the runtime's argument image at Metal buffer 2. All offsets
/// are bytes. Table indices count 24-byte DescriptorTableEntry records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Location {
    /// Standalone layout when no root signature is given. The descriptor
    /// itself lives at this offset in buffer 2.
    Linear {
        offset: u32,
    },
    Table {
        offset: u32,
        index: u32,
    },
    StaticSampler {
        offset: u32,
        index: u32,
    },
    RootDescriptor {
        offset: u32,
    },
    Constants {
        offset: u32,
        words: u32,
    },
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
    /// Structured UAV accesses or declares an atomic counter word.
    pub counter: bool,
    /// Sampler or float SRV used for depth comparison sampling/gather.
    pub comparison: bool,
    /// Raw or structured UAV accessed by interlocked atomic instructions.
    pub atomic: bool,
    /// s0..s15 used for ordinary samples of this float SRV. Some(0)
    /// proves loads, queries or gathers only. Older objects lack this
    /// proof and the corresponding signed half filter.
    pub filter_samplers: Option<u16>,
}

/// Validate sampler register links even when consuming an older portable
/// object without compiling the token program again.
pub fn check_filter_links(rows: &[Binding]) -> Result<(), Error> {
    if !rows.iter().any(|b| b.filter_samplers.is_some()) {
        return Ok(());
    }
    let mut seen = 0u16;
    let mut samplers = 0u16;
    for b in rows
        .iter()
        .filter(|b| b.class == DescriptorRangeType::Sampler || b.resource == Resource::Sampler)
    {
        let bit = 1u16
            .checked_shl(b.register)
            .ok_or_else(|| Error::Invalid("DXBC sampler register".into()))?;
        if b.class != DescriptorRangeType::Sampler
            || b.resource != Resource::Sampler
            || !b.read
            || b.write
            || seen & bit != 0
        {
            return Err(Error::Invalid("invalid DXBC sampler row".into()));
        }
        seen |= bit;
        if !b.comparison {
            samplers |= bit;
        }
    }
    for b in rows {
        if b.filter_samplers.is_some() != b.float_image()
            || b.filter_samplers
                .is_some_and(|mask| mask & !samplers != 0 || samplers == 0)
        {
            return Err(Error::Invalid(
                "inconsistent DXBC float filter links".into(),
            ));
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Translation {
    pub msl: String,
    pub optimizations: Optimizations,
    /// Use function_name to select the Metal entry. json is empty because
    /// native reflection cannot be passed to MSC's stage-in synthesizer.
    pub reflection: ShaderReflection,
    pub bindings: Vec<Binding>,
    pub inputs: Vec<SignatureElement>,
    pub outputs: Vec<SignatureElement>,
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

// An emulated VS with separate fetch and a non-patch input topology
// supplies vertices to geometry. The native object ABI pulls from the IA
// table and packs registers without needing the partner GS at compile time.
// Leave missing topology and patch linkage unresolved. An explicit name
// still selects exactly the requested ABI.
fn entry_name(stage: crate::ShaderStage, opts: &crate::CompileOptions) -> &str {
    use crate::{
        native_dxil::{geometry, tessellation},
        InputTopology, ShaderStage,
    };
    if let Some(name) = &opts.metal_function_name {
        return name;
    }
    if opts.geometry_tessellation_emulation {
        if stage == ShaderStage::Geometry {
            return geometry::MESH_ENTRY;
        }
        if stage == ShaderStage::Hull {
            return tessellation::OBJECT_ENTRY;
        }
        if stage == ShaderStage::Domain {
            return tessellation::DOMAIN_ENTRY;
        }
        if stage == ShaderStage::Vertex && opts.stage_in_mode == StageInMode::SeparateFunction {
            match opts.input_topology {
                Some(InputTopology::Point | InputTopology::Line | InputTopology::Triangle) => {
                    return geometry::OBJECT_ENTRY;
                }
                Some(InputTopology::Patch) => return tessellation::VERTEX_ENTRY,
                Some(InputTopology::Undefined) | None => {}
            }
        }
    }
    "port_dxbc_main"
}

/// Translate a single legacy entry, deriving the stage from the program token.
/// The root signature can be created with RootSignature::new_deferred.
pub fn translate(req: &CompileRequest<'_>) -> Result<Translation, Error> {
    translate_with_profile(req, false, false, false)
}

/// Translate a legacy SM4/SM5 entry with optional MSC-compatible lowering.
pub fn translate_with_profile(
    req: &CompileRequest<'_>,
    compat: bool,
    compat_fast: bool,
    rtz_half_pack: bool,
) -> Result<Translation, Error> {
    let (p, bindings) = decode(req, false)?;
    let opts = req.options;
    let entry = entry_name(p.stage, opts);
    if !entry.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        || !entry.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(Error::Invalid(format!("invalid Metal entry identifier {entry:?}")));
    }
    if matches!(p.stage, crate::ShaderStage::Geometry | crate::ShaderStage::Hull | crate::ShaderStage::Domain)
        || opts.geometry_tessellation_emulation
    {
        if opts.sample_mask.is_some() {
            return Err(Error::Unsupported("sample mask on linked pre-raster stage".into()));
        }
        return registers::translate_with_profile(p, bindings, entry, compat, compat_fast, rtz_half_pack, opts.compatibility_flags);
    }
    emit::generate(p, bindings, entry, opts, compat, compat_fast, rtz_half_pack)
}

fn decode(req: &CompileRequest<'_>, register_body: bool) -> Result<(ir::Program, Vec<Binding>), Error> {
    use crate::ShaderStage;
    let container = tokens::container(req.dxil)?;
    let (stage, words) = tokens::program(&container, req.expected_stage)?;
    if !matches!(req.entry_point, None | Some("main")) {
        return Err(Error::Invalid("legacy bytecode has one implicit entry (main)".into()));
    }
    let register_body = register_body
        || stage == ShaderStage::Geometry
        || (matches!(stage, ShaderStage::Hull | ShaderStage::Domain)
            && req.options.geometry_tessellation_emulation)
        || (stage == ShaderStage::Vertex
            && req.options.geometry_tessellation_emulation
            && matches!(
                entry_name(stage, req.options),
                crate::native_dxil::geometry::OBJECT_ENTRY
                    | crate::native_dxil::tessellation::VERTEX_ENTRY
            ));
    if (register_body
        && !matches!(
            stage,
            ShaderStage::Vertex | ShaderStage::Geometry | ShaderStage::Hull | ShaderStage::Domain
        ))
        || (!register_body && !matches!(stage, ShaderStage::Compute | ShaderStage::Vertex | ShaderStage::Fragment))
    {
        tokens::instructions(&words)?;
        return Err(Error::Unsupported(format!(
            "{stage:?} stage for {}",
            if register_body { "register body" } else { "standalone MSL" }
        )));
    }
    // Diagnose broken bytecode before considering a compatibility path for
    // options the native stage wrapper cannot represent.
    let mut p = ir::Program::decode(stage, &container, &words)?;
    let opts = req.options;
    if opts.native_ordered_routing {
        return Err(Error::Unsupported("ordered routing requires DXIL".into()));
    }
    if let Some(targets) = &opts.native_fragment {
        if stage != ShaderStage::Fragment {
            return Err(Error::Invalid(
                "fragment targets on a non-pixel stage".into(),
            ));
        }
        crate::fragment::validate(targets, opts.int_rt_mask).map_err(Error::Invalid)?;
    }
    if req.local_root_signature.is_some() || opts.ray_tracing.is_some() || opts.hit_group_type.is_some() {
        return Err(Error::Unsupported("local roots and ray tracing".into()));
    }
    if !register_body && (opts.geometry_tessellation_emulation || opts.stage_in_mode != StageInMode::MetalVertexFetch) {
        return Err(Error::Unsupported("geometry, tessellation or separate stage-in".into()));
    }
    if opts.dual_source_blending == Tristate::ForceEnabled
        || opts.depth_feedback == Tristate::ForceEnabled
        || opts.function_constant_space.is_some()
        || opts.framebuffer_fetch_space.is_some()
    {
        return Err(Error::Unsupported("dual source, depth feedback, function constants or framebuffer fetch".into()));
    }
    if opts.compatibility_flags & !crate::compat::VERTEX_POSITION_INF_TO_NAN != 0
        || opts.validation_flags != 0
    {
        return Err(Error::Unsupported(format!(
            "compiler compatibility flags {:#x}, validation flags {:#x}",
            opts.compatibility_flags, opts.validation_flags
        )));
    }
    let embedded = if !opts.ignore_embedded_root_signature {
        container
            .part(crate::dxbc::FOURCC_RTS0)
            .map(|bytes| {
                let desc = RootSignatureDesc::from_rts0(bytes).map_err(|e| Error::Invalid(e.to_string()))?;
                // Bound the inline sizes before layout() performs u32 arithmetic.
                let cost: u64 = desc
                    .parameters
                    .iter()
                    .map(|p| match p.kind {
                        crate::RootParameterKind::Constants { num_32bit_values, .. } => u64::from(num_32bit_values),
                        crate::RootParameterKind::Descriptor(..) => 2,
                        crate::RootParameterKind::DescriptorTable(..) => 1,
                    })
                    .sum();
                if cost > 64 {
                    return Err(Error::Invalid(format!("embedded root costs {cost} words")));
                }
                if req.root_signature.is_some_and(|rs| rs.hash() != desc.canonical_hash()) {
                    return Err(Error::Invalid("embedded and supplied root signatures differ".into()));
                }
                Ok(RootSignature::new_deferred(desc))
            })
            .transpose()?
    } else {
        None
    };
    let mut bindings = p.bindings(req.root_signature.or(embedded.as_deref()))?;
    p.optimizations = optimize::run(&mut p)?;
    p.link_samples(&mut bindings)?;
    Ok((p, bindings))
}
