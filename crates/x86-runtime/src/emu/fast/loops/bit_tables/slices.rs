//! Straight-line scheduling for interleaved four-byte table projections.
//!
//! A round saves two words, reads all but the last input, spills one
//! value, reloads a word, then reads the final input. The first three
//! table planes have the same proof as the general byte-slice handler.
//! The fourth consumes the high byte of each selected value, with room
//! for an ordered reload before any lookup. Registers, aliases, table
//! locations, loaded values and offsets are still supplied by the guest.

use super::*;

impl BitTables {
    // Zero selects the general ordered interpreter. Specialize the two
    // common group sizes to keep the signed code footprint bounded.
    pub(super) fn round_lanes(data: &[Access]) -> u8 {
        let Some(i) = data
            .iter()
            .position(|a| matches!(a.kind, Action::ByteSlices))
        else {
            return 0;
        };
        let n = usize::from(data[i].run) / 3;
        let save = |a: &Access| matches!(a.kind, Action::Save | Action::SaveLow);
        if !matches!(n, 4 | 5)
            || i != n + 4
            || !data[..2].iter().all(save)
            || !data[2..n + 1]
                .iter()
                .all(|a| matches!(a.kind, Action::Data))
            || !save(&data[n + 1])
            || !matches!(data[n + 2].kind, Action::Load)
            || !matches!(data[n + 3].kind, Action::Data)
        {
            return 0;
        }
        // Each high-byte lookup may be preceded by a real reload. Keep
        // arbitrary value dependencies and the precise access order.
        let mut rest = &data[i + n * 3..];
        for _ in 0..n {
            if rest.first().is_some_and(|x| matches!(x.kind, Action::Load)) {
                rest = &rest[1..];
            }
            let [a, tail @ ..] = rest else { return 0 };
            if !matches!(a.kind, Action::Table) || a.mask != 0x3fc || a.rotate != 22 {
                return 0;
            }
            rest = tail;
        }
        if rest.is_empty() {
            n as u8
        } else {
            0
        }
    }

    /// # Safety
    /// N agrees with round_lanes for this immutable access list. The
    /// prefix has N+4 entries, followed by 3*N table reads and N final
    /// lookups with zero or one reload each. All fit LIMIT. The compiler
    /// numbers only entry values and already computed results. Binding
    /// validated every fixed address and every aligned table span.
    /// Dynamic input pointers are checked in guest order before use.
    #[inline(always)]
    pub(super) unsafe fn round<const N: usize>(
        &self,
        values: &mut Values,
        addresses: &[u64; LIMIT],
    ) -> Result<(), usize> {
        debug_assert_eq!(N, usize::from(self.round_lanes));
        let a = &self.accesses;
        let save = |i: usize, values: &Values| unsafe {
            let op = a.get_unchecked(i);
            let word = *values.get_unchecked(op.arg as usize);
            mem::store_rel(
                addresses[i] as usize,
                64,
                if matches!(op.kind, Action::SaveLow) {
                    u64::from(word as u32)
                } else {
                    word
                },
            );
        };
        let load = |i: usize, values: &mut Values| unsafe {
            let op = a.get_unchecked(i);
            let p = addresses[i].wrapping_add(*values.get_unchecked(op.arg as usize));
            if !is_valid_guest_range(p, 4) {
                return Err(i);
            }
            values[FIRST + i] = mem::load_acq(p as usize, 32)
                ^ u64::from(*values.get_unchecked(op.mix as usize) as u32);
            Ok(())
        };
        unsafe {
            save(0, values);
            save(1, values);
            for j in 2..N + 1 {
                load(j, values)?;
            }
            save(N + 1, values);
            values[FIRST + N + 2] = mem::load_acq(addresses[N + 2] as usize, 64);
            load(N + 3, values)?;
            self.byte_slices::<true>(values, addresses, N + 4, N);
            let mut i = 4 * N + 4;
            for _ in 0..N {
                if matches!(a.get_unchecked(i).kind, Action::Load) {
                    *values.get_unchecked_mut(FIRST + i) =
                        mem::load_acq(*addresses.get_unchecked(i) as usize, 64);
                    i += 1;
                }
                let op = a.get_unchecked(i);
                // rotate_right(22) & 0x3fc selects bits 24..31, scaled by four.
                let off = (*values.get_unchecked(op.arg as usize) as u32 >> 24) << 2;
                let p = *addresses.get_unchecked(i) + u64::from(off);
                let val = mem::load_acq_aligned(p as usize, 32);
                *values.get_unchecked_mut(FIRST + i) =
                    val ^ u64::from(*values.get_unchecked(op.mix as usize) as u32);
                i += 1;
            }
        }
        Ok(())
    }
}
