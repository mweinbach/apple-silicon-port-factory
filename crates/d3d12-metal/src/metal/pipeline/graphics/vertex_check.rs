//! The extra entry belongs to the original library. Give its device PSO
//! a separate archive key and require it on both eager and lazy ICB paths.
use super::*;
use dxil_metal::{hash::KeyHasher, native::NativeBindings, native_dxil::indexed::draw};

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
) -> Result<Option<Retained<MtlRenderPipeline>>, String> {
    let Some(key) = key(vs, primary) else {
        return Ok(None);
    };
    let desc = MTL4RenderPipelineDescriptor::new();
    let check = draw::vertex_check_name(&vs.function_name);
    desc.setVertexFunctionDescriptor(Some(&function_descriptor(lib, &check)));
    desc.setRasterizationEnabled(false);
    desc.setVertexDescriptor(raster.vertexDescriptor().as_deref());
    desc.setInputPrimitiveTopology(raster.inputPrimitiveTopology());
    unsafe { desc.setRasterSampleCount(raster.rasterSampleCount()) };
    // Keep the descriptor compatible with the containing render pass.
    let from = raster.colorAttachments();
    let to = desc.colorAttachments();
    for i in 0..MAX_RENDER_TARGETS {
        unsafe {
            to.objectAtIndexedSubscript(i)
                .setPixelFormat(from.objectAtIndexedSubscript(i).pixelFormat())
        };
    }
    cache
        .render_pipeline(Some(key), &desc)
        .map(Some)
        .map_err(|e| format!("indexed vertex check {key:032x}: {e}"))
}
