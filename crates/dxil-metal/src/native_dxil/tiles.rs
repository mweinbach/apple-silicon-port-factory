//! A bounded witness for an indirect image write. Reconstruct from checked
//! source on cache hits too. This proves neither full coverage nor a value
//! for any unwritten texel.
use super::{
    bindings::Plan,
    guarded::singleton,
    ir::{Exit, Id, Inst, Op, Shader, UINT},
    memory::Access,
    Binding, Passes, ResourceAccess, ResourceKind as Kind, Result,
};
use crate::{DescriptorRangeType as Class, RootSignature, ShaderStage};

/// For a one-dimensional dispatch, group x loads exactly one packed u32
/// at list[x]. Each invocation writes the same coordinate in every
/// destination (one or two images), 8 * (low16, high16) + (lane % 8,
/// lane / 8). The caller must establish the actual grid, list extent
/// and view sizes. Tiles can repeat or miss.
#[derive(Debug, PartialEq, Eq)]
pub struct TiledStores {
    bindings: Vec<ResourceAccess>,
    list: usize,
    destinations: Vec<usize>,
    gather: bool,
}

impl TiledStores {
    pub const THREADS: [u32; 3] = [64, 1, 1];

    pub fn bindings(&self) -> &[ResourceAccess] {
        &self.bindings
    }

    pub fn list(&self) -> usize {
        self.list
    }

    pub fn destinations(&self) -> &[usize] {
        &self.destinations
    }

    /// True only when both checked graphs contain TextureGather. This
    /// distinguishes the additional cases from existing mandatory writes.
    pub fn uses_gather(&self) -> bool {
        self.gather
    }

    /// Prove the original graph and the graph consumed by the emitter.
    /// Check binding identity through optimization independently of late
    /// sampler permissions, which belong to the final library.
    pub fn from_dxil(dxil: &[u8], root: &RootSignature) -> Result<Option<Self>> {
        Self::prove(dxil, root, false)
    }

    /// Also recognize straight-line gathers that contribute to payloads.
    /// Callers must still establish the grid and actual placement permissions.
    pub fn including_gathers(dxil: &[u8], root: &RootSignature) -> Result<Option<Self>> {
        Self::prove(dxil, root, true)
    }

    fn prove(dxil: &[u8], root: &RootSignature, allow_gather: bool) -> Result<Option<Self>> {
        let (c, profile, _, _, module) = super::checked_module(dxil, Some(ShaderStage::Compute))?;
        let mut ir = super::decode::import(&module, &c, profile)?;
        let mut plan = super::verify::prepare(&mut ir, Some(root))?;
        let Some(mut before) = derive(&ir, &plan) else {
            return Ok(None);
        };
        if before.gather && !allow_gather {
            return Ok(None);
        }
        super::link_access(&mut ir, Some(root), &mut plan, Some(Passes::default()))?;
        super::compute_guards(&ir, &mut plan);
        let identity = |a: &ResourceAccess| {
            (
                a.binding, a.class, a.space, a.register, a.kind, a.read, a.write,
            )
        };
        if !before
            .bindings
            .iter()
            .map(identity)
            .eq(plan.access.iter().map(identity))
        {
            return Ok(None);
        }
        before.bindings.clone_from(&plan.access);
        Ok(derive(&ir, &plan).filter(|after| after == &before))
    }

    /// Consume row ordinals only with a complete matching loaded plan.
    pub fn for_library(mut self, rows: &[ResourceAccess]) -> Option<Self> {
        super::packed_filter::match_consumers(&mut self.bindings, rows).then_some(self)
    }
}

