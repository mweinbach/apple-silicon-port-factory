//! Validate the actual pairs after root narrowing. A stage can use the
//! same image with multiple sampler rows, or multiple images with one
//! sampler. Collect all final states once, under the ordinary admission
//! lock, before checking images (including sparse directory candidates).
use super::{record::Check, views::SamplerFact};
use crate::metal::views::Spatial;
use dxil_metal::{
    native_dxil::{
        packed_filter::{half_channels, LINEAR, PACKED},
        sampler, ResourceKind as Kind,
    },
    runtime::DescriptorTableEntry as Slot,
    ShaderProducer, ShaderStage,
};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Uses(BTreeMap<(u128, ShaderStage, usize), States>);

#[derive(Clone, Copy, Default)]
struct States {
    shared: bool,
    copied: bool,
    extended: bool,
    needs_reads: bool,
    linear: bool,
    extended_linear: bool,
    mixed: bool,
    linear_mips: bool,
    bias_or_aniso: bool,
    signed_border: bool,
    negative_border: [u8; 3],
    legacy_misses_linear: bool,
}

impl States {
    fn include(&mut self, other: Self) {
        self.shared |= other.shared;
        self.copied |= other.copied;
        self.extended |= other.extended;
        self.needs_reads |= other.needs_reads;
        self.linear |= other.linear;
        self.extended_linear |= other.extended_linear;
        self.mixed |= other.mixed;
        self.linear_mips |= other.linear_mips;
        self.bias_or_aniso |= other.bias_or_aniso;
        self.signed_border |= other.signed_border;
        for (axis, mask) in self.negative_border.iter_mut().zip(other.negative_border) {
            *axis |= mask;
        }
        self.legacy_misses_linear |= other.legacy_misses_linear;
    }

    fn checked(fact: SamplerFact, slot: Slot, instruction_min: bool) -> Result<Self, &'static str> {
        let word = (slot.metadata >> 32) as u32;
        if word != 0 && fact.native_words != Some((slot.texture_view_id, slot.metadata)) {
            return Err("native sampler words disagree with the live description");
        }
        let extended = sampler::exact(word);
        // With extended endpoints other formats take the original hardware
        // path. Do not let the presence of a packed sibling relax its limits.
        let needs_reads = extended
            && (instruction_min || fact.anisotropic || f32::from_bits(slot.metadata as u32) != 0.);
        Ok(Self {
            shared: word == 0,
            copied: false,
            extended,
            needs_reads,
            linear: fact.spatial == Spatial::Linear,
            extended_linear: fact.spatial == Spatial::Linear && extended,
            mixed: fact.spatial == Spatial::Mixed,
            linear_mips: fact.linear_mips,
            bias_or_aniso: fact.anisotropic || f32::from_bits(slot.metadata as u32) != 0.,
            signed_border: (slot.texture_view_id >> 11) & 31 > 2,
            negative_border: fact.negative_border,
            legacy_misses_linear: fact.spatial == Spatial::Linear && slot.texture_view_id != LINEAR,
        })
    }
}

// Stored in the indexed directory cache key. Reject only a selected
// incompatible slot. A different use of that same view can be legal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Policy {
    // The sampler words were supplied by a private root. Only a matching
    // private directory can then publish image words for the shader.
    pub(super) copy_half: bool,
    packed: Option<&'static str>,
    unmarked: Option<&'static str>,
    other: Option<&'static str>,
    half: Option<&'static str>,
    half_unmarked: Option<&'static str>,
    half_mips: Option<&'static str>,
    half_mips_unmarked: Option<&'static str>,
    hardware_signs: u8,
    unmarked_signs: u8,
}

impl Policy {
    fn include(&mut self, other: Self) {
        self.copy_half |= other.copy_half;
        self.packed = self.packed.or(other.packed);
        self.unmarked = self.unmarked.or(other.unmarked);
        self.other = self.other.or(other.other);
        self.half = self.half.or(other.half);
        self.half_unmarked = self.half_unmarked.or(other.half_unmarked);
        self.half_mips = self.half_mips.or(other.half_mips);
        self.half_mips_unmarked = self.half_mips_unmarked.or(other.half_mips_unmarked);
        self.hardware_signs |= other.hardware_signs;
        self.unmarked_signs |= other.unmarked_signs;
    }

    /// Each image row applies from its first slot to the common end.
    /// Keep one change per start, preserving the first reason in each
    /// field (including source order for rows with the same start).
    pub(super) fn suffixes(mut rows: Vec<(u32, Self)>) -> Vec<(u32, Self)> {
        rows.sort_by_key(|r| r.0);
        rows.dedup_by(|later, first| {
            if first.0 != later.0 {
                return false;
            }
            first.1.include(later.1);
            true
        });
        let mut active = Self::default();
        rows.retain_mut(|(_, policy)| {
            let previous = active;
            active.include(*policy);
            *policy = active;
            active != previous
        });
        rows
    }

