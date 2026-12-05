//! Source facts for bounded image handoffs. A dispatch is still a shader,
//! including all filtering and format conversion. These facts confer no
//! aliasing permission and say nothing about the final views or grid size.
use super::{
    bindings::Plan,
    guarded::{legacy_word, singleton},
    ir::{Exit, Id, Inst, Op, Shader, UINT},
    Binding, Passes, ResourceAccess, ResourceKind as Kind, Result,
};
use crate::{DescriptorRangeType as Class, RootSignature, ShaderStage};

pub mod witness;

/// One little-endian u32 added to a DispatchThreadID component. All row
/// numbers index the complete, checked binding plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageOffset {
    pub row: usize,
    pub byte: u32,
}

/// Per invocation there is at most one whole-texel write to this UAV.
/// For volumes, all its operands come from a single same-coordinate load.
/// Plain 2D stores may compute arbitrary values from their admitted inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageStore {
    pub volume_source: Option<usize>,
    pub destination: usize,
    /// True only if every returning path writes the texel. False leaves
    /// holes possible, even when the dispatch covers the whole image.
    pub unconditional: bool,
}

/// All possible stores use DispatchThreadID plus a common origin. Volumes
/// require unconditional matching loads and stores. Plain 2D images can
/// have partial writes and filtered inputs. Their origin must be zero.
#[derive(Debug, PartialEq, Eq)]
pub struct ImageStores {
    threads: [u32; 3],
    bindings: Vec<ResourceAccess>,
    stores: Vec<ImageStore>,
    witness: Vec<witness::Step>,
    offsets: [Option<ImageOffset>; 3],
    volume: bool,
}

impl ImageStores {
    /// Rebuild from the original request, even on a portable cache hit.
    /// Require agreement before optimization and on the actual emitter IR.
    pub fn from_dxil(dxil: &[u8], root: &RootSignature) -> Result<Option<Self>> {
        let (c, profile, _, _, module) = super::checked_module(dxil, Some(ShaderStage::Compute))?;
        let mut ir = super::decode::import(&module, &c, profile)?;
        let mut plan = super::verify::prepare(&mut ir, Some(root))?;
        let Some(mut before) = derive(&ir, &plan) else {
            return Ok(None);
        };
        super::link_access(&mut ir, Some(root), &mut plan, Some(Passes::default()))?;
        super::compute_guards(&ir, &mut plan);
        // Guard annotations (for example, a conditionally unused SRV)
        // belong only to the final contract. Require identical row identities
        // and use modes. No such annotation is used to prove coverage.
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
        Ok(derive(&ir, &plan).and_then(|after| before.agree(after)))
    }

    fn agree(mut self, mut after: Self) -> Option<Self> {
        // Losing an optional origin path must not weaken an existing
        // independent unconditional proof, or enable just one graph's path.
        if self.witness != after.witness {
            self.witness.clear();
            after.witness.clear();
        }
        (self == after).then_some(after)
    }

    /// Check against the complete compiled plan before consuming row indices.
    pub fn bindings(&self) -> &[ResourceAccess] {
        &self.bindings
    }

    /// As with DispatchUses, retain only permissions of the actual
    /// library when matching an older otherwise identical access plan.
    pub fn for_library(mut self, rows: &[ResourceAccess]) -> Option<Self> {
        super::packed_filter::match_consumers(&mut self.bindings, rows).then_some(self)
    }

    pub fn stores(&self) -> &[ImageStore] {
        &self.stores
    }

    /// Optional sufficient conditions for one actual conditional write
    /// at the origin. The host must validate the grid, views and live
    /// operands, and confirm execution before using any resulting bit.
    pub fn witness(&self) -> &[witness::Step] {
        &self.witness
    }

    /// None denotes a literal zero. Volatile words require a GPU check.
    pub fn offsets(&self) -> [Option<ImageOffset>; 3] {
        self.offsets
    }

