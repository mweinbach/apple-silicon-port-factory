//! Portable linkage checks also run when replaying a sealed cache. Only
//! public container tables are needed there, never bitcode import or DXC.
use super::*;
use crate::signature::{read_signature, SignatureKind as Kind, SignatureParameter as Param};
use crate::{CompiledShader, ShaderProducer, StageInfo};
use dxbc::{Container, ProgramKind as Stage};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub inputs: u32,
    pub outputs: u32,
    pub domain: u32,
    pub topology: u32,
    vertex: ShaderProducer,
    hull: ShaderProducer,
    domain_producer: ShaderProducer,
    geometry_producer: Option<ShaderProducer>,
    stride: u32,
    patch_bytes: u32,
    geometry: bool,
    routed: bool,
    raster_fields: usize,
    attributes: Vec<String>,
}

fn producer(c: &Container<'_>) -> ShaderProducer {
    if c.is_sm4_bytecode() {
        ShaderProducer::NativeDxbc
    } else {
        ShaderProducer::NativeDxil
    }
}

fn stage(bytes: &[u8], expected: Stage) -> Result<Container<'_>> {
    let c = Container::parse(bytes).map_err(|e| invalid(e.to_string()))?;
    if c.program().is_none_or(|p| p.kind != expected) {
        return Err(invalid(format!("expected {expected:?} container")));
    }
    Ok(c)
}

fn state(c: &Container<'_>) -> Result<[u32; 4]> {
    if c.is_sm4_bytecode() {
        return crate::native_dxbc::tess::legacy_state(c).map_err(|e| {
            if e.is_unsupported() {
                unsupported(e.to_string())
            } else {
                invalid(e.to_string())
            }
        });
    }
    let p = c
        .part(dxbc::FOURCC_PSV0)
        .ok_or_else(|| unsupported("linked tessellation needs PSV0"))?;
    let size = u32::from_le_bytes(
        p.get(..4)
            .ok_or_else(|| invalid("short PSV0"))?
            .try_into()
            .unwrap(),
    );
    if size < 24 || size as usize + 4 > p.len() {
        return Err(invalid("bad PSV0 runtime size"));
    }
    Ok(std::array::from_fn(|i| {
        u32::from_le_bytes(p[4 + i * 4..8 + i * 4].try_into().unwrap())
    }))
}

fn signature<'a>(c: &Container<'a>, kind: Kind) -> Result<Vec<Param<'a>>> {
    read_signature(c, kind).map_err(|e| invalid(e.to_string()))
}

fn size(fields: &[Param<'_>]) -> Result<u32> {
    let rows = fields
        .iter()
        .map(|p| p.register)
        .max()
        .map_or(0, |n| n.saturating_add(1));
    if rows > 32 {
        return Err(unsupported("unallocated or large tessellation register"));
    }
    Ok(rows * 16)
}

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Packed,
    Geometry,
    Fragment { geometry: bool },
}

