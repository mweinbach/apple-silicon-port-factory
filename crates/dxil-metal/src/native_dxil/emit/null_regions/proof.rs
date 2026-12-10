//! A missing descriptor must still fault. Only a *successfully selected*
//! null SRV may bypass a closed chain of pure loads. All its possible
//! paths must deliver the same bit pattern to the same scalar phi.
use super::{Id, Inst, Op, Plan, Shader, Ty, FLOAT};
use crate::native_dxil::ir::{Data, Scalar, Value};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fact {
    Unknown,
    NullTexel,
    PositiveZero,
    EitherZero,
    // Absolute value at most n, where 1 <= n <= 4. No infinities or NaNs.
    Bounded(u8),
}

impl Fact {
    fn magnitude(self) -> Option<u8> {
        match self {
            Self::PositiveZero | Self::EitherZero => Some(0),
            Self::Bounded(n) => Some(n),
            _ => None,
        }
    }

    fn binary(self, op: u32, rhs: Self) -> Self {
        use Fact::*;
        let (Some(a), Some(b)) = (self.magnitude(), rhs.magnitude()) else {
            return Unknown;
        };
        match op {
            // Round-to-nearest addition of opposite zeros yields +0. In
            // a subtraction the right operand first changes sign.
            0 | 1 if a == 0 && b == 0 => {
                if self == PositiveZero || (op == 0 && rhs == PositiveZero) {
                    PositiveZero
                } else {
                    EitherZero
                }
            }
            2 if a == 0 || b == 0 => EitherZero,
            0 | 1 if a + b <= 4 => Bounded(a + b),
            2 if a * b <= 4 => Bounded(a * b),
            _ => Unknown,
        }
    }
}

pub(super) fn value(
    ir: &Shader,
    plan: &Plan,
    facts: &BTreeMap<Id, Fact>,
    i: &Inst,
    id: Id,
) -> Fact {
    use Fact::*;
    let operand = |arg: Id| match ir.values[arg] {
        Value {
            ty: FLOAT,
            data: Data::Zero | Data::Bits(0),
        } => PositiveZero,
        Value {
            ty: FLOAT,
            data: Data::Bits(0x80000000),
        } => EitherZero,
        Value {
            ty: FLOAT,
            data: Data::Bits(0x3f800000 | 0x3f000000),
        } => Bounded(1),
        _ => facts.get(&arg).copied().unwrap_or(Unknown),
    };
    match (&i.op, ir.values[id].ty) {
        (Op::Dx { opcode: 66, .. }, Ty::Resource(Scalar::F32)) => NullTexel,
        (Op::Extract(0..=3), FLOAT) if operand(i.args[0]) == NullTexel => PositiveZero,
        (Op::Dx { opcode: 22, .. }, FLOAT) if plan.coordinate_fractions.contains(&id) => Bounded(1),
        (Op::Binary { code, .. }, FLOAT) => operand(i.args[0]).binary(*code, operand(i.args[1])),
        (Op::Phi(_), FLOAT) if i.args.iter().all(|&arg| operand(arg) == PositiveZero) => {
            PositiveZero
        }
        _ => Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::Fact::*;

    #[test]
    fn a_null_load_is_not_a_license_to_fold_arbitrary_arithmetic() {
        assert_eq!(PositiveZero.binary(2, Unknown), Unknown);
        assert_eq!(Unknown.binary(2, PositiveZero), Unknown);
        assert_eq!(EitherZero.binary(1, PositiveZero), EitherZero);
        assert_eq!(EitherZero.binary(0, EitherZero), EitherZero);
        assert_eq!(PositiveZero.binary(1, EitherZero), PositiveZero);
        let weight = Bounded(1).binary(1, Bounded(1));
        let product = EitherZero.binary(2, weight);
        assert_eq!(product, EitherZero);
        assert_eq!(product.binary(0, PositiveZero), PositiveZero);
        assert_eq!(Bounded(4).binary(2, weight), Unknown);
        assert_eq!(Bounded(4).binary(0, Bounded(1)), Unknown);
    }
}
