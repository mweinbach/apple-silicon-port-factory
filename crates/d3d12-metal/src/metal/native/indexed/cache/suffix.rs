//! A consumer can start inside another table in the same submission.
//! Only reuse destination proofs for the identical physical suffix under
//! the registry read lock. Always recheck aliases and dispatch state.
use super::{Key, Policy, Table};
use std::sync::Arc;

// The canonical policy changes only at these sorted offsets. Compare its
// value at the cut and every change strictly to the right of the cut.
fn matches_policies(wide: &[(u32, Policy)], at: u32, narrow: &[(u32, Policy)]) -> bool {
    let active = |a: &[(u32, Policy)], n: usize| a[..n].last().map(|p| p.1).unwrap_or_default();
    let left = wide.partition_point(|&(i, _)| i <= at);
    let right = narrow.partition_point(|&(i, _)| i == 0);
    active(wide, left) == active(narrow, right)
        && wide[left..]
            .iter()
            .map(|&(i, p)| (i - at, p))
            .eq(narrow[right..].iter().copied())
}

// Keep holes empty. One source word may span two destination pages.
// Ascending input lets adjacent contributions share their destination.
fn shifted_nulls(source: &[(u32, u32)], skip: u32) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::with_capacity(source.len());
    let mut add = |page, bits| {
        if bits == 0 {
            return;
        }
        if let Some((prev, word)) = out.last_mut() {
            if *prev == page {
                *word |= bits;
                return;
            }
        }
        out.push((page, bits));
    };
    let whole = skip / 32;
    let shift = skip % 32;
    for &(page, bits) in source {
        let Some(index) = page.checked_sub(whole) else {
            continue;
        };
        if shift != 0 && index != 0 {
            add(index - 1, bits << (32 - shift));
        }
        add(index, bits >> shift);
    }
    out
}

impl Key {
    fn inside(&self, wide: &Self) -> Option<u32> {
        if self.heap != wide.heap
            || self.visible_chunks != wide.visible_chunks
            || !self.access.guarded_texture
            || self.access.guarded_heap()
            || self.access.count != Some(self.slots.count())
            || wide.access.count != Some(wide.slots.count())
        {
            return None;
        }
        let skip = wide.slots.suffix_offset(&self.slots)?;
        // The interval was already checked and pinned for each recording.
        // count bounds the scan, it does not change a slot's interpretation.
        let mut expected = wide.access.clone();
        expected.count = self.access.count;
        (self.access == expected && matches_policies(&wide.policies, skip, &self.policies))
            .then_some(skip)
    }
}

impl<'a> Table<'a> {
    pub(super) fn suffix(&self, key: &Key) -> Option<u32> {
        let skip = key.inside(&self.key)?;
        // No denied entries or dropped first owners. Every surviving
        // publication keeps its proof index and first-use ordering.
        (self.denied.is_empty() && self.rows.first().is_none_or(|&(i, _)| i >= skip))
            .then_some(skip)
    }

    pub(super) fn rebase(&self, key: Key, skip: u32) -> Self {
        let page_count = key.slots.count().div_ceil(32) as usize;
        Self {
            key,
            page_count,
            nulls: shifted_nulls(&self.nulls, skip),
            rows: self.rows.iter().map(|&(i, n)| (i - skip, n)).collect(),
            denied: Arc::clone(&self.denied),
            views: self
                .views
                .iter()
                .map(|&(i, read)| (i - skip, read))
                .collect(),
            last: None,
            #[cfg(feature = "experimental-indexed-payloads")]
            retained: super::payload::Records::retain(self, skip),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_applies_at_the_cut_and_across_every_change() {
        let zero = Policy::default();
        let mut one = zero;
        one.copy_half = true;
        for n in [1, 7, 31, 32, 33, 997] {
            let wide = [(n, one)];
            assert!(matches_policies(&wide, n, &[(0, one)]));
            assert!(matches_policies(&wide, n + 1, &[(0, one)]));
            assert!(matches_policies(&wide, n - 1, &[(1, one)]));
            assert!(!matches_policies(&wide, n - 1, &[(0, one)]));
            assert!(!matches_policies(&wide, n, &[]));
            assert!(!matches_policies(&[], n, &[(0, one)]));
            assert!(!matches_policies(&wide, n, &[(0, one), (1, zero)]));
            assert!(matches_policies(&[], n, &[]));
        }
    }

    #[test]
    fn projected_null_bits_never_fill_holes_or_wrap() {
        let mut seed = 0xa93fe87bu32;
        for pages in [1, 2, 3, 4, 7, 32, 127] {
            let mut source = Vec::new();
            for i in 0..pages {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let bits = match i % 6 {
                    1 => 0,
                    2 => 1,
                    3 => 1 << 31,
                    4 => u32::MAX,
                    _ => seed,
                };
                if bits != 0 {
                    source.push((i, bits));
                }
            }
            for skip in (0..(pages * 32).min(130)).chain([pages * 32 - 1, pages * 32, u32::MAX]) {
                let actual = shifted_nulls(&source, skip);
                let mut expected = std::collections::BTreeMap::new();
                for &(p, bits) in &source {
                    for j in 0..32 {
                        if bits & (1 << j) == 0 {
                            continue;
                        }
                        if let Some(i) = (p * 32 + j).checked_sub(skip) {
                            *expected.entry(i / 32).or_insert(0u32) |= 1 << (i % 32);
                        }
                    }
                }
                assert_eq!(actual, expected.into_iter().collect::<Vec<_>>());
            }
        }
        let page = u32::MAX / 32;
        assert_eq!(shifted_nulls(&[(page, 1 << 30)], u32::MAX - 1), [(0, 1)]);
    }
}
