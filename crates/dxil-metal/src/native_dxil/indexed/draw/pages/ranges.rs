//! Consecutive live rows have consecutive ranks in the sparse directory.
//! Eligibility comes from the same-block group and the per-draw walk.
//! Keep the original first-failure order even for a permuted request.
use super::{Id, Site};
use std::fmt::Write;

#[derive(Clone, Copy)]
pub(super) struct Member {
    pub leader: Id,
    pub low: u32,
    pub row: usize,
}

// A run may start partway through a page. Never count an intervening
// slot unless it is itself one of the checked, unconditional accesses.
pub(super) fn consecutive(order: &[u32]) -> Option<u32> {
    let low = *order.iter().min()?;
    let high = *order.iter().max()?;
    if high >= 32 || order.len() < 2 || (high - low + 1) as usize != order.len() {
        return None;
    }
    let bits = order.iter().fold(0u32, |b, &k| b | (1u32 << k));
    (bits.count_ones() as usize == order.len()).then_some(low)
}

impl Member {
    pub fn start(self, s: &mut String, page: Id, base: Id, normalized: bool) {
        let Self { leader, low, .. } = self;
        // In normalized pages first already includes the rank before
        // the rebased group. The remaining bits use source suffixes.
        let prior = if normalized {
            format!("{}u", (1u32 << low) - 1)
        } else {
            format!("((1u << (((v{base} | {low}u) - pf_texture_base) & 31u)) - 1u)")
        };
        writeln!(
            s,
            "    pf_run{leader} = pf_page{page}.first + popcount(pf_page{page}.mask & {prior});"
        )
        .unwrap();
    }

    pub fn assign(self, s: &mut String, site: Site, pending: bool) {
        let Self { leader, low, .. } = self;
        let offset = site.reg.suffix - low;
        if pending {
            // A failed check forms only the address of record zero.
            // No subsequent member is reached before the rejection.
            writeln!(
                s,
                "    ulong pf_index = ulong((pf_run{leader} + {offset}u) * uint(missing == 0u));"
            )
            .unwrap();
        } else {
            writeln!(s, "    ulong pf_index = pf_run{leader} + {offset}u;").unwrap();
        }
    }
}

// Four- and five-slot runs can encode the first failed request in
// immediate words. Each bit of the result is a truth table indexed by
// the missing mask. No loads or variable shifts beyond 31 are needed.
fn priority(order: &[u32], low: u32) -> [u32; 3] {
    let mut words = [0u32; 3];
    for missing in 1..(1u32 << order.len()) {
        let first = order
            .iter()
            .map(|&k| k - low)
            .find(|&k| missing & (1 << k) != 0)
            .unwrap();
        for (bit, word) in words.iter_mut().enumerate() {
            *word |= ((first >> bit) & 1) << missing;
        }
    }
    words
}

pub(super) fn fault_suffix(s: &mut String, order: &[u32], low: u32) -> bool {
    if !(4..=5).contains(&order.len()) {
        return false;
    }
    let words = priority(order, low);
    writeln!(s, "      uint key = (missing >> {low}u) & 31u;").unwrap();
    write!(s, "      uint suffix = {low}u + (").unwrap();
    for (bit, word) in words
        .iter()
        .enumerate()
        .take(if order.len() == 4 { 2 } else { 3 })
    {
        if bit != 0 {
            s.push_str(" | ");
        }
        write!(s, "(((0x{word:08x}u >> key) & 1u) << {bit}u)").unwrap();
    }
    s.push_str(");\n");
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_gapless_distinct_suffixes_share_one_rank() {
        for gap in [
            &[][..],
            &[31],
            &[1, 1],
            &[1, 2, 2, 4],
            &[2, 3, 5],
            &[31, 32],
        ] {
            assert!(consecutive(gap).is_none());
        }
        for len in 2..=8 {
            for low in 0..=32 - len {
                let order = (low..low + len).rev().collect::<Vec<u32>>();
                assert_eq!(consecutive(&order), Some(low));
                let live = ((1u32 << len) - 1) << low;
                for extra in [0, 0x5555_5555, 0x1234_abcd, u32::MAX] {
                    let mask = live | extra;
                    let rank = |n: u32| (mask & ((1u32 << n) - 1)).count_ones();
                    for &k in &order {
                        assert_eq!(rank(k), rank(low) + (k - low));
                        assert_ne!((mask ^ (1u32 << k)) & live, live);
                    }
                }
            }
        }
    }

    #[test]
    fn every_small_permutation_preserves_the_first_missing_request() {
        fn check(order: &mut [u32], start: usize, low: u32) {
            if start != order.len() {
                for i in start..order.len() {
                    order.swap(start, i);
                    check(order, start + 1, low);
                    order.swap(start, i);
                }
                return;
            }
            let words = priority(order, low);
            for key in 1..(1 << order.len()) {
                let missing = (key as u32) << low;
                let expected = *order.iter().find(|&&k| missing & (1 << k) != 0).unwrap();
                let code = words
                    .iter()
                    .enumerate()
                    .fold(0, |v, (bit, word)| v | (((word >> key) & 1) << bit));
                assert_eq!(low + code, expected);
            }
        }
        for len in [4u32, 5] {
            for low in 0..=32 - len {
                check(&mut (low..low + len).collect::<Vec<_>>(), 0, low);
            }
        }
    }
}
