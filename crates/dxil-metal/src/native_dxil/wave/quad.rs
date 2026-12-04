//! DXIL groups four consecutive wave lanes into a quad. SM 6.6 adds a
//! spatial mapping for compute. Assign the *logical* invocation coordinates
//! at entry, so every ID, memory access and branch observes the same mapping.
//! Merely shuffling row-major neighbors can cross a Metal SIMD boundary.
use super::super::dxbc::ProgramInfo;
use super::*;

fn is_quad(op: u32) -> bool {
    matches!(op, 122 | 123 | 222)
}

pub(super) fn used(ir: &Shader) -> bool {
    ir.blocks
        .iter()
        .flat_map(|b| &b.code)
        .any(|i| matches!(i.op, Op::Dx { opcode, .. } if is_quad(opcode)))
}

pub(super) fn uses_native(ir: &Shader) -> bool {
    // Pixel quads are rasterizer-defined. For a partial compute wave only
    // quad-only shaders are admitted, so Metal can assign the quad indices.
    ir.wave
        .profile
        .is_some_and(|p| p.kind == ProgramKind::Pixel)
        || ir.threads.iter().product::<u32>() % 32 != 0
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
    used(ir)
        || (ir.wave.profile.is_some_and(|p| p.minor >= 6) && has_layout(ir) && first(ir).is_some())
}

pub(in super::super) fn check_layout(ir: &Shader) -> Result<()> {
    let Some(profile) = ir.wave.profile else {
        return Ok(());
    };
    if profile.kind == ProgramKind::Pixel || !remap(ir) {
        return Ok(());
    }
    if profile.kind != ProgramKind::Compute {
        return Err(unsupported("quad layout outside compute or pixel"));
    }
    let [x, y, z] = ir.threads;
    if x * y * z % 4 != 0 || (profile.minor >= 6 && !has_layout(ir)) {
        return Err(unsupported(format!(
            "unproven compute quad layout {:?}",
            ir.threads
        )));
    }
    if uses_native(ir) && ir.blocks.iter().flat_map(|b| &b.code).any(|i|
        matches!(i.op, Op::Dx { opcode, .. } if is_opcode(opcode) && opcode != 112 && !is_quad(opcode))) {
        return Err(unsupported("observable wave and quad ordering needs complete SIMD groups"));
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
    if !remap(ir) {
        return Ok(());
    }

    let [x, y, z] = ir.threads;
    if !uses_native(ir) {
        // Every SIMD group is full. This is a bijection even if Metal changes
        // the assignment of thread_position_in_threadgroup to physical lanes.
        s.push_str("  uint pf_quad = (pf_simd * pf_width + pf_lane) >> 2;\n  uint pf_q_lane = pf_lane & 3u;\n");
    }
    if spatial(ir) {
        let row = x / 2;
        let plane = row * (y / 2);
        writeln!(s,"  uint3 local_id = uint3((pf_quad % {row}u) * 2u + (pf_q_lane & 1u), (pf_quad % {plane}u / {row}u) * 2u + (pf_q_lane >> 1), pf_quad / {plane}u);").unwrap();
        writeln!(
            s,
            "  uint local_index = local_id.x + {x}u * (local_id.y + {y}u * local_id.z);"
        )
        .unwrap();
    } else {
        // SM 6.0-6.5 does not prescribe spatial adjacency. A linear order
        // is valid there, as well as for SM 6.6 one-dimensional quads.
        s.push_str("  uint local_index = pf_quad * 4u + pf_q_lane;\n");
        writeln!(s,"  uint3 local_id = uint3(local_index % {x}u, local_index / {x}u % {y}u, local_index / {}u);", x*y).unwrap();
    }
    writeln!(
        s,
        "  uint3 tid = group * uint3({x}u, {y}u, {z}u) + local_id;"
    )
    .unwrap();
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
