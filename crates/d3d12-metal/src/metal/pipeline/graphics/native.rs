//! Checks that cannot be made by an individual Direct3D translator or by Metal.
//! The original signatures describe register packing and IA semantics. Metal still
//! links the actual functions, including their user attributes and interpolation.

use super::{
    prepare::Fetch, GraphicsDesc, MAX_RENDER_TARGETS, MAX_VERTEX_ATTRIBUTES, MAX_VERTEX_SLOTS,
};
use crate::format::{info, Num};
use crate::state::BlendState;
use dxil_metal::dxbc::{Container, ProgramKind};
use dxil_metal::signature::{read_signature, SignatureKind, SignatureParameter as Param};
use dxil_metal::{CompiledShader, InputElement, ShaderProducer, ShaderStage, StageInfo};

/// Only a known limitation can make a whole linked group eligible for reference conversion.
/// A malformed recipe or inconsistent compiled artifact must fail without a retry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeGraphicsError {
    Unsupported(String),
    Invalid(String),
}

impl std::fmt::Display for NativeGraphicsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(s) => write!(f, "unsupported native graphics link: {s}"),
            Self::Invalid(s) => write!(f, "invalid graphics link: {s}"),
        }
    }
}

impl std::error::Error for NativeGraphicsError {}

impl From<NativeGraphicsError> for dxil_metal::Error {
    fn from(error: NativeGraphicsError) -> Self {
        match error {
            NativeGraphicsError::Unsupported(s) => Self::Unsupported(s),
            NativeGraphicsError::Invalid(s) => Self::InvalidInput(s),
        }
    }
}

/// Inspect both original stages, the input layout and portable PSO state before requesting
/// either translation. This does not load a compiler, require a Metal device or prove that
/// either stage translates. The importer checks instructions, interpolation and bindings.
/// Live creation separately checks device capabilities and non-portable encoder state.
pub fn preflight_native_graphics(d: &GraphicsDesc<'_>) -> Result<(), NativeGraphicsError> {
    let (blend, _, _) = super::resolve_render_targets_and_blend_with(
        &d.blend,
        &d.rtv_formats,
        d.sample_count,
        true,
        |n| n.is_power_of_two() && n <= 32,
    )
    .map_err(NativeGraphicsError::Invalid)?;
    inspect(d, &blend).map(drop)
}

const UINT: u32 = 1;
const SINT: u32 = 2;
const FLOAT: u32 = 3;

fn component(format: u32) -> Option<u32> {
    match info(format).num {
        Num::Float | Num::Unorm | Num::Snorm | Num::Srgb => Some(FLOAT),
        Num::Uint => Some(UINT),
        Num::Sint => Some(SINT),
        _ => None,
    }
}

fn ordinary(p: &Param<'_>) -> bool {
    p.system_value_type == 0
        && !p.semantic_name.get(..3).is_some_and(|s| s.eq_ignore_ascii_case("SV_"))
}

fn position(p: &Param<'_>) -> bool {
    p.matches("SV_Position", 0)
        && p.system_value_type == 1
        && p.component_type == FLOAT
        && p.mask == 15
}

// Keep checking for invalid input after seeing a valid unsupported feature. A bad link
// must never be hidden by an earlier reason to fall back.
#[derive(Default)]
struct Limits(Option<String>);

impl Limits {
    fn decline(&mut self, reason: impl Into<String>) {
        self.0.get_or_insert_with(|| reason.into());
    }
}

struct Stage<'a> {
    producer: ShaderProducer,
    inputs: Vec<Param<'a>>,
    outputs: Vec<Param<'a>>,
}

