//! Import each selected definition in its own LLVM value namespace. Keep
//! resource identity tied to the metadata's global value, never its spelling.
use super::super::{
    bindings::{self, Plan, ResourceAccess, ResourceKind},
    decode::{storage::storage_bytes, Import, Type},
    ir::*,
    memory::Access,
    verify,
};
use super::{invalid, stream, unsupported, Metadata, Pipeline, Result};
use crate::{
    dxbc::{
        LibraryFunction, ProgramInfo,
        ProgramKind::{self, *},
    },
    DescriptorRangeType as Class, RootSignature,
};
use std::collections::{BTreeMap, BTreeSet};

mod intrinsic;
type Position = (usize, usize);

pub(super) enum RayOp {
    System(String),
    Trace(u32),
    Call(u32),
    Report(u32),
    Ignore,
    End,
    Handle,
    VectorLoad { ty: &'static str, count: u32 },
}

pub(super) struct Checked {
    pub ir: Shader,
    pub plan: Plan,
    pub local: Vec<bool>,
    pub params: Vec<Id>,
    pub payload_words: u32,
    pub report_sizes: Vec<u32>,
    pub ops: BTreeMap<Position, RayOp>,
}

fn entry(
    md: &Metadata<'_>,
    reader: &Import,
    profile: ProgramInfo,
    f: &LibraryFunction,
) -> Result<(Id, u64)> {
    let ir = &reader.ir;
    md.profile(ir, profile)?;
    // These versions can require payload access qualifiers. Copying every
    // dword back would be wrong for a write that must remain stage-private.
    if profile.minor >= 7 {
        return Err(unsupported("ray library SM 6.7+ payload access qualifiers"));
    }
    if f.features & !0x10080c != 0 {
        return Err(unsupported(format!(
            "ray feature bits {:#x}",
            f.features & !0x10080c
        )));
    }
    let mut function = None;
    let mut resources = 0;
    for id in md.named_nodes("dx.entryPoints")? {
        let &[fun, name, sig, res, props] = md.node(id)? else {
            return Err(invalid("library metadata row"));
        };
        if fun != 0 && md.string(name)? != f.name {
            continue;
        }
        if sig != 0 {
            return Err(unsupported("ray signature metadata"));
        }
        let mut props = md.properties(ir, props)?;
        if let Some(id) = props.remove(&0) {
            let flags = ir.bits(md.value(id)?)?;
            // Optimization, resource and precision capabilities. Executable
            // types, access modes and every intrinsic are checked separately.
            let known = 3
                | 16
                | 256
                | (1 << 13)
                | (1 << 15)
                | (1 << 16)
                | (1 << 23)
                | (1 << 25)
                | (1 << 33);
            if flags & !known != 0 {
                return Err(unsupported(format!(
                    "library shader flags {:#x}",
                    flags & !known
                )));
            }
        }
        if let Some(id) = props.remove(&5) {
            let &[size] = md.node(id)? else {
                return Err(invalid("ray node state"));
            };
            if md.uint(ir, size)? != 0 {
                return Err(unsupported("nonempty ray node state"));
            }
        }
        if fun == 0 {
            resources = res;
        } else {
            if res != 0 {
                return Err(unsupported("per-entry resource list"));
            }
            let fun = md.value(fun)?;
            if !matches!(&ir.value(fun)?.data,Data::Function(n) if *n==f.name) {
                return Err(invalid("metadata names a different function"));
            }
            function = Some(fun);
            let mut take = |key| {
                props
                    .remove(&key)
                    .map(|id| md.uint(ir, id))
                    .transpose()
                    .map(Option::unwrap_or_default)
            };
            let kind = take(8)?;
            if !(7..=12).contains(&kind)
                || ProgramKind::from_raw(kind as u16) != f.kind
                || take(6)? != f.payload_size
                || take(7)? != f.attribute_size
            {
                return Err(invalid(
                    "RDAT stage or argument sizes disagree with DXIL metadata",
                ));
            }
        }
        if !props.is_empty() {
            return Err(unsupported(format!("ray properties {:?}", props.keys())));
        }
    }
    Ok((
        function.ok_or_else(|| invalid("missing DXIL definition"))?,
        resources,
    ))
}

fn structure(reader: &Import, id: Id) -> Result<(&str, u32)> {
    let Some(Type::Pointer(elem, 0)) = reader.types.get(reader.value_types[id]) else {
        return Err(invalid("expected private record pointer"));
    };
    let Some(Type::Struct(name, _)) = reader.types.get(*elem) else {
        return Err(invalid("expected record type"));
    };
    Ok((name, storage_bytes(&reader.types, *elem)?))
}

struct Bindings {
    plan: Plan,
    local: Vec<bool>,
    /// Module resource value -> index. Only referenced imports need bindings.
    symbols: BTreeMap<Id, usize>,
}

fn resources(
    md: &Metadata<'_>,
    ir: &mut Shader,
    root: u64,
    global: Option<&RootSignature>,
    local: Option<&RootSignature>,
) -> Result<Bindings> {
    let mut plan = Plan::new(&[], None)?;
    let mut scopes = vec![];
    let mut symbols = BTreeMap::new();
    let used: BTreeSet<_> = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .filter(|i| matches!(i.op, Op::Memory(Access::Load)))
        .map(|i| i.args[0])
        .collect();
    if root != 0 {
        if md.named("dx.resources")? != root {
            return Err(invalid("library entry disagrees with !dx.resources"));
        }
        let lists = md.node(root)?;
        if lists.len() != 4 {
            return Err(invalid("expected four library resource classes"));
        }
        let mut ids = BTreeSet::new();
        let mut slots = BTreeSet::new();
        for (n, &list) in lists.iter().enumerate() {
            if list == 0 {
                continue;
            }
            let class = Class::from_raw(n as u32).unwrap();
            for &node in md.node(list)? {
                let fields = md.node(node)?;
                let symbol = md.value(
                    *fields
                        .get(1)
                        .ok_or_else(|| invalid("short library resource"))?,
                )?;
                if !used.contains(&symbol) {
                    continue;
                }
                if !matches!(&ir.value(symbol)?.data,Data::External(name) if !name.is_empty()) {
                    return Err(invalid("library binding must identify an external global"));
                }
                let r = md.resource(ir, class, node)?;
                if !ids.insert((n, r.id))
                    || !slots.insert((n, r.space, r.register))
                    || symbols.insert(symbol, ir.resources.len()).is_some()
                {
                    return Err(invalid("duplicate library resource declaration"));
                }
                let mut found = vec![];
                for (scope, rs) in [(false, global), (true, local)] {
                    if let Some(rs) = rs {
                        found.extend(
                            bindings::candidates(&r, rs)?
                                .into_iter()
                                .map(|b| (scope, b)),
                        );
                    }
                }
                let [(scope, binding)] = found[..] else {
                    return Err(invalid(format!(
                        "{} global/local bindings for {class:?} register {} space {}",
                        found.len(),
                        r.register,
                        r.space
                    )));
                };
                scopes.push(scope);
                plan.access.push(ResourceAccess {
                    class,
                    space: r.space,
                    register: r.register,
                    kind: r.kind,
                    binding,
                    read: false,
                    write: false,
                    sampled: false,
                    texel_load: false,
                });
                ir.resources.push(r);
            }
        }
    }
    Ok(Bindings {
        plan,
        local: scopes,
        symbols,
    })
}

fn vector(reader: &Import, id: Id) -> Result<Option<(&'static str, u32)>> {
    let Some(Type::Vector(elem, count)) = reader.types.get(reader.value_types[id]) else {
        return Ok(None);
    };
    let ty = match (reader.shape(*elem)?, count) {
        (UINT, 2) => "uint2",
        (UINT, 4) => "uint4",
        (FLOAT, 2) => "float2",
        (FLOAT, 4) => "float4",
        _ => return Err(unsupported("vector other than two or four dwords")),
    };
    Ok(Some((ty, *count as u32)))
}

/// Calls borrow the complete declared allocation. Reject slices and
/// reinterpretations until we can prove a byte extent for every incoming path.
fn check_storage(
    reader: &Import,
    plan: &Plan,
    params: &[Id],
    ops: &BTreeMap<Position, RayOp>,
) -> Result<()> {
    let ir = &reader.ir;
    let mut sizes = BTreeMap::new();
    for &id in params {
        sizes.insert(id, structure(reader, id)?.1);
    }
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if let Op::Memory(Access::Alloca { words }) = i.op {
            sizes.insert(i.result.unwrap(), words * 4);
        }
    }
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        let op = ops.get(&(i.loc.block, i.loc.instruction));
        if let Some(RayOp::Trace(words) | RayOp::Call(words) | RayOp::Report(words)) = op {
            let id = *i.args.last().unwrap();
            if sizes.get(&id) != Some(&(words * 4)) || params.get(1) == Some(&id) {
                return Err(
                    unsupported("ray argument must be a complete private allocation").at(i.loc),
                );
            }
        }
        if matches!(i.op, Op::Memory(Access::Store))
            && params
                .get(1)
                .is_some_and(|id| plan.memory.origins.get(&i.args[0]) == Some(id))
        {
            return Err(invalid("store to read-only hit attributes").at(i.loc));
        }
    }
    Ok(())
}

