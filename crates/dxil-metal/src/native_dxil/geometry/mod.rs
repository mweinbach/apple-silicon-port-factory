//! Object and mesh adapters for Direct3D geometry. Vertex pulling is also
//! usable by other pre-raster stages. Keep the draw-time input layout out of
//! the stage library key. Both the validation and bytes come from VertexFetch.

mod fetch;

pub use fetch::{VertexFetch, VERTEX_FETCH_MSL};

/// Link pre-raster stages by the physical DXIL signature register and column.
/// Bits, including signed integers and floating point, travel unchanged.
pub const REGISTER_MSL: &str = r#"
#ifndef PF_REGISTERS_DEFINED
#define PF_REGISTERS_DEFINED
struct PFRegisters { uint4 row[32]; };
static_assert(sizeof(PFRegisters) == 512, "pre-raster register ABI");
#endif
"#;

mod codegen;
mod legacy;
mod ordered;
pub(crate) use legacy::legacy;
pub(in crate::native_dxil) use legacy::legacy_body;
pub(in crate::native_dxil) use ordered::vertex as ordered_vertex;
mod stream;
pub(super) use stream::routed;

use super::{
    emit, graphics::Semantic, invalid, ir::*, metadata::Metadata, unsupported, Result, Translation,
};
use crate::{CompileRequest, ShaderReflection, ShaderStage, Tristate};
use std::fmt::Write;

/// Fixed object payload. Six packed vertices cover a triangle with adjacency.
/// The final uint records the draw-local primitive ID, padded to 16 bytes.
pub const PAYLOAD_BYTES: u32 = 6 * 512 + 16;

/// Native object and mesh stage names used by the renderer. Explicit names
/// keep these requests distinct from historical MSC stage requests.
pub const OBJECT_ENTRY: &str = "pf_geometry_object_v3";
pub const MESH_ENTRY: &str = "pf_geometry_mesh";
/// A DXIL pixel shader reading the original GS array indices needs flat
/// copies, since the rasterizer can select a different layer or viewport.
pub const ROUTED_FRAGMENT_ENTRY: &str = "pf_geometry_fragment_indices";

/// The optional assembly pass scans this many indices at a time in object.metal.
/// Ordinary groups have a single thread, including the actual raster draws.
pub const ASSEMBLY_THREADS: usize = 64;

/// Generate the checked inline function pf_run_vertex(root, ia, vertexID,
/// instanceID, baseVertex, firstInstance) returning PFRegisters. Both IDs
/// exclude draw bases. The result is MSL for composition, with no entry point.
/// The reflection function name identifies the inline helper in this mode.
/// This fixed signature rejects direct heaps. Object entries can use them.
pub fn vertex_helper(req: &CompileRequest<'_>) -> Result<Translation> {
    super::translate_as(req, Some(ShaderStage::Vertex))
}

/// Generate pf_run_geometry(root, input, primitiveID, gsInstanceID, output).
/// Pass a pointer to PFRegisters (thread or object_data) and a PFGeometryMesh.
/// Invoke once in a one-thread mesh group. It finalizes the primitive count.
/// The returned MSL can follow vertex_helper's MSL in the same translation unit.
/// This fixed signature rejects direct heaps. Mesh entries can use them.
/// Array routing also needs the draw's layer and viewport limits.
pub fn geometry_helper(req: &CompileRequest<'_>) -> Result<Translation> {
    super::translate_as(req, Some(ShaderStage::Geometry))
}

/// The input signatures have already been verified as system values. Keep
/// their original names and columns, changing only the Metal transport.
pub(super) fn route_fragment(
    ir: &mut Shader,
    opts: &crate::CompileOptions,
) -> Result<crate::CompileOptions> {
    if !forward_indices(ir)? {
        return Err(invalid(
            "geometry index fragment entry requires an array index input",
        ));
    }
    let mut ordinary = opts.clone();
    ordinary.geometry_tessellation_emulation = false;
    Ok(ordinary)
}

