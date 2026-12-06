//! Order native hot paths within one bounded AOT chunk. Only the installer
//! may patch an edge to NOP, after checking the target is live and reachable.
//! Every original guest entry, cold path and fallback link stays independent.

use crate::emu::jit::AotBlock;

/// Indices in physical hot order, plus the count of newly adjacent branch
/// targets. The original order is already good for guest fallthrough edges.
pub(super) fn schedule(chunk: &[(u64, usize, AotBlock)]) -> Option<(Vec<usize>, usize)> {
    if chunk.len() < 2 || !chunk.windows(2).all(|w| w[0].0 < w[1].0) {
        return None;
    }
    let mut edges = Vec::with_capacity(chunk.len());
    for (src, (_, _, b)) in chunk.iter().enumerate() {
        // A return landing pad can qualify. A BL, conditional patch or cold
        // branch cannot be transparently replaced by fallthrough.
        let Some(&(site, _, _, target)) = b
            .links
            .iter()
            .find(|&&(s, _, c, _)| s.checked_add(1) == Some(b.main) && c == u32::MAX)
        else {
            continue;
        };
        if b.words[site as usize] & 0xfc00_0000 != 0x1400_0000 {
            continue;
        }
        let dst = if chunk.get(src + 1).is_some_and(|e| e.0 == target) {
            src + 1
        } else if let Ok(dst) = chunk.binary_search_by_key(&target, |e| e.0) {
            dst
        } else {
            continue;
        };
        if src != dst && !chunk[dst].2.host_entry {
            edges.push((src, dst));
        }
    }
    order(chunk.len(), edges)
}

fn order(n: usize, mut edges: Vec<(usize, usize)>) -> Option<(Vec<usize>, usize)> {
    if edges.iter().all(|&(s, d)| d == s + 1) {
        return None;
    }
    // Keep all existing fallthroughs first. Without a profile, prefer short
    // edges to avoid scattering code. Break ties deterministically by source.
    edges.sort_unstable_by_key(|&(s, d)| (d != s + 1, s.abs_diff(d), s));
    let mut next = vec![usize::MAX; n];
    let mut has_prev = vec![false; n];
    // Only chain endpoints need updating. head[t] (tail[h]) is meaningful
    // when t is a tail (h is a head). Closing a cycle would lose all entries.
    let mut head: Vec<_> = (0..n).collect();
    let mut tail = head.clone();
    let mut extra = 0;
    for (src, dst) in edges {
        if next[src] != usize::MAX || has_prev[dst] || head[src] == dst {
            continue;
        }
        next[src] = dst;
        has_prev[dst] = true;
        head[tail[dst]] = head[src];
        tail[head[src]] = tail[dst];
        extra += usize::from(dst != src + 1);
    }
    if extra == 0 {
        return None;
    }
    let mut ordered = Vec::with_capacity(n);
    for (i, claimed) in has_prev.into_iter().enumerate() {
        if !claimed {
            let mut j = i;
            while j != usize::MAX {
                ordered.push(j);
                j = next[j];
            }
        }
    }
    debug_assert_eq!(ordered.len(), n);
    Some((ordered, extra))
}

#[cfg(test)]
mod tests {
    use super::order;

    #[test]
    fn layout_keeps_natural_edges_and_breaks_loops() {
        assert!(order(4, vec![(0, 1), (1, 2), (2, 3), (3, 0)]).is_none());
        assert!(order(3, vec![(2, 1), (0, 1), (1, 1)]).is_none());
        let (sequence, extra) =
            order(6, vec![(0, 2), (2, 3), (4, 5), (5, 1), (1, 0), (3, 4)]).unwrap();
        assert_eq!(extra, 2);
        assert_eq!(sequence, [1, 0, 2, 3, 4, 5]);
    }

    #[test]
    fn layout_is_a_permutation_with_accurate_edge_counts() {
        // Exhaust every graph with five nodes and at most one exit per node,
        // including missing, self, competing, cyclic and backward branches.
        for mut bits in 0..6usize.pow(5) {
            let mut edges = Vec::new();
            for i in 0..5 {
                let dst = bits % 6;
                bits /= 6;
                if dst < 5 {
                    edges.push((i, dst));
                }
            }
            let (sequence, added) = order(5, edges.clone()).unwrap_or(((0..5).collect(), 0));
            let mut sorted = sequence.clone();
            sorted.sort_unstable();
            assert_eq!(sorted, [0, 1, 2, 3, 4]);
            let before = edges.iter().filter(|&&(s, d)| d == s + 1).count();
            let after = sequence
                .windows(2)
                .filter(|w| edges.contains(&(w[0], w[1])))
                .count();
            assert_eq!(after, before + added);
            for &(s, d) in &edges {
                if d == s + 1 {
                    assert!(sequence.windows(2).any(|w| w == [s, d]));
                }
            }
        }
    }
}