fn derive(ir: &Shader, plan: &Plan) -> Option<TiledStores> {
    let [block] = ir.blocks.as_slice() else {
        return None;
    };
    if ir.threads != TiledStores::THREADS || !matches!(block.exit, Exit::Return) {
        return None;
    }
    let mut list = None;
    let mut outputs = Vec::new();
    for (n, a) in plan.access.iter().enumerate() {
        if !singleton(a)
            || !matches!(a.binding, Binding::Table { .. })
            || plan.access[..n].iter().any(|b| b.binding == a.binding)
            || a.atomic
            || a.counter
            || a.globally_coherent
            || a.raster_ordered
            || a.guarded_index()
            || a.mip_guard.is_some()
            || a.inactive.is_some()
        {
            return None;
        }
        match (a.class, a.kind, a.read, a.write) {
            (Class::Cbv, Kind::ConstantBuffer { .. }, true, false)
            | (Class::Sampler, Kind::Sampler, true, false)
            | (Class::Srv, Kind::Texture2d { component: 9 | 14 }, true, false) => (),
            (Class::Srv, Kind::Structured { stride: 4 }, true, false) if list.is_none() => {
                list = Some(n)
            }
            (Class::Uav, Kind::Texture2d { component: 9 | 14 }, false, true) => outputs.push(n),
            _ => return None,
        }
    }
    let list = list?;
    if !matches!(outputs.len(), 1 | 2) {
        return None;
    }
    // Each declared output must be consumed by exactly one whole store
    // below, including when the list and a single image are the only rows.
    let destinations = outputs.clone();
    let mut defs = vec![None; ir.values.len()];
    let mut load = None;
    let mut coords = None;
    let mut gather = false;
    for i in &block.code {
        if let Some(id) = i.result {
            defs[id] = Some(i);
        }
        let a = &i.args;
        match i.op {
            // One straight-line block. Local and group storage can affect
            // payloads only. All lanes reach any group rendezvous together.
            Op::Binary { .. }
            | Op::Cast(_)
            | Op::Extract(_)
            | Op::Compare { .. }
            | Op::Select
            | Op::Memory(Access::Offset { .. } | Access::Load | Access::Store)
            | Op::Dx {
                opcode: 6..=56 | 57 | 59 | 62 | 66 | 93 | 130 | 131 | 216 | 217,
                ..
            } => (),
            Op::Dx { opcode: 80, .. } if ir.uint(a[0]).ok()? == 9 => (),
            // Verified TextureGather reads a texture through its sampler.
            // The independent SSA match below excludes gathered values
            // from both the list index and every store address.
            Op::Dx { opcode: 73, .. } => gather = true,
            Op::Dx { opcode: 139, .. } => {
                if load.is_some()
                    || *plan.handles.get(&a[0])? != list
                    || ir.uint(a[2]).ok()? != 0
                    || ir.uint(a[3]).ok()? != 1
                    || ir.uint(a[4]).ok()? != 4
                {
                    return None;
                }
                load = Some((i.result?, a[1]));
            }
            Op::Dx { opcode: 67, .. } => {
                let row = *plan.handles.get(&a[0])?;
                outputs.remove(outputs.iter().position(|&n| n == row)?);
                let xy = [a[1], a[2]];
                if ir.uint(a[8]).ok()? != 15 || *coords.get_or_insert(xy) != xy {
                    return None;
                }
            }
            _ => return None,
        }
    }
    if !outputs.is_empty() {
        return None;
    }
    coordinates(ir, &defs, load?, coords?)?;
    Some(TiledStores {
        bindings: plan.access.clone(),
        list,
        destinations,
        gather,
    })
}

// Match individual SSA edges. In particular, two shifts from different
// inputs, another list element, or a wrap promise on the unmasked low half
// cannot prove a write. The high half fits in 16 bits before shifting, so
// that one shift satisfies both signed and unsigned no-wrap flags.
fn coordinates(
    ir: &Shader,
    defs: &[Option<&Inst>],
    (load, index): (Id, Id),
    [x, y]: [Id; 2],
) -> Option<()> {
    let binary = |id: Id, op: u32, allowed: u32| {
        let i = defs[id]?;
        let Op::Binary { code, flags } = i.op else {
            return None;
        };
        (ir.ty(id).ok()? == UINT && code == op && flags & !allowed == 0)
            .then_some((i.args[0], i.args[1]))
    };
    let constant = |id, op, k, allowed| {
        let (v, c) = binary(id, op, allowed)?;
        (ir.uint(c).ok()? == k).then_some(v)
    };
    const SHL: u32 = 7;
    const LSHR: u32 = 8;
    const AND: u32 = 10;
    const OR: u32 = 11;
    let tid = constant(index, LSHR, 6, 0)?;
    let thread = defs[tid]?;
    if !matches!(thread.op, Op::Dx { opcode: 93, .. }) || ir.uint(thread.args[0]).ok()? != 0 {
        return None;
    }
    let (base_x, lane_x) = binary(x, OR, 0)?;
    let (base_y, lane_y) = binary(y, OR, 0)?;
    let word = constant(constant(base_x, AND, 0x7fff8, 0)?, SHL, 3, 0)?;
    let extract = defs[word]?;
    (matches!(extract.op, Op::Extract(0))
        && extract.args[0] == load
        && constant(constant(base_y, SHL, 3, 3)?, LSHR, 16, 0)? == word
        && constant(lane_x, AND, 7, 0)? == tid
        && constant(constant(lane_y, AND, 7, 0)?, LSHR, 3, 0)? == tid)
        .then_some(())
}

#[cfg(test)]
mod tests;
