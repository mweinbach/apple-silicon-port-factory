//! Wave calls observe the lanes active at this instruction, including loop
//! iteration and branch participation. Keep them in place in SSA. Hoisting,
//! commoning across masks or mixing iterations in a selector is unsound.
use super::{dxbc::ProgramKind, emit::value, invalid, ir::*, unsupported, Result};
use std::fmt::Write;

mod admission;
mod leader;
mod partition;
mod quad;
pub use admission::ComputeWaveRequirement;
pub(super) use admission::{check_module, entry, Context, FEATURE, SHADER_FLAG};
pub(super) use leader::leader_input;
pub(super) use quad::{check_layout, compute_entry_ids, compute_ids, compute_parameters};

pub(super) fn is_opcode(op: u32) -> bool {
    matches!(op, 110..=123 | 135..=136 | 165..=167 | 221..=222)
}

pub(super) fn uses_quad_remap(ir: &Shader) -> bool {
    quad::remap(ir)
}

pub(super) fn is_compute(ir: &Shader) -> bool {
    ir.wave
        .profile
        .is_some_and(|p| p.kind == ProgramKind::Compute)
}

fn group_stage(kind: ProgramKind) -> bool {
    matches!(
        kind,
        ProgramKind::Compute | ProgramKind::Mesh | ProgramKind::Amplification
    )
}

/// The same width that ComputeWaveRequirement checks on the final pipeline.
pub(super) fn group_width(ir: &Shader) -> Option<u32> {
    ir.wave
        .profile
        .filter(|p| group_stage(p.kind))
        .map(|_| admission::WIDTH)
}

/// Uniform across one *converged* group invocation, independently of the
/// input value. The barrier fixed point still taints results in divergent
/// blocks and phis reached through varying edges. The final PSO admission
/// check fixes the hardware width. Neither the logical coordinate mapping
/// nor partial occupancy changes ceil(group_threads / width).
pub(super) fn group_uniform(ir: &Shader, i: &Inst) -> bool {
    let Op::Dx { opcode, .. } = i.op else {
        return false;
    };
    if !ir.wave.profile.is_some_and(|p| group_stage(p.kind)) {
        return false;
    }
    match opcode {
        112 => true, // Width is the same in every wave, even the tail.
        113..=116 | 118..=120 | 135 => ir
            .threads
            .into_iter()
            .try_fold(1u32, u32::checked_mul)
            .is_some_and(|n| (1..=admission::WIDTH).contains(&n)),
        _ => false,
    }
}

fn calls(ir: &Shader) -> impl Iterator<Item = (&Inst, u32)> {
    ir.blocks
        .iter()
        .flat_map(|b| &b.code)
        .filter_map(|i| match i.op {
            Op::Dx { opcode, .. } if is_opcode(opcode) => Some((i, opcode)),
            _ => None,
        })
}

pub(super) fn call_site(block: &Block) -> Option<Location> {
    block
        .code
        .iter()
        .find(|i| matches!(i.op, Op::Dx { opcode, .. } if is_opcode(opcode)))
        .map(|i| i.loc)
}

pub(super) fn unstructured(loc: Location) -> super::Error {
    unsupported("wave or quad operation needs structured control flow").at(loc)
}

/// Append to an entry parameter list after its first argument. Never derive
/// the wave lane from the dispatch or flattened threadgroup coordinates.
pub(super) fn parameters(ir: &Shader) -> &'static str {
    if quad::uses_native(ir) && quad::remap(ir) {
        ", uint pf_lane [[thread_index_in_simdgroup]], uint pf_width [[threads_per_simdgroup]], uint pf_q_lane [[thread_index_in_quadgroup]]"
    } else if calls(ir).any(|(_, op)| op != 221) {
        ", uint pf_lane [[thread_index_in_simdgroup]], uint pf_width [[threads_per_simdgroup]]"
    } else {
        ""
    }
}

