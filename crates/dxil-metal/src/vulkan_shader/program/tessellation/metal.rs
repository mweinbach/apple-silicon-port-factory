//! Link only the supplied offline library. The depth-only PSO
//! proves the patch vertex interface without inventing a fragment stage.
use super::*;
use objc2::runtime::ProtocolObject;
use objc2_foundation::NSString;
use objc2_metal::*;

fn configure(desc: &MTLRenderPipelineDescriptor, order: Order, spacing: Spacing) {
    // V1 uses the upper-left Vulkan domain and negates clip Y for Metal's
    // positive-height viewport. Front-face and culling remain draw state.
    desc.setTessellationOutputWindingOrder(match order {
        Order::Cw => MTLWinding::CounterClockwise,
        Order::Ccw => MTLWinding::Clockwise,
    });
    desc.setTessellationFactorScaleEnabled(false);
    desc.setTessellationFactorFormat(MTLTessellationFactorFormat::Half);
    desc.setTessellationFactorStepFunction(MTLTessellationFactorStepFunction::PerPatch);
    // All values are supported for non-indexed triangle/quad patches on
    // the Apple Silicon targets checked by link.
    unsafe {
        desc.setInputPrimitiveTopology(MTLPrimitiveTopologyClass::Triangle);
        desc.setTessellationPartitionMode(match spacing {
            Spacing::Equal => MTLTessellationPartitionMode::Integer,
            Spacing::FractionalEven => MTLTessellationPartitionMode::FractionalEven,
            Spacing::FractionalOdd => MTLTessellationPartitionMode::FractionalOdd,
        });
        desc.setMaxTessellationFactor(MAX_LEVEL);
        desc.setTessellationControlPointIndexType(MTLTessellationControlPointIndexType::None);
    }
}

/// Apply the tessellator state to the caller's actual render descriptor.
/// Supply its vertex function, fragment, attachment formats and sample count.
pub fn configure_render(desc: &MTLRenderPipelineDescriptor, draw: &Draw) {
    configure(desc, draw.order, draw.spacing);
}

pub(super) fn check_device(device: &ProtocolObject<dyn MTLDevice>) -> Result<()> {
    if !device.supportsFamily(MTLGPUFamily::Apple7) {
        return Err(unsupported(
            "tessellation v1 targets Apple Silicon family 7 or later",
        ));
    }
    Ok(())
}

/// Build every declared PSO without a source compiler. A single export only
/// proves that stage. When the companion supplies winding, probe both choices.
/// Use Interface::pair and Interface::draw before submitting any patch list.
pub fn link(
    device: &ProtocolObject<dyn MTLDevice>,
    library: &ProtocolObject<dyn MTLLibrary>,
    functions: &[Function],
    interface: &serde_json::Value,
) -> Result<()> {
    let abi = Interface::parse(interface)?;
    let modes = abi.check()?;
    if abi.functions() != functions {
        return Err(invalid("tessellation function/layout mismatch"));
    }
    if device.registryID() != library.device().registryID() {
        return Err(invalid(
            "tessellation library belongs to a different device",
        ));
    }
    check_device(device)?;
    if modes.domain == Some(Domain::Isoline) {
        return Err(unsupported(
            "Metal 3 fixed-function patch link does not support isoline tessellation",
        ));
    }
    if modes.point_mode {
        return Err(unsupported(
            "Metal 3 fixed-function patch link does not support PointMode tessellation",
        ));
    }
    super::super::check_functions(library, functions)?;
    for f in functions {
        let function = library
            .newFunctionWithName(&NSString::from_str(&f.name))
            .ok_or_else(|| invalid("missing tessellation function"))?;
        if f.kind == FunctionKind::Kernel {
            let pso = device
                .newComputePipelineStateWithFunction_error(&function)
                .map_err(|e| Failure::Compiler(format!("control pipeline: {e}")))?;
            let threads = abi.control.as_ref().unwrap().threads_per_patch as usize;
            if pso.maxTotalThreadsPerThreadgroup() < threads
                || device.maxThreadsPerThreadgroup().width < threads
                || pso.staticThreadgroupMemoryLength() > device.maxThreadgroupMemoryLength()
            {
                return Err(unsupported("control threadgroup exceeds device limits"));
            }
        } else {
            let patch = match modes.domain.unwrap() {
                Domain::Triangle => MTLPatchType::Triangle,
                Domain::Quad => MTLPatchType::Quad,
                Domain::Isoline => unreachable!(),
            };
            if function.patchType() != patch || function.patchControlPointCount() != -1 {
                return Err(invalid("Metal patch type or control point count mismatch"));
            }
            for order in [Order::Cw, Order::Ccw] {
                if modes.order.is_some_and(|o| o != order) {
                    continue;
                }
                let desc = MTLRenderPipelineDescriptor::new();
                desc.setVertexFunction(Some(&function));
                desc.setDepthAttachmentPixelFormat(MTLPixelFormat::Depth32Float);
                configure(&desc, order, modes.effective_spacing());
                device
                    .newRenderPipelineStateWithDescriptor_error(&desc)
                    .map_err(|e| Failure::Compiler(format!("evaluation pipeline: {e}")))?;
            }
        }
    }
    Ok(())
}