fn connect(outputs: &[Param<'_>], inputs: &[Param<'_>], target: Target) -> Result<()> {
    let fragment = matches!(target, Target::Fragment { .. });
    let mut seen_id = false;
    for p in inputs {
        if target != Target::Packed
            && (p.system_value_type == 7 || p.semantic_name.eq_ignore_ascii_case("SV_PrimitiveID"))
        {
            let valid_location = if target == Target::Geometry {
                p.register == u32::MAX && p.mask == 1
            } else {
                p.register < 32 && matches!(p.mask, 1 | 2 | 4 | 8)
            };
            if seen_id
                || !p.matches("SV_PrimitiveID", 0)
                || p.system_value_type != 7
                || p.component_type != 1
                || !valid_location
                || p.stream != 0
                || p.min_precision != 0
            {
                return Err(invalid("invalid tessellation SV_PrimitiveID signature"));
            }
            seen_id = true;
            // The tessellator supplies the patch ID to GS or directly to PS.
            // After GS, only an explicit, matching GS output can supply it.
            if !matches!(target, Target::Fragment { geometry: true }) {
                continue;
            }
            if !outputs.iter().any(|q| q.matches("SV_PrimitiveID", 0)) {
                return Err(invalid(
                    "pixel SV_PrimitiveID after GS requires an explicit GS output",
                ));
            }
        }
        if fragment
            && ((p.matches("SV_IsFrontFace", 0) && p.system_value_type == 9)
                || (p.matches("SV_SampleIndex", 0) && p.system_value_type == 10))
        {
            continue;
        }
        let q = outputs
            .iter()
            .find(|q| q.matches(p.semantic_name, p.semantic_index))
            .ok_or_else(|| {
                invalid(format!(
                    "missing tessellation producer for {}{}",
                    p.semantic_name, p.semantic_index
                ))
            })?;
        if q.component_type != p.component_type
            || q.system_value_type != p.system_value_type
            || q.register != p.register
            || p.mask & !q.mask != 0
            || q.read_write_mask & p.read_write_mask & p.mask != 0
        {
            return Err(invalid(format!(
                "tessellation signature mismatch {q:?} -> {p:?}"
            )));
        }
        if fragment && q.mask != p.mask {
            return Err(unsupported(format!(
                "different raster varying widths for {}{}",
                p.semantic_name, p.semantic_index
            )));
        }
    }
    Ok(())
}

/// Check original packed VS → HS → DS (including constants) → optional GS →
/// raster interfaces. The renderer separately validates IA and output state.
pub fn check_link(
    vs: &[u8],
    hs: &[u8],
    ds: &[u8],
    gs: Option<&[u8]>,
    ps: Option<&[u8]>,
) -> Result<Link> {
    let vs = stage(vs, Stage::Vertex)?;
    let hs = stage(hs, Stage::Hull)?;
    let ds = stage(ds, Stage::Domain)?;
    let [inputs, outputs, domain, topology] = state(&hs)?;
    let [count, _, ds_domain, _] = state(&ds)?;
    if outputs != count
        || domain != ds_domain
        || !(1..=3).contains(&domain)
        || !(1..=32).contains(&inputs)
        || !(1..=32).contains(&outputs)
    {
        return Err(invalid(format!("incompatible tessellation domains or control point counts (HS {inputs}->{outputs} domain {domain}, DS {count} domain {ds_domain})")));
    }
    mesh_entry(topology)?;
    if (domain == 1 && topology > 2) || (domain != 1 && topology == 2) {
        return Err(invalid("incompatible tessellation domain and topology"));
    }
    let points = signature(&hs, Kind::Output)?;
    let patch = signature(&hs, Kind::PatchConstant)?;
    connect(
        &signature(&vs, Kind::Output)?,
        &signature(&hs, Kind::Input)?,
        Target::Packed,
    )?;
    connect(&points, &signature(&ds, Kind::Input)?, Target::Packed)?;
    connect(
        &patch,
        &signature(&ds, Kind::PatchConstant)?,
        Target::Packed,
    )?;
    let mut geometry_producer = None;
    let mut raster = signature(&ds, Kind::Output)?;
    if let Some(bytes) = gs {
        let gs = stage(bytes, Stage::Geometry)?;
        geometry_producer = Some(producer(&gs));
        if state(&gs)?[0] != topology.min(3) {
            return Err(invalid("GS input disagrees with hull topology"));
        }
        connect(&raster, &signature(&gs, Kind::Input)?, Target::Geometry)?;
        raster = signature(&gs, Kind::Output)?;
    }
    if !raster.iter().any(|p| {
        p.matches("SV_Position", 0)
            && p.system_value_type == 1
            && p.component_type == 3
            && p.mask == 15
            && p.read_write_mask & 15 == 0
    }) {
        return Err(unsupported(
            "tessellation raster output requires float4 SV_Position",
        ));
    }
    if let Some(bytes) = ps {
        let ps = stage(bytes, Stage::Pixel)?;
        let inputs = signature(&ps, Kind::Input)?;
        if ps.is_sm4_bytecode() && inputs.iter().any(|p| matches!(p.system_value_type, 4 | 5)) {
            return Err(unsupported(
                "tessellation array indices as legacy pixel inputs",
            ));
        }
        connect(
            &raster,
            &inputs,
            Target::Fragment {
                geometry: gs.is_some(),
            },
        )?;
    }
    Ok(Link {
        inputs,
        outputs,
        domain,
        topology,
        vertex: producer(&vs),
        hull: producer(&hs),
        domain_producer: producer(&ds),
        geometry_producer,
        stride: size(&points)?,
        patch_bytes: size(&patch)?,
        raster_fields: raster.len(),
        geometry: gs.is_some(),
        routed: raster
            .iter()
            .any(|p| matches!(p.system_value_type, 4 | 5)),
        attributes: signature(&vs, Kind::Input)?
            .iter()
            .filter(|p| p.system_value_type == 0)
            .map(|p| format!("{}{}", p.semantic_name, p.semantic_index))
            .collect(),
    })
}

