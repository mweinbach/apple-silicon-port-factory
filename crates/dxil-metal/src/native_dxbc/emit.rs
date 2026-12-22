//! Emit one statement group per verified instruction. Capture all operands
//! before either result is written (including masked self moves and imul).
use super::ir::{Condition, Dest, Jump, Op, Program, Step};
use super::operand::{Index, IndexReg, Local, Modifier, Operand, Reg};
use super::registers::Source;
use super::resource_msl;
use super::signature::suffix;
use super::stage::Stage;
use super::{Binding, Error, Resource, Scalar, Translation};
use crate::{CompileOptions, DescriptorRangeType, ShaderReflection};
use std::collections::BTreeMap;
use std::fmt::Write;

pub(super) fn literal(v: [u32; 4]) -> String {
    if v == [v[0]; 4] {
        format!("uint4({:#010x}u)", v[0])
    } else {
        format!("uint4({:#010x}u, {:#010x}u, {:#010x}u, {:#010x}u)", v[0], v[1], v[2], v[3])
    }
}

pub(super) fn lane(i: u8) -> char {
    b"xyzw"[i as usize] as char
}

pub(super) fn swizzle(lanes: [u8; 4]) -> String {
    if lanes == [0, 1, 2, 3] {
        String::new()
    } else {
        format!(".{}", lanes.into_iter().map(lane).collect::<String>())
    }
}

fn index(i: Index) -> String {
    match i.relative {
        None => format!("{}u", i.base),
        Some((reg, l)) => {
            let r = match reg {
                IndexReg::Temp(n) => format!("r{n}.{}", lane(l)),
                IndexReg::OutputControlPointId => "pointID".into(),
                IndexReg::ForkInstanceId => "forkInstanceID".into(),
                IndexReg::JoinInstanceId => "joinInstanceID".into(),
            };
            format!("({}u + {r})", i.base)
        }
    }
}

fn selected(a: Operand) -> String {
    let mut v = match a.reg {
        Reg::Local(Local::IndexedTemp(slot, i)) => {
            format!("pf_xload(x{slot}, pf_x{slot}_len, {})", index(i))
        }
        Reg::Local(local) => local.name(),
        Reg::Literal(v) => literal(v),
        Reg::Constant(slot, i) => format!("pf_cb(b{slot}_data, b{slot}_words, {})", index(i)),
        Reg::ImmediateBuffer(i) => format!("pf_immediate({})", index(i)),
        Reg::InputControlPoint(cp, reg) => format!("pf_vicp(pf_icp, {}, {reg}u)", index(cp)),
        Reg::OutputControlPoint(cp, reg) => format!("pf_vocp(pf_ocp, {}, {reg}u)", index(cp)),
        Reg::PatchConstant(reg) => format!("pf_vpc(pf_vpc_in, {})", index(reg)),
        _ => unreachable!("validated source"),
    };
    v.push_str(&swizzle(a.lanes().expect("validated source swizzle")));
    v
}

// Float modifiers affect only the sign bit, including on NaNs, signed zero
// and packed half values passed to f16tof32.
fn float_bits(a: Operand, sign: u32) -> String {
    let v = selected(a);
    match a.modifier {
        Modifier::None => v,
        Modifier::Neg => format!("({v} ^ {sign:#x}u)"),
        Modifier::Abs => format!("({v} & {:#x}u)", !sign),
        Modifier::AbsNeg => format!("({v} | {sign:#x}u)"),
    }
}

/// Return the selected vector's bit pattern. Integer negate is modulo
/// 2^32, even for INT_MIN.
pub(super) fn bits(a: Operand, float_modifier: bool) -> String {
    if float_modifier {
        return float_bits(a, 0x80000000);
    }
    let v = selected(a);
    match a.modifier {
        Modifier::None => v,
        Modifier::Neg => format!("(0u - {v})"),
        Modifier::Abs => format!("abs(as_type<int4>({v}))"),
        Modifier::AbsNeg => format!("(0u - abs(as_type<int4>({v})))"),
    }
}

pub(super) fn float(a: Operand) -> String {
    format!("pf_ftz(as_type<float4>({}))", bits(a, true))
}

