//! Expand fixed vector expressions while LLVM element types are still known.
//! Check dominance before removing inserts or extracts. A missing lane stays
//! undef and must pass the usual operand and edge checks if it is consumed.
//! Scalar operations, including memory accesses, go through the same stage
//! verifier, optimization passes and emitter as operations decoded directly.
use super::super::{cfg, memory::Access};
use super::*;
use std::collections::BTreeMap;

mod dx;

const MAX_LANES: u64 = 16;

impl Import {
    fn intern(&mut self, t: Type) -> Result<usize> {
        if let Some(id) = self.types.iter().position(|x| *x == t) {
            return Ok(id);
        }
        let id = self.types.len();
        self.types.push(t);
        self.shapes.push(shape(&self.types, id)?);
        Ok(id)
    }
}

pub(super) fn type_id(types: &[Type], elem: usize, width: u64) -> Result<usize> {
    types
        .iter()
        .position(|t| matches!(t, Type::Vector(e,n) if (*e,*n)==(elem,width)))
        .ok_or_else(|| unsupported("implicit vector type absent from type table"))
}

pub(super) fn instruction(
    types: &[Type],
    code: u64,
    p: &mut Operands<'_>,
    args: &mut Vec<Id>,
) -> Result<(usize, Op)> {
    let (v, t) = p.pair()?;
    let Some(&Type::Vector(elem, _)) = types.get(t) else {
        return Err(invalid("expected LLVM vector"));
    };
    args.push(v);
    let (result, op) = match code {
        6 => {
            args.push(p.pair()?.0);
            (elem, Vector::Extract)
        }
        7 => {
            args.extend([p.typed(elem)?, p.pair()?.0]);
            (t, Vector::Insert)
        }
        8 => {
            args.push(p.typed(t)?);
            let (mask, m) = p.pair()?;
            let Some(&Type::Vector(word, width)) = types.get(m) else {
                return Err(invalid("expected vector shuffle mask"));
            };
            if !matches!(types.get(word), Some(Type::Plain(UINT))) {
                return Err(invalid("expected i32 shuffle mask"));
            }
            args.push(mask);
            (type_id(types, elem, width)?, Vector::Shuffle)
        }
        _ => unreachable!(),
    };
    Ok((result, Op::Vector(op)))
}

fn vector(r: &Import, id: Id) -> Option<(usize, u64)> {
    match r.types.get(*r.value_types.get(id)?)? {
        &Type::Vector(elem, width) => Some((elem, width)),
        _ => None,
    }
}

fn index(ir: &Shader, id: Id, width: usize) -> Result<usize> {
    if !matches!(ir.ty(id)?, UINT | ULONG) {
        return Err(unsupported("vector index other than i32 or i64"));
    }
    let n = ir
        .bits(id)
        .map_err(|_| unsupported("dynamic or undefined vector index"))?;
    if n >= width as u64 {
        return Err(unsupported("out-of-range vector index"));
    }
    Ok(n as usize)
}

/// Allocate once even for back edges. Inserts, extracts and shuffles are
/// aliases, resolved after every definition (including forward uses) is known.
#[derive(Default)]
struct Lanes {
    ids: BTreeMap<Id, Vec<Id>>,
    aliases: BTreeMap<Id, Id>,
    dx: dx::Calls,
}

impl Lanes {
    fn reserve(&mut self, r: &mut Import, id: Id, elem: usize, width: u64) -> Result<()> {
        if self.ids.contains_key(&id) {
            return Ok(());
        }
        let ty = r.shape(elem)?;
        if !(1..=MAX_LANES).contains(&width) || !matches!(ty, BOOL | UINT | FLOAT) {
            return Err(unsupported(format!("LLVM vector of {width} {ty:?} lanes")));
        }
        let width = width as usize;
        let max = if ty == BOOL { 1 } else { u32::MAX as u64 };
        let mut ids = Vec::with_capacity(width);
        match &r.ir.value(id)?.data {
            Data::Aggregate(fields) if fields.len() == width => {
                for &field in fields {
                    if r.value_types.get(field) != Some(&elem)
                        || !matches!(
                            r.ir.value(field)?.data,
                            Data::Zero | Data::Undef | Data::Bits(_)
                        )
                        || (!r.ir.undef(field) && r.ir.bits(field)? > max)
                    {
                        return Err(invalid("vector constant element"));
                    }
                    ids.push(field);
                }
            }
            Data::Packed(bits) if bits.len() == width => {
                for x in bits.clone() {
                    if x > max {
                        return Err(invalid("oversized packed vector element"));
                    }
                    ids.push(r.push(elem, Data::Bits(x))?);
                }
            }
            Data::Zero | Data::Undef | Data::Result => {
                for _ in 0..width {
                    let data = match r.ir.values[id].data {
                        Data::Zero => Data::Zero,
                        Data::Undef => Data::Undef,
                        _ => Data::Result,
                    };
                    ids.push(r.push(elem, data)?);
                }
            }
            _ => return Err(invalid("vector constant shape")),
        }
        self.ids.insert(id, ids);
        Ok(())
    }

