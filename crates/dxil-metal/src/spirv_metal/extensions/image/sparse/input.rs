//! Only immutable, directly loaded UniformConstant descriptors can be
//! reloaded inside an intrinsic. Resolve both forms before the ordinary
//! descriptor splitter assigns its internal sampler bindings.

use std::collections::{BTreeMap, BTreeSet};

use spirv::{Dim, ImageOperands as I, Op, StorageClass};

use super::{instructions, invalid, unsupported, Error, Writer};

#[derive(Default)]
pub(super) struct Types<'a> {
    ints: BTreeMap<u32, bool>,
    floats: BTreeSet<u32>,
    vectors: BTreeMap<(u32, u32), u32>,
    pairs: BTreeMap<u32, (u32, u32)>,
    images: BTreeMap<u32, u32>,
    sampled: BTreeMap<u32, u32>,
    descriptors: BTreeSet<u32>,
    loads: BTreeMap<u32, Load>,
    joins: BTreeMap<u32, (u32, u32, u32)>,
    // MSL takes a compile-time int2 offset with each component in [-8,7].
    offset_components: BTreeMap<u32, u32>,
    offsets: BTreeSet<u32>,
    pub code_types: BTreeMap<u32, u32>,
    pub signatures: BTreeMap<Vec<u32>, u32>,
    pub samples: Vec<(Op, &'a [u32])>,
    pub has_gather: bool,
}

#[derive(Clone, Copy)]
struct Load {
    ty: u32,
    variable: u32,
}

impl Load {
    fn emit(self, ids: &mut Writer, body: &mut Writer) -> Result<u32, Error> {
        let result = ids.id()?;
        body.push(Op::Load, &[self.ty, result, self.variable])?;
        Ok(result)
    }
}

pub(super) struct Sample<'a> {
    pub id: u32,
    pub pair: u32,
    pub code: u32,
    pub signed: bool,
    pub color: u32,
    pub coord: u32,
    pub op: Op,
    pub args: &'a [u32],
    pub parameters: Vec<u32>,
    sampled_ty: u32,
    image: Load,
    sampler: Option<Load>,
}

impl Sample<'_> {
    pub fn descriptor(&self, ids: &mut Writer, body: &mut Writer) -> Result<u32, Error> {
        let image = self.image.emit(ids, body)?;
        let Some(sampler) = self.sampler else {
            return Ok(image);
        };
        let sampler = sampler.emit(ids, body)?;
        let result = ids.id()?;
        body.push(Op::SampledImage, &[self.sampled_ty, result, image, sampler])?;
        Ok(result)
    }
}

impl<'a> Types<'a> {
    pub fn read(words: &'a [u32]) -> Result<Self, Error> {
        let mut t = Self::default();
        for (_, op, w) in instructions(words) {
            let Some(op) = op else { continue };
            match (op, w) {
                (Op::TypeInt, [_, id, 32, sign @ (0 | 1)]) => {
                    t.ints.insert(*id, *sign != 0);
                }
                (Op::TypeFloat, [_, id, 32]) => {
                    t.floats.insert(*id);
                }
                (Op::TypeVector, [_, id, elem, size]) => {
                    t.vectors.insert((*elem, *size), *id);
                }
                (Op::TypeStruct, [_, id, code, value]) => {
                    t.pairs.insert(*id, (*code, *value));
                }
                (Op::TypeFunction, [_, id, params @ ..]) => {
                    t.signatures.insert(params.to_vec(), *id);
                }
                (Op::TypeImage, [_, id, elem, dim, 0 | 2, 0, 0, 1, 0])
                    if *dim == Dim::Dim2D as u32 =>
                {
                    t.images.insert(*id, *elem);
                }
                (Op::TypeSampledImage, [_, id, img]) => {
                    t.sampled.insert(*id, *img);
                }
                (Op::Variable, [_, _, id, class])
                    if *class == StorageClass::UniformConstant as u32 =>
                {
                    t.descriptors.insert(*id);
                }
                (Op::Load, [_, ty, id, var] | [_, ty, id, var, 0])
                    if t.descriptors.contains(var) =>
                {
                    t.loads.insert(
                        *id,
                        Load {
                            ty: *ty,
                            variable: *var,
                        },
                    );
                }
                (Op::SampledImage, [_, ty, id, image, sampler]) => {
                    t.joins.insert(*id, (*ty, *image, *sampler));
                }
                (Op::Constant, [_, ty, id, v])
                    if t.ints.get(ty) == Some(&true) && (-8..=7).contains(&(*v as i32)) =>
                {
                    t.offset_components.insert(*id, *ty);
                }
                (Op::ConstantNull, [_, ty, id]) => {
                    if t.ints.get(ty) == Some(&true) {
                        t.offset_components.insert(*id, *ty);
                    }
                    if t.ints
                        .iter()
                        .any(|(&i, &signed)| signed && t.vectors.get(&(i, 2)) == Some(ty))
                    {
                        t.offsets.insert(*id);
                    }
                }
                (Op::ConstantComposite, [_, ty, id, x, y]) => {
                    if let Some(&i) = t.offset_components.get(x) {
                        if t.offset_components.get(y) == Some(&i)
                            && t.vectors.get(&(i, 2)) == Some(ty)
                        {
                            t.offsets.insert(*id);
                        }
                    }
                }
                (Op::ImageSparseSampleExplicitLod | Op::ImageSparseSampleImplicitLod, _) => {
                    t.samples.push((op, w))
                }
                (Op::ImageSparseTexelsResident, [_, _, _, _]) => {}
                (Op::ImageSparseTexelsResident, _) => {
                    return Err(invalid("malformed residency test"))
                }
                (
                    Op::ImageSparseSampleDrefImplicitLod
                    | Op::ImageSparseSampleDrefExplicitLod
                    | Op::ImageSparseSampleProjImplicitLod
                    | Op::ImageSparseSampleProjExplicitLod
                    | Op::ImageSparseSampleProjDrefImplicitLod
                    | Op::ImageSparseSampleProjDrefExplicitLod
                    | Op::ImageSparseFetch
                    | Op::ImageSparseGather
                    | Op::ImageSparseDrefGather
                    | Op::ImageSparseRead,
                    _,
                ) => {
                    return Err(unsupported(format!(
                        "SPIR-V {op:?} is outside the sparse texture contract"
                    )))
                }
                (Op::ImageGather | Op::ImageDrefGather, _) => t.has_gather = true,
                (
                    Op::Load
                    | Op::CompositeExtract
                    | Op::CopyObject
                    | Op::Phi
                    | Op::Select
                    | Op::FunctionParameter
                    | Op::FunctionCall
                    | Op::Bitcast
                    | Op::BitwiseOr,
                    [_, ty, id, ..],
                ) if t.ints.contains_key(ty) => {
                    t.code_types.insert(*id, *ty);
                }
                _ => {}
            }
        }
        Ok(t)
    }