fn overload(ir: &Shader, i: &Inst) -> Result<(Ty, &'static str)> {
    let t = ir.ty(*i
        .args
        .first()
        .ok_or_else(|| invalid("missing wave operand"))?)?;
    Ok((
        t,
        match t {
            BOOL => "i1",
            UINT => "i32",
            FLOAT => "f32",
            _ => return Err(unsupported(format!("wave operand {t:?}"))),
        },
    ))
}

fn immediate(ir: &Shader, id: Id, max: u32, what: &str) -> Result<u32> {
    let v = ir.uint(id).map_err(|e| e.at(what))?;
    if v > max {
        return Err(invalid(format!("{what} {v} outside 0..={max}")));
    }
    Ok(v)
}

pub(super) fn check(
    ir: &Shader,
    i: &Inst,
    op: u32,
    signature: impl Fn(&str, Ty, &[Ty]) -> Result<()>,
) -> Result<()> {
    let profile = ir
        .wave
        .profile
        .ok_or_else(|| unsupported("missing wave stage context"))?;
    if matches!(profile.kind, ProgramKind::Mesh | ProgramKind::Amplification) && profile.minor < 5 {
        return Err(invalid("mesh and amplification waves require SM 6.5"));
    }
    if !group_stage(profile.kind) && profile.kind != ProgramKind::Pixel {
        return Err(unsupported(format!(
            "wave semantics for {:?}",
            profile.kind
        )));
    }
    let a = &i.args;
    match op {
        110 => signature("waveIsFirstLane", BOOL, &[])?,
        111 => signature("waveGetLaneIndex", UINT, &[])?,
        112 => signature("waveGetLaneCount", UINT, &[])?,
        113 => signature("waveAnyTrue", BOOL, &[BOOL])?,
        114 => signature("waveAllTrue", BOOL, &[BOOL])?,
        116 => signature("waveActiveBallot", Ty::Mask, &[BOOL])?,
        135 => signature("waveAllOp", UINT, &[BOOL])?,
        136 => signature("wavePrefixOp", UINT, &[BOOL])?,
        115 | 117 | 118 => {
            let (t, suffix) = overload(ir, i)?;
            match op {
                115 => {
                    signature(&format!("waveActiveAllEqual.{suffix}"), BOOL, &[t])?;
                    if t == FLOAT {
                        return Err(unsupported(
                            "floating wave equality for signed zero and NaN",
                        ));
                    }
                }
                117 => signature(&format!("waveReadLaneAt.{suffix}"), t, &[t, UINT])?,
                _ => signature(&format!("waveReadLaneFirst.{suffix}"), t, &[t])?,
            }
        }
        119 | 121 => {
            let (t, suffix) = overload(ir, i)?;
            let family = if op == 119 {
                "waveActiveOp"
            } else {
                "wavePrefixOp"
            };
            signature(&format!("{family}.{suffix}"), t, &[t, BYTE, BYTE])?;
            immediate(
                ir,
                a[1],
                if op == 119 { 3 } else { 1 },
                "wave arithmetic kind",
            )?;
            let sign = immediate(ir, a[2], 1, "wave signedness")?;
            if t == BOOL || (t == FLOAT && sign != 0) {
                return Err(invalid("invalid wave arithmetic type or signedness"));
            }
        }
        120 => {
            let (t, _) = overload(ir, i)?;
            if t != UINT {
                return Err(invalid("wave bit operation needs an integer"));
            }
            signature("waveActiveBit.i32", UINT, &[UINT, BYTE])?;
            immediate(ir, a[1], 2, "wave bit kind")?;
        }
        221 => {
            if profile.kind != ProgramKind::Pixel || profile.minor < 6 {
                return Err(invalid(
                    "IsHelperLane needs a pixel shader of SM 6.6 or newer",
                ));
            }
            signature("isHelperLane.i1", BOOL, &[])?;
        }
        122 | 123 | 222 => quad::check(ir, i, op, profile, signature)?,
        165..=167 => {
            if profile.minor < 5 {
                return Err(invalid("partitioned wave operations require SM 6.5"));
            }
            partition::check(ir, i, op, signature)?;
        }
        _ => return Err(unsupported("wave or quad intrinsic")),
    }
    for &v in a {
        ir.defined(v)?;
    }
    Ok(())
}

