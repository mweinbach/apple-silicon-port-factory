//! Reuse a proved branch destination while the decoded graph is unchanged.
//!
//! The two keys share a generation in bits 63:49. Bit 48 distinguishes
//! an indirect guest IP (all 48 low bits) from a direct terminator (low
//! 32 address bits in 47:16, first token in 15:0). Wider IPs bypass the
//! indirect cache. The fixed FastOp arena is smaller than 4 GiB, so
//! terminator addresses are unique even if the allocation straddles a
//! 4 GiB boundary. Two adjacent records hold its two possible outcomes.
//! Only the link validator publishes a proof. Keys name no host code.
//!
//! Decoding, epoch changes, index resets and plan publication invalidate
//! both kinds of proof. Relative tables can probe by slot address early,
//! but every indirect hit still requires the actual guest target. Only
//! direct edges may specialize a selector for live predecessor registers.
use super::*;
use core::cell::Cell;

// Each direct pair has the same stride as a FastOp. The indirect hash
// can use either record in any pair. Allocate only for scalar plans.
// Limit this to 32 KiB on iOS and 128 KiB on macOS per active thread.
pub(super) const BITS: usize = if cfg!(target_os = "ios") { 10 } else { 12 };
const PAIRS: usize = 1 << BITS;
type Record = Cell<[u64; 2]>;
// Keep the two key spaces disjoint, even across older generations.
const MAX_GENERATION: u32 = (1 << 15) - 1;

#[derive(Default)]
pub(in crate::emu) struct Edges {
    rows: Box<[Record]>,
    generation: u32,
}

#[repr(C)]
pub(super) struct Bank {
    rows: *const Record,
    key: u64,
}

const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(size_of::<Record>() == 16 && size_of::<Bank>() == 16);
    assert!(offset_of!(Bank, rows) == 0 && offset_of!(Bank, key) == 8);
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
            self.rows = unsafe { zeroed_slice(2 * PAIRS) };
            self.generation = 1;
        } else {
            self.invalidate();
        }
    }

    #[inline(always)]
    pub(super) fn bank(&self, current: bool) -> Bank {
        Bank {
            rows: if current && self.generation != 0 {
                self.rows.as_ptr()
            } else {
                core::ptr::null()
            },
            // The direct compare drops the selector with a 16-bit shift.
            key: u64::from(self.generation) << 33,
        }
    }

    #[cfg(test)]
    pub(in crate::emu) fn indirect_token(&self, ip: u64) -> Option<u16> {
        self.indirect_at(ip ^ (ip >> 12), ip)
    }

    #[cfg(test)]
    pub(in crate::emu) fn relative_token(&self, address: u64, ip: u64) -> Option<u16> {
        self.indirect_at((address ^ (address >> 12)) >> 2, ip)
    }

    #[cfg(test)]
    fn indirect_at(&self, hash: u64, ip: u64) -> Option<u16> {
        if self.generation == 0 || ip >> 48 != 0 {
            return None;
        }
        let slot = hash as usize & (2 * PAIRS - 1);
        let [key, data] = self.rows[slot].get();
        (key == (u64::from(self.generation) << 49) | (1 << 48) | ip).then_some((data >> 48) as u16)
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
        let key = (u64::from(self.generation) << 33) | u64::from(op as u32);
        let [tag, _] = self.rows[usize::from(taken) + 2 * ((op >> 5) & (PAIRS - 1))].get();
        (tag >> 16 == key).then_some(tag as u16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_and_indirect_records_cannot_match_one_another() {
        let mut edges = Edges::default();
        edges.publish(FIRST | 1);
        let tail = FastOp::default();
        let address = core::ptr::from_ref(&tail).addr();
        let slot = 2 * ((address >> 5) & (PAIRS - 1));
        // Pick a guest IP with the same record index and exactly the
        // same low 48 key bits. Only the kind bit distinguishes them.
        let ip = (0..=u16::MAX)
            .map(|row| (u64::from(address as u32) << 16) | u64::from(row))
            .find(|&ip| (ip ^ (ip >> 12)) as usize & (2 * PAIRS - 1) == slot)
            .unwrap();
        let key = (1 << 49) | ip;
        edges.rows[slot].set([key, 0x55 << 48]);
        assert_eq!(edges.first_token(&tail, false), Some(ip as u16));
        assert_eq!(edges.indirect_token(ip), None);
        edges.rows[slot].set([key | (1 << 48), 0x55 << 48]);
        assert_eq!(edges.first_token(&tail, false), None);
        assert_eq!(edges.indirect_token(ip), Some(0x55));
        edges.invalidate();
        assert_eq!(edges.indirect_token(ip), None);
    }

    #[test]
    fn direct_edge_storage_is_lazy_and_discards_all_keys_before_wrap() {
        let mut edges = Edges::default();
        edges.publish(0);
        assert_eq!(edges.generation, 0);
        assert!(edges.rows.is_empty());
        assert!(edges.bank(true).rows.is_null());
        edges.publish(FIRST | 1);
        assert_eq!(edges.generation, 1);
        assert_eq!(edges.rows.len(), PAIRS * 2);
        assert!(edges.bank(false).rows.is_null());
        for i in [0, 1, PAIRS * 2 - 2, PAIRS * 2 - 1] {
            edges.rows[i].set([1 << 49, u64::MAX]);
        }
        edges.generation = MAX_GENERATION;
        edges.invalidate();
        assert_eq!(edges.generation, 1);
        assert!(edges.rows.iter().all(|row| row.get() == [0; 2]));
    }
}
