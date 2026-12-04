//! Import LLVM's DXIL dialect directly. Module constants precede function
//! constants, and only non-void instructions advance the relative value base.
//! Keep the LLVM type table until call signatures and aggregate fields agree.
use super::{invalid, ir::*, metadata, stream, unsupported, Result};
use crate::{
    bitcode::{CONSTANTS_BLOCK, FUNCTION_BLOCK, TYPE_BLOCK_NEW, VALUE_SYMTAB_BLOCK},
    dxbc,
};

#[derive(Debug)]
enum Type {
    Plain(Ty),
    Pointer(usize),
    Struct(String, Vec<usize>),
    Function(usize, Vec<usize>),
    Other,
}

fn types(block: &stream::Block) -> Result<Vec<Type>> {
    let mut out = vec![];
    let mut name = None;
    let mut count = None;
    for r in &block.records {
        let ty = match (r.code, r.data.as_slice()) {
            (1, [n]) => {
                count = Some(*n as usize);
                continue;
            }
            (2, []) => Type::Plain(Ty::Void),
            (3, []) => Type::Plain(FLOAT),
            (7, [1]) => Type::Plain(BOOL),
            (7, [8]) => Type::Plain(BYTE),
            (7, [32]) => Type::Plain(UINT),
            (7, [64]) => Type::Plain(Ty::Scalar(Scalar::U64)),
            (8, [elem, 0]) => Type::Pointer(*elem as usize),
            (19, s) => {
                name = Some(stream::string(s)?);
                continue;
            }
            (18 | 20, [_, fields @ ..]) => {
                let name = if r.code == 20 {
                    name.take()
                        .ok_or_else(|| invalid("unnamed identified struct"))?
                } else {
                    String::new()
                };
                Type::Struct(name, fields.iter().map(|&x| x as usize).collect())
            }
            (21, [0, ret, args @ ..]) => {
                Type::Function(*ret as usize, args.iter().map(|&x| x as usize).collect())
            }
            (4 | 5 | 7 | 8 | 10 | 11 | 12 | 16, _) => Type::Other,
            _ => return Err(unsupported(format!("LLVM type record {}", r.code))),
        };
        out.push(ty);
    }
    if count != Some(out.len()) || name.is_some() {
        return Err(invalid("type table size mismatch"));
    }
    Ok(out)
}

fn shape(types: &[Type], id: usize) -> Result<Ty> {
    let get = |i: usize| {
        types
            .get(i)
            .ok_or_else(|| invalid(format!("unknown type {i}")))
    };
    let Type::Struct(name, fields) = get(id)? else {
        return Ok(if let Type::Plain(ty) = get(id)? {
            *ty
        } else {
            Ty::Other
        });
    };
    if !name.starts_with("dx.types.") {
        return Ok(Ty::Other);
    }
    let scalar = |i: usize| match types.get(i) {
        Some(Type::Plain(t)) => *t,
        _ => Ty::Other,
    };
    let s: Vec<_> = fields.iter().copied().map(scalar).collect();
    let t = match (name.as_str(), s.as_slice()) {
        ("dx.types.Handle", [_]) if matches!(get(fields[0])?,Type::Pointer(p) if scalar(*p)==BYTE) => {
            Ty::Handle
        }
        ("dx.types.ResBind", [UINT, UINT, UINT, BYTE]) => Ty::Binding,
        ("dx.types.ResourceProperties", [UINT, UINT]) => Ty::Properties,
        ("dx.types.ResRet.i32", [UINT, UINT, UINT, UINT, UINT]) => Ty::Resource(Scalar::U32),
        ("dx.types.ResRet.f32", [FLOAT, FLOAT, FLOAT, FLOAT, UINT]) => Ty::Resource(Scalar::F32),
        ("dx.types.CBufRet.i32", [UINT, UINT, UINT, UINT]) => Ty::CBuffer(Scalar::U32),
        ("dx.types.CBufRet.f32", [FLOAT, FLOAT, FLOAT, FLOAT]) => Ty::CBuffer(Scalar::F32),
        ("dx.types.Dimensions", [UINT, UINT, UINT, UINT]) => Ty::Dimensions,
        _ => Ty::Other,
    };
    Ok(t)
}

fn signed(x: u64) -> u64 {
    match x {
        1 => 1 << 63,
        _ if x & 1 != 0 => 0u64.wrapping_sub(x >> 1),
        _ => x >> 1,
    }
}

struct Import {
    types: Vec<Type>,
    shapes: Vec<Ty>,
    value_types: Vec<usize>,
    ir: Shader,
}

impl Import {
    fn shape(&self, ty: usize) -> Result<Ty> {
        self.shapes
            .get(ty)
            .copied()
            .ok_or_else(|| invalid(format!("unknown type {ty}")))
    }
    fn push(&mut self, ty: usize, data: Data) -> Result<Id> {
        let id = self.value_types.len();
        self.ir.values.push(Value {
            ty: self.shape(ty)?,
            data,
        });
        self.value_types.push(ty);
        Ok(id)
    }

