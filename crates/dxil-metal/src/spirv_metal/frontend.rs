//! Import, select, specialize, optimize, bind and emit a single Metal entry.

mod depth;

use std::{collections::BTreeMap, sync::Arc};

use naga::{
    back::{msl, pipeline_constants::process_overrides},
    compact::{compact, KeepUnused},
    proc::BoundsCheckPolicies,
    valid::{ModuleInfo, ValidationFlags, Validator},
};
pub use naga::{proc::BoundsCheckPolicy, valid::Capabilities as ShaderCapabilities};

use super::{
    bindings::{stage_info, BindingOptions, BindingPlan, MetalLimits},
    extensions::{attachments, Extension, ExtensionOutput},
    map_naga_stage, metadata,
    optimize::{optimize, OptimizationReport},
    spv, toolchain, unsupported, MetalToolchain, MslCompileOptions, MslTranslation,
};
use crate::{
    cache, hash::KeyHasher, CompiledShader, Error, ShaderCache, ShaderReflection, ShaderStage,
};

#[derive(Clone, Copy, Debug)]
pub enum ShaderSource<'a> {
    Spirv(&'a [u8]),
    Wgsl(&'a str),
    /// Naga's offline Vulkan-style GLSL subset. The stage is required.
    Glsl {
        source: &'a str,
        stage: ShaderStage,
    },
}

impl<'a> ShaderSource<'a> {
    pub(super) fn kind(self) -> &'static str {
        match self {
            Self::Spirv(_) => "SPIR-V",
            Self::Wgsl(_) => "WGSL",
            Self::Glsl { .. } => "GLSL",
        }
    }

    fn bytes(self) -> &'a [u8] {
        match self {
            Self::Spirv(bytes) => bytes,
            Self::Wgsl(s) | Self::Glsl { source: s, .. } => s.as_bytes(),
        }
    }

    fn import(self, options: &ShaderOptions) -> Result<spv::Imported, Error> {
        if options.input_attachments != attachments::Options::default()
            && !matches!(self, Self::Spirv(_))
        {
            return Err(Error::InvalidInput(
                "input attachments require SPIR-V".into(),
            ));
        }
        if options.flip_spirv_y && !matches!(self, Self::Spirv(_)) {
            return Err(Error::InvalidInput("flip_spirv_y requires SPIR-V".into()));
        }
        let module = match self {
            Self::Spirv(bytes) => return spv::import(bytes, options),
            Self::Wgsl(s) => naga::front::wgsl::parse_str(s)
                .map_err(|e| Error::InvalidInput(format!("WGSL parse: {}", e.emit_to_string(s))))?,
            Self::Glsl { source, stage } => naga::front::glsl::Frontend::default()
                .parse(&naga_glsl_stage(stage)?.into(), source)
                .map_err(|e| {
                    Error::InvalidInput(format!(
                        "GLSL {stage:?} parse: {}",
                        e.emit_to_string(source)
                    ))
                })?,
        };
        Ok(module.into())
    }

    fn validate(
        self,
        module: &naga::Module,
        caps: ShaderCapabilities,
        resolved: bool,
    ) -> Result<ModuleInfo, Error> {
        let mut validator = Validator::new(ValidationFlags::all(), caps);
        let result = if resolved {
            validator.validate_resolved_overrides(module)
        } else {
            validator.validate(module)
        };
        result.map_err(|e| {
            let detail = match self {
                Self::Spirv(_) => format!("{e:?}"),
                Self::Wgsl(s) | Self::Glsl { source: s, .. } => e.emit_to_string(s),
            };
            Error::InvalidInput(format!("{} IR validation failed: {detail}", self.kind()))
        })
    }
}

fn naga_glsl_stage(stage: ShaderStage) -> Result<naga::ShaderStage, Error> {
    match stage {
        ShaderStage::Vertex => Ok(naga::ShaderStage::Vertex),
        ShaderStage::Fragment => Ok(naga::ShaderStage::Fragment),
        ShaderStage::Compute => Ok(naga::ShaderStage::Compute),
        _ => Err(unsupported(format!(
            "shader stage {stage:?}, expected vertex, fragment or compute"
        ))),
    }
}

