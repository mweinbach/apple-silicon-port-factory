//! Block dispatch preserves the original control graph, with simultaneous
//! phi transfers on each edge. Shader calls and memory effects are emitted
//! in place. An any-hit terminator also exits every enclosing SPIR-V helper.
use super::*;
use memory::Place;

pub(super) struct Body<'a> {
    pub m: &'a Module,
    pub plan: &'a Interface,
    pub decl: String,
    pub out: String,
    pub places: Map<Id, Place>,
    pub resources: Map<Id, Map<Kind, String>>,
    ret: &'static str,
}

impl Body<'_> {
    pub fn stage(&self) -> &Entry {
        &self.plan.stages[self.m.index]
    }
    pub fn guard(&mut self, condition: &str, bit: u32) {
        writeln!(
            self.out,
            "if ({condition}) {{ fault(c,{bit}); {} }}",
            self.ret
        )
        .unwrap();
    }
    pub fn check_exit(&mut self) {
        writeln!(self.out, "if (c.failed || f.exit) {}", self.ret).unwrap();
    }
    pub fn declare(&mut self, t: Id, id: Id) -> Result<()> {
        self.m.logical(t)?;
        writeln!(self.decl, "{} v{id};", self.m.msl_type(t)?).unwrap();
        Ok(())
    }
    fn data(&self, id: Id, callable: bool) -> Result<(String, Layout)> {
        let (s, t) = self.m.ptr(id)?;
        ensure(
            self.m.globals.contains_key(&id)
                && if callable {
                    matches!(s, Sc::CallableDataKHR | Sc::IncomingCallableDataKHR)
                } else {
                    matches!(s, Sc::RayPayloadKHR | Sc::IncomingRayPayloadKHR)
                },
            "shader call variable",
        )?;
        let layout = self.m.logical(t)?;
        Ok((
            format!(
                "Payload{{{},{}u}}",
                self.place(id)?.expr,
                self.plan.signature(&layout)?
            ),
            layout,
        ))
    }
    fn object(&self, id: Id) -> Result<()> {
        let (space, t) = self.m.ptr(id)?;
        ensure(
            space == Sc::Function
                && self.m.ty(t)? == &Ty::HitObject
                && matches!(self.m.model, RayGenerationKHR | ClosestHitKHR | MissKHR),
            "NV hit object",
        )
    }
    fn trace(&mut self, object: Option<Id>, args: &[Id]) -> Result<()> {
        let &[scene, flags, mask, offset, stride, miss, origin, min, dir, max, data] = args else {
            return Err(invalid("trace operands"));
        };
        let m = self.m;
        ensure(
            matches!(m.model, RayGenerationKHR | ClosestHitKHR | MissKHR),
            "trace execution model",
        )?;
        let scene = self.resource(scene, Kind::Scene)?;
        for v in [flags, mask, offset, stride, miss] {
            m.integer(v)?;
        }
        ensure(
            m.is_f32(origin, 3)? && m.is_f32(dir, 3)? && m.is_f32(min, 1)? && m.is_f32(max, 1)?,
            "ray operands",
        )?;
        let (p, layout) = self.data(data, false)?;
        let g = self
            .plan
            .groups
            .as_ref()
            .ok_or_else(|| unsupported("trace needs shader records"))?;
        if object.is_none() {
            let compatible = |i: usize| self.plan.stages[i].incoming.as_ref() == Some(&layout);
            if let Some(i) = m.literal.get(&miss) {
                let index = (i & 65535) as usize;
                ensure(
                    g.miss.get(index).is_some_and(|&j| compatible(j)),
                    format!("miss record {index} absent or payload mismatch"),
                )?;
            } else {
                ensure(
                    g.miss.iter().any(|&i| compatible(i)),
                    "no compatible miss payload",
                )?;
            }
            if m.literal.get(&flags).is_some_and(|f| f & 8 == 0) {
                ensure(
                    g.hit.iter().any(|h| h.closest.is_none_or(compatible)),
                    "no compatible closest-hit payload",
                )?;
            }
        }
        if !m
            .capabilities
            .contains(&Cap::RayTraversalPrimitiveCullingKHR)
        {
            self.guard(&format!("(uint(v{flags}) & 768u) != 0"), 16);
        }
        let ray =
            format!("Ray{{v{origin},v{dir},v{min},v{max},uint(v{flags}),uint(v{mask}) & 255u}}");
        // AGX cannot return the full aggregate from an outlined traversal
        // helper. Use caller-owned storage even when a small program inlines it.
        let call = format!("c,{scene},{ray},uint(v{offset}),uint(v{stride}),uint(v{miss}),{p}");
        if let Some(o) = object {
            self.object(o)?;
            writeln!(self.out, "trace_ray<D>(v{o},{call});").unwrap();
        } else {
            writeln!(
                self.out,
                "{{ Hit h; trace_ray<D>(h,{call}); if (!c.failed) execute<D>(c,h,{p}); }}"
            )
            .unwrap();
        }
        self.check_exit();
        Ok(())
    }
    fn invoke(&mut self, t: Id, id: Id, target: Id, args: &[Id]) -> Result<()> {
        let m = self.m;
        let f = m.funcs.get(&target).ok_or_else(|| invalid("call target"))?;
        ensure(f.ret == t && f.params.len() == args.len(), "call signature")?;
        let mut call = format!("fn{target}<D>(c,f,g");
        for (&param, &v) in f.params.iter().zip(args) {
            ensure(m.tid(param)? == m.tid(v)?, "call parameter type")?;
            if matches!(m.value(param)?, Ty::Pointer(Sc::Function, _)) {
                write!(call, ",{}", self.place(v)?.expr).unwrap();
            } else {
                write!(call, ",v{v}").unwrap();
            }
        }
        if m.ty(t)? != &Ty::Void {
            self.declare(t, id)?;
            write!(self.out, "v{id} = ").unwrap();
        }
        writeln!(self.out, "{call});").unwrap();
        self.check_exit();
        Ok(())
    }
    fn instruction(&mut self, i: &Inst) -> Result<()> {
        use Op::*;
        let m = self.m;
        match (i.op, i.a.as_slice()) {
            (SelectionMerge | LoopMerge, _) => {}
            (Phi, [t, id, ..]) => {
                ensure(!matches!(m.ty(*t)?, Ty::Pointer(..)), "pointer phi")?;
                self.declare(*t, *id)?;
            }
            (Variable, [t, id, s, init @ ..]) => self.local(*t, *id, *s, init)?,
            (AccessChain | InBoundsAccessChain, [_, id, base, indices @ ..]) => {
                self.access(*id, *base, indices)?
            }
            (Load, [_, id, ptr, flags @ ..]) => self.transfer(*ptr, *id, false, flags)?,
            (Store, [ptr, v, flags @ ..]) => self.transfer(*ptr, *v, true, flags)?,
            (ConvertUToPtr, &[t, id, x]) => {
                ensure(
                    m.physical
                        && m.ptr(id)?.0 == Sc::PhysicalStorageBuffer
                        && m.value(x)? == &Ty::U64,
                    "physical pointer conversion",
                )?;
                self.declare(t, id)?;
                writeln!(self.out, "v{id} = v{x};").unwrap();
            }
            (CompositeInsert, [t, id, x, base, path @ ..]) => {
                let (field, suffix) = m.component_path(*t, path)?;
                ensure(m.tid(*base)? == *t && m.tid(*x)? == field, "insert type")?;
                self.declare(*t, *id)?;
                writeln!(self.out, "v{id} = v{base}; v{id}{suffix} = v{x};").unwrap();
            }
            (CopyLogical, &[t, id, x]) => {
                let layout = m.logical(t)?;
                ensure(layout == m.logical(m.tid(x)?)?, "logical copy shape")?;
                self.declare(t, id)?;
                for (_, s, _) in m.leaves(t, &layout)? {
                    writeln!(self.out, "v{id}{s} = v{x}{s};").unwrap();
                }
            }
            (FunctionCall, [t, id, target, args @ ..]) => self.invoke(*t, *id, *target, args)?,
            (SampledImage, &[t, id, image, sampler]) => self.combine(t, id, image, sampler)?,
            (ImageSampleExplicitLod, &[t, id, image, uv, 2, lod]) => {
                self.sample(t, id, image, uv, lod)?
            }
            (ImageWrite, &[im, xy, v]) | (ImageWrite, &[im, xy, v, 0]) => {
                self.write_image(im, xy, v)?
            }
            (TraceRayKHR, args) => self.trace(None, args)?,
            (HitObjectTraceRayNV, [o, args @ ..]) => self.trace(Some(*o), args)?,
            (HitObjectExecuteShaderNV, &[o, data]) => {
                self.object(o)?;
                let (p, layout) = self.data(data, false)?;
                ensure(
                    self.plan
                        .stages
                        .iter()
                        .any(|e| e.model == MissKHR as u32 && e.incoming.as_ref() == Some(&layout)),
                    "no compatible deferred miss",
                )?;
                writeln!(self.out, "execute<D>(c,v{o},{p});").unwrap();
                self.check_exit();
            }
            (HitObjectIsHitNV | HitObjectIsMissNV | HitObjectGetInstanceIdNV, &[t, id, o]) => {
                self.object(o)?;
                self.declare(t, id)?;
                self.guard(&format!("!v{o}.state"), 32);
                if i.op == HitObjectGetInstanceIdNV {
                    m.integer(id)?;
                    self.guard(&format!("v{o}.state != 2"), 32);
                    writeln!(self.out, "v{id} = {}(v{o}.instance);", m.msl_type(t)?).unwrap();
                } else {
                    ensure(m.ty(t)? == &Ty::Bool, "hit test type")?;
                    let state = if i.op == HitObjectIsHitNV { 2 } else { 1 };
                    writeln!(self.out, "v{id} = v{o}.state == {state};").unwrap();
                }
            }
            (ReorderThreadWithHitObjectNV | ReorderThreadWithHintNV, args) => {
                ensure(
                    m.model == RayGenerationKHR
                        && m.capabilities.contains(&Cap::ShaderInvocationReorderNV),
                    "NV reorder stage/capability",
                )?;
                let hints = if i.op == ReorderThreadWithHitObjectNV {
                    let (o, tail) = args
                        .split_first()
                        .ok_or_else(|| invalid("missing hit object"))?;
                    self.object(*o)?;
                    tail
                } else {
                    ensure(args.len() == 2, "missing reorder hint")?;
                    args
                };
                ensure(matches!(hints.len(), 0 | 2), "reorder hint pair")?;
                for &v in hints {
                    m.integer(v)?;
                }
                // SPV_NV_shader_invocation_reorder leaves scheduling to the
                // implementation. Subgroup-observable operations are refused.
                self.out
                    .push_str("// Keep this invocation on its current lane.\n");
            }
            (ExecuteCallableKHR, &[index, data]) => {
                ensure(
                    m.value(index)? == &Ty::U32,
                    "callable record index must be u32",
                )?;
                ensure(
                    matches!(
                        m.model,
                        RayGenerationKHR | ClosestHitKHR | MissKHR | CallableKHR
                    ),
                    "callable execution model",
                )?;
                let (p, layout) = self.data(data, true)?;
                let g = self
                    .plan
                    .groups
                    .as_ref()
                    .ok_or_else(|| unsupported("callable table"))?;
                let ok = |i: usize| self.plan.stages[i].incoming.as_ref() == Some(&layout);
                ensure(
                    if let Some(&j) = m.literal.get(&index) {
                        g.callable.get(j as usize).is_some_and(|&i| ok(i))
                    } else {
                        g.callable.iter().any(|&i| ok(i))
                    },
                    "callable index or data mismatch",
                )?;
                writeln!(self.out, "call_stage<D>(c,uint(v{index}),{p});").unwrap();
                self.check_exit();
            }
            (ReportIntersectionKHR, &[t, id, dist, kind]) => {
                ensure(
                    m.model == IntersectionKHR && m.ty(t)? == &Ty::Bool && m.is_f32(dist, 1)?,
                    "report stage/type",
                )?;
                ensure(m.value(kind)? == &Ty::U32, "report kind must be u32")?;
                self.declare(t, id)?;
                writeln!(
                    self.out,
                    "v{id} = report_hit<D>(c,f,v{dist},uint(v{kind}));"
                )
                .unwrap();
                self.check_exit();
                for &v in m.globals.keys() {
                    if m.ptr(v)?.0 == Sc::Input && m.builtin(v)? == BuiltIn::RayTmaxKHR {
                        writeln!(self.out, "g.p{v}[0] = as_type<uint>(f.h.t);").unwrap();
                    }
                }
            }
            (op, [t, id, args @ ..]) => {
                ensure(
                    !matches!(m.ty(*t)?, Ty::Pointer(..)),
                    "unhandled pointer operation",
                )?;
                self.declare(*t, *id)?;
                let expr = m.expr(op, *t, args)?;
                writeln!(self.out, "v{id} = {expr};").unwrap();
            }
            _ => return Err(unsupported(format!("instruction {:?} or operands", i.op))),
        }
        Ok(())
    }

    fn edge(&mut self, f: &Func, from: Id, to: Id) -> Result<()> {
        let b = f
            .blocks
            .iter()
            .find(|b| b.label == to)
            .ok_or_else(|| invalid("branch target"))?;
        self.out.push_str("{\n");
        let phis = b.code.iter().take_while(|i| i.op == Op::Phi);
        for i in phis.clone() {
            let v = i.a[2..]
                .chunks_exact(2)
                .find(|p| p[1] == from)
                .ok_or_else(|| invalid("phi source"))?[0];
            writeln!(self.out, "auto phi{} = v{v};", i.a[1]).unwrap();
        }
        for i in phis {
            writeln!(self.out, "v{0} = phi{0};", i.a[1]).unwrap();
        }
        writeln!(self.out, "pc = {to}u; continue; }}").unwrap();
        Ok(())
    }
    fn block(&mut self, f: &Func, b: &Block) -> Result<()> {
        let m = self.m;
        let from = b.label;
        writeln!(self.out, "case {from}u: {{").unwrap();
        let (end, body) = b.code.split_last().ok_or_else(|| invalid("empty block"))?;
        for i in body {
            self.instruction(i)?;
        }
        match (end.op, end.a.as_slice()) {
            (Op::Return, []) => {
                ensure(m.ty(f.ret)? == &Ty::Void, "void return")?;
                self.out.push_str("return;\n");
            }
            (Op::ReturnValue, &[v]) => {
                ensure(
                    m.tid(v)? == f.ret && m.ty(f.ret)? != &Ty::Void,
                    "return type",
                )?;
                writeln!(self.out, "return v{v};").unwrap();
            }
            (Op::IgnoreIntersectionKHR | Op::TerminateRayKHR, []) => {
                ensure(m.model == AnyHitKHR, "any-hit terminator outside any-hit")?;
                let action = if end.op == Op::IgnoreIntersectionKHR {
                    0
                } else {
                    2
                };
                writeln!(self.out, "f.action = {action}; f.exit = true; {}", self.ret).unwrap();
            }
            (Op::Branch, &[to]) => self.edge(f, from, to)?,
            (Op::BranchConditional, [cond, t, e, ..]) => {
                ensure(m.value(*cond)? == &Ty::Bool, "branch condition")?;
                write!(self.out, "if (v{cond}) ").unwrap();
                self.edge(f, from, *t)?;
                self.edge(f, from, *e)?;
            }
            (Op::Switch, [v, default, arms @ ..]) => {
                m.integer(*v)?;
                writeln!(self.out, "switch (uint(v{v})) {{").unwrap();
                let mut keys = Set::new();
                for arm in arms.chunks_exact(2) {
                    ensure(keys.insert(arm[0]), "duplicate switch key")?;
                    write!(self.out, "case {}u: ", arm[0]).unwrap();
                    self.edge(f, from, arm[1])?;
                }
                self.out.push_str("default: ");
                self.edge(f, from, *default)?;
                self.out.push_str("}\n");
            }
            _ => return Err(invalid("block terminator")),
        }
        self.out.push_str("}\n");
        Ok(())
    }
}

