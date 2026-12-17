//! Import LLVM's DXIL dialect directly. Module constants precede function
//! constants, and only non-void instructions advance the relative value base.
//! Keep the LLVM type table until call signatures and aggregate fields agree.
use super::{invalid, ir::*, metadata, stream, unsupported, Result};
use crate::{
    bitcode::{CONSTANTS_BLOCK, FUNCTION_BLOCK, TYPE_BLOCK_NEW, VALUE_SYMTAB_BLOCK},
    dxbc,
};

pub(super) mod storage;
mod vector;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Type {
    Plain(Ty),
    Pointer(usize, u32),
    Array(usize, u64),
    Vector(usize, u64),
    Struct(String, Vec<usize>),
    Function(usize, Vec<usize>),
    Other,
}

fn types(module: &stream::Block, compute: bool) -> Result<Vec<Type>> {
    let block = module.one(TYPE_BLOCK_NEW)?;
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
            (4, []) if compute => Type::Plain(DOUBLE),
            // The very same LLVM half record denotes an exact two-byte type
            // under the native layout. Leave it unsupported in that case.
            (10, []) if compute && storage::legacy_layout(module)? => Type::Plain(MIN_FLOAT),
            (7, [1]) => Type::Plain(BOOL),
            (7, [8]) => Type::Plain(BYTE),
            (7, [32]) => Type::Plain(UINT),
            (7, [64]) => Type::Plain(Ty::Scalar(Scalar::U64)),
            (8, [elem, space]) => Type::Pointer(
                *elem as usize,
                (*space).try_into().map_err(|_| invalid("address space"))?,
            ),
            (11, [count, elem]) => Type::Array(*elem as usize, *count),
            (12, [count, elem]) => Type::Vector(*elem as usize, *count),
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
            (4 | 5 | 7 | 10 | 12 | 16, _) => Type::Other,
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
        return Ok(match get(id)? {
            Type::Plain(ty) => *ty,
            Type::Pointer(elem, space) => Ty::Pointer {
                space: *space,
                scalar: match get(*elem)? {
                    Type::Plain(Ty::Scalar(s)) => Some(*s),
                    _ => None,
                },
            },
            _ => Ty::Other,
        });
    };
    let scalar = |i: usize| match types.get(i) {
        Some(Type::Plain(t)) => *t,
        _ => Ty::Other,
    };
    if name.is_empty() && matches!(&fields[..], [a,b] if scalar(*a) == UINT && scalar(*b) == BOOL) {
        return Ok(Ty::CompareExchange);
    }
    if !name.starts_with("dx.types.") {
        return Ok(Ty::Other);
    }
    let s: Vec<_> = fields.iter().copied().map(scalar).collect();
    let t = match (name.as_str(), s.as_slice()) {
        ("dx.types.Handle", [_]) if matches!(get(fields[0])?,Type::Pointer(p, 0) if scalar(*p)==BYTE) => {
            Ty::Handle
        }
        ("dx.types.ResBind", [UINT, UINT, UINT, BYTE]) => Ty::Binding,
        ("dx.types.ResourceProperties", [UINT, UINT]) => Ty::Properties,
        ("dx.types.ResRet.i32", [UINT, UINT, UINT, UINT, UINT]) => Ty::Resource(Scalar::U32),
        ("dx.types.ResRet.f32", [FLOAT, FLOAT, FLOAT, FLOAT, UINT]) => Ty::Resource(Scalar::F32),
        ("dx.types.CBufRet.i32", [UINT, UINT, UINT, UINT]) => Ty::CBuffer(Scalar::U32),
        ("dx.types.CBufRet.f32", [FLOAT, FLOAT, FLOAT, FLOAT]) => Ty::CBuffer(Scalar::F32),
        ("dx.types.Dimensions", [UINT, UINT, UINT, UINT]) => Ty::Dimensions,
        ("dx.types.fouri32", [UINT, UINT, UINT, UINT]) => Ty::Mask,
        ("dx.types.splitdouble", [UINT, UINT]) => Ty::SplitDouble,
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

/// One function's value namespace. Build a fresh reader from the same parsed
/// module for each definition. Local constants, forward references and SSA IDs
/// belong only to that definition, even when the declarations are shared.
pub(super) struct Import {
    library: bool,
    minimum: bool,
    pub definitions: Vec<Id>,
    pub types: Vec<Type>,
    shapes: Vec<Ty>,
    pub value_types: Vec<usize>,
    expected: Vec<(Id, usize, Location)>,
    pub ir: Shader,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ModuleKind {
    Stage,
    Compute,
    Library,
}

impl Import {
    pub fn shape(&self, ty: usize) -> Result<Ty> {
        self.shapes
            .get(ty)
            .copied()
            .ok_or_else(|| invalid(format!("unknown type {ty}")))
    }
    pub fn push(&mut self, ty: usize, data: Data) -> Result<Id> {
        let id = self.value_types.len();
        self.ir.values.push(Value {
            ty: self.shape(ty)?,
            data,
        });
        self.value_types.push(ty);
        Ok(id)
    }

    pub(super) fn constants(&mut self, block: &stream::Block) -> Result<()> {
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
                (6, [v]) if t == DOUBLE => Data::Bits(*v),
                (6, [v]) if t == MIN_FLOAT => Data::Bits(super::precision::widen(*v)?.into()),
                (7, ids) => Data::Aggregate(ids.iter().map(|&x| x as usize).collect()),
                (22, elements) if t == Ty::Other => Data::Packed(elements.to_vec()),
                (11 | 12 | 20, _) => self.constant_address(ty, r)?,
                _ => return Err(unsupported(format!("constant record {} ({t:?})", r.code))),
            };
            self.push(ty, data)?;
        }
        Ok(())
    }

    fn functions(&mut self, module: &stream::Block) -> Result<()> {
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
                    if *decl == 0 {
                        self.definitions.push(id);
                    }
                }
                (7, _) => self
                    .global(&r.data)
                    .map_err(|e| e.at(format!("global %{}", self.value_types.len())))?,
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
            let id = *id as usize;
            let name = if let Some(g) = self.ir.globals.get_mut(&id) {
                &mut g.name
            } else if let Some(Value {
                data: Data::Function(name) | Data::External(name),
                ..
            }) = self.ir.values.get_mut(id)
            {
                name
            } else {
                return Err(invalid("bad module symbol"));
            };
            if !name.is_empty() {
                return Err(invalid("duplicate module symbol"));
            }
            *name = stream::string(bytes)?;
        }
        if self.definitions.is_empty() {
            return Err(invalid("no defined function"));
        }
        if module.children(FUNCTION_BLOCK).count() != self.definitions.len() {
            return Err(invalid("function declaration/body count mismatch"));
        }
        Ok(())
    }

    /// LLVM serializes bodies in declaration order, skipping prototypes.
    pub fn definition<'a>(&self, module: &'a stream::Block, id: Id) -> Result<&'a stream::Block> {
        self.definitions
            .iter()
            .position(|&f| f == id)
            .and_then(|n| module.children(FUNCTION_BLOCK).nth(n))
            .ok_or_else(|| invalid(format!("no definition for function %{id}")))
    }

    pub fn read_void(mut self, module: &stream::Block, id: Id) -> Result<Shader> {
        let body = self.definition(module, id)?;
        let Type::Function(ret, args) = &self.types[self.value_types[id]] else {
            return Err(invalid("bad definition type"));
        };
        if self.shape(*ret)? != Ty::Void || !args.is_empty() {
            return Err(unsupported("non-void() entry signature"));
        }
        self.body(module, body)?;
        if let Some(mesh) = &self.ir.mesh {
            mesh.check_payload_types(&self)?;
        }
        Ok(self.ir)
    }

    fn boolean(&self) -> Result<usize> {
        self.shapes
            .iter()
            .position(|&t| t == BOOL)
            .ok_or_else(|| invalid("missing i1 type"))
    }

    fn instruction(&mut self, r: &stream::Record, loc: Location) -> Result<Inst> {
        let mut args = vec![];
        let mut p = Operands {
            words: &r.data,
            types: &self.value_types,
            expected: &mut self.expected,
            loc,
        };
        let (ty, op) = match r.code {
            2 | 9 | 28 => {
                let (a, t) = p.pair()?;
                let b = p.typed(t)?;
                args.extend([a, b]);
                let code = p.u32()?;
                let flags = if p.words.is_empty() { 0 } else { p.u32()? };
                if r.code == 2 {
                    (t, Op::Binary { code, flags })
                } else {
                    let mut b = self
                        .shapes
                        .iter()
                        .position(|&t| t == BOOL)
                        .ok_or_else(|| invalid("missing comparison i1"))?;
                    if let Some(Type::Vector(_, width)) = self.types.get(t) {
                        b = vector::type_id(&self.types, b, *width)?;
                    }
                    (
                        b,
                        Op::Compare {
                            predicate: code,
                            flags,
                        },
                    )
                }
            }
            3 => {
                let (id, src) = p.pair()?;
                args.push(id);
                let dest = p.word()? as usize;
                let code = p.u32()?;
                if code == 11 && matches!(self.types.get(src), Some(Type::Pointer(..))) {
                    storage::check_cast(&self.types, self.minimum, src, dest)?;
                    (dest, Op::Memory(super::memory::Access::Bitcast))
                } else {
                    (dest, Op::Cast(code))
                }
            }
            4 | 19 | 20 | 24 | 30 | 38 | 43 | 44 | 46 => {
                storage::instruction(&self.types, &self.ir, r.code, &mut p, &mut args)?
            }
            5 | 29 => {
                let (yes, t) = p.pair()?;
                let no = p.typed(t)?;
                let cond = if r.code == 29 {
                    p.pair()?.0
                } else {
                    p.relative()?
                };
                args.extend([cond, yes, no]);
                (t, Op::Select)
            }
            16 => {
                let t = p.word()? as usize;
                let mut incoming = vec![];
                while !p.words.is_empty() {
                    // PHI alone encodes signed relative IDs with sign rotation.
                    let delta = signed(p.word()?) as i64;
                    let id = (p.types.len() as i64)
                        .checked_sub(delta)
                        .and_then(|x| usize::try_from(x).ok())
                        .ok_or_else(|| invalid("phi value id"))?;
                    p.expect(id, t)?;
                    args.push(id);
                    incoming.push(p.word()? as usize);
                }
                (t, Op::Phi(incoming))
            }
            6..=8 => vector::instruction(&self.types, r.code, &mut p, &mut args)?,
            26 => {
                let (a, t) = p.pair()?;
                args.push(a);
                let index = p.u32()?;
                let Some(Type::Struct(_, fields)) = self.types.get(t) else {
                    return Err(invalid("extract from non-struct"));
                };
                let ty = *fields
                    .get(index as usize)
                    .ok_or_else(|| invalid("extract index"))?;
                (ty, Op::Extract(index))
            }
            34 => {
                let _attributes = p.word()?;
                let cc = p.u32()?;
                if cc & !0x8001 != 0 {
                    return Err(unsupported(format!("calling convention {cc:#x}")));
                }
                let explicit = if cc & 0x8000 != 0 {
                    Some(p.word()? as usize)
                } else {
                    None
                };
                let (callee, signature) = p.pair()?;
                if explicit.is_some_and(|t| t != signature) {
                    return Err(invalid("call type mismatch"));
                }
                let Some(Type::Function(ret, params)) = self.types.get(signature) else {
                    return Err(unsupported("indirect call"));
                };
                let Data::Function(name) = &self.ir.value(callee)?.data else {
                    return Err(invalid("non-function callee"));
                };
                if matches!(name.as_str(), "llvm.lifetime.start" | "llvm.lifetime.end") {
                    storage::lifetime(*ret, params, &mut p, &mut args)?
                } else {
                    if !name.starts_with("dx.op.") {
                        return Err(unsupported(format!("call {name}")));
                    }
                    if params.len() != p.words.len()
                        || params.is_empty()
                        || self.shapes.get(params[0]) != Some(&UINT)
                    {
                        return Err(invalid(format!("incorrect call signature for {name}")));
                    }
                    let opcode = self.ir.uint(p.typed(params[0])?)?;
                    for &ty in &params[1..] {
                        args.push(p.typed(ty)?);
                    }
                    (*ret, Op::Dx { opcode, callee })
                }
            }
            _ => return Err(unsupported(format!("LLVM instruction record {}", r.code))),
        };
        if !p.words.is_empty() {
            return Err(invalid(format!("trailing operands in record {}", r.code)));
        }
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

    fn exit(&mut self, r: &stream::Record, loc: Location) -> Result<Exit> {
        let next = self.value_types.len();
        let relative = |delta: u64| -> Result<Id> {
            Ok((next as u32)
                .wrapping_sub(u32::try_from(delta).map_err(|_| invalid("bad value id"))?)
                as usize)
        };
        match (r.code, &r.data[..]) {
            (10, []) => Ok(Exit::Return),
            (11, [to]) => Ok(Exit::Jump(*to as usize)),
            (11, [yes, no, cond]) => {
                let cond = relative(*cond)?;
                self.expected.push((cond, self.boolean()?, loc));
                Ok(Exit::Branch {
                    cond,
                    yes: *yes as usize,
                    no: *no as usize,
                })
            }
            (12, [ty, cond, default, pairs @ ..]) if pairs.len() % 2 == 0 => {
                if *ty >> 16 == 0x4b5 {
                    return Err(unsupported("legacy switch ranges"));
                }
                let selector = relative(*cond)?;
                self.expected.push((selector, *ty as usize, loc));
                let mut cases = Vec::new();
                for pair in pairs.chunks_exact(2) {
                    // Case constants are absolute, even in relative-ID modules.
                    let id = pair[0] as usize;
                    if self.value_types.get(id) != Some(&(*ty as usize)) {
                        return Err(invalid("switch case type"));
                    }
                    cases.push((self.ir.uint(id)?, pair[1] as usize));
                }
                Ok(Exit::Switch {
                    selector,
                    default: *default as usize,
                    cases,
                })
            }
            _ => Err(invalid("malformed terminator")),
        }
    }

    pub fn body(&mut self, module: &stream::Block, body: &stream::Block) -> Result<()> {
        for b in body.children(CONSTANTS_BLOCK) {
            self.constants(b)?;
        }
        let Some((count, records)) = body.records.split_first() else {
            return Err(invalid("empty function"));
        };
        if count.code != 1 || count.data.len() != 1 || count.data[0] == 0 {
            return Err(invalid("bad DECLAREBLOCKS"));
        }
        let mut block = Block::default();
        for r in records {
            if matches!(r.code, 33 | 35) {
                continue;
            } // debug locations
            let loc = Location {
                block: self.ir.blocks.len(),
                instruction: block.code.len(),
            };
            // DXIL any-hit termination calls end in LLVM unreachable. Normalize
            // only that pair. The stage verifier checks signature and placement.
            let terminates_hit = self.library
                && r.code == 15
                && r.data.is_empty()
                && matches!(
                    block.code.last().map(|i| &i.op),
                    Some(Op::Dx {
                        opcode: 155 | 156,
                        ..
                    })
                );
            if matches!(r.code, 10..=12) || terminates_hit {
                block.exit = if terminates_hit {
                    Exit::Return
                } else {
                    self.exit(r, loc).map_err(|e| e.at(loc))?
                };
                self.ir.blocks.push(std::mem::take(&mut block));
            } else {
                block
                    .code
                    .push(self.instruction(r, loc).map_err(|e| e.at(loc))?);
            }
        }
        if !block.code.is_empty() || self.ir.blocks.len() != count.data[0] as usize {
            return Err(invalid("block count or terminator mismatch"));
        }
        for &(id, ty, loc) in &self.expected {
            if self.value_types.get(id) != Some(&ty) {
                return Err(invalid(format!("missing or mistyped reference %{id}")).at(loc));
            }
        }
        vector::lower(self, module)
    }
}

