//! Import each selected definition in its own LLVM value namespace. Keep
//! resource identity tied to the metadata's global value, never its spelling.
use super::super::{
    arrays,
    bindings::{self, Plan, ResourceAccess, ResourceKind},
    decode::{storage::storage_bytes, Import, Type},
    ir::*,
    memory::Access,
    optimize::{self, Optimization, Passes},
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

mod indices;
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
    pub optimizations: Vec<Optimization>,
    pub plan: Plan,
    pub local: Vec<bool>,
    pub params: Vec<Id>,
    /// Pointer SSA and last legal byte offset, checked before dereferencing.
    pub bounds: BTreeMap<Position, (Id, u32)>,
    pub payload_words: u32,
    pub report_sizes: Vec<u32>,
    pub ops: BTreeMap<Position, RayOp>,
}

fn entry(
    md: &Metadata<'_>,
    reader: &Import,
    profile: ProgramInfo,
    f: &LibraryFunction,
) -> Result<(Id, u64, u64)> {
    let ir = &reader.ir;
    md.profile(ir, profile)?;
    // PAQs can be enabled as early as SM 6.6. Copying every dword back
    // would be wrong for a write that must remain stage-private.
    if md.contains("dx.dxrPayloadAnnotations") {
        return Err(unsupported("ray payload access qualifiers"));
    }
    if profile.minor >= 7 {
        return Err(unsupported("ray library SM 6.7+"));
    }
    if f.features & !0x10080c != 0 {
        return Err(unsupported(format!(
            "ray feature bits {:#x}",
            f.features & !0x10080c
        )));
    }
    let mut shader_flags = 0;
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
            shader_flags |= flags;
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
            // This is the space DXC can use when assigning unbound resources.
            // Only explicit final register assignments are executable here.
            let &[space] = md.node(id)? else {
                return Err(invalid("library auto-binding space"));
            };
            md.uint(ir, space)?;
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
        shader_flags,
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
    reader: &mut Import,
    root: u64,
    global: Option<&RootSignature>,
    local: Option<&RootSignature>,
) -> Result<Bindings> {
    let ir = &mut reader.ir;
    let elements = indices::Elements::collect(ir);
    let mut plan = Plan::new(&[], None, 0)?;
    for rs in [global, local].into_iter().flatten() {
        for p in &rs.desc().parameters {
            if let crate::RootParameterKind::DescriptorTable(ranges) = &p.kind {
                arrays::check_table(ranges)?;
            }
        }
    }
    let mut scopes = vec![];
    let mut symbols = BTreeMap::new();
    let used: BTreeSet<_> = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .filter(|i| matches!(i.op, Op::Memory(Access::Load)))
        .map(|i| elements.declaration(i.args[0]))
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
        let mut slots = BTreeMap::new();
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
                let symbol = match ir.value(symbol)?.data {
                    Data::ExternalCast(id) => id,
                    _ => symbol,
                };
                if !used.contains(&symbol) {
                    continue;
                }
                if !matches!(&ir.value(symbol)?.data,Data::External(name) if !name.is_empty()) {
                    return Err(invalid("library binding must identify an external global"));
                }
                let r = md.resource(ir, class, node)?;
                if r.register == u32::MAX || r.space == u32::MAX {
                    return Err(unsupported("unassigned library resource binding"));
                }
                if !ids.insert((n, r.id))
                    || slots
                        .insert((n, r.space, r.register), r.upper.unwrap_or(u32::MAX))
                        .is_some()
                    || symbols.insert(symbol, ir.resources.len()).is_some()
                {
                    return Err(invalid("duplicate library resource declaration"));
                }
                let mut found = vec![];
                for (scope, rs) in [(false, global), (true, local)] {
                    if let Some(rs) = rs {
                        found.extend(
                            bindings::candidates(&r, rs, 0)?
                                .into_iter()
                                .map(|b| (scope, b)),
                        );
                    }
                }
                let [(scope, (binding, flags, count))] = found[..] else {
                    return Err(invalid(format!(
                        "{} global/local bindings for {class:?} register {} space {}",
                        found.len(),
                        r.register,
                        r.space
                    )));
                };
                scopes.push(scope);
                if matches!(r.kind, ResourceKind::TypedBuffer { .. }) {
                    return Err(unsupported("typed buffer in linked ray stage"));
                }
                if scope && r.kind == ResourceKind::AccelerationStructure {
                    return Err(unsupported(
                        "local acceleration structures require live TLAS validation",
                    ));
                }
                if scope
                    && (r.kind.texture_component().is_some() || r.kind == ResourceKind::Sampler)
                {
                    return Err(unsupported(
                        "local textures or samplers require a view contract for GPU shader records",
                    ));
                }
                plan.access
                    .push(ResourceAccess::declared(&r, binding, flags, count));
                ir.resources.push(r);
            }
        }
        let mut previous = None;
        for ((class, space, register), upper) in slots {
            if previous.is_some_and(|(c, s, end)| class == c && space == s && register <= end) {
                return Err(invalid("overlapping library descriptor ranges"));
            }
            previous = Some((class, space, upper));
        }
    }
    elements.lower(reader, &symbols)?;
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

