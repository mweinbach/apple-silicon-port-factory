//! Semantic checks beyond LLVM type equality. Validate even instructions that
//! later optimization might remove. Unknown DXIL operations must never become
//! zeroes, ignored writes or calls with a similar-looking name.
use super::{
    bindings::{Plan, ResourceKind as Kind},
    invalid,
    ir::*,
    unsupported, Result,
};
use crate::{DescriptorRangeType as Class, RootSignature};

pub(super) fn check(ir: &Shader, root: Option<&RootSignature>) -> Result<Plan> {
    let mut order = super::cfg::verify(ir)?;
    let mut reachable = vec![false; ir.blocks.len()];
    for &b in &order {
        reachable[b] = true;
    }
    order.extend((0..ir.blocks.len()).filter(|&b| !reachable[b]));
    let visibility = if ir.geometry.is_some() {
        4
    } else if let Some(t) = &ir.tessellation {
        t.visibility()
    } else {
        ir.graphics.as_ref().map_or(0, |g| g.visibility())
    };
    let mut plan = Plan::new(&ir.resources, root, visibility)?;
    for inst in order.iter().flat_map(|&b| &ir.blocks[b].code) {
        instruction(ir, inst, &mut plan).map_err(|e| e.at(inst.loc))?;
    }
    super::ray_query::verify_queries(ir, &reachable)?;
    super::guards::verify(ir, &order)?;
    super::wave::check_layout(ir)?;
    let mut lanes = vec![15u32; ir.values.len()];
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        match i.op {
            Op::Dx { opcode: 139, .. } => lanes[i.result.unwrap()] = ir.uint(i.args[3])?,
            Op::Dx { opcode: 72, .. } => {
                let r = &plan.access[plan.handles[&i.args[0]]];
                lanes[i.result.unwrap()] = super::texture::dimension_mask(r);
            }
            _ => {}
        }
    }
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if let Op::Extract(lane) = i.op {
            if lanes[i.args[0]] & (1 << lane) == 0 {
                return Err(invalid("extract of an unavailable resource lane").at(i.loc));
            }
        }
    }
    if let Some(g) = &ir.graphics {
        g.check_writes(ir)?;
    }
    if let Some(t) = &ir.tessellation {
        t.check_body(ir, &plan)?;
    }
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if let Op::Dx {
            opcode: 59 | 68 | 139,
            ..
        } = i.op
        {
            let id = i.result.unwrap();
            plan.load_lanes.insert(id, lanes[id]);
        }
    }
    super::optimize::select_lanes(ir, &mut plan, false, &mut Vec::new())?;
    plan.memory = super::memory::layout(ir)?;
    Ok(plan)
}

