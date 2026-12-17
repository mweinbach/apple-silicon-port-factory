//! Checked control-point, patch-constant and domain entry points. The hull
//! and patch functions share declarations, never an SSA value namespace.
//! See the adjacent README for the linked ABI and reproducible GPU tests.
mod codegen;
mod intrinsic;
mod link;
mod signature;

pub use link::{check_link, Link};

use super::{
    decode, dxbc, geometry,
    graphics::SignatureRow,
    invalid,
    ir::*,
    metadata::{self, Metadata},
    stream, unsupported, Optimization, Passes, Result, Translation,
};
use crate::{CompileRequest, InputTopology, ShaderReflection, ShaderStage, StageInMode, Tristate};
pub(super) use codegen::{adapter, is_adapter};
pub(super) use intrinsic::handles;

/// Object calls this visible vertex function. The ordinary mesh variants
/// call the domain body directly. A linked GS calls its visible export.
pub const VERTEX_ENTRY: &str = "pf_tess_vertex_v2";
pub const OBJECT_ENTRY: &str = "pf_tess_object_v2";
pub const DOMAIN_ENTRY: &str = "pf_tess_domain_v3";
pub const GEOMETRY_ENTRY: &str = "pf_tess_geometry_v3";
/// One group covers eight primitives or one GS invocation. A maximum quad
/// has 8192 triangles. Each object may launch up to 1024 mesh groups.
pub const PRIMITIVES_PER_GROUP: u32 = 8;
pub const GROUPS_PER_OBJECT: u32 = 1024;
pub const MAX_PRIMITIVES: u32 = 2 * 64 * 64;
const _: () = assert!(PRIMITIVES_PER_GROUP * GROUPS_PER_OBJECT >= MAX_PRIMITIVES);
const CONTROL_ROWS: u32 = 960;
pub const PAYLOAD_BYTES: u32 = CONTROL_ROWS * 16 + 512 + 160 + 16;

// A compact group handles at most 96 vertices. Restrict it to four
// output fields per vertex and direct rasterization. GS uses the full ABI.
const COMPACT_OBJECT: &str = "pf_tess_object_c8x32_v1";
const COMPACT_DOMAIN: &str = "pf_tess_domain_c8x32_v1";
const COMPACT_ROWS: u32 = 8;
const COMPACT_FIELDS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layout {
    Full,
    Compact,
}

impl Layout {
    fn rows(self) -> u32 {
        match self {
            Self::Full => CONTROL_ROWS,
            Self::Compact => COMPACT_ROWS,
        }
    }
    fn width(self) -> u32 {
        match self {
            Self::Full => PRIMITIVES_PER_GROUP,
            Self::Compact => 32,
        }
    }
    fn bytes(self) -> u32 {
        PAYLOAD_BYTES - (CONTROL_ROWS - self.rows()) * 16
    }
    fn object(self) -> &'static str {
        match self {
            Self::Full => OBJECT_ENTRY,
            Self::Compact => COMPACT_OBJECT,
        }
    }
    fn domain(self) -> &'static str {
        match self {
            Self::Full => DOMAIN_ENTRY,
            Self::Compact => COMPACT_DOMAIN,
        }
    }
}

/// Historical reference cache requests. The renderer supplies the pixel
/// options, which depend on render state, separately.
pub fn reference_options(stage: ShaderStage) -> crate::CompileOptions {
    let mut options = crate::CompileOptions::default();
    options.geometry_tessellation_emulation = matches!(
        stage,
        ShaderStage::Vertex | ShaderStage::Hull | ShaderStage::Domain | ShaderStage::Geometry
    );
    if matches!(stage, ShaderStage::Vertex | ShaderStage::Hull) {
        options.input_topology = Some(InputTopology::Patch);
    }
    if stage == ShaderStage::Vertex {
        options.stage_in_mode = StageInMode::SeparateFunction;
    }
    options
}

/// Exact linked native requests. Distinct entry names also separate their
/// manifests from reference requests made with the same source.
pub fn stage_options(stage: ShaderStage) -> crate::CompileOptions {
    let mut opts = reference_options(stage);
    opts.metal_function_name = Some(
        match stage {
            ShaderStage::Vertex => VERTEX_ENTRY,
            ShaderStage::Hull => OBJECT_ENTRY,
            ShaderStage::Domain => DOMAIN_ENTRY,
            ShaderStage::Geometry => GEOMETRY_ENTRY,
            _ => return opts,
        }
        .into(),
    );
    opts
}

/// Select one of the domain library's raster entries using HS reflection.
/// The D3D topology values distinguish both triangle windings in the pattern.
pub fn mesh_entry(topology: u32) -> Result<&'static str> {
    match topology {
        1 => Ok("pf_tess_points"),
        2 => Ok("pf_tess_lines"),
        3 | 4 => Ok("pf_tess_triangles"),
        _ => Err(invalid(format!("tessellator output topology {topology}"))),
    }
}

pub(super) fn shader_flags(kind: dxbc::ProgramKind) -> u64 {
    const UAV_ALL_STAGES: u64 = 1 << 16;
    const VIEWPORT_OR_LAYER: u64 = 1 << 9;
    match kind {
        dxbc::ProgramKind::Hull => UAV_ALL_STAGES,
        dxbc::ProgramKind::Domain => UAV_ALL_STAGES | VIEWPORT_OR_LAYER,
        _ => 0,
    }
}

#[derive(Clone, Copy, Debug)]
struct Hull {
    patch: Id,
    outputs: u32,
    partition: u32,
    topology: u32,
    limit: f32,
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Hull(Hull),
    Patch(Hull),
    Domain,
}

