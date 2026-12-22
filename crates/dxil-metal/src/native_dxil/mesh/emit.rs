//! DXIL writes individual scalars at arbitrary indices. Metal accepts a
//! complete vertex or primitive per call. Stage scalar words separately so
//! different lanes can populate one record without vector read-modify-write
//! races. The original CFG returns to a single cooperative export.
use super::super::{bindings::Plan, emit, invalid, ir::*, memory, unsupported, wave, Result};
use super::{Interface, Outputs};
use crate::{runtime::ARGUMENT_BUFFER_BIND_POINT, StageInfo};
use std::fmt::Write;

impl Outputs {
    fn declaration(&self, s: &mut String, name: &str) {
        writeln!(s, "struct {name} {{").unwrap();
        for f in &self.fields {
            let width = if f.row.width == 1 {
                String::new()
            } else {
                f.row.width.to_string()
            };
            writeln!(
                s,
                "  {}{width} {name}_{} [[{}]];",
                f.scalar(),
                f.offset,
                f.attribute
            )
            .unwrap();
        }
        s.push_str("};\n");
    }

    fn export(&self, s: &mut String, vertex: bool, stride: u32) {
        if self.fields.is_empty() {
            return;
        }
        let (name, data, count, method) = if vertex {
            ("PFVertex", "pf_v", "x", "set_vertex")
        } else {
            ("PFPrimitive", "pf_p", "y", "set_primitive")
        };
        writeln!(
            s,
            "  for (uint j = local_index; j < pf_counts.{count}; j += {stride}u) {{"
        )
        .unwrap();
        writeln!(s, "    {name} result;").unwrap();
        for f in &self.fields {
            for col in 0..f.row.width {
                let lane = if f.row.width == 1 {
                    String::new()
                } else {
                    format!("[{col}]")
                };
                let expr = format!("{data}[j * {}u + {}u]", self.words, f.offset + col);
                let value = if vertex && f.system == 1 {
                    format!("pf_pos_f32({expr})")
                } else {
                    match f.scalar() {
                        "bool" => format!("({expr} != 0u)"),
                        "uint" => expr,
                        t => format!("as_type<{t}>({expr})"),
                    }
                };
                writeln!(s, "    result.{name}_{}{lane} = {value};", f.offset).unwrap();
            }
        }
        writeln!(s, "    pf_out.{method}(j, result);\n  }}").unwrap();
    }
}

impl Interface {
    // The indexed mesh path excludes source threadgroup allocations.
    // Reserve its one extra word only if the original export fits with it.
    pub(in crate::native_dxil) fn fits_indexed_export(&self) -> bool {
        let StageInfo::Mesh {
            max_vertex_output_count: vertices,
            max_primitive_output_count: primitives,
            ..
        } = self.info else { return false };
        (self.vertex.words * vertices + self.primitive.words * primitives) * 4 + 12 <= 32768
    }

    pub(in crate::native_dxil) fn instruction(
        &self,
        s: &mut String,
        ir: &Shader,
        i: &Inst,
        op: u32,
        direct: bool,
        track_vertex_write: bool,
    ) -> Result<()> {
        let a = &i.args;
        let v = |n: usize| emit::value(ir, a[n]);
        if op == 173 {
            writeln!(s, "  pf_children = uint3({}, {}, {});", v(0)?, v(1)?, v(2)?).unwrap();
            return Ok(());
        }
        if op == 170 {
            // The shared pointer representation carries the byte offset.
            writeln!(s, "  v{} = 0u;", i.result.unwrap()).unwrap();
            return Ok(());
        }
        let StageInfo::Mesh {
            primitive_topology, ..
        } = self.info
        else {
            return Err(invalid("unverified amplification operation"));
        };
        match op {
            168 if direct && track_vertex_write => {
                writeln!(s, "  pf_prim_count = {};", v(1)?).unwrap()
            }
            168 if direct => writeln!(
                s,
                "  if (local_index == 0u) pf_out.set_primitive_count({});",
                v(1)?
            )
            .unwrap(),
            168 => writeln!(
                s,
                "  if (local_index == 0u) pf_counts = uint2({}, {});",
                v(0)?,
                v(1)?
            )
            .unwrap(),
            169 => {
                let n = primitive_topology + 1;
                for j in 0..n {
                    writeln!(
                        s,
                        "  pf_out.set_index({n}u * {} + {j}u, uchar({}));",
                        v(0)?,
                        v(1 + j as usize)?
                    )
                    .unwrap();
                }
            }
            171 if direct => {
                let (field, _) = self.vertex.element(ir.uint(a[0])?)?;
                write!(s, "  vertex_out.PFVertex_{}", field.offset).unwrap();
                if field.row.width > 1 {
                    write!(s, "[{}]", ir.uint(a[2])?).unwrap();
                }
                let val = v(3)?;
                let rhs = if field.system == 1 {
                    format!("pf_pos_f32(as_type<uint>({val}))")
                } else {
                    match field.scalar() {
                        "float" | "uint" => val,
                        t => format!("as_type<{t}>({val})"),
                    }
                };
                writeln!(s, " = {rhs};").unwrap();
                if track_vertex_write {
                    s.push_str("  pf_wrote_vertex = true;\n");
                }
            }
            171 | 172 => {
                let (outputs, data) = if op == 171 {
                    (&self.vertex, "pf_v")
                } else {
                    (&self.primitive, "pf_p")
                };
                let (field, _) = outputs.element(ir.uint(a[0])?)?;
                let offset = field.offset + ir.uint(a[2])?;
                writeln!(
                    s,
                    "  {data}[{} * {}u + {} * {}u + {offset}u] = as_type<uint>({});",
                    v(4)?,
                    outputs.words,
                    v(1)?,
                    field.row.width,
                    v(3)?
                )
                .unwrap();
            }
            _ => return Err(invalid("unverified mesh operation")),
        }
        Ok(())
    }

