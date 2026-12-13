//! Forward only an already executed, identical TextureLoad. A descriptor
//! being fixed here means the same SSA handle at execution, not the value
//! of any descriptor when recording commands. In particular a volatile
//! descriptor may change before submission. D3D12 forbids a simultaneous
//! writer to the texels being read even with ALLOW_SIMULTANEOUS_ACCESS.
use super::{cfg, invalid, pure, Id, Inst, Op, Plan, Result, Shader};
use crate::native_dxil::{
    bindings::{Binding, ResourceKind},
    guarded,
    memory::Access,
};
use crate::DescriptorRangeType;
use std::collections::BTreeMap;

type Texel = (Id, [Id; 8]);

pub(super) fn texel(ir: &Shader, plan: &Plan, i: &Inst) -> Option<Texel> {
    let Op::Dx { opcode: 66, callee } = i.op else {
        return None;
    };
    let args: [Id; 8] = i.args.as_slice().try_into().ok()?;
    let view = plan.access.get(*plan.handles.get(&args[0])?)?;
    if !matches!(view.binding, Binding::Table { .. })
        || !guarded::singleton(view)
        || view.class != DescriptorRangeType::Srv
        || !matches!(view.kind, ResourceKind::Texture2d { component: 9 })
        || !view.read
        || !view.texel_load
        || view.write
        || view.atomic
        || view.comparison
        || view.raster_ordered
        || view.globally_coherent
        || view.guarded_texture
        || view.guarded_raw
        || view.indexed_draw.is_some()
        || view.mip_guard.is_some()
        || view.inactive.is_some()
        || plan.ordered.typed(view)
    {
        return None;
    }
    // Both the mip and the two live coordinates must be defined. Require
    // identical IDs even for constants, with no dynamic offset or slice.
    if args[1..4].iter().any(|&v| ir.defined(v).is_err()) || !args[4..].iter().all(|&v| ir.undef(v))
    {
        return None;
    }
    Some((callee, args))
}

// A group rendezvous or a write to thread-private/threadgroup storage
// cannot modify a texture. Keep these operations at their original sites.
// Reject all device fences, potential device writes and unknown opcodes.
fn preserves_device(ir: &Shader, i: &Inst, device_sync: bool) -> bool {
    match i.op {
        Op::Dx { opcode: 80, .. } => matches!(
            i.args.as_slice(),
            [mode] if ir.uint(*mode).is_ok_and(|m| {
                m == 8 || (!device_sync && matches!(m, 1 | 9))
            })
        ),
        Op::Dx {
            opcode: 57 | 59..=66 | 68 | 72 | 110..=123 | 139 | 216..=218,
            ..
        }
        | Op::Memory(
            Access::Alloca { .. }
            | Access::Offset { .. }
            | Access::Bitcast
            | Access::Load
            | Access::Store
            | Access::Atomic(_)
            | Access::Lifetime,
        ) => true,
        _ => pure(i),
    }
}

/// A dirty predecessor disqualifies the whole block. Propagate to a
/// fixed point, including through back edges. This deliberately gives up
/// reuse after an effect even when its destination appears unrelated.
fn clean_prefixes(ir: &Shader, plan: &Plan) -> Vec<usize> {
    // Keep the same boundary as memory::barrier::emit. A signaling
    // lane can acquire data for a peer even when its device atomic
    // does not dominate the peer's reads.
    let device_sync = plan.access.iter().any(|r| r.globally_coherent && r.atomic);
    let mut work = Vec::new();
    let mut lengths: Vec<_> = ir
        .blocks
        .iter()
        .map(|b| {
            if let Some(end) = b
                .code
                .iter()
                .position(|i| !preserves_device(ir, i, device_sync))
            {
                work.extend(b.exit.targets());
                end
            } else {
                b.code.len()
            }
        })
        .collect();
    let mut dirty = vec![false; ir.blocks.len()];
    while let Some(b) = work.pop() {
        if !std::mem::replace(&mut dirty[b], true) {
            lengths[b] = 0;
            work.extend(ir.blocks[b].exit.targets());
        }
    }
    lengths
}

pub(in crate::native_dxil) fn derive(ir: &Shader, plan: &Plan) -> Result<BTreeMap<Id, Id>> {
    let mut pairs = BTreeMap::new();
    if !crate::native_dxil::wave::is_compute(ir)
        || ir.disable_optimizations
        || ir
            .blocks
            .iter()
            .flat_map(|b| &b.code)
            .filter(|i| texel(ir, plan, i).is_some())
            .nth(1)
            .is_none()
    {
        return Ok(pairs);
    }
    let order = cfg::order(&ir.blocks)?;
    let pred = cfg::predecessors(&ir.blocks)?;
    let parent = cfg::dominators(&order, &pred);
    let mut children = vec![Vec::new(); ir.blocks.len()];
    for &b in order.iter().skip(1) {
        let p = parent[b].ok_or_else(|| invalid("missing dominator for texture load"))?;
        children[p].push(b);
    }
    let lengths = clean_prefixes(ir, plan);
    // Scope the table to the current dominator chain. No recursion,
    // copies of the table, inserted loads or new phi nodes.
    let mut available = BTreeMap::new();
    let mut inserted = Vec::new();
    let mut work = vec![(0, None)];
    while let Some((b, unwind)) = work.pop() {
        if let Some(base) = unwind {
            for key in inserted.drain(base..) {
                available.remove(&key);
            }
            continue;
        }
        work.push((b, Some(inserted.len())));
        for i in &ir.blocks[b].code[..lengths[b]] {
            let Some(key) = texel(ir, plan, i) else {
                continue;
            };
            let Some(id) = i.result else { continue };
            let &mut first = available.entry(key).or_insert_with(|| {
                inserted.push(key);
                id
            });
            if first != id {
                pairs.insert(id, first);
            }
        }
        work.extend(children[b].iter().map(|&child| (child, None)));
    }
    Ok(pairs)
}
