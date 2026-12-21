//! Check original pointer identities before privatizing IO. Naga infers
//! load and access types from expressions. Its IR cannot subsequently tell
//! us if a declared SPIR-V result type or storage class disagreed.

use super::{invalid, unsupported, Result};
use crate::vulkan_shader::Instruction;
use spirv::{Op, StorageClass as S};
use std::collections::{BTreeMap, BTreeSet};

/// Called after opcode and operand-count admission. The Vulkan validator
/// remains responsible for complete SPIR-V validity, including dominance.
pub(super) fn check(insts: &[Instruction<'_>]) -> Result<()> {
    use Op::*;
    let mut types = BTreeMap::<u32, (Op, &[u32])>::new();
    let mut values = BTreeMap::new();
    let mut constants = BTreeMap::new();
    let labels: BTreeSet<_> = insts
        .iter()
        .filter(|i| i.op == Some(Label))
        .map(|i| i.args()[0])
        .collect();
    let mut function = false;
    for i in insts {
        let op = i.op.ok_or_else(|| invalid("opcode"))?;
        let a = i.args();
        let ty = |id: &u32| {
            types
                .get(id)
                .copied()
                .ok_or_else(|| invalid(format!("unknown type %{id}")))
        };
        let value = |id: &u32| {
            values
                .get(id)
                .copied()
                .ok_or_else(|| invalid(format!("unknown operand %{id}")))
        };
        let pointer = |id: &u32| match ty(id)? {
            (TypePointer, [storage, element]) => Ok((*storage, *element)),
            _ => Err(invalid("expected pointer type")),
        };
        let label = |id: &u32| {
            if labels.contains(id) {
                Ok(())
            } else {
                Err(invalid("missing branch target"))
            }
        };
        match op {
            TypeVoid | TypeBool | TypeInt | TypeFloat | TypeVector | TypeMatrix | TypeArray
            | TypeRuntimeArray | TypeStruct | TypePointer | TypeFunction | TypeImage
            | TypeSampler | TypeSampledImage => {
                types.insert(a[0], (op, &a[1..]));
                continue;
            }
            Constant => {
                constants.insert(a[1], a[2]);
            }
            ConstantComposite => {
                for id in &a[2..] {
                    value(id)?;
                }
            }
            ConstantTrue | ConstantFalse | ConstantNull | SpecConstant | Undef => {}
            Variable => {
                if pointer(&a[0])?.0 != a[2] {
                    return Err(invalid("variable storage class"));
                }
            }
            Function => {
                if ty(&a[0])?.0 != TypeVoid
                    || !matches!(ty(&a[3])?, (TypeFunction, [ret]) if *ret == a[0])
                {
                    return Err(invalid("expected void entry signature"));
                }
                function = true;
                continue;
            }
            Nop | Line | NoLine | Label | EmitVertex | EndPrimitive | Return | FunctionEnd => {
                continue
            }
            _ if !function => continue,
            Branch | SelectionMerge => {
                label(&a[0])?;
                continue;
            }
            LoopMerge => {
                label(&a[0])?;
                label(&a[1])?;
                continue;
            }
            BranchConditional => {
                if ty(&value(&a[0])?)?.0 != TypeBool {
                    return Err(invalid("non-boolean branch"));
                }
                label(&a[1])?;
                label(&a[2])?;
                continue;
            }
            Store => {
                let (storage, element) = pointer(&value(&a[0])?)?;
                if !matches!(
                    S::from_u32(storage),
                    Some(S::Output | S::Function | S::StorageBuffer | S::Uniform)
                ) || element != value(&a[1])?
                {
                    return Err(invalid(
                        "write to read-only storage or mismatched store type",
                    ));
                }
                continue;
            }
            ImageWrite => {
                for id in a.iter().take(3) {
                    value(id)?;
                }
                continue;
            }
            AtomicStore => {
                for id in a.iter().take(4) {
                    value(id)?;
                }
                continue;
            }
            Load => {
                if pointer(&value(&a[2])?)?.1 != a[0] {
                    return Err(invalid("load type"));
                }
            }
            CopyObject => {
                if value(&a[2])? != a[0] {
                    return Err(invalid("copy type"));
                }
            }
            ConvertSToF | ConvertUToF => {
                // These opcodes interpret the input bits by opcode. Naga
                // represents a numeric cast using the operand's signedness.
                let mut operand = ty(&value(&a[2])?)?;
                if let (TypeVector, [element, _]) = operand {
                    operand = ty(element)?;
                }
                if !matches!(operand, (TypeInt, [32, sign]) if *sign == u32::from(op == ConvertSToF))
                {
                    return Err(unsupported(
                        "numeric cast needs explicit signedness bitcast",
                    ));
                }
            }
            AccessChain | InBoundsAccessChain | CompositeExtract => {
                let access = op != CompositeExtract;
                let base = value(&a[2])?;
                let (storage, mut element) = if access { pointer(&base)? } else { (0, base) };
                for index in &a[3..] {
                    if access && ty(&value(index)?)?.0 != TypeInt {
                        return Err(invalid("non-integer index"));
                    }
                    element = match ty(&element)? {
                        (TypeStruct, members) => {
                            let n = if access {
                                *constants
                                    .get(index)
                                    .ok_or_else(|| invalid("struct member index"))?
                            } else {
                                *index
                            };
                            *members
                                .get(n as usize)
                                .ok_or_else(|| invalid("struct member outside type"))?
                        }
                        (TypeArray | TypeRuntimeArray | TypeMatrix | TypeVector, [base, ..]) => {
                            *base
                        }
                        _ => return Err(invalid("indexed non-composite")),
                    };
                }
                let matches = if access {
                    pointer(&a[0])? == (storage, element)
                } else {
                    a[0] == element
                };
                if !matches {
                    return Err(invalid("access result type"));
                }
            }
            _ => {
                let operands = match op {
                    ExtInst => &a[4..],
                    VectorShuffle => &a[2..4],
                    CompositeInsert => &a[2..4],
                    ImageSampleExplicitLod
                    | ImageSampleImplicitLod
                    | ImageFetch
                    | ImageRead => {
                        let base_n = if matches!(op, ImageSampleExplicitLod | ImageSampleImplicitLod)
                        {
                            2
                        } else {
                            2
                        };
                        let end = (2 + base_n).min(a.len());
                        &a[2..end]
                    }
                    _ => &a[2..],
                };
                for id in operands {
                    value(id)?;
                }
            }
        }
        ty(&a[0])?;
        values.insert(a[1], a[0]);
    }
    Ok(())
}
