//! Optional device check during build or replay. A visible tessellation function, for example,
//! still needs its partners and the renderer's link checks before execution.
use dxil_metal::{CompileOptions, CompiledShader};

#[cfg(feature = "metal")]
use {
    dxil_metal::{InputTopology, ShaderStage},
    objc2::{rc::Retained, runtime::ProtocolObject},
    objc2_foundation::NSString,
    objc2_metal::{
        MTLCreateSystemDefaultDevice, MTLDevice, MTLFunction, MTLFunctionType, MTLLibrary,
    },
};

pub struct Device {
    pub name: String,
    #[cfg(feature = "metal")]
    device: Retained<ProtocolObject<dyn MTLDevice>>,
}

#[cfg(feature = "metal")]
impl Device {
    pub fn open() -> Result<Self, String> {
        let device = MTLCreateSystemDefaultDevice().ok_or("no Metal device for --load")?;
        Ok(Self {
            name: device.name().to_string(),
            device,
        })
    }

    pub fn load(&self, opts: &CompileOptions, s: &CompiledShader) -> Result<&'static str, String> {
        use MTLFunctionType as F;
        use ShaderStage::*;
        let (kind, name) = match s.stage {
            Vertex if !opts.geometry_tessellation_emulation => (F::Vertex, "vertex"),
            Vertex if opts.input_topology == Some(InputTopology::Patch) => (F::Visible, "visible"),
            Vertex | Amplification | Hull => (F::Object, "object"),
            Geometry | Mesh => (F::Mesh, "mesh"),
            Domain => (F::Visible, "visible"),
            Fragment => (F::Fragment, "fragment"),
            Compute => (F::Kernel, "kernel"),
            stage => return Err(format!("unknown native export class for {stage:?}")),
        };
        objc2::rc::autoreleasepool(|_| {
            let library = self
                .device
                .newLibraryWithData_error(&dispatch2::DispatchData::from_bytes(&s.metallib))
                .map_err(|e| format!("Metal rejected library: {e}"))?;
            let f = library
                .newFunctionWithName(&NSString::from_str(&s.function_name))
                .ok_or_else(|| format!("Metal did not expose {:?}", s.function_name))?;
            if f.functionType() != kind {
                return Err(format!(
                    "expected {name} export, found {:?}",
                    f.functionType()
                ));
            }
            Ok(name)
        })
    }
}

#[cfg(not(feature = "metal"))]
impl Device {
    pub fn open() -> Result<Self, String> {
        Err("--load requires the metal feature".into())
    }
    pub fn load(&self, _: &CompileOptions, _: &CompiledShader) -> Result<&'static str, String> {
        Err("--load requires the metal feature".into())
    }
}