/// Offset SSA can flow through branches and loops. Check a slice at its
/// actual use so even a pointer that temporarily leaves the allocation is
/// legal when a later GEP brings it back. The common layout proves provenance.
fn check_storage(
    ir: &Shader,
    plan: &Plan,
    params: &[Id],
    ops: &BTreeMap<Position, RayOp>,
) -> Result<BTreeMap<Position, (Id, u32)>> {
    let mut bounds = BTreeMap::new();
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        let pos = (i.loc.block, i.loc.instruction);
        let (ptr, bytes, write) = match ops.get(&pos) {
            Some(RayOp::Trace(words) | RayOp::Call(words) | RayOp::Report(words)) => {
                (*i.args.last().unwrap(), words * 4, true)
            }
            Some(RayOp::VectorLoad { count, .. }) => (i.args[0], count * 4, false),
            None if matches!(i.op, Op::Memory(Access::Load | Access::Store)) => {
                (i.args[0], 4, matches!(i.op, Op::Memory(Access::Store)))
            }
            _ => continue,
        };
        let base = *plan
            .memory
            .origins
            .get(&ptr)
            .ok_or_else(|| invalid("ray memory access without allocation").at(i.loc))?;
        if write && (params.get(1) == Some(&base) || ir.globals.contains_key(&base)) {
            return Err(
                invalid("writable ray argument or store aliases read-only storage").at(i.loc),
            );
        }
        let last = (plan.memory.words(ir, base)? * 4)
            .checked_sub(bytes)
            .ok_or_else(|| invalid("ray access exceeds allocation").at(i.loc))?;
        if let Data::Address { bytes: offset, .. } = ir.value(ptr)?.data {
            if offset > last {
                return Err(invalid("ray address outside allocation").at(i.loc));
            }
        } else {
            bounds.insert(pos, (ptr, last));
        }
    }
    Ok(bounds)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn read(
    module: &stream::Block,
    container: &crate::dxbc::Container<'_>,
    profile: ProgramInfo,
    f: &LibraryFunction,
    global: Option<&RootSignature>,
    local: Option<&RootSignature>,
    pipeline: &Pipeline<'_>,
    passes: Passes,
) -> Result<Checked> {
    let md = Metadata::parse(module)?;
    let mut reader = Import::library(module)?;
    let (function, root, flags) = entry(&md, &reader, profile, f)?;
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
    reader.ir.disable_optimizations = flags & 1 != 0;
    reader.body(body)?;
    super::super::unsigned64::check_profile(&reader.ir, container, flags)?;
    // The library-wide tier flag can come from a different export (or from
    // ordinary DXR 1.1). Check its query requirements only on query users.
    if super::super::ray_query::uses_queries(&reader.ir) {
        super::super::ray_query::check_profile(&reader.ir, profile, container, flags)?;
    }
    arrays::check_profile(&reader.ir, profile, container, flags)?;
    let Bindings {
        plan,
        local: scopes,
        symbols,
    } = resources(&md, &mut reader, root, global, local)?;
    let mut local = vec![];
    let mut ir = std::mem::take(&mut reader.ir);
    let declared = plan.access;
    let mut bounds = BTreeMap::new();
    let mut ops = BTreeMap::new();
    let mut report_sizes = vec![];
    let inputs: Vec<_> = params
        .iter()
        .copied()
        .zip(sizes.iter().map(|b| b / 4))
        .collect();
    let mut check = |ir: &Shader| -> Result<Plan> {
        // Source locations survive CFG pruning. Test termination against
        // the current block, not the original instruction's ordinal.
        for b in &ir.blocks {
            for (n, i) in b.code.iter().enumerate() {
                if matches!(
                    i.op,
                    Op::Dx {
                        opcode: 155 | 156,
                        ..
                    }
                ) && (n + 1 != b.code.len() || !matches!(b.exit, Exit::Return))
                {
                    return Err(invalid("nonterminal any-hit termination").at(i.loc));
                }
            }
        }
        let mut plan = Plan::new(&[], None, 0)?;
        plan.access.clone_from(&declared);
        local.clone_from(&scopes);
        let mut loaded = BTreeMap::new();
        ops.clear();
        report_sizes.clear();
        let plan = verify::check_with(ir, plan, global, &inputs, |i, plan| {
            let op = match i.op {
                Op::Memory(Access::DescriptorLoad) => {
                    let &declaration = symbols
                        .get(&i.args[0])
                        .ok_or_else(|| invalid("resource load without metadata"))?;
                    let index = match &i.args[..] {
                        [_] => declaration,
                        [_, register] if ir.ty(*register)? == UINT => {
                            let n = plan.selections.library_index(
                                ir,
                                &mut plan.access,
                                declaration,
                                *register,
                            )?;
                            if n == local.len() {
                                local.push(scopes[declaration]);
                            }
                            n
                        }
                        _ => return Err(invalid("library descriptor index type")),
                    };
                    let id = i.result.ok_or_else(|| invalid("void resource load"))?;
                    if ir.ty(id)?
                        != (if profile.minor >= 6 {
                            Ty::Handle
                        } else {
                            Ty::Other
                        })
                    {
                        return Err(invalid("expected opaque resource object"));
                    }
                    loaded.insert(id, index);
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
                        || super::super::ray_query::is_opcode(opcode)
                        || matches!(
                            opcode,
                            59 | 62 | 63 | 65..=69 | 72 | 78 | 79 | 139 | 140 | 216
                        )
                    {
                        if matches!(opcode, 62 | 63 | 65) && i.args.len() >= 2 {
                            if let (Some(&tex), Some(&sampler)) =
                                (plan.handles.get(&i.args[0]), plan.handles.get(&i.args[1]))
                            {
                                if local[tex] != local[sampler] {
                                    return Err(unsupported(
                                        "mixed local/global texture and sampler",
                                    ));
                                }
                            }
                        }
                        return Ok(false);
                    }
                    let op = intrinsic::check(
                        &reader,
                        ir,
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
        if plan.access.len() != local.len() {
            return Err(invalid("unresolved global or local ray binding scope"));
        }
        bounds = check_storage(ir, &plan, &params, &ops)?;
        Ok(plan)
    };
    let mut plan = check(&ir)?;
    let optimizations = optimize::run_with(&mut ir, &mut plan, passes, check)?;
    Ok(Checked {
        ir,
        optimizations,
        plan,
        local,
        params,
        bounds,
        payload_words: f.payload_size / 4,
        report_sizes,
        ops,
    })
}
