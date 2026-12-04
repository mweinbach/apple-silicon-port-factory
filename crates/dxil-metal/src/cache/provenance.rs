//! Check the stage contract even on in-memory and sealed hits. Reading the
//! original container header needs neither conversion nor tool discovery.
use crate::{
    dxbc::{Container, ProgramKind as P, FOURCC_DXIL},
    native::NativeBindings,
    CompiledShader, Error, ShaderProducer, ShaderStage as S,
};

pub(crate) fn check(bytes: &[u8], shader: &CompiledShader) -> Result<(), Error> {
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
    let c = Container::parse(bytes)?;
    match (&shader.native_bindings, shader.producer) {
        (Some(NativeBindings::Dxil(_)), ShaderProducer::NativeDxil)
            if c.part(FOURCC_DXIL).is_some() =>
        {
            ()
        }
        (Some(NativeBindings::Dxbc(_)), ShaderProducer::NativeDxbc) if c.is_sm4_bytecode() => (),
        _ => return Err(bad()),
    }
    let expected = match c.program().ok_or_else(bad)?.kind {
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
        || r.needs_function_constants
        || !r.function_constants.is_empty()
        || !r.json.is_empty()
        || !shader.metallib.starts_with(b"MTLB")
    {
        return Err(bad());
    }
    Ok(())
}
