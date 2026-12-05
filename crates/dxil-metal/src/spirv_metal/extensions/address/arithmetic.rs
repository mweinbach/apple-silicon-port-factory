//! Integer operations run through the ordinary typed importer. In particular,
//! the width of the original SPIR-V index determines which bit is its sign.

use super::*;

impl Builder<'_> {
    pub fn view(&self, ptr: u32) -> Result<View, Error> {
        let (space, base) = self.schema.pointer(ptr)?;
        if space != PHYSICAL {
            return Err(invalid("expected physical pointer"));
        }
        Ok(self
            .views
            .get(&ptr)
            .copied()
            .unwrap_or_else(|| View::new(base)))
    }

    pub fn offset(&mut self, ptr: u32, bytes: u64) -> Result<u32, Error> {
        if bytes == 0 {
            return Ok(ptr);
        }
        let delta = self.literal(bytes)?;
        self.expr(Op::IAdd, self.address, &[ptr, delta])
    }

    fn indexed(&mut self, ptr: u32, index: u32, stride: u32) -> Result<u32, Error> {
        // Both AccessChain indexes and PtrAccessChain Element are signed,
        // even when the source result type is unsigned. Extend before scaling.
        // Unsigned 64-bit arithmetic preserves all defined resulting addresses.
        let (bits, signed) = self.schema.integer(self.schema.value(index)?)?;
        let wide = if bits == 64 && !signed {
            index
        } else {
            let mut i = index;
            if !signed {
                let ty = self.int(bits, true)?;
                i = self.expr(Op::Bitcast, ty, &[i])?;
            }
            if bits != 64 {
                let long = self.int(64, true)?;
                i = self.expr(Op::SConvert, long, &[i])?;
            }
            self.expr(Op::Bitcast, self.address, &[i])?
        };
        let stride = self.literal(stride.into())?;
        let bytes = self.expr(Op::IMul, self.address, &[wide, stride])?;
        self.expr(Op::IAdd, self.address, &[ptr, bytes])
    }

    pub fn chain(
        &mut self,
        op: Op,
        ty: u32,
        result: u32,
        base: u32,
        mut indices: &[u32],
    ) -> Result<(), Error> {
        let mut v = self.view(base)?;
        let mut address = base;
        if matches!(op, Op::PtrAccessChain | Op::InBoundsPtrAccessChain) {
            let (&element, rest) = indices
                .split_first()
                .ok_or_else(|| invalid("missing PtrAccessChain element"))?;
            let stride = self.schema.stride(self.schema.value(base)?)?;
            address = self.indexed(base, element, stride)?;
            indices = rest;
        }
        for &index in indices {
            let (next, child) = if self.schema.ty(v.ty)?.0 == Op::TypeStruct {
                let (offset, child) = self.schema.member(v, self.schema.literal(index)?)?;
                (self.offset(address, offset.into())?, child)
            } else {
                let (stride, child) = self.schema.indexed(v)?;
                (self.indexed(address, index, stride)?, child)
            };
            address = next;
            v = child;
        }
        if self.schema.physical.get(&ty) != Some(&v.ty) {
            return Err(invalid(
                "access chain result does not point to selected type",
            ));
        }
        self.views.insert(result, v);
        self.result(Op::CopyObject, self.address, result, &[address]);
        Ok(())
    }

    pub fn convert(&mut self, op: Op, ty: u32, result: u32, value: u32) -> Result<(), Error> {
        let source = self.schema.value(value)?;
        let from_ptr = self.schema.physical.contains_key(&source);
        let to_ptr = self.schema.physical.contains_key(&ty);
        let other = if to_ptr { source } else { ty };
        let dest = self.lowered(ty);
        match op {
            Op::ConvertPtrToU | Op::ConvertUToPtr => {
                if from_ptr != (op == Op::ConvertPtrToU) || to_ptr == from_ptr {
                    return Err(invalid("wrong pointer conversion direction"));
                }
                // Vulkan VUID-StandaloneSpirv-PhysicalStorageBuffer64-04710.
                if self.schema.integer(other)? != (64, false) {
                    return Err(invalid("pointer conversion requires a 64-bit unsigned scalar"));
                }
                self.result(Op::CopyObject, dest, result, &[value]);
            }
            Op::Bitcast if from_ptr && to_ptr => {
                self.result(Op::CopyObject, dest, result, &[value]);
            }
            Op::Bitcast => match self.schema.ty(other)? {
                (Op::TypeInt, [64, 0 | 1]) => self.result(Op::Bitcast, dest, result, &[value]),
                (Op::TypeVector, [scalar, 2]) if self.schema.integer(*scalar)?.0 == 32 => {
                    // Naga's As expression preserves vector width. Build/extract
                    // the low and high words explicitly on the little-endian ABI.
                    let uint = self.int(32, false)?;
                    let shift = self.id()?;
                    push(&mut self.declarations, Op::Constant, &[uint, shift, 32]);
                    let mut pair = [0; 2];
                    for (i, part) in pair.iter_mut().enumerate() {
                        *part = if to_ptr {
                            let word = self.expr(Op::CompositeExtract, *scalar, &[value, i as u32])?;
                            let raw = self.expr(Op::Bitcast, uint, &[word])?;
                            self.expr(Op::UConvert, self.address, &[raw])?
                        } else {
                            let word = if i == 0 { value } else { self.expr(Op::ShiftRightLogical, self.address, &[value, shift])? };
                            let raw = self.expr(Op::UConvert, uint, &[word])?;
                            self.expr(Op::Bitcast, *scalar, &[raw])?
                        };
                    }
                    if to_ptr {
                        let high = self.expr(Op::ShiftLeftLogical, self.address, &[pair[1], shift])?;
                        self.result(Op::BitwiseOr, dest, result, &[pair[0], high]);
                    } else {
                        self.result(Op::CompositeConstruct, dest, result, &pair);
                    }
                }
                _ => return Err(invalid("pointer bitcast needs a physical pointer, i64, u64 or two 32-bit integer lanes")),
            },
            _ => return Err(invalid("unknown pointer conversion")),
        }
        Ok(())
    }
}
