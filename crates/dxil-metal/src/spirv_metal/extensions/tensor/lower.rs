//! Replace direct, ranked tensor descriptors with fresh storage block IDs.
//! Keep the original control-flow graph intact. Each lane calls a guarded
//! scalar helper, including for writes (an invalid lane must do no access).

use super::{invalid, spv, unsupported, Error, Format, Tensors, MAX_RANK};
use crate::spirv_metal::MAX_ID_BOUND;
use spirv::{Capability, Decoration as D, Op, StorageClass as Sc, TensorOperands as Flags};
use std::collections::{BTreeMap as Map, BTreeSet as Set};

mod emit;
use emit::{instruction, Builder};

#[derive(Clone, Copy)]
struct Tensor {
    element: u32,
    format: Format,
    rank: u32,
}

#[derive(Default)]
struct Decorations {
    set: Option<u32>,
    binding: Option<u32>,
    no_read: bool,
    no_write: bool,
    other: bool,
}

impl Decorations {
    fn add(&mut self, kind: u32, tail: &[u32]) -> Result<(), Error> {
        match (D::from_u32(kind), tail) {
            (Some(D::DescriptorSet), [n]) if self.set.replace(*n).is_none() => (),
            (Some(D::Binding), [n]) if self.binding.replace(*n).is_none() => (),
            (Some(D::DescriptorSet | D::Binding), _) => {
                return Err(invalid("duplicate or malformed descriptor decoration"))
            }
            (Some(D::NonReadable), []) => self.no_read = true,
            (Some(D::NonWritable), []) => self.no_write = true,
            _ => self.other = true,
        }
        Ok(())
    }
}

#[derive(Default)]
struct Types {
    scalars: Map<u32, Format>,
    arrays: Map<u32, (u32, u32)>,
    values: Map<u32, u32>,
    constants: Map<u32, u32>,
    decorations: Map<u32, Decorations>,
    tensors: Map<u32, Tensor>,
    pointers: Map<u32, u32>,
    variables: Map<u32, u32>,
    loads: Map<u32, u32>,
    void: Option<u32>,
    boolean: Option<u32>,
    uint: Option<u32>,
    // Reuse existing non-aggregate types in the importer module.
    signatures: Map<(Op, Vec<u32>), u32>,
}

impl Types {
    fn ty(&self, id: u32) -> Result<u32, Error> {
        self.values.get(&id).copied().ok_or_else(|| {
            unsupported(format!(
                "tensor operand %{id} has no supported value definition"
            ))
        })
    }

    fn integer(&self, ty: u32) -> Result<bool, Error> {
        match self.scalars.get(&ty) {
            Some(Format::R32Uint) => Ok(false),
            Some(Format::R32Sint) => Ok(true),
            _ => Err(unsupported("tensor index needs a 32-bit integer")),
        }
    }

    fn literal(&self, id: u32) -> Result<u32, Error> {
        self.integer(self.ty(id)?)?;
        self.constants.get(&id).copied().ok_or_else(|| {
            unsupported("tensor rank, array length and query axis require ordinary constants")
        })
    }

    fn array(&self, ty: u32) -> Result<(u32, u32), Error> {
        let &(element, length) = self
            .arrays
            .get(&ty)
            .ok_or_else(|| invalid("expected tensor operand array"))?;
        Ok((element, self.literal(length)?))
    }

