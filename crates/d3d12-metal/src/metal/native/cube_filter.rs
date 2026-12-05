//! Resolve the sampler operands of actual packed cube views. The same
//! access can select several views and each sample can select several
//! samplers. Authenticate every candidate after ordinary narrowing, before
//! publishing any projected table. No descriptor depends on a draw or PSO.
use super::{
    record::{Check, Source},
    registry::{Pins, Registry},
    views::{SamplerFact, View},
};
use crate::metal::views::Spatial;
use dxil_metal::{
    native_dxil::{
        cube_filter::{LINEAR, PACKED},
        ResourceKind as Kind,
    },
    runtime::DescriptorTableEntry as Slot,
    ShaderProducer, ShaderStage,
};
use objc2_metal::MTLTextureType as Texture;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Uses {
    // None is a legacy stage without links. Every reachable ordinary
    // sampler then needs to be spatial point. For linked rows, all selected
    // packed images must carry the tag before linear filtering is safe.
    rows: BTreeMap<(u128, ShaderStage, Option<usize>), bool>,
}

impl Uses {
    pub(super) fn image(&mut self, c: &Check, slot: Slot, view: &View) -> Result<(), String> {
        let View::Texture { ty, dxgi, .. } = *view else {
            return Ok(());
        };
        if !matches!(ty, Texture::TypeCube | Texture::TypeCubeArray) {
            return Ok(());
        }
        let marked = slot.metadata >> 32 == PACKED;
        if u64::from(dxgi) != PACKED {
            return if marked {
                Err("packed cube tag disagrees with live format".into())
            } else {
                Ok(())
            };
        }
        if c.producer != ShaderProducer::NativeDxil || !c.access.sampled {
            return Ok(());
        }
        if let Some(rows) = &c.access.cube_samplers {
            for &row in rows {
                let key = (c.key, c.stage, Some(row as usize));
                *self.rows.entry(key).or_insert(true) &= marked;
            }
        } else {
            self.rows.insert((c.key, c.stage, None), false);
        }
        Ok(())
    }

    pub(super) fn check(
        &self,
        group: &[Check],
        live: &Registry,
        keep: &mut Pins,
    ) -> Result<(), String> {
        // Resolve exactly the same final slots under the same registry lock
        // as the ordinary sampler checks (including registered heap copies).
        for (&(key, stage, row), &marked) in &self.rows {
            let mut found = false;
            for c in group.iter().filter(|c| {
                c.key == key
                    && c.stage == stage
                    && c.producer == ShaderProducer::NativeDxil
                    && c.access.kind == Kind::Sampler
                    && row.is_none_or(|i| i == c.row)
            }) {
                if found && row.is_some() {
                    return Err(c.diagnostic("ambiguous packed cube sampler row".into()));
                }
                found = true;
                let check = |slot: Slot, address| {
                    let fact = live.sampler(slot, address)?;
                    check_sampler(fact, slot, row.is_some(), marked)
                        .map_err(|e| c.diagnostic(e.into()))
                };
                match c.source {
                    Source::Static(slot) => check(slot, None)?,
                    Source::Table { heap, table } => {
                        for (_, address, slot) in
                            live.slots(heap, table, &c.access, c.required_slots, keep)?
                        {
                            check(slot, Some(address))?;
                        }
                    }
                    Source::Root(_) => return Err(c.diagnostic("expected a sampler slot".into())),
                }
            }
            if !found {
                return Err(format!(
                    "missing packed cube sampler for {stage:?} {key:032x} row {row:?}"
                ));
            }
        }
        Ok(())
    }
}

fn check_sampler(
    fact: SamplerFact,
    slot: Slot,
    linked: bool,
    marked: bool,
) -> Result<(), &'static str> {
    if fact.comparison || fact.spatial == Spatial::Point {
        return (slot.texture_view_id == 0)
            .then_some(())
            .ok_or("unexpected linear sampler tag");
    }
    if !linked {
        return Err("packed cube linear filtering requires a rebuilt native DXIL library");
    }
    if fact.spatial != Spatial::Linear || fact.limits.is_none() {
        return Err(
            "packed cube filtering needs equal spatial filters and representable sampler limits",
        );
    }
    if !marked
        || slot.texture_view_id != LINEAR
        || fact.limits != Some((slot.metadata >> 32) as u32)
    {
        return Err(
            "packed cube linear filtering requires checked native image and sampler metadata",
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metal::{
        native::views::sampler_fact,
        views::{cube_metadata, sampler_slot, SamplerDesc},
    };
    use objc2_metal::MTLPixelFormat as Format;

    #[test]
    fn packed_cube_requires_the_actual_format_and_both_native_words() {
        for ty in [Texture::TypeCube, Texture::TypeCubeArray] {
            assert_eq!(cube_metadata(Format::RG11B10Float, ty, true), PACKED << 32);
            assert_eq!(cube_metadata(Format::RG11B10Float, ty, false), 0);
            assert_eq!(cube_metadata(Format::RGBA32Float, ty, true), 0);
        }
        assert_eq!(
            cube_metadata(Format::RG11B10Float, Texture::Type2DArray, true),
            0
        );
        for filter in [0, 1, 0x14, 0x15, 0x55] {
            let d = SamplerDesc {
                filter,
                address: [3; 3],
                mip_lod_bias: -0.25,
                max_anisotropy: 4,
                max_lod: f32::MAX,
                ..Default::default()
            };
            let fact = sampler_fact(&d).unwrap();
            let native = sampler_slot(7, &d, true);
            let shared = sampler_slot(7, &d, false);
            let point = filter <= 1;
            assert_eq!(shared, Slot::sampler(7, d.mip_lod_bias));
            assert_eq!(native.metadata as u32, d.mip_lod_bias.to_bits());
            assert_eq!(native.texture_view_id, if point { 0 } else { LINEAR });
            assert!(check_sampler(fact, native, true, true).is_ok());
            assert_eq!(check_sampler(fact, shared, true, false).is_ok(), point);
            assert_eq!(check_sampler(fact, native, false, true).is_ok(), point);
            assert_eq!(check_sampler(fact, native, true, false).is_ok(), point);
            let changed = Slot {
                texture_view_id: native.texture_view_id ^ LINEAR,
                ..native
            };
            assert!(check_sampler(fact, changed, true, true).is_err());
        }
        for (filter, min_lod) in [(0x11, 0.), (0x05, 0.), (0x15, 0.123)] {
            let d = SamplerDesc {
                filter,
                min_lod,
                address: [3; 3],
                max_lod: f32::MAX,
                ..Default::default()
            };
            let fact = sampler_fact(&d).unwrap();
            assert!(check_sampler(fact, sampler_slot(7, &d, true), true, true).is_err());
        }
    }
}
