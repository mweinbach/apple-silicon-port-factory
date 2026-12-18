//! The same guest heap can feed MSC and native PSOs. Only a private
//! root can add native filter words. Select the actual pairs under the
//! submission lock, then run normal admission on every affected use,
//! including other stages which alias a promoted sampler. The original
//! IDs, placement, residency and publication checks still use guest bytes.
use super::{Binding, Check, Pins, Registry, Selection, Slot, Source};
use crate::metal::native::registry;
use std::collections::BTreeSet;

pub(in crate::metal::native) fn shared_filter(c: &Check) -> bool {
    !c.compat
        && c.access.float16_filter
        && matches!(c.access.binding, Binding::Table { .. })
        && !registry::native_sampler_layout()
}

fn location(binding: Binding) -> Option<(u32, u32)> {
    match binding {
        Binding::Table { offset, index } | Binding::StaticSampler { offset, index } => {
            Some((offset, index))
        }
        _ => None,
    }
}

impl Selection {
    pub(in crate::metal::native) fn filter_slot(
        &self,
        binding: Binding,
        original: Slot,
    ) -> Result<Slot, &'static str> {
        let replacement = location(binding).and_then(|(o, i)| self.slots.get(&o)?.get(&i)?.filter);
        match replacement {
            Some((expected, slot)) if expected == original => Ok(slot),
            Some(_) => Err("private filter slot lost its original publication"),
            None => Ok(original),
        }
    }

    pub(in crate::metal::native) fn select_filters(
        &mut self,
        checks: &[Check],
        indexed: &[std::ops::Range<usize>],
        live: &Registry,
        keep: &mut Pins,
    ) -> Result<(), String> {
        if !checks.iter().any(shared_filter) {
            return Ok(());
        }
        let mut edits = Vec::new();
        let mut samplers = BTreeSet::new();
        for c in checks.iter().filter(|c| shared_filter(c)) {
            let Source::Table { heap, table } = c.source else {
                continue;
            };
            let Binding::Table { offset, .. } = c.access.binding else {
                continue;
            };
            let mut link = || {
                for &row in c.access.packed_samplers.as_deref().unwrap_or_default() {
                    samplers.insert((c.key, c.stage, row as usize));
                }
            };
            if c.access.guarded_texture {
                // Never enumerate the holes of an indexed range. Its
                // private directory, keyed by the final sampler policy,
                // will insert the high word only after validating the slot.
                if let Some(range) = live
                    .indexed_range(heap, table, &c.access, keep)
                    .map_err(|e| c.diagnostic(e))?
                {
                    if live.indexed_half(&range, &c.access) {
                        link();
                    }
                    continue;
                }
                // An unmanaged range follows the ordinary root. Every
                // slot must pass full admission before it can be copied.
            }
            for (i, address, slot) in live
                .slots(heap, table, &c.access, c.required_slots, keep)
                .map_err(|e| c.diagnostic(e))?
            {
                if slot.texture_view_id == 0 || slot.gpu_va != 0 || slot.metadata >> 32 != 0 {
                    continue;
                }
                // Selection never admits a slot. Leave invalid publications
                // to Check::descriptor so it reports the shader and index.
                let Ok(exact) = live.written_view(Some(address), &c.access, slot, indexed) else {
                    continue;
                };
                let Some(half_metadata) = live.half_metadata(slot, exact) else {
                    continue;
                };
                let private = Slot {
                    metadata: slot.metadata | half_metadata,
                    ..slot
                };
                edits.push((offset, i, slot, private));
                link();
            }
        }
        // Commit the edits together or leave ordinary shared admission
        // intact. In particular an ambiguous shared point-only sampler
        // can still work, whereas a weighted use will fail visibly there.
        for c in checks {
            if !samplers.remove(&(c.key, c.stage, c.row)) {
                continue;
            }
            let Some((offset, index)) = location(c.access.binding) else {
                return Ok(());
            };
            let mut promote = |i, slot: Slot, address| -> Result<bool, String> {
                let fact = c.sampler_fact(live, slot, address).map_err(|e| {
                    let source = match c.source {
                        Source::Table { heap, table } => {
                            format!("heap {:#x} table {table:#x}", heap.base)
                        }
                        _ => "static sampler".into(),
                    };
                    c.diagnostic(format!("{source} slot {i}: {e}"))
                })?;
                let Some((spatial, metadata)) = fact.native_words else {
                    return Ok(false);
                };
                if slot.texture_view_id != 0
                    || slot.metadata != u64::from(metadata as u32)
                    || metadata >> 32 == 0
                {
                    return Ok(false);
                }
                let private = Slot {
                    texture_view_id: spatial,
                    metadata,
                    ..slot
                };
                edits.push((offset, i, slot, private));
                Ok(true)
            };
            match c.source {
                Source::Static(ref saved) => {
                    if !promote(index, saved.entry, None)? {
                        return Ok(());
                    }
                }
                Source::Table { heap, table } => {
                    for (i, address, slot) in live
                        .slots(heap, table, &c.access, c.required_slots, keep)
                        .map_err(|e| c.diagnostic(e))?
                    {
                        if !promote(i, slot, Some(address))? {
                            return Ok(());
                        }
                    }
                }
                Source::Root(_) => return Err(c.diagnostic("expected a sampler slot".into())),
            }
        }
        if !samplers.is_empty() {
            return Err("native descriptor admission: missing private filter sampler".into());
        }
        for (offset, i, original, private) in edits {
            let entry = self.slots.entry(offset).or_default().entry(i).or_default();
            let pair = (original, private);
            if entry.filter.replace(pair).is_some_and(|old| old != pair) {
                return Err("native descriptor admission: conflicting private filter slots".into());
            }
        }
        Ok(())
    }
}
