//! A shader can require a different Metal texture type at one table slot.
//! Reserve private root storage at recording. Only submission knows which
//! volatile slots need a sibling view. Never rewrite a guest descriptor.
use super::{
    cube,
    guarded::Shared,
    record::{Check, Source},
    registry::{Pins, Registry},
    slice,
};
use dxil_metal::{native_dxil::Binding, runtime::DescriptorTableEntry as Slot};
use objc2_metal::MTLBuffer;
use std::{
    collections::BTreeMap,
    sync::{Arc, Once},
};

pub(in crate::metal) struct Arguments {
    buffer: Arc<Shared>,
    bound: Box<[u8]>,
    // An indexed draw binds a tagged template. Participating stages then
    // fetch ordinary descriptors from a second, untagged image. Preserve
    // both, including every tag and all indirect patch destinations.
    ordinary: Option<(usize, Box<[u8]>)>,
}

impl Arguments {
    pub(super) fn new(image: &[u8]) -> Result<Arc<Self>, String> {
        Ok(Arc::new(Self {
            buffer: Arc::new(Shared::new(image.len())?),
            bound: image.into(),
            ordinary: None,
        }))
    }

    pub(super) fn indexed(
        buffer: Arc<Shared>,
        bound: &[u8],
        stride: usize,
        original: &[u8],
    ) -> Arc<Self> {
        Arc::new(Self {
            buffer,
            bound: bound.into(),
            ordinary: Some((stride, original.into())),
        })
    }

    pub(super) fn address(&self) -> u64 {
        self.buffer.0.gpuAddress()
    }
}

pub(super) struct Published {
    _args: Arc<Arguments>,
    _tables: Vec<(usize, Shared)>,
}

// Root byte offset -> relative slot -> exact replacement ID. Different
// parameters may legitimately need different views of the same heap slot.
#[derive(Default)]
pub(super) struct Selection(BTreeMap<u32, BTreeMap<u32, u64>>);

impl Selection {
    pub(super) fn projects(&self, binding: Binding) -> bool {
        matches!(binding, Binding::Table { offset, .. } if self.0.contains_key(&offset))
    }

    pub(super) fn insert(&mut self, binding: Binding, id: u64) -> Result<(), String> {
        let Binding::Table { offset, index } = binding else {
            return Err("a projected view needs a root table".into());
        };
        if self
            .0
            .entry(offset)
            .or_default()
            .insert(index, id)
            .is_some_and(|old| old != id)
        {
            return Err("conflicting projected views at one table slot".into());
        }
        Ok(())
    }

    pub(super) fn publish(
        self,
        args: &Arc<Arguments>,
        checks: &[Check],
        live: &Registry,
        keep: &mut Pins,
    ) -> Result<(), String> {
        let mut tables = Vec::new();
        for (offset, ids) in self.0 {
            // Indexed draw publication proved a separate live directory
            // for every guarded range sharing this parameter. Never copy
            // those sparse ranges, including unwritten slots.
            let rows = checks.iter().filter(|c| {
                matches!(c.access.binding, Binding::Table { offset: o, .. } if o == offset)
                    && !(args.ordinary.is_some() && c.access.indexed_draw.is_some())
            });
            let mut count = 0;
            for c in rows.clone() {
                if c.access.guarded_index() {
                    return Err("cannot copy a guarded indexed range into a projected table".into());
                }
                let span = c
                    .access
                    .descriptor_range(u32::MAX)
                    .map_err(|e| e.to_string())?;
                if ids.range(span.clone()).next().is_some()
                    && !cube::eligible(c)
                    && !slice::eligible(c)
                {
                    return Err(if c.stage == dxil_metal::ShaderStage::Compute {
                        "another shader access requires the original cube-array slot"
                    } else {
                        "another shader access requires the original 2D slot"
                    }
                    .into());
                }
                // An ordered argument can require storage past a narrowed selection.
                count = count.max(span.end).max(c.required_slots);
            }
            let copy = Shared::new(count as usize * size_of::<Slot>())?;
            let dst = copy.0.contents().as_ptr().cast::<Slot>();
            // Still under the registry read lock. Never read holes between
            // admitted ranges. They can be changing even during submission.
            for c in rows {
                let Source::Table { heap, table } = c.source else {
                    return Err("missing original descriptor table".into());
                };
                for (i, _, mut slot) in
                    live.slots(heap, table, &c.access, c.required_slots, keep)?
                {
                    if let Some(&id) = ids.get(&i) {
                        slot.texture_view_id = id;
                    }
                    if i >= count {
                        return Err("projected slot outside the admitted ranges".into());
                    }
                    // Fresh exclusive shared allocation with room for count slots.
                    unsafe { dst.add(i as usize).write(slot) };
                }
            }
            tables.push((offset as usize, copy));
        }
        // The exclusive submission claim protects both images. Restore
        // even when a retry no longer needs a projection. A previous batch
        // could have failed after publication and released its tables.
        let restore = |start: usize, original: &[u8]| -> Result<(), String> {
            let b = &args.buffer.0;
            if start + original.len() > b.length() {
                return Err("private root outside allocation".into());
            }
            let image = unsafe {
                std::slice::from_raw_parts_mut(
                    b.contents().as_ptr().cast::<u8>().add(start),
                    original.len(),
                )
            };
            image.copy_from_slice(original);
            for (at, copy) in &tables {
                let word = image
                    .get_mut(*at..*at + 8)
                    .ok_or("projected table outside root image")?;
                // Only directory tags differ between the two templates.
                // Keep the tag in the bound image. The shader follows it
                // to the ordinary image, where it gets the private table.
                if start == 0
                    && args
                        .ordinary
                        .as_ref()
                        .is_some_and(|(_, bytes)| bytes.get(*at..*at + 8) != Some(&*word))
                {
                    continue;
                }
                word.copy_from_slice(&copy.0.gpuAddress().to_le_bytes());
            }
            Ok(())
        };
        restore(0, &args.bound)?;
        if let Some((stride, original)) = &args.ordinary {
            restore(*stride, original)?;
        }
        if !tables.is_empty() {
            if checks.iter().any(cube::eligible) {
                static ONCE: Once = Once::new();
                ONCE.call_once(|| log::warn!(target: "d3d",
                    "native compute uses an exact six-face Metal cube for a one-cube array SRV. D3D does not guarantee this dimension mismatch"));
            } else {
                static ONCE: Once = Once::new();
                ONCE.call_once(|| log::warn!(target: "d3d",
                    "native draw reads a 2D SRV as a one-layer Metal array. D3D does not guarantee this dimension mismatch"));
            }
        }
        keep.tables.push(Published {
            _args: args.clone(),
            _tables: tables,
        });
        Ok(())
    }
}
