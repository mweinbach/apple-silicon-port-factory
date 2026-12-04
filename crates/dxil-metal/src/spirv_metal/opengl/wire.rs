//! Versioned by the OpenGL tag in the common native binding payload.
use super::*;
use crate::wire::{Reader, Writer};

fn flag(r: &mut Reader<'_>) -> Result<bool, Error> {
    match r.u8()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(invalid("bad metadata flag")),
    }
}
fn optional(r: &mut Reader<'_>) -> Result<Option<u32>, Error> {
    flag(r)?.then(|| r.u32()).transpose()
}
fn list<T>(
    r: &mut Reader<'_>,
    max: u32,
    mut read: impl FnMut(&mut Reader<'_>) -> Result<T, Error>,
) -> Result<Vec<T>, Error> {
    let count = r.u32()?;
    if count > max {
        return Err(invalid("metadata count exceeds limit"));
    }
    (0..count).map(|_| read(r)).collect()
}
fn var(r: &mut Reader<'_>) -> Result<Variable, Error> {
    Ok(Variable {
        name: r.string()?,
        location: r.u32()?,
        explicit: flag(r)?,
        lanes: r.u8()?,
        noperspective: flag(r)?,
    })
}

impl StageMetadata {
    pub(crate) fn encode(&self, w: &mut Writer) {
        w.bool(self.build.is_some());
        if let Some(b) = &self.build {
            w.str(&b.namespace)
                .str(&b.compiler)
                .u128(b.tools_hash)
                .str(&b.target)
                .u128(b.library_hash);
        }
        w.u128(self.original_hash).bool(self.optimize);
        for vars in [&self.inputs, &self.outputs] {
            w.u32(vars.len() as u32);
            for v in vars {
                w.str(&v.name)
                    .u32(v.location)
                    .bool(v.explicit)
                    .u8(v.lanes)
                    .bool(v.noperspective);
            }
        }
        w.u32(self.uniforms.len() as u32);
        for u in &self.uniforms {
            let v = &u.uniform;
            w.str(&v.name)
                .u8(v.ty as u8)
                .opt_u32(v.location)
                .u32(v.unit)
                .u8(u.slot)
                .opt_u32(u.sampler.map(u32::from));
        }
        w.u32(self.blocks.len() as u32);
        for b in &self.blocks {
            w.str(&b.name)
                .u128(b.layout_hash)
                .bool(b.storage)
                .u32(b.binding)
                .u8(b.slot)
                .u32(b.min_bytes)
                .bool(b.writable)
                .opt_u32(b.size_index);
        }
        w.u32(self.sizes_words).u32(self.threadgroup.len() as u32);
        for &(i, n) in &self.threadgroup {
            w.u8(i).u32(n);
        }
    }

    pub(crate) fn decode(r: &mut Reader<'_>) -> Result<Self, Error> {
        use UniformType::*;
        Ok(Self {
            build: if flag(r)? {
                Some(Build {
                    namespace: r.string()?,
                    compiler: r.string()?,
                    tools_hash: r.u128()?,
                    target: r.string()?,
                    library_hash: r.u128()?,
                })
            } else {
                None
            },
            original_hash: r.u128()?,
            optimize: flag(r)?,
            inputs: list(r, MAX_ATTRIBUTES, var)?,
            outputs: list(r, MAX_ATTRIBUTES, var)?,
            uniforms: list(r, 29 + MAX_TEXTURE_UNITS, |r| {
                let name = r.string()?;
                let ty = match r.u8()? {
                    1 => Float,
                    2 => Vec2,
                    3 => Vec3,
                    4 => Vec4,
                    5 => Int,
                    6 => Uint,
                    7 => Mat4,
                    8 => Sampler2D,
                    _ => return Err(invalid("unknown uniform type")),
                };
                let uniform = Uniform {
                    name,
                    ty,
                    location: optional(r)?,
                    unit: r.u32()?,
                };
                Ok(UniformBinding {
                    uniform,
                    slot: r.u8()?,
                    sampler: optional(r)?
                        .map(u8::try_from)
                        .transpose()
                        .map_err(|_| invalid("sampler index"))?,
                })
            })?,
            blocks: list(r, 29, |r| {
                Ok(Block {
                    name: r.string()?,
                    layout_hash: r.u128()?,
                    storage: flag(r)?,
                    binding: r.u32()?,
                    slot: r.u8()?,
                    min_bytes: r.u32()?,
                    writable: flag(r)?,
                    size_index: optional(r)?,
                })
            })?,
            sizes_words: r.u32()?,
            threadgroup: list(r, 31, |r| Ok((r.u8()?, r.u32()?)))?,
        })
    }
}
