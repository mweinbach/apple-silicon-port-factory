//! Versioned resource requirements carried by a native cache entry. Wire
//! tags are explicit. No compiler, platform layout or source parsing is needed.
use super::{bad, Reader, Writer};
use crate::{
    native::NativeBindings,
    native_dxbc::{self as bc, Location as L, Resource as R, Scalar},
    native_dxil::{self as il, Binding as B, ResourceKind as K},
    DescriptorRangeType, Error, ShaderProducer,
};

fn scalar(s: Scalar) -> u32 {
    match s {
        Scalar::Float => 0,
        Scalar::Int => 1,
        Scalar::Uint => 2,
    }
}

fn read_scalar(n: u32) -> Result<Scalar, Error> {
    match n {
        0 => Ok(Scalar::Float),
        1 => Ok(Scalar::Int),
        2 => Ok(Scalar::Uint),
        _ => Err(bad("binding scalar")),
    }
}

// Locations are common to DXBC and DXIL except for inline linear descriptors.
fn location(w: &mut Writer, b: L) {
    let (tag, offset, index) = match b {
        L::RootDescriptor { offset } => (0, offset, 0),
        L::Constants { offset, words } => (1, offset, words),
        L::Table { offset, index } => (2, offset, index),
        L::StaticSampler { offset, index } => (3, offset, index),
        L::Linear { offset } => (4, offset, 0),
    };
    w.u8(tag).u32(offset).u32(index);
}

fn read_location(r: &mut Reader<'_>) -> Result<L, Error> {
    let (tag, offset, index) = (r.u8()?, r.u32()?, r.u32()?);
    Ok(match tag {
        0 if index == 0 => L::RootDescriptor { offset },
        1 => L::Constants {
            offset,
            words: index,
        },
        2 => L::Table { offset, index },
        3 => L::StaticSampler { offset, index },
        4 if index == 0 => L::Linear { offset },
        _ => return Err(bad("binding location")),
    })
}

pub(super) fn put(w: &mut Writer, bindings: &NativeBindings) {
    match bindings {
        NativeBindings::Dxil(entries) => {
            w.u8(1).u64(entries.len() as u64);
            for e in entries {
                let (kind, param) = match e.kind {
                    K::Texture2d { component } => (2, component),
                    K::Texture3d { component } => (4, component),
                    K::TextureCube { component } => (5, component),
                    K::Texture2dArray { component } => (7, component),
                    K::TextureCubeArray { component } => (9, component),
                    K::TypedBuffer { component } => (10, component),
                    K::Raw => (11, 0),
                    K::Structured { stride } => (12, stride),
                    K::ConstantBuffer { bytes } => (13, bytes),
                    K::Sampler => (14, 0),
                    K::AccelerationStructure => (16, 0),
                };
                w.u32(e.class as u32)
                    .u32(e.space)
                    .u32(e.register)
                    .u8(kind)
                    .u32(param);
                location(
                    w,
                    match e.binding {
                        B::Root { offset } => L::RootDescriptor { offset },
                        B::Constants { offset, words } => L::Constants { offset, words },
                        B::Table { offset, index } => L::Table { offset, index },
                        B::StaticSampler { offset, index } => L::StaticSampler { offset, index },
                    },
                );
                w.u8(e.read as u8
                    | (e.write as u8) << 1
                    | (e.sampled as u8) << 2
                    | (e.texel_load as u8) << 3);
            }
        }
        NativeBindings::Dxbc(entries) => {
            w.u8(2).u64(entries.len() as u64);
            for e in entries {
                let (kind, param) = match e.resource {
                    R::ConstantBuffer { vectors } => (0, vectors),
                    R::RawBuffer => (1, 0),
                    R::StructuredBuffer { stride } => (2, stride),
                    R::TypedBuffer(t) => (3, scalar(t)),
                    R::Texture2D(t) => (4, scalar(t)),
                    R::Texture2DArray(t) => (5, scalar(t)),
                    R::Sampler => (6, 0),
                };
                w.u32(e.class as u32).u32(e.register).u8(kind).u32(param);
                location(w, e.location);
                w.u8(e.read as u8 | (e.write as u8) << 1);
            }
        }
    }
}

