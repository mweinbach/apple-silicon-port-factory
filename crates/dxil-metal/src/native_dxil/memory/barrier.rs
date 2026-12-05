//! Preserve the distinction between a per-thread fence and a rendezvous.
//! Only the latter needs group-uniform control and structured emission.
use super::super::{bindings::Plan, cfg, convergence, invalid, ir::*, unsupported, Result};
use super::{atomic, Access};
use crate::DescriptorRangeType as Class;
pub(in super::super) use convergence::varying_blocks;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

mod publication;

struct Barrier {
    sync: bool,
    shared: bool,
    uav: bool,
    device: bool,
    group: bool,
}

fn decode(ir: &Shader, i: &Inst, op: u32) -> Result<Barrier> {
    let a = &i.args;
    let b = if op == 80 {
        // DXIL BarrierMode. Global and group UAV scopes are exclusive.
        let mode = ir.uint(a[0])?;
        if mode & !15 != 0 || mode & 14 == 0 || mode & 6 == 6 {
            return Err(invalid(format!("invalid barrier mode {mode:#x}")));
        }
        Barrier {
            sync: mode & 1 != 0,
            shared: mode & 8 != 0,
            uav: mode & 6 != 0,
            device: mode & 2 != 0,
            group: mode & 12 != 0,
        }
    } else {
        // SM 6.8. ALL_MEMORY masks away node memory for ordinary compute.
        // A handle barrier can conservatively fence all UAV accesses,
        // including those through another descriptor aliasing that handle.
        let mut memory = if op == 245 { 1 } else { ir.uint(a[0])? };
        let semantics = ir.uint(a[1])?;
        if memory & !15 != 0 || semantics & !7 != 0 {
            return Err(invalid(format!(
                "unknown barrier flags {memory:#x}/{semantics:#x}"
            )));
        }
        if memory == 15 {
            memory = if ir.threads.contains(&0) { 1 } else { 3 };
        } else if memory & 12 != 0 {
            return Err(unsupported("node memory barrier"));
        }
        if semantics & 4 != 0 && memory & 1 == 0 || semantics & 2 != 0 && memory == 0 {
            return Err(invalid("barrier scope without corresponding memory"));
        }
        Barrier {
            sync: semantics & 1 != 0,
            shared: memory & 2 != 0,
            uav: memory & 1 != 0,
            device: semantics & 4 != 0,
            group: semantics & 2 != 0,
        }
    };
    if (b.sync || b.shared || b.group) && ir.threads.contains(&0) {
        return Err(unsupported(
            "group barrier requires a stage with group dimensions",
        ));
    }
    Ok(b)
}

pub(in super::super) fn verify(
    ir: &Shader,
    plan: &Plan,
    i: &Inst,
    op: u32,
    signature: impl Fn(&str, Ty, &[Ty]) -> Result<()>,
) -> Result<()> {
    match op {
        80 => signature("barrier", Ty::Void, &[UINT])?,
        244 => signature("barrierByMemoryType", Ty::Void, &[UINT, UINT])?,
        245 => {
            signature("barrierByMemoryHandle", Ty::Void, &[Ty::Handle, UINT])?;
            let n = plan
                .handles
                .get(&i.args[0])
                .ok_or_else(|| invalid("unresolved barrier handle"))?;
            if plan.access[*n].class != Class::Uav {
                return Err(invalid("memory handle barrier requires a UAV"));
            }
        }
        _ => return Err(unsupported("node record barrier")),
    }
    decode(ir, i, op)?;
    Ok(())
}

/// A handle-specific fence can be widened during emission, but cannot prove
/// publication of all other UAVs in the source.
pub(super) fn covers_device_uavs(ir: &Shader, i: &Inst, op: u32) -> Result<bool> {
    let b = decode(ir, i, op)?;
    Ok(op != 245 && b.device && b.uav)
}

pub(in super::super) fn emit(
    s: &mut String,
    ir: &Shader,
    i: &Inst,
    op: u32,
    device_coherent: bool,
) -> Result<()> {
    let b = decode(ir, i, op)?;
    let flags = match (b.shared, b.uav) {
        (true, true) => {
            "mem_flags::mem_threadgroup | mem_flags::mem_device | mem_flags::mem_texture"
        }
        (true, false) => "mem_flags::mem_threadgroup",
        (false, true) => "mem_flags::mem_device | mem_flags::mem_texture",
        (false, false) => "mem_flags::mem_none",
    };
    let scope = if b.device {
        "thread_scope_device"
    } else if b.group || b.sync {
        "thread_scope_threadgroup"
    } else {
        "thread_scope_thread"
    };
    if b.sync {
        // The execution rendezvous is always local to the group. When a
        // source barrier also orders device-coherent UAVs, explicitly order
        // publication before it and observation after it on the device.
        const FENCE: &str = "  atomic_thread_fence(mem_flags::mem_device | mem_flags::mem_texture, memory_order_seq_cst, thread_scope_device);\n";
        if device_coherent && b.device {
            s.push_str(FENCE);
        }
        writeln!(s, "  threadgroup_barrier({flags}, {scope});").unwrap();
        if device_coherent && b.device {
            s.push_str(FENCE);
        }
    } else if b.shared || b.uav {
        writeln!(
            s,
            "  atomic_thread_fence({flags}, memory_order_seq_cst, {scope});"
        )
        .unwrap();
    } else {
        // The SM 6.8 specification defines Barrier(0,0) as having no effect.
        s.push_str("  // Barrier(0, 0) requests neither ordering nor synchronization.\n");
    }
    Ok(())
}