    fn collect(words: &[u32]) -> Result<Self, Error> {
        let mut t = Self::default();
        let mut declared = false;
        let mut entries = 0;
        let mut variables = Set::new();
        for (_, op, w) in spv::instructions(words) {
            let Some(op) = op else {
                return Err(unsupported("unknown opcode in tensor shader"));
            };
            let a = &w[1..];
            match (op, a) {
                (Op::Extension, s) if tensor_extension(s) => declared = true,
                (Op::EntryPoint, [0 | 4 | 5, ..]) => entries += 1,
                // Tensor accesses use image memory semantics. Mapping them to
                // storage requires remapping barriers as well, beyond v1.
                (
                    Op::EntryPoint
                    | Op::TypeGraphARM
                    | Op::MemoryBarrier
                    | Op::ControlBarrier
                    | Op::GroupDecorate
                    | Op::GroupMemberDecorate
                    | Op::DecorateId
                    | Op::DecorateString,
                    _,
                ) => return Err(unsupported(format!("{op:?} in tensor shader"))),
                (Op::Decorate, [id, k, rest @ ..]) => {
                    t.decorations.entry(*id).or_default().add(*k, rest)?
                }
                (Op::TypeVoid, [id]) => t.void = Some(*id),
                (Op::TypeBool, [id]) => t.boolean = Some(*id),
                (Op::TypeInt, [id, 32, 0]) => {
                    t.uint = Some(*id);
                    t.scalars.insert(*id, Format::R32Uint);
                }
                (Op::TypeInt, [id, 32, 1]) => {
                    t.scalars.insert(*id, Format::R32Sint);
                }
                (Op::TypeFloat, [id, 32]) => {
                    t.scalars.insert(*id, Format::R32Sfloat);
                }
                (Op::TypeArray, [id, element, n]) => {
                    t.arrays.insert(*id, (*element, *n));
                }
                (Op::Constant, [_, id, v]) => {
                    t.constants.insert(*id, *v);
                }
                (Op::ConstantNull, [_, id]) => {
                    t.constants.insert(*id, 0);
                }
                (Op::TypeTensorARM, [id, element, rank]) => {
                    let rank = t.literal(*rank)?;
                    if !(1..=MAX_RANK).contains(&rank) {
                        return Err(unsupported("tensor rank outside 1..=32"));
                    }
                    let format = *t
                        .scalars
                        .get(element)
                        .ok_or_else(|| unsupported("tensor element needs f32, i32 or u32"))?;
                    t.tensors.insert(
                        *id,
                        Tensor {
                            element: *element,
                            format,
                            rank,
                        },
                    );
                }
                (Op::TypeTensorARM, _) => {
                    return Err(unsupported(
                        "shader tensors need a rank and no static shape",
                    ))
                }
                (Op::TypePointer, [id, sc, ty]) if t.tensors.contains_key(ty) => {
                    if *sc != Sc::UniformConstant as u32 {
                        return Err(unsupported("tensor pointer storage class"));
                    }
                    t.pointers.insert(*id, *ty);
                }
                (Op::TypePointer | Op::TypeFunction, [id, rest @ ..]) => {
                    t.signatures.insert((op, rest.to_vec()), *id);
                }
                (Op::Variable, [ty, id, rest @ ..]) => {
                    variables.insert(*id);
                    if let Some(&tensor) = t.pointers.get(ty) {
                        if rest != [Sc::UniformConstant as u32] {
                            return Err(invalid("tensor variable storage or initializer"));
                        }
                        t.variables.insert(*id, tensor);
                    }
                }
                (Op::Load, [ty, id, rest @ ..]) if t.tensors.contains_key(ty) => {
                    let [var] = rest else {
                        return Err(unsupported("tensor handle load with memory operands"));
                    };
                    if t.variables.get(var) != Some(ty) {
                        return Err(unsupported(
                            "tensor needs a direct, type-matched descriptor load",
                        ));
                    }
                    t.loads.insert(*id, *var);
                }
                _ => (),
            }
            // Only inspect the result-type position of known value producers.
            // A literal or a label numerically equal to an ID is never a type.
            if op.is_constant()
                || matches!(
                    op,
                    Op::Load
                        | Op::TensorReadARM
                        | Op::TensorQuerySizeARM
                        | Op::CopyObject
                        | Op::CompositeConstruct
                        | Op::CompositeInsert
                        | Op::CompositeExtract
                        | Op::Select
                        | Op::Phi
                        | Op::FunctionCall
                        | Op::FunctionParameter
                        | Op::ExtInst
                        | Op::Bitcast
                        | Op::SConvert
                        | Op::UConvert
                        | Op::FConvert
                        | Op::ConvertFToS
                        | Op::ConvertFToU
                        | Op::ConvertSToF
                        | Op::ConvertUToF
                        | Op::FNegate
                        | Op::SNegate
                        | Op::FAdd
                        | Op::FSub
                        | Op::FMul
                        | Op::FDiv
                        | Op::IAdd
                        | Op::ISub
                        | Op::IMul
                        | Op::UDiv
                        | Op::SDiv
                        | Op::UMod
                        | Op::SMod
                        | Op::SRem
                        | Op::BitwiseAnd
                        | Op::BitwiseOr
                        | Op::BitwiseXor
                        | Op::ShiftLeftLogical
                        | Op::ShiftRightLogical
                        | Op::ShiftRightArithmetic
                        | Op::Not
                        | Op::VectorExtractDynamic
                        | Op::Dot
                )
            {
                let [ty, id, ..] = a else {
                    return Err(invalid("truncated value"));
                };
                if *id == 0 || *id >= words[3] || t.values.insert(*id, *ty).is_some() {
                    return Err(invalid("bad tensor module value ID"));
                }
            }
        }
        if !declared || t.variables.is_empty() || entries != 1 {
            return Err(unsupported(
                "expected SPV_ARM_tensors, direct descriptors and a single shader entry",
            ));
        }
        let mut locations = Map::new();
        for id in variables {
            let Some(d) = t.decorations.get(&id) else {
                continue;
            };
            if let (Some(set), Some(binding)) = (d.set, d.binding) {
                if let Some(prev) = locations.insert((set, binding), id) {
                    if t.variables.contains_key(&id) || t.variables.contains_key(&prev) {
                        return Err(unsupported("aliased tensor descriptor binding"));
                    }
                }
            }
        }
        Ok(t)
    }

