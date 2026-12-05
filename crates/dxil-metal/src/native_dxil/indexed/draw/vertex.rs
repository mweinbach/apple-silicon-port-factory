//! A rasterizing vertex function cannot write a fault report (MSL 5.11).
//! Project its exact integer lookup trace into a mesh entry with no emitted
//! primitives. A rasterization-disabled vertex entry fails strict device
//! archive lookup on systems that can build and execute it directly.
use super::{invalid, Kind, Plan, Result, Shader, BAD_INDEX_VIEW, CHECK_THREADS, WORK_BYTES};
use crate::native_dxil::{cfg, emit as msl, graphics::Semantic, indexed, ir::*};
use std::fmt::Write;

/// Track exact integer values in the final verified SSA. One bit per
/// component, including only the words actually requested by a raw load.
/// Both entries see the same patched root and immutable input ranges.
/// No floating choices, undef, merge values, shared memory or wave results
/// can enter this proof. They can still contribute ordinary outputs.
fn exact(ir: &Shader, plan: &Plan, known: &[u8], i: &Inst, id: Id) -> u8 {
    if !matches!(
        ir.values[id].ty,
        BOOL | UINT | Ty::CBuffer(Scalar::U32) | Ty::Resource(Scalar::U32)
    ) {
        return 0;
    }
    let args = &i.args;
    let scalar = |v: Id| known[v] == 1;
    match i.op {
        Op::Binary { .. } | Op::Cast(0..=2) | Op::Compare { .. } | Op::Select => {
            u8::from(args.iter().copied().all(scalar))
        }
        Op::Extract(n) if n < 4 => (known[args[0]] >> n) & 1,
        // Filter loadInput further when walking the dependencies. Only
        // system IDs can be reconstructed from the effective arguments.
        Op::Dx {
            opcode: 4 | 256 | 257,
            ..
        } => 1,
        Op::Dx {
            opcode: op @ (59 | 68 | 139),
            ..
        } => {
            let Some(&row) = plan.handles.get(&args[0]) else {
                return 0;
            };
            let a = &plan.access[row];
            if a.root_index.is_some()
                || a.index_value.is_some_and(|v| !scalar(v as Id))
                || !scalar(args[1])
                || matches!(a.kind, Kind::Structured { .. }) && !scalar(args[2])
            {
                return 0;
            }
            if op == 139 {
                ir.bits(args[3]).unwrap_or(0) as u8 & 15
            } else {
                15
            }
        }
        _ => 0,
    }
}

pub(super) fn repeatable(ir: &Shader, plan: &Plan) -> bool {
    projection(ir, plan).is_some()
}

struct Projection {
    order: Vec<usize>,
    branch: Vec<bool>,
    needed: Vec<bool>,
    vertex_id: bool,
    instance_id: bool,
}

fn projection(ir: &Shader, plan: &Plan) -> Option<Projection> {
    let order = cfg::order(&ir.blocks).ok()?;
    if order.len() != ir.blocks.len() {
        return None;
    }
    let mut known: Vec<_> = ir
        .values
        .iter()
        .map(|v| {
            u8::from(matches!(v.ty, BOOL | UINT) && matches!(v.data, Data::Bits(_) | Data::Zero))
        })
        .collect();
    let mut checked = vec![false; order.len()];
    for &b in &order {
        for i in &ir.blocks[b].code {
            if let Some(id) = i.result {
                known[id] = exact(ir, plan, &known, i, id);
            }
            if let Some(a) = indexed::selection(plan, i) {
                if !a.index_value.is_some_and(|v| known[v as Id] == 1) {
                    return None;
                }
                checked[b] = true;
            }
        }
    }

    // Identify the first block that can affect the remaining lookup
    // sequence. Paths with no checks before the same join may diverge on
    // arbitrary shading calculations. Otherwise the branch must be exact.
    // An unseen successor in reverse order is a cycle, outside this proof.
    let end = ir.blocks.len();
    let mut next = vec![None; end];
    let mut branch = vec![false; end];
    let mut needed = vec![false; ir.values.len()];
    let (mut vertex_id, mut instance_id) = (false, false);
    for &b in order.iter().rev() {
        let exit = &ir.blocks[b].exit;
        let mut first = None;
        let mut differs = false;
        for target in exit.targets() {
            let n = next[target]?;
            differs |= *first.get_or_insert(n) != n;
        }
        if differs {
            let v = exit.operand()?;
            if known[v] != 1 {
                return None;
            }
            branch[b] = true;
            needed[v] = true;
        }
        // Every lookup is checked, even if its loaded value only affects
        // shading. Include actual loads only along a selector or control
        // dependency. Exact values have no phi, so all defs dominate uses.
        for i in ir.blocks[b].code.iter().rev() {
            if let Some(a) = indexed::selection(plan, i) {
                needed[a.index_value? as Id] = true;
            }
            if !i.result.is_some_and(|id| needed[id]) {
                continue;
            }
            match i.op {
                Op::Dx { opcode: 4, .. } => {
                    let (_, field, _) = ir.graphics.as_ref()?.field(ir, &i.args, true).ok()?;
                    match field.semantic {
                        Semantic::VertexId => vertex_id = true,
                        Semantic::InstanceId => instance_id = true,
                        _ => return None,
                    }
                }
                Op::Dx {
                    opcode: 59 | 68 | 139,
                    ..
                } => {
                    let a = &plan.access[plan.handles[&i.args[0]]];
                    if let Some(v) = a.index_value {
                        needed[v as Id] = true;
                    }
                    needed[i.args[1]] = true;
                    if matches!(a.kind, Kind::Structured { .. }) {
                        needed[i.args[2]] = true;
                    }
                }
                _ => i.args.iter().for_each(|&v| needed[v] = true),
            }
        }
        next[b] = Some(if checked[b] || differs {
            b
        } else {
            first.unwrap_or(end)
        });
    }
    Some(Projection {
        order,
        branch,
        needed,
        vertex_id,
        instance_id,
    })
}

