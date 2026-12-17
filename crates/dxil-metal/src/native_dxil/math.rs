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
        130 => ("legacyF32ToF16", UINT, &[FLOAT]),
        131 => ("legacyF16ToF32", FLOAT, &[UINT]),
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HalfWiden {
    Integer,
    Finite,
    Carry,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Predicated {
    pub compact_ftou: bool,
    pub bounded_fraction: bool,
}

pub(super) fn append_helpers(
    out: &mut String,
    half_widen: HalfWiden,
    half_narrow: bool,
    predicated: Option<Predicated>,
) {
    out.push_str(MIN_MAX);
    if let Some(options) = predicated {
        out.push_str(if options.compact_ftou {
            include_str!("compact_ftou.metal")
        } else {
            PREDICATED_UNSIGNED
        });
        out.push_str(PREDICATED_SIGNED);
        out.push_str(if options.bounded_fraction {
            include_str!("bounded_fraction.metal")
        } else {
            PREDICATED_FRACTION
        });
    } else {
        out.push_str(CHECKED);
    }
    out.push_str(HALF_COMMENT);
    out.push_str(if half_narrow {
        BOUNDED_HALF
    } else {
        BEFORE_HALF
    });
    out.push_str(match half_widen {
        HalfWiden::Integer => INTEGER_HALF,
        HalfWiden::Finite => NATIVE_HALF,
        HalfWiden::Carry => CARRY_HALF,
    });
    out.push_str(AFTER_HALF);
}

const MIN_MAX: &str = r#"
// DXIL picks the non-NaN operand, and distinguishes the two zero ties.
inline float pf_max(float a, float b) { return isnan(b) || a >= b ? a : b; }
inline float pf_min(float a, float b) { return isnan(b) || a < b ? a : b; }
// Avoid out-of-range MSL float-to-int conversions. D3D clamps infinities
// and overflow, and converts a NaN to zero.
"#;

const CHECKED: &str = r#"inline uint pf_ftou(float x) {
    if (!(x > 0.0f)) return 0u;
    return x >= 4294967296.0f ? ~0u : uint(x);
}
inline uint pf_ftoi(float x) {
    if (isnan(x)) return 0u;
    if (x <= -2147483648.0f) return 0x80000000u;
    if (x >= 2147483648.0f) return 0x7fffffffu;
    return as_type<uint>(int(x));
}
"#;

const PREDICATED_UNSIGNED: &str = r#"// Both operands of select can execute. The cast or fract itself must
// see a valid input, even when its result will be discarded.
inline uint pf_ftou(float x) {
    bool high = x >= 4294967296.0f;
    float safe = select(0.0f, x, (x > 0.0f) & !high);
    return select(uint(safe), ~0u, high);
}
"#;

const PREDICATED_SIGNED: &str = r#"inline uint pf_ftoi(float x) {
    bool high = x >= 2147483648.0f;
    bool low = x <= -2147483648.0f;
    float safe = select(x, 0.0f, isnan(x) | high | low);
    uint value = select(as_type<uint>(int(safe)), 0x80000000u, low);
    return select(value, 0x7fffffffu, high);
}"#;

const PREDICATED_FRACTION: &str = r#"
inline float pf_fract(float x) {
    bool finite = isfinite(x);
    return select(x - x, fract(select(0.0f, x, finite)), finite);
}
"#;

const HALF_COMMENT: &str = r#"// D3D legacy format conversion rounds towards zero, including finite
// overflow. Operate on bits to preserve half subnormals and signed zero.
"#;

const BOUNDED_HALF: &str = r#"inline uint pf_pack_half(float x) {
    uint b = as_type<uint>(x);
    uint m = b & 0x7fffffffu;
    uint sign = (b >> 16) & 0x8000u;
    if (m < 0x38800000u)
        return sign | (((m & 0x7fffffu) | 0x800000u) >> min(126u - (m >> 23), 24u));
    if (m < 0x7f800000u)
        return sign | ((min(m, 0x477fffffu) >> 13) - 0x1c000u);
    return sign | max((m >> 13) - 0x38000u, 0x7c00u + uint(m > 0x7f800000u));
}
"#;

const BEFORE_HALF: &str = r#"inline uint pf_pack_half(float x) {
    uint b = as_type<uint>(x);
    uint sign = (b >> 16) & 0x8000u;
    uint e = (b >> 23) & 255u, m = b & 0x7fffffu;
    if (e == 255u) return sign | 0x7c00u | (m == 0u ? 0u : max(1u, m >> 13));
    if (e >= 143u) return sign | 0x7bffu;
    if (e >= 113u) return sign | ((e - 112u) << 10) | (m >> 13);
    if (e < 103u) return sign;
    return sign | ((m | 0x800000u) >> (126u - e));
}
"#;

