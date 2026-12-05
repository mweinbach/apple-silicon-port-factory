use super::*;
use crate::pso_cache::{ComputePipeline, PipelineCache, PipelineCacheConfig};
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::{MTLArgumentBuffersTier, MTLDevice, MTLFunction, MTLFunctionType, MTLLibrary};

/// Resolve the interface-specific export in the supplied offline library and
/// build its real Metal 4 compute pipeline. No source compiler or archive hit.
pub fn pipeline(
    device: &ProtocolObject<dyn MTLDevice>,
    library: &ProtocolObject<dyn MTLLibrary>,
    functions: &[Function],
    interface: &serde_json::Value,
) -> Result<ComputePipeline> {
    let plan = Interface::decode(interface, functions)?;
    ensure(
        library.device().registryID() == device.registryID(),
        "library belongs to another Metal device",
    )?;
    if device.argumentBuffersSupport() != MTLArgumentBuffersTier::Tier2
        || (plan.bindings.iter().any(|b| b.kind == Kind::Scene) && !device.supportsRaytracing())
    {
        return Err(unsupported(
            "requires Tier 2 argument buffers and ray tracing for traversal",
        ));
    }
    let kernel = library
        .newFunctionWithName(&NSString::from_str(&functions[0].name))
        .ok_or_else(|| invalid("library is missing the exact ray export"))?;
    ensure(
        kernel.functionType() == MTLFunctionType::Kernel,
        "ray export is not a compute kernel",
    )?;
    let cache = PipelineCache::open(
        device,
        &PipelineCacheConfig {
            dir: None,
            max_archives: 0,
            flush_on_drop: false,
        },
    )
    .map_err(|e| Failure::Compiler(e.to_string()))?;
    cache
        .compute_pipeline_from_function(None, library, &functions[0].name)
        .map_err(|e| Failure::Compiler(e.to_string()))
}

pub fn link(
    device: &ProtocolObject<dyn MTLDevice>,
    library: &ProtocolObject<dyn MTLLibrary>,
    functions: &[Function],
    interface: &serde_json::Value,
) -> Result<()> {
    pipeline(device, library, functions, interface).map(drop)
}
