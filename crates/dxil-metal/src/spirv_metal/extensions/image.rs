//! Direct Metal image operations with explicit device and draw requirements.
//! See `SPIRV_IMAGES.md` for the supported rasterization and residency contracts.

mod fragment;
mod regions;
mod residency;
mod sparse;

pub use regions::{FragmentBuiltin, FragmentContract, FragmentDraw, FragmentRegion};
pub use residency::{sparse_images, SparseImage};

use std::collections::BTreeMap;

use spirv::{Capability, Op};

use super::{Extension, ExtensionOutput};
use crate::spirv_metal::{
    spv::{edit::Writer, instructions},
    unsupported,
};
use crate::Error;

pub const FRAGMENT_REGIONS: &str = "fragment_regions_v1";
pub const SPARSE_TEXTURE: &str = "sparse_texture_v1";

fn invalid(reason: impl std::fmt::Display) -> Error {
    Error::InvalidInput(format!("SPIR-V image: {reason}"))
}

pub(super) fn lower(
    words: &mut Vec<u32>,
    _values: &BTreeMap<String, f64>,
    extensions: &mut Vec<Box<dyn Extension>>,
) -> Result<(), Error> {
    let (mut rate, mut sparse) = (false, false);
    for (_, op, w) in instructions(words) {
        if let (Some(Op::Capability), [_, cap]) = (op, w) {
            rate |= matches!(
                Capability::from_u32(*cap),
                Some(Capability::FragmentShadingRateKHR | Capability::FragmentDensityEXT)
            );
            sparse |= *cap == Capability::SparseResidency as u32;
        }
    }
    if rate {
        extensions.push(Box::new(fragment::lower(words)?));
    }
    if sparse {
        extensions.push(Box::new(sparse::lower(words)?));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
