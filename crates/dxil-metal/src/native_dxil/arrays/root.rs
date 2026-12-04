//! Optional proof for one immutable inline root word. This never changes the
//! shader. The recorded word can determine a descriptor address, while the
//! descriptor itself still has to be resolved at final submission.
use super::*;

/// Absolute DXIL register (table) or heap slot (direct), evaluated as
/// `((word >> shift) & mask).wrapping_add(add)` in unsigned 32-bit arithmetic.
/// The caller must establish the exact, initialized and unpatched word in
/// the root image consumed by this invocation. A GPU buffer is never a word
/// source for this proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RootIndex {
    /// Absolute byte offset in the global root image.
    pub offset: u32,
    pub shift: u8,
    pub mask: u32,
    pub add: u32,
}

impl RootIndex {
    pub(crate) fn valid(self) -> bool {
        self.offset % 4 == 0 && self.shift < 32 && self.mask <= u32::MAX >> self.shift
    }

    /// Require a read of the corresponding inline CBV word in the same
    /// stage. The renderer also checks actual layout, visibility and writes.
    pub fn has_source(self, stage: &[ResourceAccess]) -> bool {
        self.valid()
            && stage.iter().any(|r| {
                let (Binding::Constants { offset, words }, Kind::ConstantBuffer { bytes }) =
                    (r.binding, r.kind)
                else {
                    return false;
                };
                r.class == Class::Cbv
                    && r.read
                    && offset % 4 == 0
                    && self
                        .offset
                        .checked_sub(offset)
                        .is_some_and(|delta| delta / 4 < words && delta / 4 < bytes / 4)
            })
    }
}

impl ResourceAccess {
    /// Resolve one proved selector for this recorded command. Retain the
    /// original stage list for alias analysis. The returned singleton still
    /// requires the usual heap, extent, view, lifetime and hazard checks.
    pub fn select_root_word(&self, offset: u32, word: u32) -> Result<Self> {
        let p = self
            .root_index
            .ok_or_else(|| invalid("missing root index proof"))?;
        if !p.valid() || p.offset != offset || self.index_value.is_none() {
            return Err(invalid("inconsistent root index proof"));
        }
        let selected = ((word >> p.shift) & p.mask).wrapping_add(p.add);
        let first = match self.binding {
            Binding::Heap { index } => index,
            Binding::Table { .. } => self.register,
            _ => return Err(invalid("root index requires table or heap access")),
        };
        let delta = selected
            .checked_sub(first)
            .filter(|&d| self.count.is_none_or(|n| d < n))
            .ok_or_else(|| {
                unsupported(format!(
                    "root word selects {selected} outside the descriptor span"
                ))
            })?;
        let mut access = self.clone();
        access.binding = match self.binding {
            Binding::Table { offset, index } => {
                access.register = selected;
                let index = index
                    .checked_add(delta)
                    .ok_or_else(|| unsupported("selected table slot overflow"))?;
                Binding::Table { offset, index }
            }
            _ => Binding::Heap { index: selected },
        };
        access.count = Some(1);
        access.root_index = None;
        Ok(access)
    }
}

/// Only the ordinary global-root verifier calls this. Ray exports can
/// combine local and global root addresses with identical numeric offsets.
pub(in super::super) fn derive(ir: &Shader, plan: &mut Plan) {
    if !plan.access.iter().any(|r| r.index_value.is_some())
        || !plan
            .access
            .iter()
            .any(|r| matches!(r.binding, Binding::Constants { .. }))
    {
        return;
    }
    let mut defs = vec![None; ir.values.len()];
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if let Some(id) = i.result {
            defs[id] = Some(i);
        }
    }
    for n in 0..plan.access.len() {
        if let Some(id) = plan.access[n].index_value {
            plan.access[n].root_index = trace(ir, plan, &defs, id as Id);
        }
    }
}

fn trace(ir: &Shader, plan: &Plan, defs: &[Option<&Inst>], mut id: Id) -> Option<RootIndex> {
    let mut shift = 0u32;
    let mut mask = u32::MAX;
    let mut add = 0u32;
    // Walk backwards. Only constant operations with the exact representation
    // above can be folded. Never commute an add across a mask or a shift.
    for _ in 0..defs.len() {
        let i = defs[id]?;
        if ir.ty(id).ok()? != UINT {
            return None;
        }
        match i.op {
            Op::Binary { code, .. } => {
                let (next, constant) = if let Ok(c) = ir.uint(i.args[1]) {
                    (i.args[0], c)
                } else if matches!(code, 0 | 10) {
                    (i.args[1], ir.uint(i.args[0]).ok()?)
                } else {
                    return None;
                };
                match code {
                    0 if shift == 0 && mask == u32::MAX => add = add.wrapping_add(constant),
                    1 if shift == 0 && mask == u32::MAX => add = add.wrapping_sub(constant),
                    8 => {
                        shift = shift.checked_add(constant)?;
                        mask &= u32::MAX.checked_shr(shift)?;
                    }
                    10 => mask &= constant >> shift,
                    _ => return None,
                }
                id = next;
            }
            Op::Extract(lane @ 0..=3) => {
                let load = defs[i.args[0]]?;
                if !matches!(load.op, Op::Dx { opcode: 59, .. }) {
                    return None;
                }
                let source = &plan.access[*plan.handles.get(&load.args[0])?];
                let (Binding::Constants { offset, words }, Kind::ConstantBuffer { bytes }) =
                    (source.binding, source.kind)
                else {
                    return None;
                };
                let word = ir
                    .uint(load.args[1])
                    .ok()?
                    .checked_mul(4)?
                    .checked_add(lane)?;
                if word >= words || word >= bytes / 4 {
                    return None;
                }
                return Some(RootIndex {
                    offset: offset.checked_add(word.checked_mul(4)?)?,
                    shift: shift as u8,
                    mask,
                    add,
                });
            }
            _ => return None,
        }
    }
    None
}