    fn resolve(&mut self, id: &mut Id) -> Result<()> {
        let mut path = vec![];
        while let Some(&next) = self.aliases.get(id) {
            if path.len() >= self.aliases.len() {
                return Err(invalid("cyclic vector aliases"));
            }
            path.push(*id);
            *id = next;
        }
        for v in path {
            self.aliases.insert(v, *id);
        }
        Ok(())
    }

    fn rearrange(&mut self, r: &mut Import, i: &Inst, op: &Vector) -> Result<()> {
        let dst = i.result.ok_or_else(|| invalid("void vector operation"))?;
        // Check the raw operand before erasing the rearrangement. Otherwise
        // an illegal undef could look like a legal missing input to a PHI.
        for (n, &id) in i.args.iter().enumerate() {
            if r.ir.undef(id) && !matches!((op, n), (Vector::Insert, 0) | (Vector::Shuffle, 1)) {
                return Err(unsupported("illegal undef vector operand"));
            }
        }
        let a = &self.ids[&i.args[0]];
        match op {
            Vector::Extract => {
                self.aliases
                    .insert(dst, a[index(&r.ir, i.args[1], a.len())?]);
            }
            Vector::Insert => {
                let lane = index(&r.ir, i.args[2], a.len())?;
                for (k, &v) in self.ids[&dst].iter().enumerate() {
                    self.aliases
                        .insert(v, if k == lane { i.args[1] } else { a[k] });
                }
            }
            Vector::Shuffle => {
                let b = &self.ids[&i.args[1]];
                let mask = i.args[2];
                if matches!(r.ir.value(mask)?.data, Data::Result) {
                    return Err(invalid("nonconstant vector shuffle mask"));
                }
                for (&v, &m) in self.ids[&dst].iter().zip(&self.ids[&mask]) {
                    let src = if r.ir.undef(m) {
                        r.push(r.value_types[v], Data::Undef)?
                    } else {
                        let k = r.ir.uint(m)? as usize;
                        *a.iter()
                            .chain(b)
                            .nth(k)
                            .ok_or_else(|| invalid("shuffle mask lane"))?
                    };
                    self.aliases.insert(v, src);
                }
            }
        }
        Ok(())
    }

    fn memory(&mut self, r: &mut Import, i: &Inst, out: &mut Vec<Inst>) -> Result<()> {
        let base = i.args[0];
        let value = i.result.unwrap_or_else(|| i.args[1]);
        let ty = r.value_types[value];
        // Use precisely the storage decoder's ABI. In particular, a vector
        // register with three usable lanes need not occupy twelve bytes.
        storage::storage_bytes(&r.types, ty)?;
        let (elem, _) =
            vector(r, value).ok_or_else(|| invalid("expected vector memory operand"))?;
        let Ty::Pointer { space, .. } = r.ir.ty(base)? else {
            return Err(invalid("vector memory base"));
        };
        // The source need never have taken a pointer to a single lane.
        let ptr = r.intern(Type::Pointer(elem, space))?;
        for (k, &v) in self.ids[&value].iter().enumerate() {
            let p = r.push(ptr, Data::Result)?;
            out.push(Inst {
                loc: i.loc,
                result: Some(p),
                op: Op::Memory(Access::Offset {
                    bytes: 4 * k as u32,
                    strides: vec![],
                }),
                args: vec![base],
            });
            let (result, op, args) = if i.result.is_some() {
                (Some(v), Access::Load, vec![p])
            } else {
                (None, Access::Store, vec![p, v])
            };
            out.push(Inst {
                loc: i.loc,
                result,
                op: Op::Memory(op),
                args,
            });
        }
        Ok(())
    }