fn test(c: &Condition) -> String {
    format!("{}.x {} 0u", bits(c.src, false), if c.nonzero { "!=" } else { "==" })
}

pub(super) fn assign(s: &mut String, d: Dest, expr: &str) {
    let mask = suffix(d.mask);
    if let Local::IndexedOutput(base, reg, l) = d.local {
        let idx = index(Index { base, relative: Some((reg, l)) });
        writeln!(
            s,
            "{{ const uint pf_oi = {idx}; const uint4 pf_ov = ({expr}); if (pf_oi < 32u) pf_out.row[pf_oi].{mask} = pf_ov.{mask}; }}"
        )
        .unwrap();
    } else if let Local::IndexedTemp(slot, i) = d.local {
        let idx = index(i);
        writeln!(
            s,
            "{{ const uint pf_xi = {idx}; const uint4 pf_xv = ({expr}); if (pf_xi < pf_x{slot}_len) x{slot}[pf_xi].{mask} = pf_xv.{mask}; }}"
        )
        .unwrap();
    } else {
        writeln!(s, "{}.{} = ({}).{};", d.local.name(), mask, expr, mask).unwrap();
    }
}

pub(super) fn generate(
    p: Program,
    bindings: Vec<Binding>,
    entry: &str,
    opts: &CompileOptions,
    compat: bool,
    compat_fast: bool,
    rtz_half_pack: bool,
) -> Result<Translation, Error> {
    let has_uav_write = bindings.iter().any(|b| b.write);
    let stage = Stage::build(&p, entry, opts, !bindings.is_empty(), compat_fast && !has_uav_write)?;
    let code = body(
        &p,
        &bindings,
        &stage.init,
        &stage.finish,
        "",
        "",
        compat,
        compat_fast,
        rtz_half_pack,
        opts.compatibility_flags,
    )?;
    let mut msl = String::from("#include <metal_stdlib>\n");
    msl.push_str(&code.prelude);
    msl.push_str(&stage.header);
    msl.push_str(&code.body);
    msl.push_str("}\n");
    Ok(Translation {
        msl,
        optimizations: p.optimizations,
        reflection: ShaderReflection {
            stage: p.stage,
            function_name: entry.into(),
            info: stage.info,
            resources: bindings.iter().map(Binding::reflect).collect(),
            needs_function_constants: false,
            function_constants: vec![],
            json: if compat_fast { "{\"compat\":true}".into() } else { String::new() },
        },
        bindings,
        inputs: p.inputs,
        outputs: p.outputs,
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn body(
    p: &Program,
    bindings: &[Binding],
    input_init: &str,
    on_return: &str,
    on_emit: &str,
    on_cut: &str,
    compat: bool,
    compat_fast: bool,
    rtz_half_pack: bool,
    compat_flags: u32,
) -> Result<Source, Error> {
    body_in(
        p,
        &p.locals,
        &p.indexable_temps,
        &p.code,
        false,
        bindings,
        input_init,
        on_return,
        on_emit,
        on_cut,
        compat,
        compat_fast,
        rtz_half_pack,
        compat_flags,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn body_in(
    p: &Program,
    locals: &BTreeMap<Local, u8>,
    xtemps: &BTreeMap<u32, (u32, u32)>,
    code: &[Step],
    shared_out: bool,
    bindings: &[Binding],
    input_init: &str,
    on_return: &str,
    on_emit: &str,
    on_cut: &str,
    compat: bool,
    compat_fast: bool,
    rtz_half_pack: bool,
    compat_flags: u32,
) -> Result<Source, Error> {
    if on_return.trim().is_empty() {
        return Err(Error::Invalid("missing return hook".into()));
    }
    let fast_math = compat && (compat_flags & crate::compat::DISABLE_NAN_INF_OPTIMIZATION == 0);
    let mut msl = String::from("using namespace metal;\n");
    if fast_math {
        msl.push_str("#define PF_DXBC_COMPAT 1\n");
        if rtz_half_pack {
            msl.push_str("#define PF_DXBC_RTZ_HALF 1\n");
        }
    }
    msl.push_str(include_str!("math.metal"));
    if !p.indexable_temps.is_empty() || p.phases.iter().any(|ph| !ph.indexable_temps.is_empty()) {
        msl.push_str("[[maybe_unused]] inline uint4 pf_xload(thread const uint4 *x, uint n, uint i) { return i < n ? x[i] : uint4(0u); }\n");
    }
    if !p.immediate.is_empty() {
        msl.push_str("constant uint4 pf_icb[] = {\n");
        for &v in &p.immediate {
            writeln!(msl, "  {},", literal(v)).unwrap();
        }
        writeln!(
            msl,
            "}};\ninline uint4 pf_immediate(uint i) {{ return i < {}u ? pf_icb[i] : uint4(0); }}",
            p.immediate.len()
        )
        .unwrap();
    }
    let mut init = String::new();
    let cfg = resource_msl::Config {
        compat,
        compat_fast,
        zero_bias_min_lod: compat_fast && (compat_flags & crate::compat::SAMPLER_LOD_BIAS == 0),
    };
    resource_msl::declarations(bindings, &mut msl, &mut init, cfg);
    let prelude = msl;
    let mut msl = init;
    for (&id, &(count, _)) in xtemps {
        writeln!(msl, "  const uint pf_x{id}_len = {count}u;\n  uint4 x{id}[{count}] = {{}};").unwrap();
    }
    for (&id, g) in &p.shared {
        let ty = if g.atomic { "atomic_uint" } else { "uint" };
        writeln!(msl, "  threadgroup {ty} g{id}[{}];", g.bytes / 4).unwrap();
    }
    for local in locals.keys() {
        if matches!(local, Local::Input(_)) && p.stage == crate::ShaderStage::Geometry {
            writeln!(msl, "  uint4 {}[{}] = {{}};", local.name(), p.geometry.info.input_vertices).unwrap();
        } else if matches!(local, Local::Output(_)) && shared_out {
            let Local::Output(r) = local else { unreachable!() };
            writeln!(msl, "  thread uint4& o{r} = pf_out.row[{r}];").unwrap();
        } else if matches!(
            local,
            Local::Temp(_)
                | Local::ConstantValue(..)
                | Local::Input(_)
                | Local::Output(_)
                | Local::Depth
                | Local::DomainLocation
        ) {
            writeln!(msl, "  uint4 {} = uint4(0);", local.name()).unwrap();
        }
    }
    msl.push_str(input_init);
    msl.push('\n');
    let finish = format!("{{ {on_return} }}");
    let mut indent = 1;
    for step in code {
        if matches!(step.op, Op::Else | Op::End) {
            indent -= 1;
        }
        let mut s = String::new();
        match &step.op {
            Op::Alu { op, dst, args, saturate } => {
                s.push_str("{\n");
                for (i, (&a, &ty)) in args.iter().zip(op.inputs()).enumerate() {
                    let v = match ty {
                        Scalar::Float => float(a),
                        Scalar::Int => format!("as_type<int4>({})", bits(a, false)),
                        Scalar::Uint if *op == super::alu::Alu::F16to32 => float_bits(a, 0x8000),
                        Scalar::Uint => bits(a, op.move_bits(i)),
                    };
                    writeln!(s, "const auto {} = {v};", b"abcd"[i] as char).unwrap();
                }
                for (d, expr) in dst.iter().zip([Some(op.expression()), op.second()]) {
                    if let (Some(d), Some(expr)) = (d, expr) {
                        let value = if op.result() == Scalar::Float { format!("pf_ftz({expr})") } else { expr.into() };
                        let mut value = format!("as_type<uint4>({value})");
                        if *saturate {
                            value = format!("pf_sat({value})");
                        }
                        assign(&mut s, *d, &value);
                    }
                }
                s.push('}');
            }
            Op::Memory(m) => {
                s.push_str("{\n");
                resource_msl::emit(p, bindings, m, &mut s, cfg).map_err(|e| e.at(step.word, step.opcode))?;
                s.push('}');
            }
            Op::If(c) => write!(s, "if ({}) {{", test(c)).unwrap(),
            Op::Else => s.push_str("} else {"),
            Op::Loop => s.push_str("while (true) {"),
            Op::Switch(v) => write!(s, "switch ({}.x) {{", bits(*v, false)).unwrap(),
            Op::Case(Some(label)) => write!(s, "case {label}u: ;").unwrap(),
            Op::Case(None) => s.push_str("default: ;"),
            Op::End => s.push('}'),
            Op::Barrier { sync, shared, uav, device } => {
                let has_uav_buf = bindings.iter().any(|b| {
                    b.class == DescriptorRangeType::Uav
                        && matches!(
                            b.resource,
                            Resource::RawBuffer
                                | Resource::StructuredBuffer { .. }
                                | Resource::TypedBuffer(_)
                        )
                });
                let has_uav_tex = bindings.iter().any(|b| {
                    b.class == DescriptorRangeType::Uav
                        && matches!(
                            b.resource,
                            Resource::Texture2D(_)
                                | Resource::Texture2DArray(_)
                                | Resource::TextureCube(_)
                                | Resource::TypedBuffer(_)
                        )
                });
                let want_dev = *uav && has_uav_buf;
                let want_tex = *uav && has_uav_tex;
                let mut parts: [&str; 3] = [""; 3];
                let mut n = 0;
                if *shared {
                    parts[n] = "mem_flags::mem_threadgroup";
                    n += 1;
                }
                if want_dev {
                    parts[n] = "mem_flags::mem_device";
                    n += 1;
                }
                if want_tex {
                    parts[n] = "mem_flags::mem_texture";
                    n += 1;
                }
                let flags = if n == 0 {
                    "mem_flags::mem_none".to_string()
                } else {
                    parts[..n].join(" | ")
                };
                let scope = if *device && (want_dev || want_tex) {
                    "thread_scope_device"
                } else {
                    "thread_scope_threadgroup"
                };
                let dev_flags = match (want_dev, want_tex) {
                    (true, true) => Some("mem_flags::mem_device | mem_flags::mem_texture"),
                    (true, false) => Some("mem_flags::mem_device"),
                    (false, true) => Some("mem_flags::mem_texture"),
                    (false, false) => None,
                };
                if *sync {
                    if *device {
                        if let Some(df) = dev_flags {
                            writeln!(s, "atomic_thread_fence({df}, memory_order_seq_cst, thread_scope_device);").unwrap();
                        }
                    }
                    write!(s, "threadgroup_barrier({flags}, {scope});").unwrap();
                    if *device {
                        if let Some(df) = dev_flags {
                            write!(s, "\natomic_thread_fence({df}, memory_order_seq_cst, thread_scope_device);").unwrap();
                        }
                    }
                } else if n > 0 {
                    write!(s, "atomic_thread_fence({flags}, memory_order_seq_cst, {scope});").unwrap();
                }
            }
            Op::Stream { emit, cut } => {
                for (active, kind, hook) in [(*emit, "emit", on_emit), (*cut, "cut", on_cut)] {
                    if active {
                        if hook.trim().is_empty() {
                            return Err(Error::Unsupported(format!("geometry body needs {kind} hook"))
                                .at(step.word, step.opcode));
                        }
                        writeln!(s, "{{ {hook} }}").unwrap();
                    }
                }
            }
            Op::Jump(j, c) => {
                if let Some(c) = c {
                    write!(s, "if ({}) ", test(c)).unwrap();
                }
                s.push_str(match j {
                    Jump::Break => "break;",
                    Jump::Continue => "continue;",
                    Jump::Return => &finish,
                    Jump::Discard => "discard_fragment();",
                });
            }
        }
        let pad = "  ".repeat(indent);
        writeln!(msl, "{pad}// DXBC word {}", step.word).unwrap();
        let block = matches!(step.op, Op::Alu { .. } | Op::Memory(_));
        for line in s.lines() {
            let inner = if block && line != "{" && line != "}" { "  " } else { "" };
            writeln!(msl, "{pad}{inner}{line}").unwrap();
        }
        if matches!(step.op, Op::If(_) | Op::Else | Op::Loop | Op::Switch(_)) {
            indent += 1;
        }
    }
    Ok(Source { prelude, body: msl })
}
