//! Statically link verified stage functions. Template depth specializes only
//! reachable TraceRay levels. Record selection and local arguments stay dynamic.
use super::super::{emit as common, ir::*, ray_query, Binding};
use super::{
    import::{Checked, RayOp},
    invalid,
    link::local_bytes,
    Layout, Pipeline, Result, ENTRY,
};
use crate::dxbc::ProgramKind::{self, *};
use std::fmt::Write;

const ARGS: &str =
    "thread PFContext& ctx, PFRecord record, PFWords payload, PFRay r, thread PFHit& hit";
fn router(kind: ProgramKind) -> &'static str {
    match kind {
        RayGeneration => "launch",
        Miss => "miss",
        Callable => "call",
        ClosestHit => "closest",
        Intersection => "intersect",
        AnyHit => "any",
        _ => unreachable!("verified ray stage"),
    }
}
fn ret(kind: ProgramKind) -> &'static str {
    if kind == AnyHit {
        "uint"
    } else {
        "void"
    }
}
fn exit(kind: ProgramKind) -> &'static str {
    if kind == AnyHit {
        "return 1u;"
    } else {
        "return;"
    }
}

pub(super) fn source(p: &Pipeline<'_>, layout: &Layout, bodies: &str) -> String {
    let mut s = common::preamble();
    ray_query::traversal_preamble(&mut s);
    writeln!(
        s,
        "constant uint PFMaxDepth = {}u, PFPipelineFlags = {}u;",
        p.max_trace_depth, p.flags
    )
    .unwrap();
    s.push_str(super::abi::DISPATCH);
    s.push_str("\ninline bool pf_identifier(thread PFContext& ctx, constant ulong* id, PFTableKind kind, ulong bytes) {\n  switch (id[1]) {\n");
    for record in &p.records {
        let [any, slot, _, stamp] = layout.identifiers[record.name];
        writeln!(s,"  case {slot}ul:\n    if (id[0] != {any}ul || id[2] != 0ul || id[3] != {stamp}ul || kind != {}) break;",record.program.kind()).unwrap();
        writeln!(
            s,
            "    if (bytes < {}ul) {{ pf_fault(ctx, PFLocal); return false; }}\n    return true;",
            32 + local_bytes(record)
        )
        .unwrap();
    }
    s.push_str("  }\n  pf_fault(ctx, PFIdentifier);\n  return false;\n}\n");
    s.push_str(bodies);
    for kind in [
        Callable,
        AnyHit,
        Intersection,
        Miss,
        ClosestHit,
        RayGeneration,
    ] {
        let name = router(kind);
        let args = if kind == Callable {
            "thread PFContext& ctx, PFRecord record, PFWords payload"
        } else {
            ARGS
        };
        writeln!(
            s,
            "template<uint D> inline {} pf_{name}({args}) {{",
            ret(kind)
        )
        .unwrap();
        if kind == Callable {
            s.push_str("  PFRay r = {}; PFHit hit = {};\n");
        }
        s.push_str("  switch (record.slot) {\n");
        for record in &p.records {
            if record.program.stages().any(|(k, _)| k == kind) {
                let slot = layout.identifiers[record.name][1];
                writeln!(
                    s,
                    "    case {slot}u: return pf_{name}_{slot}<D>(ctx, record, payload, r, hit);"
                )
                .unwrap();
            }
        }
        writeln!(s, "  }}\n  {}\n}}", exit(kind)).unwrap();
    }
    writeln!(s,"kernel void {ENTRY}(constant PFDispatch& args [[buffer(3)]], uint3 tid [[thread_position_in_grid]]) {{").unwrap();
    s.push_str(
        r#"  PFContext ctx = {&args, tid, false};
  if (args.admission->ready != 1u) { pf_fault(ctx, PFUnsubmitted); return; }
  PFRecord record = pf_record(ctx, {args.launch, args.launchBytes, 0}, 0, PFLaunch);
  PFHit hit = {};
  if (!ctx.failed) pf_launch<0>(ctx, record, {}, {}, hit);
}
"#,
    );
    s
}

fn declare(s: &mut String, ir: &Shader, i: &Inst) -> Result<()> {
    if let Some(id) = i.result {
        writeln!(s, "  {} v{id};", common::msl_type(ir.ty(id)?)?).unwrap();
    }
    Ok(())
}

