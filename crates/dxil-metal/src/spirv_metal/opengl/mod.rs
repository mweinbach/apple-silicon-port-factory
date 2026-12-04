//! Checked desktop OpenGL input to the optimizing Naga frontend. The adapter
//! owns the GL interface and coordinate conventions. Ordinary ShaderSource::Glsl
//! keeps its Vulkan-style contract. No GPU is needed to build a stage.

mod source;
mod wire;

use super::{
    MetalSlot, MetalToolchain, MslCompileOptions, ResourceAccess, ShaderOptions, ShaderSource,
    ShaderTranslation,
};
use crate::{
    hash::{hash128, KeyHasher},
    native::NativeBindings,
    CompiledShader, Error, ShaderProducer, ShaderStage,
};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_ATTRIBUTES: u32 = 16;
pub const MAX_TEXTURE_UNITS: u32 = 8;
pub const MAX_BLOCK_BINDINGS: u32 = 16;
pub const MAX_SOURCE_BYTES: usize = 4 << 20;
/// The packed vertex stream is independent of the individual GL buffer layouts.
pub const VERTEX_BUFFER: u8 = 30;
pub const SIZES_BUFFER: u8 = 29;

fn invalid(s: impl Into<String>) -> Error {
    Error::InvalidInput(format!("OpenGL GLSL: {}", s.into()))
}
fn decline(s: impl Into<String>) -> Error {
    Error::Unsupported(format!("OpenGL GLSL: {}", s.into()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    pub location: u32,
    pub explicit: bool,
    pub lanes: u8,
    pub noperspective: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum UniformType {
    Float = 1,
    Vec2 = 2,
    Vec3 = 3,
    Vec4 = 4,
    Int = 5,
    Uint = 6,
    Mat4 = 7,
    Sampler2D = 8,
}

impl UniformType {
    pub fn words(self) -> usize {
        match self {
            Self::Float | Self::Int | Self::Uint | Self::Sampler2D => 1,
            Self::Vec2 => 2,
            Self::Vec3 => 3,
            Self::Vec4 => 4,
            Self::Mat4 => 16,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Uniform {
    pub name: String,
    pub ty: UniformType,
    pub location: Option<u32>,
    /// GLSL layout(binding) initializes a combined sampler's texture unit.
    pub unit: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UniformBinding {
    pub uniform: Uniform,
    /// Direct buffer slot, or texture slot for a combined sampler.
    pub slot: u8,
    pub sampler: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub name: String,
    pub layout_hash: u128,
    pub storage: bool,
    pub binding: u32,
    pub slot: u8,
    pub min_bytes: u32,
    pub writable: bool,
    /// Index in the Naga byte-length table for a runtime array.
    pub size_index: Option<u32>,
}

/// Present on compiled stages. The reflection also records the tool identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Build {
    pub namespace: String,
    pub compiler: String,
    pub tools_hash: u128,
    pub target: String,
    pub library_hash: u128,
}

/// Everything the linker and encoder need in a cache-only process. All Metal
/// slots come from the actual optimized entry, including its length table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageMetadata {
    pub build: Option<Build>,
    pub original_hash: u128,
    pub optimize: bool,
    pub inputs: Vec<Variable>,
    pub outputs: Vec<Variable>,
    pub uniforms: Vec<UniformBinding>,
    pub blocks: Vec<Block>,
    pub sizes_words: u32,
    /// (Metal index, bytes) for dynamically allocated workgroup memory.
    pub threadgroup: Vec<(u8, u32)>,
}

impl StageMetadata {
    fn validate(&self, stage: ShaderStage) -> Result<(), Error> {
        let mut names = BTreeSet::new();
        for vars in [&self.inputs, &self.outputs] {
            let mut locations = BTreeSet::new();
            for v in vars {
                if v.location >= MAX_ATTRIBUTES
                    || !(1..=4).contains(&v.lanes)
                    || !locations.insert(v.location)
                    || v.name.is_empty()
                    || !names.insert(&v.name)
                {
                    return Err(invalid(format!(
                        "invalid or duplicate interface variable {}",
                        v.name
                    )));
                }
            }
        }
        match stage {
            ShaderStage::Vertex if self.threadgroup.is_empty() => (),
            ShaderStage::Fragment
                if self.threadgroup.is_empty()
                    && matches!(
                        self.outputs.as_slice(),
                        [Variable {
                            location: 0,
                            lanes: 4,
                            ..
                        }]
                    ) =>
            {
                ()
            }
            ShaderStage::Compute if self.inputs.is_empty() && self.outputs.is_empty() => (),
            _ => {
                return Err(decline(
                    "expected vertex, single vec4 color at location 0, or compute",
                ))
            }
        }
        let mut buffers = BTreeSet::new();
        let mut textures = BTreeSet::new();
        let mut samplers = BTreeSet::new();
        for u in &self.uniforms {
            let v = &u.uniform;
            if v.name.is_empty()
                || !names.insert(&v.name)
                || v.location.is_some_and(|n| n >= 1024)
                || match (v.ty, u.sampler) {
                    (UniformType::Sampler2D, Some(i)) => {
                        v.unit >= MAX_TEXTURE_UNITS
                            || u.slot >= 8
                            || i >= 8
                            || !textures.insert(u.slot)
                            || !samplers.insert(i)
                    }
                    (UniformType::Sampler2D, _) | (_, Some(_)) => true,
                    _ => v.unit != 0 || u.slot >= SIZES_BUFFER || !buffers.insert(u.slot),
                }
            {
                return Err(invalid(format!(
                    "invalid uniform or Metal slot for {}",
                    v.name
                )));
            }
        }
        let mut sizes = BTreeSet::new();
        let mut blocks = BTreeSet::new();
        for b in &self.blocks {
            if b.name.is_empty()
                || b.binding >= MAX_BLOCK_BINDINGS
                || b.slot >= SIZES_BUFFER
                || !buffers.insert(b.slot)
                || !blocks.insert((b.storage, b.binding))
                || b.min_bytes == 0
                || b.writable && (!b.storage || stage != ShaderStage::Compute)
                || b.size_index
                    .is_some_and(|i| !b.storage || i >= self.sizes_words || !sizes.insert(i))
            {
                return Err(invalid(format!(
                    "invalid block or Metal slot for {}",
                    b.name
                )));
            }
        }
        if self.sizes_words as usize != sizes.len() {
            return Err(invalid("invalid runtime array size table"));
        }
        let mut memory = BTreeSet::new();
        let mut bytes = 0u64;
        for &(index, length) in &self.threadgroup {
            bytes += u64::from(length);
            if index >= 31
                || !memory.insert(index)
                || length == 0
                || length % 16 != 0
                || bytes > 32768
            {
                return Err(invalid("invalid threadgroup memory layout"));
            }
        }
        Ok(())
    }
}

/// Validates the persisted interface before any slot is used in an unsafe Metal call.
pub fn metadata(shader: &CompiledShader) -> Result<&StageMetadata, Error> {
    let Some(NativeBindings::OpenGl(meta)) = &shader.native_bindings else {
        return Err(invalid("missing OpenGL stage metadata"));
    };
    if shader.producer != ShaderProducer::Naga
        || shader.stage != shader.reflection.stage
        || shader.function_name.is_empty()
        || shader.function_name != shader.reflection.function_name
    {
        return Err(invalid("incompatible OpenGL stage artifact"));
    }
    meta.validate(shader.stage)?;
    Ok(meta)
}

/// Check provenance without discovering tools. This also rejects a library
/// copied into the wrong namespace or paired with a different stage request.
pub fn validate_artifact(shader: &CompiledShader) -> Result<&StageMetadata, Error> {
    let meta = metadata(shader)?;
    let b = meta
        .build
        .as_ref()
        .ok_or_else(|| invalid("missing build identity"))?;
    let policy = crate::CompilerPolicy::from_namespace(&b.namespace)
        .ok_or_else(|| invalid("unknown OpenGL namespace"))?;
    if (policy == crate::CompilerPolicy::Native
        && b.namespace != crate::native::recorded_native_namespace(&b.compiler, b.tools_hash))
        || shader.key
            != request_key(
                &b.namespace,
                meta.original_hash,
                shader.stage,
                meta.optimize,
            )
        || hash128(&shader.metallib) != b.library_hash
    {
        return Err(invalid(
            "inconsistent library, build identity or request key",
        ));
    }
    crate::native::parse_target(&b.target)?.check_deployment(&shader.metallib)?;
    Ok(meta)
}

#[derive(Debug, Clone)]
pub struct Translation {
    pub shader: ShaderTranslation,
    pub metadata: StageMetadata,
}

/// Translate the original guest source. The token adapter handles just GL
/// declarations and builtins. Naga parses, validates, optimizes and emits all
/// executable code, including the call to the guest's vertex entry.
pub fn translate(
    source: &str,
    stage: ShaderStage,
    optimize: bool,
    msl: MslCompileOptions,
) -> Result<Translation, Error> {
    let lowered = source::lower(source, stage)?;
    let mut options = ShaderOptions {
        stage: Some(stage),
        entry_point: Some("main".into()),
        optimize,
        ..Default::default()
    };
    // Keep 29 for dynamic lengths and 30 for vertex fetch. Reject overflow
    // even in stages with no runtime array.
    options.limits.textures = 8;
    options.limits.samplers = 8;
    let shader = super::translate(
        ShaderSource::Glsl {
            source: &lowered.text,
            stage,
        },
        &options,
        msl,
    )?;
    let plan = shader.bindings();
    if plan.push_constants.is_some() || plan.sizes_buffer.is_some_and(|s| s != SIZES_BUFFER) {
        return Err(decline("unexpected implicit Metal resources"));
    }
    let mut uniforms = Vec::new();
    let mut blocks = Vec::new();
    for r in &plan.resources {
        let key = (r.source.space, r.source.slot);
        match (key.0, r.slot) {
            (source::UNIFORM, MetalSlot::Buffer(slot))
            | (source::TEXTURE, MetalSlot::Texture(slot)) => {
                let uniform = lowered
                    .uniforms
                    .get(key.1 as usize)
                    .ok_or_else(|| invalid("unknown uniform"))?
                    .clone();
                let sampler = if key.0 == source::TEXTURE {
                    Some(
                        plan.resources
                            .iter()
                            .find_map(|s| match s.slot {
                                MetalSlot::Sampler(i)
                                    if s.source.space == source::SAMPLER
                                        && s.source.slot == key.1 =>
                                {
                                    Some(i)
                                }
                                _ => None,
                            })
                            .ok_or_else(|| {
                                decline("combined sampler needs an active sampler slot")
                            })?,
                    )
                } else {
                    None
                };
                uniforms.push(UniformBinding {
                    uniform,
                    slot,
                    sampler,
                });
            }
            (source::SAMPLER, MetalSlot::Sampler(_)) => (),
            (source::UBO | source::SSBO, MetalSlot::Buffer(slot)) => {
                let (name, layout_hash) = lowered
                    .blocks
                    .get(&key)
                    .ok_or_else(|| invalid("unknown block"))?;
                let writable = r
                    .access
                    .intersects(ResourceAccess::WRITE | ResourceAccess::ATOMIC);
                if writable && stage != ShaderStage::Compute {
                    return Err(decline("storage writes outside compute"));
                }
                blocks.push(Block {
                    name: name.clone(),
                    layout_hash: *layout_hash,
                    storage: key.0 == source::SSBO,
                    binding: key.1,
                    slot,
                    writable,
                    min_bytes: r
                        .source
                        .size_bytes
                        .try_into()
                        .map_err(|_| decline("block size exceeds u32"))?,
                    size_index: r.runtime_array.map(|a| a.size_index),
                });
            }
            _ => return Err(decline(format!("unsupported resource {}", r.source.name))),
        }
    }
    let metadata = StageMetadata {
        build: None,
        original_hash: hash128(source.as_bytes()),
        optimize,
        inputs: lowered.inputs,
        outputs: lowered.outputs,
        uniforms,
        blocks,
        sizes_words: plan.sizes_word_count,
        threadgroup: plan
            .threadgroup_memory
            .iter()
            .map(|a| (a.index, a.length))
            .collect(),
    };
    metadata.validate(stage)?;
    Ok(Translation { shader, metadata })
}

/// The native namespace includes the compiler sources, effective target,
/// Apple tool identities and flags. Players can predict this key from bytes.
pub fn stage_key(namespace: &str, source: &str, stage: ShaderStage, optimize: bool) -> u128 {
    request_key(namespace, hash128(source.as_bytes()), stage, optimize)
}

pub fn request_key(
    namespace: &str,
    original_hash: u128,
    stage: ShaderStage,
    optimize: bool,
) -> u128 {
    KeyHasher::new("port-factory/opengl-stage/v1")
        .bytes(namespace.as_bytes())
        .u32(stage.to_raw())
        .u32(optimize.into())
        .u128(original_hash)
        .finish()
}

pub(crate) fn compile_in_namespace(
    namespace: &str,
    source: &str,
    stage: ShaderStage,
    optimize: bool,
    tools: &MetalToolchain,
) -> Result<CompiledShader, Error> {
    if crate::cache::source_compilation_disabled() {
        return Err(decline(
            "source compilation disabled during strict playback",
        ));
    }
    let target = tools
        .target()
        .ok_or_else(|| invalid("an explicit Metal deployment target is required"))?;
    let platform = match target.platform {
        super::ApplePlatform::MacOS => "macos",
        super::ApplePlatform::Ios => "ios",
        super::ApplePlatform::IosSimulator => "ios-simulator",
    };
    let mut t = translate(source, stage, optimize, tools.msl_options())?;
    let mut shader = t.shader.compile(tools)?;
    t.metadata.build = Some(Build {
        namespace: namespace.into(),
        compiler: env!("PORT_SHADER_BUILD").into(),
        tools_hash: tools.fingerprint(),
        target: format!("{platform}-{}.{}", target.min_os.0, target.min_os.1),
        library_hash: hash128(&shader.metallib),
    });
    let json = &mut shader.reflection.json;
    if json.pop() != Some('}') {
        return Err(invalid("invalid Naga reflection object"));
    }
    json.push_str(&format!(
        r#","opengl":{{"abi":1,"original_hash":"{:032x}","optimize":{optimize}}}}}"#,
        t.metadata.original_hash
    ));
    shader.key = stage_key(namespace, source, stage, optimize);
    shader.native_bindings = Some(NativeBindings::OpenGl(Box::new(t.metadata)));
    validate_artifact(&shader)?;
    Ok(shader)
}

pub fn compile_offline(
    source: &str,
    stage: ShaderStage,
    optimize: bool,
    tools: &MetalToolchain,
) -> Result<CompiledShader, Error> {
    compile_in_namespace(
        &crate::native::native_namespace(tools),
        source,
        stage,
        optimize,
        tools,
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramLayout {
    pub attributes: Vec<Variable>,
    pub uniforms: BTreeMap<u32, Uniform>,
}

/// Validate a complete stage group before creating the Metal pipeline. The
/// implicit varying subset requires identical assigned locations in both
/// stages, since each stage can be loaded independently in a sealed player.
pub fn link(stages: &[&CompiledShader]) -> Result<ProgramLayout, Error> {
    let interfaces = stages
        .iter()
        .map(|s| metadata(s).map(|m| (s.stage, m)))
        .collect::<Result<Vec<_>, _>>()?;
    link_metadata(&interfaces)
}

/// Check the original stage interfaces without constructing a library or
/// discovering Metal tools. Translation, capture checks and GPU linking all
/// use this same OpenGL interface and location assignment.
pub fn link_metadata(stages: &[(ShaderStage, &StageMetadata)]) -> Result<ProgramLayout, Error> {
    for &(stage, meta) in stages {
        meta.validate(stage)?;
    }
    let attributes = match stages {
        [(ShaderStage::Compute, _)] => Vec::new(),
        [(ShaderStage::Vertex, v), (ShaderStage::Fragment, f)] => {
            match (&v.build, &f.build) {
                (None, None) => (),
                (Some(a), Some(b)) if a.namespace == b.namespace && a.target == b.target => (),
                _ => {
                    return Err(invalid(
                        "stages have different compiler namespaces or targets",
                    ))
                }
            }
            for input in &f.inputs {
                if !v.outputs.iter().any(|out| {
                    out.location == input.location
                        && out.lanes == input.lanes
                        && out.noperspective == input.noperspective
                        && (input.explicit && out.explicit || input.name == out.name)
                }) {
                    return Err(invalid(format!("unmatched fragment input {} at location {} (check type, interpolation and location)", input.name, input.location)));
                }
            }
            v.inputs.clone()
        }
        _ => {
            return Err(decline(
                "link requires one vertex and one fragment shader, or one compute shader",
            ))
        }
    };
    let mut named = BTreeMap::new();
    let mut blocks = BTreeMap::new();
    for &(_, m) in stages {
        for b in &m.blocks {
            let spec = (b.layout_hash, b.binding);
            if blocks
                .insert((b.storage, &b.name), spec)
                .is_some_and(|old| old != spec)
            {
                return Err(invalid(format!("incompatible block {}", b.name)));
            }
        }
        for binding in &m.uniforms {
            let u = &binding.uniform;
            if named.insert(&u.name, u).is_some_and(|old| old != u) {
                return Err(invalid(format!("incompatible uniform {}", u.name)));
            }
        }
    }
    let mut uniforms = BTreeMap::new();
    for u in named.values() {
        if let Some(n) = u.location {
            if uniforms.insert(n, (*u).clone()).is_some() {
                return Err(invalid(format!("duplicate uniform location {n}")));
            }
        }
    }
    let mut next = 0;
    for u in named.values().filter(|u| u.location.is_none()) {
        while uniforms.contains_key(&next) {
            next += 1;
        }
        uniforms.insert(next, (*u).clone());
    }
    Ok(ProgramLayout {
        attributes,
        uniforms,
    })
}

#[cfg(test)]
mod tests;