fn instruction(ir: &Shader, i: &Inst, plan: &mut Plan) -> Result<()> {
    let ty = i
        .result
        .map(|id| ir.ty(id))
        .transpose()?
        .unwrap_or(Ty::Void);
    let a = &i.args;
    let arity = match &i.op {
        Op::Binary { .. } | Op::Compare { .. } => 2,
        Op::Cast(_) | Op::Extract(_) => 1,
        Op::Select => 3,
        Op::Phi(pred) => pred.len(),
        _ => a.len(), // Extension operations check their own signatures.
    };
    if a.len() != arity {
        return Err(invalid("instruction operand count"));
    }
    if !matches!(i.op, Op::Dx { .. }) {
        for &id in a {
            // A phi is the only ordinary instruction allowed an undefined
            // input, subject to the whole-function edge proof in guards.
            if matches!(i.op, Op::Phi(_)) && ir.undef(id) {
                continue;
            }
            ir.defined(id)?;
        }
    }
    match i.op {
        Op::Memory(ref op) => super::memory::check(ir, i, ty, op)?,
        Op::Compare { predicate, flags } => {
            let t = ir.ty(a[0])?;
            if ty != BOOL || ir.ty(a[1])? != t {
                return Err(invalid("comparison type mismatch"));
            }
            if !(t == FLOAT && predicate <= 15 && flags & !31 == 0
                || t == UINT && (32..=41).contains(&predicate) && flags == 0
                || t == BOOL && matches!(predicate, 32 | 33) && flags == 0)
            {
                return Err(unsupported(format!(
                    "comparison {predicate} flags {flags:#x} on {t:?}"
                )));
            }
        }
        Op::Select | Op::Phi(_) => {
            if !matches!(ty, BOOL | UINT | FLOAT | Ty::Pointer { .. }) {
                return Err(unsupported(format!("select or phi on {ty:?}")));
            }
            let inputs = if matches!(i.op, Op::Select) {
                if ir.ty(a[0])? != BOOL {
                    return Err(invalid("select requires i1"));
                }
                &a[1..]
            } else {
                &a[..]
            };
            for &id in inputs {
                if ir.ty(id)? != ty {
                    return Err(invalid("select or phi operand type mismatch"));
                }
            }
        }
        Op::Binary { code, flags } => {
            if ir.ty(a[0])? != ty || ir.ty(a[1])? != ty {
                return Err(invalid("binary operand type mismatch"));
            }
            let ok = match ty {
                UINT => code <= 12 && flags & !3 == 0,
                FLOAT => matches!(code, 0..=2 | 4 | 6) && flags & !31 == 0,
                BOOL => matches!(code, 10..=12) && flags == 0,
                _ => false,
            };
            if !ok {
                return Err(unsupported(format!(
                    "binary {code} flags {flags:#x} on {ty:?}"
                )));
            }
        }
        Op::Cast(code) => {
            let src = ir.ty(a[0])?;
            if !matches!(
                (code, src, ty),
                (0, UINT, BOOL)
                    | (1 | 2, BOOL, UINT)
                    | (3 | 4 | 11, FLOAT, UINT)
                    | (5 | 6 | 11, UINT, FLOAT)
                    | (5, BOOL, FLOAT)
            ) {
                return Err(unsupported(format!("cast {code} from {src:?} to {ty:?}")));
            }
        }
        Op::Extract(index) if ir.ty(a[0])? == Ty::Mask => {
            if index >= 4 || ty != UINT {
                return Err(invalid("wave mask extraction requires a word in 0..4"));
            }
        }
        Op::Extract(index) => {
            if ir.ty(a[0])? == Ty::CompareExchange {
                return match (index, ty) {
                    (0, UINT) | (1, BOOL) => Ok(()),
                    _ => Err(invalid(
                        "cmpxchg extraction must be i32 field 0 or i1 field 1",
                    )),
                };
            }
            if index >= 4 {
                return Err(unsupported("resource residency status"));
            }
            let expected = match ir.ty(a[0])? {
                Ty::Resource(s) | Ty::CBuffer(s) => Ty::Scalar(s),
                Ty::Dimensions => UINT,
                _ => return Err(unsupported("aggregate extraction type")),
            };
            if ty != expected {
                return Err(invalid("aggregate extraction result type"));
            }
        }
        Op::Dx { opcode, callee } => {
            let Data::Function(name) = &ir.value(callee)?.data else {
                return Err(invalid("bad callee"));
            };
            check_dx(ir, i, ty, opcode, name, plan)
                .map_err(|e| e.at(format!("{name} opcode {opcode}")))?;
        }
    }
    Ok(())
}