fn stage<'a>(bytes: &'a [u8], kind: ProgramKind, limits: &mut Limits) -> Result<Stage<'a>, String> {
    let c = Container::parse(bytes).map_err(|e| format!("{kind:?} container: {e}"))?;
    let program = c.program().ok_or_else(|| format!("missing {kind:?} program"))?;
    if program.kind != kind {
        return Err(format!("expected {kind:?}, got {:?}", program.kind));
    }
    if c.parts.iter().filter(|p| matches!(&p.fourcc, b"DXIL" | b"SHDR" | b"SHEX")).count() != 1 {
        return Err(format!("ambiguous {kind:?} program"));
    }
    let producer =
        if c.is_sm4_bytecode() { ShaderProducer::NativeDxbc } else { ShaderProducer::NativeDxil };
    if c.feature_flags() & (1 << 12) != 0 {
        limits.decline("rasterizer ordered views require a separate binding contract");
    }
    let inputs =
        read_signature(&c, SignatureKind::Input).map_err(|e| format!("{kind:?} input: {e}"))?;
    let outputs =
        read_signature(&c, SignatureKind::Output).map_err(|e| format!("{kind:?} output: {e}"))?;
    for (input, params) in [(true, &inputs), (false, &outputs)] {
        for (i, p) in params.iter().enumerate() {
            if p.mask == 0
                || p.mask > 15
                || (input && p.read_write_mask & 15 & !p.mask != 0)
                || (p.register >= 32 && p.register != u32::MAX)
                || !p.semantic_name.bytes().all(|v| v.is_ascii_alphanumeric() || v == b'_')
            {
                return Err(format!("invalid {kind:?} signature parameter {p:?}"));
            }
            if params[..i].iter().any(|q| {
                q.stream == p.stream
                    && (q.matches(p.semantic_name, p.semantic_index)
                        || (p.register != u32::MAX
                            && q.register == p.register
                            && q.mask & p.mask != 0))
            }) {
                return Err(format!("duplicate or overlapping {kind:?} signature parameter {p:?}"));
            }
            let lanes = p.mask >> p.mask.trailing_zeros();
            if p.stream != 0
                || p.min_precision != 0
                || !matches!(p.component_type, UINT | SINT | FLOAT)
                || !matches!(lanes, 1 | 3 | 7 | 15)
            {
                limits.decline(format!("unsupported {kind:?} signature parameter {p:?}"));
            }
        }
    }
    Ok(Stage { producer, inputs, outputs })
}

