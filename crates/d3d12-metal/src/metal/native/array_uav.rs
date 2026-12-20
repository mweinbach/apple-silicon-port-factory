//! Check fixed DXIL array UAV selections and shared writable views.
//! The optional interpretation of a 2D UAV as a one-layer array has a
//! D3D dimension mismatch. Both paths address a real Metal array.
use super::{aliases::Mode, record::Check, registry::Generation};
use crate::{
    format::{self, support1},
    format_ext::{view_cast_ok, ViewKind},
    metal::resource::{ViewKey, SWIZZLE_IDENTITY},
    types::{dim, resource_flags, ResourceDesc},
};
use dxil_metal::{
    native_dxil::{Binding, ResourceAccess, ResourceKind},
    DescriptorRangeType as Class, ShaderProducer, ShaderStage,
};
use objc2_metal::MTLTextureType;
use std::collections::HashMap;

// A constant selection inside a descriptor array also names one exact
// register. Do not extrapolate from a runtime index or a dispatch size.
pub(in crate::metal) fn fixed(a: &ResourceAccess) -> bool {
    a.class == Class::Uav
        && matches!(a.kind, ResourceKind::Texture2dArray { .. })
        && matches!(a.binding, Binding::Table { .. })
        && a.count == Some(1)
        && a.index_value.is_none()
        && a.root_index.is_none()
        && !a.nonuniform
        && (a.read || a.write)
        && !a.sampled
        && !a.comparison
        && !a.atomic
        && !a.counter
        && !a.raster_ordered
}

pub(super) fn eligible(c: &Check) -> bool {
    c.producer == ShaderProducer::NativeDxil && c.stage == ShaderStage::Compute && fixed(&c.access)
}

// Source-side candidate only. A capture cannot vouch for the execution
// device, the final managed slot, or the Metal view copied into that slot.
pub(in crate::metal) fn additional(dxgi: u32, a: &ResourceAccess) -> bool {
    fixed(a)
        && super::read_write::array_components(dxgi).contains(&a.kind.texture_component().unwrap())
        && (a.texel_load || a.write)
}

// The shader loads one opaque texture ID through the same root table.
// Both accesses must already use read_write and agree on the texel type.
// The ordinary store has group scope in both languages. Device visibility
// still requires coherent accesses and synchronization. Never infer a
// publication edge from a shared ID, a ticket or the dispatch dimensions.
// A single argument can also have separate ordinary load and store rows.
// Intersect both possibilities over the *whole* set, in capture and live.
#[derive(Clone, Copy)]
pub(in crate::metal) struct Agreement {
    single: Option<(Binding, u32, bool)>,
    shared: Option<(u32, u32)>,
}

impl Agreement {
    // Both callers have established fixed(a).
    pub(in crate::metal) fn new(a: &ResourceAccess, read_write: bool) -> Self {
        let Binding::Table { offset, .. } = a.binding else {
            unreachable!()
        };
        let component = a.kind.texture_component().unwrap();
        Self {
            single: Some((a.binding, component, a.globally_coherent)),
            shared: (read_write && (a.globally_coherent || (a.write && !a.read)))
                .then_some((offset, component)),
        }
    }

    pub(in crate::metal) fn include(&mut self, other: Self) {
        if self.single != other.single {
            self.single = None;
        }
        if self.shared != other.shared {
            self.shared = None;
        }
    }

    pub(in crate::metal) fn compatible(self) -> bool {
        self.single.is_some() || self.shared.is_some()
    }
}

// Qualify every use of the actual pool ID before combining modes. A
// pairwise exception in the interval sweep could hide an incompatible
// third access behind an equal or longer span.
#[derive(Default)]
pub(super) struct Shared {
    images: HashMap<
        u64,
        Option<(Generation, Agreement)>,
        std::hash::BuildHasherDefault<crate::metal::resource::U64MixHasher>,
    >,
}

