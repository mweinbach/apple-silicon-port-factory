//! Vulkan specializes before type layout. Freeze supported scalar values by
//! SpecId in the importer copy, so array lengths, workgroup dimensions,
//! composites and function bodies all refer to the same ordinary constants.

use std::collections::{BTreeMap, BTreeSet};

use super::{edit::Writer, instructions, invalid, unsupported, Error, Op, D};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::spirv_metal) enum Scalar {
    Bool,
    I32,
    U32,
    F32,
}

impl Scalar {
    fn encode(self, id: u32, value: f64) -> Result<u32, Error> {
        let integer = value.fract() == 0.;
        match self {
            Self::Bool if value == 0. || value == 1. => Ok(value as u32),
            Self::I32 if integer && (i32::MIN as f64..=i32::MAX as f64).contains(&value) => {
                Ok(value as i32 as u32)
            }
            Self::U32 if integer && (0.0..=u32::MAX as f64).contains(&value) => Ok(value as u32),
            Self::F32 if (value as f32).is_finite() => Ok((value as f32).to_bits()),
            _ => Err(invalid(format!(
                "invalid specialization value {value:?} for {id} ({self:?})"
            ))),
        }
    }
}

#[derive(Debug)]
pub(in crate::spirv_metal) struct Frozen {
    pub result: u32,
    pub spec_id: u32,
    pub scalar: Scalar,
    pub bits: u32,
    pub supplied: bool,
}

fn binary(
    op: u32,
    result: Scalar,
    left: (Scalar, u32),
    right: (Scalar, u32),
) -> Result<u32, Error> {
    use Scalar::*;
    let ((ta, a), (tb, b)) = (left, right);
    let integer = matches!(ta, I32 | U32) && matches!(tb, I32 | U32);
    match (Op::from_u32(op), result) {
        (Some(Op::IEqual), Bool) if integer => Ok(u32::from(a == b)),
        (Some(Op::INotEqual), Bool) if integer => Ok(u32::from(a != b)),
        (Some(Op::IAdd), I32 | U32) if integer => Ok(a.wrapping_add(b)),
        (Some(Op::ISub), I32 | U32) if integer => Ok(a.wrapping_sub(b)),
        (Some(Op::IMul), I32 | U32) if integer => Ok(a.wrapping_mul(b)),
        _ => Err(unsupported(format!(
            "SPIR-V SpecConstantOp {op} on {ta:?}, {tb:?} -> {result:?}"
        ))),
    }
}