fn naga_stage(stage: ShaderStage) -> Result<naga::ShaderStage, Error> {
    match stage {
        ShaderStage::Vertex => Ok(naga::ShaderStage::Vertex),
        ShaderStage::Fragment => Ok(naga::ShaderStage::Fragment),
        ShaderStage::Compute => Ok(naga::ShaderStage::Compute),
        ShaderStage::Amplification => Ok(naga::ShaderStage::Task),
        ShaderStage::Mesh => Ok(naga::ShaderStage::Mesh),
        _ => Err(unsupported(format!(
            "shader stage {stage:?}, expected vertex, fragment, compute, task or mesh"
        ))),
    }
}

/// Options for one entry. The explicit API requires an unambiguous selection.
/// The capability mask is an allow-list for the selected IR, independent of
/// the compiler SDK. Restrict it and the limits for the destination device.
#[derive(Clone, Debug)]
pub struct ShaderOptions {
    pub entry_point: Option<String>,
    pub stage: Option<ShaderStage>,
    /// Decimal SpecId / WGSL @id, or the name of a WGSL override with no @id.
    /// Booleans are 0 or 1. Integer values must be integral and in range.
    pub constants: BTreeMap<String, f64>,
    pub bindings: BindingOptions,
    /// Pass-specific input views. Check the emitted attachment requirements
    /// before using the library, including when accepting the default layout.
    pub input_attachments: attachments::Options,
    pub capabilities: ShaderCapabilities,
    pub limits: MetalLimits,
    pub bounds: BoundsCheckPolicy,
    /// Disable optional passes for differential checks. Both paths specialize.
    pub optimize: bool,
    /// Flip SPIR-V vertex position Y on import. Defaults to preserving clip coordinates.
    pub flip_spirv_y: bool,
    /// Enable the MSL point-size output for point-list draws.
    pub point_size: bool,
}

impl Default for ShaderOptions {
    fn default() -> Self {
        Self {
            entry_point: None,
            stage: None,
            constants: BTreeMap::new(),
            bindings: BindingOptions::default(),
            input_attachments: attachments::Options::default(),
            capabilities: supported_capabilities(),
            limits: MetalLimits::default(),
            bounds: BoundsCheckPolicy::ReadZeroSkipWrite,
            optimize: true,
            flip_spirv_y: false,
            point_size: false,
        }
    }
}

fn supported_capabilities() -> ShaderCapabilities {
    // The pinned writer omits this feature. depth::fragment_tests handles it
    // on the complete Metal entry, including any extension changes.
    msl::supported_capabilities() | ShaderCapabilities::EARLY_DEPTH_TEST
}

impl ShaderOptions {
    /// Effective allow-list after intersecting the request with the MSL backend.
    pub fn effective_capabilities(&self) -> ShaderCapabilities {
        self.capabilities & supported_capabilities()
    }
}

/// Enumerate validated source names and stages without resolving overrides or running Apple tools.
pub fn entry_points(source: ShaderSource<'_>) -> Result<Vec<(String, ShaderStage)>, Error> {
    let module = source.import(&ShaderOptions::default())?.module;
    source.validate(&module, ShaderCapabilities::all(), false)?;
    Ok(module
        .entry_points
        .iter()
        .map(|ep| (ep.name.clone(), map_naga_stage(ep.stage)))
        .collect())
}

fn select(
    module: &naga::Module,
    options: &ShaderOptions,
    legacy_first: bool,
) -> Result<usize, Error> {
    if let Some(stage) = options.stage {
        naga_stage(stage)?;
    }
    let mut matches = module.entry_points.iter().enumerate().filter(|(_, ep)| {
        options
            .entry_point
            .as_ref()
            .is_none_or(|name| name == &ep.name)
            && options
                .stage
                .is_none_or(|stage| stage == map_naga_stage(ep.stage))
    });
    let first = matches.next();
    if let Some((i, _)) = first {
        if (legacy_first && options.entry_point.is_none()) || matches.next().is_none() {
            return Ok(i);
        }
    }
    let available = module
        .entry_points
        .iter()
        .map(|ep| format!("{} ({:?})", ep.name, ep.stage))
        .collect::<Vec<_>>()
        .join(", ");
    let problem = if first.is_some() {
        "ambiguous"
    } else {
        "not found"
    };
    Err(Error::InvalidInput(format!(
        "entry point {:?} stage {:?} {problem}. Select a name and stage from [{available}]",
        options.entry_point, options.stage
    )))
}