pub(super) fn read(
    module: &stream::Block,
    profile: ProgramInfo,
    f: &LibraryFunction,
    global: Option<&RootSignature>,
    local: Option<&RootSignature>,
    pipeline: &Pipeline<'_>,
) -> Result<Checked> {
    let md = Metadata::parse(module)?;
    let mut reader = Import::library(module)?;
    let (function, root) = entry(&md, &reader, profile, f)?;
    if reader.ir.globals.values().any(|g| g.initial.is_none()) {
        return Err(unsupported("threadgroup storage in ray stage"));
    }
    let body = reader.definition(module, function)?;
    let Type::Function(ret, types) = &reader.types[reader.value_types[function]] else {
        return Err(invalid("entry type"));
    };
    let sizes = &[f.payload_size, f.attribute_size];
    let count = match f.kind {
        RayGeneration | Intersection => 0,
        Miss | Callable => 1,
        ClosestHit | AnyHit => 2,
        _ => return Err(unsupported("non-ray entry")),
    };
    if reader.shape(*ret)? != Ty::Void
        || types.len() != count
        || sizes[count..].iter().any(|&n| n != 0)
    {
        return Err(invalid("ray function signature"));
    }
    let mut params = vec![];
    for (ty, &size) in types.clone().into_iter().zip(sizes) {
        let base = reader.ir.values.len();
        let id = reader.push(ty, Data::Address { base, bytes: 0 })?;
        let bytes = structure(&reader, id)?.1;
        if bytes != size {
            return Err(unsupported(format!(
                "record size {bytes} differs from declared {size}"
            )));
        }
        params.push(id);
    }
    reader.ir.entry = f.name.clone();
    reader.body(body)?;
    let Bindings {
        plan,
        local,
        symbols,
    } = resources(&md, &mut reader.ir, root, global, local)?;
    let ir = &reader.ir;
    let mut loaded = BTreeMap::new();
    let mut ops = BTreeMap::new();
    let mut report_sizes = vec![];
    let plan = verify::check_with(ir, plan, &params, |i, plan| {
        let op = match i.op {
            Op::Memory(Access::Load) if matches!(ir.value(i.args[0])?.data, Data::External(_)) => {
                let index = symbols
                    .get(&i.args[0])
                    .ok_or_else(|| invalid("resource load without metadata"))?;
                let id = i.result.ok_or_else(|| invalid("void resource load"))?;
                if ir.ty(id)? != Ty::Other {
                    return Err(invalid("expected opaque resource object"));
                }
                loaded.insert(id, *index);
                RayOp::Handle
            }
            Op::Memory(Access::Load) => {
                let id = i.result.ok_or_else(|| invalid("void load"))?;
                let Some((ty, count)) = vector(&reader, id)? else {
                    return Ok(false);
                };
                ir.defined(i.args[0])?;
                RayOp::VectorLoad { ty, count }
            }
            Op::Extract(lane) if vector(&reader, i.args[0])?.is_some() => {
                ir.defined(i.args[0])?;
                if !matches!(ir.value(i.args[0])?.data, Data::Result) {
                    return Err(unsupported("constant vector extraction"));
                }
                // The importer checked the element type and immediate index.
                RayOp::System(format!("v{}[{lane}]", i.args[0]))
            }
            Op::Dx { opcode, callee } => {
                let Data::Function(name) = &ir.value(callee)?.data else {
                    return Err(invalid("bad DXIL callee"));
                };
                if reader.definitions.contains(&callee) {
                    return Err(invalid("defined intrinsic"));
                }
                if super::super::math::signature(opcode).is_some()
                    || matches!(opcode, 59 | 62 | 66..=69 | 72 | 139 | 140 | 216)
                {
                    if opcode == 62 && i.args.len() >= 2 {
                        if let (Some(&tex), Some(&sampler)) =
                            (plan.handles.get(&i.args[0]), plan.handles.get(&i.args[1]))
                        {
                            if local[tex] != local[sampler] {
                                return Err(unsupported("mixed local/global texture and sampler"));
                            }
                        }
                    }
                    return Ok(false);
                }
                let op = intrinsic::check(
                    &reader,
                    plan,
                    &loaded,
                    i,
                    opcode,
                    name,
                    f.kind,
                    profile.minor,
                    pipeline,
                )
                .map_err(|e| e.at(format!("{name} opcode {opcode}")))?;
                if let RayOp::Report(words) = op {
                    report_sizes.push(words * 4);
                }
                op
            }
            _ => return Ok(false),
        };
        ops.insert((i.loc.block, i.loc.instruction), op);
        Ok(true)
    })?;
    check_storage(&reader, &plan, &params, &ops)?;
    Ok(Checked {
        ir: reader.ir,
        plan,
        local,
        params,
        payload_words: f.payload_size / 4,
        report_sizes,
        ops,
    })
}
