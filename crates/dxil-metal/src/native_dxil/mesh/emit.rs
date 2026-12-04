//! DXIL writes individual scalars at arbitrary indices. Metal accepts a
//! complete vertex or primitive per call. Stage scalar words separately so
//! different lanes can populate one record without vector read-modify-write
//! races. The original CFG returns to a single cooperative export.
use super::super::{bindings::Plan, emit, invalid, ir::*, unsupported, Result};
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
                let value = match f.scalar() {
                    "bool" => format!("({expr} != 0u)"),
                    "uint" => expr,
                    t => format!("as_type<{t}>({expr})"),
                };
                writeln!(s, "    result.{name}_{}{lane} = {value};", f.offset).unwrap();
            }
        }
        writeln!(s, "    pf_out.{method}(j, result);\n  }}").unwrap();
    }
}

impl Interface {
    pub(in crate::native_dxil) fn instruction(
        &self,
        s: &mut String,
        ir: &Shader,
        i: &Inst,
        op: u32,
    ) -> Result<()> {
        let a = &i.args;
        let v = |n: usize| emit::value(ir, a[n]);
        let StageInfo::Mesh {
            primitive_topology, ..
        } = self.info
        else {
            return Err(unsupported("amplification payload"));
        };
        match op {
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

    pub(in crate::native_dxil) fn emit(
        &self,
        s: &mut String,
        ir: &Shader,
        plan: &Plan,
        entry: &str,
    ) -> Result<()> {
        let StageInfo::Mesh {
            max_vertex_output_count: vertices,
            max_primitive_output_count: primitives,
            primitive_topology,
            max_payload_size_in_bytes,
            ..
        } = self.info
        else {
            return Err(unsupported("amplification payload"));
        };
        if max_payload_size_in_bytes != 0 {
            return Err(unsupported("mesh payload"));
        }
        let stride = ir.threads.iter().product();
        let vertex_words = self.vertex.words * vertices;
        let primitive_words = self.primitive.words * primitives;
        if (vertex_words + primitive_words) * 4 + 8 > 32768 {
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
        writeln!(s, "[[mesh]] void {entry}(metal::mesh<PFVertex, {primitive}, {vertices}, {primitives}, metal::topology::{topology}> pf_out,").unwrap();
        if !ir.resources.is_empty() {
            writeln!(
                s,
                "  constant uint* root [[buffer({ARGUMENT_BUFFER_BIND_POINT})]],"
            )
            .unwrap();
        }
        s.push_str("  uint3 tid [[thread_position_in_grid]], uint3 group [[threadgroup_position_in_grid]],\n  uint3 local_id [[thread_position_in_threadgroup]], uint local_index [[thread_index_in_threadgroup]]) {\n");
        s.push_str(
            "  threadgroup uint2 pf_counts;\n  if (local_index == 0u) pf_counts = uint2(0u);\n",
        );
        for (name, words) in [("pf_v", vertex_words), ("pf_p", primitive_words)] {
            if words != 0 {
                // Unreferenced vertices and unused fields need not have been
                // written by the source. Avoid reading indeterminate storage.
                writeln!(s, "  threadgroup uint {name}[{words}];\n  for (uint j = local_index; j < {words}u; j += {stride}u) {name}[j] = 0u;").unwrap();
            }
        }
        s.push_str("  threadgroup_barrier(mem_flags::mem_threadgroup);\n  [&]() {\n");
        emit::body(s, ir, plan, "return;")?;
        s.push_str("  }();\n  threadgroup_barrier(mem_flags::mem_threadgroup);\n");
        self.vertex.export(s, true, stride);
        self.primitive.export(s, false, stride);
        s.push_str("  if (local_index == 0u) pf_out.set_primitive_count(pf_counts.y);\n}\n");
        Ok(())
    }
}
