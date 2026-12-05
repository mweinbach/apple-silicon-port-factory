//! Sparse CPU provenance shared by managed resource and sampler heaps.
//! The registry lock protects each byte write and its matching record.
//! Copies own the immutable record, never the heap or a resource lifetime.
use crate::metal::views::Entry;
use std::{collections::BTreeMap, sync::Arc};

const STRIDE: usize = size_of::<Entry>();

struct Range {
    end: usize,
    released: bool,
}

struct Write<T> {
    bytes: Entry,
    fact: Result<T, &'static str>,
}

pub(super) struct Heaps<T> {
    ranges: BTreeMap<usize, Range>,
    writes: BTreeMap<usize, Arc<Write<T>>>,
}

impl<T> Default for Heaps<T> {
    fn default() -> Self {
        Self {
            ranges: BTreeMap::new(),
            writes: BTreeMap::new(),
        }
    }
}

impl<T> Heaps<T> {
    pub(super) fn register(&mut self, base: usize, count: usize) {
        let end = base + count * STRIDE;
        self.ranges.insert(
            base,
            Range {
                end,
                released: false,
            },
        );
    }

    fn range(&self, addr: usize) -> Option<&Range> {
        let (&base, range) = self.ranges.range(..=addr).next_back()?;
        (addr < range.end && (addr - base).is_multiple_of(STRIDE)).then_some(range)
    }

    pub(super) fn contains(&self, addr: usize) -> bool {
        self.range(addr).is_some()
    }

    // Deferred destruction can keep even a CPU staging allocation mapped.
    // Copies made earlier own their records. A later copy from this storage
    // cannot use either the old record or the raw encoding fallback.
    pub(super) fn release(&mut self, base: usize) {
        if let Some(range) = self.ranges.get_mut(&base) {
            range.released = true;
            let end = range.end;
            self.erase(base, end);
        }
    }

    pub(super) fn forget(&mut self, base: usize) {
        if let Some(range) = self.ranges.remove(&base) {
            self.erase(base, range.end);
        }
    }

    fn erase(&mut self, start: usize, end: usize) {
        while let Some((&addr, _)) = self.writes.range(start..end).next() {
            self.writes.remove(&addr);
        }
    }

    pub(super) fn invalidate(&mut self, addr: usize, bytes: usize) {
        if bytes != 0 {
            self.erase(addr.saturating_sub(STRIDE - 1), addr.saturating_add(bytes));
        }
    }

    // Caller has checked contains() before constructing the fact.
    pub(super) fn put(&mut self, dst: usize, bytes: Entry, fact: Result<T, &'static str>) {
        debug_assert!(self.contains(dst));
        self.writes.insert(dst, Arc::new(Write { bytes, fact }));
    }

    pub(super) fn recorded(&self, addr: usize) -> Result<Option<(&T, Entry)>, &'static str> {
        let Some(w) = self.writes.get(&addr) else {
            return Ok(None);
        };
        if self.range(addr).is_some_and(|r| r.released) {
            return Err("D3D owner was released before submission");
        }
        let fact = w.fact.as_ref().map_err(|&e| e)?;
        Ok(Some((fact, w.bytes)))
    }

    pub(super) fn get(&self, addr: usize, bytes: Entry) -> Result<Option<&T>, &'static str> {
        let Some((fact, original)) = self.recorded(addr)? else {
            return Ok(None);
        };
        if original != bytes {
            return Err("live descriptor bytes disagree with the recorded write");
        }
        Ok(Some(fact))
    }

    // Caller holds the registry read lock and pins the live heap. Visit
    // only recorded writes, in slot order. Unwritten memory has no proof.
    pub(super) fn written(
        &self,
        start: usize,
        end: usize,
    ) -> impl Iterator<Item = (usize, Result<(&T, &Entry), &'static str>)> {
        self.writes.range(start..end).map(|(&addr, w)| {
            (
                addr,
                w.fact.as_ref().map(|fact| (fact, &w.bytes)).map_err(|&e| e),
            )
        })
    }

    // Move in memmove order. Check the actual source while it is still
    // readable, so a damaged copy can never recover its old provenance.
    pub(super) unsafe fn copy(&mut self, dst: usize, src: usize, count: usize) {
        for n in 0..count {
            let off = if dst > src { count - n - 1 } else { n } * STRIDE;
            let (to, from) = (dst + off, src + off);
            let bytes = unsafe { (from as *const Entry).read_unaligned() };
            unsafe { (to as *mut Entry).write_unaligned(bytes) };
            if !self.contains(to) {
                continue;
            }
            if self.range(from).is_some_and(|r| r.released) {
                self.put(to, bytes, Err("copied from a released descriptor heap"));
            } else if let Some(w) = self.writes.get(&from) {
                if w.bytes != bytes {
                    self.put(
                        to,
                        bytes,
                        Err("copied descriptor bytes disagree with the recorded write"),
                    );
                } else {
                    self.writes.insert(to, w.clone());
                }
            } else {
                self.writes.remove(&to);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_copies_move_holes_and_retirement_erases_reused_addresses() {
        let mut memory = [[3u8; STRIDE]; 5];
        let base = memory.as_mut_ptr() as usize;
        let end = base + memory.len() * STRIDE;
        let mut h = Heaps::default();
        h.register(base, memory.len());
        assert!(!h.contains(base + 1) && !h.contains(end));
        for i in [0, 1, 3, 4] {
            h.put(base + i * STRIDE, memory[i], Ok(i));
        }
        let original = h.writes.clone();
        unsafe { h.copy(base + STRIDE, base, 4) };
        for i in [0, 1, 3] {
            assert!(Arc::ptr_eq(
                &h.writes[&(base + (i + 1) * STRIDE)],
                &original[&(base + i * STRIDE)]
            ));
        }
        assert!(!h.writes.contains_key(&(base + 3 * STRIDE)));
        unsafe { h.copy(base, base + STRIDE, 4) };
        assert!(!h.writes.contains_key(&(base + 2 * STRIDE)));
        assert!(Arc::ptr_eq(&h.writes[&base], &original[&base]));
        h.forget(base);
        assert!(!h.contains(base));
        h.register(base, memory.len());
        assert!(h.writes.is_empty());
    }
}
