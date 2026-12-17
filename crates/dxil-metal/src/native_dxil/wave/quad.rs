//! DXIL groups four consecutive wave lanes into a quad. SM 6.6 adds a
//! spatial mapping for group stages. Assign the *logical* invocation coordinates
//! at entry, so every ID, memory access and branch observes the same mapping.
//! Merely shuffling row-major neighbors can cross a Metal SIMD boundary.
use super::super::dxbc::ProgramInfo;
use super::*;

fn is_quad(op: u32) -> bool {
    matches!(op, 122 | 123 | 222)
}

pub(super) fn uses_native(ir: &Shader) -> bool {
    // Pixel quads are rasterizer-defined. For a partial group wave only
    // quad-only shaders are admitted, so Metal can assign the quad indices.
    ir.wave
        .profile
        .is_some_and(|p| p.kind == ProgramKind::Pixel)
        || ir.threads.iter().product::<u32>() % admission::WIDTH != 0
}

fn spatial(ir: &Shader) -> bool {
    let [x, y, _] = ir.threads;
    ir.wave.profile.is_some_and(|p| p.minor >= 6) && x % 2 == 0 && y % 2 == 0
}

fn has_layout(ir: &Shader) -> bool {
    let [x, y, z] = ir.threads;
    (y == 1 && z == 1 && x % 4 == 0) || spatial(ir)
}

// SM 6.6 exposes quad ordering through lane indices even when a shader
// implements a neighbor read using WaveReadLaneAt instead of a Quad* call.
pub(super) fn remap(ir: &Shader) -> bool {
    calls(ir).any(|(_, op)| is_quad(op))
        || (ir
            .wave
            .profile
            .is_some_and(|p| group_stage(p.kind) && p.minor >= 6)
            && has_layout(ir)
            && calls(ir).next().is_some())
}

pub(in super::super) fn check_layout(ir: &Shader) -> Result<()> {
    let Some(profile) = ir.wave.profile else {
        return Ok(());
    };
    if profile.kind == ProgramKind::Pixel || !remap(ir) {
        return Ok(());
    }
    if !group_stage(profile.kind) {
        return Err(unsupported("quad layout outside group or pixel stages"));
    }
    let [x, y, z] = ir.threads;
    if x * y * z % 4 != 0 || (profile.minor >= 6 && !has_layout(ir)) {
        return Err(unsupported(format!(
            "unproven {:?} quad layout {:?}",
            profile.kind, ir.threads
        )));
    }
    if uses_native(ir) && calls(ir).any(|(_, op)| op != 112 && !is_quad(op)) {
        return Err(unsupported(
            "observable wave and quad ordering needs complete SIMD groups",
        ));
    }
    Ok(())
}

pub(super) fn check(
    ir: &Shader,
    i: &Inst,
    op: u32,
    profile: ProgramInfo,
    signature: impl Fn(&str, Ty, &[Ty]) -> Result<()>,
) -> Result<()> {
    if op == 222 {
        if profile.minor < 7 {
            return Err(invalid("QuadVote requires SM 6.7"));
        }
        signature("quadVote.i1", BOOL, &[BOOL, BYTE])?;
        immediate(ir, i.args[1], 1, "quad vote kind")?;
    } else {
        let (t, suffix) = overload(ir, i)?;
        if op == 122 {
            signature(&format!("quadReadLaneAt.{suffix}"), t, &[t, UINT])?;
            if matches!(ir.value(i.args[1])?.data, Data::Bits(_) | Data::Zero) {
                immediate(ir, i.args[1], 3, "quad lane")?;
            }
        } else {
            signature(&format!("quadOp.{suffix}"), t, &[t, BYTE])?;
            immediate(ir, i.args[1], 2, "quad direction")?;
        }
    }
    Ok(())
}

pub(in super::super) fn compute_parameters(ir: &Shader) -> &'static str {
    if !remap(ir) {
        ", uint3 tid [[thread_position_in_grid]], uint3 local_id [[thread_position_in_threadgroup]], uint local_index [[thread_index_in_threadgroup]]"
    } else if uses_native(ir) {
        ", uint pf_quad [[quadgroup_index_in_threadgroup]]"
    } else {
        ", uint pf_simd [[simdgroup_index_in_threadgroup]]"
    }
}

pub(in super::super) fn compute_ids(s: &mut String, ir: &Shader) -> Result<()> {
    // Mesh and amplification wrappers have their own implicit uses.
    if !remap(ir) {
        return Ok(());
    }
    emit_ids(s, ir, true, true, true)
}

pub(in super::super) fn compute_entry_ids(
    s: &mut String,
    ir: &Shader,
    mut grid: bool,
    mut index: bool,
) -> Result<()> {
    if !remap(ir) {
        return Ok(());
    }
    let mut local = false;
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        match i.op {
            Op::Dx { opcode: 93, .. } => grid = true,
            Op::Dx { opcode: 95, .. } => local = true,
            Op::Dx { opcode: 96, .. } => index = true,
            _ => {}
        }
    }
    emit_ids(s, ir, grid, local, index)
}