// Naga accepts non-canonical numeric keys but looks them up by canonical ID
// later. Check exact spelling, destination type and conversion before evaluation.
fn check_constants(module: &naga::Module, values: &BTreeMap<String, f64>) -> Result<(), Error> {
    let mut seen = std::collections::BTreeSet::new();
    for (_, item) in module.overrides.iter() {
        let key = item
            .id
            .map(|n| n.to_string())
            .or_else(|| item.name.clone())
            .ok_or_else(|| unsupported("unnamed specialization constant without an ID"))?;
        let naga::TypeInner::Scalar(scalar) = module.types[item.ty].inner else {
            return Err(unsupported(format!(
                "non-scalar specialization constant {key}"
            )));
        };
        let value = values.get(&key).copied();
        use naga::Scalar as S;
        let ok = match scalar {
            S::BOOL => value.is_none_or(|v| v == 0.0 || v == 1.0),
            S::I16 | S::U16 | S::I32 | S::U32 => value.is_none_or(|v| {
                let (min, max) = match scalar {
                    S::I16 => (i16::MIN as f64, i16::MAX as f64),
                    S::U16 => (0., u16::MAX as f64),
                    S::I32 => (i32::MIN as f64, i32::MAX as f64),
                    _ => (0., u32::MAX as f64),
                };
                v.fract() == 0. && v >= min && v <= max
            }),
            S::F16 | S::F32 => value.is_none_or(f64::is_finite),
            _ => {
                return Err(unsupported(format!(
                    "specialization constant {key} has type {scalar:?}"
                )))
            }
        };
        if !ok {
            return Err(Error::InvalidInput(format!(
                "invalid specialization value {value:?} for {key} ({scalar:?})"
            )));
        }
        seen.insert(key);
    }
    if let Some(k) = values.keys().find(|k| !seen.contains(*k)) {
        return Err(Error::InvalidInput(format!(
            "unknown specialization constant '{k}', available {seen:?}"
        )));
    }
    Ok(())
}

// Catch cases where the pinned writer drops an explicit level or the SPIR-V
// reader assumes a depth LOD can be converted losslessly to an integer.
fn check_image_levels(
    source: ShaderSource<'_>,
    module: &naga::Module,
    info: &ModuleInfo,
) -> Result<(), Error> {
    use naga::{Expression as E, ImageClass, ImageDimension, ImageQuery, SampleLevel, TypeInner};
    let ep = &module.entry_points[0];
    let functions = module
        .functions
        .iter()
        .map(|(h, f)| (f, &info[h]))
        .chain(std::iter::once((&ep.function, info.get_entry_point(0))));
    for (function, uses) in functions {
        for (_, expr) in function.expressions.iter() {
            let image = match *expr {
                E::ImageSample {
                    level: SampleLevel::Auto,
                    ..
                } => continue,
                E::ImageSample { image, .. }
                | E::ImageLoad {
                    image,
                    level: Some(_),
                    ..
                }
                | E::ImageQuery {
                    image,
                    query: ImageQuery::Size { level: Some(_) } | ImageQuery::NumLevels,
                } => image,
                _ => continue,
            };
            let TypeInner::Image { dim, class, .. } = uses[image].ty.inner_with(&module.types)
            else {
                continue;
            };
            // Level zero is the only level of a 1D image, so dropping it loses nothing.
            let base_level = matches!(expr, E::ImageLoad { level: Some(l), .. }
                if match function.expressions[*l] {
                    E::Literal(naga::Literal::I32(0) | naga::Literal::U32(0)) => true,
                    E::Constant(c) => matches!(
                        module.global_expressions[module.constants[c].init],
                        E::Literal(naga::Literal::I32(0) | naga::Literal::U32(0))
                    ),
                    _ => false,
                });
            if *dim == ImageDimension::D1 && !base_level {
                return Err(unsupported("explicit mip levels on a 1D Metal texture"));
            }
            if matches!(source, ShaderSource::Spirv(_))
                && matches!(class, ImageClass::Depth { .. })
                && matches!(
                    expr,
                    E::ImageSample {
                        level: SampleLevel::Exact(_),
                        ..
                    }
                )
            {
                return Err(unsupported(
                    "SPIR-V depth sampling requires preserving the floating-point LOD",
                ));
            }
        }
    }
    Ok(())
}

