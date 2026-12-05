//! Optional device evidence. Loading a library, finding its exports, building
//! every pipeline, and executing a program are four distinct operations.

use super::{check_interface, check_names, ExecutionModel, Failure, Function, FunctionKind};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::{MTLDevice, MTLFunction, MTLFunctionType, MTLLibrary};

pub fn load_library(
    device: &ProtocolObject<dyn MTLDevice>,
    bytes: &[u8],
) -> Result<Retained<ProtocolObject<dyn MTLLibrary>>, Failure> {
    device
        .newLibraryWithData_error(&dispatch2::DispatchData::from_bytes(bytes))
        .map_err(|e| Failure::Compiler(format!("load Metal program: {e}")))
}

pub fn check_functions(
    library: &ProtocolObject<dyn MTLLibrary>,
    functions: &[Function],
) -> Result<(), Failure> {
    check_names(functions)?;
    for f in functions {
        let kind = match f.kind {
            FunctionKind::Vertex => MTLFunctionType::Vertex,
            FunctionKind::Fragment => MTLFunctionType::Fragment,
            FunctionKind::Kernel => MTLFunctionType::Kernel,
            FunctionKind::Object => MTLFunctionType::Object,
            FunctionKind::Mesh => MTLFunctionType::Mesh,
            FunctionKind::Visible => MTLFunctionType::Visible,
            FunctionKind::Intersection => MTLFunctionType::Intersection,
        };
        let loaded = library
            .newFunctionWithName(&NSString::from_str(&f.name))
            .ok_or_else(|| Failure::Compiler(format!("missing Metal function {:?}", f.name)))?;
        if loaded.functionType() != kind {
            return Err(Failure::Compiler(format!(
                "wrong Metal stage for {:?}",
                f.name
            )));
        }
    }
    Ok(())
}

/// Create the pipeline states for this program interface using the exact
/// library supplied by the caller. Pass the model from [super::Group::link_model].
pub fn link(
    device: &ProtocolObject<dyn MTLDevice>,
    library: &ProtocolObject<dyn MTLLibrary>,
    model: Option<ExecutionModel>,
    functions: &[Function],
    interface: &serde_json::Value,
) -> Result<(), Failure> {
    check_functions(library, functions)?;
    check_interface(interface)?;
    match model {
        None => super::tensor::link(device, library, functions, interface),
        Some(
            ExecutionModel::RayGenerationKHR
            | ExecutionModel::MissKHR
            | ExecutionModel::ClosestHitKHR
            | ExecutionModel::AnyHitKHR
            | ExecutionModel::IntersectionKHR
            | ExecutionModel::CallableKHR,
        ) => super::ray::link(device, library, functions, interface),
        Some(ExecutionModel::TaskEXT | ExecutionModel::MeshEXT) => {
            super::mesh::link(device, library, functions, interface)
        }
        Some(ExecutionModel::TessellationControl | ExecutionModel::TessellationEvaluation) => {
            super::tessellation::link(device, library, functions, interface)
        }
        Some(ExecutionModel::Geometry) => {
            super::geometry::link(device, library, functions, interface)
        }
        Some(ExecutionModel::GLCompute) => {
            let [kernel] = functions else {
                return Err(Failure::Invalid("expected one compute kernel".into()));
            };
            if interface["schema"] != "vulkan-stage/v1" || kernel.kind != FunctionKind::Kernel {
                return Err(Failure::Invalid("compute program interface".into()));
            }
            let entry = library
                .newFunctionWithName(&NSString::from_str(&kernel.name))
                .ok_or_else(|| Failure::Compiler(format!("missing kernel {:?}", kernel.name)))?;
            device
                .newComputePipelineStateWithFunction_error(&entry)
                .map_err(|e| Failure::Compiler(format!("link {:?}: {e}", kernel.name)))?;
            Ok(())
        }
        _ => Err(Failure::Unsupported(format!(
            "no complete Metal pipeline for {model:?}"
        ))),
    }
}
