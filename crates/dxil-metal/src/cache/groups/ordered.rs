//! A standalone routed pixel library carries a link requirement even without
//! a PSO. Check the original packed signatures and both native contracts on
//! cold and sealed paths. The caller still owns attachment and draw admission.
use super::*;
use crate::{
    dxbc::Container,
    native::NativeBindings,
    native_dxil::{ORDERED_VERTEX_ENTRY, STANDALONE_ORDERED_FRAGMENT_ENTRY},
    signature::{read_signature, SignatureKind},
    OrderedFragmentInputs, ShaderProducer, StageInfo,
};

fn incompatible() -> Error {
    Error::Unsupported(format!(
        "{STANDALONE_ORDERED_FRAGMENT_ENTRY} requires {ORDERED_VERTEX_ENTRY} with matching raw indices and ordered draw state"
    ))
}

pub(super) fn reject_other_partner(shader: &CompiledShader) -> Result<(), Error> {
    if shader.reflection.info.standalone_ordered_inputs().is_some() {
        return Err(incompatible());
    }
    Ok(())
}

pub(super) fn check(
    vs: &CompileRequest<'_>,
    vertex: &CompiledShader,
    ps: &CompileRequest<'_>,
    pixel: &CompiledShader,
) -> Result<(), Error> {
    let Some(required) = pixel.reflection.info.standalone_ordered_inputs() else {
        return Ok(());
    };
    if !vs.options.native_ordered_routing
        || vertex.producer != ShaderProducer::NativeDxil
        || vertex.stage != ShaderStage::Vertex
        || vertex.reflection.stage != ShaderStage::Vertex
        || vertex.function_name != ORDERED_VERTEX_ENTRY
        || vertex.reflection.function_name != ORDERED_VERTEX_ENTRY
        || !matches!(
            vertex.reflection.info,
            StageInfo::Vertex {
                needs_draw_params: false,
                ..
            }
        )
        || !matches!(vertex.native_bindings, Some(NativeBindings::Dxil(_)))
        || ps.options.native_ordered_routing
        || ps.options.native_fragment.is_some()
        || pixel.function_name != STANDALONE_ORDERED_FRAGMENT_ENTRY
        || pixel.producer != ShaderProducer::NativeDxil
        || !matches!(&pixel.native_bindings, Some(NativeBindings::Dxil(rows)) if rows.iter().any(|r| r.raster_ordered))
    {
        return Err(incompatible());
    }
    // D3D_NAME_RENDER_TARGET_ARRAY_INDEX, VIEWPORT_ARRAY_INDEX and
    // PRIMITIVE_ID. Both signatures were checked against DXIL at import.
    let p = Container::parse(ps.dxil)?;
    let inputs = read_signature(&p, SignatureKind::Input)?;
    let has = |system| inputs.iter().any(|f| f.system_value_type == system);
    let actual = OrderedFragmentInputs {
        layer: has(4),
        viewport: has(5),
        primitive_base: has(7),
    };
    let v = Container::parse(vs.dxil)?;
    let outputs = read_signature(&v, SignatureKind::Output)?;
    if actual != required {
        return Err(incompatible());
    }
    // Match the same original register and lanes as the native renderer.
    // Metal user varyings are named, so Metal alone could link two stages
    // with incompatible D3D packing. Primitive ID and front face are supplied
    // by rasterization. The ordered vertex adds the offset for split draws.
    for input in inputs {
        if matches!(input.system_value_type, 7 | 9) {
            continue;
        }
        if !outputs.iter().any(|output| {
            output.matches(input.semantic_name, input.semantic_index)
                && output.system_value_type == input.system_value_type
                && output.component_type == input.component_type
                && output.register == input.register
                && output.mask == input.mask
                && output.read_write_mask & input.mask == 0
        }) {
            return Err(incompatible());
        }
    }
    Ok(())
}
