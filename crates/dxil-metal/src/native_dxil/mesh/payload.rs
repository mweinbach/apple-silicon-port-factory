//! AS and MS communicate an array of original DXIL words. The independent
//! stages need not use the same C type name or Metal's struct packing.
use super::super::{
    cfg,
    decode::{storage::storage_bytes, Import, Type},
    invalid,
    ir::*,
    memory, unsupported, Result,
};
use super::{grid, Interface};
use crate::StageInfo;

impl Interface {
    pub(in crate::native_dxil) fn payload_words(&self) -> u32 {
        match self.info {
            StageInfo::Mesh {
                max_payload_size_in_bytes,
                ..
            }
            | StageInfo::Amplification {
                max_payload_size_in_bytes,
                ..
            } => max_payload_size_in_bytes / 4,
            _ => unreachable!("mesh stage"),
        }
    }

    /// Resolve pointees before the importer drops nominal LLVM types. The
    /// common call decoder has already checked exact declaration/operand IDs.
    pub(in crate::native_dxil) fn check_payload_types(&self, reader: &Import) -> Result<()> {
        for i in reader.ir.blocks.iter().flat_map(|b| &b.code) {
            let (ptr, callee, family) = match i.op {
                Op::Dx {
                    opcode: 170,
                    callee,
                } => (i.result, callee, "getMeshPayload"),
                Op::Dx {
                    opcode: 173,
                    callee,
                } => (i.args.get(3).copied(), callee, "dispatchMesh"),
                _ => continue,
            };
            let ty = ptr
                .and_then(|id| reader.value_types.get(id))
                .and_then(|&t| reader.types.get(t));
            let Some(&Type::Pointer(elem, actual)) = ty else {
                return Err(invalid("missing typed mesh payload pointer").at(i.loc));
            };
            let Some(Type::Struct(name, _)) = reader.types.get(elem) else {
                return Err(unsupported("non-struct mesh payload").at(i.loc));
            };
            if actual != memory::PRIVATE && !(family == "dispatchMesh" && actual == memory::SHARED)
            {
                return Err(unsupported(format!("mesh payload address space {actual}")).at(i.loc));
            }
            let Data::Function(function) = &reader.ir.value(callee)?.data else {
                return Err(invalid("missing payload declaration").at(i.loc));
            };
            if function != &format!("dx.op.{family}.{name}") {
                return Err(
                    invalid(format!("payload overload {function} disagrees with {name}")).at(i.loc),
                );
            }
            let bytes = storage_bytes(&reader.types, elem)?;
            if bytes != self.payload_words() * 4 {
                return Err(invalid(format!(
                    "payload type has {bytes} bytes, disagrees with entry"
                ))
                .at(i.loc));
            }
        }
        Ok(())
    }

    pub(super) fn dispatch<'a>(&self, ir: &'a Shader) -> Result<(usize, &'a Inst)> {
        let mut calls = ir
            .blocks
            .iter()
            .enumerate()
            .flat_map(|(b, block)| block.code.iter().map(move |i| (b, i)))
            .filter(|(_, i)| matches!(i.op, Op::Dx { opcode: 173, .. }));
        let i = calls
            .next()
            .ok_or_else(|| invalid("amplification entry without DispatchMesh"))?;
        if calls.next().is_some() {
            return Err(invalid("multiple DispatchMesh calls"));
        }
        Ok(i)
    }

    pub(super) fn check_dispatch(&self, ir: &Shader, layout: &memory::Layout) -> Result<()> {
        let (block, i) = self.dispatch(ir)?;
        let b = &ir.blocks[block];
        if !matches!(b.exit, Exit::Return)
            || !matches!(
                b.code
                    .iter()
                    .rev()
                    .map(|i| &i.op)
                    .find(|op| !matches!(op, Op::Memory(memory::Access::Lifetime))),
                Some(Op::Dx { opcode: 173, .. })
            )
        {
            return Err(
                unsupported("DispatchMesh must terminate the amplification entry").at(i.loc),
            );
        }
        let order = cfg::order(&ir.blocks)?;
        if !order.contains(&block)
            || order
                .iter()
                .any(|&id| id != block && matches!(ir.blocks[id].exit, Exit::Return))
            || memory::barrier::varying_blocks(ir)?[block]
        {
            return Err(unsupported("cannot prove a single converged DispatchMesh").at(i.loc));
        }
        let ptr = i.args[3];
        let shared = ir
            .globals
            .get(&ptr)
            .is_some_and(|g| g.initial.is_none() && g.words == self.payload_words());
        let private = ir.blocks[0].code.iter().any(|i| {
            i.result == Some(ptr)
                && matches!(i.op, Op::Memory(memory::Access::Alloca { words }) if words == self.payload_words())
        });
        if !shared && !private {
            return Err(unsupported(
                "DispatchMesh needs one complete groupshared or private payload allocation",
            )
            .at(i.loc));
        }
        grid::check(ir, layout, &i.args[..3]).map_err(|e| e.at(i.loc))
    }
}