    pub(super) fn check_view(
        self,
        dxgi: u32,
        slot: Slot,
        levels: u32,
        half_metadata: u64,
    ) -> Result<(), &'static str> {
        self.check(dxgi, slot, levels)?;
        // A point sample can consist entirely of one signed border tap.
        // Metal's three hardware colors lose its sign. D3D11.3 §7.18.16
        // exempts zero-weight taps. Only a signed format has zero in the
        // interior of its range. For unsigned colors the lower clamp may
        // choose +0 on a tie (§3.1.3.2). Use the authenticated selectors,
        // even when the actual shared slot carries no private marker.
        let mut signs = self.hardware_signs;
        if slot.metadata >> 32 == 0 {
            signs |= self.unmarked_signs;
        }
        if signs != 0 && matches!(dxgi, 10 | 34 | 54 | 96) {
            let word = half_metadata >> 32;
            let channels = signs << 2; // Metal selectors 0 and 1 are constants.
            if word & 255 != u64::from(dxgi)
                || (0..4).any(|i| channels & (1 << ((word >> (8 + 3 * i)) & 7)) != 0)
            {
                return Err("negative-zero border requires a checked native float16 pair");
            }
        }
        Ok(())
    }

    fn check(self, dxgi: u32, slot: Slot, levels: u32) -> Result<(), &'static str> {
        let error = if u64::from(dxgi) == PACKED {
            if slot.metadata >> 32 == 0 {
                self.packed.or(self.unmarked)
            } else {
                self.packed
            }
        } else if half_channels(dxgi).is_some() {
            let mut error = self.half;
            if slot.metadata >> 32 == 0 {
                error = error.or(self.half_unmarked);
                if levels > 1 {
                    error = error.or(self.half_mips_unmarked);
                }
            }
            if levels > 1 {
                error.or(self.half_mips)
            } else {
                error
            }
        } else {
            self.other
        };
        error.map_or(Ok(()), Err)
    }
}

impl Uses {
    pub(super) fn sampler(
        &mut self,
        c: &Check,
        fact: SamplerFact,
        slot: Slot,
        copied: bool,
    ) -> Result<(), &'static str> {
        let mut state = States::checked(fact, slot, c.access.instruction_clamp == Some(true))?;
        state.copied = copied;
        if matches!(
            c.producer,
            ShaderProducer::NativeDxil | ShaderProducer::NativeDxbc
        ) && !fact.comparison
        {
            self.0
                .entry((c.key, c.stage, c.row))
                .or_default()
                .include(state);
        }
        Ok(())
    }

    pub(super) fn policy(&self, c: &Check) -> Result<Policy, &'static str> {
        let a = &c.access;
        if !matches!(
            c.producer,
            ShaderProducer::NativeDxil | ShaderProducer::NativeDxbc
        ) || !a.sampled
            || a.comparison
        {
            return Ok(Policy::default());
        }
        // The native importer accepts integer Gather, but no filtered
        // integer samples. Gather uses only the physical sampler state.
        // It cannot inherit another image's extended limit restrictions.
        if matches!(a.kind.texture_component(), Some(4 | 5)) {
            return Ok(Policy::default());
        }
        let current = a.packed_samplers.as_deref();
        let links = current.or(a.cube_samplers.as_deref());
        let mut states = States::default();
        if let Some(links) = links {
            if links.is_empty() {
                // Positive proof that this row is only gathered.
                return Ok(Policy::default());
            }
            for &row in links {
                states.include(
                    *self
                        .0
                        .get(&(c.key, c.stage, row as usize))
                        .ok_or("missing linked packed filter sampler")?,
                );
            }
        } else {
            // Older entries do not identify all ordinary operands. They
            // also cannot interpret an extended word as a hardware sample.
            let mut candidates = self
                .0
                .iter()
                .filter(|((key, stage, _), _)| *key == c.key && *stage == c.stage);
            states = *candidates
                .next()
                .ok_or("missing ordinary sampler for sampled image")?
                .1;
            for (_, &s) in candidates {
                states.include(s);
            }
        }
        let cube = matches!(
            a.kind,
            Kind::TextureCube { .. } | Kind::TextureCubeArray { .. }
        );
        let mut p = if c.producer == ShaderProducer::NativeDxbc {
            // Token shaders retain their hardware path for other formats.
            // A sampler can be shared between those and a half image.
            let error = states
                .bias_or_aniso
                .then_some("DXBC sampler bias or anisotropy requires a checked float16 pair");
            Policy {
                other: error,
                packed: error,
                ..Policy::default()
            }
        } else {
            states.policy(cube, links.is_some(), current.is_some())
        };
        let rebuild = "float16 filtering requires a rebuilt native library";
        let metadata = "float16 filtering requires checked native image and sampler metadata";
        p.copy_half = a.float16_filter && states.copied && !states.shared;
        // Point spatial and point mip need no arithmetic. Also preserve
        // point spatial on a single-level view with a linear mip sampler.
        // An old library still has to meet every hardware LOD restriction.
        if !a.float16_filter {
            p.half = p.other;
        }
        let error = if !a.float16_filter {
            Some(rebuild)
        } else if states.shared {
            Some(metadata)
        } else {
            None
        };
        let axes = match a.kind {
            Kind::Texture1d { .. } | Kind::Texture1dArray { .. } => 1,
            Kind::Texture2d { .. } | Kind::Texture2dArray { .. } => 2,
            Kind::Texture3d { .. } => 3,
            _ => 0, // cube addressing never selects the sampler border
        };
        for &mask in &states.negative_border[..axes] {
            p.unmarked_signs |= mask;
        }
        if error.is_some() {
            p.hardware_signs = p.unmarked_signs;
        }
        if states.linear || states.mixed {
            p.half = p.half.or(error);
            p.half_unmarked = Some(metadata);
        } else if states.linear_mips {
            p.half_mips = error;
            p.half_mips_unmarked = Some(metadata);
        }
        Ok(p)
    }
}

