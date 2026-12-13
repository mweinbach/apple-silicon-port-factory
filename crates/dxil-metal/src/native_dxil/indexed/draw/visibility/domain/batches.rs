//! Reuse a complete set of successful preflight visits within one invocation.
//! Only the aligned base may vary. The order, offsets, declared intervals,
//! null policies and view checks belong to a single static loop body.
use super::{Group, Node, Term};

fn selector(nodes: &[Term], site: Node) -> Option<(Node, u32)> {
    // Accept an aligned base alone or ORed with a literal suffix.
    // Materialize the actual base in the original order, including
    // any root, buffer, stride or bounds checks needed to obtain it.
    let (base, suffix) = match nodes[site] {
        Term::Binary(11, base, suffix) => {
            let Term::Word(suffix) = nodes[suffix] else {
                return None;
            };
            (base, suffix)
        }
        _ => (site, 0),
    };
    let Term::Binary(7, _, amount) = nodes[base] else {
        return None;
    };
    let Term::Word(bits @ 1..=31) = nodes[amount] else {
        return None;
    };
    (suffix < (1u32 << bits)).then_some((base, bits))
}

/// A leaf cannot export declarations from the miss path to an inner loop.
/// The caller allocates only one table, even for sibling loops.
pub(super) fn shared_base(nodes: &[Term], group: &Group) -> Option<(Node, u32)> {
    if group.sites.len() < 2 || !group.children.is_empty() {
        return None;
    }
    let key = selector(nodes, group.sites[0].0)?;
    group
        .sites
        .iter()
        .skip(1)
        .all(|&(n, ..)| selector(nodes, n) == Some(key))
        .then_some(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sites(rows: &[Node]) -> Group {
        let mut group = Group::default();
        for &row in rows {
            let n = group.sites.len() as u32;
            group.sites.push((row, n, 128 - n, n % 2 == 0));
        }
        group
    }

    #[test]
    fn require_one_aligned_base_and_only_literal_suffixes() {
        use Term::{Binary, Iteration, Word};
        let nodes = [
            Iteration(0),
            Word(3),
            Binary(7, 0, 1),
            Word(7),
            Binary(11, 2, 3),
            Word(8),
            Binary(11, 2, 5),
            Binary(11, 2, 0),
            Binary(12, 2, 3),
            Word(0),
            Binary(7, 0, 9),
            Word(32),
            Binary(7, 0, 11),
            Binary(7, 2, 1),
            Binary(11, 13, 3),
            Word(31),
            Binary(7, 0, 15),
            Binary(11, 16, 3),
            Binary(7, 0, 0),
        ];
        assert_eq!(shared_base(&nodes, &sites(&[4, 2])), Some((2, 3)));
        assert_eq!(shared_base(&nodes, &sites(&[16, 17])), Some((16, 31)));
        for rows in [
            &[2, 6][..],
            &[4, 7],
            &[2, 8],
            &[10, 10],
            &[12, 12],
            &[4, 14],
            &[18, 18],
            &[2],
            &[],
        ] {
            assert_eq!(shared_base(&nodes, &sites(rows)), None, "{rows:?}");
        }
        let mut parent = sites(&[2, 4]);
        parent.children.insert((1, 3), sites(&[4, 2]));
        assert!(shared_base(&nodes, &parent).is_none());
    }
}