impl Link {
    fn fits_layout(&self, layout: Layout) -> bool {
        if layout == Layout::Full {
            return true;
        }
        !self.geometry
            && matches!(self.topology, 3 | 4)
            && (!layout.dedup() || !self.routed)
            && self.inputs.max(self.outputs) <= layout.max_tpp()
            && self.patch_bytes <= layout.const_rows() * 16
            && self
                .stride
                .checked_mul(self.outputs)
                .is_some_and(|n| n <= layout.rows() * 16)
            && self.raster_fields <= layout.max_fields()
    }

    fn pair_options(layout: Layout) -> (crate::CompileOptions, crate::CompileOptions) {
        let mut hs = stage_options(ShaderStage::Hull);
        let mut ds = stage_options(ShaderStage::Domain);
        if layout != Layout::Full {
            hs.metal_function_name = Some(layout.object().into());
            ds.metal_function_name = Some(layout.domain().into());
        }
        (hs, ds)
    }

    /// The producer stride includes unused rows. Select both names at once
    /// so cache lookup cannot reuse a DS compiled for another payload size.
    pub fn native_pair_options(&self) -> (crate::CompileOptions, crate::CompileOptions) {
        let layout = if self.fits_layout(Layout::Compact) {
            Layout::Compact
        } else {
            Layout::Full
        };
        Self::pair_options(layout)
    }

    /// Select the tightest compact deduplicated triangle layout that fits this
    /// link under `Profile::Compat`, keeping `Full` for GS, routed raster, and
    /// wider patches.
    pub fn native_compat_pair_options(&self) -> (crate::CompileOptions, crate::CompileOptions) {
        let layout = [
            Layout::Compact8x64P8,
            Layout::Compact64x32P4,
            Layout::Compact8x64,
            Layout::Compact64x32,
        ]
        .into_iter()
        .find(|&l| self.fits_layout(l))
        .unwrap_or(Layout::Full);
        Self::pair_options(layout)
    }