#[derive(Clone, Debug)]
pub(super) struct Interface {
    phase: Phase,
    domain: u32,
    inputs: u32,
    input: Vec<SignatureRow>,
    output: Vec<SignatureRow>,
    patch: Vec<SignatureRow>,
}

impl Interface {
    pub(super) fn visibility(&self) -> u32 {
        if matches!(self.phase, Phase::Domain) {
            3
        } else {
            2
        }
    }
}

pub(super) fn translate(
    req: &CompileRequest<'_>,
    module: &stream::Block,
    c: &dxbc::Container<'_>,
    profile: dxbc::ProgramInfo,
    name: &str,
    passes: Passes,
    mut dumps: Option<&mut (String, String)>,
) -> Result<Translation> {
    let hull = profile.kind == dxbc::ProgramKind::Hull;
    let opts = req.options;
    let layout = match (hull, name) {
        (true, COMPACT_OBJECT) | (false, COMPACT_DOMAIN) => Layout::Compact,
        (true, OBJECT_ENTRY) | (false, DOMAIN_ENTRY) => Layout::Full,
        _ => return Err(unsupported("unknown tessellation linkage")),
    };
    if opts.stage_in_mode != StageInMode::MetalVertexFetch
        || opts
            .input_topology
            .is_some_and(|t| !hull || t != InputTopology::Patch)
        || opts.dual_source_blending == Tristate::ForceEnabled
        || opts.depth_feedback == Tristate::ForceEnabled
        || opts.sample_mask.is_some()
        || opts.int_rt_mask != 0
    {
        return Err(unsupported(format!("linked tessellation options {opts:?}")));
    }
    let md = Metadata::parse(module)?;
    let &[entry, _, _, _, _] = md.node(md.named("dx.entryPoints")?)? else {
        return Err(invalid("bad tessellation entry"));
    };
    let entry = md.value(entry)?;
    let mut reader = decode::Import::module(module)?;
    let flags = md.entry(&mut reader.ir, profile, entry)?;
    metadata::check_container(c, &reader.ir)?;
    let t = reader
        .ir
        .tessellation
        .as_ref()
        .ok_or_else(|| invalid("missing tessellation state"))?;
    let patch = if let Phase::Hull(h) = t.phase {
        if h.patch == entry
            || !reader.definitions.contains(&h.patch)
            || !reader.definitions.contains(&entry)
        {
            return Err(invalid(
                "hull and patch must name distinct defined functions",
            ));
        }
        if reader.definitions.len() != 2 {
            return Err(unsupported("additional hull module functions"));
        }
        let mut pc = decode::Import::module(module)?;
        pc.ir.resources = reader.ir.resources.clone();
        pc.ir.wave = reader.ir.wave;
        pc.ir.disable_optimizations = reader.ir.disable_optimizations;
        pc.ir.tessellation = Some(Interface {
            phase: Phase::Patch(h),
            ..t.clone()
        });
        let Data::Function(label) = &reader.ir.value(h.patch)?.data else {
            return Err(invalid("patch constant is not a function"));
        };
        pc.ir.entry = label.clone();
        let pc = pc
            .read_void(module, h.patch)
            .map_err(|e| e.at("patch constant"))?;
        Some(pc)
    } else {
        if reader.definitions.as_slice() != [entry] {
            return Err(unsupported("additional domain module functions"));
        }
        None
    };
    let mut ir = reader.read_void(module, entry)?;
    decode::check_profile(&ir, module, c, profile, flags)?;
    let (mut plan, mut optimizations) = super::lower(&mut ir, req, passes, dumps.as_deref_mut())?;
    super::heap_lod::derive(&ir, &mut plan);
    let t = ir.tessellation.as_ref().unwrap();
    let mut access = Vec::new();
    let mut phi_refinements: Vec<_> = ir.refined.values().cloned().collect();
    let mut resources = plan.locations();
    let (stage, msl, info) = if let Some(mut pc) = patch {
        decode::check_profile(&pc, module, c, profile, flags)
            .map_err(|e| e.at("patch constant"))?;
        pc.refined_control_points = !ir.refined.is_empty();
        let (mut pc_plan, changes) =
            super::lower(&mut pc, req, passes, dumps).map_err(|e| e.at("patch constant"))?;
        super::heap_lod::derive(&pc, &mut pc_plan);
        phi_refinements.extend(pc.refined.values().cloned());
        optimizations.extend(changes.into_iter().map(|mut change| {
            change.reason = format!("patch constant {}: {}", pc.entry, change.reason);
            change
        }));
        // Each body has independent handles, including any dynamic indices.
        // Keep distinct reads instead of assuming identical access order.
        for body in [&plan, &pc_plan] {
            super::packed_filter::append(
                &mut access,
                body.access
                    .iter()
                    .map(|a| (a.read || a.write).then(|| a.clone())),
            )?;
        }
        for loc in pc_plan.locations() {
            if !resources.contains(&loc) {
                resources.push(loc);
            }
        }
        let (msl, info) = t.object(&ir, &plan, &pc, &pc_plan, layout)?;
        (ShaderStage::Hull, msl, info)
    } else {
        access.clone_from(&plan.access);
        let (msl, info) = t.mesh(&ir, &plan, layout)?;
        (ShaderStage::Domain, msl, info)
    };
    Ok(Translation {
        msl,
        group_refinements: vec![],
        uav_ordering: Default::default(),
        access,
        optimizations,
        fragment_gradients: Vec::new(),
        source_entry: ir.entry,
        phi_refinements,
        reflection: ShaderReflection {
            stage,
            function_name: name.to_owned(),
            resources,
            info,
            needs_function_constants: false,
            function_constants: vec![],
            json: String::new(),
        },
    })
}
