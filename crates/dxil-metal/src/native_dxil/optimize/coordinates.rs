//! Bounds for fragment texture coordinates. Follow only verified SSA
//! edges. A use preceding its definition in storage order simply misses
//! this optimization. No assumptions about interpolants or loaded texels.
use super::super::{bindings::ResourceKind, ir::*};
use super::{bits, Optimization, Passes, Plan};
use crate::DescriptorRangeType as Class;

mod clamps;
mod extrema;

#[derive(Clone, Copy)]
pub(in super::super) enum CoordinateCast {
    Direct,
    ClampLow,
}

#[derive(Clone, Copy)]
enum Fact {
    Unknown,
    Dimensions,
    UnsignedExtent,
    // FMax with zero can still return positive infinity. It is not
    // convertible until bounded above by a finite value.
    Nonnegative,
    Unit,
    Extent,
    Shifted,
}

fn classify(ir: &Shader, plan: &Plan, facts: &[Fact], i: &Inst) -> Fact {
    use Fact::*;
    let a = &i.args;
    let fact = |j: usize| facts[a[j]];
    let operand = |value: u32| a.iter().any(|&v| bits(&ir.values, v) == Some(value));
    match i.op {
        Op::Dx { opcode: 72, .. } => {
            let r = &plan.access[plan.handles[&a[0]]];
            if r.class == Class::Srv && matches!(r.kind, ResourceKind::Texture2d { .. }) {
                Dimensions
            } else {
                Unknown
            }
        }
        // Width, height and mip count only. A buffer length can be a
        // full uint and round up to 2^32 when converted to float.
        Op::Extract(0 | 1 | 3) if matches!(fact(0), Dimensions) => UnsignedExtent,
        Op::Cast(5) if matches!(fact(0), UnsignedExtent) => Extent,
        // The portable numeric min/max and the ordered x > 0 path
        // both map NaN to zero. Do not use a bare hardware saturation
        // as a proof of finite input to another operation.
        Op::Dx { opcode: 7, .. } if plan.native_saturates.is_none() => Unit,
        // DXIL FMax selects the numeric operand on a single NaN.
        Op::Dx { opcode: 35, .. } if operand(0) => Nonnegative,
        Op::Dx { opcode: 36, .. } => match (fact(0), fact(1)) {
            (Nonnegative, Extent) | (Extent, Nonnegative) => Extent,
            (Nonnegative, _) | (_, Nonnegative) if operand(1f32.to_bits()) => Unit,
            _ => Unknown,
        },
        Op::Binary { code: 2, .. } if ir.values[a[0]].ty == FLOAT => match (fact(0), fact(1)) {
            (Unit, Extent) | (Extent, Unit) => Extent,
            _ => Unknown,
        },
        Op::Binary { code: 0, .. }
            if ir.values[a[0]].ty == FLOAT
                && operand((-0.5f32).to_bits())
                && matches!((fact(0), fact(1)), (Extent, _) | (_, Extent)) =>
        {
            Shifted
        }
        _ => Unknown,
    }
}

// Frc of a finite operand is in [0, 1), including for a negative
// half-texel offset. The integer boundary can produce zero, so comparisons
// with zero are deliberately left alone. A raw Frc can still return NaN.
fn below_one(ir: &Shader, plan: &Plan, i: &Inst) -> Option<(Id, bool)> {
    let Op::Compare { predicate, .. } = i.op else {
        return None;
    };
    let [x, y] = i.args[..] else { return None };
    if ir.values[x].ty != FLOAT || ir.values[y].ty != FLOAT {
        return None;
    }
    let (fraction, bound, left) = if plan.coordinate_fractions.contains(&x) {
        (x, y, true)
    } else if plan.coordinate_fractions.contains(&y) {
        (y, x, false)
    } else {
        return None;
    };
    if bits(&ir.values, bound) != Some(1.0f32.to_bits()) {
        return None;
    }
    Some((fraction, finite_test(predicate, left)?))
}

