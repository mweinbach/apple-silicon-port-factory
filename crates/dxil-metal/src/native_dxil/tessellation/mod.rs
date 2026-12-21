//! Checked control-point, patch-constant and domain entry points. The hull
//! and patch functions share declarations, never an SSA value namespace.
//! See the adjacent README for the linked ABI and reproducible GPU tests.
mod codegen;
mod intrinsic;
mod legacy;
mod link;
mod signature;

pub(crate) use legacy::{legacy_domain, legacy_geometry, legacy_hull, legacy_vertex};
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

// Compact compat layouts pair smaller payloads with full-SIMDgroup (32 or 64)
// triangle batches and threadgroup vertex deduplication. `pf_triangles` yields
// at most `width + 3` unique coordinates per contiguous group, so the vertex
// caps below keep generous headroom while staying under the 16 KiB Apple Silicon
// mesh output budget (including worst-case 16 B/field + 16 B/prim + 3 B/prim).
const COMPACT_8X64_OBJECT: &str = "pf_tess_object_c8x64_v1";
const COMPACT_8X64_DOMAIN: &str = "pf_tess_domain_c8x64_v1";
const COMPACT_64X32_OBJECT: &str = "pf_tess_object_c64x32_v1";
const COMPACT_64X32_DOMAIN: &str = "pf_tess_domain_c64x32_v1";
// Multi-patch compact compat layouts pack 8 or 4 patches per 32-thread object
// threadgroup (1 SIMD group) with trimmed `PFConstRegs` and an exclusive
// mesh-group prefix header while keeping max child groups <= GROUPS_PER_OBJECT
// (8 * 128 = 1024, 4 * 256 = 1024) and total payload well under 16 KiB.
const COMPACT_8X64P8_OBJECT: &str = "pf_tess_object_c8x64p8_v1";
const COMPACT_8X64P8_DOMAIN: &str = "pf_tess_domain_c8x64p8_v1";
const COMPACT_64X32P4_OBJECT: &str = "pf_tess_object_c64x32p4_v1";
const COMPACT_64X32P4_DOMAIN: &str = "pf_tess_domain_c64x32p4_v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layout {
    Full,
    Compact,
    Compact8x64,
    Compact64x32,
    Compact8x64P8,
    Compact64x32P4,
}