    fn expand(&mut self, r: &mut Import, i: Inst, out: &mut Vec<Inst>) -> Result<()> {
        let mut has_vector = false;
        for id in i.result.into_iter().chain(i.args.iter().copied()) {
            if let Some((elem, width)) = vector(r, id) {
                self.reserve(r, id, elem, width)?;
                has_vector = true;
            }
        }
        if i.args.iter().any(|id| self.dx.loads.contains_key(id)) {
            return self.extract_load(&i, out);
        }
        if !has_vector
            && !matches!(
                i.op,
                Op::Dx {
                    opcode: 303 | 304,
                    ..
                }
            )
        {
            out.push(i);
            return Ok(());
        }
        match &i.op {
            Op::Vector(op) => return self.rearrange(r, &i, op),
            Op::Memory(Access::Load | Access::Store) => return self.memory(r, &i, out),
            Op::Dx { opcode, callee } => return self.intrinsic(r, &i, *opcode, *callee, out),
            _ => (),
        }
        let result = i
            .result
            .and_then(|v| self.ids.get(&v))
            .ok_or_else(|| unsupported("vector operation without vector result"))?;
        for (k, &v) in result.iter().enumerate() {
            let op = match &i.op {
                Op::Binary { code, flags } => Op::Binary {
                    code: *code,
                    flags: *flags,
                },
                Op::Compare { predicate, flags } => Op::Compare {
                    predicate: *predicate,
                    flags: *flags,
                },
                // A bitcast must preserve lane count here and each lane's
                // bit width in the ordinary scalar cast verifier.
                Op::Cast(code) => Op::Cast(*code),
                Op::Select => Op::Select,
                Op::Phi(from) => Op::Phi(from.clone()),
                other => return Err(unsupported(format!("LLVM vector operation {other:?}"))),
            };
            let mut args = Vec::with_capacity(i.args.len());
            for (n, &id) in i.args.iter().enumerate() {
                if n == 0 && matches!(i.op, Op::Select) && r.ir.ty(id)? == BOOL {
                    args.push(id);
                } else {
                    let lanes = self
                        .ids
                        .get(&id)
                        .filter(|x| x.len() == result.len())
                        .ok_or_else(|| unsupported("vector operation changes lane count"))?;
                    args.push(lanes[k]);
                }
            }
            out.push(Inst {
                loc: i.loc,
                result: Some(v),
                op,
                args,
            });
        }
        Ok(())
    }
}

pub(super) fn lower(r: &mut Import, module: &stream::Block) -> Result<()> {
    let uses_vectors = r.ir.blocks.iter().flat_map(|b| &b.code).any(|i| {
        matches!(
            i.op,
            Op::Dx {
                opcode: 303 | 304,
                ..
            }
        ) || i
            .result
            .iter()
            .chain(&i.args)
            .any(|&v| vector(r, v).is_some())
    });
    if !uses_vectors {
        return Ok(());
    }
    cfg::verify(&r.ir)?;
    let mut blocks = std::mem::take(&mut r.ir.blocks);
    let mut lanes = Lanes::default();
    lanes.dx.prepare(r, module, &blocks)?;
    for b in &mut blocks {
        for i in std::mem::take(&mut b.code) {
            let loc = i.loc;
            lanes.expand(r, i, &mut b.code).map_err(|e| e.at(loc))?;
        }
    }
    for b in &mut blocks {
        for (n, i) in b.code.iter_mut().enumerate() {
            i.loc.instruction = n;
            for v in &mut i.args {
                lanes.resolve(v)?;
            }
        }
        match &mut b.exit {
            Exit::Branch { cond, .. } => lanes.resolve(cond)?,
            Exit::Switch { selector, .. } => lanes.resolve(selector)?,
            _ => (),
        }
    }
    r.ir.blocks = blocks;
    Ok(())
}

#[cfg(test)]
mod tests;
