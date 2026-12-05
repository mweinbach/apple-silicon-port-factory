//! A D3D line sample has no portable result on a 2D array SRV. Follow the
//! typed array interpretation of Metal Shader Converter's forceTextureArray
//! option. Both it and native DXIL sample at (u, 0.5). Its explicit layer
//! is zero relative to the view. Give native DXIL a real 2D sibling.
//! See NATIVE_HEAP_LINES.md for the admission rules and typed control.
use super::{
    aliases::{Aliases, Mode},
    guarded::Shared,
    record::{Check, Source},
    registry::{BoundHeap, Pins},
    views::View,
    Plan, Step,
};
use crate::{format, metal::resource::ViewKey};
use dxil_metal::{
    native_dxil::{Binding, ResourceKind, SamplerLod},
    runtime::DescriptorTableEntry as Slot,
    DescriptorRangeType as Class, ShaderProducer, ShaderStage,
};
use objc2_metal::{MTLBuffer, MTLTextureType};
use std::{
    collections::BTreeMap,
    sync::{Arc, Once},
};

pub(super) fn color_format(dxgi: u32) -> bool {
    matches!(dxgi, 71 | 72) // BC1_UNORM and BC1_UNORM_SRGB
}

fn sample(c: &Check) -> bool {
    let a = &c.access;
    c.producer == ShaderProducer::NativeDxil
        && c.stage == ShaderStage::Fragment
        && matches!(a.binding, Binding::Heap { .. })
        && c.known_index
        && a.count == Some(1)
        && !a.nonuniform
        && a.class == Class::Srv
        && matches!(a.kind, ResourceKind::Texture1d { component: 9 })
        && a.read
        && a.sampled
        && !a.texel_load
        && !a.comparison
        && !a.write
        && !a.atomic
        && !a.counter
        && !a.globally_coherent
        && !a.raster_ordered
        && a.mip_guard.is_none()
        && a.inactive.is_none()
        && !a.guarded_index()
        && a.indexed_draw.is_none()
}

// Both stages see this address. Only share it between draws on the same
// heap when every common index needs the same interpretation. A table
// pointing into that very heap continues to see its own ordinary slots.
pub(in crate::metal) struct Heap {
    buffer: Shared,
}

pub(super) struct Layout {
    source: BoundHeap,
    // A true entry may need a line view. A false entry must stay unchanged.
    lines: BTreeMap<u32, bool>,
    heap: Arc<Heap>,
}

fn layout(checks: &[Check]) -> Option<(BoundHeap, BTreeMap<u32, bool>)> {
    if !checks.iter().any(sample) {
        return None;
    }
    let mut source = None;
    let mut lines = BTreeMap::new();
    let mut sampler = false;
    for c in checks {
        let a = &c.access;
        if c.stage == ShaderStage::Fragment && a.class == Class::Sampler {
            if a.sampler_lod != SamplerLod::DimensionAware || !c.known_index || a.count != Some(1) {
                return None;
            }
            sampler = true;
        }
        let Binding::Heap { index } = a.binding else {
            continue;
        };
        if a.class == Class::Sampler {
            continue;
        }
        if !c.known_index || a.count != Some(1) || a.guarded_index() || a.indexed_draw.is_some() {
            return None;
        }
        let Source::Table { heap, table } = c.source else {
            return None;
        };
        let line = sample(c);
        if table != heap.base
            || *source.get_or_insert(heap) != heap
            || lines.insert(index, line).is_some_and(|old| old != line)
        {
            return None;
        }
    }
    sampler.then_some((source?, lines))
}

