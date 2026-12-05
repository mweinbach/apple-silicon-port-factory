//! The sparse result travels with the native texture operation. No page
//! table or CPU residency estimate is substituted for the filtered footprint.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{invalid, unsupported, Error};

/// A sampled pair. Combined descriptors have identical source coordinates
/// for both halves. Separate descriptors may participate in several pairs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SparseImage {
    pub set: u32,
    pub binding: u32,
    pub texture: u8,
    pub sampler_set: u32,
    pub sampler_binding: u32,
    pub sampler: u8,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Requirement {
    images: Vec<SparseImage>,
    residency: String,
    nonresident: String,
    code: String,
}

const RESIDENCY: &str = "native-metal-tiles";
const NONRESIDENT: &str = "non-strict";
const CODE: &str = "32-bit-zero-resident-one-miss";

pub(super) fn encode(images: Vec<SparseImage>) -> Result<String, Error> {
    serde_json::to_string(&Requirement {
        images,
        residency: RESIDENCY.into(),
        nonresident: NONRESIDENT.into(),
        code: CODE.into(),
    })
    .map_err(invalid)
}

/// Parse `sparse_texture_v1` for the source device's
/// `residencyNonResidentStrict` property. The host still has to prove the
/// native tile mapping, format, view and sampler match (see SPIRV_IMAGES.md).
pub fn sparse_images(
    value: &str,
    residency_non_resident_strict: bool,
) -> Result<Vec<SparseImage>, Error> {
    let r: Requirement = serde_json::from_str(value).map_err(invalid)?;
    if residency_non_resident_strict {
        return Err(unsupported("strict nonresident texel filtering"));
    }
    if r.residency != RESIDENCY
        || r.nonresident != NONRESIDENT
        || r.code != CODE
        || r.images.is_empty()
    {
        return Err(invalid("unsupported sparse texture requirements"));
    }
    let mut slots = BTreeMap::new();
    let mut sources = BTreeMap::new();
    for i in &r.images {
        for (kind, set, binding, slot, limit) in [
            ("texture", i.set, i.binding, i.texture, 128),
            ("sampler", i.sampler_set, i.sampler_binding, i.sampler, 16),
        ] {
            if slot >= limit
                || slots
                    .insert((kind, slot), (set, binding))
                    .is_some_and(|v| v != (set, binding))
                || sources
                    .insert((kind, set, binding), slot)
                    .is_some_and(|v| v != slot)
            {
                return Err(invalid(format!("invalid sparse {kind} slot")));
            }
        }
    }
    Ok(r.images)
}
