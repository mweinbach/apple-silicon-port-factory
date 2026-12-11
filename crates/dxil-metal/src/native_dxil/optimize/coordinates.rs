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
        clamps::derive(ir, plan, &facts, changes);
    }
}
