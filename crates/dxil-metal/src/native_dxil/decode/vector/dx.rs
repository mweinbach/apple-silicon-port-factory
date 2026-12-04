//! DXIL 1.9 vector calls. Validate the original overload before forming
//! the ordinary intrinsics. All effects still pass the scalar stage verifier.
use super::*;
use crate::native_dxil::{math, verify};

mod buffer;

#[derive(Default)]
pub(super) struct Calls {
    /// Original { vector, status } result to ordinary { x,y,z,w,status }.
    pub loads: BTreeMap<Id, Vec<Id>>,
    declarations: BTreeMap<String, Id>,
}

fn width(n: u64) -> Result<usize> {
    match n {
        2..=MAX_LANES => Ok(n as usize),
        _ => Err(unsupported(format!(
            "DXIL intrinsic vector width {n}, expected 2 to {MAX_LANES}"
        ))),
    }
}

fn overload(name: &str, family: &str, n: usize, suffix: &str) -> Result<()> {
    let expected = format!("dx.op.{family}.v{n}{suffix}");
    if name != expected {
        return Err(invalid(format!("expected {expected}, got {name}")));
    }
    Ok(())
}

impl Calls {
    pub(super) fn prepare(
        &mut self,
        r: &mut Import,
        module: &stream::Block,
        blocks: &[Block],
    ) -> Result<()> {
        let mut checked = false;
        for i in blocks.iter().flat_map(|b| &b.code) {
            let Op::Dx { opcode, callee } = i.op else {
                continue;
            };
            if !matches!(opcode, 303 | 304)
                && !i
                    .result
                    .iter()
                    .chain(&i.args)
                    .any(|&v| vector(r, v).is_some())
            {
                continue;
            }
            if !checked {
                let md = metadata::Metadata::parse(module)?;
                let &[major, minor] = md.node(md.named("dx.version")?)? else {
                    return Err(invalid("bad !dx.version"));
                };
                if (md.uint(&r.ir, major)?, md.uint(&r.ir, minor)?) != (1, 9) {
                    return Err(unsupported("native vector intrinsics require DXIL 1.9").at(i.loc));
                }
                checked = true;
            }
            if r.definitions.contains(&callee) {
                return Err(invalid("defined vector intrinsic").at(i.loc));
            }
            if opcode == 303 {
                // Allocate before walking users. An extract can be serialized
                // before its dominating load in a different basic block.
                let id = i.result.ok_or_else(|| invalid("void vector buffer load"))?;
                self.prepare_load(r, id).map_err(|e| e.at(i.loc))?;
            }
        }
        Ok(())
    }

    /// Keep a typed declaration for each lowered overload. The ordinary DXIL
    /// verifier checks this call again before any optimization can remove it.
    fn call(
        &mut self,
        r: &mut Import,
        loc: Location,
        opcode: u32,
        family: &str,
        result: Option<Id>,
        args: Vec<Id>,
    ) -> Result<Inst> {
        let callee = if let Some(&id) = self.declarations.get(family) {
            id
        } else {
            let ret = if let Some(v) = result {
                r.value_types[v]
            } else {
                r.intern(Type::Plain(Ty::Void))?
            };
            let mut params = vec![r.intern(Type::Plain(UINT))?];
            params.extend(args.iter().map(|&v| r.value_types[v]));
            let ty = r.intern(Type::Function(ret, params))?;
            let id = r.push(ty, Data::Function(format!("dx.op.{family}")))?;
            self.declarations.insert(family.to_owned(), id);
            id
        };
        Ok(Inst {
            loc,
            result,
            op: Op::Dx { opcode, callee },
            args,
        })
    }
}