impl Shared {
    // The additional format needs agreement even between ordinary slots.
    // Other formats only consult the shared key for mixed coherence below.
    pub(super) fn note(&mut self, c: &Check, id: u64, exact: Option<Generation>) -> bool {
        let Some(generation) = exact.filter(|_| eligible(c)) else {
            self.images.insert(id, None);
            return false;
        };
        let key = Agreement::new(&c.access, c.needs_read_write);
        let previous = self.images.entry(id).or_insert(Some((generation, key)));
        match previous {
            Some((g, agreement)) if *g == generation => {
                agreement.include(key);
                agreement.compatible()
            }
            _ => {
                *previous = None;
                false
            }
        }
    }

    pub(super) fn mode(&self, mode: Mode) -> Mode {
        let Mode::CoherentTexture(id) = mode else {
            return mode;
        };
        match self.images.get(&id) {
            Some(Some((_, agreement))) if agreement.shared.is_some() => {
                Mode::TextureUav(id, ShaderStage::Compute)
            }
            _ => mode,
        }
    }
}

// No texture is created. Validate the meaningful fields of the original
// explicit description even when the program never selects this member.
fn null_support(w: [u32; 6], component: u32) -> Option<u32> {
    let [dxgi, dimension, mip, first, count, plane] = w;
    let shape = match dimension {
        4 => first == 0, // PlaneSlice
        5 => {
            plane == 0 && first < 2048 && (count == u32::MAX || (1..=2048 - first).contains(&count))
        }
        _ => false,
    };
    let (support, extra) = format::support(dxgi);
    let need = support1::TEXTURE2D | support1::TYPED_UNORDERED_ACCESS_VIEW;
    (shape
        && mip < 15
        && view_cast_ok(dxgi, dxgi, ViewKind::Uav)
        && format::info(dxgi).planes == 1
        && support & need == need
        && super::validate::check_component(component, dxgi).is_ok())
    .then_some(extra)
}

#[cfg(any(target_os = "macos", test))]
pub(in crate::metal) fn unselected_null(w: [u32; 6], component: u32) -> bool {
    null_support(w, component).is_some_and(|bits| bits & format::support2::UAV_TYPED_STORE != 0)
}

// For a selected 2D null only an ordinary store is proved. The native
// null check discards it regardless of coordinates.
pub(in crate::metal) fn null_matches(w: [u32; 6], a: &ResourceAccess) -> bool {
    fixed(a)
        && (w[1] != 4 || a.write && !a.read && !a.globally_coherent)
        && null_support(w, a.kind.texture_component().unwrap()).is_some_and(|extra| {
            (!a.write || extra & format::support2::UAV_TYPED_STORE != 0)
                && (!a.texel_load
                    || extra & format::support2::UAV_TYPED_LOAD != 0
                    || additional(w[0], a))
        })
}

