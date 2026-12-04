//! DXIL scalar i64 has no signedness. Accept only operations whose bit
//! semantics match Metal ulong, independently of storage and atomic support.
use super::{invalid, ir::*, Result};
use crate::dxbc;

pub(super) const SHADER_FLAG: u64 = 1 << 20;
pub(super) const FEATURE: u64 = 1 << 15;

/// Check actual integer operations. Metadata, GEP offsets and lifetime byte
/// counts may use i64 in modules which need no shader arithmetic feature.
pub(super) fn check_profile(ir: &Shader, c: &dxbc::Container<'_>, flags: u64) -> Result<()> {
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if matches!(
            i.op,
            Op::Binary { .. } | Op::Cast(_) | Op::Compare { .. } | Op::Select | Op::Phi(_)
        ) && i
            .result
            .iter()
            .chain(&i.args)
            .any(|&id| ir.ty(id) == Ok(ULONG))
        {
            if flags & SHADER_FLAG == 0 {
                return Err(invalid("entry omits Int64Ops").at(i.loc));
            }
            if c.part(dxbc::FOURCC_SFI0).is_some() && c.feature_flags() & FEATURE == 0 {
                return Err(invalid("SFI0 omits Int64Ops").at(i.loc));
            }
            break;
        }
    }
    Ok(())
}

pub(super) fn binary(code: u32, flags: u32) -> bool {
    match code {
        0..=2 | 7 => flags & !3 == 0, // add, sub, mul, shl (nuw/nsw)
        3 | 8 => flags & !1 == 0,     // udiv, lshr (exact)
        5 | 10..=12 => flags == 0,    // urem, and, or, xor
        _ => false,
    }
}

/// Fold in the original width. Never manufacture a value for poison promises,
/// zero divisors or shifts outside 0..64, including counts with high bits set.
pub(super) fn fold(values: &[Value], id: Id, i: &Inst) -> Option<u64> {
    let &first = i.args.first()?;
    let (src, dst) = (values[first].ty, values[id].ty);
    if src != ULONG && dst != ULONG {
        return None;
    }
    let bits = |arg: Id| match values[arg].data {
        Data::Bits(x) => Some(x),
        Data::Zero => Some(0),
        _ => None,
    };
    let x = bits(first)?;
    let y = || bits(i.args[1]);
    Some(match i.op {
        Op::Cast(0) if dst == UINT => x & 0xffff_ffff,
        Op::Cast(0) if dst == BOOL => x & 1,
        Op::Cast(1) => x,
        Op::Binary { code, flags: 0 } => match code {
            0 => x.wrapping_add(y()?),
            1 => x.wrapping_sub(y()?),
            2 => x.wrapping_mul(y()?),
            3 => x.checked_div(y()?)?,
            5 => x.checked_rem(y()?)?,
            7 => x.checked_shl(y()?.try_into().ok()?)?,
            8 => x.checked_shr(y()?.try_into().ok()?)?,
            10 => x & y()?,
            11 => x | y()?,
            12 => x ^ y()?,
            _ => return None,
        },
        Op::Compare {
            predicate,
            flags: 0,
        } => u64::from(match predicate {
            32 => x == y()?,
            33 => x != y()?,
            34 => x > y()?,
            35 => x >= y()?,
            36 => x < y()?,
            37 => x <= y()?,
            _ => return None,
        }),
        _ => return None,
    })
}
