//! A structured UAV counter joins two independently owned allocations.
//! Its opaque texture ID is neither a GPU address nor a lifetime guarantee.
use super::{Class, Generation, Pins, Registry, Resident, Resource, Slot};
use dxil_metal::native_dxil::{CounterView, ResourceAccess, ResourceKind as Kind};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Fact {
    stride: u32,
    address: u64,
    view: CounterView,
}

pub(super) struct Counter {
    pub(super) counter: Arc<Resident>,
    fact: Result<Fact, &'static str>,
}

impl PartialEq for Counter {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.counter, &other.counter) && self.fact == other.fact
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
    view: Option<CounterView>,
) -> Option<Generation> {
    let (Some(d), Some(c)) = (&data.native, &counter.native) else {
        return None;
    };
    let fact = (|| {
        // A reference-only encoding still needs exact ownership and a
        // clear range. It cannot supply an atomic counter to a native PSO.
        let view = view.ok_or("no matching live atomic UAV counter view")?;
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
    Some(d.register(
        (Class::Uav, slot),
        super::Fact::Counter(Counter {
            counter: c.owner.clone(),
            fact,
        }),
        Some(c),
    ))
}

impl Registry {
    pub(in crate::metal::native) fn counter(
        &self,
        a: &ResourceAccess,
        slot: Slot,
        exact: Option<Generation>,
        keep: &mut Pins,
    ) -> Result<u64, String> {
        let missing = "no matching live atomic UAV counter view";
        let p = self.publication((Class::Uav, slot), exact, missing)?;
        let super::Fact::Counter(c) = &p.fact else {
            return Err(missing.into());
        };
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
        p.owner.pin(keep)?;
        c.counter.pin(keep)?;
        if self.address_generation(slot.gpu_va) != Some(p.owner.generation)
            || self.address_generation(word) != Some(c.counter.generation)
        {
            return Err("counter addresses no longer identify their backing allocations".into());
        }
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