fn finite_test(predicate: u32, left: bool) -> Option<bool> {
    // Both inputs are ordered. Ordered and unordered inequalities thus
    // share their result, even when the fraction rounds to the last float
    // below one. Never apply this to the integer predicates.
    Some(match predicate {
        1 | 8 | 9 => false,
        6 | 7 | 14 => true,
        2 | 3 | 10 | 11 => !left,
        4 | 5 | 12 | 13 => left,
        _ => return None,
    })
}

pub(in super::super) fn derive(
    ir: &Shader,
    plan: &mut Plan,
    passes: Passes,
    changes: &mut Vec<Optimization>,
) {
    if ir.disable_optimizations {
        return;
    }
    // A supported 2D dimension is at most 32768 and the number of
    // levels is smaller. Scaling by [0,1] preserves that bound even
    // after rounding. Subtracting half a texel only affects the lower end.
    let mut facts = vec![Fact::Unknown; ir.values.len()];
    for i in ir.blocks.iter().flat_map(|block| &block.code) {
        let Some(id) = i.result else { continue };
        if passes.coordinate_fractions
            && matches!(i.op, Op::Dx { opcode: 22, .. })
            && matches!(facts[i.args[0]], Fact::Extent | Fact::Shifted | Fact::Unit)
        {
            // The ordinary finite arm is exactly MSL fract, even for a
            // negative half-texel shift. Nonnegative alone admits infinity.
            plan.coordinate_fractions.insert(id);
            changes.push(Optimization::inst(
                "coordinate_fractions",
                i,
                "bounded coordinate needs no nonfinite fractional-part guard",
            ));
        } else if passes.coordinate_casts
            && matches!(i.op, Op::Cast(3))
            && ir.values[i.args[0]].ty == FLOAT
            && ir.values[id].ty == UINT
        {
            let (kind, why) = match facts[i.args[0]] {
                Fact::Extent => (
                    CoordinateCast::Direct,
                    "2D extent bounds the unsigned conversion",
                ),
                Fact::Shifted => (
                    CoordinateCast::ClampLow,
                    "half-texel shift needs only the lower clamp",
                ),
                _ => continue,
            };
            plan.coordinate_casts.insert(id, kind);
            changes.push(Optimization::inst("coordinate_casts", i, why));
        } else if passes.coordinate_fractions && matches!(i.op, Op::Compare { .. }) {
            if let Some(proof) = below_one(ir, plan, i) {
                plan.fraction_tests.insert(id, proof);
                changes.push(Optimization::inst(
                    "fraction_bounds",
                    i,
                    "finite coordinate fraction is strictly below the literal one",
                ));
            }
        } else {
            facts[id] = classify(ir, plan, &facts, i);
        }
    }
    if passes.mip_extrema
        && !plan.coordinate_casts.is_empty()
        && !plan.coordinate_fractions.is_empty()
    {
        extrema::derive(ir, plan, &facts, changes);
    }
    if passes.coordinate_clamps && passes.coordinate_casts && !plan.coordinate_casts.is_empty() {
        clamps::derive(ir, plan, &facts, passes.offset_loads, changes);
    }
}

#[test]
fn direct_finite_fraction_comparisons_preserve_operand_order() {
    for f in [
        0.0f32,
        -0.0,
        f32::MIN_POSITIVE,
        0.25,
        0.5,
        1.0f32.next_down(),
    ] {
        for (left, x, y) in [(true, f, 1.0), (false, 1.0, f)] {
            let ordered = !x.is_nan() && !y.is_nan();
            let ordinary = [x == y, x > y, x >= y, x < y, x <= y, x != y];
            for (index, result) in ordinary.into_iter().enumerate() {
                let p = index as u32 + 1;
                assert_eq!(finite_test(p, left), Some(ordered && result));
                assert_eq!(finite_test(p + 8, left), Some(!ordered || result));
            }
            assert_eq!(finite_test(7, left), Some(ordered));
            assert_eq!(finite_test(8, left), Some(!ordered));
            for p in [0, 15, 32, 33, 39, 41] {
                assert_eq!(finite_test(p, left), None);
            }
        }
    }
}
