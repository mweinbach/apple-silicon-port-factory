//! Check the stage contract even on in-memory and sealed hits. Reading the
//! original container header needs neither conversion nor tool discovery.
use crate::{
    dxbc::{Container, ProgramKind as P, FOURCC_DXIL},
    native::NativeBindings,
    CompiledShader, Error, ShaderProducer, ShaderStage as S,
};

/// Only these header fields participate in the native provenance check.
/// Keep them with the request while the verifier streams the original files.
#[derive(Clone, Copy)]
pub(crate) enum Header {
    Dxil(Option<P>),
    Dxbc(Option<P>),
    Unsupported,
}

impl Header {
    pub(crate) fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let c = Container::parse(bytes)?;
        let kind = c.program().map(|p| p.kind);
        Ok(if c.part(FOURCC_DXIL).is_some() {
            Self::Dxil(kind)
        } else if c.is_sm4_bytecode() {
            Self::Dxbc(kind)
        } else {
            Self::Unsupported
        })
    }

    pub(crate) fn check(self, shader: &CompiledShader) -> Result<(), Error> {
        check_with(|| Ok(self), shader)
    }
}

pub(crate) fn check(bytes: &[u8], shader: &CompiledShader) -> Result<(), Error> {
    check_with(|| Header::parse(bytes), shader)
}

fn check_with(
    read: impl FnOnce() -> Result<Header, Error>,
    shader: &CompiledShader,
) -> Result<(), Error> {
    let bad = || {
        Error::Io(format!(
            "inconsistent Direct3D stage or binding provenance for {:032x} ({})",
            shader.key,
            shader.producer.as_str()
        ))
    };
    match shader.producer {
        ShaderProducer::Msc | ShaderProducer::Unrecorded if shader.native_bindings.is_none() => {
            return Ok(())
        }
        ShaderProducer::NativeDxil | ShaderProducer::NativeDxbc => (),
        _ => return Err(bad()),
    }
    let kind = match (&shader.native_bindings, shader.producer, read()?) {
        (Some(NativeBindings::Dxil(_)), ShaderProducer::NativeDxil, Header::Dxil(kind))
        | (Some(NativeBindings::Dxbc(_)), ShaderProducer::NativeDxbc, Header::Dxbc(kind)) => kind,
        _ => return Err(bad()),
    };
    let expected = match kind.ok_or_else(bad)? {
        P::Vertex => S::Vertex,
        P::Pixel => S::Fragment,
        P::Hull => S::Hull,
        P::Domain => S::Domain,
        P::Geometry => S::Geometry,
        P::Mesh => S::Mesh,
        P::Amplification => S::Amplification,
        P::Compute => S::Compute,
        _ => return Err(bad()),
    };
    let r = &shader.reflection;
    if shader.stage != expected
        || r.stage != expected
        || shader.function_name.is_empty()
        || shader.function_name != r.function_name
        || !crate::native_dxil::allows_native_function_constants(r)
        || !crate::native_dxil::allows_native_reflection_json(shader.stage, &r.json)
        || !shader.metallib.starts_with(b"MTLB")
    {
        return Err(bad());
    }
    Ok(())
}