/// LLVM omits the leading type for backwards references. Forward references
/// carry a type, or inherit one from a call parameter, binary LHS or phi.
struct Operands<'a> {
    words: &'a [u64],
    types: &'a [usize],
    expected: &'a mut Vec<(Id, usize, Location)>,
    loc: Location,
}

impl Operands<'_> {
    fn word(&mut self) -> Result<u64> {
        let (&v, tail) = self
            .words
            .split_first()
            .ok_or_else(|| invalid("missing instruction operand"))?;
        self.words = tail;
        Ok(v)
    }
    fn u32(&mut self) -> Result<u32> {
        self.word()?
            .try_into()
            .map_err(|_| invalid("operand exceeds u32"))
    }
    fn relative(&mut self) -> Result<Id> {
        Ok((self.types.len() as u32).wrapping_sub(self.u32()?) as usize)
    }
    fn expect(&mut self, id: Id, ty: usize) -> Result<()> {
        match self.types.get(id) {
            Some(&actual) if actual != ty => Err(invalid(format!("operand %{id} type mismatch"))),
            Some(_) => Ok(()),
            None => {
                self.expected.push((id, ty, self.loc));
                Ok(())
            }
        }
    }
    fn typed(&mut self, ty: usize) -> Result<Id> {
        let id = self.relative()?;
        self.expect(id, ty)?;
        Ok(id)
    }
    fn pair(&mut self) -> Result<(Id, usize)> {
        let id = self.relative()?;
        let ty = match self.types.get(id) {
            Some(&t) => t,
            None => self.word()? as usize,
        };
        self.expect(id, ty)?;
        Ok((id, ty))
    }
}