fn class(r: &mut Reader<'_>) -> Result<DescriptorRangeType, Error> {
    DescriptorRangeType::from_raw(r.u32()?).ok_or_else(|| bad("binding class"))
}

fn dxil(r: &mut Reader<'_>) -> Result<il::ResourceAccess, Error> {
    let (class, space, register) = (class(r)?, r.u32()?, r.u32()?);
    let kind = match (r.u8()?, r.u32()?) {
        (2, component) => K::Texture2d { component },
        (4, component) => K::Texture3d { component },
        (5, component) => K::TextureCube { component },
        (7, component) => K::Texture2dArray { component },
        (9, component) => K::TextureCubeArray { component },
        (10, component) => K::TypedBuffer { component },
        (11, 0) => K::Raw,
        (12, stride) => K::Structured { stride },
        (13, bytes) => K::ConstantBuffer { bytes },
        (14, 0) => K::Sampler,
        (16, 0) => K::AccelerationStructure,
        _ => return Err(bad("DXIL binding kind")),
    };
    let binding = match read_location(r)? {
        L::RootDescriptor { offset } => B::Root { offset },
        L::Constants { offset, words } => B::Constants { offset, words },
        L::Table { offset, index } => B::Table { offset, index },
        L::StaticSampler { offset, index } => B::StaticSampler { offset, index },
        L::Linear { .. } => return Err(bad("linear DXIL binding")),
    };
    let flags = r.u8()?;
    if flags & !15 != 0 {
        return Err(bad("DXIL access flags"));
    }
    Ok(il::ResourceAccess {
        class,
        space,
        register,
        kind,
        binding,
        read: flags & 1 != 0,
        write: flags & 2 != 0,
        sampled: flags & 4 != 0,
        texel_load: flags & 8 != 0,
    })
}

fn dxbc(r: &mut Reader<'_>) -> Result<bc::Binding, Error> {
    let (class, register) = (class(r)?, r.u32()?);
    let resource = match (r.u8()?, r.u32()?) {
        (0, vectors) => R::ConstantBuffer { vectors },
        (1, 0) => R::RawBuffer,
        (2, stride) => R::StructuredBuffer { stride },
        (3, n) => R::TypedBuffer(read_scalar(n)?),
        (4, n) => R::Texture2D(read_scalar(n)?),
        (5, n) => R::Texture2DArray(read_scalar(n)?),
        (6, 0) => R::Sampler,
        _ => return Err(bad("DXBC binding kind")),
    };
    let location = read_location(r)?;
    let flags = r.u8()?;
    if flags & !3 != 0 {
        return Err(bad("DXBC access flags"));
    }
    Ok(bc::Binding {
        class,
        register,
        resource,
        location,
        read: flags & 1 != 0,
        write: flags & 2 != 0,
    })
}

pub(super) fn get(r: &mut Reader<'_>, producer: ShaderProducer) -> Result<NativeBindings, Error> {
    let tag = r.u8()?;
    let n = usize::try_from(r.u64()?).map_err(|_| bad("binding count"))?;
    let size = match (tag, producer) {
        (1, ShaderProducer::NativeDxil) => 27,
        (2, ShaderProducer::NativeDxbc) => 23,
        _ => return Err(bad("binding producer")),
    };
    if n.checked_mul(size) != Some(r.remaining()) {
        return Err(bad("binding record length"));
    }
    Ok(if tag == 1 {
        NativeBindings::Dxil((0..n).map(|_| dxil(r)).collect::<Result<_, _>>()?)
    } else {
        NativeBindings::Dxbc((0..n).map(|_| dxbc(r)).collect::<Result<_, _>>()?)
    })
}