    /// Exclusive upper bound from zero only if every offset is zero.
    /// A 2D dispatch must have exactly one z invocation per pixel.
    pub fn extent(&self, threads: [u32; 3], groups: [u32; 3]) -> Option<[u32; 3]> {
        if self.threads != threads || !groups.iter().all(|g| (1..=65535).contains(g)) {
            return None;
        }
        let n = [
            threads[0].checked_mul(groups[0])?,
            threads[1].checked_mul(groups[1])?,
            threads[2].checked_mul(groups[2])?,
        ];
        (self.volume || n[2] == 1).then_some(n)
    }
}

struct Graph<'a> {
    ir: &'a Shader,
    plan: &'a Plan,
    defs: Vec<Option<&'a Inst>>,
    volume: bool,
}

impl Graph<'_> {
    fn word(&self, id: Id) -> Option<ImageOffset> {
        let (r, word) = legacy_word(self.ir, self.plan, &self.defs, id)?;
        let Kind::ConstantBuffer { bytes } = r.kind else {
            return None;
        };
        let byte = word.checked_mul(4)?;
        if byte.checked_add(4)? > bytes {
            return None;
        }
        let row = self.plan.access.iter().position(|a| std::ptr::eq(a, r))?;
        Some(ImageOffset { row, byte })
    }

    fn axis(&self, id: Id, axis: u32) -> bool {
        self.defs[id].is_some_and(|i| {
            matches!(i.op, Op::Dx { opcode: 93, .. }) && self.ir.uint(i.args[0]).ok() == Some(axis)
        })
    }

    fn coordinates(&self, ids: &[Id]) -> Option<[Option<ImageOffset>; 3]> {
        let mut offsets = [None; 3];
        for axis in 0..if self.volume { 3 } else { 2 } {
            let id = ids[axis];
            if self.axis(id, axis as u32) {
                continue;
            }
            let add = self.defs[id]?;
            if !self.volume || !matches!(add.op, Op::Binary { code: 0, flags: 0 }) {
                return None;
            }
            let (x, y) = (add.args[0], add.args[1]);
            let v = if self.axis(x, axis as u32) {
                y
            } else if self.axis(y, axis as u32) {
                x
            } else {
                return None;
            };
            if self.ir.ty(v).ok()? != UINT {
                return None;
            }
            offsets[axis] = Some(self.word(v)?);
        }
        Some(offsets)
    }

    fn volume_source(&self, payload: &[Id], xyz: [Option<ImageOffset>; 3]) -> Option<usize> {
        let mut load = None;
        for &value in payload {
            let i = self.defs[value]?;
            let Op::Extract(0..=3) = i.op else {
                return None;
            };
            if *load.get_or_insert(i.args[0]) != i.args[0] {
                return None;
            }
        }
        let read = self.defs[load?]?;
        let a = &read.args;
        if !matches!(read.op, Op::Dx { opcode: 66, .. })
            || self.ir.uint(a[1]).ok()? != 0
            || self.coordinates(&a[2..5])? != xyz
            || a[5..]
                .iter()
                .any(|&v| !self.ir.undef(v) && self.ir.uint(v).ok() != Some(0))
        {
            return None;
        }
        self.plan.handles.get(&a[0]).copied()
    }
}