impl Projection {
    fn trace(&self, s: &mut String, ir: &Shader, plan: &Plan) -> Result<()> {
        for b in &ir.blocks {
            for i in &b.code {
                if let Some(id) = i.result.filter(|&id| self.needed[id]) {
                    writeln!(s, "    {} v{id};", msl::msl_type(ir.values[id].ty)?).unwrap();
                }
            }
        }
        s.push_str("    uint block = 0u;\n");
        for &b in &self.order {
            let body = &ir.blocks[b];
            writeln!(s, "    if (block == {b}u) {{").unwrap();
            for i in &body.code {
                if let Some(a) = indexed::selection(plan, i) {
                    indexed::select(s, a, None)?;
                }
                if i.result.is_some_and(|id| self.needed[id]) {
                    msl::instruction(s, ir, plan, i)?;
                }
            }
            match &body.exit {
                Exit::Return => s.push_str("      return;\n"),
                Exit::Branch { cond, yes, no } if self.branch[b] => {
                    writeln!(
                        s,
                        "      block = {} ? {yes}u : {no}u;",
                        msl::value(ir, *cond)?
                    )
                    .unwrap();
                }
                Exit::Switch {
                    selector,
                    default,
                    cases,
                } if self.branch[b] => {
                    writeln!(s, "      switch ({}) {{", msl::value(ir, *selector)?).unwrap();
                    for (value, target) in cases {
                        writeln!(s, "        case {value}u: block = {target}u; break;").unwrap();
                    }
                    writeln!(s, "        default: block = {default}u; break;\n      }}").unwrap();
                }
                // Every successor has the same next lookup or decision.
                exit => writeln!(s, "      block = {}u;", exit.targets()[0]).unwrap(),
            }
            s.push_str("    }\n");
        }
        Ok(())
    }
}

/// One group per effective draw. Repeated indices may visit the same
/// immutable reads. If a system ID cannot affect any lookup, collapse
/// that axis, still accounting for zero work and strip restart.
pub(in crate::native_dxil) fn emit(
    s: &mut String,
    ir: &Shader,
    plan: &Plan,
    entry: &str,
) -> Result<()> {
    let p = projection(ir, plan).ok_or_else(|| invalid("unproved vertex lookup trace"))?;
    let check = super::vertex_mesh_check_name(entry);
    writeln!(
        s,
        r#"struct PFVertexWork {{
  constant uint* root;
  device const uint* args;
  device const uchar* indices;
  uint index_bytes, width, restart, reserved;
}};
static_assert(sizeof(PFVertexWork) == {WORK_BYTES}, "vertex work ABI");
struct PFCheckVertex {{ float4 position [[position]]; }};
[[host_name("{check}")]]
[[mesh]] void pf_vertex_check(mesh<PFCheckVertex, void, 3, 1, topology::triangle> out,
    constant PFVertexWork& work [[buffer(0)]], uint lane [[thread_index_in_threadgroup]]) {{
  if (lane == 0u) out.set_primitive_count(0u);
  constant uint* root = work.root;"#
    )
    .unwrap();
    super::prologue(s, plan)?;
    writeln!(s, r#"  device const uint* args = work.args;
  uint count = args[0], instances = args[1], width = work.width;
  if (count == 0u || instances == 0u) return;
  if ((ulong(args[2]) + count) * width > work.index_bytes) {{
    if (lane == 0u) atomic_fetch_or_explicit(pf_indexed->report, {BAD_INDEX_VIEW}u, memory_order_relaxed);
    return;
  }}
  uint pf_base_vertex = width == 0u ? args[2] : args[3];
  uint pf_base_instance = width == 0u ? args[3] : args[4];
  const auto check = [&](uint pf_vertex, uint pf_instance) {{"#).unwrap();
    p.trace(s, ir, plan)?;
    writeln!(
        s,
        r#"  }};
  const bool inspect_indices = work.restart != 0u || {};
  for (ulong i = lane; i < (inspect_indices ? count : 1u); i += {CHECK_THREADS}ul) {{
    uint v = uint(i);
    if (inspect_indices && width != 0u) {{
      ulong j = ulong(args[2]) + i;
      v = width == 2u ? uint(reinterpret_cast<device const ushort*>(work.indices)[j])
                      : reinterpret_cast<device const uint*>(work.indices)[j];
      if (work.restart != 0u && v == (width == 2u ? 0xffffu : 0xffffffffu)) continue;
    }}
    for (ulong k = 0; k < ({} ? instances : 1u); ++k)
      check(v + pf_base_vertex, uint(k) + pf_base_instance);
    if (!{}) return;
  }}
}}"#,
        p.vertex_id, p.instance_id, p.vertex_id
    )
    .unwrap();
    Ok(())
}
