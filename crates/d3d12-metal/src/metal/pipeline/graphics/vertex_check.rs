//! The extra entry belongs to the original library. Give its device PSO
//! a separate archive key and require it on both eager and lazy ICB paths.
use super::*;
use dxil_metal::{hash::KeyHasher, native::NativeBindings, native_dxil::indexed::draw};

#[cfg(test)]
mod archive;

pub(crate) enum VertexCheck {
    Legacy(Retained<MtlRenderPipeline>),
    Mesh(Retained<MtlRenderPipeline>),
}

pub(super) fn key(vs: &CompiledShader, primary: u128) -> Option<u128> {
    let Some(NativeBindings::Dxil(rows)) = &vs.native_bindings else {
        return None;
    };
    rows.iter()
        .any(|a| a.indexed_draw == Some(ShaderStage::Vertex))
        .then(|| {
            KeyHasher::new("d3d12-metal indexed vertex check v1")
                .u128(primary)
                .finish()
        })
}

pub(super) fn build(
    cache: &PipelineCache,
    vs: &CompiledShader,
    lib: &MtlLibrary,
    primary: u128,
    raster: &MTL4RenderPipelineDescriptor,
) -> Result<Option<VertexCheck>, String> {
    let Some(key) = key(vs, primary) else {
        return Ok(None);
    };
    let compatible = |to: &MTL4RenderPipelineColorAttachmentDescriptorArray| {
        let from = raster.colorAttachments();
        for i in 0..MAX_RENDER_TARGETS {
            unsafe {
                to.objectAtIndexedSubscript(i)
                    .setPixelFormat(from.objectAtIndexedSubscript(i).pixelFormat())
            };
        }
    };
    let names = lib.functionNames();
    let mesh = draw::vertex_mesh_check_name(&vs.function_name);
    let old = draw::vertex_check_name(&vs.function_name);
    let result = if names.containsObject(&NSString::from_str(&mesh)) {
        let desc = MTL4MeshRenderPipelineDescriptor::new();
        desc.setMeshFunctionDescriptor(Some(&specialized_function_descriptor(lib, &mesh, vs, &[])));
        // Required for a fragmentless companion in a pass with color
        // attachments. The mesh also explicitly emits zero primitives.
        desc.setRasterizationEnabled(false);
        desc.setSupportIndirectCommandBuffers(MTL4IndirectCommandBufferSupportState::Disabled);
        unsafe {
            desc.setMaxTotalThreadsPerMeshThreadgroup(draw::CHECK_THREADS);
            desc.setRasterSampleCount(raster.rasterSampleCount());
        }
        compatible(&desc.colorAttachments());
        cache
            .render_pipeline(Some(key), &desc)
            .map(VertexCheck::Mesh)
    } else if names.containsObject(&NSString::from_str(&old)) {
        // Preserve the original contract for existing offline libraries.
        // A strict archive miss here must still propagate to the caller.
        let desc = MTL4RenderPipelineDescriptor::new();
        desc.setVertexFunctionDescriptor(Some(&specialized_function_descriptor(lib, &old, vs, &[])));
        desc.setRasterizationEnabled(false);
        desc.setVertexDescriptor(raster.vertexDescriptor().as_deref());
        desc.setInputPrimitiveTopology(raster.inputPrimitiveTopology());
        unsafe { desc.setRasterSampleCount(raster.rasterSampleCount()) };
        compatible(&desc.colorAttachments());
        cache
            .render_pipeline(Some(key), &desc)
            .map(VertexCheck::Legacy)
    } else {
        return Err(format!(
            "missing indexed vertex check in {}",
            vs.function_name
        ));
    };
    result
        .map(Some)
        .map_err(|e| format!("indexed vertex check {key:032x}: {e}"))
}
