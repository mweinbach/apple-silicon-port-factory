//! Check the original links even when every library was loaded from cache.
//! The object payload uses physical registers. The raster link additionally
//! needs matching Metal user varying widths and names.
use super::*;
use dxil_metal::native_dxil::geometry::{
    VertexFetch, MESH_ENTRY, OBJECT_ENTRY, PAYLOAD_BYTES, ROUTED_FRAGMENT_ENTRY,
};

/// Checked input layout and stage link for a single original geometry group.
pub struct NativeGeometry {
    topology: u32,
    vertex: ShaderProducer,
    geometry: ShaderProducer,
    attributes: Vec<String>,
    fragment: NativeFragment,
    routed_fragment: bool,
    pub(in crate::metal::pipeline::graphics) fetch: Box<VertexFetch>,
}

// Request construction also runs for reference-only groups. Use this only to
// select the optional native entry. Preflight diagnoses malformed signatures.
pub(in crate::metal::pipeline::graphics) fn reads_array_index(bytes: &[u8]) -> bool {
    Container::parse(bytes)
        .and_then(|c| read_signature(&c, SignatureKind::Input))
        .is_ok_and(|inputs| inputs.iter().any(array_index))
}

fn scalar_system(p: &Param<'_>, sv: u32, name: &str) -> bool {
    p.matches(name, 0)
        && p.system_value_type == sv
        && p.component_type == UINT
        && p.mask.count_ones() == 1
}