// Shuffle bit patterns. Metal excludes bool from the shuffle overloads.
fn read_bits(t: Ty, x: &str) -> String {
    match t {
        BOOL => format!("uint({x})"),
        FLOAT => format!("as_type<uint>({x})"),
        _ => x.into(),
    }
}

fn from_bits(t: Ty, x: String) -> String {
    match t {
        BOOL => format!("bool({x})"),
        FLOAT => format!("as_type<float>({x})"),
        _ => x,
    }
}

// simd_vote represents at most 64 lanes. Metal leaves high bits outside the
// actual SIMD width unspecified. Always clear them, also in fragment stages
// where a compute PSO's execution-width check is unavailable.
fn mask(vote: &str) -> String {
    format!("(ulong({vote}) & (~0ul >> (64u - pf_width)))")
}

fn words(bits: &str) -> String {
    format!("uint4(uint({bits}), uint({bits} >> 32), 0u, 0u)")
}

// DXIL min/max ignore NaNs if a number is present. Reduce sortable unsigned
// keys so -0 sorts before +0, infinities survive and NaN is outside the
// numeric range. In an all-NaN wave the sentinel decodes to a NaN.
fn float_extreme(s: &mut String, x: &str, min: bool) -> String {
    let (f, nan) = if min {
        ("simd_min", "~0u")
    } else {
        ("simd_max", "0u")
    };
    writeln!(s, "    uint bits = as_type<uint>({x});").unwrap();
    s.push_str("    uint key = bits ^ ((bits >> 31) != 0u ? ~0u : 0x80000000u);\n");
    writeln!(
        s,
        "    uint best = {f}((bits & 0x7fffffffu) > 0x7f800000u ? {nan} : key);"
    )
    .unwrap();
    "as_type<float>(best ^ ((best >> 31) != 0u ? 0x80000000u : ~0u))".into()
}

// Elect the same lane that supplies WaveReadLaneFirst under the current
// mask. On M3 Ultra, simd_is_first() can skip a leader-only texture read
// after lane zero exits, even though the broadcast correctly reads lane one.
const FIRST_LANE: &str = "(pf_lane == simd_broadcast_first(pf_lane))";