/// The emitted entry, its exact binding plan and the compiler-independent
/// request key. Accessors keep the key and the source in sync.
#[derive(Clone, Debug)]
pub struct ShaderTranslation {
    pub(super) output: MslTranslation,
    bindings: BindingPlan,
    triangle_table: Option<super::TriangleTable>,
    report: OptimizationReport,
    spirv_capabilities: Vec<u32>,
    rtz_half: bool,
    msl: MslCompileOptions,
    requirements: BTreeMap<String, String>,
    request_key: u128,
}

impl ShaderTranslation {
    pub(super) fn msl_source(&self) -> &str {
        &self.output.msl_source
    }

    /// Edit the emitted source and select round-toward-zero half conversion.
    pub(super) fn finish_vulkan(
        &mut self,
        rtz_half: bool,
        edit: impl FnOnce(&mut String) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.rtz_half = rtz_half;
        edit(&mut self.output.msl_source)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn from_program(
        msl_source: String,
        entry_point_name: String,
        metal_function_name: String,
        stage: ShaderStage,
        info: crate::StageInfo,
        json: String,
        msl: MslCompileOptions,
        request_key: u128,
    ) -> Self {
        let reflection = ShaderReflection {
            stage,
            function_name: metal_function_name.clone(),
            resources: Vec::new(),
            needs_function_constants: false,
            function_constants: Vec::new(),
            info,
            json,
        };
        Self {
            output: MslTranslation {
                msl_source,
                entry_point_name,
                metal_function_name,
                stage,
                reflection,
            },
            bindings: BindingPlan {
                resources: Vec::new(),
                threadgroup_memory: Vec::new(),
                push_constants: None,
                sizes_buffer: None,
                sizes_word_count: 0,
            },
            triangle_table: None,
            report: OptimizationReport {
                branches_folded: 0,
                functions_removed: 0,
                globals_removed: 0,
                expressions_removed: 0,
                write_only_textures: 0,
            },
            spirv_capabilities: Vec::new(),
            rtz_half: false,
            msl,
            requirements: BTreeMap::new(),
            request_key,
        }
    }

    pub fn translation(&self) -> &MslTranslation {
        &self.output
    }
    /// Additional triangle data for this exact emitted stage, outside the
    /// descriptor namespace. Also serialized as requirement triangle_table.v1.
    pub fn triangle_table(&self) -> Option<&super::TriangleTable> {
        self.triangle_table.as_ref()
    }

    pub fn bindings(&self) -> &BindingPlan {
        &self.bindings
    }
    pub fn optimization(&self) -> OptimizationReport {
        self.report
    }
    /// Numeric OpCapability declarations in the original module, before specialization.
    pub fn spirv_capabilities(&self) -> &[u32] {
        &self.spirv_capabilities
    }
    /// Additional contracts required by this stage. A consumer must support
    /// every entry before admitting it. Also persisted in the reflection JSON.
    pub fn requirements(&self) -> &BTreeMap<String, String> {
        &self.requirements
    }
    /// Excludes the Apple producer. Use [Self::key] for library cache lookup.
    pub fn request_key(&self) -> u128 {
        self.request_key
    }

    pub fn key(&self, tools: &MetalToolchain) -> Result<u128, Error> {
        if self.msl != tools.msl_options() {
            return Err(Error::InvalidInput(format!(
                "translation options {:?} do not match compiler {:?}",
                self.msl,
                tools.msl_options()
            )));
        }
        Ok(KeyHasher::new("dxil-metal/naga-library/v3")
            .u128(self.request_key)
            .u128(tools.key(&self.output.msl_source))
            .finish())
    }

    pub fn compile(&self, tools: &MetalToolchain) -> Result<CompiledShader, Error> {
        let key = self.key(tools)?;
        let mut reflection = self.output.reflection.clone();
        metadata::add_producer(&mut reflection.json, tools.identity(), self.request_key);
        Ok(CompiledShader {
            producer: crate::ShaderProducer::Naga,
            native_bindings: None,
            metallib: tools.compile_rounding(&self.output.msl_source, self.rtz_half)?,
            function_name: self.output.metal_function_name.clone(),
            stage: self.output.stage,
            reflection,
            key,
        })
    }

    pub fn compile_cached(
        &self,
        cache: &ShaderCache,
        tools: &MetalToolchain,
    ) -> Result<Arc<CompiledShader>, Error> {
        let key = self.key(tools)?;
        if toolchain::cache_only() {
            return load_cached(cache, key);
        }
        cache.get_or_compile(key, || self.compile(tools))
    }
}

/// Read a previously recorded artifact key in the caller's cache namespace.
/// No source import, tool discovery or compilation occurs, including on a miss.
pub fn load_cached(cache: &ShaderCache, key: u128) -> Result<Arc<CompiledShader>, Error> {
    cache::run_cache_only(|| {
        cache.get_or_compile(key, || Err(Error::Load("offline cache miss".into())))
    })
}

/// Compile a selected entry and return both the library and the binding plan.
pub fn compile(
    source: ShaderSource<'_>,
    options: &ShaderOptions,
    tools: &MetalToolchain,
) -> Result<(CompiledShader, ShaderTranslation), Error> {
    let shader = translate(source, options, tools.msl_options())?;
    Ok((shader.compile(tools)?, shader))
}

/// Pure Rust translation. Use [MetalToolchain::msl_options] when compiling the result.
pub fn translate(
    source: ShaderSource<'_>,
    options: &ShaderOptions,
    msl: MslCompileOptions,
) -> Result<ShaderTranslation, Error> {
    prepare(source, options)?.emit(&options.bindings, msl)
}

pub(crate) fn legacy(
    source: ShaderSource<'_>,
    entry: Option<&str>,
    msl: MslCompileOptions,
) -> Result<ShaderTranslation, Error> {
    let options = ShaderOptions {
        entry_point: entry.map(str::to_owned),
        bounds: BoundsCheckPolicy::Unchecked,
        ..Default::default()
    };
    prepare_inner(source, &options, true)?.emit(&options.bindings, msl)
}

/// An immutable, fully specialized entry and its validation results. Inspect
/// this exact IR when assigning device slots or checking a pipeline interface.
/// Preparation alone does not establish that Metal can emit or link the entry.
pub struct PreparedShader<'a> {
    source: ShaderSource<'a>,
    options: ShaderOptions,
    module: naga::Module,
    info: ModuleInfo,
    report: OptimizationReport,
    spirv_capabilities: Vec<u32>,
    frozen: Vec<spv::Frozen>,
    barycentric: Option<u32>,
    notes: Vec<String>,
    split: super::bindings::SplitBindings,
    extensions: Vec<Box<dyn Extension>>,
    legacy_layout: bool,
}