    fn parameters(&self, s: &mut String, ir: &Shader, plan: &Plan, lut_scope: &str) -> Result<()> {
        for parameter in super::super::arrays::parameters(plan) {
            writeln!(s, "  {parameter},").unwrap();
        }
        let align_root = plan.compat && !ir.resources.is_empty();
        if align_root {
            writeln!(
                s,
                "  constant ulong2* pf_root_raw [[buffer({ARGUMENT_BUFFER_BIND_POINT})]],"
            )
            .unwrap();
        } else if !ir.resources.is_empty() {
            writeln!(
                s,
                "  constant uint* root [[buffer({ARGUMENT_BUFFER_BIND_POINT})]],"
            )
            .unwrap();
        }
        writeln!(
            s,
            "  uint3 group [[threadgroup_position_in_grid]]{}{}) {{",
            wave::compute_parameters(ir),
            wave::parameters(ir)
        )
        .unwrap();
        if align_root {
            s.push_str("  constant uint* root = reinterpret_cast<constant uint*>(pf_root_raw);\n");
        }
        wave::compute_ids(s, ir)?;
        // Quad remapping can synthesize this local even for stages that
        // read only group-relative IDs.
        s.push_str("  (void)tid;\n");
        memory::declarations_in(s, ir, &plan.memory, Some(lut_scope));
        Ok(())
    }

    fn cooperative_body(&self, s: &mut String, ir: &Shader, plan: &Plan) -> Result<()> {
        self.cooperative_body_with(s, ir, plan, true)
    }

    fn cooperative_body_with(
        &self,
        s: &mut String,
        ir: &Shader,
        plan: &Plan,
        opening_barrier: bool,
    ) -> Result<()> {
        // Even when the DXIL CFG has multiple returns, both barriers sit in
        // uniform entry scope. Only the source operations run in the lambda.
        if opening_barrier {
            s.push_str("  threadgroup_barrier(mem_flags::mem_threadgroup);\n");
        }
        s.push_str("  [&]() __attribute__((always_inline)) {\n");
        emit::body_in_scope(s, ir, plan, "return;")?;
        s.push_str("  }();\n  threadgroup_barrier(mem_flags::mem_threadgroup);\n");
        Ok(())
    }

    fn object(&self, s: &mut String, ir: &Shader, plan: &Plan, entry: &str) -> Result<()> {
        let words = self.payload_words();
        let (_, dispatch) = self.dispatch(ir)?;
        let base = dispatch.args[3];
        let stride = ir.threads.iter().product::<u32>();
        let lut_scope = format!("o_{entry}");
        memory::constant_declarations(s, ir, &lut_scope);
        writeln!(s, "[[object]] void {entry}(object_data PFPayload& pf_payload [[payload]], metal::mesh_grid_properties pf_grid,").unwrap();
        self.parameters(s, ir, plan, &lut_scope)?;
        // The transfer copies whole records. Initialize padding and unused
        // elements so even a partially populated payload can be copied safely.
        let (clear, load) = if plan.memory.atomics.contains(&base) {
            (
                format!("atomic_store_explicit(&pf_mem{base}[j], 0u, memory_order_relaxed)"),
                format!("atomic_load_explicit(&pf_mem{base}[j], memory_order_relaxed)"),
            )
        } else {
            (format!("pf_mem{base}[j] = 0u"), format!("pf_mem{base}[j]"))
        };
        // Shared words can be transferred cooperatively. For a thread-local
        // payload DXIL takes every argument from the first invocation. Copy
        // its entire record, even if other lanes hold different values.
        let transfer = if ir.globals.contains_key(&base) {
            format!("for (uint j = local_index; j < {words}u; j += {stride}u)")
        } else {
            format!("if (local_index == 0u) for (uint j = 0u; j < {words}u; ++j)")
        };
        writeln!(s, "  uint3 pf_children;\n  {transfer} {clear};").unwrap();
        self.cooperative_body(s, ir, plan)?;
        writeln!(s, "  {transfer} pf_payload.words[j] = {load};").unwrap();
        s.push_str("  if (local_index == 0u) pf_grid.set_threadgroups_per_grid(pf_children);\n}\n");
        Ok(())
    }

