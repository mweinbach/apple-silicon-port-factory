//! Extra compute proofs for a word reused between synchronized phases and
//! for a conditional append. Only the load after publication can be uniform.
//! In particular a reservation's returned ticket remains lane-dependent.
use super::*;
use crate::native_dxil::wave;

mod append;

type Site = (usize, usize);

/// Another phase can overwrite a published word, but only after every
/// reader has crossed another shared rendezvous. Follow all successors,
/// including back edges. The caller checks convergence of *all* such sites.
fn stable_until_sync(
    ir: &Shader,
    sync: &BTreeSet<Site>,
    writes: &BTreeSet<Site>,
    (block, fence): Site,
) -> bool {
    let mut seen = BTreeSet::new();
    let mut pending = vec![(block, fence + 1)];
    'path: while let Some((b, start)) = pending.pop() {
        if !seen.insert((b, start)) {
            continue;
        }
        for n in start..ir.blocks[b].code.len() {
            if sync.contains(&(b, n)) {
                continue 'path;
            }
            if writes.contains(&(b, n)) {
                return false;
            }
        }
        pending.extend(ir.blocks[b].exit.targets().into_iter().map(|n| (n, 0)));
    }
    true
}

#[derive(Default)]
struct Word {
    writes: BTreeSet<Site>,
    reads: Vec<(Id, Option<Site>)>,
}

pub(super) fn extend(ir: &Shader, plan: &mut Plan, published: &mut BTreeSet<Id>) -> Result<bool> {
    if !wave::is_compute(ir) {
        return Ok(false);
    }
    let mut words: BTreeMap<_, _> = ir
        .globals
        .iter()
        .filter(|(_, g)| g.words == 1 && g.initial.is_none())
        .map(|(&id, _)| (id, Word::default()))
        .collect();
    let mut sync = BTreeSet::new();
    for (b, block) in ir.blocks.iter().enumerate() {
        let mut fence = None;
        for (n, i) in block.code.iter().enumerate() {
            if let Op::Dx {
                opcode: op @ (80 | 244 | 245),
                ..
            } = i.op
            {
                let barrier = decode(ir, i, op)?;
                if barrier.shared && barrier.sync && (barrier.group || barrier.device) {
                    sync.insert((b, n));
                    fence = Some((b, n));
                }
            }
            let Op::Memory(Access::Load | Access::Store | Access::Atomic(_)) = i.op else {
                continue;
            };
            let ptr = i.args[0];
            let base = plan.memory.origins[&ptr];
            if ptr != base {
                // Include every alias when excluding other writers and
                // readers. This proof only reasons about direct word uses.
                words.remove(&base);
            } else if let Some(word) = words.get_mut(&base) {
                if matches!(i.op, Op::Memory(Access::Load)) {
                    word.reads.push((i.result.unwrap(), fence));
                } else {
                    word.writes.insert((b, n));
                }
            }
        }
    }
    let order = cfg::order(&ir.blocks)?;
    let pred = cfg::predecessors(&ir.blocks)?;
    let dom = cfg::dominators(&order, &pred);
    let Some(loops) = cfg::natural_loops(&ir.blocks, &order, &pred) else {
        return Ok(false);
    };
    let before = published.len();
    for (base, word) in words {
        if plan.memory.atomics.contains(&base) {
            if let Some((value, words)) = append::publication(ir, plan, &dom, &loops, &word) {
                plan.memory.entry_words.insert((base, 0));
                plan.memory.entry_words.extend(words);
                published.insert(value);
            }
            continue;
        }
        // A dominating store supplies bits. With atomic access throughout,
        // concurrent plain stores (often identical writes of a flag) cannot
        // introduce a Metal race. We need no prediction about the winner.
        // Only a stable read after the shared fence can be uniform.
        if !word.writes.iter().all(|&(b, n)| {
            let i = &ir.blocks[b].code[n];
            matches!(i.op, Op::Memory(Access::Store)) && ir.uint(i.args[1]).is_ok()
        }) {
            continue;
        }
        for (value, fence) in word.reads {
            let Some(site @ (b, n)) = fence else { continue };
            if word.writes.iter().any(|&(w, k)| {
                if w == b {
                    k < n
                } else {
                    cfg::dominates(&dom, w, b)
                }
            }) && stable_until_sync(ir, &sync, &word.writes, site)
            {
                plan.memory.atomics.insert(base);
                plan.memory.serialized.insert(base);
                published.insert(value);
            }
        }
    }
    Ok(published.len() != before)
}