/// Select, specialize and optimize one entry. Bindings are assigned by
/// [PreparedShader::emit], which can be repeated with different layouts.
pub fn prepare<'a>(
    source: ShaderSource<'a>,
    options: &ShaderOptions,
) -> Result<PreparedShader<'a>, Error> {
    prepare_inner(source, options, false)
}

fn prepare_inner<'a>(
    source: ShaderSource<'a>,
    options: &ShaderOptions,
    legacy_layout: bool,
) -> Result<PreparedShader<'a>, Error> {
    let spv::Imported {
        mut module,
        caps: spirv_capabilities,
        barycentric,
        frozen,
        notes,
        split,
        extensions,
    } = source.import(options)?;
    // Validate the whole source before compaction. Apply target capabilities to
    // the selected entry so unrelated stages need not fit the destination.
    source.validate(&module, ShaderCapabilities::all(), false)?;
    let index = select(&module, options, legacy_layout)?;
    let stage = map_naga_stage(module.entry_points[index].stage);
    naga_stage(stage)?;
    if options.point_size && stage != ShaderStage::Vertex {
        return Err(Error::InvalidInput(
            "point_size requires a vertex entry".into(),
        ));
    }
    let mut remaining = options.constants.clone();
    for item in &frozen {
        remaining.remove(&item.spec_id.to_string());
    }
    check_constants(&module, &remaining)?;
    let selected = module.entry_points.remove(index);
    module.entry_points = vec![selected];
    // Legacy modules used one slot map and runtime-size table across entries.
    // Unresolved overrides were never accepted by that writer. For those new
    // inputs isolate the entry so another stage cannot require its own values.
    let keep = if legacy_layout && module.overrides.is_empty() && frozen.is_empty() {
        KeepUnused::Yes
    } else {
        KeepUnused::No
    };
    compact(&mut module, keep);

    let caps = options.effective_capabilities();
    let mut info = if module.overrides.is_empty() {
        source.validate(&module, caps, true)?
    } else {
        let info = source.validate(&module, caps, false)?;
        // Other entries may declare required overrides. Only pass values for
        // retained constants. Unknown names were rejected against the original.
        let constants = module
            .overrides
            .iter()
            .filter_map(|(_, o)| {
                let k = o.id.map(|id| id.to_string()).or_else(|| o.name.clone())?;
                options.constants.get(&k).map(|v| (k, *v))
            })
            .collect();
        module = process_overrides(&module, &info, None, &constants)
            .map_err(|e| {
                Error::InvalidInput(format!("{} specialization failed: {e}", source.kind()))
            })?
            .0
            .into_owned();
        source.validate(&module, caps, true)?
    };
    let mut report = OptimizationReport::default();
    if options.optimize {
        (info, report) = optimize(&mut module, info, caps, keep)?;
    }

    if depth::add_literals(&mut module) {
        info = source.validate(&module, caps, true)?;
    }
    let ep = &module.entry_points[0];
    check_image_levels(source, &module, &info)?;
    let barycentric = if ep.stage == naga::ShaderStage::Fragment {
        barycentric.get(&ep.name).copied()
    } else {
        None
    };
    options.limits.check(stage, ep.workgroup_size)?;
    Ok(PreparedShader {
        barycentric,
        source,
        options: options.clone(),
        module,
        info,
        report,
        spirv_capabilities,
        frozen,
        notes,
        split,
        extensions,
        legacy_layout: keep == KeepUnused::Yes,
    })
}