fn link(
    outputs: &[Param<'_>],
    inputs: &[Param<'_>],
    raster: bool,
    limits: &mut Limits,
) -> Result<(), String> {
    let label = if raster { "GS to PS" } else { "VS to GS" };
    for p in inputs {
        if !raster && p.register == u32::MAX && scalar_system(p, 7, "SV_PrimitiveID") {
            continue;
        }
        if raster
            && (scalar_system(p, 9, "SV_IsFrontFace") || scalar_system(p, 10, "SV_SampleIndex"))
        {
            continue;
        }
        // The GS must supply these primitive attributes explicitly. Metal
        // takes each value from the leading vertex of the emitted primitive.
        let primitive = raster && (array_index(p) || scalar_system(p, 7, "SV_PrimitiveID"));
        if !(ordinary(p) || position(p) || primitive) {
            limits.decline(format!("{label} system input {p:?}"));
            continue;
        }
        let q = outputs
            .iter()
            .find(|q| q.matches(p.semantic_name, p.semantic_index))
            .ok_or_else(|| {
                format!(
                    "{label} missing producer for {}{}",
                    p.semantic_name, p.semantic_index
                )
            })?;
        if q.register >= 32
            || q.register != p.register
            || q.system_value_type != p.system_value_type
            || q.component_type != p.component_type
            || p.mask & !q.mask != 0
            || q.read_write_mask & p.read_write_mask & p.mask != 0
        {
            return Err(format!("{label} signature mismatch {q:?} and {p:?}"));
        }
        if raster && p.mask != q.mask {
            limits.decline(format!(
                "{label} varying width for {}{}",
                p.semantic_name, p.semantic_index
            ));
        }
    }
    Ok(())
}

/// Check original signatures, portable state and vertex layout without loading
/// a compiler. Importers check program instructions. Validate the resulting
/// artifacts (including GS input topology) before using them on cache hits.
pub fn preflight_native_geometry(
    d: &GraphicsDesc<'_>,
    gs: &[u8],
) -> Result<NativeGeometry, NativeGraphicsError> {
    use NativeGraphicsError::{Invalid, Unsupported};
    let mut limits = Limits::default();
    let blend = fragment::portable_blend(&d.blend, &d.rtv_formats, d.sample_count)?;
    fragment::portable_state(
        &d.blend,
        &blend,
        &d.rtv_formats,
        d.dsv_format,
        d.sample_count,
        d.sample_mask,
        &mut limits,
    )
    .map_err(Invalid)?;
    if !(1..=3).contains(&d.topology_type) || d.strip_cut > 2 {
        return Err(Invalid(format!(
            "geometry topology class {} or strip cut {}",
            d.topology_type, d.strip_cut
        )));
    }
    let v = stage(d.vs, ProgramKind::Vertex, &mut limits).map_err(Invalid)?;
    let g = stage(gs, ProgramKind::Geometry, &mut limits).map_err(Invalid)?;
    let p =
        d.ps.map(|b| stage(b, ProgramKind::Pixel, &mut limits))
            .transpose()
            .map_err(Invalid)?;
    link(&v.outputs, &g.inputs, false, &mut limits).map_err(Invalid)?;
    if !g
        .outputs
        .iter()
        .any(|p| position(p) && p.register < 32 && p.read_write_mask & p.mask == 0)
    {
        return Err(Invalid(
            "raster geometry must write float4 SV_Position".into(),
        ));
    }
    if let Some(p) = &p {
        link(&g.outputs, &p.inputs, true, &mut limits).map_err(Invalid)?;
    }
    let routed_fragment = p.as_ref().is_some_and(|p| p.inputs.iter().any(array_index));
    if routed_fragment
        && p.as_ref()
            .is_some_and(|p| p.producer != ShaderProducer::NativeDxil)
    {
        limits.decline("geometry array indices as legacy pixel inputs");
    }
    let fragment = NativeFragment::new(
        p.as_ref(),
        &d.blend,
        &blend,
        &d.rtv_formats,
        d.dsv_format,
        d.sample_count,
        d.sample_mask,
        &mut limits,
    )
    .map_err(Invalid)?;
    fragment.require_unordered(&mut limits);
    let fetch = Box::new(VertexFetch::new(d.vs, &d.input_layout).map_err(|e| {
        if e.is_unsupported() {
            Unsupported(e.to_string())
        } else {
            Invalid(e.to_string())
        }
    })?);
    let attributes = v
        .inputs
        .iter()
        .filter(|i| ordinary(i))
        .map(|i| format!("{}{}", i.semantic_name, i.semantic_index))
        .collect();
    limits.finish(NativeGeometry {
        topology: d.topology_type,
        vertex: v.producer,
        geometry: g.producer,
        attributes,
        fragment,
        routed_fragment,
        fetch,
    })
}

impl NativeGeometry {
    /// Runtime map to append to the vertex buffer descriptors at buffer 6.
    pub fn vertex_fetch(&self) -> &VertexFetch {
        &self.fetch
    }

    /// Verify every producer, entry and reflection contract before linking.
    pub fn validate(
        &self,
        vs: &CompiledShader,
        gs: &CompiledShader,
        ps: Option<&CompiledShader>,
    ) -> Result<(), String> {
        check_stage(vs, ShaderStage::Vertex, self.vertex)?;
        check_stage(gs, ShaderStage::Geometry, self.geometry)?;
        self.fragment.validate(ps)?;
        if self.routed_fragment != ps.is_some_and(|p| p.function_name == ROUTED_FRAGMENT_ENTRY) {
            return Err("incompatible geometry fragment array indices".into());
        }
        if vs.function_name != OBJECT_ENTRY || gs.function_name != MESH_ENTRY {
            return Err("unexpected native geometry entry".into());
        }
        let StageInfo::Vertex {
            vertex_output_size_in_bytes: 512,
            needs_draw_params: true,
            inputs,
            ..
        } = &vs.reflection.info
        else {
            return Err("incompatible native geometry vertex payload".into());
        };
        if inputs.len() != self.attributes.len()
            || inputs.iter().enumerate().any(|(i, f)| {
                usize::from(f.attribute_index) != i
                    || inputs[..i]
                        .iter()
                        .any(|prev| prev.name.eq_ignore_ascii_case(&f.name))
                    || !self
                        .attributes
                        .iter()
                        .any(|n| n.eq_ignore_ascii_case(&f.name))
            })
        {
            return Err("incompatible native geometry vertex inputs".into());
        }
        let StageInfo::Geometry {
            input_primitive,
            max_input_primitives_per_mesh_threadgroup: 1,
            max_payload_size_in_bytes: PAYLOAD_BYTES,
            instance_count: 1..=32,
            is_passthrough: false,
            ..
        } = gs.reflection.info
        else {
            return Err("incompatible native geometry mesh payload or instance count".into());
        };
        let class = match input_primitive {
            1 => 1,
            2 | 6 => 2,
            3 | 7 => 3,
            _ => {
                return Err(format!(
                    "unsupported geometry input primitive {input_primitive}"
                ))
            }
        };
        let topology = self.topology;
        if topology != class {
            return Err(format!("geometry input primitive {input_primitive} conflicts with topology class {topology}"));
        }
        Ok(())
    }
}
