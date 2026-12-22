//! Keep ordinary Metal rasterization (including early depth and ROGs), but
//! choose physical indices per primitive. D3D forwards the original values
//! to the PS even when rasterization uses slice or viewport zero.
use super::super::{
    bindings::Plan,
    graphics::{varying, Semantic},
    invalid,
    ir::Shader,
    Result,
};
use super::{check_repeatable, codegen, REGISTER_MSL};
use std::fmt::Write;

pub(in crate::native_dxil) fn vertex(
    mut s: String,
    ir: &Shader,
    plan: &Plan,
    entry: &str,
) -> Result<String> {
    check_repeatable(ir, plan)?;
    let g = ir
        .graphics
        .as_ref()
        .ok_or_else(|| invalid("missing vertex signature"))?;
    let heaps = codegen::HeapArgs::new(plan);
    s.push_str(REGISTER_MSL);
    codegen::vertex(&mut s, ir, plan, &heaps, true)?;
    s.push_str(include_str!("ordered.metal"));
    s.push_str("struct PFOrderedOut {\n");
    for f in &g.outputs {
        s.push_str(&f.declaration(false)?);
    }
    let mut assign = String::new();
    let mut routed = false;
    let mut viewport = false;
    for f in &g.outputs {
        let member = f.member();
        let row = f.register;
        let lanes = codegen::lanes(f.mask);
        if matches!(f.semantic, Semantic::Layer | Semantic::Viewport) {
            routed = true;
            writeln!(
                s,
                "  uint raw_{member} [[user({})]];",
                varying(&f.name, f.index)?
            )
            .unwrap();
            writeln!(assign, "  o.raw_{member} = head.row[{row}].{lanes};").unwrap();
            if f.semantic == Semantic::Layer {
                // With one live layer this is identically zero even if
                // individual vertices disagree in the native draw.
                writeln!(
                    assign,
                    "  o.{member} = o.raw_{member} < d.layers ? o.raw_{member} : 0u;"
                )
                .unwrap();
            } else {
                viewport = true;
                writeln!(
                    assign,
                    "  uint view = o.raw_{member} < 16u ? o.raw_{member} : 0u;
  o.{member} = view < d.views ? view : 0u;"
                )
                .unwrap();
            }
        } else if f.semantic == Semantic::Position {
            writeln!(
                assign,
                "  uint4 pf_pos = own.row[{row}].{lanes};
  o.{member} = as_type<decltype(o.{member})>(select(pf_pos, uint4(0x7fc00000u), (pf_pos & 0x7fffffffu) == 0x7f800000u));"
            )
            .unwrap();
        } else {
            writeln!(
                assign,
                "  o.{member} = as_type<decltype(o.{member})>(own.row[{row}].{lanes});"
            )
            .unwrap();
        }
    }
    if !routed {
        return Err(invalid(
            "ordered routing requires a layer or viewport output",
        ));
    }
    if viewport {
        let pos = g
            .outputs
            .iter()
            .find(|f| f.semantic == Semantic::Position)
            .ok_or_else(|| invalid("missing vertex position"))?;
        // An unbound viewport within the D3D array is disabled. Clip the
        // entire triangle before depth, sample coverage or any PS effects.
        writeln!(
            assign,
            "  if (view >= d.views) o.{} = float4(2, 2, 0, 1);",
            pos.member()
        )
        .unwrap();
    }
    let (root_arg, root) = if ir.resources.is_empty() {
        ("", "nullptr")
    } else {
        (", constant uint* root [[buffer(2)]]", "root")
    };
    let args = &heaps.entry;
    let pass = &heaps.pass;
    writeln!(
        s,
        r#"  uint primitive_base [[user(pf_ordered_primitive_base)]];
}};
[[host_name("{entry}")]]
vertex PFOrderedOut pf_ordered_vs(uint v [[vertex_id]], uint i [[instance_id]],
        uint base [[base_vertex]], uint first [[base_instance]],
        constant PFOrderedDraw& d [[buffer(5)]]{root_arg}{args}) {{
  PFOrderedIDs id = pf_ordered_ids(d, v, i, base, first);
  PFRegisters head = pf_run_vertex({root}{pass}, d.ia, id.leading, id.instance, id.base, id.first);
  PFRegisters own = head;
  if (id.current != id.leading)
    own = pf_run_vertex({root}{pass}, d.ia, id.current, id.instance, id.base, id.first);
  PFOrderedOut o;
{assign}  o.primitive_base = d.split ? v / 3u : 0u;
  return o;
}}"#
    )
    .unwrap();
    Ok(s)
}
