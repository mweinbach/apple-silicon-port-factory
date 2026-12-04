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
    stream, unsupported, verify, Result, Translation,
};
use crate::{CompileRequest, InputTopology, ShaderReflection, ShaderStage, StageInMode, Tristate};
pub(super) use codegen::{append_geometry, vertex};
pub(super) use intrinsic::handles;

/// Object calls this visible vertex function. The ordinary mesh variants
/// call the domain body directly. A linked GS calls its visible export.
pub const VERTEX_ENTRY: &str = "pf_tess_vertex";
pub const OBJECT_ENTRY: &str = "pf_tess_object";
pub const DOMAIN_ENTRY: &str = "pf_tess_domain";
pub const GEOMETRY_ENTRY: &str = "pf_tess_geometry";
/// One group covers eight primitives or one GS invocation. A maximum quad
/// has 8192 triangles. Each object may launch up to 1024 mesh groups.
pub const PRIMITIVES_PER_GROUP: u32 = 8;
pub const GROUPS_PER_OBJECT: u32 = 1024;
pub const MAX_PRIMITIVES: u32 = 2 * 64 * 64;
const _: () = assert!(PRIMITIVES_PER_GROUP * GROUPS_PER_OBJECT >= MAX_PRIMITIVES);
const CONTROL_ROWS: u32 = 960;
pub const PAYLOAD_BYTES: u32 = CONTROL_ROWS * 16 + 512 + 160 + 16;

/// The original requests are also the reference cache ABI. The renderer
/// supplies attachment-specific pixel options separately.
pub fn stage_options(stage: ShaderStage) -> crate::CompileOptions {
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
    if matches!(kind, dxbc::ProgramKind::Hull | dxbc::ProgramKind::Domain) {
        1 << 16 // UAVs at every stage. Reject actual uses with side effects.
    } else {
        0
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
) -> Result<Translation> {
    let hull = profile.kind == dxbc::ProgramKind::Hull;
    let opts = req.options;
    if opts.stage_in_mode != StageInMode::MetalVertexFetch
        || opts
            .input_topology
            .is_some_and(|t| !hull || t != InputTopology::Patch)
        || opts.dual_source_blending == Tristate::ForceEnabled
        || opts.depth_feedback == Tristate::ForceEnabled
        || opts.sample_mask.is_some()
        || opts.int_rt_mask != 0
        || name != if hull { OBJECT_ENTRY } else { DOMAIN_ENTRY }
    {
        return Err(unsupported(format!("linked tessellation options {opts:?}")));
    }
    let md = Metadata::parse(module)?;
    let &[entry, _, _, _, _] = md.node(md.named("dx.entryPoints")?)? else {
        return Err(invalid("bad tessellation entry"));
    };
    let entry = md.value(entry)?;
    let mut reader = decode::Import::module(module)?;
    md.entry(&mut reader.ir, profile, entry)?;
    metadata::check_container(c, &reader.ir)?;
    if req.entry_point.is_some_and(|n| n != reader.ir.entry) {
        return Err(invalid(format!(
            "requested entry differs from {}",
            reader.ir.entry
        )));
    }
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
        let plan = verify::check(&pc, req.root_signature).map_err(|e| e.at("patch constant"))?;
        Some((pc, plan))
    } else {
        if reader.definitions.as_slice() != [entry] {
            return Err(unsupported("additional domain module functions"));
        }
        None
    };
    let ir = reader.read_void(module, entry)?;
    let plan = verify::check(&ir, req.root_signature)?;
    let t = ir.tessellation.as_ref().unwrap();
    let mut access = plan.access.clone();
    let mut resources = plan.locations();
    let (stage, msl, info) = if let Some((pc, pc_plan)) = patch {
        // Each body has independent handles, including any dynamic indices.
        // Keep distinct reads instead of assuming identical access order.
        for a in pc_plan.access.iter().filter(|a| a.read || a.write) {
            if !access.contains(a) {
                access.push(a.clone());
            }
        }
        access.retain(|a| a.read || a.write);
        for loc in pc_plan.locations() {
            if !resources.contains(&loc) {
                resources.push(loc);
            }
        }
        let (msl, info) = t.object(&ir, &plan, &pc, &pc_plan)?;
        (ShaderStage::Hull, msl, info)
    } else {
        let (msl, info) = t.mesh(&ir, &plan)?;
        (ShaderStage::Domain, msl, info)
    };
    Ok(Translation {
        msl,
        access,
        source_entry: ir.entry,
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