impl Lanes {
    pub(super) fn extract_load(&self, i: &Inst, out: &mut Vec<Inst>) -> Result<()> {
        if !matches!(i.op, Op::Extract(0)) {
            return Err(unsupported(
                "vector buffer residency status or aggregate use",
            ));
        }
        let replies = &self.dx.loads[&i.args[0]];
        let dst = i.result.ok_or_else(|| invalid("void vector extraction"))?;
        for (k, &v) in self.ids[&dst].iter().enumerate() {
            out.push(Inst {
                loc: i.loc,
                result: Some(v),
                op: Op::Extract((k % 4) as u32),
                args: vec![replies[k / 4]],
            });
        }
        Ok(())
    }

    pub(super) fn intrinsic(
        &mut self,
        r: &mut Import,
        i: &Inst,
        opcode: u32,
        callee: Id,
        out: &mut Vec<Inst>,
    ) -> Result<()> {
        let Data::Function(name) = &r.ir.value(callee)?.data else {
            return Err(invalid("non-function vector intrinsic"));
        };
        let bad = || invalid(format!("vector signature for opcode {opcode}"));
        if matches!(opcode, 303 | 304) {
            return self.buffer(r, i, opcode == 303, callee, out);
        }
        let unhandled = || unsupported(format!("vector DXIL intrinsic {name} (opcode {opcode})"));
        if !matches!(opcode, 6..=40 | 46 | 48 | 49 | 51..=53 | 309..=311) {
            return Err(unhandled());
        }
        let dst = i.result.ok_or_else(bad)?;
        let first = *i.args.first().ok_or_else(bad)?;
        let (elem, n) = vector(r, first).ok_or_else(bad)?;
        let n = width(n)?;
        let ty = r.shape(elem)?;
        if i.args
            .iter()
            .any(|&v| r.value_types[v] != r.value_types[first])
        {
            return Err(bad());
        }
        match opcode {
            309 | 310 => {
                if i.args.len() != 1 || r.ir.ty(dst)? != ty {
                    return Err(bad());
                }
                if ty != BOOL {
                    return Err(unhandled());
                }
                overload(name, "vectorReduce", n, "i1")?;
                let lanes = &self.ids[&first];
                let mut acc = lanes[0];
                for (k, &v) in lanes.iter().enumerate().skip(1) {
                    let id = if k + 1 == n {
                        dst
                    } else {
                        r.push(elem, Data::Result)?
                    };
                    out.push(Inst {
                        loc: i.loc,
                        result: Some(id),
                        op: Op::Binary {
                            code: if opcode == 309 { 10 } else { 11 },
                            flags: 0,
                        },
                        args: vec![acc, v],
                    });
                    acc = id;
                }
            }
            311 if n > 4 => return Err(unsupported("vector dot wider than four lanes")),
            311 => {
                if i.args.len() != 2 || ty != FLOAT || r.ir.ty(dst)? != FLOAT {
                    return Err(bad());
                }
                overload(name, "dot", n, "f32")?;
                let args = i
                    .args
                    .iter()
                    .flat_map(|v| self.ids[v].iter().copied())
                    .collect();
                out.push(self.dx.call(
                    r,
                    i.loc,
                    52 + n as u32,
                    &format!("dot{n}.f32"),
                    Some(dst),
                    args,
                )?);
            }
            _ => {
                let (scalar, ret, params) = math::signature(opcode).ok_or_else(unhandled)?;
                let (family, suffix) = scalar.rsplit_once('.').ok_or_else(bad)?;
                let (result, count) = vector(r, dst).ok_or_else(bad)?;
                if count != n as u64
                    || r.shape(result)? != ret
                    || params.len() != i.args.len()
                    || params.iter().any(|&p| p != ty)
                {
                    return Err(bad());
                }
                overload(name, family, n, suffix)?;
                for (k, &v) in self.ids[&dst].iter().enumerate() {
                    let args = i.args.iter().map(|id| self.ids[id][k]).collect();
                    out.push(self.dx.call(r, i.loc, opcode, scalar, Some(v), args)?);
                }
            }
        }
        Ok(())
    }
}