impl Plan {
    // Reserve an address for the direct draw while recording, even when
    // today's descriptors all match. Admission fills every reachable slot
    // anew from the validated bytes on each attempt to submit the list.
    pub(in crate::metal) fn line_heap(&mut self, start: usize) -> Result<Option<u64>, String> {
        let Some((source, lines)) = layout(&self.checks[start..]) else {
            return Ok(None);
        };
        let Some(Step::Group(group)) = self.steps.last_mut() else {
            return Err("missing native draw for private resource heap".into());
        };
        let count = *lines.last_key_value().unwrap().0 as usize + 1;
        let compatible = self.line_cache.as_mut().filter(|l| {
            l.source == source
                && l.heap.buffer.0.length() / size_of::<Slot>() >= count
                && lines
                    .iter()
                    .all(|(i, v)| l.lines.get(i).is_none_or(|old| old == v))
        });
        let layout = if let Some(l) = compatible {
            l
        } else {
            // A missing heap or out-of-range index still gets the ordinary
            // admission error. Never allocate based on an unchecked index.
            let Some(limit) = source
                .resource_count()
                .map(|n| n as usize)
                .filter(|n| *n >= count)
            else {
                return Ok(None);
            };
            let bytes = count.next_power_of_two().min(limit) * size_of::<Slot>();
            self.line_cache.insert(Layout {
                source,
                lines: BTreeMap::new(),
                heap: Arc::new(Heap {
                    buffer: Shared::new(bytes)?,
                }),
            })
        };
        layout.lines.extend(lines);
        group.line_heap = Some(layout.heap.clone());
        Ok(Some(layout.heap.buffer.0.gpuAddress()))
    }
}

impl Heap {
    pub(super) fn write(&self, index: u32, slot: Slot) -> Result<(), String> {
        let b = &self.buffer.0;
        if index as usize >= b.length() / size_of::<Slot>() {
            return Err("direct descriptor outside private resource heap".into());
        }
        // Only the exclusive submission claimant writes. The queue retains
        // the allocation and every referenced resource through completion.
        unsafe {
            b.contents()
                .as_ptr()
                .cast::<Slot>()
                .add(index as usize)
                .write(slot)
        };
        Ok(())
    }
}

pub(super) fn project(
    c: &Check,
    slot: Slot,
    owner: usize,
    view: &View,
    keep: &Pins,
    aliases: &mut Aliases,
    origin: super::aliases::Origin,
) -> Result<bool, String> {
    let Some(heap) = &aliases.line_heap else {
        return Ok(false);
    };
    let Binding::Heap { index } = c.access.binding else {
        return Ok(false);
    };
    let View::Texture {
        ty: MTLTextureType::Type2DArray,
        dxgi,
        depth: false,
        plane_source: None,
        readable: true,
        projection_swizzle: Some(swizzle),
        mips,
        slices,
        ..
    } = *view
    else {
        return Ok(false);
    };
    if !sample(c)
        || !color_format(dxgi)
        || slot.metadata != 0
        || format::support(dxgi).0 & format::support1::SHADER_SAMPLE == 0
    {
        return Ok(false);
    }
    super::validate::format(c, 9, dxgi, false, false)?;
    let texture_view_id = keep.sample_line(
        owner,
        slot.texture_view_id,
        ViewKey {
            format: format::info(dxgi).mtl.0,
            ty: MTLTextureType::Type2DArray.0,
            mips,
            slices,
            swizzle,
            min_lod_bits: 0,
        },
    )?;
    heap.write(
        index,
        Slot {
            texture_view_id,
            ..slot
        },
    )?;
    // Retain the whole original interval in overlap and placement checks.
    aliases.texture_from(owner, mips, slices, Mode::Read, origin);
    static WARN: Once = Once::new();
    WARN.call_once(|| {
        log::warn!(target: "d3d",
            "native fragment samples a BC1 Texture2DArray SRV as Texture1D if reached \
             (shader {:032x}, heap slot {index}, DXGI {dxgi}). Following Metal Shader Converter \
             array compatibility at (u, 0.5) in the first visible layer ({}). \
             D3D does not guarantee a value for this dimension mismatch.",
            c.key, slices.0);
    });
    Ok(true)
}
