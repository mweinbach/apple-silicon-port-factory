//! Reuse a proved branch destination while the decoded graph is unchanged.
//!
//! Both key spaces use the same thread-local allocation. A direct key
//! holds generation[47:33], arm[32] and the low 32 address bits of a
//! terminator in the fixed arena. An indirect key holds a nonzero
//! generation[62:48] and the entire guest IP[47:0]. Wider IPs bypass it.
//! Only the link validator publishes a proof. Keys name no host code.
//!
//! Decoding, epoch changes, index resets and plan publication invalidate
//! both kinds of proof. Indirect branches always resolve the current
//! target first, even for a hit. Only the direct form may specialize a
//! selector for the predecessor's live registers.
use super::*;
use core::cell::Cell;

// Two banks of sixteen-byte records. Allocate only for scalar plans.
// Limit this to 32 KiB on iOS and 128 KiB on macOS per active thread.
pub(super) const BITS: usize = if cfg!(target_os = "ios") { 10 } else { 12 };
const BANK: usize = 1 << BITS;
type Record = Cell<[u64; 2]>;
// Keep the two key spaces disjoint, even across older generations.
const MAX_GENERATION: u32 = (1 << 15) - 1;

#[derive(Default)]
pub(in crate::emu) struct Edges {
    rows: Box<[Record]>,
    generation: u32,
}

#[repr(C)]
pub(super) struct Side {
    rows: *const Record,
    key: u64,
}

const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(size_of::<Record>() == 16 && size_of::<Side>() == 16);
    assert!(offset_of!(Side, rows) == 0 && offset_of!(Side, key) == 8);
};

impl Edges {
    pub(in crate::emu) fn invalidate(&mut self) {
        if self.generation == 0 {
            return;
        }
        if self.generation == MAX_GENERATION {
            for row in &mut self.rows {
                *row.get_mut() = [0; 2];
            }
            self.generation = 1;
        } else {
            self.generation += 1;
        }
    }

    // Stamping one block can attach a new multi-block plan to another.
    // Treat it as a graph change even if the new block is not scalar.
    pub(in crate::emu) fn publish(&mut self, tag: u8) {
        if self.generation == 0 && (FIRST..=LAST).contains(&tag) {
            // SAFETY: the zero key cannot match a published generation.
            // The payload is plain integer data inside a thread-local Cell.
            self.rows = unsafe { zeroed_slice(2 * BANK) };
            self.generation = 1;
        } else {
            self.invalidate();
        }
    }

    #[inline(always)]
    pub(super) fn sides(&self, current: bool) -> [Side; 2] {
        let generation = u64::from(self.generation) << 33;
        let available = current && self.generation != 0;
        core::array::from_fn(|i| Side {
            rows: if available {
                self.rows.as_ptr().wrapping_add(i * BANK)
            } else {
                core::ptr::null()
            },
            key: generation | ((i as u64) << 32),
        })
    }

    #[cfg(test)]
    pub(in crate::emu) fn indirect_token(&self, ip: u64) -> Option<u16> {
        if self.generation == 0 || ip >> 48 != 0 {
            return None;
        }
        let slot = (ip ^ (ip >> 12)) as usize & (2 * BANK - 1);
        let [key, data] = self.rows[slot].get();
        (key == (u64::from(self.generation) << 48) | ip).then_some((data >> 48) as u16)
    }

    #[cfg(test)]
    pub(in crate::emu) fn cached(&self, tail: &FastOp, taken: bool) -> bool {
        self.first_token(tail, taken).is_some()
    }

    #[cfg(test)]
    pub(in crate::emu) fn first_token(&self, tail: &FastOp, taken: bool) -> Option<u16> {
        if self.generation == 0 {
            return None;
        }
        let op = core::ptr::from_ref(tail).addr();
        let key =
            (u64::from(self.generation) << 33) | (u64::from(taken) << 32) | u64::from(op as u32);
        let [tag, data] = self.rows[usize::from(taken) * BANK + ((op >> 5) & (BANK - 1))].get();
        (tag == key).then_some((data >> 48) as u16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_edge_storage_is_lazy_and_discards_all_keys_before_wrap() {
        let mut edges = Edges::default();
        edges.publish(0);
        assert_eq!(edges.generation, 0);
        assert!(edges.rows.is_empty());
        assert!(edges.sides(true)[0].rows.is_null());
        edges.publish(FIRST | 1);
        assert_eq!(edges.generation, 1);
        assert_eq!(edges.rows.len(), BANK * 2);
        assert!(edges.sides(false)[1].rows.is_null());
        for i in [0, BANK - 1, BANK, 2 * BANK - 1] {
            edges.rows[i].set([1 << 33, u64::MAX]);
        }
        edges.generation = MAX_GENERATION;
        edges.invalidate();
        assert_eq!(edges.generation, 1);
        assert!(edges.rows.iter().all(|row| row.get() == [0; 2]));
    }
}
