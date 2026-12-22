//! Emit independent stage libraries. Register locals make masked writes and
//! aliasing explicit. The host uses the same binding counts as this emitter.
use super::ir::*;
use super::*;
use std::collections::BTreeSet;
use std::fmt::Write;
use Register::*;

fn name(r: Register) -> String {
    match r {
        Temp(n) => format!("r{n}"),
        Input(n) => format!("v{n}"),
        Float(n) => format!("c{n}"),
        Address => "a0".into(),
        Texture(n) => format!("t{n}"),
        Coord(n) => format!("coord{n}"),
        Position => "oPos".into(),
        Color(n) => format!("oD{n}"),
        Output(n) => format!("o{n}"),
        Int(n) => format!("i{n}"),
        Target(n) => format!("oC{n}"),
        Depth => "oDepth".into(),
        Sampler(n) => format!("s{n}"),
        Bool(n) => format!("b{n}"),
        VPos => "vPos".into(),
        VFace => "vFace".into(),
    }
}
fn varying(io: &Io) -> String {
    let s = io.semantic.unwrap();
    format!("user(d3d_{}_{})", s.usage, s.index)
}
fn lane(i: u8) -> char {
    b"xyzw"[i as usize] as char
}
fn mask(m: u8) -> String {
    if m == 15 {
        return String::new();
    }
    format!(
        ".{}",
        (0..4)
            .filter(|i| m & (1 << i) != 0)
            .map(lane)
            .collect::<String>()
    )
}
fn swizzle(s: Source) -> String {
    if s.swizzle == 0xe4 {
        return String::new();
    }
    format!(
        ".{}",
        (0..4).map(|i| lane(s.component(i))).collect::<String>()
    )
}
fn literal(v: [u32; 4]) -> String {
    // Preserve negative zero, subnormals and nonfinite payloads exactly.
    let parts = v.map(|bits| {
        let x = f32::from_bits(bits);
        if x.is_normal() || bits == 0 {
            format!("{x:?}f")
        } else {
            format!("as_type<float>(0x{bits:08x}u)")
        }
    });
    format!("float4({})", parts.join(", "))
}
fn source(p: &Program, s: Source) -> String {
    let mut value = match (s.reg, s.relative) {
        (Float(n), Some(a)) => format!("sm13_fetch(k, a0.{} + {n})", lane(a)),
        (r, _) if p.definitions.contains_key(&r) => name(r),
        (Float(n), _) => format!("k.c[{n}]"),
        (Int(n), _) => format!("k.i[{n}]"),
        (Bool(n), _) => format!("(k.b[{n}] != 0)"),
        (r, _) => name(r),
    };
    if matches!(s.reg, Bool(_) | Int(_) | Sampler(_)) {
        return if s.modifier == 13 {
            format!("!{value}")
        } else {
            value
        };
    }
    if !p.version.vertex() && p.version.major == 1 && matches!(s.reg, Float(_)) {
        // SM1 pixel cN has a signed unit range. Keep the API state and DEF
        // bits intact, applying the range before source modifiers.
        value = format!("clamp({value}, float4(-1.0f), float4(1.0f))");
    }
    if matches!(s.modifier, 9 | 10) {
        let divisor = if s.modifier == 9 { 'z' } else { 'w' };
        value = format!("({value} / {value}.{divisor})");
    }
    value.push_str(&swizzle(s));
    match s.modifier {
        0 | 9 | 10 => value,
        1 => format!("(-{value})"),
        2 => format!("({value} - 0.5f)"),
        3 => format!("(0.5f - {value})"),
        4 => format!("(2.0f * {value} - 1.0f)"),
        5 => format!("(1.0f - 2.0f * {value})"),
        6 => format!("(1.0f - {value})"),
        7 => format!("(2.0f * {value})"),
        8 => format!("(-2.0f * {value})"),
        11 => format!("abs({value})"),
        12 => format!("(-abs({value}))"),
        _ => unreachable!(),
    }
}

