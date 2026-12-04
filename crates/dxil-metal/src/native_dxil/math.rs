//! Scalar DXIL intrinsics shared by shader stages. Verify the declaration and
//! overload as well as the opcode. Never infer fused arithmetic from a name.
use super::{invalid, ir::*, Result};

pub(super) fn signature(op: u32) -> Option<(&'static str, Ty, &'static [Ty])> {
    Some(match op {
        6 | 7 | 12..=29 => ("unary.f32", FLOAT, &[FLOAT]),
        8..=11 => ("isSpecialFloat.f32", BOOL, &[FLOAT]),
        30 => ("unary.i32", UINT, &[UINT]),
        31..=34 => ("unaryBits.i32", UINT, &[UINT]),
        35 | 36 => ("binary.f32", FLOAT, &[FLOAT; 2]),
        37..=40 => ("binary.i32", UINT, &[UINT; 2]),
        46 => ("tertiary.f32", FLOAT, &[FLOAT; 3]),
        48 | 49 | 51 | 52 => ("tertiary.i32", UINT, &[UINT; 3]),
        53 => ("quaternary.i32", UINT, &[UINT; 4]),
        54 => ("dot2.f32", FLOAT, &[FLOAT; 4]),
        55 => ("dot3.f32", FLOAT, &[FLOAT; 6]),
        56 => ("dot4.f32", FLOAT, &[FLOAT; 8]),
        _ => return None,
    })
}

pub(super) const HELPERS: &str = r#"
// DXIL picks the non-NaN operand, and distinguishes the two zero ties.
inline float pf_max(float a, float b) { return isnan(b) || a >= b ? a : b; }
inline float pf_min(float a, float b) { return isnan(b) || a < b ? a : b; }
inline uint pf_first_hi(uint x) { return x == 0u ? ~0u : clz(x); }
inline uint pf_extract(uint width, uint offset, uint bits, bool sign) {
    width &= 31u;
    offset &= 31u;
    if (width == 0u) return 0u;
    width = min(width, 32u - offset);
    uint shift = 32u - width;
    uint aligned = (bits >> offset) << shift;
    return sign ? as_type<uint>(as_type<int>(aligned) >> shift) : (aligned >> shift);
}
inline uint pf_insert(uint width, uint offset, uint bits, uint base) {
    offset &= 31u;
    uint mask = ((1u << (width & 31u)) - 1u) << offset;
    return (base & ~mask) | ((bits << offset) & mask);
}
"#;

pub(super) fn expression(op: u32, args: &[String]) -> Result<String> {
    let x = &args[0];
    let unary = |name: &str| format!("{name}({x})");
    Ok(match op {
        6 => unary("fabs"),
        7 => format!("pf_min(1.0f, pf_max(0.0f, {x}))"),
        8..=11 => unary(["isnan", "isinf", "isfinite", "isnormal"][(op - 8) as usize]),
        12..=21 => unary(
            [
                "precise::cos",
                "precise::sin",
                "precise::tan",
                "precise::acos",
                "precise::asin",
                "precise::atan",
                "precise::cosh",
                "precise::sinh",
                "precise::tanh",
                "precise::exp2",
            ][(op - 12) as usize],
        ),
        22 => format!("(isfinite({x}) ? fract({x}) : ({x} - {x}))"),
        23..=29 => unary(
            [
                "precise::log2",
                "precise::sqrt",
                "precise::rsqrt",
                "rint",
                "floor",
                "ceil",
                "trunc",
            ][(op - 23) as usize],
        ),
        30 => unary("reverse_bits"),
        31 => unary("popcount"),
        32 => format!("({x} == 0u ? ~0u : ctz({x}))"),
        // DXIL counts leading bits. HLSL firstbithigh's LSB-based index
        // conversion, if requested, is a separate instruction in the input.
        33 => unary("pf_first_hi"),
        34 => format!("pf_first_hi(as_type<int>({x}) < 0 ? ~{x} : {x})"),
        35 | 36 => format!(
            "{}({x}, {})",
            if op == 35 { "pf_max" } else { "pf_min" },
            args[1]
        ),
        37 | 38 => format!(
            "as_type<uint>({}(as_type<int>({x}), as_type<int>({})))",
            if op == 37 { "max" } else { "min" },
            args[1]
        ),
        39 | 40 => format!("{}({x}, {})", if op == 39 { "max" } else { "min" }, args[1]),
        // Non-fused FMad also honors precise instructions. Integer low bits
        // are identical for signed and unsigned multiplication and addition.
        46 | 48 | 49 => format!("(({x} * {}) + {})", args[1], args[2]),
        51 | 52 => format!("pf_extract({x}, {}, {}, {})", args[1], args[2], op == 51),
        53 => format!("pf_insert({})", args.join(", ")),
        54..=56 => {
            let n = args.len() / 2;
            (0..n)
                .map(|i| format!("({} * {})", args[i], args[n + i]))
                .collect::<Vec<_>>()
                .join(" + ")
        }
        _ => return Err(invalid(format!("unverified math operation {op}"))),
    })
}