fn validate_link(
    outputs: &[Param<'_>],
    inputs: &[Param<'_>],
    limits: &mut Limits,
) -> Result<(), String> {
    if !outputs.iter().any(|p| position(p) && p.read_write_mask & p.mask == 0) {
        return Err("vertex must write float4 SV_Position".into());
    }
    for p in outputs {
        if p.register >= 32 {
            return Err(format!("invalid vertex output register {p:?}"));
        }
        if !(ordinary(p) || position(p)) {
            limits.decline(format!("vertex output {p:?}"));
        }
    }
    for p in inputs {
        // Rasterizer-generated inputs have no corresponding vertex output.
        if p.semantic_index == 0
            && p.component_type == UINT
            && p.mask.count_ones() == 1
            && [(7, "SV_PrimitiveID"), (9, "SV_IsFrontFace"), (10, "SV_SampleIndex")]
                .iter()
                .any(|&(sv, name)| p.system_value_type == sv && p.matches(name, 0))
        {
            continue;
        }
        if !ordinary(p) && !position(p) {
            limits.decline(format!("fragment system input {p:?}"));
            continue;
        }
        let q = outputs.iter().find(|q| q.matches(p.semantic_name, p.semantic_index)).ok_or_else(
            || {
                format!(
                    "fragment input {}{} has no vertex output",
                    p.semantic_name, p.semantic_index
                )
            },
        )?;
        if q.system_value_type != p.system_value_type
            || q.component_type != p.component_type
            || q.register != p.register
            || p.mask & !q.mask != 0
            || q.read_write_mask & p.read_write_mask & p.mask != 0
        {
            return Err(format!("mismatched vertex output {q:?} and fragment input {p:?}"));
        }
        if q.mask != p.mask {
            limits.decline(format!(
                "different varying widths for {}{}",
                p.semantic_name, p.semantic_index
            ));
        }
    }
    Ok(())
}

/// Resolve offsets in declaration order, including elements unused by this VS. A
/// byte/short element can be appended at a 1/2-byte boundary. Do not change MSC keys.
fn resolve_layout(layout: &mut [InputElement], limits: &mut Limits) -> Result<(), String> {
    if layout.len() > 32 {
        return Err("more than 32 input elements".into());
    }
    let mut slots = [None; 32];
    for i in 0..layout.len() {
        let (prev, tail) = layout.split_at_mut(i);
        let e = &mut tail[0];
        if e.semantic_name.is_empty()
            || !e.semantic_name.is_ascii()
            || e.semantic_name.contains('\0')
        {
            return Err("invalid IA semantic name".into());
        }
        if prev.iter().any(|p| {
            p.semantic_index == e.semantic_index
                && p.semantic_name.eq_ignore_ascii_case(&e.semantic_name)
        }) {
            return Err(format!("duplicate IA semantic {}{}", e.semantic_name, e.semantic_index));
        }
        let slot = slots
            .get_mut(e.input_slot as usize)
            .ok_or_else(|| format!("invalid input slot {}", e.input_slot))?;
        if e.input_slot >= MAX_VERTEX_SLOTS {
            limits.decline(format!("input slot {} exceeds Metal binding budget", e.input_slot));
        }
        let class = (e.input_slot_class, e.instance_data_step_rate);
        match class {
            (0, 0) | (1, 1) => {}
            // Constant stepping loses StartInstanceLocation. Non-unit divisors also need
            // separate base-instance tests before sharing this descriptor with indirect draws.
            (1, _) => {
                limits.decline(format!("instance step rate {} for slot {}", class.1, e.input_slot))
            }
            _ => return Err(format!("invalid class/step rate for input slot {}", e.input_slot)),
        }
        let (previous, offset) = slot.unwrap_or((class, 0u32));
        if previous != class {
            return Err(format!("inconsistent class or step rate for input slot {}", e.input_slot));
        }
        let format = info(e.format);
        if format.bytes == 0
            || format.is_bc()
            || format.is_depth_stencil()
            || format.block_w != 1
            || component(e.format).is_none()
        {
            return Err(format!("invalid vertex format {}", e.format));
        }
        if crate::format_ext::vertex_format(e.format).is_none() {
            limits.decline(format!("no Metal vertex format for {}", format.name));
        }
        let align = format.bytes.next_power_of_two().min(4);
        if e.aligned_byte_offset == u32::MAX {
            e.aligned_byte_offset = offset.next_multiple_of(align);
        }
        if e.aligned_byte_offset % align != 0 || e.aligned_byte_offset > 2048 - format.bytes {
            return Err(format!(
                "invalid vertex offset {} for format {}",
                e.aligned_byte_offset, e.format
            ));
        }
        *slot = Some((class, e.aligned_byte_offset + format.bytes));
    }
    Ok(())
}

fn vertex_inputs(
    layout: &[InputElement],
    inputs: &[Param<'_>],
    limits: &mut Limits,
) -> Result<Vec<(String, InputElement)>, String> {
    let mut layout = layout.to_vec();
    resolve_layout(&mut layout, limits)?;
    let mut bindings = Vec::new();
    for p in inputs {
        if p.register >= 32 {
            return Err(format!("invalid vertex register for {p:?}"));
        }
        if !ordinary(p) {
            if !(p.component_type == UINT
                && p.mask == 1
                && ((p.system_value_type == 6 && p.matches("SV_VertexID", 0))
                    || (p.system_value_type == 8 && p.matches("SV_InstanceID", 0))))
            {
                limits.decline(format!("vertex system input {p:?}"));
            }
            continue;
        }
        let name = format!("{}{}", p.semantic_name, p.semantic_index);
        let e = layout
            .iter()
            .find(|e| p.matches(&e.semantic_name, e.semantic_index))
            .ok_or_else(|| format!("missing IA element {name}"))?;
        if component(e.format) != Some(p.component_type)
            || p.mask != (1 << info(e.format).channels) - 1
        {
            limits.decline(format!(
                "vertex format {} requires conversion for {p:?}",
                info(e.format).name
            ));
        }
        bindings.push((name, e.clone()));
    }
    let first = dxil_metal::runtime::STAGE_IN_ATTRIBUTE_START_INDEX as usize;
    if bindings.len() > MAX_VERTEX_ATTRIBUTES - first {
        limits.decline("too many Metal stage-in attributes");
    }
    Ok(bindings)
}

#[derive(Default)]
struct Targets {
    colors: u8,
    integers: u8,
}

fn fragment_outputs(
    d: &GraphicsDesc<'_>,
    outputs: &[Param<'_>],
    limits: &mut Limits,
) -> Result<Targets, String> {
    let mut targets = Targets::default();
    for p in outputs {
        if p.matches("SV_Depth", 0)
            && matches!(p.system_value_type, 0 | 65)
            && p.component_type == FLOAT
            && p.mask == 1
            && d.dsv_format != 0
        {
            continue;
        }
        if !p.semantic_name.eq_ignore_ascii_case("SV_Target") {
            limits.decline(format!("fragment output {p:?}"));
            continue;
        }
        if !matches!(p.system_value_type, 0 | 64)
            || p.semantic_index >= MAX_RENDER_TARGETS as u32
            || p.register != p.semantic_index
        {
            return Err(format!("invalid fragment output {p:?}"));
        }
        let format = d.rtv_formats.get(p.semantic_index as usize).copied().unwrap_or(0);
        if format == 0 {
            limits.decline(format!("unbound SV_Target{}", p.semantic_index));
        } else if component(format) != Some(p.component_type) {
            return Err(format!("incompatible render target {format} for {p:?}"));
        }
        targets.colors |= 1 << p.semantic_index;
        if p.component_type != FLOAT {
            targets.integers |= 1 << p.semantic_index;
        }
    }
    Ok(targets)
}

fn portable_state(
    d: &GraphicsDesc<'_>,
    blend: &BlendState,
    limits: &mut Limits,
) -> Result<(), String> {
    if d.topology_type > 3
        || d.strip_cut > 2
        || d.sample_count == 0
        || !matches!(d.dsv_format, 0 | 20 | 40 | 45 | 55)
    {
        return Err("invalid topology, strip cut, sample count or depth/stencil format".into());
    }
    if !matches!(d.topology_type, 2 | 3) {
        limits.decline(format!("primitive topology {}", d.topology_type));
    }
    let mask = super::prepare::full_sample_mask(d.sample_count);
    if d.sample_mask & mask != mask {
        limits.decline("partial sample mask");
    }
    if blend.alpha_to_coverage || blend.dual_source || !blend.unsupported_logic_ops.is_empty() {
        limits.decline("alpha-to-coverage, dual-source blending or logic operation");
    }
    if !blend.invalid.is_empty() {
        return Err(format!("invalid blend factors {:?}", blend.invalid.as_slice()));
    }
    for (i, &format) in d.rtv_formats.iter().enumerate() {
        let rt = &d.blend.RenderTarget[if d.blend.IndependentBlendEnable == 0 { 0 } else { i }];
        if rt.BlendEnable != 0 && rt.LogicOpEnable != 0 {
            return Err(format!("simultaneous blend and logic operation on render target {i}"));
        }
        if format != 0 && rt.BlendEnable != 0 && !blend.attachments[i].enabled {
            limits.decline(format!("unsupported blend on render target {i}"));
        }
    }
    Ok(())
}

pub(super) struct Contract {
    producer: ShaderProducer,
    inputs: Vec<(String, InputElement)>,
    targets: Option<Targets>,
}

pub(super) fn inspect(
    d: &GraphicsDesc<'_>,
    blend: &BlendState,
) -> Result<Contract, NativeGraphicsError> {
    let mut limits = Limits::default();
    let contract = inspect_stages(d, blend, &mut limits).map_err(NativeGraphicsError::Invalid)?;
    match limits.0 {
        Some(reason) => Err(NativeGraphicsError::Unsupported(reason)),
        None => Ok(contract),
    }
}

fn inspect_stages(
    d: &GraphicsDesc<'_>,
    blend: &BlendState,
    limits: &mut Limits,
) -> Result<Contract, String> {
    portable_state(d, blend, limits)?;
    let vs = stage(d.vs, ProgramKind::Vertex, limits)?;
    let inputs = vertex_inputs(&d.input_layout, &vs.inputs, limits)?;
    let targets = if let Some(bytes) = d.ps {
        let ps = stage(bytes, ProgramKind::Pixel, limits)?;
        if ps.producer != vs.producer {
            limits.decline("mixed DXIL and DXBC stages");
        }
        validate_link(&vs.outputs, &ps.inputs, limits)?;
        Some(fragment_outputs(d, &ps.outputs, limits)?)
    } else {
        validate_link(&vs.outputs, &[], limits)?;
        None
    };
    Ok(Contract { producer: vs.producer, inputs, targets })
}

fn check_stage(
    shader: &CompiledShader,
    stage: ShaderStage,
    producer: ShaderProducer,
) -> Result<(), String> {
    let r = &shader.reflection;
    if shader.producer != producer {
        return Err(format!(
            "incompatible {stage:?} producer {}, expected {}",
            shader.producer.as_str(),
            producer.as_str()
        ));
    }
    if shader.stage != stage
        || r.stage != stage
        || shader.function_name.is_empty()
        || shader.function_name.contains('\0')
        || shader.function_name != r.function_name
    {
        return Err(format!("inconsistent {stage:?} entry or reflection stage"));
    }
    if !r.json.is_empty() || r.needs_function_constants || !r.function_constants.is_empty() {
        return Err(format!(
            "unexpected MSC reflection or function constants for native {stage:?}"
        ));
    }
    Ok(())
}

pub(super) fn validate(
    d: &GraphicsDesc<'_>,
    contract: Contract,
    vs: &CompiledShader,
    ps: Option<&CompiledShader>,
) -> Result<Vec<Fetch>, String> {
    // These are encoder state, absent from the portable recipe. They must never change
    // producer selection between prewarm and live creation.
    if d.raster.unsupported_conservative
        || d.raster.non_aliased_lines
        || d.raster.forced_sample_count != 0
    {
        return Err("unsupported conservative, wide/AA line or forced-sample rasterization".into());
    }
    if d.depth_stencil.depth_bounds {
        return Err("unsupported depth bounds".into());
    }
    check_stage(vs, ShaderStage::Vertex, contract.producer)?;
    let StageInfo::Vertex { needs_draw_params: false, inputs, .. } = &vs.reflection.info else {
        return Err("native vertex must use built-in draw IDs without MSC draw parameters".into());
    };
    let mut attrs = 0u32;
    let mut fetches = Vec::new();
    for (name, element) in &contract.inputs {
        let attr = inputs
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| format!("missing reflected vertex attribute {name}"))?;
        fetches.push(Fetch::new(attr.attribute_index, element)?);
        let bit = 1u32 << attr.attribute_index;
        if attrs & bit != 0 {
            return Err(format!("duplicate vertex attribute index {}", attr.attribute_index));
        }
        attrs |= bit;
    }
    if fetches.len() != inputs.len() {
        return Err("extra or duplicate reflected vertex inputs".into());
    }
    match (contract.targets, ps) {
        (Some(targets), Some(shader)) => {
            check_stage(shader, ShaderStage::Fragment, contract.producer)?;
            let StageInfo::Fragment { num_render_targets, rt_index_int, .. } =
                shader.reflection.info
            else {
                return Err("fragment shader without fragment reflection".into());
            };
            if num_render_targets != targets.colors.count_ones() as i32
                || rt_index_int != targets.integers
            {
                return Err(format!("fragment reflection does not match color outputs (targets={:#x}, integer={:#x})",
                    targets.colors, targets.integers));
            }
        }
        (None, None) => {}
        _ => return Err("missing or unexpected fragment stage".into()),
    }
    Ok(fetches)
}