fn expression(p: &Program, i: &Instruction, args: &[String]) -> String {
    let arg = |n| args.get(n).map_or("", String::as_str);
    let (a, b, c) = (arg(0), arg(1), arg(2));
    match i.op {
        Op::Mov => a.into(),
        Op::Add => format!("({a} + {b})"),
        Op::Sub => format!("({a} - {b})"),
        Op::Mad => format!("({a} * {b} + {c})"),
        Op::Mul => format!("({a} * {b})"),
        Op::Rcp => format!("float4({a}.x == 0.0f ? 0x1.fffffep127f : 1.0f / {a}.x)"),
        Op::Rsq => format!("float4({a}.x == 0.0f ? 0x1.fffffep127f : rsqrt(abs({a}.x)))"),
        Op::Dp3 => format!("float4(dot({a}.xyz, {b}.xyz))"),
        Op::Dp4 => format!("float4(dot({a}, {b}))"),
        Op::Min => format!("min({a}, {b})"),
        Op::Max => format!("max({a}, {b})"),
        Op::Slt => format!("select(float4(0), float4(1), {a} < {b})"),
        Op::Sge => format!("select(float4(0), float4(1), {a} >= {b})"),
        Op::Exp => format!("float4(exp2({a}.x))"),
        Op::ExpParts => {
            format!("float4(exp2(floor({a}.x)), {a}.x - floor({a}.x), exp2({a}.x), 1.0f)")
        }
        Op::Log => format!("float4({a}.x == 0.0f ? -0x1.fffffep127f : log2(abs({a}.x)))"),
        Op::Lit => {
            let power = format!("pow(max({a}.y, 0.0f), clamp({a}.w, -128.0f, 128.0f))");
            format!("float4(1.0f, max({a}.x, 0.0f), {a}.x > 0.0f ? {power} : 0.0f, 1.0f)")
        }
        Op::Dst => format!("float4(1.0f, {a}.y * {b}.y, {a}.z, {b}.w)"),
        Op::Lrp => format!("({a} * {b} + (1.0f - {a}) * {c})"),
        Op::Frc => format!("({a} - floor({a}))"),
        Op::Matrix { width, .. } => {
            let suffix = if width == 3 { ".xyz" } else { "" };
            let mut parts = args[1..]
                .iter()
                .map(|row| format!("dot({a}{suffix}, {row}{suffix})"))
                .collect::<Vec<_>>();
            parts.resize(4, "0.0f".into());
            format!("float4({})", parts.join(", "))
        }
        Op::Pow => format!("float4(pow(abs({a}.x), {b}.x))"),
        Op::Crs => format!("float4(cross({a}.xyz, {b}.xyz), 0.0f)"),
        Op::Abs => format!("abs({a})"),
        Op::Nrm => {
            let len2 = format!("dot({a}.xyz, {a}.xyz)");
            format!("({a} * ({len2} == 0.0f ? 0x1.fffffep127f : rsqrt({len2})))")
        }
        Op::SinCos => format!("float4(cos({a}.x), sin({a}.x), 0.0f, 0.0f)"),
        Op::Cnd => format!("select({c}, {b}, {a} > 0.5f)"),
        Op::Cmp => format!("select({c}, {b}, {a} >= 0.0f)"),
        Op::Dp2Add => format!("float4(dot({a}.xy, {b}.xy) + {c}.x)"),
        Op::Dsx => format!("dfdx({a})"),
        Op::Dsy => format!("dfdy({a})"),
        Op::TexCoord if p.version.early_pixel() => format!("float4(saturate({a}.xyz), 1.0f)"),
        Op::TexCoord => a.into(),
        Op::Sample(mode) => {
            let Sampler(n) = i.src[1].reg else {
                unreachable!()
            };
            let dim = if p.samplers[&n] == Dimension::D2 {
                "xy"
            } else {
                "xyz"
            };
            let coord = if mode == Sampling::Project {
                format!("{a}.xy / {a}.w")
            } else {
                format!("{a}.{dim}")
            };
            let extra = match mode {
                Sampling::Implicit | Sampling::Project => String::new(),
                Sampling::Bias => format!(", bias({a}.w)"),
                Sampling::Level => format!(", level({a}.w)"),
                Sampling::Grad => format!(", gradient2d({c}.xy, {}.xy)", args[3]),
            };
            format!("tex{n}.sample(s{n}, {coord}{extra}){}", swizzle(i.src[1]))
        }
        _ => unreachable!("non-value instruction"),
    }
}