impl PreparedShader<'_> {
    /// Original bytes or source text, before normalization.
    pub fn source(&self) -> ShaderSource<'_> {
        self.source
    }

    /// Extension IR may need additional bindings or interface lowering during
    /// emission. Inspect [ShaderTranslation::requirements] before using it.
    pub fn has_extensions(&self) -> bool {
        self.needs_triangles() || !self.extensions.is_empty()
    }

    fn needs_triangles(&self) -> bool {
        matches!(self.source, ShaderSource::Spirv(_)) && super::triangles::needed(&self.module)
    }

    /// When both barycentric forms are present, this validated IR input
    /// is the affine weight consumed by the triangle adapter during emission.
    /// Exclude it when matching producer locations.
    pub fn barycentric_location(&self) -> Option<u32> {
        self.barycentric
    }

    /// Entry zero is the sole selected entry. Reflection's `ir_interface`
    /// describes this validated stage before emission. For extended stages
    /// this may include private intrinsic signatures describing effects
    /// (e.g. texture reads and writes for a single atomic exchange). Use
    /// [Self::emit] to implement those operations and inspect
    /// [ShaderTranslation::requirements] for the final Metal contract.
    pub fn module(&self) -> &naga::Module {
        &self.module
    }

    /// An offline stage has no input assembly state yet. Keep an existing
    /// point size export so a future point-list link can consume it. The
    /// writer option only affects emission and the reported configuration.
    pub(crate) fn preserve_point_size(mut self) -> Self {
        fn writes(
            m: &naga::Module,
            ty: naga::Handle<naga::Type>,
            binding: Option<&naga::Binding>,
        ) -> bool {
            match binding {
                Some(naga::Binding::BuiltIn(naga::BuiltIn::PointSize)) => true,
                None => match &m.types[ty].inner {
                    naga::TypeInner::Struct { members, .. } => members
                        .iter()
                        .any(|field| writes(m, field.ty, field.binding.as_ref())),
                    _ => false,
                },
                _ => false,
            }
        }
        let entry = &self.module.entry_points[0];
        self.options.point_size |= entry.stage == naga::ShaderStage::Vertex
            && entry
                .function
                .result
                .as_ref()
                .is_some_and(|r| writes(&self.module, r.ty, r.binding.as_ref()));
        self
    }

    /// Use `get_entry_point(0)` for transitive resource usage.
    pub fn info(&self) -> &ModuleInfo {
        &self.info
    }

    /// Recover the original descriptor set and binding for an IR resource.
    pub fn original_binding(&self, rb: naga::ResourceBinding) -> naga::ResourceBinding {
        self.split.original(rb)
    }

    /// True for either IR resource from a combined image sampler.
    pub fn is_combined(&self, rb: naga::ResourceBinding) -> bool {
        self.split.0.contains_key(&rb)
    }

    /// Assign slots using original descriptor numbers and emit this entry.
    pub fn emit(
        &self,
        layout: &BindingOptions,
        msl: MslCompileOptions,
    ) -> Result<ShaderTranslation, Error> {
        self.emit_inner(layout, msl, true)
    }

    /// Direct Vulkan adapter variant. Leave ordinary Workgroup memory
    /// uninitialized. The adapter must exclude explicit initializers.
    pub fn emit_vulkan(
        &self,
        layout: &BindingOptions,
        msl: MslCompileOptions,
    ) -> Result<ShaderTranslation, Error> {
        if !matches!(self.source, ShaderSource::Spirv(_))
            || self
                .module
                .global_variables
                .iter()
                .any(|(_, g)| g.space == naga::AddressSpace::WorkGroup && g.init.is_some())
        {
            return Err(unsupported(
                "Vulkan emission needs SPIR-V without explicit workgroup initializers",
            ));
        }
        self.emit_inner(layout, msl, false)
    }

    fn emit_inner(
        &self,
        layout: &BindingOptions,
        msl: MslCompileOptions,
        zero_initialize_workgroup_memory: bool,
    ) -> Result<ShaderTranslation, Error> {
        let source = self.source;
        let options = &self.options;
        let report = self.report;
        let adapted = if self.needs_triangles() {
            Some(super::triangles::adapt(&self.module, self.barycentric)?)
        } else {
            None
        };
        let adapted_info;
        let (module, info) = if let Some(a) = &adapted {
            adapted_info = source.validate(&a.module, options.effective_capabilities(), true)?;
            (&a.module, &adapted_info)
        } else {
            (&self.module, &self.info)
        };
        let ep = &module.entry_points[0];
        let stage = map_naga_stage(ep.stage);
        let uses = info.get_entry_point(0);
        let internal_layout = if self.legacy_layout {
            BindingOptions::legacy(module, uses)
        } else {
            self.split.remap(layout, module)?
        };
        let arrays = self.extensions.iter().any(|e| e.descriptor_arrays());
        let mut bindings =
            BindingPlan::for_entry(module, uses, &internal_layout, options.limits, arrays)?;
        let resources = bindings.naga_resources();
        let triangle_table = adapted
            .as_ref()
            .map(|a| a.resolve(&mut bindings))
            .transpose()?;
        for r in &mut bindings.resources {
            let internal = naga::ResourceBinding {
                group: r.source.space,
                binding: r.source.slot,
            };
            let original = self.original_binding(internal);
            r.combined = self.is_combined(internal);
            r.source.space = original.group;
            r.source.slot = original.binding;
        }
        let mut stage_info = stage_info(module, uses)?;
        let bounds = options.bounds;
        let writer = msl::Options {
            lang_version: msl.naga_lang_version,
            per_entry_point_map: [(ep.name.clone(), resources)].into(),
            fake_missing_bindings: false,
            bounds_check_policies: BoundsCheckPolicies {
                index: bounds,
                buffer: bounds,
                image_load: bounds,
                // Descriptor selection has its own Vulkan validity contract.
                // There is no default-constructible MSL texture or sampler.
                binding_array: if arrays {
                    BoundsCheckPolicy::Unchecked
                } else {
                    bounds
                },
            },
            force_loop_bounding: false,
            zero_initialize_workgroup_memory,
            ..Default::default()
        };
        let pipeline = msl::PipelineOptions {
            entry_point: Some((ep.stage, ep.name.clone())),
            allow_and_force_point_size: options.point_size,
            vertex_pulling_transform: false,
            vertex_buffer_mappings: Vec::new(),
            binding_array_length_map: Default::default(),
        };
        let fail = |why: String| {
            unsupported(format!(
                "{} {stage:?} '{}' to MSL: {why}",
                source.kind(),
                ep.name
            ))
        };
        let adjusted = if arrays {
            super::extensions::arrays::writer_module(module)?
        } else {
            None
        };
        let checked = adjusted
            .as_ref()
            .map(|m| source.validate(m, options.effective_capabilities(), true))
            .transpose()?;
        let writer_module = depth::writer_view(adjusted.as_ref().unwrap_or(module))?;
        let (mut msl_source, names) = msl::write_string(
            &writer_module,
            checked.as_ref().unwrap_or(info),
            &writer,
            &pipeline,
        )
        .map_err(|e| fail(e.to_string()))?;
        let metal_function_name = match names.entry_point_names.as_slice() {
            [Ok(name)] if !name.is_empty() => name.clone(),
            [Err(e)] => return Err(fail(e.to_string())),
            _ => return Err(fail("writer did not emit exactly one named entry".into())),
        };

        let mut requirements = BTreeMap::new();
        if let Some(table) = &triangle_table {
            requirements.insert(
                "triangle_table.v1".into(),
                table.requirement(self.barycentric),
            );
        }
        for extension in &self.extensions {
            let mut extra = BTreeMap::new();
            extension.emit(&mut ExtensionOutput {
                prepared: self,
                options,
                layout,
                msl,
                metal_function_name: &metal_function_name,
                msl_source: &mut msl_source,
                bindings: &mut bindings,
                stage_info: &mut stage_info,
                requirements: &mut extra,
            })?;
            if extra.is_empty() {
                return Err(unsupported(
                    "SPIR-V extension did not report its requirements",
                ));
            }
            for (key, value) in extra {
                if key.is_empty()
                    || value.is_empty()
                    || requirements.insert(key.clone(), value).is_some()
                {
                    return Err(unsupported(format!(
                        "empty or duplicate SPIR-V requirement {key:?}"
                    )));
                }
            }
        }
        depth::fragment_tests(ep, &metal_function_name, &mut msl_source)?;
        let json = metadata::reflection(metadata::Entry {
            frozen: &self.frozen,
            notes: &self.notes,
            requirements: &requirements,
            zero_initialize_workgroup_memory,
            source,
            module: &self.module,
            ep: &self.module.entry_points[0],
            metal: &metal_function_name,
            options,
            plan: &bindings,
            spirv_caps: &self.spirv_capabilities,
            report,
            msl,
        });
        let mut request = KeyHasher::new("dxil-metal/naga-request/v3");
        request
            .bytes(source.kind().as_bytes())
            .bytes(source.bytes())
            .bytes(json.as_bytes());
        if matches!(source, ShaderSource::Spirv(_)) {
            // The same original can acquire new lowering or host requirements
            // without a Naga update. Bind the request to the actual final code.
            request.bytes(msl_source.as_bytes());
        }
        let request_key = request.finish();
        let reflection = ShaderReflection {
            stage,
            function_name: metal_function_name.clone(),
            resources: bindings
                .resources
                .iter()
                .map(|b| b.source.clone())
                .collect(),
            needs_function_constants: false,
            function_constants: Vec::new(),
            info: stage_info,
            json,
        };
        let output = MslTranslation {
            msl_source,
            entry_point_name: ep.name.clone(),
            metal_function_name,
            stage,
            reflection,
        };
        Ok(ShaderTranslation {
            triangle_table,
            output,
            bindings,
            report,
            spirv_capabilities: self.spirv_capabilities.clone(),
            rtz_half: false,
            requirements,
            msl,
            request_key,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Requirement(&'static str, &'static str);

    impl Extension for Requirement {
        fn emit(&self, out: &mut ExtensionOutput<'_>) -> Result<(), Error> {
            out.requirements.insert(self.0.into(), self.1.into());
            Ok(())
        }
    }

    #[test]
    fn extension_contracts_compose_and_participate_in_identity() {
        let options = ShaderOptions::default();
        let msl = MslCompileOptions::default();
        let source = ShaderSource::Wgsl("@compute @workgroup_size(1) fn c() {}");
        let mut shader = prepare(source, &options).unwrap();
        let emit = |s: &PreparedShader| s.emit(&options.bindings, msl);
        let ordinary = emit(&shader).unwrap();
        assert!(!shader.has_extensions() && ordinary.requirements().is_empty());
        assert!(shader.emit_vulkan(&options.bindings, msl).is_err());
        shader
            .extensions
            .push(Box::new(Requirement("buffers", "a\"b")));
        shader.extensions.push(Box::new(Requirement("views", "2")));
        let extended = emit(&shader).unwrap();
        assert!(shader.has_extensions());
        assert_eq!(extended.requirements().len(), 2);
        assert_ne!(ordinary.request_key(), extended.request_key());
        assert!(extended
            .translation()
            .reflection
            .json
            .contains(r#""requirements":{"buffers":"a\"b","views":"2"}"#));
        shader.extensions.push(Box::new(Requirement("views", "1")));
        assert!(emit(&shader).is_err());
    }
}