impl Import {
    pub fn module(module: &stream::Block) -> Result<Self> {
        Self::open(module, ModuleKind::Stage)
    }

    pub fn library(module: &stream::Block) -> Result<Self> {
        Self::open(module, ModuleKind::Library)
    }

    fn open(module: &stream::Block, kind: ModuleKind) -> Result<Self> {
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
        let mut reader = Self::with_types(
            types(module, kind == ModuleKind::Compute)?,
            kind == ModuleKind::Library,
        )?;
        reader.functions(module)?;
        for b in module.children(CONSTANTS_BLOCK) {
            reader.constants(b)?;
        }
        reader.initializers(module)?;
        Ok(reader)
    }

    fn with_types(types: Vec<Type>, library: bool) -> Result<Self> {
        let shapes: Vec<_> = (0..types.len())
            .map(|i| shape(&types, i))
            .collect::<Result<_>>()?;
        Ok(Self {
            library,
            minimum: shapes.contains(&MIN_FLOAT),
            definitions: vec![],
            types,
            shapes,
            value_types: vec![],
            expected: vec![],
            ir: Shader::default(),
        })
    }
}

pub(super) fn import(
    module: &stream::Block,
    c: &dxbc::Container<'_>,
    profile: dxbc::ProgramInfo,
) -> Result<Shader> {
    import_inner(module, c, profile, false)
}