    fn constants(&mut self, block: &stream::Block) -> Result<()> {
        let mut current = None;
        for r in &block.records {
            if let (1, [t]) = (r.code, &r.data[..]) {
                current = Some(*t as usize);
                continue;
            }
            let ty = current.ok_or_else(|| invalid("constant before SETTYPE"))?;
            let t = self.shape(ty)?;
            let data = match (r.code, &r.data[..]) {
                (2, []) => Data::Zero,
                (3, []) => Data::Undef,
                (4, [v]) => Data::Bits(match t {
                    BOOL => signed(*v) & 1,
                    BYTE => signed(*v) & 255,
                    UINT => signed(*v) & 0xffff_ffff,
                    Ty::Scalar(Scalar::U64) | Ty::Other => signed(*v),
                    _ => return Err(invalid("integer constant type")),
                }),
                (6, [v]) if t == FLOAT && *v <= u32::MAX as u64 => Data::Bits(*v),
                (7, ids) => Data::Aggregate(ids.iter().map(|&x| x as usize).collect()),
                _ => return Err(unsupported(format!("constant record {} ({t:?})", r.code))),
            };
            self.push(ty, data)?;
        }
        Ok(())
    }

    fn functions(&mut self, module: &stream::Block) -> Result<Id> {
        let mut defined = None;
        let mut version = None;
        for r in &module.records {
            match (r.code, &r.data[..]) {
                (1, [v]) => version = Some(*v),
                (8, [t, _, decl, ..]) => {
                    let ty = *t as usize;
                    if !matches!(self.types.get(ty), Some(Type::Function(..))) {
                        return Err(invalid("bad function type"));
                    }
                    let id = self.push(ty, Data::Function(String::new()))?;
                    if *decl == 0 && defined.replace(id).is_some() {
                        return Err(unsupported("multiple function bodies"));
                    }
                }
                (7, _) => return Err(unsupported("module global storage")),
                (2..=6 | 11..=13, _) => {} // target, data layout, section/GC names, attributes, VST offset
                _ => return Err(unsupported(format!("module record {}", r.code))),
            }
        }
        if version != Some(1) {
            return Err(unsupported(format!("LLVM module version {version:?}")));
        }
        for r in &module.one(VALUE_SYMTAB_BLOCK)?.records {
            let [id, bytes @ ..] = &r.data[..] else {
                return Err(invalid("empty symbol"));
            };
            if r.code != 1 {
                return Err(unsupported(format!("symbol record {}", r.code)));
            }
            let Some(Value {
                data: Data::Function(name),
                ..
            }) = self.ir.values.get_mut(*id as usize)
            else {
                return Err(invalid("bad function symbol"));
            };
            if !name.is_empty() {
                return Err(invalid("duplicate function symbol"));
            }
            *name = stream::string(bytes)?;
        }
        let id = defined.ok_or_else(|| invalid("no defined function"))?;
        let Type::Function(ret, args) = &self.types[self.value_types[id]] else {
            unreachable!()
        };
        if self.shape(*ret)? != Ty::Void || !args.is_empty() {
            return Err(unsupported("non-void() entry signature"));
        }
        Ok(id)
    }