/// Validate at the operation, so untaken paths never read an unbound slot.
/// Local records can contain GPU-authored descriptor table addresses.
fn check_binding(s: &mut String, stage: &Checked, n: usize, i: &Inst, done: &str) -> Result<()> {
    use super::super::ResourceKind as Kind;
    let r = &stage.plan.access[n];
    let local = stage.local[n];
    let address = |offset: u32| {
        let base = if local {
            "record.local"
        } else {
            "ctx.args->root"
        };
        format!(
            "(*reinterpret_cast<constant ulong*>({base} + {}))",
            offset / 4
        )
    };
    let slot = |index: u32| match r.index_value {
        Some(v) => format!("{index}ul + ulong(v{v} - {}u)", r.register),
        None => format!("{index}ul"),
    };
    if let Some(v) = r.index_value {
        let Binding::Table { offset, index } = r.binding else {
            return Err(invalid("indexed ray binding requires a descriptor table"));
        };
        let end = match r.count {
            Some(count) => format!("v{v} - {}u >= {count}u", r.register),
            None if r.class == crate::DescriptorRangeType::Sampler => {
                return Err(super::unsupported("unbounded sampler array in ray stage"));
            }
            None => format!(
                "!pf_slot_in_heap(ctx, {}, {})",
                address(offset),
                slot(index)
            ),
        };
        writeln!(
            s,
            "  if (v{v} < {}u || {end}) {{ pf_fault(ctx, PFDescriptor); {done} }}",
            r.register
        )
        .unwrap();
    }
    // The queue already checked and pinned every possible global descriptor.
    if !local {
        return Ok(());
    }
    let (bytes, stride, cbv) = match r.kind {
        Kind::ConstantBuffer { bytes } => (bytes, 0, true),
        Kind::Structured { stride } if stride % 4 == 0 && (4..=2048).contains(&stride) => {
            (stride, stride, false)
        }
        Kind::Raw => (4, 0, false),
        other => {
            return Err(super::unsupported(format!(
                "local ray descriptor {other:?}"
            )))
        }
    };
    let permission = super::abi::buffer_permission(r.class);
    let check = match r.binding {
        Binding::Constants { .. } => return Ok(()),
        Binding::Root { offset } => {
            let va = address(offset);
            let mask = if cbv { 255 } else { 3 };
            let span = if !cbv
                && matches!(
                    i.op,
                    Op::Dx {
                        opcode: 68 | 69 | 139 | 140,
                        ..
                    }
                ) {
                // A root SRV/UAV has no size field. Cover the highest live
                // dword in this access, including dynamic structure indices.
                let lanes = match i.result {
                    Some(id) => *stage
                        .plan
                        .load_lanes
                        .get(&id)
                        .ok_or_else(|| invalid("missing local root load lanes"))?,
                    None => stage.ir.uint(i.args[7])?,
                };
                let end = (32 - lanes.leading_zeros()) * 4;
                format!("{} + {end}ul", common::buffer_offset(&stage.ir, i, r.kind)?)
            } else {
                format!("{bytes}ul")
            };
            format!(
                "({va} & {mask}ul) || !pf_range(ctx.args->admission, {va}, {span}, {permission}ul)"
            )
        }
        Binding::Table { offset, index } => {
            let va = address(offset);
            let tag = super::abi::view_tag(r.class, stride);
            format!(
                "!pf_local_slot(ctx, {va}, {}, {cbv}, {tag}ul, {permission}ul)",
                slot(index)
            )
        }
        _ => {
            return Err(super::unsupported(
                "direct heap or static sampler in local ray root",
            ))
        }
    };
    writeln!(
        s,
        "  if ({check}) {{ pf_fault(ctx, PFDescriptor); {done} }}"
    )
    .unwrap();
    Ok(())
}