pub(in crate::spirv_metal) fn freeze(
    words: &mut Vec<u32>,
    values: &BTreeMap<String, f64>,
) -> Result<Vec<Frozen>, Error> {
    let mut types = BTreeMap::new();
    let mut ids = BTreeMap::new();
    let mut supported = BTreeSet::new();
    let mut needed = false;
    for (_, op, w) in instructions(words) {
        match (op, w) {
            (Some(Op::TypeBool), [_, id]) => {
                types.insert(*id, Scalar::Bool);
            }
            (Some(Op::TypeInt), [_, id, 32, signed @ (0 | 1)]) => {
                types.insert(
                    *id,
                    if *signed == 1 {
                        Scalar::I32
                    } else {
                        Scalar::U32
                    },
                );
            }
            (Some(Op::TypeFloat), [_, id, 32]) => {
                types.insert(*id, Scalar::F32);
            }
            (Some(Op::Decorate), [_, id, kind, n]) if *kind == D::SpecId as u32 => {
                if ids.insert(*id, *n).is_some_and(|old| old != *n) {
                    return Err(invalid(format!("conflicting SpecId on %{id}")));
                }
            }
            (
                Some(Op::SpecConstant | Op::SpecConstantTrue | Op::SpecConstantFalse),
                [_, ty, id, ..],
            ) if types.contains_key(ty) => {
                supported.insert(*id);
                needed = true;
            }
            (Some(Op::SpecConstantComposite | Op::SpecConstantOp), _) => needed = true,
            _ => {}
        }
    }
    if !needed {
        return Ok(Vec::new());
    }

    let mut out = Writer::new(words);
    let mut frozen = Vec::new();
    let mut literals = BTreeMap::new();
    let mut supplied_bits = BTreeMap::new();
    let mut constants = BTreeSet::new();
    for (at, op, w) in instructions(words) {
        let bad = || unsupported(format!("SPIR-V specialization expression at word {at}"));
        let (ty, result, mut bits) = match (op, w) {
            (Some(Op::Decorate), [_, id, kind, _])
                if *kind == D::SpecId as u32 && supported.contains(id) =>
            {
                continue
            }
            (Some(Op::SpecConstant), [_, ty, id, v])
                if supported.contains(id) && types[ty] != Scalar::Bool =>
            {
                (*ty, *id, *v)
            }
            (Some(Op::SpecConstantTrue | Op::SpecConstantFalse), [_, ty, id])
                if types.get(ty) == Some(&Scalar::Bool) =>
            {
                (*ty, *id, u32::from(op == Some(Op::SpecConstantTrue)))
            }
            (Some(Op::TypeArray), [_, _, _, length]) => {
                if let Some(&(kind, bits)) = literals.get(length) {
                    if bits == 0 || (kind == Scalar::I32 && (bits as i32) < 0) {
                        return Err(invalid(format!(
                            "nonpositive specialized array size %{length}"
                        )));
                    }
                }
                out.copy(w);
                continue;
            }
            (Some(Op::SpecConstantOp), [_, ty, id, operation, a, b]) => {
                if ids.contains_key(id) {
                    return Err(bad());
                }
                let v = binary(
                    *operation,
                    *types.get(ty).ok_or_else(bad)?,
                    *literals.get(a).ok_or_else(bad)?,
                    *literals.get(b).ok_or_else(bad)?,
                )?;
                (*ty, *id, v)
            }
            (Some(Op::SpecConstantOp), _) => return Err(bad()),
            (Some(Op::SpecConstantComposite), [_, _, id, parts @ ..]) => {
                if ids.contains_key(id) || !parts.iter().all(|v| constants.contains(v)) {
                    return Err(bad());
                }
                out.push(Op::ConstantComposite, &w[1..])?;
                constants.insert(*id);
                continue;
            }
            (
                Some(
                    Op::Constant
                    | Op::ConstantComposite
                    | Op::ConstantNull
                    | Op::ConstantTrue
                    | Op::ConstantFalse,
                ),
                [_, ty, id, ..],
            ) => {
                constants.insert(*id);
                if let (Some(&scalar), [_, _, _, value]) = (types.get(ty), w) {
                    if op == Some(Op::Constant) {
                        literals.insert(*id, (scalar, *value));
                    }
                }
                out.copy(w);
                continue;
            }
            _ => {
                out.copy(w);
                continue;
            }
        };
        let scalar = types[&ty];
        if let Some(&spec_id) = ids.get(&result) {
            let supplied = values.get(&spec_id.to_string());
            if let Some(&value) = supplied {
                bits = scalar.encode(spec_id, value)?;
                // One VkSpecializationMapEntry supplies the same bytes at
                // every occurrence. A numeric option cannot express two
                // incompatible encodings for that entry.
                if supplied_bits
                    .insert(spec_id, bits)
                    .is_some_and(|old| old != bits)
                {
                    return Err(invalid(format!(
                        "incompatible encodings for shared SpecId {spec_id}"
                    )));
                }
            }
            frozen.push(Frozen {
                result,
                spec_id,
                scalar,
                bits,
                supplied: supplied.is_some(),
            });
        }
        if scalar == Scalar::Bool {
            out.push(
                if bits == 0 {
                    Op::ConstantFalse
                } else {
                    Op::ConstantTrue
                },
                &[ty, result],
            )?;
        } else {
            out.push(Op::Constant, &[ty, result, bits])?;
        }
        constants.insert(result);
        literals.insert(result, (scalar, bits));
    }
    *words = out.finish();
    Ok(frozen)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_width_arithmetic_comparison_and_numeric_limits() {
        let mut w = Writer::new(&[spirv::MAGIC_NUMBER, 0x0001_0300, 0, 10, 0]);
        w.push(Op::Decorate, &[3, D::SpecId as u32, 75000]).unwrap();
        w.push(Op::TypeInt, &[1, 32, 0]).unwrap();
        w.push(Op::TypeBool, &[2]).unwrap();
        w.push(Op::SpecConstant, &[1, 3, 5]).unwrap();
        w.push(Op::Constant, &[1, 4, 1]).unwrap();
        w.push(Op::Constant, &[1, 5, 0]).unwrap();
        w.push(Op::SpecConstantOp, &[1, 6, Op::IAdd as u32, 3, 4])
            .unwrap();
        w.push(Op::SpecConstantOp, &[2, 7, Op::IEqual as u32, 6, 5])
            .unwrap();
        let original = w.finish();
        for (value, op) in [
            (None, Op::ConstantFalse),
            (Some(u32::MAX as f64), Op::ConstantTrue),
        ] {
            let mut words = original.clone();
            let values = value
                .map(|v| [("75000".into(), v)].into())
                .unwrap_or_default();
            let frozen = freeze(&mut words, &values).unwrap();
            assert_eq!(frozen.len(), 1);
            assert_eq!(frozen[0].supplied, value.is_some());
            assert_eq!(instructions(&words).last().unwrap().1, Some(op));
        }
        for v in [-1., 0.5, 4294967296., f64::INFINITY] {
            assert!(freeze(&mut original.clone(), &[("75000".into(), v)].into()).is_err());
        }
        assert_eq!(Scalar::F32.encode(0, -0.).unwrap(), 0x8000_0000);
        assert!(Scalar::F32.encode(0, f64::MAX).is_err());
        assert!(Scalar::Bool.encode(0, 2.).is_err());
    }
}