fn body(s: &mut String, p: &Program) {
    let mut depth = 1;
    for (index, i) in p.code.iter().enumerate() {
        if matches!(i.op, Op::Else | Op::EndIf | Op::EndRep) {
            depth -= 1;
        }
        let pad = "    ".repeat(depth);
        let args = i.src.iter().map(|&v| source(p, v)).collect::<Vec<_>>();
        writeln!(s, "{pad}// word {}: {:?}", i.at, i.op).unwrap();
        let line = match i.op {
            Op::Phase => continue,
            Op::If => format!("if ({}) {{", args[0]),
            Op::IfCompare(c) => format!(
                "if ({}.x {} {}.x) {{",
                args[0],
                ["", ">", "==", ">=", "<", "!=", "<="][c as usize],
                args[1]
            ),
            Op::Else => "} else {".into(),
            Op::EndIf | Op::EndRep => "}".into(),
            Op::Rep => format!(
                "for (int rep = 0; rep < clamp({}.x, 0, 255); ++rep) {{",
                args[0]
            ),
            Op::Kill => format!(
                "if (any({}{} < 0.0f)) discard_fragment();",
                args[0],
                if p.version.major == 1 { ".xyz" } else { "" }
            ),
            _ => {
                let d = i.dst.unwrap();
                let mut value = expression(p, i, &args);
                if d.shift != 0 {
                    value = format!("({value} * {:?}f)", 2.0f32.powi(i32::from(d.shift)));
                }
                if d.saturate {
                    value = format!("saturate({value})");
                }
                if d.reg == Address {
                    // Clamping outside all reachable indices avoids integer overflow.
                    value = format!("int4(clamp(rint({value}), -65536.0f, 65536.0f))");
                }
                let lanes = mask(d.mask);
                if p.code.get(index + 1).is_some_and(|i| i.coissued) {
                    // Delay the first write until both expressions have read
                    // the old register values, including cross-lane swizzles.
                    format!("const float4 pair{} = {value};", i.at)
                } else {
                    format!("{}{lanes} = {value}{lanes};", name(d.reg))
                }
            }
        };
        writeln!(s, "{pad}{line}").unwrap();
        if i.coissued {
            let first = &p.code[index - 1];
            let d = first.dst.unwrap();
            let lanes = mask(d.mask);
            writeln!(s, "{pad}{}{lanes} = pair{}{lanes};", name(d.reg), first.at).unwrap();
        }
        if matches!(i.op, Op::If | Op::IfCompare(_) | Op::Else | Op::Rep) {
            depth += 1;
        }
    }
}

fn constants(s: &mut String, p: &Program, t: &Translation) {
    let (f, i, b) = t.bindings.counts();
    if t.bindings.constant_bytes() > 0 {
        writeln!(s, "struct SM13Constants {{").unwrap();
        for (n, ty, id) in [(f, "float4", "c"), (i, "int4", "i"), (b, "int", "b")] {
            if n != 0 {
                writeln!(s, "    {ty} {id}[{n}];").unwrap();
            }
        }
        writeln!(s, "}};").unwrap();
    }
    let used = p
        .code
        .iter()
        .flat_map(|i| i.src.iter().map(|s| s.reg))
        .collect::<BTreeSet<_>>();
    for (&r, &v) in &p.definitions {
        if !used.contains(&r) && !(matches!(r, Float(_)) && t.bindings.relative_floats) {
            continue;
        }
        let (ty, value) = match r {
            Float(_) => ("float4", literal(v)),
            Int(_) => (
                "int4",
                format!(
                    "int4({}, {}, {}, {})",
                    v[0] as i32, v[1] as i32, v[2] as i32, v[3] as i32
                ),
            ),
            Bool(_) => ("bool", (v[0] != 0).to_string()),
            _ => unreachable!(),
        };
        writeln!(s, "constant {ty} {} = {value};", name(r)).unwrap();
    }
    if t.bindings.relative_floats {
        writeln!(
            s,
            "inline float4 sm13_fetch(constant SM13Constants& k, int index) {{"
        )
        .unwrap();
        for &r in p.definitions.keys() {
            if let Float(n) = r {
                writeln!(s, "    if (index == {n}) return c{n};").unwrap();
            }
        }
        writeln!(
            s,
            "    return uint(index) < {f}u ? k.c[index] : float4(0);\n}}"
        )
        .unwrap();
    }
}

