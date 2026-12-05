//! Lower physical dereferences to scalar transfers. Composite values stay
//! ordinary typed sums of their fields in Naga. Only memory uses byte strides.

use super::*;

impl Builder<'_> {
    fn intrinsic(
        &mut self,
        access: usize,
        width: u32,
        bits: u32,
        write: bool,
    ) -> Result<u32, Error> {
        if let Some(f) = self.output.intrinsics.get(&(access, width)) {
            return Ok(f.id);
        }
        let id = self.id()?;
        let f = emit::Intrinsic { id, access, width };
        let mut name = vec![id];
        name.extend(string_words(&f.name()));
        push(&mut self.names, Op::Name, &name);
        let result = if write { self.void } else { bits };
        let mut types = vec![result, self.address];
        if write {
            types.push(bits);
        }
        let sig = if let Some(&sig) = self.signatures.get(&types) {
            sig
        } else {
            let sig = self.id()?;
            let mut args = vec![sig];
            args.extend_from_slice(&types);
            push(&mut self.declarations, Op::TypeFunction, &args);
            self.signatures.insert(types.clone(), sig);
            sig
        };
        push(&mut self.functions, Op::Function, &[result, id, 0, sig]);
        for &ty in &types[1..] {
            let param = self.id()?;
            push(&mut self.functions, Op::FunctionParameter, &[ty, param]);
        }
        let label = self.id()?;
        push(&mut self.functions, Op::Label, &[label]);
        push(&mut self.functions, Op::Unreachable, &[]);
        push(&mut self.functions, Op::FunctionEnd, &[]);
        self.output.intrinsics.insert((access, width), f);
        Ok(id)
    }

    /// An input value means store, otherwise load into the requested result.
    pub fn transfer(
        &mut self,
        ptr: u32,
        object: u32,
        direction: Direction,
        memory: &[u32],
    ) -> Result<(), Error> {
        use spirv::MemoryAccess as M;
        let [mask, alignment] = *memory else {
            return Err(unsupported(
                "physical load/store needs exactly Aligned and an alignment",
            ));
        };
        if mask & !M::NONTEMPORAL.bits() != M::ALIGNED.bits() {
            return Err(unsupported(format!(
                "physical memory access mask {mask:#x}"
            )));
        }
        let view = self.view(ptr)?;
        if self.schema.value(object)? != view.ty {
            return Err(invalid("physical load/store type mismatch"));
        }
        let mut access = Access {
            direction,
            alignment,
            lanes: Vec::new(),
        };
        self.transfer_value(&mut access, ptr, 0, view, object, 0)?;
        access.lanes.sort_unstable_by_key(|lane| lane.offset);
        access.extent()?;
        self.output.accesses.push(access);
        Ok(())
    }

    fn transfer_value(
        &mut self,
        access: &mut Access,
        ptr: u32,
        offset: u64,
        view: View,
        object: u32,
        depth: u32,
    ) -> Result<(), Error> {
        if depth > 64 || access.lanes.len() >= 4096 {
            return Err(unsupported(
                "physical aggregate transfer exceeds expansion limit",
            ));
        }
        view.check(access.direction)?;
        let write = access.direction == Direction::Write;
        let value_ty = self.lowered(view.ty);
        if let Some(kind) = self.schema.lane(view.ty)? {
            let width = kind.bytes();
            let bits = self.int(width * 8, false)?;
            let function = self.intrinsic(self.output.accesses.len(), width, bits, write)?;
            let addr = self.offset(ptr, offset)?;
            access.lanes.push(Lane { offset, kind });
            if write {
                let raw = if value_ty == bits {
                    object
                } else {
                    self.expr(Op::Bitcast, bits, &[object])?
                };
                self.expr(Op::FunctionCall, self.void, &[function, addr, raw])?;
            } else if value_ty == bits {
                self.result(Op::FunctionCall, bits, object, &[function, addr]);
            } else {
                let raw = self.expr(Op::FunctionCall, bits, &[function, addr])?;
                self.result(Op::Bitcast, value_ty, object, &[raw]);
            }
            return Ok(());
        }
        let count = self.schema.count(view.ty)?;
        let is_struct = self.schema.ty(view.ty)?.0 == Op::TypeStruct;
        let mut members = Vec::new();
        for i in 0..count {
            let (delta, child) = if is_struct {
                let (start, child) = self.schema.member(view, i)?;
                (u64::from(start), child)
            } else {
                let (stride, child) = self.schema.indexed(view)?;
                (u64::from(stride) * u64::from(i), child)
            };
            let addr = offset
                .checked_add(delta)
                .ok_or_else(|| invalid("physical offset overflow"))?;
            let part = if write {
                self.expr(Op::CompositeExtract, self.lowered(child.ty), &[object, i])?
            } else {
                let id = self.id()?;
                members.push(id);
                id
            };
            self.transfer_value(access, ptr, addr, child, part, depth + 1)?;
        }
        if !write {
            self.result(Op::CompositeConstruct, value_ty, object, &members);
        }
        Ok(())
    }
}