    /// Verify cached artifacts before the renderer trusts loop bounds, payload
    /// sizes, thread counts or the names used by Metal static linking.
    pub fn validate(
        &self,
        vs: &CompiledShader,
        hs: &CompiledShader,
        ds: &CompiledShader,
        gs: Option<&CompiledShader>,
    ) -> Result<()> {
        let check = |s: &CompiledShader, stage, expected: ShaderProducer, name: &str| {
            let r = &s.reflection;
            let bindings_ok = match (expected, &s.native_bindings) {
                (ShaderProducer::NativeDxil, Some(crate::native::NativeBindings::Dxil(_))) => true,
                (ShaderProducer::NativeDxbc, Some(crate::native::NativeBindings::Dxbc(_))) => true,
                _ => false,
            };
            if s.producer != expected
                || !bindings_ok
                || s.stage != stage
                || r.stage != stage
                || s.function_name != name
                || r.function_name != name
                || !crate::native_dxil::allows_native_reflection_json(stage, &r.json)
                || r.needs_function_constants
                || !r.function_constants.is_empty()
            {
                return Err(invalid(format!("incompatible linked {stage:?} artifact")));
            }
            Ok(())
        };
        check(vs, ShaderStage::Vertex, self.vertex, VERTEX_ENTRY)?;
        let layout = match Layout::from_object(&hs.function_name) {
            Some(l) if l != Layout::Full => {
                if !self.fits_layout(l) {
                    return Err(invalid("incompatible compact tessellation link"));
                }
                l
            }
            _ => Layout::Full,
        };
        check(hs, ShaderStage::Hull, self.hull, layout.object())?;
        check(ds, ShaderStage::Domain, self.domain_producer, layout.domain())?;
        if gs.is_some() != self.geometry {
            return Err(invalid("missing or unexpected linked geometry stage"));
        }
        let StageInfo::Vertex {
            vertex_output_size_in_bytes: 512,
            needs_draw_params: true,
            inputs,
            ..
        } = &vs.reflection.info
        else {
            return Err(invalid("linked vertex register ABI"));
        };
        if inputs.len() != self.attributes.len()
            || inputs.iter().enumerate().any(|(i, a)| {
                usize::from(a.attribute_index) != i
                    || inputs[..i]
                        .iter()
                        .any(|b| b.name.eq_ignore_ascii_case(&a.name))
                    || !self
                        .attributes
                        .iter()
                        .any(|n| n.eq_ignore_ascii_case(&a.name))
            })
        {
            return Err(invalid("linked vertex input reflection"));
        }
        if !matches!(hs.reflection.info, StageInfo::Hull {
            input_control_point_count, output_control_point_count, tessellator_domain, tessellator_output_primitive,
            tessellator_partitioning:1..=4, tessellation_type_half:false, max_tessellation_factor,
            max_patches_per_object_threadgroup, max_object_threads_per_patch, static_payload_size,
            payload_size_per_patch,output_control_point_size,patch_constants_size,..
        } if input_control_point_count==self.inputs && output_control_point_count==self.outputs
            && tessellator_domain==self.domain && tessellator_output_primitive==self.topology
            && max_patches_per_object_threadgroup==layout.patches()
            && max_object_threads_per_patch==self.inputs.max(self.outputs)
            && static_payload_size==layout.static_bytes()
            && (1.0..=64.0).contains(&max_tessellation_factor) && output_control_point_size==self.stride
            && patch_constants_size==self.patch_bytes && self.stride*self.outputs<=layout.rows()*16 && payload_size_per_patch==layout.bytes())
        {
            return Err(invalid(
                "linked hull reflection disagrees with tessellation ABI",
            ));
        }
        if !matches!(ds.reflection.info, StageInfo::Domain {
            input_control_point_count, tessellator_domain, max_input_prims_per_mesh_threadgroup,
            input_control_point_size,patch_constants_size,tessellation_type_half:false,
        } if input_control_point_count==self.outputs && tessellator_domain==self.domain
            && max_input_prims_per_mesh_threadgroup==layout.width() && input_control_point_size<=self.stride && patch_constants_size<=self.patch_bytes)
        {
            return Err(invalid(
                "linked domain reflection disagrees with tessellation ABI",
            ));
        }
        if let Some(g) = gs {
            check(
                g,
                ShaderStage::Geometry,
                self.geometry_producer.unwrap_or(ShaderProducer::NativeDxil),
                GEOMETRY_ENTRY,
            )?;
            if !matches!(g.reflection.info,StageInfo::Geometry {input_primitive,instance_count:1..=32,max_input_primitives_per_mesh_threadgroup:1,..}
                if input_primitive==self.topology.min(3))
            {
                return Err(invalid(
                    "linked geometry reflection disagrees with tessellation ABI",
                ));
            }
        }
        Ok(())
    }
}