fn emit_ids(s: &mut String, ir: &Shader, grid: bool, local: bool, index: bool) -> Result<()> {
    // Spatial quads derive the index from XYZ; linear quads do the reverse.
    let xyz = local || grid || (index && spatial(ir));
    let linear = index || (xyz && !spatial(ir));
    let [x, y, z] = ir.threads;
    if !uses_native(ir) {
        // Every SIMD group is full. This is a bijection even if Metal changes
        // the assignment of thread_position_in_threadgroup to physical lanes.
        if xyz || linear {
            s.push_str("  uint pf_quad = (pf_simd * pf_width + pf_lane) >> 2;\n");
        }
        if xyz || linear || calls(ir).any(|(_, op)| matches!(op, 122 | 123)) {
            s.push_str("  uint pf_q_lane = pf_lane & 3u;\n");
        }
    }
    if !xyz && !linear {
        return Ok(());
    }
    if spatial(ir) {
        let row = x / 2;
        let plane = row * (y / 2);
        writeln!(s,"  uint3 local_id = uint3((pf_quad % {row}u) * 2u + (pf_q_lane & 1u), (pf_quad % {plane}u / {row}u) * 2u + (pf_q_lane >> 1), pf_quad / {plane}u);").unwrap();
        if linear {
            writeln!(
                s,
                "  uint local_index = local_id.x + {x}u * (local_id.y + {y}u * local_id.z);"
            )
            .unwrap();
        }
    } else {
        // SM 6.0-6.5 does not prescribe spatial adjacency. A linear order
        // is valid there, as well as for SM 6.6 one-dimensional quads.
        s.push_str("  uint local_index = pf_quad * 4u + pf_q_lane;\n");
        if xyz {
            writeln!(s,"  uint3 local_id = uint3(local_index % {x}u, local_index / {x}u % {y}u, local_index / {}u);", x*y).unwrap();
        }
    }
    if grid {
        writeln!(
            s,
            "  uint3 tid = group * uint3({x}u, {y}u, {z}u) + local_id;"
        )
        .unwrap();
    }
    Ok(())
}

pub(super) fn expression(s: &mut String, ir: &Shader, i: &Inst, op: u32) -> Result<String> {
    let x = value(ir, i.args[0])?;
    let native = uses_native(ir);
    if op == 222 {
        let all = ir.uint(i.args[1])? == 1;
        let vote = if all { format!("!({x})") } else { x };
        let any = if native {
            format!("quad_any({vote})")
        } else {
            format!("((ulong(simd_ballot({vote})) >> (pf_lane & ~3u)) & 15ul) != 0ul")
        };
        return Ok(if all { format!("!({any})") } else { any });
    }
    let target = if op == 122 {
        value(ir, i.args[1])?
    } else {
        format!("pf_q_lane ^ {}u", ir.uint(i.args[1])? + 1)
    };
    writeln!(s, "    uint src = {target};").unwrap();
    if native {
        s.push_str("    uint active = ushort(quad_active_threads_mask());\n");
    } else {
        s.push_str(
            "    uint active = uint(ulong(simd_active_threads_mask()) >> (pf_lane & ~3u));\n",
        );
    }
    s.push_str("    if (src >= 4u || (active & (1u << (src & 3u))) == 0u) src = pf_q_lane;\n");
    let t = ir.ty(i.args[0])?;
    let bits = read_bits(t, &x);
    let shuffled = if native {
        format!("quad_shuffle({bits}, ushort(src))")
    } else {
        format!("simd_shuffle({bits}, ushort((pf_lane & ~3u) | src))")
    };
    Ok(from_bits(t, shuffled))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remapped_ids_follow_source_and_injected_consumers() {
        for spatial in [false, true] {
            for mask in 0..32 {
                let mut ir = Shader::default();
                ir.wave.profile = Some(ProgramInfo {
                    kind: ProgramKind::Compute,
                    major: 6,
                    minor: 6,
                    dxil_version: 0x106,
                });
                ir.threads = if spatial { [8, 4, 1] } else { [32, 1, 1] };
                let mut block = Block::default();
                for (bit, opcode) in [(0, 123), (1, 93), (2, 95), (4, 96)] {
                    if bit != 0 && mask & bit == 0 {
                        continue;
                    }
                    block.code.push(Inst {
                        loc: Location {
                            block: 0,
                            instruction: block.code.len(),
                        },
                        result: None,
                        op: Op::Dx { opcode, callee: 1 },
                        args: vec![],
                    });
                }
                ir.blocks.push(block);
                let mut s = String::new();
                compute_entry_ids(&mut s, &ir, mask & 8 != 0, mask & 16 != 0).unwrap();
                let grid = mask & 9 != 0;
                let local = grid || mask & 2 != 0;
                let index = mask & 20 != 0;
                assert_eq!(s.contains("uint3 tid ="), grid);
                assert_eq!(s.contains("uint3 local_id ="), local || (index && spatial));
                assert_eq!(
                    s.contains("uint local_index ="),
                    index || (local && !spatial)
                );
                assert_eq!(s.contains("uint pf_quad ="), index || local);
                assert!(s.contains("uint pf_q_lane ="));
                ir.blocks[0].code[0].op = Op::Dx {
                    opcode: 111,
                    callee: 1,
                };
                s.clear();
                compute_entry_ids(&mut s, &ir, mask & 8 != 0, mask & 16 != 0).unwrap();
                assert_eq!(s.contains("uint pf_q_lane ="), index || local);
            }
        }
    }
}
