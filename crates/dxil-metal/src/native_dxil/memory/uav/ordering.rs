//! Report source paths separately from the stronger fences emitted in Metal.
use super::super::barrier;
use crate::native_dxil::{bindings::Plan, ir::*, Result};

/// Possible paths in the checked DXIL, before Metal adds fences. A path can
/// be infeasible or touch independent data. Handle-specific fences cannot
/// prove ordering of *all* UAVs. Clear flags do not establish race freedom,
/// synchronization between lanes, or the application's dispatch protocol.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct UavOrdering {
    /// Ordinary coherent store followed by an interlocked update on a path
    /// with no intervening whole-UAV device fence.
    pub may_signal_without_device_fence: bool,
    /// Interlocked update followed by an ordinary coherent load on such a path.
    pub may_observe_without_device_fence: bool,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct Pending {
    store: bool,
    update: bool,
}

impl Pending {
    fn union(self, other: Self) -> Self {
        Self {
            store: self.store || other.store,
            update: self.update || other.update,
        }
    }
}

pub(in crate::native_dxil) fn source_ordering(ir: &Shader, plan: &Plan) -> Result<UavOrdering> {
    let mut gaps = UavOrdering::default();
    if !plan.access.iter().any(|r| r.globally_coherent && r.atomic) {
        return Ok(gaps);
    }
    let coherent = |i: &Inst| plan.access[plan.handles[&i.args[0]]].globally_coherent;
    // Union at joins, including loop backedges. Only reachable operations
    // on this invocation's path contribute. Other lanes need their own sync.
    let mut incoming = vec![None; ir.blocks.len()];
    incoming[0] = Some(Pending::default());
    let mut work = vec![0];
    while let Some(b) = work.pop() {
        let mut pending = incoming[b].unwrap();
        for i in &ir.blocks[b].code {
            let Op::Dx { opcode, .. } = i.op else {
                continue;
            };
            match opcode {
                80 | 244 | 245 if barrier::covers_device_uavs(ir, i, opcode)? => {
                    pending = Pending::default();
                }
                67 | 69 | 140 if coherent(i) => pending.store = true,
                78 | 79 => {
                    gaps.may_signal_without_device_fence |= pending.store;
                    pending.update = true;
                }
                66 | 68 | 139 if coherent(i) => {
                    gaps.may_observe_without_device_fence |= pending.update;
                }
                _ => {}
            }
        }
        for next in ir.blocks[b].exit.targets() {
            let merged = incoming[next].unwrap_or_default().union(pending);
            if incoming[next] != Some(merged) {
                incoming[next] = Some(merged);
                work.push(next);
            }
        }
    }
    Ok(gaps)
}