    fn descriptor(&self, handle: u32) -> Result<(u32, Tensor, &Decorations), Error> {
        let &var = self
            .loads
            .get(&handle)
            .ok_or_else(|| unsupported("tensor descriptor is not a direct load"))?;
        Ok((
            var,
            self.tensors[&self.variables[&var]],
            &self.decorations[&var],
        ))
    }
}

fn tensor_extension(words: &[u32]) -> bool {
    words
        .iter()
        .flat_map(|n| n.to_le_bytes())
        .eq(*b"SPV_ARM_tensors\0")
}

fn replacements(t: &Types, read: bool, ty: u32, operands: &[u32]) -> Result<Option<u32>, Error> {
    let (&mask, tail) = operands.split_first().unwrap_or((&0, &[]));
    // Nontemporal is only an access hint. Visibility and availability are
    // semantic operations and cannot be dropped.
    match (mask & !Flags::NONTEMPORAL_ARM.bits(), tail) {
        (0, []) => Ok(None),
        (m, [id])
            if read
                && m == Flags::OUT_OF_BOUNDS_VALUE_ARM.bits()
                && t.ty(*id)? == ty
                && t.constants.contains_key(id) =>
        {
            Ok(Some(*id))
        }
        _ => Err(unsupported(
            "unsupported tensor operands or non-constant replacement",
        )),
    }
}

fn rewrite_access(t: &Types, b: &mut Builder, op: Op, a: &[u32]) -> Result<(), Error> {
    let (read, ty, result, handle, coords, object, operands) = match (op, a) {
        (Op::TensorQuerySizeARM, [ty, id, handle, dim]) => {
            let (var, tensor, _) = t.descriptor(*handle)?;
            let axis = t.literal(*dim)?;
            if axis >= tensor.rank {
                return Err(invalid("tensor query dimension exceeds rank"));
            }
            t.integer(*ty)?;
            return b.query(var, axis, *ty, *id);
        }
        (Op::TensorReadARM, [ty, id, handle, coords, rest @ ..]) => {
            (true, *ty, *id, *handle, *coords, None, rest)
        }
        (Op::TensorWriteARM, [handle, coords, value, rest @ ..]) => (
            false,
            t.ty(*value)?,
            0,
            *handle,
            *coords,
            Some(*value),
            rest,
        ),
        _ => return Err(invalid("malformed tensor instruction")),
    };
    let (var, tensor, d) = t.descriptor(handle)?;
    if (read && d.no_read) || (!read && d.no_write) {
        return Err(invalid("tensor descriptor access violates decoration"));
    }
    let replacement = replacements(t, read, tensor.element, operands)?;
    let (coord_ty, rank) = t.array(t.ty(coords)?)?;
    let signed = t.integer(coord_ty)?;
    if rank != tensor.rank {
        return Err(invalid("tensor coordinate rank mismatch"));
    }
    let lanes = if ty == tensor.element {
        None
    } else {
        let (el, n) = t.array(ty)?;
        if el != tensor.element || n == 0 {
            return Err(invalid("tensor element or array length mismatch"));
        }
        Some(n)
    };
    b.access(emit::Access {
        var,
        tensor,
        coords,
        coord_ty,
        signed,
        ty,
        result,
        lanes,
        object,
        replacement,
    })
}