fn check_dx(ir: &Shader, i: &Inst, ty: Ty, op: u32, name: &str, plan: &mut Plan) -> Result<()> {
    use Ty::{Handle as H, Void};
    let a = &i.args;
    let signature = |family: &str, ret: Ty, params: &[Ty]| -> Result<()> {
        if let (Some((want, _)), Some((got, suffix))) = (
            family.rsplit_once('.'),
            name.strip_prefix("dx.op.").and_then(|n| n.rsplit_once('.')),
        ) {
            if want == got
                && matches!(suffix, "i8" | "i16" | "i64" | "f16" | "f64")
                && family != format!("{got}.{suffix}")
            {
                return Err(unsupported(format!("intrinsic overload {suffix}")));
            }
        }
        if name != format!("dx.op.{family}") || ty != ret || a.len() != params.len() {
            return Err(invalid(format!(
                "expected dx.op.{family} {params:?} -> {ret:?}"
            )));
        }
        for (&id, &want) in a.iter().zip(params) {
            let got = ir.ty(id)?;
            if got != want {
                return Err(invalid(format!(
                    "%{id} has type {got:?}, expected {want:?}"
                )));
            }
        }
        Ok(())
    };
    let handle = |plan: &Plan, id: Id| {
        plan.handles
            .get(&id)
            .copied()
            .ok_or_else(|| invalid(format!("unresolved handle %{id}")))
    };
    if let Some((family, ret, params)) = super::math::signature(op) {
        signature(family, ret, params)?;
        for &id in a {
            ir.defined(id)?;
        }
        return Ok(());
    }
    match op {
        op if super::wave::is_opcode(op) => super::wave::check(ir, i, op, signature)?,
        97..=100 | 108 if ir.geometry.is_some() => {
            super::geometry::check(ir, i, op, signature)?;
        }
        op if super::tessellation::handles(op) && ir.tessellation.is_some() => {
            ir.tessellation
                .as_ref()
                .unwrap()
                .check(ir, i, op, signature)?;
        }
        op if super::graphics::handles(op) && ir.graphics.is_some() => {
            if ir.geometry.is_some() && !matches!(op, 4 | 5) {
                return Err(unsupported("non-geometry graphics intrinsic"));
            }
            super::graphics::check(ir, i, op, plan, signature)?;
        }
        80 | 244..=246 if ir.graphics.is_some() => {
            return Err(unsupported("barrier in vertex or pixel stage"));
        }
        78 | 79 => super::memory::atomic::verify(ir, plan, i, op, ty, signature)?,
        80 | 244..=246 => super::memory::barrier::verify(ir, plan, i, op, signature)?,
        57 => {
            signature("createHandle", H, &[BYTE, UINT, UINT, BOOL])?;
            let class = Class::from_raw(ir.uint(a[0])?).ok_or_else(|| invalid("resource class"))?;
            let range = ir.uint(a[1])?;
            let n = ir
                .resources
                .iter()
                .position(|r| r.class == class && r.id == range)
                .ok_or_else(|| invalid(format!("unknown {class:?} range {range}")))?;
            check_index(ir, n, a[2], a[3])?;
            plan.handles.insert(i.result.unwrap(), n);
        }
        217 => {
            signature("createHandleFromBinding", H, &[Ty::Binding, UINT, BOOL])?;
            let [lo, hi, space, class] = fields(ir, a[0], [UINT, UINT, UINT, BYTE])?;
            let class = Class::from_raw(class).ok_or_else(|| invalid("resource class"))?;
            if lo != hi {
                return Err(unsupported("descriptor array binding"));
            }
            let n = ir
                .resources
                .iter()
                .position(|r| r.class == class && r.space == space && r.register == lo)
                .ok_or_else(|| invalid(format!("unknown binding {class:?} {lo} space {space}")))?;
            check_index(ir, n, a[1], a[2])?;
            plan.unannotated.insert(i.result.unwrap(), n);
        }
        216 => {
            signature("annotateHandle", H, &[H, Ty::Properties])?;
            let n = *plan
                .unannotated
                .get(&a[0])
                .ok_or_else(|| invalid("annotation without a binding handle"))?;
            let r = &plan.access[n];
            let [basic, detail] = fields(ir, a[1], [UINT, UINT])?;
            // Bits 8..11 describe an optional stronger alignment. All loads
            // use individual dwords. Never infer counter/coherence semantics.
            let expected = r.kind.dxil() | if r.class == Class::Uav { 1 << 12 } else { 0 };
            let matches = match r.kind {
                Kind::Texture2d { component }
                | Kind::Texture2dArray { component }
                | Kind::Texture3d { component }
                | Kind::TextureCube { component }
                | Kind::TextureCubeArray { component }
                | Kind::TypedBuffer { component } => {
                    detail & 255 == component && (1..=4).contains(&(detail >> 8))
                }
                Kind::ConstantBuffer { bytes } => detail == bytes,
                Kind::Structured { stride } => detail == stride,
                Kind::AccelerationStructure => basic == expected && detail == 0,
                Kind::Sampler | Kind::Raw => detail == 0,
            };
            if basic & !0xf00 != expected || !matches {
                return Err(invalid(format!(
                    "annotation ({basic:#x}, {detail:#x}) disagrees with {r:?}"
                )));
            }
            plan.handles.insert(i.result.unwrap(), n);
        }
        93..=96 => {
            if ir.graphics.is_some() {
                return Err(invalid("compute invocation ID in a graphics shader"));
            }
            let family = [
                "threadId.i32",
                "groupId.i32",
                "threadIdInGroup.i32",
                "flattenedThreadIdInGroup.i32",
            ][(op - 93) as usize];
            signature(family, UINT, if op == 96 { &[] } else { &[UINT] })?;
            if op != 96 && ir.uint(a[0])? > 2 {
                return Err(invalid("thread id component"));
            }
        }
        59 => {
            let (s, suffix) = overload(ty)?;
            signature(
                &format!("cbufferLoadLegacy.{suffix}"),
                Ty::CBuffer(s),
                &[H, UINT],
            )?;
            let n = handle(plan, a[0])?;
            if plan.access[n].class != Class::Cbv {
                return Err(invalid("expected CBV"));
            }
            ir.defined(a[1])?;
            plan.access[n].read = true;
        }
        68 | 69 | 139 | 140 => {
            let load = matches!(op, 68 | 139);
            let raw = op >= 139;
            let t = if load {
                ty
            } else {
                ir.ty(*a.get(3).ok_or_else(|| invalid("short buffer store"))?)?
            };
            let (s, suffix) = overload(t)?;
            let family = match op {
                68 => "bufferLoad",
                69 => "bufferStore",
                139 => "rawBufferLoad",
                _ => "rawBufferStore",
            };
            let mut params = vec![H, UINT, UINT];
            if !load {
                params.extend([Ty::Scalar(s); 4]);
            }
            if !load || raw {
                params.push(BYTE);
            }
            if raw {
                params.push(UINT);
            }
            signature(
                &format!("{family}.{suffix}"),
                if load { Ty::Resource(s) } else { Void },
                &params,
            )?;
            let n = handle(plan, a[0])?;
            let r = &plan.access[n];
            if !load && r.class != Class::Uav {
                return Err(invalid("store through non-UAV"));
            }
            ir.defined(a[1])?;
            match r.kind {
                Kind::TypedBuffer { component } => {
                    super::typed_buffer::verify_access(ir, i, op, component, s)?;
                    plan.access[n].texel_load |= load;
                }
                Kind::Raw if ir.undef(a[2]) => {}
                Kind::Structured { .. } => ir.defined(a[2])?,
                _ => return Err(invalid("buffer kind or element offset")),
            }
            let mask = if load && !raw {
                15
            } else {
                ir.uint(a[if load { 3 } else { 7 }])?
            };
            if mask == 0 || mask > 15 {
                return Err(invalid("invalid buffer component mask"));
            }
            if raw {
                let align = ir.uint(*a.last().unwrap())?;
                if align < 4 || !align.is_power_of_two() {
                    return Err(unsupported(format!("raw buffer alignment {align}")));
                }
            }
            if load {
                plan.access[n].read = true;
            } else {
                for j in 0..4 {
                    if mask & (1 << j) != 0 {
                        ir.defined(a[3 + j])?;
                    }
                }
                plan.access[n].write = true;
            }
        }
        62 | 66 | 67 | 72 | 73 => return super::texture::verify(ir, plan, i, op, signature),
        op if super::ray_query::is_opcode(op) => {
            return super::ray_query::verify(ir, plan, i, op, signature)
        }
        _ if name.starts_with("dx.op.rayQuery_") || name.starts_with("dx.op.allocateRayQuery") => {
            return Err(unsupported("RayQuery operation outside the DXR 1.1 inline set"))
        }
        _ => return Err(unsupported("DXIL intrinsic")),
    }
    Ok(())
}

