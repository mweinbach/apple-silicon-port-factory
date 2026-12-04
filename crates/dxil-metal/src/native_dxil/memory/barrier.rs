//! Preserve the distinction between a per-thread fence and a rendezvous.
//! Only the latter needs group-uniform control and structured emission.
use super::super::{bindings::Plan, cfg, emit, invalid, ir::*, math, unsupported, Result};
use crate::DescriptorRangeType as Class;
use std::fmt::Write;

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

pub(in super::super) fn emit(s: &mut String, ir: &Shader, i: &Inst, op: u32) -> Result<()> {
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
        writeln!(s, "  threadgroup_barrier({flags}, {scope});").unwrap();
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

// Positive list. A uniform resource index does not imply uniform mutable
// memory, a uniform wave result need not be group-uniform, and an unknown
// stage operation must default to varying. CBV contents are read-only.
fn follows_operands(i: &Inst) -> bool {
    match i.op {
        Op::Binary { .. }
        | Op::Compare { .. }
        | Op::Cast(_)
        | Op::Extract(_)
        | Op::Select
        | Op::Phi(_) => true,
        Op::Dx { opcode, .. } => {
            matches!(opcode, 57 | 59 | 94 | 216 | 217) || math::signature(opcode).is_some()
        }
        _ => false,
    }
}

/// Mark possibly divergent blocks and SSA results to a fixed point. A varying
/// branch controls both arms up to its immediate postdominator. At the join,
/// different incoming edges can still select different phi values. Following
/// back edges also marks loop headers whose trip count can vary. A uniform
/// induction phi stays uniform unless one of its inputs or edges is tainted.
pub(in super::super) fn varying_blocks(ir: &Shader) -> Result<Vec<bool>> {
    let pred = cfg::predecessors(&ir.blocks)?;
    let join = emit::joins(ir, &pred);
    let order = cfg::order(&ir.blocks)?;
    if order.iter().any(|&b| join[b].is_none()) {
        return Err(unsupported(
            "cannot prove group convergence without an exit path",
        ));
    }
    let mut users = vec![Vec::new(); ir.values.len()];
    let mut branches = vec![Vec::new(); ir.values.len()];
    let mut work = Vec::new();
    for &b in &order {
        let block = &ir.blocks[b];
        if let Some(id) = block.exit.operand() {
            branches[id].push(b);
        }
        for i in &block.code {
            let Some(id) = i.result else { continue };
            if super::super::wave::group_uniform(ir, i) {
                // Ignore operand variation only. The fixed point below still
                // propagates divergent control to every result in the block.
                continue;
            }
            if follows_operands(i) {
                for &arg in &i.args {
                    users[arg].push(id);
                }
            } else {
                work.push(id);
            }
        }
    }
    let mut varying = vec![false; ir.values.len()];
    let mut divergent = vec![false; ir.blocks.len()];
    let mut visited = vec![None; ir.blocks.len()];
    while let Some(id) = work.pop() {
        if std::mem::replace(&mut varying[id], true) {
            continue;
        }
        work.extend(&users[id]);
        for &branch in &branches[id] {
            let stop = join[branch].unwrap();
            let mut stack = ir.blocks[branch].exit.targets();
            while let Some(b) = stack.pop() {
                if visited[b] == Some(branch) {
                    continue;
                }
                visited[b] = Some(branch);
                let block = &ir.blocks[b];
                if b == stop {
                    work.extend(
                        block
                            .code
                            .iter()
                            .take_while(|i| matches!(i.op, Op::Phi(_)))
                            .filter_map(|i| i.result),
                    );
                } else {
                    if !std::mem::replace(&mut divergent[b], true) {
                        work.extend(block.code.iter().filter_map(|i| i.result));
                    }
                    stack.extend(block.exit.targets());
                }
            }
        }
    }
    Ok(divergent)
}

pub(super) fn check_convergence(ir: &Shader) -> Result<bool> {
    let mut sync = Vec::new();
    for (b, block) in ir.blocks.iter().enumerate() {
        for i in &block.code {
            if let Op::Dx {
                opcode: op @ (80 | 244 | 245),
                ..
            } = i.op
            {
                if decode(ir, i, op)?.sync {
                    sync.push((b, i.loc));
                }
            }
        }
    }
    if sync.is_empty() {
        return Ok(false);
    }
    let varying = varying_blocks(ir)?;
    for (b, loc) in sync {
        if varying[b] {
            return Err(unsupported(
                "group synchronization in potentially nonuniform control flow",
            )
            .at(loc));
        }
    }
    Ok(true)
}
