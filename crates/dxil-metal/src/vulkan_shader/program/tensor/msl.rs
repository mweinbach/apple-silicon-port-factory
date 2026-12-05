//! One thread per output element. Shapes and operator attributes are checked
//! before generation. Only external data and intermediates are bound at run time.

use super::{Element, Interface, Operation, Rounding};
use std::fmt::Write;

impl Element {
    fn metal(self) -> &'static str {
        match self {
            Self::F32 => "float",
            Self::I8 => "uchar",
            Self::I16 => "ushort",
            Self::I32 => "uint",
        }
    }
    fn signed(self) -> &'static str {
        match self {
            Self::I8 => "char",
            Self::I16 => "short",
            Self::I32 => "int",
            Self::F32 => unreachable!(),
        }
    }
}

pub(super) fn emit(plan: &Interface) -> String {
    let mut s = String::from("#include <metal_stdlib>\nusing namespace metal;\n");
    for step in &plan.dispatches {
        let shapes: Vec<_> = step
            .buffers
            .iter()
            .map(|id| &plan.tensors[id].shape)
            .collect();
        let input = shapes[0];
        let output = shapes.last().unwrap();
        let dst = output.element.metal();
        if let Operation::Rescale {
            multiplier, shift, ..
        } = &step.operation
        {
            if multiplier.len() > 1 {
                writeln!(
                    s,
                    "constant int m_{}[] = {{ {} }};",
                    step.function,
                    join(multiplier)
                )
                .unwrap();
                writeln!(
                    s,
                    "constant int s_{}[] = {{ {} }};",
                    step.function,
                    join(shift)
                )
                .unwrap();
            }
        }
        writeln!(s, "kernel void {}(", step.function).unwrap();
        for (slot, shape) in shapes.iter().enumerate() {
            let (qualifier, name) = if slot + 1 == shapes.len() {
                ("", "out".into())
            } else {
                ("const ", format!("src{slot}"))
            };
            writeln!(
                s,
                "    device {qualifier}{}* {name} [[buffer({slot})]],",
                shape.element.metal()
            )
            .unwrap();
        }
        if let Some(slot) = step.unpredictable_flag_buffer {
            writeln!(s, "    device atomic_uint* outside [[buffer({slot})]],").unwrap();
        }
        writeln!(
            s,
            "    uint i [[thread_position_in_grid]]) {{\n    if (i >= {}u) return;",
            step.threads_x
        )
        .unwrap();
        match &step.operation {
            Operation::Cast => {
                // Signed widening and low-bit truncation both use conversion
                // from the signed source to the unsigned storage bit pattern.
                writeln!(
                    s,
                    "    out[i] = {dst}(as_type<{}>(src0[i]));",
                    input.element.signed()
                )
                .unwrap();
            }
            Operation::Rescale {
                scale32,
                rounding,
                per_channel,
                input_unsigned,
                output_unsigned,
                multiplier,
                shift,
                input_zp,
                output_zp,
            } => {
                let expr = if *input_unsigned {
                    "src0[i]".into()
                } else {
                    format!("as_type<{}>(src0[i])", input.element.signed())
                };
                writeln!(s, "    long v = long({expr}) - ({input_zp}L);").unwrap();
                if *per_channel && multiplier.len() > 1 {
                    writeln!(
                        s,
                        "    uint c = i % {}u;\n    long mul = m_{}[c];\n    int shift = s_{}[c];",
                        multiplier.len(),
                        step.function,
                        step.function
                    )
                    .unwrap();
                } else {
                    writeln!(
                        s,
                        "    long mul = {}L;\n    int shift = {};",
                        multiplier[0], shift[0]
                    )
                    .unwrap();
                }
                s.push_str(
                    "    long half_step = 1L << (shift - 1);\n    long rounding = half_step;\n",
                );
                if *rounding == Rounding::Double {
                    s.push_str(
                        "    if (shift > 31) rounding += v >= 0 ? (1L << 30) : -(1L << 30);\n",
                    );
                }
                let domain = if *scale32 {
                    "v < -half_step || v >= half_step || "
                } else {
                    ""
                };
                let bits = output.element.bytes() * 8;
                let (min, max) = if *output_unsigned {
                    (0, (1i64 << bits) - 1)
                } else {
                    (-(1i64 << (bits - 1)), (1i64 << (bits - 1)) - 1)
                };
                writeln!(
                    s,
                    "    long scaled = (v * mul + rounding) >> shift;
    long biased = scaled + ({output_zp}L);
    if ({domain}scaled < -2147483648L || scaled > 2147483647L ||
        biased < -2147483648L || biased > 2147483647L)
        atomic_fetch_or_explicit(outside, 1u, memory_order_relaxed);
    out[i] = {dst}(clamp(biased, {min}L, {max}L));"
                )
                .unwrap();
            }
            Operation::AvgPool {
                kernel,
                stride,
                pad,
            } => {
                let [kh, kw] = *kernel;
                let [sy, sx] = *stride;
                let [top, _, left, _] = *pad;
                let [_, ih, iw, ic] = input.dimensions[..] else {
                    unreachable!()
                };
                position(&mut s, &output.dimensions);
                // TOSA defines the average as a dot product. Weight the
                // in-bounds terms before adding. A raw FP32 sum can overflow
                // even when the required average is finite.
                writeln!(
                    s,
                    "    long y0 = long(y) * {sy}L - {top}L;
    long x0 = long(x) * {sx}L - {left}L;
    long y1 = min({ih}L, y0 + {kh}L);
    long x1 = min({iw}L, x0 + {kw}L);
    y0 = max(0L, y0);
    x0 = max(0L, x0);
    float weight = 1.0f / float((y1 - y0) * (x1 - x0));
    float acc = 0.0f;
    for (long iy = y0; iy < y1; ++iy) {{
        for (long ix = x0; ix < x1; ++ix) {{
            uint base = ((n * {ih}u + uint(iy)) * {iw}u + uint(ix)) * {ic}u;
            acc = fma(src0[base+c], weight, acc);
        }}
    }}
    out[i] = acc;"
                )
                .unwrap();
            }
            Operation::Conv {
                pad,
                stride,
                dilation,
                input_zp,
                weight_zp,
                ..
            } => {
                let [_, kh, kw, _] = shapes[1].dimensions[..] else {
                    unreachable!()
                };
                let [sy, sx] = *stride;
                let [dy, dx] = *dilation;
                let [top, _, left, _] = *pad;
                let [_, ih, iw, ic] = input.dimensions[..] else {
                    unreachable!()
                };
                let integer = output.element == Element::I32;
                position(&mut s, &output.dimensions);
                if integer {
                    s.push_str("    long acc = 0;\n    bool overflow = false;\n");
                } else {
                    s.push_str("    float acc = 0.0f;\n");
                }
                writeln!(
                    s,
                    "    for (uint ky = 0; ky < {kh}u; ++ky) {{
        long iy = long(y) * {sy}L - {top}L + long(ky) * {dy}L;
        if (iy < 0 || iy >= {ih}L) continue;
        for (uint kx = 0; kx < {kw}u; ++kx) {{
            long ix = long(x) * {sx}L - {left}L + long(kx) * {dx}L;
            if (ix < 0 || ix >= {iw}L) continue;
            uint base = ((n * {ih}u + uint(iy)) * {iw}u + uint(ix)) * {ic}u;
            uint w = ((c * {kh}u + ky) * {kw}u + kx) * {ic}u;
            for (uint k = 0; k < {ic}u; ++k) {{"
                )
                .unwrap();
                if integer {
                    writeln!(
                        s,
                        "                int v = int(as_type<char>(src0[base+k])) - ({input_zp});
                int weight = int(as_type<char>(src1[w+k])) - ({weight_zp});
                acc += long(v * weight);
                overflow |= acc < -2147483648L || acc > 2147483647L;"
                    )
                    .unwrap();
                } else {
                    s.push_str("                acc = fma(src0[base+k], src1[w+k], acc);\n");
                }
                s.push_str("            }\n        }\n    }\n");
                let bias = if shapes[2].dimensions == [1] {
                    "0"
                } else {
                    "c"
                };
                if integer {
                    writeln!(
                        s,
                        "    acc += long(as_type<int>(src2[{bias}]));
    if (overflow || acc < -2147483648L || acc > 2147483647L)
        atomic_fetch_or_explicit(outside, 1u, memory_order_relaxed);
    out[i] = uint(acc);"
                    )
                    .unwrap();
                } else {
                    writeln!(s, "    out[i] = acc + src2[{bias}];").unwrap();
                }
            }
        }
        s.push_str("}\n");
    }
    s
}

fn join<T: ToString>(values: &[T]) -> String {
    values
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

fn position(s: &mut String, output: &[u32]) {
    let &[_, h, w, c] = output else {
        unreachable!()
    };
    writeln!(
        s,
        "    uint c = i % {c}u;
    uint x = (i / {c}u) % {w}u;
    uint y = (i / {c}u / {w}u) % {h}u;
    uint n = i / {c}u / {w}u / {h}u;"
    )
    .unwrap();
}
