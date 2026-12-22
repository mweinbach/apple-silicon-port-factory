//! Link only the supplied offline library with the Metal 4 compiler. The probe has
//! no fragment stage, so it proves the object and mesh interface alone.
use super::super::metal4;
use super::*;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;

/// Select the evaluation functions of `library` and their threadgroup shapes. The caller
/// supplies the fragment, attachment formats and sample count.
pub fn configure_mesh(
    desc: &MTL4MeshRenderPipelineDescriptor,
    library: &ProtocolObject<dyn MTLLibrary>,
    evaluation: &StageLayout,
) {
    let m = evaluation.meshlets();
    let line = |width: u32| MTLSize {
        width: width as usize,
        height: 1,
        depth: 1,
    };
    desc.setObjectFunctionDescriptor(Some(&metal4::function(
        library,
        &evaluation.object_function().name,
    )));
    desc.setMeshFunctionDescriptor(Some(&metal4::function(
        library,
        &evaluation.mesh_function().name,
    )));
    desc.setMaxTotalThreadgroupsPerMeshGrid(m.per_patch as usize);
    desc.setMaxTotalThreadsPerObjectThreadgroup(1);
    desc.setRequiredThreadsPerObjectThreadgroup(line(1));
    desc.setMaxTotalThreadsPerMeshThreadgroup(m.threads as usize);
    desc.setRequiredThreadsPerMeshThreadgroup(line(m.threads));
}

pub(super) fn check_device(device: &ProtocolObject<dyn MTLDevice>) -> Result<()> {
    if !device.supportsFamily(MTLGPUFamily::Apple7) || !device.supportsFamily(MTLGPUFamily::Metal4)
    {
        return Err(unsupported(
            "tessellation v2 targets Metal 4 on Apple Silicon family 7 or later",
        ));
    }
    Ok(())
}

/// Build every declared PSO without a source compiler. A single export only
/// proves that stage. Winding and spacing are draw state, not pipeline state.
/// Use Interface::pair and Interface::draw before submitting any patch list.
pub fn link(
    device: &ProtocolObject<dyn MTLDevice>,
    library: &ProtocolObject<dyn MTLLibrary>,
    functions: &[Function],
    interface: &serde_json::Value,
) -> Result<()> {
    let abi = Interface::parse(interface)?;
    if abi.functions() != functions {
        return Err(invalid("tessellation function/layout mismatch"));
    }
    if device.registryID() != library.device().registryID() {
        return Err(invalid(
            "tessellation library belongs to a different device",
        ));
    }
    check_device(device)?;
    super::super::check_functions(library, functions)?;
    let compiler = metal4::Compiler::new(device)?;
    if let Some(c) = &abi.control {
        let pso = compiler.compute(library, &c.control_function().name)?;
        let threads = c.threads_per_patch as usize;
        if pso.maxTotalThreadsPerThreadgroup() < threads
            || device.maxThreadsPerThreadgroup().width < threads
            || pso.staticThreadgroupMemoryLength() > device.maxThreadgroupMemoryLength()
        {
            return Err(unsupported("control threadgroup exceeds device limits"));
        }
    }
    if let Some(e) = &abi.evaluation {
        let desc = MTL4MeshRenderPipelineDescriptor::new();
        configure_mesh(&desc, library, e);
        compiler.render(&desc)?;
    }
    Ok(())
}