pub(super) fn msl(p: &Program, t: &Translation) -> String {
    let vs = p.version.vertex();
    let mut s = format!(
        "// {} | SM1-3 ABI {ABI_VERSION}\n#include <metal_stdlib>\nusing namespace metal;\n\n",
        p.version
    );
    constants(&mut s, p, t);
    let mut fields = Vec::new();
    let mut args = Vec::new();
    let mut init = String::new();
    for io in &t.inputs {
        let r = io.register;
        let id = name(r);
        let mut value = format!("in.{id}");
        match r {
            VPos => {
                args.push("float4 windowPos [[position]]".into());
                value = "float4(windowPos.xy - 0.5f, 0.0f, 0.0f)".into();
            }
            VFace => {
                args.push("bool front [[front_facing]]".into());
                value = "float4(front ? 1.0f : -1.0f)".into();
            }
            _ => {
                let attr = if vs {
                    let Input(n) = r else { unreachable!() };
                    format!("attribute({n})")
                } else {
                    varying(io)
                };
                fields.push(format!("    float4 {id} [[{attr}]];"));
            }
        }
        writeln!(init, "    const float4 {id} = {value};").unwrap();
    }
    if !fields.is_empty() {
        writeln!(s, "struct SM13In {{\n{}\n}};", fields.join("\n")).unwrap();
        args.push("SM13In in [[stage_in]]".to_string());
    }
    if t.bindings.constant_bytes() > 0 {
        args.push(format!(
            "constant SM13Constants& k [[buffer({CONSTANT_BUFFER})]]"
        ));
    }
    for b in &t.bindings.samplers {
        let n = b.register;
        let ty = match b.dimension {
            Dimension::D2 => "texture2d",
            Dimension::Cube => "texturecube",
            Dimension::Volume => "texture3d",
        };
        args.push(format!("{ty}<float> tex{n} [[texture({n})]]"));
        args.push(format!("sampler s{n} [[sampler({n})]]"));
    }
    writeln!(s, "struct SM13Out {{").unwrap();
    let mut finish = String::new();
    for io in &t.outputs {
        let id = name(io.register);
        let mut value = id.clone();
        let (ty, attr) = if vs {
            if io.semantic == Some(Semantic::POSITION) {
                ("float4", "position".into())
            } else {
                if p.version.major < 3 && matches!(io.register, Color(_)) {
                    value = format!("saturate({id})");
                }
                ("float4", varying(io))
            }
        } else if io.register == Depth {
            value.push_str(".x");
            ("float", "depth(any)".into())
        } else {
            ("float4", format!("color({})", io.semantic.unwrap().index))
        };
        writeln!(s, "    {ty} {id} [[{attr}]];").unwrap();
        if vs && io.semantic == Some(Semantic::POSITION) {
            writeln!(
                finish,
                "    {{ uint4 pf_pos = as_type<uint4>({id}); result.{id} = as_type<float4>(select(pf_pos, uint4(0x7fc00000u), (pf_pos & 0x7fffffffu) == 0x7f800000u)); }}"
            )
            .unwrap();
        } else {
            writeln!(finish, "    result.{id} = {value};").unwrap();
        }
    }
    let stage = if vs { "vertex" } else { "fragment" };
    writeln!(
        s,
        "}};\n\n{stage} SM13Out {}({}) {{",
        t.entry_point,
        args.join(",\n    ")
    )
    .unwrap();
    s.push_str(&init);
    for r in p
        .code
        .iter()
        .filter_map(|i| i.dst.map(|d| d.reg))
        .collect::<BTreeSet<_>>()
    {
        let ty = if r == Address { "int4" } else { "float4" };
        writeln!(s, "    {ty} {} = {ty}(0);", name(r)).unwrap();
    }
    body(&mut s, p);
    writeln!(s, "    SM13Out result;\n{finish}    return result;\n}}").unwrap();
    s
}