impl Layout {
    fn from_object(name: &str) -> Option<Self> {
        match name {
            OBJECT_ENTRY => Some(Self::Full),
            COMPACT_OBJECT => Some(Self::Compact),
            COMPACT_8X64_OBJECT => Some(Self::Compact8x64),
            COMPACT_64X32_OBJECT => Some(Self::Compact64x32),
            COMPACT_8X64P8_OBJECT => Some(Self::Compact8x64P8),
            COMPACT_64X32P4_OBJECT => Some(Self::Compact64x32P4),
            _ => None,
        }
    }
    fn from_stage(hull: bool, name: &str) -> Option<Self> {
        if hull {
            Self::from_object(name)
        } else {
            match name {
                DOMAIN_ENTRY => Some(Self::Full),
                COMPACT_DOMAIN => Some(Self::Compact),
                COMPACT_8X64_DOMAIN => Some(Self::Compact8x64),
                COMPACT_64X32_DOMAIN => Some(Self::Compact64x32),
                COMPACT_8X64P8_DOMAIN => Some(Self::Compact8x64P8),
                COMPACT_64X32P4_DOMAIN => Some(Self::Compact64x32P4),
                _ => None,
            }
        }
    }
    fn patches(self) -> u32 {
        match self {
            Self::Compact8x64P8 => 8,
            Self::Compact64x32P4 => 4,
            _ => 1,
        }
    }
    fn max_tpp(self) -> u32 {
        match self {
            Self::Compact8x64P8 => 4,
            Self::Compact64x32P4 => 8,
            _ => 32,
        }
    }
    fn rows(self) -> u32 {
        match self {
            Self::Full => CONTROL_ROWS,
            Self::Compact | Self::Compact8x64 | Self::Compact8x64P8 => COMPACT_ROWS,
            Self::Compact64x32 | Self::Compact64x32P4 => 64,
        }
    }
    fn const_rows(self) -> u32 {
        match self {
            Self::Compact8x64P8 => 8,
            Self::Compact64x32P4 => 16,
            _ => 32,
        }
    }
    fn width(self) -> u32 {
        match self {
            Self::Full => PRIMITIVES_PER_GROUP,
            Self::Compact | Self::Compact64x32 | Self::Compact64x32P4 => 32,
            Self::Compact8x64 | Self::Compact8x64P8 => 64,
        }
    }
    fn max_fields(self) -> usize {
        match self {
            Self::Full => usize::MAX,
            Self::Compact => COMPACT_FIELDS,
            Self::Compact8x64 | Self::Compact8x64P8 => 8,
            Self::Compact64x32 | Self::Compact64x32P4 => 12,
        }
    }
    fn max_verts(self) -> u32 {
        match self {
            Self::Full | Self::Compact => self.width() * 3,
            Self::Compact8x64 | Self::Compact8x64P8 => 96,
            Self::Compact64x32 | Self::Compact64x32P4 => 64,
        }
    }
    fn ht_size(self) -> u32 {
        match self {
            Self::Compact8x64 | Self::Compact8x64P8 => 256,
            _ => 128,
        }
    }
    fn triangles_only(self) -> bool {
        self != Self::Full
    }
    fn dedup(self) -> bool {
        matches!(
            self,
            Self::Compact8x64 | Self::Compact64x32 | Self::Compact8x64P8 | Self::Compact64x32P4
        )
    }
    fn static_bytes(self) -> u32 {
        let p = self.patches();
        if p > 1 {
            // `prefix[p + 1]` padded to 16-byte alignment before `PFTessPatch patch[p]`.
            ((p + 1) * 4).div_ceil(16) * 16
        } else {
            0
        }
    }
    fn bytes(self) -> u32 {
        self.rows() * 16 + self.const_rows() * 16 + 160 + 16
    }
    fn object(self) -> &'static str {
        match self {
            Self::Full => OBJECT_ENTRY,
            Self::Compact => COMPACT_OBJECT,
            Self::Compact8x64 => COMPACT_8X64_OBJECT,
            Self::Compact64x32 => COMPACT_64X32_OBJECT,
            Self::Compact8x64P8 => COMPACT_8X64P8_OBJECT,
            Self::Compact64x32P4 => COMPACT_64X32P4_OBJECT,
        }
    }
    fn domain(self) -> &'static str {
        match self {
            Self::Full => DOMAIN_ENTRY,
            Self::Compact => COMPACT_DOMAIN,
            Self::Compact8x64 => COMPACT_8X64_DOMAIN,
            Self::Compact64x32 => COMPACT_64X32_DOMAIN,
            Self::Compact8x64P8 => COMPACT_8X64P8_DOMAIN,
            Self::Compact64x32P4 => COMPACT_64X32P4_DOMAIN,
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
    let layout =
        Layout::from_stage(hull, name).ok_or_else(|| unsupported("unknown tessellation linkage"))?;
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
    let configure_compat = |ir: &Shader, p: &mut super::bindings::Plan| {
        p.compat = passes.compat;
        p.compat_fast = passes.compat && passes.no_fragment_faults;
        p.rtz_half_pack = passes.rtz_half_pack;
        p.fast_math = passes.compat
            && !ir.disable_optimizations
            && !ir.disable_math_refactoring
            && opts.compatibility_flags & crate::compat::DISABLE_NAN_INF_OPTIMIZATION == 0;
        if p.compat_fast {
            p.function_constants = passes.function_constants;
        }
    };
    configure_compat(&ir, &mut plan);
    super::heap_lod::derive(&ir, &mut plan);
    let t = ir.tessellation.as_ref().unwrap();
    let mut access = Vec::new();
    let mut phi_refinements: Vec<_> = ir.refined.values().cloned().collect();
    let mut resources = plan.locations();
    let (stage, mut msl, info) = if let Some(mut pc) = patch {
        decode::check_profile(&pc, module, c, profile, flags)
            .map_err(|e| e.at("patch constant"))?;
        pc.refined_control_points = !ir.refined.is_empty();
        let (mut pc_plan, changes) =
            super::lower(&mut pc, req, passes, dumps).map_err(|e| e.at("patch constant"))?;
        configure_compat(&pc, &mut pc_plan);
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
    super::inject_spec_constants(&mut msl, &plan, opts.compatibility_flags, false);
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
            json: if plan.compat_fast {
                "{\"compat\":true}".into()
            } else {
                String::new()
            },
        },
    })
}