    pub(in crate::native_dxil) fn emit(
        &self,
        s: &mut String,
        ir: &Shader,
        plan: &Plan,
        entry: &str,
    ) -> Result<()> {
        let words = self.payload_words();
        if words != 0 {
            writeln!(s, "struct PFPayload {{ uint words[{words}]; }};").unwrap();
        }
        let StageInfo::Mesh {
            max_vertex_output_count: vertices,
            max_primitive_output_count: primitives,
            primitive_topology,
            ..
        } = self.info
        else {
            return self.object(s, ir, plan, entry);
        };
        let stride = ir.threads.iter().product();
        let vertex_words = self.vertex.words * vertices;
        let primitive_words = self.primitive.words * primitives;
        let shared = ir
            .globals
            .values()
            .filter(|g| g.initial.is_none())
            .map(|g| g.words)
            .sum::<u32>();
        let guard = plan.indexed_draw().is_some();
        let staged_vertex_words = if plan.direct_mesh_export { 0 } else { vertex_words };
        if (shared + staged_vertex_words + primitive_words) * 4 + 8 + 4 * u32::from(guard) > 32768 {
            return Err(unsupported(
                "mesh output staging exceeds Metal threadgroup memory",
            ));
        }
        self.vertex.declaration(s, "PFVertex");
        let primitive = if self.primitive.fields.is_empty() {
            "void"
        } else {
            self.primitive.declaration(s, "PFPrimitive");
            "PFPrimitive"
        };
        let topology = if primitive_topology == 1 {
            "line"
        } else {
            "triangle"
        };
        let lut_scope = format!("m_{entry}");
        memory::constant_declarations(s, ir, &lut_scope);
        writeln!(s, "[[mesh]] void {entry}(metal::mesh<PFVertex, {primitive}, {vertices}, {primitives}, metal::topology::{topology}> pf_out,").unwrap();
        if words != 0 {
            s.push_str("  const object_data PFPayload& pf_payload [[payload]],\n");
        }
        self.parameters(s, ir, plan, &lut_scope)?;
        super::super::indexed::draw::prologue(s, plan)?;
        if plan.direct_mesh_export {
            if let Some((id, _)) = plan.memory.payload {
                writeln!(
                    s,
                    "  const object_data uint* pf_mem{id} = pf_payload.words;"
                )
                .unwrap();
            }
            if plan.compat_fast {
                s.push_str("  PFVertex vertex_out = {};\n  bool pf_wrote_vertex = false;\n  uint pf_prim_count = 0u;\n  [&]() __attribute__((always_inline)) {\n");
                emit::body_in_scope(s, ir, plan, "return;")?;
                if vertices == stride {
                    s.push_str("  }();\n  if (pf_wrote_vertex) pf_out.set_vertex(local_index, vertex_out);\n  if (local_index == 0u) pf_out.set_primitive_count(pf_prim_count);\n}\n");
                } else {
                    writeln!(s, "  }}();\n  if (pf_wrote_vertex && local_index < {vertices}u) pf_out.set_vertex(local_index, vertex_out);\n  if (local_index == 0u) pf_out.set_primitive_count(pf_prim_count);\n}}").unwrap();
                }
            } else {
                s.push_str("  PFVertex vertex_out;\n  [&]() __attribute__((always_inline)) {\n");
                emit::body_in_scope(s, ir, plan, "return;")?;
                s.push_str("  }();\n  pf_out.set_vertex(local_index, vertex_out);\n}\n");
            }
            return Ok(());
        }
        if guard {
            s.push_str("  threadgroup atomic_uint pf_bad_mesh;\n  if (local_index == 0u) atomic_store_explicit(&pf_bad_mesh, 0u, memory_order_relaxed);\n");
        }
        if let Some((id, _)) = plan.memory.payload {
            writeln!(
                s,
                "  const object_data uint* pf_mem{id} = pf_payload.words;"
            )
            .unwrap();
        }
        s.push_str(
            "  threadgroup uint2 pf_counts;\n  if (local_index == 0u) pf_counts = uint2(0u);\n",
        );
        let skip_zero = plan.compat_fast && !guard;
        for (name, words) in [("pf_v", vertex_words), ("pf_p", primitive_words)] {
            if words != 0 {
                if skip_zero {
                    writeln!(s, "  threadgroup uint {name}[{words}];").unwrap();
                } else {
                    // Unreferenced vertices and unused fields need not have been
                    // written by the source. Avoid reading indeterminate storage.
                    writeln!(s, "  threadgroup uint {name}[{words}];\n  for (uint j = local_index; j < {words}u; j += {stride}u) {name}[j] = 0u;").unwrap();
                }
            }
        }
        let opening_barrier = !(skip_zero && shared == 0);
        self.cooperative_body_with(s, ir, plan, opening_barrier)?;
        if guard {
            s.push_str("  if (atomic_load_explicit(&pf_bad_mesh, memory_order_relaxed) != 0u) {\n    if (local_index == 0u) pf_out.set_primitive_count(0u);\n    return;\n  }\n");
        }
        self.vertex.export(s, true, stride);
        self.primitive.export(s, false, stride);
        s.push_str("  if (local_index == 0u) pf_out.set_primitive_count(pf_counts.y);\n}\n");
        Ok(())
    }
}