    pub fn sample(&self, op: Op, w: &'a [u32]) -> Result<Sample<'a>, Error> {
        let [_, pair, id, sampled, coord, args @ ..] = w else {
            return Err(invalid("short sparse sample"));
        };
        let load = |id| {
            self.loads
                .get(&id)
                .copied()
                .ok_or_else(|| unsupported("sparse sampling requires direct descriptor loads"))
        };
        let (sampled_ty, image, sampler) =
            if let Some(&(ty, image, sampler)) = self.joins.get(sampled) {
                (ty, load(image)?, Some(load(sampler)?))
            } else {
                let combined = load(*sampled)?;
                (combined.ty, combined, None)
            };
        let pair_error = || {
            unsupported("sparse result must be {i32 or u32, float4} on a sampled float 2D image")
        };
        let &(code, color) = self.pairs.get(pair).ok_or_else(pair_error)?;
        let signed = *self.ints.get(&code).ok_or_else(pair_error)?;
        let scalar = *self
            .sampled
            .get(&sampled_ty)
            .and_then(|i| self.images.get(i))
            .ok_or_else(pair_error)?;
        if !self.floats.contains(&scalar) || self.vectors.get(&(scalar, 4)) != Some(&color) {
            return Err(pair_error());
        }
        let uv = *self.vectors.get(&(scalar, 2)).ok_or_else(pair_error)?;
        let mask = I::from_bits(args.first().copied().unwrap_or(0))
            .ok_or_else(|| unsupported("unknown sparse image operands"))?;
        let mut parameters = vec![uv];
        let mode = mask - I::CONST_OFFSET;
        let op = match op {
            Op::ImageSparseSampleExplicitLod if mode == I::LOD => {
                parameters.push(scalar);
                Op::ImageSampleExplicitLod
            }
            Op::ImageSparseSampleExplicitLod if mode == I::GRAD => {
                parameters.extend([uv, uv]);
                Op::ImageSampleExplicitLod
            }
            Op::ImageSparseSampleImplicitLod if mode.is_empty() || mode == I::BIAS => {
                if mode == I::BIAS {
                    parameters.push(scalar);
                }
                Op::ImageSampleImplicitLod
            }
            _ => return Err(unsupported(format!("sparse sample operands {mask:?}"))),
        };
        let offset = mask.contains(I::CONST_OFFSET);
        if args.len() != usize::from(!args.is_empty()) + parameters.len() - 1 + usize::from(offset)
        {
            return Err(invalid("wrong number of sparse sample operands"));
        }
        if offset && !self.offsets.contains(&args[args.len() - 1]) {
            return Err(unsupported(
                "sparse ConstOffset requires a literal int2 with components in -8..=7",
            ));
        }
        Ok(Sample {
            id: *id,
            pair: *pair,
            code,
            signed,
            color,
            coord: *coord,
            op,
            args,
            parameters,
            sampled_ty,
            image,
            sampler,
        })
    }
}