    fn instruction(&mut self, r: &stream::Record, loc: Location) -> Result<Inst> {
        let next = self.value_types.len();
        let value = |v: u64| -> Result<usize> {
            let offset = u32::try_from(v).map_err(|_| invalid("bad relative value id"))?;
            let id = (next as u32).wrapping_sub(offset) as usize;
            if id >= next {
                return Err(unsupported(format!("forward reference %{id}")));
            }
            Ok(id)
        };
        let u = |v: u64| u32::try_from(v).map_err(|_| invalid("operand exceeds u32"));
        let (ty, op, args) = match (r.code, &r.data[..]) {
            (2, [a, b, code, flags @ ..]) if flags.len() <= 1 => {
                let a = value(*a)?;
                let b = value(*b)?;
                if self.value_types[a] != self.value_types[b] {
                    return Err(invalid("binary operand type mismatch"));
                }
                (
                    self.value_types[a],
                    Op::Binary {
                        code: u(*code)?,
                        flags: u(flags.first().copied().unwrap_or(0))?,
                    },
                    vec![a, b],
                )
            }
            (3, [a, t, code]) => (*t as usize, Op::Cast(u(*code)?), vec![value(*a)?]),
            (26, [a, index]) => {
                let id = value(*a)?;
                let Type::Struct(_, fields) = &self.types[self.value_types[id]] else {
                    return Err(invalid("extract from non-struct"));
                };
                let ty = *fields
                    .get(*index as usize)
                    .ok_or_else(|| invalid("extract index"))?;
                (ty, Op::Extract(u(*index)?), vec![id])
            }
            (34, [_, cc, tail @ ..]) => {
                if cc & !0x8001 != 0 {
                    return Err(unsupported(format!("calling convention {cc:#x}")));
                }
                let (explicit, tail) = if cc & 0x8000 != 0 {
                    let (t, rest) = tail
                        .split_first()
                        .ok_or_else(|| invalid("missing call type"))?;
                    (Some(*t as usize), rest)
                } else {
                    (None, tail)
                };
                let (f, ids) = tail
                    .split_first()
                    .ok_or_else(|| invalid("missing callee"))?;
                let callee = value(*f)?;
                let signature = self.value_types[callee];
                if explicit.is_some_and(|t| t != signature) {
                    return Err(invalid("call type mismatch"));
                }
                let Type::Function(ret, params) = &self.types[signature] else {
                    return Err(unsupported("indirect call"));
                };
                let Data::Function(name) = &self.ir.values[callee].data else {
                    return Err(invalid("non-function callee"));
                };
                if !name.starts_with("dx.op.") {
                    return Err(unsupported(format!("call {name}")));
                }
                let mut args = ids.iter().copied().map(value).collect::<Result<Vec<_>>>()?;
                if args.len() != params.len()
                    || args
                        .iter()
                        .zip(params)
                        .any(|(&id, &t)| self.value_types[id] != t)
                    || args.is_empty()
                    || self.ir.ty(args[0])? != UINT
                {
                    return Err(invalid(format!("incorrect call signature for {name}")));
                }
                let opcode = self.ir.uint(args.remove(0))?;
                (*ret, Op::Dx { opcode, callee }, args)
            }
            _ => return Err(unsupported(format!("LLVM instruction record {}", r.code))),
        };
        let result = if self.shape(ty)? == Ty::Void {
            None
        } else {
            Some(self.push(ty, Data::Result)?)
        };
        Ok(Inst {
            loc,
            result,
            op,
            args,
        })
    }

    fn body(&mut self, body: &stream::Block) -> Result<()> {
        for b in body.children(CONSTANTS_BLOCK) {
            self.constants(b)?;
        }
        let Some((count, records)) = body.records.split_first() else {
            return Err(invalid("empty function"));
        };
        if count.code != 1 || count.data.len() != 1 || count.data[0] == 0 {
            return Err(invalid("bad DECLAREBLOCKS"));
        }
        if count.data[0] != 1 {
            return Err(unsupported("multiple basic blocks"));
        }
        let mut block = Block::default();
        let mut returned = false;
        for r in records {
            if matches!(r.code, 33 | 35) {
                continue;
            } // debug location records
            if returned {
                return Err(invalid("instruction after terminator"));
            }
            if r.code == 10 && r.data.is_empty() {
                returned = true;
                continue;
            }
            let loc = Location {
                block: 0,
                instruction: block.code.len(),
            };
            block
                .code
                .push(self.instruction(r, loc).map_err(|e| e.at(loc))?);
        }
        if !returned {
            return Err(invalid("missing return"));
        }
        self.ir.blocks.push(block);
        Ok(())
    }
}

pub(super) fn import(
    module: &stream::Block,
    c: &dxbc::Container<'_>,
    profile: dxbc::ProgramInfo,
) -> Result<Shader> {
    // PARAMATTR_GROUP strings are nul-terminated byte operands. The default
    // mode allows either treatment. No producer contract for forced FTZ or
    // preservation exists yet, even when only one function specifies it.
    const DENORM: &[u8] = b"fp32-denorm-mode\0";
    for record in module.children(10).flat_map(|b| &b.records) {
        for (i, key) in record.data.windows(DENORM.len()).enumerate() {
            if key
                .iter()
                .copied()
                .eq(DENORM.iter().copied().map(u64::from))
                && !record.data[i + DENORM.len()..].starts_with(&[97, 110, 121, 0])
            {
                return Err(unsupported("explicit fp32-denorm-mode"));
            }
        }
    }
    let types = types(module.one(TYPE_BLOCK_NEW)?)?;
    let shapes = (0..types.len())
        .map(|i| shape(&types, i))
        .collect::<Result<_>>()?;
    let mut reader = Import {
        types,
        shapes,
        value_types: vec![],
        ir: Shader::default(),
    };
    let function = reader.functions(module)?;
    for b in module.children(CONSTANTS_BLOCK) {
        reader.constants(b)?;
    }
    metadata::Metadata::parse(module)?.entry(&mut reader.ir, profile, function)?;
    metadata::check_container(c, &reader.ir)?;
    reader.body(module.one(FUNCTION_BLOCK)?)?;
    Ok(reader.ir)
}