impl States {
    fn policy(self, cube: bool, linked: bool, current: bool) -> Policy {
        let rebuild = "packed texture sampling requires a rebuilt native DXIL library";
        let metadata =
            "packed texture filtering requires checked native image and sampler metadata";
        let mut p = Policy::default();
        if self.extended && !current {
            p.other = Some("extended sampler bounds require a current linked native DXIL library");
            p.packed = p.other;
        } else if self.needs_reads {
            p.other = Some("sampler bias, anisotropy or instruction MinLOD requires representable native sampler limits on this image");
        }
        if cube {
            if self.mixed || self.extended_linear {
                p.packed = Some("packed cube filtering needs equal spatial filters and representable sampler limits");
            } else if self.needs_reads {
                p.packed = p.other;
            } else if self.linear {
                if !linked || !current && self.legacy_misses_linear {
                    p.packed = Some(rebuild);
                } else if self.shared {
                    p.packed = Some(metadata);
                }
                p.unmarked = Some(metadata);
            }
        } else if !current {
            p.packed = Some(rebuild);
        } else {
            if self.shared {
                p.packed = Some(metadata);
            }
            if self.signed_border {
                p.packed = Some("packed RGB filtering cannot preserve signed border zeros");
            }
            p.unmarked = Some(metadata);
        }
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metal::{
        native::views::sampler_fact,
        resource::SWIZZLE_IDENTITY,
        views::{packed_metadata, sampler_slot, SamplerDesc},
    };
    use objc2_metal::{MTLPixelFormat as Format, MTLTextureType as Texture};

    #[test]
    fn signed_border_masks_follow_indexed_suffixes_and_real_selectors() {
        let red = Policy {
            hardware_signs: 1,
            ..Policy::default()
        };
        let blue = Policy {
            unmarked_signs: 4,
            ..Policy::default()
        };
        let runs = Policy::suffixes(vec![(1, red), (2, blue)]);
        let marker = |s| dxil_metal::native_dxil::packed_filter::half_image(96, s).unwrap() << 32;
        let a = marker([0, 1, 5, 3]); // constants, missing A, G
        let b = marker([4; 4]);
        let r = marker([2; 4]);
        let shared = Slot::texture(1, 0., 0);
        let private = Slot {
            metadata: b,
            ..shared
        };
        assert!(runs[0].1.check_view(96, shared, 1, b).is_ok());
        assert!(runs[1].1.check_view(96, shared, 1, a).is_ok());
        assert!(runs[1].1.check_view(96, shared, 1, b).is_err());
        assert!(runs[1].1.check_view(96, private, 1, b).is_ok());
        assert!(runs[1].1.check_view(96, shared, 1, r).is_err());
    }

    #[test]
    fn indexed_suffixes_keep_all_changes_and_the_first_reason_at_each_start() {
        let unmarked = Policy {
            unmarked: Some("missing metadata"),
            ..Policy::default()
        };
        let packed = Policy {
            packed: Some("first packed reason"),
            ..Policy::default()
        };
        let both = Policy {
            packed: Some("later packed reason"),
            other: Some("ordinary limits"),
            ..Policy::default()
        };
        // Different links may contribute the same restriction repeatedly.
        // At slot 7 both new fields matter, even for copies of earlier slots.
        let rows = vec![
            (7, packed),
            (2, unmarked),
            (7, both),
            (9, both),
            (4, unmarked),
        ];
        let merged = Policy {
            packed: packed.packed,
            unmarked: unmarked.unmarked,
            other: both.other,
            ..Policy::default()
        };
        let runs = Policy::suffixes(rows);
        assert_eq!(runs, [(2, unmarked), (7, merged)]);
        assert_eq!(runs, Policy::suffixes(vec![(2, unmarked), (7, merged)]));
        assert_ne!(runs, Policy::suffixes(vec![(2, unmarked), (6, merged)]));
        assert_ne!(
            runs,
            Policy::suffixes(vec![(2, unmarked), (7, both), (7, packed)])
        );
        assert_eq!(runs[0].1.check(26, Slot::NULL, 1), Err("missing metadata"));
        assert_eq!(
            runs[1].1.check(26, Slot::NULL, 1),
            Err("first packed reason")
        );
        assert_eq!(runs[1].1.check(2, Slot::NULL, 1), Err("ordinary limits"));
    }

    #[test]
    fn packed_views_keep_physical_mapping_and_shared_slots() {
        for ty in [
            Texture::TypeCube,
            Texture::TypeCubeArray,
            Texture::Type2D,
            Texture::Type2DArray,
            Texture::Type3D,
        ] {
            let meta = |fmt, swizzle, native| packed_metadata(fmt, ty, swizzle, native) >> 32;
            let cube = matches!(ty, Texture::TypeCube | Texture::TypeCubeArray);
            assert_eq!(
                meta(Format::RG11B10Float, SWIZZLE_IDENTITY, true),
                if cube { PACKED } else { 0xf81a }
            );
            // A, forced zero, G, forced one.
            assert_eq!(
                meta(Format::RG11B10Float, 0x01030005, true),
                if cube { PACKED } else { 0xd91a }
            );
            assert_eq!(meta(Format::RG11B10Float, SWIZZLE_IDENTITY, false), 0);
            assert_eq!(meta(Format::RGBA32Float, SWIZZLE_IDENTITY, true), 0);
        }
    }

    #[test]
    fn packed_links_require_the_actual_sampler_and_legacy_cube_word() {
        let image = Slot {
            metadata: PACKED << 32,
            ..Slot::NULL
        };
        for filter in [0, 1, 0x14, 0x15, 0x55, 0x11, 0x05] {
            for address in [[3; 3], [1, 2, 4]] {
                let d = SamplerDesc {
                    filter,
                    address,
                    mip_lod_bias: -0.25,
                    max_anisotropy: 4,
                    max_lod: f32::MAX,
                    ..Default::default()
                };
                let fact = sampler_fact(&d).unwrap();
                let native = sampler_slot(7, &d, true);
                let shared = sampler_slot(7, &d, false);
                assert_eq!(shared, Slot::sampler(7, d.mip_lod_bias));
                assert_eq!(native.metadata as u32, d.mip_lod_bias.to_bits());
                let s = States::checked(fact, native, false).unwrap();
                let old = States::checked(fact, shared, false).unwrap();
                let point = filter <= 1;
                let mixed = matches!(filter, 0x11 | 0x05);
                assert!(s.policy(false, true, true).check(26, image, 1).is_ok());
                assert!(s
                    .policy(false, true, true)
                    .check(26, Slot::NULL, 1)
                    .is_err());
                assert!(old.policy(false, true, true).check(26, image, 1).is_err());
                assert_eq!(
                    s.policy(true, true, true).check(26, image, 1).is_ok(),
                    !mixed
                );
                assert_eq!(
                    s.policy(true, true, false).check(26, image, 1).is_ok(),
                    point || !mixed && address == [3; 3]
                );
                assert_eq!(
                    s.policy(true, false, false).check(26, image, 1).is_ok(),
                    point
                );
                assert_eq!(
                    old.policy(true, true, true).check(26, image, 1).is_ok(),
                    point
                );
                assert_eq!(
                    s.policy(false, true, true).check(2, Slot::NULL, 1).is_err(),
                    mixed
                );
                let changed = Slot {
                    texture_view_id: native.texture_view_id ^ LINEAR,
                    ..native
                };
                assert!(States::checked(fact, changed, false).is_err());
            }
        }
    }
}
