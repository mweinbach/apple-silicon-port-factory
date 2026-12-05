//! DXIL entry properties and SFI0 encode the same capability at different
//! bit positions. Check executable types before any optional simplification.
//! The verifier separately checks each operation, including overloads.
use super::{invalid, ir::*, unsupported, Result};
use crate::dxbc::{Container, FOURCC_SFI0};

const DOUBLE_FLAG: u64 = 1 << 2;
const DOUBLE_FEATURE: u64 = 1;
pub(super) const FLAGS: u64 = DOUBLE_FLAG;
pub(super) const FEATURES: u64 = DOUBLE_FEATURE;

pub(super) fn check_profile(ir: &Shader, c: &Container<'_>, flags: u64) -> Result<()> {
    let uses_double = ir.blocks.iter().flat_map(|b| &b.code).any(|i| {
        i.result
            .iter()
            .chain(&i.args)
            .any(|&v| ir.ty(v) == Ok(DOUBLE))
    });
    let declared = flags & DOUBLE_FLAG != 0;
    if c.part(FOURCC_SFI0).is_some() && declared != (c.feature_flags() & DOUBLE_FEATURE != 0) {
        return Err(invalid("Doubles entry flag and SFI0 disagree"));
    }
    if uses_double && !declared {
        return Err(invalid("entry omits Doubles"));
    }
    if declared && !uses_double {
        return Err(unsupported("Doubles without a supported scalar use"));
    }
    Ok(())
}