pub(super) fn emit(s: &mut String, ir: &Shader, i: &Inst, op: u32) -> Result<()> {
    let id = i
        .result
        .ok_or_else(|| invalid("wave operation without a result"))?;
    let t = ir.ty(id)?;
    let a = &i.args;
    let v = |j: usize| value(ir, a[j]);
    // Default DXIL excludes helper lanes at each wave site, including
    // those demoted by an earlier discard. The first-lane query is false
    // on helpers. Other collective results there are undefined. Keep lane
    // queries and quad operations available to all participating helpers.
    let masked = ir
        .wave
        .profile
        .is_some_and(|p| p.kind == ProgramKind::Pixel)
        && !matches!(op, 111 | 112 | 122 | 123 | 221 | 222);
    let guard = if masked {
        writeln!(s, "  v{id} = {}(0);", super::emit::msl_type(t)?).unwrap();
        "if (!simd_is_helper_thread()) "
    } else {
        ""
    };
    writeln!(s, "  {guard}{{ // {} wave", i.loc).unwrap();
    let expr = match op {
        110 => FIRST_LANE.into(),
        111 => "pf_lane".into(),
        112 => "pf_width".into(),
        113 => format!("simd_any({})", v(0)?),
        114 => format!("simd_all({})", v(0)?),
        115 => {
            let x = read_bits(ir.ty(a[0])?, &v(0)?);
            format!("simd_all({x} == simd_broadcast_first({x}))")
        }
        116 => {
            writeln!(
                s,
                "    ulong bits = {};",
                mask(&format!("simd_ballot({})", v(0)?))
            )
            .unwrap();
            words("bits")
        }
        117 => {
            // DXIL leaves reads outside the active set undefined. Give Metal
            // an active source even when this lane's result will be discarded.
            writeln!(s, "    uint src = {};", v(1)?).unwrap();
            s.push_str("    ulong active = ulong(simd_active_threads_mask());\n    if (src >= pf_width || (active & (1ul << (src & 63u))) == 0ul) src = pf_lane;\n");
            from_bits(
                t,
                format!("simd_shuffle({}, ushort(src))", read_bits(t, &v(0)?)),
            )
        }
        118 => from_bits(t, format!("simd_broadcast_first({})", read_bits(t, &v(0)?))),
        119 | 121 => {
            // Two's-complement add and multiply wrap modulo 2^32 regardless
            // of signedness. Interpret signed bits only for comparisons.
            let kind = ir.uint(a[1])? as usize;
            let f = if op == 119 {
                ["simd_sum", "simd_product", "simd_min", "simd_max"][kind]
            } else {
                ["simd_prefix_exclusive_sum", "simd_prefix_exclusive_product"][kind]
            };
            if op == 121 && kind == 0 && t == FLOAT {
                // Metal can use -0 as its additive identity. DXIL's empty
                // prefix is 0. Run the collective before selecting by lane.
                writeln!(s, "    float sum = {f}({});", v(0)?).unwrap();
                format!("({FIRST_LANE} ? 0.0f : sum)")
            } else if kind >= 2 && t == FLOAT {
                float_extreme(s, &v(0)?, kind == 2)
            } else if kind >= 2 && ir.uint(a[2])? == 0 {
                format!("as_type<uint>({f}(as_type<int>({})))", v(0)?)
            } else {
                format!("{f}({})", v(0)?)
            }
        }
        120 => {
            let f = ["simd_and", "simd_or", "simd_xor"][ir.uint(a[1])? as usize];
            format!("{f}({})", v(0)?)
        }
        135 => format!("simd_sum(uint({}))", v(0)?),
        136 => format!("simd_prefix_exclusive_sum(uint({}))", v(0)?),
        221 => "simd_is_helper_thread()".into(),
        122 | 123 | 222 => quad::expression(s, ir, i, op)?,
        165..=167 => partition::expression(s, ir, i, op)?,
        _ => return Err(unsupported("wave emission")),
    };
    writeln!(s, "    v{id} = {expr};\n  }}").unwrap();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // The stage owners provide the entry metadata, group dimensions, wrapper
    // and final PSO check. Exercise the shared contract in isolation, including
    // a lane-index-only shader that can observe the SM 6.6 quad ordering.
    #[test]
    fn mesh_and_amplification_wave_hooks() {
        for kind in [ProgramKind::Mesh, ProgramKind::Amplification] {
            let mut ir = Shader::default();
            ir.wave.profile = Some(super::super::dxbc::ProgramInfo {
                kind,
                major: 6,
                minor: 6,
                dxil_version: 0x106,
            });
            ir.threads = [8, 4, 1];
            ir.blocks.push(Block::default());
            ir.blocks[0].code.push(Inst {
                loc: Location {
                    block: 0,
                    instruction: 0,
                },
                result: Some(0),
                op: Op::Dx {
                    opcode: 111,
                    callee: 1,
                },
                args: vec![],
            });
            let i = &ir.blocks[0].code[0];
            check(&ir, i, 111, |name, ret, args| {
                assert_eq!(name, "waveGetLaneIndex");
                assert_eq!(ret, UINT);
                assert!(args.is_empty());
                Ok(())
            })
            .unwrap();
            assert!(check(&ir, i, 221, |_, _, _| Ok(())).is_err());
            check_layout(&ir).unwrap();
            assert!(parameters(&ir).contains("thread_index_in_simdgroup"));
            assert!(compute_parameters(&ir).contains("simdgroup_index_in_threadgroup"));
            let mut ids = String::new();
            compute_ids(&mut ids, &ir).unwrap();
            assert!(ids.contains("pf_q_lane") && ids.contains("uint local_index"));
            ir.threads = [6, 2, 1];
            assert!(check_layout(&ir).unwrap_err().is_unsupported());
        }
    }
}