// A synchronized read of one shared atomic word broadcasts its final
// value even when different lanes contributed to the reduction. Require
// an initializing store and rule out *all* later writes, including via an
// alias, on another arm, or on the next iteration. The old value returned
// by the atomic itself is never uniform by this argument.
fn published_word(
    ir: &Shader,
    plan: &Plan,
    dom: &[Option<usize>],
    b: usize,
    fence: usize,
    base: Id,
) -> bool {
    // The single-word candidate is addressed directly. A write through
    // an alias is sufficient to invalidate the proof but never establishes
    // that the word has been initialized.
    let initializes = |i: &Inst| match &i.op {
        Op::Memory(Access::Store) => i.args[0] == base,
        Op::Memory(Access::Atomic(a)) => i.args[0] == base && a.op == atomic::Operation::Exchange,
        _ => false,
    };
    let mut n = b;
    loop {
        let code = &ir.blocks[n].code;
        let before = if n == b {
            &code[..fence]
        } else {
            code.as_slice()
        };
        if before.iter().any(initializes) {
            break;
        }
        let Some(parent) = dom[n].filter(|&p| p != n) else {
            return false;
        };
        n = parent;
    }
    let writes = |i: &Inst| {
        matches!(i.op, Op::Memory(Access::Store | Access::Atomic(_)))
            && plan.memory.origins.get(&i.args[0]) == Some(&base)
    };
    if ir.blocks[b].code[fence + 1..].iter().any(writes) {
        return false;
    }
    let mut seen = vec![false; ir.blocks.len()];
    let mut todo = ir.blocks[b].exit.targets();
    while let Some(n) = todo.pop() {
        if std::mem::replace(&mut seen[n], true) {
            continue;
        }
        if ir.blocks[n].code.iter().any(writes) {
            return false;
        }
        todo.extend(ir.blocks[n].exit.targets());
    }
    true
}

pub(in super::super) fn check_convergence(ir: &Shader, plan: &mut Plan) -> Result<bool> {
    let mut sync = Vec::new();
    let mut candidates = BTreeMap::<_, Vec<Id>>::new();
    for (b, block) in ir.blocks.iter().enumerate() {
        let mut shared = None;
        for (n, i) in block.code.iter().enumerate() {
            match i.op {
                Op::Dx {
                    opcode: op @ (80 | 244 | 245),
                    ..
                } => {
                    let barrier = decode(ir, i, op)?;
                    if barrier.sync {
                        sync.push((b, i.loc));
                        if barrier.shared {
                            shared = Some(n);
                        }
                    }
                }
                Op::Memory(Access::Load) => {
                    if let Some(fence) = shared {
                        let base = i.args[0];
                        if plan.memory.atomics.contains(&base)
                            && ir
                                .globals
                                .get(&base)
                                .is_some_and(|g| g.initial.is_none() && g.words == 1)
                        {
                            candidates
                                .entry((b, fence, base))
                                .or_default()
                                .push(i.result.unwrap());
                        }
                    }
                }
                _ => (),
            }
        }
    }
    if sync.is_empty() {
        return Ok(false);
    }
    let mut published = BTreeSet::new();
    if !candidates.is_empty() {
        let dom = cfg::dominators(&cfg::order(&ir.blocks)?, &cfg::predecessors(&ir.blocks)?);
        for ((b, fence, base), values) in candidates {
            if published_word(ir, plan, &dom, b, fence, base) {
                published.extend(values);
            }
        }
    }
    plan.memory.masked_sync = match convergence::check_group(ir, plan, &published, &sync) {
        Ok(mask) => mask,
        Err(e) => {
            if !publication::extend(ir, plan, &mut published)? {
                return Err(e);
            }
            // Every rendezvous used for publication or reuse must itself
            // pass the group control proof, including the loop checks.
            convergence::check_group(ir, plan, &published, &sync)?
        }
    };
    Ok(true)
}