// All finite binary16 values, including subnormals, are exact normal
// binary32 values or signed zero. A numeric conversion may quiet a NaN.
// Keep the bit construction for the entire exponent-31 class. The caller
// may supply unrelated high bits in the legacy 32-bit operand.
const NATIVE_HALF: &str = r#"inline float pf_unpack_half(uint h) {
    uint special = ((h & 0x8000u) << 16) | 0x7f800000u | ((h & 1023u) << 13);
    return (h & 0x7c00u) == 0x7c00u ? as_type<float>(special) : float(as_type<half>(ushort(h)));
}
"#;

// Adding one to the isolated five-bit exponent carries into bit 15
// exactly for exponent 31. In that case, flip exponent bit 14 to make
// exponent 15. Exact finite widening turns it into exponent 127 and
// preserves all ten fraction bits, including a signaling NaN payload.
// Restoring bit 30 produces exponent 255 without converting a NaN.
// Finite inputs, including both signed zeros, never see either bit flip.
const CARRY_HALF: &str = r#"inline float pf_unpack_half(uint h) {
    uint carry = ((h & 0x7c00u) + 0x0400u) & 0x8000u;
    ushort safe_bits = ushort(h ^ (carry >> 1));
    float finite_value = float(as_type<half>(safe_bits));
    return as_type<float>(as_type<uint>(finite_value) | (carry << 15));
}
"#;

pub(super) const OBSERVED_HALF: &str = r#"// MSL 8.1 has no signaling NaN semantics. Carry into bit 15 exactly
// when the magnitude is greater than 0x7c00. Set the quiet bit before
// conversion. Infinities, both zeros and every finite bit are unchanged.
inline float pf_observed_half(uint h) {
    uint quiet = ((h & 0x7fffu) + 0x03ffu) & 0x8000u;
    return float(as_type<half>(ushort(h | (quiet >> 6u))));
}
"#;

const INTEGER_HALF: &str = r#"inline float pf_unpack_half(uint h) {
    uint sign = (h & 0x8000u) << 16;
    uint e = (h >> 10) & 31u, m = h & 1023u;
    if (e == 0u) {
        if (m == 0u) return as_type<float>(sign);
        uint shift = clz(m) - 21u;
        return as_type<float>(sign | ((113u - shift) << 23) | (((m << shift) & 1023u) << 13));
    }
    return as_type<float>(sign | ((e == 31u ? 255u : e + 112u) << 23) | (m << 13));
}
"#;

const AFTER_HALF: &str = r#"inline uint pf_first_hi(uint x) { return x == 0u ? ~0u : clz(x); }
inline uint pf_extract(uint width, uint offset, uint bits, bool sign) {
    uint w = width & 31u;
    uint o = offset & 31u;
    uint n = min(w, 32u - o);
    return sign ? as_type<uint>(extract_bits(as_type<int>(bits), o, n))
                : extract_bits(bits, o, n);
}
inline uint pf_insert(uint width, uint offset, uint bits, uint base) {
    uint w = width & 31u;
    uint o = offset & 31u;
    return insert_bits(base, bits, o, min(w, 32u - o));
}
"#;

pub(super) fn expression(op: u32, args: &[String], fast: bool) -> Result<String> {
    let x = &args[0];
    let unary = |name: &str| format!("{name}({x})");
    if fast {
        match op {
            7 => return Ok(unary("saturate")),
            12..=21 => {
                return Ok(unary(
                    [
                        "fast::cos",
                        "fast::sin",
                        "fast::tan",
                        "fast::acos",
                        "fast::asin",
                        "fast::atan",
                        "fast::cosh",
                        "fast::sinh",
                        "fast::tanh",
                        "fast::exp2",
                    ][(op - 12) as usize],
                ));
            }
            22 => return Ok(unary("fract")),
            23 => return Ok(unary("fast::log2")),
            24 => return Ok(unary("fast::sqrt")),
            25 => return Ok(unary("fast::rsqrt")),
            35 => return Ok(format!("fmax({x}, {})", args[1])),
            36 => return Ok(format!("fmin({x}, {})", args[1])),
            46 => return Ok(format!("fma({x}, {}, {})", args[1], args[2])),
            54..=56 => {
                let n = args.len() / 2;
                let a = args[..n].join(", ");
                let b = args[n..].join(", ");
                return Ok(format!("dot(float{n}({a}), float{n}({b}))"));
            }
            131 => return Ok(format!("float(as_type<half>(ushort({x})))")),
            _ => {}
        }
    }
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
        130 => unary("pf_pack_half"),
        131 => unary("pf_unpack_half"),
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
