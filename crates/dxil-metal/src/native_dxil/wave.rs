//! Wave calls observe the lanes active at this instruction, including loop
//! iteration and branch participation. Keep them in place in SSA. Hoisting,
//! commoning across masks or dispatching blocks through a selector is unsound.
use super::{dxbc::ProgramKind, emit::value, invalid, ir::*, unsupported, Result};
use std::fmt::Write;

mod admission;
pub use admission::ComputeWaveRequirement;
pub(super) use admission::{check_module, entry, Context, FEATURE, SHADER_FLAG};

pub(super) fn is_opcode(op: u32) -> bool {
    matches!(op, 110..=123 | 135..=136 | 165..=167 | 221..=222)
}

fn first(ir: &Shader) -> Option<&Inst> {
    ir.blocks
        .iter()
        .flat_map(|b| &b.code)
        .find(|i| matches!(i.op, Op::Dx { opcode, .. } if is_opcode(opcode)))
}

pub(super) fn reject_selector(ir: &Shader) -> Result<()> {
    if let Some(i) = first(ir) {
        return Err(unsupported("wave or quad operation needs structured control flow").at(i.loc));
    }
    Ok(())
}

/// Append to an entry parameter list after its first argument. Never derive
/// the wave lane from the dispatch or flattened threadgroup coordinates.
pub(super) fn parameters(ir: &Shader) -> &'static str {
    if first(ir).is_some() {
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
    if profile.kind != ProgramKind::Compute {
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
            let kind = immediate(
                ir,
                a[1],
                if op == 119 { 3 } else { 1 },
                "wave arithmetic kind",
            )?;
            let sign = immediate(ir, a[2], 1, "wave signedness")?;
            if t == BOOL || (t == FLOAT && sign != 0) {
                return Err(invalid("invalid wave arithmetic type or signedness"));
            }
            if t == FLOAT && kind >= 2 {
                return Err(unsupported("floating wave extrema"));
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

pub(super) fn emit(s: &mut String, ir: &Shader, i: &Inst, op: u32) -> Result<()> {
    let id = i
        .result
        .ok_or_else(|| invalid("wave operation without a result"))?;
    let t = ir.ty(id)?;
    let a = &i.args;
    let v = |j: usize| value(ir, a[j]);
    writeln!(s, "  {{ // {} wave", i.loc).unwrap();
    let expr = match op {
        110 => "simd_is_first()".into(),
        111 => "pf_lane".into(),
        112 => "pf_width".into(),
        113 => format!("simd_any({})", v(0)?),
        114 => format!("simd_all({})", v(0)?),
        115 => {
            let x = read_bits(ir.ty(a[0])?, &v(0)?);
            format!("simd_all({x} == simd_broadcast_first({x}))")
        }
        // Metal leaves mask bits above the execution width unspecified.
        // Only the low word belongs to the admitted 32-lane target.
        116 => format!("uint4(uint(ulong(simd_ballot({}))), 0u, 0u, 0u)", v(0)?),
        117 => {
            // DXIL leaves reads outside the active set undefined. Give Metal
            // an active source even when this lane's result will be discarded.
            writeln!(s, "    uint src = {};", v(1)?).unwrap();
            s.push_str("    uint active = uint(ulong(simd_active_threads_mask()));\n    if (src >= pf_width || (active & (1u << (src & 31u))) == 0u) src = pf_lane;\n");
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
            if kind >= 2 && ir.uint(a[2])? == 0 {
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
        _ => return Err(unsupported("wave emission")),
    };
    writeln!(s, "    v{id} = {expr};\n  }}").unwrap();
    Ok(())
}