pub(super) fn stage(s: &mut String, slot: u64, kind: ProgramKind, stage: &Checked) -> Result<()> {
    let ir = &stage.ir;
    let done = exit(kind);
    writeln!(
        s,
        "template<uint D> inline {} pf_{}_{slot}({ARGS}) {{",
        ret(kind),
        router(kind)
    )
    .unwrap();
    if matches!(kind, ClosestHit | AnyHit | Miss | Callable) {
        writeln!(
            s,
            "  if (payload.count < {}u) {{ pf_fault(ctx, PFPayload); {done} }}",
            stage.payload_words
        )
        .unwrap();
    }
    s.push_str("  constant uint* root = ctx.args->root;\n");
    for (&id, base) in stage.params.iter().zip(["payload.data", "hit.attr"]) {
        writeln!(s, "  thread uint* pf_mem{id} = {base};").unwrap();
    }
    super::super::memory::declarations(s, ir, &stage.plan.memory);
    common::body_with(s, ir, &stage.plan, done, |decl, text, i| {
        if i.result
            .is_some_and(|id| stage.plan.load_lanes.get(&id) == Some(&0))
        {
            return Ok(true);
        }
        if let Some(&(ptr, last)) = stage.bounds.get(&(i.loc.block, i.loc.instruction)) {
            writeln!(
                text,
                "  if ({} > {last}u) {{ pf_fault(ctx, PFStorage); {done} }}",
                common::value(ir, ptr)?
            )
            .unwrap();
        }
        if matches!(i.op, Op::Dx { .. }) {
            for &n in i.args.iter().filter_map(|id| stage.plan.handles.get(id)) {
                check_binding(text, stage, n, i, done)?;
            }
        }
        let Some(op) = stage.ops.get(&(i.loc.block, i.loc.instruction)) else {
            // Common resource emission takes its root from the surrounding
            // scope. Only rebind that name for operations on this local record.
            if matches!(i.op, Op::Dx { .. })
                && i.args
                    .first()
                    .and_then(|a| stage.plan.handles.get(a))
                    .is_some_and(|&n| stage.local[n])
            {
                declare(decl, ir, i)?;
                text.push_str("{ constant uint* root = record.local;\n");
                common::instruction(text, ir, &stage.plan, i)?;
                text.push_str("}\n");
                return Ok(true);
            }
            return Ok(false);
        };
        let a = &i.args;
        let val = |j| common::value(ir, a[j]);
        let pointer = |j: usize| {
            Ok::<_, super::super::Error>(format!(
                "(pf_mem{} + (({}) >> 2))",
                stage.plan.memory.origins[&a[j]],
                val(j)?
            ))
        };
        let words =
            |j, n| Ok::<_, super::super::Error>(format!("PFWords{{{}, {n}u}}", pointer(j)?));
        if matches!(op, RayOp::Handle) {
            return Ok(true);
        }
        if let RayOp::VectorLoad { ty, count } = op {
            let id = i.result.unwrap();
            writeln!(decl, "  {ty} v{id};").unwrap();
            let base = pointer(0)?;
            let lanes = (0..*count)
                .map(|k| format!("{base}[{k}]"))
                .collect::<Vec<_>>()
                .join(", ");
            writeln!(text, "v{id} = as_type<{ty}>(uint{count}({lanes}));").unwrap();
            return Ok(true);
        }
        declare(decl, ir, i)?;
        match op {
            RayOp::System(expr) => writeln!(text, "v{} = {expr};", i.result.unwrap()).unwrap(),
            RayOp::Ignore => text.push_str("return 0u;\n"),
            RayOp::End => text.push_str("return 2u;\n"),
            RayOp::Trace(n) => {
                let index = stage.plan.handles[&a[0]];
                let resource = &stage.plan.access[index];
                let base = if stage.local[index] {
                    "record.local"
                } else {
                    "ctx.args->root"
                };
                let address = match resource.binding {
                    Binding::Root { offset } => format!(
                        "reinterpret_cast<constant PFAddress*>(root + {})->data",
                        offset / 4
                    ),
                    Binding::Table { .. } => {
                        format!("{}.data", common::table(resource, "PFBuffer")?)
                    }
                    _ => return Err(invalid("invalid TLAS binding")),
                };
                writeln!(text, "{{ constant uint* root = {base};").unwrap();
                writeln!(text,"  auto scene = reinterpret_cast<const device PFAccelerationStructure*>({address});").unwrap();
                writeln!(
                    text,
                    "  PFRay rayArg = {{float3({}, {}, {}), float3({}, {}, {}), {}, {}, {}}};",
                    val(6)?,
                    val(7)?,
                    val(8)?,
                    val(10)?,
                    val(11)?,
                    val(12)?,
                    val(9)?,
                    val(13)?,
                    val(1)?
                )
                .unwrap();
                writeln!(text,"  pf_trace<D>(ctx, scene, rayArg, {}, {}, {}, {}, {});\n  if (ctx.failed) {{ {done} }}\n}}",
                    val(2)?,val(3)?,val(4)?,val(5)?,words(14,n)?).unwrap();
            }
            RayOp::Call(n) => {
                writeln!(text,"{{ auto target = pf_record(ctx, ctx.args->calls, {}, PFCallable);\n  if (!ctx.failed) pf_call<D>(ctx, target, {});\n  if (ctx.failed) {{ {done} }}\n}}",val(0)?,words(1,n)?).unwrap();
            }
            RayOp::Report(n) => {
                writeln!(text,"v{} = pf_report<D>(ctx, record, payload, r, hit, {}, {}, {});\nif (ctx.failed || hit.stop) return;",
                    i.result.unwrap(),val(0)?,val(1)?,words(2,n)?).unwrap();
            }
            RayOp::Handle | RayOp::VectorLoad { .. } => unreachable!(),
        }
        Ok(true)
    })?;
    s.push_str("}\n");
    Ok(())
}