impl Module {
    fn prototype(&self, f: &Func) -> Result<String> {
        ensure(
            !matches!(self.ty(f.ret)?, Ty::Pointer(..)),
            "pointer return",
        )?;
        let mut proto = format!(
            "template<uint D> inline {} fn{}(thread Context& c, thread Frame& f, thread Vars& g",
            self.msl_type(f.ret)?,
            f.id
        );
        for &id in &f.params {
            let ty = match self.value(id)? {
                Ty::Pointer(Sc::Function, t) => {
                    self.logical(*t)?;
                    "thread uint*".into()
                }
                Ty::Pointer(..) => return Err(unsupported("non-function pointer parameter")),
                _ => {
                    self.logical(self.tid(id)?)?;
                    self.msl_type(self.tid(id)?)?
                }
            };
            write!(proto, ", {ty} v{id}").unwrap();
        }
        proto.push(')');
        Ok(proto)
    }
    pub fn functions(&self, plan: &Interface) -> Result<String> {
        let mut out = String::new();
        for f in self.funcs.values() {
            writeln!(out, "{};", self.prototype(f)?).unwrap();
        }
        let constants = self.constants_msl()?;
        for f in self.funcs.values() {
            let ret = if self.ty(f.ret)? == &Ty::Void {
                "return;"
            } else {
                "return {};"
            };
            let mut b = Body {
                m: self,
                plan,
                decl: String::new(),
                out: String::new(),
                places: Map::new(),
                resources: Map::new(),
                ret,
            };
            for block in &f.blocks {
                b.block(f, block)?;
            }
            writeln!(out,"{} {{\n{constants}{}uint pc = {}u;\nwhile (true) {{ switch (pc) {{\n{}default: fault(c,32); {ret}\n}} }}\n}}",self.prototype(f)?,b.decl,f.blocks[0].label,b.out).unwrap();
        }
        Ok(out)
    }
}
