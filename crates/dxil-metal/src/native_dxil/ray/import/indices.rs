//! DXIL libraries use a GEP relative to an external array. Convert that
//! element number to an ordinary absolute register in SSA. Keeping the index
//! as a load operand makes dominance, folding, liveness and range analysis
//! work identically for direct and annotated library handles.
use super::*;

pub(super) struct Elements(BTreeMap<Id, Id>);

impl Elements {
    pub fn collect(ir: &Shader) -> Self {
        let mut map = BTreeMap::new();
        for (id, v) in ir.values.iter().enumerate() {
            if let Data::ExternalElement { symbol, .. } = v.data {
                map.insert(id, symbol);
            }
        }
        for i in ir.blocks.iter().flat_map(|b| &b.code) {
            if let (Op::Memory(Access::DescriptorIndex), Some(id)) = (&i.op, i.result) {
                map.insert(id, i.args[0]);
            }
        }
        Self(map)
    }

    pub fn declaration(&self, ptr: Id) -> Id {
        self.0.get(&ptr).copied().unwrap_or(ptr)
    }

    pub fn lower(&self, reader: &mut Import, symbols: &BTreeMap<Id, usize>) -> Result<()> {
        let ir = &mut reader.ir;
        let mut arrays = BTreeSet::new();
        for (&symbol, &n) in symbols {
            let r = &ir.resources[n];
            let Some(Type::Pointer(elem, 0)) = reader.types.get(reader.value_types[symbol]) else {
                return Err(invalid("expected library resource pointer"));
            };
            match reader.types.get(*elem) {
                Some(Type::Array(_, count)) => {
                    let expected = r.upper.map_or(0, |hi| u64::from(hi - r.register) + 1);
                    if *count != expected {
                        return Err(invalid(
                            "library descriptor array extent differs from metadata",
                        ));
                    }
                    arrays.insert(symbol);
                }
                Some(Type::Struct(..)) if r.upper == Some(r.register) => {}
                _ => return Err(invalid("library resource type disagrees with range")),
            }
        }
        for b in &mut ir.blocks {
            if b.exit.operand().is_some_and(|v| self.0.contains_key(&v)) {
                return Err(invalid("descriptor pointer used by terminator"));
            }
            for i in &mut b.code {
                if matches!(i.op, Op::Memory(Access::Load)) {
                    let ptr = i.args[0];
                    let symbol = self.declaration(ptr);
                    if let Some(&n) = symbols.get(&symbol) {
                        if arrays.contains(&symbol) != (ptr != symbol) {
                            return Err(
                                invalid("descriptor array requires an element load").at(i.loc)
                            );
                        }
                        if ptr != symbol {
                            // A constant expression can be shared by multiple loads.
                            if let Data::ExternalElement { index, .. } = ir.values[ptr].data {
                                let r = &ir.resources[n];
                                let register = r
                                    .register
                                    .checked_add(index)
                                    .ok_or_else(|| invalid("library descriptor index overflow"))?;
                                ir.values[ptr] = literal(register);
                            }
                            i.args = vec![symbol, ptr];
                        }
                        i.op = Op::Memory(Access::DescriptorLoad);
                        continue;
                    }
                }
                if i.args.iter().any(|id| self.0.contains_key(id)) {
                    return Err(
                        unsupported("library element pointer escapes its direct load").at(i.loc),
                    );
                }
                if matches!(i.op, Op::Memory(Access::DescriptorIndex)) {
                    let &[symbol, index] = i.args.as_slice() else {
                        return Err(invalid("library array address operands"));
                    };
                    let &n = symbols
                        .get(&symbol)
                        .ok_or_else(|| invalid("unbound library array"))?;
                    let base = ir.values.len();
                    ir.values.push(literal(ir.resources[n].register));
                    let id = i
                        .result
                        .ok_or_else(|| invalid("missing library index result"))?;
                    ir.values[id].ty = UINT;
                    i.args = vec![index, base];
                    i.op = Op::Binary { code: 0, flags: 0 }; // i32 add
                }
            }
        }
        Ok(())
    }
}

fn literal(register: u32) -> Value {
    Value {
        ty: UINT,
        data: Data::Bits(u64::from(register)),
    }
}
