//! A structured UAV counter joins two independently owned allocations.
//! Its opaque texture ID is neither a GPU address nor a lifetime guarantee.
use super::{registry, Class, Pins, Registry, Resident, Resource, Slot};
use dxil_metal::native_dxil::{CounterView, ResourceAccess, ResourceKind as Kind};
use std::{collections::hash_map::Entry, sync::Arc};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Fact {
    stride: u32,
    address: u64,
    view: CounterView,
}

pub(super) struct Counter {
    data: Arc<Resident>,
    counter: Arc<Resident>,
    fact: Result<Fact, &'static str>,
}

impl Counter {
    pub(super) fn uses(&self, owner: &Arc<Resident>) -> bool {
        Arc::ptr_eq(&self.data, owner) || Arc::ptr_eq(&self.counter, owner)
    }
}

#[allow(clippy::too_many_arguments)]
pub(in crate::metal) fn note_counter(
    data: &Resource,
    counter: &Resource,
    slot: Slot,
    first: u64,
    count: u32,
    stride: u32,
    offset: u64,
    view: CounterView,
) {
    let (Some(d), Some(c)) = (&data.native, &counter.native) else {
        return;
    };
    let fact = (|| {
        let start = first.checked_mul(u64::from(stride));
        let len = u64::from(count) * u64::from(stride);
        if len != u64::from(slot.metadata as u32)
            || start.and_then(|n| data.gpu_va.checked_add(n)) != Some(slot.gpu_va)
            || start
                .and_then(|n| n.checked_add(len))
                .is_none_or(|end| end > data.desc.Width)
        {
            return Err("truncated or inconsistent counter data view");
        }
        let address = counter
            .gpu_va
            .checked_add(offset)
            .ok_or("counter address overflow")?;
        Ok(Fact {
            stride,
            address,
            view,
        })
    })();
    let mut live = registry().write().unwrap();
    match live.counters.entry(slot) {
        Entry::Vacant(e) => {
            e.insert(Counter {
                data: d.owner.clone(),
                counter: c.owner.clone(),
                fact,
            });
            d.counter_keys.lock().unwrap().push(slot);
            if !Arc::ptr_eq(&d.owner, &c.owner) {
                c.counter_keys.lock().unwrap().push(slot);
            }
        }
        Entry::Occupied(mut e) => {
            let old = e.get_mut();
            if !Arc::ptr_eq(&old.data, &d.owner)
                || !Arc::ptr_eq(&old.counter, &c.owner)
                || old.fact != fact
            {
                old.fact = Err("ambiguous structured UAV counter encoding");
            }
        }
    }
}

impl Registry {
    pub(in crate::metal::native) fn counter(
        &self,
        a: &ResourceAccess,
        slot: Slot,
        keep: &mut Pins,
    ) -> Result<u64, String> {
        let c = self
            .counters
            .get(&slot)
            .ok_or("no matching live atomic UAV counter view")?;
        let fact = c.fact?;
        if a.kind
            != (Kind::Structured {
                stride: fact.stride,
            })
        {
            return Err("incompatible counter structure stride".into());
        }
        let source = c.counter.source(slot, keep)?;
        let word = a
            .check_counter_descriptor(&source, fact.view)
            .map_err(|e| e.to_string())?;
        if word != fact.address {
            return Err("counter backing address mismatch".into());
        }
        c.data.pin(keep)?;
        c.counter.pin(keep)?;
        self.buffer_end(word, 4, Some(Class::Uav), keep)?;
        self.buffer_end(
            slot.gpu_va,
            u64::from(slot.metadata as u32),
            Some(Class::Uav),
            keep,
        )?;
        Ok(word)
    }
}