pub(super) fn rewrite(words: &[u32]) -> Result<(Vec<u32>, Tensors), Error> {
    let t = Types::collect(words)?;
    let mut b = Builder::new(words[3], &t)?;
    let mut descriptors = Map::new();
    for (&id, &ty) in &t.variables {
        let d = t
            .decorations
            .get(&id)
            .ok_or_else(|| invalid("tensor missing set and binding"))?;
        let (Some(set), Some(binding)) = (d.set, d.binding) else {
            return Err(invalid("tensor missing set or binding"));
        };
        if d.other {
            return Err(unsupported("unsupported tensor descriptor decoration"));
        }
        let tensor = t.tensors[&ty];
        descriptors.insert((set, binding), (id, tensor.rank, tensor.format));
        b.descriptor(id, tensor, set, binding, d.no_write)?;
    }
    let removed = |id: &u32| {
        t.tensors.contains_key(id) || t.pointers.contains_key(id) || t.loads.contains_key(id)
    };
    let mut head = words[..5].to_vec();
    let mut declarations = Vec::new();
    let mut in_types = false;
    let mut in_functions = false;
    for (_, op, w) in spv::instructions(words) {
        let op = op.ok_or_else(|| unsupported("unknown tensor module instruction"))?;
        let a = &w[1..];
        in_types |= op.is_type() || op.is_constant() || op == Op::Variable;
        in_functions |= op == Op::Function;
        let dst = if in_functions {
            &mut b.body
        } else if in_types {
            &mut declarations
        } else {
            &mut head
        };
        match (op, a) {
            (Op::Capability, [n]) if *n == Capability::TensorsARM as u32 => (),
            (Op::Extension, s) if tensor_extension(s) => (),
            (Op::TypeTensorARM, _) => (),
            (Op::TypePointer, [id, ..]) if t.pointers.contains_key(id) => (),
            (Op::Variable, [_, id, ..]) if t.variables.contains_key(id) => (),
            (Op::Load, [_, id, ..]) if t.loads.contains_key(id) => (),
            (Op::Name, [id, ..]) if removed(id) => (),
            (Op::Name, [id, name @ ..]) if t.variables.contains_key(id) => {
                instruction(dst, Op::Name, &[&[b.globals[id]][..], name].concat());
            }
            (Op::Decorate, [id, ..]) if t.variables.contains_key(id) => (),
            (Op::Decorate, [id, ..]) if removed(id) => {
                return Err(unsupported("decorated tensor type, pointer or handle"))
            }
            (Op::EntryPoint, [_, _, tail @ ..]) => {
                let end = tail
                    .iter()
                    .position(|v| v.to_le_bytes().contains(&0))
                    .ok_or_else(|| invalid("unterminated entry"))?;
                let mut entry = a.to_vec();
                for id in &mut entry[3 + end..] {
                    if let Some(replacement) = b.globals.get(id) {
                        *id = *replacement;
                    }
                }
                instruction(dst, op, &entry);
            }
            (Op::TensorReadARM | Op::TensorWriteARM | Op::TensorQuerySizeARM, _)
                if in_functions =>
            {
                rewrite_access(&t, &mut b, op, a)?
            }
            _ => dst.extend_from_slice(w),
        }
    }
    // All unrelated instructions pass through the regular checks and Naga.
    // Removed type, pointer, variable and handle IDs are never reassigned, so
    // an unsupported escape cannot silently become a storage-buffer access.
    Ok((b.finish(head, declarations), Tensors(descriptors)))
}