// Reconstruct the source independently of the Metal descriptor. Unused
// union bytes do not belong to D3D12_TEX2D_UAV. A default UAV selects mip 0.
pub(in crate::metal) fn view_key(
    d: ResourceDesc,
    words: Option<[u32; 6]>,
) -> Option<(u32, ViewKey)> {
    let layers = d.array_size();
    let default = if layers == 1 { 4 } else { 5 };
    let [fmt, dimension, mip, first, count, plane] =
        words.unwrap_or([d.Format, default, 0, 0, layers, 0]);
    let (ty, slices) = match dimension {
        4 if layers == 1 && first == 0 => (MTLTextureType::Type2D, (0, 1)),
        5 if plane == 0 && first < layers && (1..=layers - first).contains(&count) => {
            (MTLTextureType::Type2DArray, (first, count))
        }
        _ => return None,
    };
    let dxgi = if fmt == 0 { d.Format } else { fmt };
    let need = support1::TEXTURE2D | support1::TYPED_UNORDERED_ACCESS_VIEW;
    if d.Dimension != dim::TEXTURE2D
        || d.DepthOrArraySize == 0
        || d.SampleCount != 1
        || d.SampleQuality != 0
        || d.Flags & resource_flags::ALLOW_UNORDERED_ACCESS == 0
        || d.Flags & resource_flags::ALLOW_DEPTH_STENCIL != 0
        || mip >= d.mip_levels()
        || !view_cast_ok(d.Format, dxgi, ViewKind::Uav)
        || format::info(dxgi).planes != 1
        || format::support(dxgi).0 & need != need
    {
        return None;
    }
    Some((
        dxgi,
        ViewKey {
            format: format::info(dxgi).mtl.0,
            ty: ty.0,
            mips: (mip, 1),
            slices,
            swizzle: SWIZZLE_IDENTITY,
            min_lod_bits: 0,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dxil_metal::{
        native_dxil::{translate, RootIndex},
        CompileOptions, CompileRequest, DescriptorRange, RootParameter, RootParameterKind,
        RootSignature, RootSignatureDesc, RootSignatureVersion,
    };

    fn accesses(shader: &[u8]) -> Vec<ResourceAccess> {
        let range = DescriptorRange {
            range_type: Class::Uav,
            num_descriptors: 6,
            base_shader_register: 0,
            register_space: 0,
            flags: 0,
            offset_in_descriptors_from_table_start: 1,
        };
        let rs = RootSignature::new_deferred(RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            flags: 0,
            parameters: vec![RootParameter {
                visibility: 0,
                kind: RootParameterKind::DescriptorTable(vec![range]),
            }],
            static_samplers: vec![],
        });
        translate(
            &CompileRequest::new(shader, Some(&rs), &CompileOptions::default())
                .stage(ShaderStage::Compute),
        )
        .unwrap()
        .access
    }

    #[test]
    fn an_unselected_null_still_needs_a_typed_compatible_view() {
        assert!(unselected_null([28, 4, 0, 0, 0, 0], 9));
        assert!(unselected_null([49, 5, 14, 2047, 1, 0], 14));
        assert!(unselected_null([26, 5, 0, 0, 6, 0], 9));
        assert!(!unselected_null([26, 5, 0, 0, 6, 0], 14));
        for w in [
            [0, 4, 0, 0, 0, 0],
            [48, 5, 0, 0, 1, 0],
            [50, 4, 0, 0, 0, 0],
            [28, 8, 0, 0, 1, 0],
            [28, 4, 15, 0, 0, 0],
            [28, 4, 0, 1, 0, 0],
            [28, 5, 0, 0, 0, 0],
            [28, 5, 0, 2047, 2, 0],
            [28, 5, 0, u32::MAX, 1, 0],
            [28, 5, 0, 0, 1, 1],
        ] {
            assert!(!unselected_null(w, 9), "{w:?}");
        }
    }

    #[test]
    fn additional_formats_require_fixed_matching_array_texels() {
        for (shader, component) in [
            (
                include_bytes!("../../../tests/fixtures/rg8_array_float.cs.dxil").as_slice(),
                9,
            ),
            (
                include_bytes!("../../../tests/fixtures/rg8_array_unorm.cs.dxil").as_slice(),
                14,
            ),
        ] {
            let rows = accesses(shader);
            for a in &rows {
                if a.register == 5 {
                    assert!(!additional(49, a));
                    assert!(!additional(26, a));
                    continue;
                }
                assert_eq!(a.kind.texture_component(), Some(component));
                assert!(a.needs_texture_read_write(&rows));
                assert!(additional(49, a));
                assert_eq!(additional(26, a), component == 9);
                assert_eq!(null_matches([26, 5, 0, 0, 6, 0], a), component == 9);
                for dxgi in [0, 35, 48, 50, 51] {
                    assert!(!additional(dxgi, a));
                }
                assert!(null_matches([49, 5, 0, 0, 1, 0], a));
                assert_eq!(
                    null_matches([49, 4, 0, 0, 0, 0], a),
                    a.write && !a.read && !a.globally_coherent
                );
                assert!(!null_matches([50, 5, 0, 0, 1, 0], a));
                assert!(!null_matches([49, 5, 0, 0, 1, 1], a));
            }
            let load = rows
                .iter()
                .find(|a| a.register == 0 && a.texel_load)
                .unwrap();
            let bad: &[fn(&mut ResourceAccess)] = &[
                |a| a.kind = ResourceKind::Texture2d { component: 9 },
                |a| a.kind = ResourceKind::Texture2dArray { component: 5 },
                |a| a.kind = ResourceKind::Texture2dArray { component: 13 },
                |a| a.class = Class::Srv,
                |a| a.binding = Binding::Heap { index: 1 },
                |a| a.count = None,
                |a| a.count = Some(2),
                |a| a.index_value = Some(1),
                |a| {
                    a.root_index = Some(RootIndex {
                        offset: 0,
                        shift: 0,
                        mask: 1,
                        add: 0,
                    })
                },
                |a| a.nonuniform = true,
                |a| a.texel_load = false,
                |a| a.sampled = true,
                |a| a.comparison = true,
                |a| a.atomic = true,
                |a| a.counter = true,
                |a| a.raster_ordered = true,
            ];
            for change in bad {
                let mut a = load.clone();
                change(&mut a);
                assert!(!additional(49, &a), "{a:?}");
                assert!(!additional(26, &a), "{a:?}");
            }
        }
    }

    #[test]
    fn sharing_requires_one_agreement_for_all_accesses() {
        let rows = accesses(include_bytes!(
            "../../../tests/fixtures/rg8_array_float.cs.dxil"
        ));
        let row = |r| rows.iter().find(|a| a.register == r).unwrap();
        let load = row(0);
        let store = row(2);
        let coherent = row(3);
        let agree = |uses: &[(&ResourceAccess, bool)]| {
            let mut all = Agreement::new(uses[0].0, uses[0].1);
            for &(a, rw) in &uses[1..] {
                all.include(Agreement::new(a, rw));
            }
            all.compatible()
        };
        let mut same = load.clone();
        same.binding = store.binding;
        assert!(agree(&[(store, true), (&same, true)]));
        assert!(agree(&[(store, true), (coherent, true)]));
        // The first pair can use a single argument. The second pair can
        // share a table. Neither rule covers all three together.
        assert!(!agree(&[(&same, true), (store, true), (coherent, true)]));
        assert!(!agree(&[(coherent, true), (store, true), (&same, true)]));
        assert!(!agree(&[(load, true), (store, true)]));
        assert!(!agree(&[(store, false), (coherent, true)]));
        let mut other = coherent.clone();
        other.binding = Binding::Table {
            offset: 8,
            index: 4,
        };
        assert!(!agree(&[(store, true), (&other, true)]));
        let mut other = coherent.clone();
        other.kind = ResourceKind::Texture2dArray { component: 14 };
        assert!(!agree(&[(store, true), (&other, true)]));
    }

    #[test]
    fn require_one_color_image_and_an_exact_writable_mip() {
        let d = ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 16,
            Height: 8,
            DepthOrArraySize: 1,
            MipLevels: 5,
            SampleCount: 1,
            Format: 10,
            Flags: resource_flags::ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let (fmt, key) = view_key(d, None).unwrap();
        assert_eq!(fmt, 10);
        assert_eq!(key.mips, (0, 1));
        assert_eq!(view_key(d, Some([0, 4, 0, 0, 123, 456])), Some((fmt, key)));
        let typed = Some([10, 4, 4, 0, 0, 0]);
        let family = ResourceDesc { Format: 9, ..d };
        assert_eq!(view_key(family, typed).unwrap().1.mips, (4, 1));
        assert_eq!(view_key(family, None), None);
        for w in [[10, 5, 0, 0], [10, 4, 5, 0], [10, 4, 0, 1], [41, 4, 0, 0]] {
            assert_eq!(view_key(d, Some([w[0], w[1], w[2], w[3], 0, 0])), None);
        }
        let two = ResourceDesc {
            DepthOrArraySize: 2,
            ..d
        };
        assert_eq!(view_key(two, typed), None);
        assert_eq!(view_key(two, None).unwrap().1.slices, (0, 2));
        assert_eq!(
            view_key(two, Some([10, 5, 4, 1, 1, 0])).unwrap().1.slices,
            (1, 1)
        );
        assert_eq!(view_key(two, Some([10, 5, 4, 1, 2, 0])), None);
        for bad in [
            ResourceDesc {
                Dimension: dim::TEXTURE1D,
                ..d
            },
            ResourceDesc {
                DepthOrArraySize: 0,
                ..d
            },
            ResourceDesc {
                SampleCount: 4,
                ..d
            },
            ResourceDesc {
                SampleQuality: 1,
                ..d
            },
            ResourceDesc { Flags: 0, ..d },
            ResourceDesc { Format: 40, ..d },
            ResourceDesc { Format: 29, ..d },
        ] {
            assert_eq!(view_key(bad, None), None);
        }
    }
}