fn fields<const N: usize>(ir: &Shader, id: Id, types: [Ty; N]) -> Result<[u32; N]> {
    let mut out = [0; N];
    match &ir.value(id)?.data {
        Data::Zero => {}
        Data::Aggregate(fields) if fields.len() == N => {
            for (i, &field) in fields.iter().enumerate() {
                if ir.ty(field)? != types[i] {
                    return Err(invalid("binding constant field type"));
                }
                out[i] = ir.uint(field)?;
            }
        }
        _ => return Err(invalid("expected constant binding aggregate")),
    }
    Ok(out)
}

fn check_index(ir: &Shader, n: usize, index: Id, nonuniform: Id) -> Result<()> {
    if ir.uint(nonuniform)? != 0 {
        return Err(unsupported("nonuniform descriptor index"));
    }
    if matches!(ir.value(index)?.data, Data::Result) {
        return Err(unsupported("dynamic descriptor index"));
    }
    if ir.uint(index)? != ir.resources[n].register {
        return Err(invalid("descriptor index outside declared range"));
    }
    Ok(())
}

pub(super) fn overload(ty: Ty) -> Result<(Scalar, &'static str)> {
    match ty {
        Ty::Scalar(s) | Ty::Resource(s) | Ty::CBuffer(s) => match s {
            Scalar::U32 => Ok((s, "i32")),
            Scalar::F32 => Ok((s, "f32")),
            _ => Err(unsupported(format!("overload {s:?}"))),
        },
        _ => Err(unsupported(format!("overload {ty:?}"))),
    }
}