pub(super) fn forward_indices(ir: &mut Shader) -> Result<bool> {
    let interface = ir
        .graphics
        .as_mut()
        .ok_or_else(|| invalid("missing pixel signature"))?;
    let mut routed = false;
    for field in &mut interface.inputs {
        if matches!(field.semantic, Semantic::Layer | Semantic::Viewport) {
            if field.interpolation != "flat" {
                return Err(invalid(format!(
                    "{} must use constant pixel interpolation",
                    field.name
                )));
            }
            field.semantic = Semantic::Varying;
            routed = true;
        }
    }
    Ok(routed)
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct State {
    pub input: u32,
    pub max_vertices: u32,
    pub topology: u32,
    pub instances: u32,
}

impl State {
    fn parse_fields(
        input: u32,
        max_vertices: u32,
        streams: u32,
        topology: u32,
        instances: u32,
    ) -> Result<Self> {
        if streams != 1 {
            return Err(unsupported(format!(
                "geometry stream mask {streams:#x}, only raster stream 0 is supported"
            )));
        }
        if !matches!(input, 1..=3 | 6 | 7) {
            return Err(unsupported(format!("geometry input primitive {input}")));
        }
        if !matches!(topology, 1 | 3 | 5) {
            return Err(unsupported(format!("geometry output topology {topology}")));
        }
        if !(1..=32).contains(&instances) || max_vertices == 0 || max_vertices > 1024 {
            return Err(invalid("geometry instance or maximum vertex count"));
        }
        if instances * max_vertices > 1024 {
            return Err(invalid(
                "geometry instances exceed 1024 output vertices per input primitive",
            ));
        }
        if max_vertices > 256 {
            return Err(unsupported(
                "geometry output exceeds the 256 vertex Metal mesh limit",
            ));
        }
        Ok(Self {
            input,
            max_vertices,
            topology,
            instances,
        })
    }

    pub(super) fn parse(md: &Metadata<'_>, ir: &Shader, property: Option<u64>) -> Result<Self> {
        let &[input, max, streams, topology, instances] =
            md.node(property.ok_or_else(|| invalid("missing geometry state"))?)?
        else {
            return Err(invalid("expected five geometry state fields"));
        };
        let u = |id| md.uint(ir, id);
        Self::parse_fields(u(input)?, u(max)?, u(streams)?, u(topology)?, u(instances)?)
    }

    pub(super) fn check_psv(self, p: &[u8], size: u32) -> Result<()> {
        // metadata::check_container checked the length and version prefix.
        let word = |i| u32::from_le_bytes(p[i..i + 4].try_into().unwrap());
        if word(4) != self.input
            || word(8) != self.topology
            || word(12) != 1
            || p[16] != 1
            || (size >= 36 && u32::from(u16::from_le_bytes([p[30], p[31]])) != self.max_vertices)
        {
            return Err(invalid(
                "PSV0 disagrees with geometry state or position output",
            ));
        }
        Ok(())
    }

    fn vertices(self) -> u32 {
        match self.input {
            6 => 4,
            7 => 6,
            n => n,
        }
    }

    pub(super) fn check_vertex(self, ir: &Shader, id: Id) -> Result<()> {
        ir.defined(id)?;
        if !matches!(ir.value(id)?.data, Data::Result) && ir.uint(id)? >= self.vertices() {
            return Err(invalid("geometry vertex axis outside input primitive"));
        }
        Ok(())
    }
}

pub(super) fn check(
    ir: &Shader,
    i: &Inst,
    op: u32,
    signature: impl Fn(&str, Ty, &[Ty]) -> Result<()>,
) -> Result<()> {
    match op {
        97..=99 => {
            signature(
                ["emitStream", "cutStream", "emitThenCutStream"][(op - 97) as usize],
                Ty::Void,
                &[BYTE],
            )?;
            let stream = ir.uint(i.args[0])?;
            if stream != 0 {
                return Err(unsupported(format!("geometry output stream {stream}")));
            }
            Ok(())
        }
        100 => signature("gsInstanceID.i32", UINT, &[]),
        108 => {
            signature("primitiveID.i32", UINT, &[])?;
            if !ir
                .graphics
                .as_ref()
                .unwrap()
                .inputs
                .iter()
                .any(|f| f.semantic == Semantic::PrimitiveId)
            {
                return Err(invalid("primitiveID without SV_PrimitiveID input"));
            }
            Ok(())
        }
        _ => Err(unsupported(format!("geometry opcode {op}"))),
    }
}

pub(super) fn instruction(s: &mut String, ir: &Shader, i: &Inst, op: u32) -> Result<()> {
    let gs = ir
        .geometry
        .ok_or_else(|| invalid("missing geometry state"))?;
    let g = ir.graphics.as_ref().unwrap();
    match op {
        4 | 5 => {
            let (_, f, col) = g.field(ir, &i.args, op == 4)?;
            let lane = f.mask.trailing_zeros() + col;
            let value = emit::value(ir, i.args[3])?;
            if op == 4 {
                let id = i.result.unwrap();
                let ty = emit::msl_type(ir.ty(id)?)?;
                // D3D does not define an out-of-range dynamic vertex. Never
                // allow it to address outside the Metal payload.
                writeln!(
                    s,
                    "v{id} = as_type<{ty}>(pf_input[min({value}, {}u)].row[{}][{lane}]);",
                    gs.vertices() - 1,
                    f.register
                )
                .unwrap();
            } else {
                writeln!(
                    s,
                    "pf_out.row[{}][{lane}] = as_type<uint>({value});",
                    f.register
                )
                .unwrap();
            }
        }
        97..=99 => {
            if op != 98 {
                s.push_str(stream::APPEND);
            }
            if op != 97 {
                s.push_str("pf_stream.strip = 0u;\n");
            }
        }
        100 | 108 => {
            let id = if op == 100 {
                "gsInstanceID"
            } else {
                "primitiveID"
            };
            writeln!(s, "v{} = {id};", i.result.unwrap()).unwrap();
        }
        _ => return Err(unsupported(format!("unverified geometry opcode {op}"))),
    }
    Ok(())
}

/// Standalone helpers have a fixed public signature. A linked caller owns
/// its wrapper and can forward the heaps selected by the checked plan.
pub(super) enum Mode {
    Entry,
    Helper(ShaderStage),
    Linked,
}

pub(super) fn translate(
    req: &CompileRequest<'_>,
    ir: &Shader,
    stage: ShaderStage,
    name: &str,
    mode: Mode,
    mut plan: super::bindings::Plan,
    optimizations: Vec<super::Optimization>,
) -> Result<Translation> {
    if let Mode::Helper(expected) = mode {
        if expected != stage {
            return Err(invalid(format!(
                "requested {expected:?} helper for {stage:?}"
            )));
        }
    }
    let entry = matches!(mode, Mode::Entry);
    let opts = req.options;
    if opts.dual_source_blending == Tristate::ForceEnabled
        || opts.depth_feedback == Tristate::ForceEnabled
        || opts.sample_mask.is_some()
    {
        return Err(unsupported(
            "fragment options on a geometry pipeline pre-raster stage",
        ));
    }
    if entry && stage == ShaderStage::Vertex && name != OBJECT_ENTRY {
        return Err(unsupported(
            "a linked geometry vertex request must select the native object entry",
        ));
    }
    check_repeatable(ir, &plan)?;
    super::heap_lod::derive(ir, &mut plan);
    let heaps = codegen::HeapArgs::new(&plan);
    if matches!(mode, Mode::Helper(_)) && !heaps.is_empty() {
        return Err(unsupported(
            "direct heaps in a standalone geometry pipeline helper",
        ));
    }
    let mut msl = format!(
        "#ifndef PF_DXIL_STAGE_COMMON\n#define PF_DXIL_STAGE_COMMON\n{}\n#endif\n{REGISTER_MSL}",
        emit::preamble_with_fast_math(plan.fast_math)
    );
    let (info, inline_name) = match stage {
        ShaderStage::Vertex => (
            codegen::vertex(&mut msl, ir, &plan, &heaps, false)?,
            "pf_run_vertex",
        ),
        ShaderStage::Geometry => (
            codegen::geometry(&mut msl, ir, &plan, &heaps)?,
            "pf_run_geometry",
        ),
        _ => return Err(invalid("geometry adapter stage")),
    };
    if entry {
        codegen::entry(&mut msl, stage, name, &heaps, &info);
    } else if matches!(mode, Mode::Helper(_)) && routed(&info) {
        return Err(unsupported(
            "geometry array routing needs draw-time layer and viewport limits",
        ));
    }
    super::inject_spec_constants(&mut msl, &plan, opts.compatibility_flags, false);
    Ok(Translation {
        msl,
        group_refinements: vec![],
        fragment_gradients: vec![],
        uav_ordering: Default::default(),
        reflection: ShaderReflection {
            stage,
            function_name: if entry { name } else { inline_name }.into(),
            resources: plan.locations(),
            needs_function_constants: false,
            function_constants: Vec::new(),
            info,
            json: if plan.compat_fast {
                "{\"compat\":true}".into()
            } else {
                String::new()
            },
        },
        optimizations,
        access: plan.access,
        source_entry: ir.entry.clone(),
        phi_refinements: ir.refined.values().cloned().collect(),
    })
}

// Pulling can evaluate a shared strip vertex or the leading vertex again.
// It cannot change memory or depend on the original SIMD grouping.
fn check_repeatable(ir: &Shader, plan: &super::bindings::Plan) -> Result<()> {
    if plan.memory.group_sync || plan.access.iter().any(|a| a.atomic) {
        return Err(unsupported(
            "group synchronization or atomic in a geometry pre-raster stage",
        ));
    }
    if ir
        .resources
        .iter()
        .any(|r| r.class == crate::DescriptorRangeType::Uav)
        || plan
            .access
            .iter()
            .any(|a| a.class == crate::DescriptorRangeType::Uav)
    {
        return Err(unsupported("UAV in a geometry pre-raster stage"));
    }
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if matches!(i.op, Op::Dx { opcode, .. } if matches!(opcode, 78..=80 | 244..=246) || super::wave::is_opcode(opcode))
        {
            return Err(unsupported(
                "atomic, barrier, wave or quad in a geometry pre-raster stage",
            )
            .at(i.loc));
        }
    }
    if super::ray_query::has_scene(ir) {
        return Err(unsupported(
            "inline ray query in a geometry pre-raster stage",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
