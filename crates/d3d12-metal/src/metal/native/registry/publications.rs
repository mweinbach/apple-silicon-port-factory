//! The shader ABI discards some D3D view information. Give each distinct
//! live interpretation an identity at creation, including rejected ones.
//! Heap copies carry only that identity. They cannot extend resource life or
//! bind to an allocation that later reuses the same address or Metal ID.
use super::{counters::Counter, Class, Key, Registration, Registry, Resident, Slot, View};
use std::num::NonZeroU64;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::metal) struct Generation(NonZeroU64);

impl Generation {
    pub(super) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .expect("native registration generation exhausted");
        Self(NonZeroU64::new(id).unwrap())
    }

    #[inline(always)]
    pub(super) fn get(self) -> u64 {
        self.0.get()
    }

    #[inline(always)]
    pub(super) fn from_raw(raw: u64) -> Option<Self> {
        NonZeroU64::new(raw).map(Self)
    }
}

#[derive(PartialEq)]
pub(super) enum Fact {
    View(Result<View, &'static str>),
    Counter(Counter),
}

pub(super) struct Publication {
    pub(super) generation: Generation,
    pub(super) owner: Arc<Resident>,
    pub(super) fact: Fact,
}

impl Publication {
    fn uses(&self, owner: &Arc<Resident>) -> bool {
        Arc::ptr_eq(&self.owner, owner)
            || matches!(&self.fact, Fact::Counter(c) if Arc::ptr_eq(&c.counter, owner))
    }
}

#[derive(Default)]
pub(super) struct Publications {
    live: Vec<Publication>,
    // A raw copy may still name a retired variant. Keep the ambiguity until
    // the last owner of this encoding retires, including for GPU ray lookup.
    ambiguous: bool,
}

impl Publications {
    pub(super) fn unique(&self) -> Option<&Publication> {
        if self.ambiguous {
            return None;
        }
        self.live.first()
    }

    pub(super) fn retire(&mut self, owner: &Arc<Resident>) -> bool {
        self.live.retain(|p| !p.uses(owner));
        self.live.is_empty()
    }
}

impl Registration {
    pub(in crate::metal::native) fn view(
        &self,
        class: Class,
        slot: Slot,
        fact: Result<View, &'static str>,
    ) -> Generation {
        self.register((class, slot), Fact::View(fact), None)
    }

    pub(super) fn register(
        &self,
        key: Key,
        fact: Fact,
        counter: Option<&Registration>,
    ) -> Generation {
        if let Some(live) = super::live_read() {
            if let Some(p) = live.views.get(&key).and_then(|records| {
                records
                    .live
                    .iter()
                    .find(|p| Arc::ptr_eq(&p.owner, &self.owner) && p.fact == fact)
            }) {
                return p.generation;
            }
        }
        let mut live = super::registry().write().unwrap();
        let records = live.views.entry(key).or_default();
        if let Some(p) = records
            .live
            .iter()
            .find(|p| Arc::ptr_eq(&p.owner, &self.owner) && p.fact == fact)
        {
            return p.generation;
        }
        let remember = |r: &Registration| {
            if !records.live.iter().any(|p| p.uses(&r.owner)) {
                r.keys.lock().unwrap().push(key);
            }
        };
        remember(self);
        if let Some(c) = counter.filter(|c| !Arc::ptr_eq(&c.owner, &self.owner)) {
            remember(c);
        }
        let generation = Generation::new();
        records.ambiguous |= !records.live.is_empty();
        records.live.push(Publication {
            generation,
            owner: self.owner.clone(),
            fact,
        });
        generation
    }
}

impl Registry {
    pub(super) fn publication(
        &self,
        key: Key,
        exact: Option<Generation>,
        missing: &'static str,
    ) -> Result<&Publication, &'static str> {
        let records = self.views.get(&key).ok_or(missing)?;
        if let Some(generation) = exact {
            return records
                .live
                .iter()
                .find(|p| p.generation == generation)
                .ok_or("recorded descriptor view generation is no longer live");
        }
        records
            .unique()
            .ok_or("ambiguous descriptor encoding (different views share these bytes)")
    }

    pub(super) fn structured_publication(
        &self,
        key: Key,
        stride: u32,
        missing: &'static str,
    ) -> Result<&Publication, &'static str> {
        let records = self.views.get(&key).ok_or(missing)?;
        let mut found = None;
        for p in &records.live {
            if matches!(p.fact, Fact::View(Ok(View::Structured(s))) if s == stride) {
                if found.is_some() {
                    return Err("ambiguous descriptor encoding (different views share these bytes)");
                }
                found = Some(p);
            }
        }
        found.ok_or("ambiguous descriptor encoding (different views share these bytes)")
    }
}
