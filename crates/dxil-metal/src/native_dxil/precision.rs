//! DXIL entry properties and SFI0 encode the same capability at different
//! bit positions. Check executable types before any optional simplification.
//! The verifier separately checks each operation, including overloads.
use super::{invalid, ir::*, unsupported, Result};
use crate::dxbc::{Container, FOURCC_SFI0};

const DOUBLE_FLAG: u64 = 1 << 2;
const DOUBLE_FEATURE: u64 = 1;
const LOW_PRECISION: u64 = 1 << 5;
const NATIVE_LAYOUT: u64 = 1 << 23;
const MIN_FEATURE: u64 = 1 << 4;
pub(super) const FLAGS: u64 = DOUBLE_FLAG | LOW_PRECISION;
pub(super) const FEATURES: u64 = DOUBLE_FEATURE | MIN_FEATURE;

pub(super) fn check_profile(ir: &Shader, c: &Container<'_>, flags: u64) -> Result<()> {
    if flags & LOW_PRECISION != 0 && flags & NATIVE_LAYOUT != 0 {
        return Err(unsupported(
            "native 16-bit operations require exact narrow types",
        ));
    }
    let mut used = 0;
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        for &id in i.result.iter().chain(&i.args) {
            used |= match ir.ty(id)? {
                DOUBLE => DOUBLE_FLAG,
                MIN_FLOAT => LOW_PRECISION,
                _ => 0,
            };
        }
    }
    for (flag, feature, name) in [
        (DOUBLE_FLAG, DOUBLE_FEATURE, "Doubles"),
        (LOW_PRECISION, MIN_FEATURE, "MinimumPrecision"),
    ] {
        let declared = flags & flag != 0;
        if c.part(FOURCC_SFI0).is_some() && declared != (c.feature_flags() & feature != 0) {
            return Err(invalid(format!("{name} entry flag and SFI0 disagree")));
        }
        let used = used & flag != 0;
        if used && !declared {
            return Err(invalid(format!("entry omits {name}")));
        }
        if declared && !used {
            return Err(unsupported(format!(
                "{name} without a supported scalar use"
            )));
        }
    }
    Ok(())
}

// DXIL half constants carry binary16 bits even when the shader executes
// at full precision. Expand those bits exactly for SSA and constant storage.
pub(super) fn widen(bits: u64) -> Result<u32> {
    let h = u32::from(u16::try_from(bits).map_err(|_| invalid("oversized half constant"))?);
    let sign = (h & 0x8000) << 16;
    let m = h & 0x3ff;
    Ok(sign
        | match (h >> 10) & 31 {
            0 if m == 0 => 0,
            0 => {
                // The leading one becomes implicit at bit 10.
                let shift = m.leading_zeros() - 21;
                ((113 - shift) << 23) | (((m << shift) & 0x3ff) << 13)
            }
            31 => 0x7f80_0000 | (m << 13),
            e => ((e + 112) << 23) | (m << 13),
        })
}