pub(super) fn import_inner(
    module: &stream::Block,
    c: &dxbc::Container<'_>,
    profile: dxbc::ProgramInfo,
    check_bins: bool,
) -> Result<Shader> {
    let mut reader = if profile.kind == dxbc::ProgramKind::Compute {
        Import::open(module, ModuleKind::Compute)?
    } else {
        Import::module(module)?
    };
    let &[function] = reader.definitions.as_slice() else {
        return Err(unsupported("multiple function bodies"));
    };
    let md = metadata::Metadata::parse(module)?;
    let flags = md.entry(&mut reader.ir, profile, function)?;
    metadata::check_container(c, &reader.ir)?;
    let mut ir = reader.read_void(module, function)?;
    ir.disable_math_refactoring = flags & 2 != 0;
    ir.precise = super::refactor::precise_locations(module);
    ir.can_refactor_float = profile.kind == dxbc::ProgramKind::Compute
        && super::refactor::allowed(module, &md, flags, &ir);
    ir.can_quantize = check_bins
        && profile.kind == dxbc::ProgramKind::Compute
        && (ir.can_refactor_float || super::refactor::scopes::allowed(module, &md, flags, &ir));
    check_profile(&ir, module, c, profile, flags)?;
    Ok(ir)
}

pub(super) fn check_profile(
    ir: &Shader,
    module: &stream::Block,
    c: &dxbc::Container<'_>,
    profile: dxbc::ProgramInfo,
    flags: u64,
) -> Result<()> {
    super::unsigned64::check_profile(ir, c, flags)?;
    if profile.kind == dxbc::ProgramKind::Compute {
        super::precision::check_profile(ir, c, flags)?;
    }
    super::arrays::check_profile(ir, profile, c, flags)?;
    super::raster_order::check_profile(ir, profile, c, flags)?;
    super::wave::check_module(ir, c, module)?;
    super::ray_query::check_profile(ir, profile, c, flags)?;
    if profile.minor < 8 {
        if let Some(i) = ir.blocks.iter().flat_map(|b| &b.code).find(|i| {
            matches!(
                i.op,
                Op::Dx {
                    opcode: 244..=246,
                    ..
                }
            )
        }) {
            return Err(invalid("extended barrier requires shader model 6.8").at(i.loc));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separate_hull_namespaces_and_definition_order() {
        let bytes = include_bytes!("../../tests/fixtures/entry_hull_v2.hs.dxil");
        let c = dxbc::Container::parse(bytes).unwrap();
        let bits = crate::bitcode::dxil_part_bitcode(c.part(dxbc::FOURCC_DXIL).unwrap()).unwrap();
        let m = stream::module(bits).unwrap();
        let md = metadata::Metadata::parse(&m).unwrap();
        let r = Import::module(&m).unwrap();
        let entry = md.node(md.named("dx.entryPoints").unwrap()).unwrap();
        let hull = md.value(entry[0]).unwrap();
        let props = md.properties(&r.ir, entry[4]).unwrap();
        let patch = md.value(md.node(props[&3]).unwrap()[0]).unwrap();
        assert_eq!(r.definitions, [patch, hull]);
        assert!(r.definition(&m, usize::MAX).is_err());
        assert!(import(&m, &c, c.program().unwrap())
            .unwrap_err()
            .is_unsupported());
        for (id, write_op, count) in [(hull, 5, 6), (patch, 106, 4)] {
            let ir = Import::module(&m).unwrap().read_void(&m, id).unwrap();
            super::super::cfg::verify(&ir).unwrap();
            let stores = ir
                .blocks
                .iter()
                .flat_map(|b| &b.code)
                .filter(|i| matches!(i.op, Op::Dx {opcode, ..} if opcode == write_op));
            assert_eq!(stores.count(), count);
        }

        let mut broken = m;
        let r = broken
            .records
            .iter_mut()
            .find(|r| r.code == 8 && r.data[2] == 0)
            .unwrap();
        r.data[2] = 1;
        assert!(matches!(
            Import::module(&broken),
            Err(super::super::Error::Invalid(_))
        ));
    }
}