fn derive(ir: &Shader, plan: &Plan) -> Option<ImageStores> {
    let rows = &plan.access;
    let kind = rows.iter().find(|r| r.write)?.kind;
    let volume = match kind {
        Kind::Texture3d { component: 9 } => true,
        Kind::Texture2d { component: 9 | 14 } => false,
        _ => return None,
    };
    let mut outputs = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        if !singleton(r)
            || !matches!(r.binding, Binding::Table { .. })
            || rows[..i].iter().any(|b| b.binding == r.binding)
            || r.atomic
            || r.counter
            || r.globally_coherent
            || r.raster_ordered
        {
            return None;
        }
        match (r.class, r.kind, r.read, r.write) {
            (Class::Cbv, Kind::ConstantBuffer { .. }, true, false) => (),
            (Class::Sampler, Kind::Sampler, true, false) if !volume => (),
            (Class::Srv, Kind::Texture3d { component: 9 }, true, false) if volume => (),
            (Class::Uav, Kind::Texture3d { component: 9 }, false, true) if volume => {
                outputs.push(i)
            }
            (Class::Srv, Kind::Texture2d { component: 9 | 14 }, true, false) if !volume => (),
            (Class::Uav, Kind::Texture2d { component: 9 | 14 }, false, true) if !volume => {
                outputs.push(i)
            }
            _ => return None,
        }
    }
    if outputs.len() > 64 || volume && ir.blocks.len() != 1 {
        return None;
    }
    let mut defs = vec![None; ir.values.len()];
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if let Some(id) = i.result {
            defs[id] = Some(i);
        }
    }
    let g = Graph {
        ir,
        plan,
        defs,
        volume,
    };
    // Forward edges only. At a join union the possible stores (to reject
    // duplicates), intersect the definite stores (for coverage). Consider
    // both arms regardless of the captured values of any branch condition.
    let mut incoming = vec![None; ir.blocks.len() + 1];
    incoming[0] = Some((0u64, 0u64));
    let mut offsets = None;
    let mut sources = vec![None; outputs.len()];
    for (b, block) in ir.blocks.iter().enumerate() {
        let (mut may, mut must) = incoming[b]?;
        for i in &block.code {
            match i.op {
                Op::Binary { .. }
                | Op::Cast(_)
                | Op::Extract(_)
                | Op::Compare { .. }
                | Op::Select
                | Op::Phi(_)
                | Op::Dx {
                    // Pure scalar math, handle construction, ordinary reads
                    // and the global thread ID. Reject other effects, early
                    // termination, rendezvous and unrecognized operations.
                    opcode: 6..=56 | 57 | 59 | 62 | 66 | 73 | 93 | 216 | 217,
                    ..
                } => continue,
                Op::Dx { opcode: 67, .. } => (),
                _ => return None,
            }
            let a = &i.args;
            let dest = *plan.handles.get(&a[0])?;
            let n = outputs.iter().position(|&r| r == dest)?;
            let bit = 1 << n;
            if may & bit != 0 || ir.uint(a[8]).ok()? != 15 {
                return None;
            }
            may |= bit;
            must |= bit;
            let xyz = g.coordinates(&a[1..4])?;
            if *offsets.get_or_insert(xyz) != xyz {
                return None;
            }
            if volume {
                let src = g.volume_source(&a[4..8], xyz)?;
                if rows[src].class != Class::Srv {
                    return None;
                }
                sources[n] = Some(src);
            }
        }
        let next = match &block.exit {
            Exit::Return => vec![ir.blocks.len()],
            Exit::Jump(to) => vec![*to],
            Exit::Branch { yes, no, .. } => vec![*yes, *no],
            _ => return None,
        };
        for to in next {
            if to <= b {
                return None;
            }
            let (some, all) = incoming[to].get_or_insert((may, must));
            *some |= may;
            *all &= must;
        }
    }
    let (_, must) = incoming[ir.blocks.len()]?;
    if must == 0
        || !rows
            .iter()
            .any(|a| a.class == Class::Srv && (a.texel_load || a.sampled))
    {
        return None;
    }
    let mut stores = Vec::new();
    for (n, destination) in outputs.into_iter().enumerate() {
        let volume_source = sources[n];
        if volume
            && (volume_source.is_none()
                || stores
                    .iter()
                    .any(|s: &ImageStore| s.volume_source == volume_source))
        {
            return None;
        }
        stores.push(ImageStore {
            volume_source,
            destination,
            unconditional: must & (1 << n) != 0,
        });
    }
    Some(ImageStores {
        threads: ir.threads,
        bindings: rows.clone(),
        witness: g.witness(&stores).unwrap_or_default(),
        stores,
        offsets: offsets?,
        volume,
    })
}
