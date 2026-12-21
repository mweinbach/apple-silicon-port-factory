//! Marshal Vulkan system values and wire the finite Metal call graph.
use super::*;

impl Module {
    fn builtin_source(&self, id: Id) -> Result<String> {
        use BuiltIn::*;
        let b = self.builtin(id)?;
        let t = self.ptr(id)?.1;
        let ty = self.msl_type(t)?;
        let hit = matches!(self.model, ClosestHitKHR | AnyHitKHR | IntersectionKHR);
        let ray = hit || self.model == MissKHR;
        let confirmed = matches!(self.model, ClosestHitKHR | AnyHitKHR);
        let (expr, expected) = match b {
            LaunchIdKHR => ("c.id", "uint3"),
            LaunchSizeKHR => ("c.size", "uint3"),
            WorldRayOriginKHR if ray => ("f.h.r.origin", "float3"),
            WorldRayDirectionKHR if ray => ("f.h.r.direction", "float3"),
            RayTminKHR if ray => ("f.h.r.tmin", "float"),
            RayTmaxKHR if ray => ("f.h.t", "float"),
            IncomingRayFlagsKHR if ray => ("f.h.r.flags", "integer"),
            CullMaskKHR if ray && self.capabilities.contains(&Cap::RayCullMaskKHR) => {
                ("f.h.r.mask", "integer")
            }
            ObjectRayOriginKHR if hit => ("f.h.origin", "float3"),
            ObjectRayDirectionKHR if hit => ("f.h.direction", "float3"),
            ObjectToWorldKHR if hit => ("f.h.objectToWorld", "float4x3"),
            WorldToObjectKHR if hit => ("f.h.worldToObject", "float4x3"),
            InstanceId if hit => ("f.h.instance", "integer"),
            InstanceCustomIndexKHR if hit => ("f.h.custom", "integer"),
            RayGeometryIndexKHR if hit => ("f.h.geometry", "integer"),
            PrimitiveId if hit => ("f.h.primitive", "integer"),
            HitKindKHR if confirmed => ("f.h.kind", "integer"),
            HitTriangleVertexPositionsKHR
                if confirmed && self.capabilities.contains(&Cap::RayTracingPositionFetchKHR) =>
            {
                ensure(
                    matches!(self.ty(t)?,Ty::Array(e,3) if self.msl_type(*e)?=="float3"),
                    "triangle position shape",
                )?;
                return Ok(format!("if (!f.h.positions) {{ fault(c,64); return; }}\nfor (uint i=0;i<9;++i) g.p{id}[i]=as_type<uint>(f.h.positions[i]);\n"));
            }
            _ => return Err(unsupported(format!("builtin {b:?} in {:?}", self.model))),
        };
        let mut out = String::new();
        if expected == "integer" {
            ensure(
                matches!(self.ty(t)?, Ty::I32 | Ty::U32),
                "integer ray builtin",
            )?;
            writeln!(out, "g.p{id}[0] = {expr};").unwrap();
        } else {
            ensure(ty == expected, format!("builtin {b:?} requires {expected}"))?;
            out.push_str(&self.copy_words(
                t,
                &self.logical(t)?,
                &format!("g.p{id}"),
                expr,
                true,
            )?);
        }
        Ok(out)
    }

    fn stage(&self, plan: &Interface) -> Result<String> {
        let mut out = format!("namespace stage{} {{\n", self.index);
        // Buffer-only structs with runtime tails never become SSA values.
        for &t in &self.type_order {
            if let Ty::Struct(fields) = self.ty(t)? {
                if self.logical(t).is_err() {
                    continue;
                }
                writeln!(out, "struct {} {{", self.msl_type(t)?).unwrap();
                for (i, &field) in fields.iter().enumerate() {
                    writeln!(out, "{} f{i};", self.msl_type(field)?).unwrap();
                }
                out.push_str("};\n");
            }
        }
        out.push_str("struct Vars {\n");
        let mut setup = String::new();
        if let Some(layout) = &plan.stages[self.index].incoming {
            let shape = plan.signature(layout)?;
            writeln!(
                setup,
                "if (f.payload.shape != {shape}u) {{ fault(c,4); return; }}"
            )
            .unwrap();
        }
        let mut constants = false;
        for (&id, init) in &self.globals {
            let (s, t) = self.ptr(id)?;
            if !matches!(
                s,
                Sc::Input | Sc::Private | Sc::RayPayloadKHR | Sc::CallableDataKHR
            ) {
                continue;
            }
            let layout = self.logical(t)?;
            let n = layout.words()?;
            writeln!(out, "uint p{id}[{n}];").unwrap();
            if s == Sc::Input {
                setup.push_str(&self.builtin_source(id)?);
            } else if let Some(v) = init {
                ensure(
                    self.tid(*v)? == t && self.constants.iter().any(|i| i.a[1] == *v),
                    "global initializer",
                )?;
                constants = true;
                setup.push_str(&self.copy_words(
                    t,
                    &layout,
                    &format!("g.p{id}"),
                    &format!("v{v}"),
                    true,
                )?);
            } else {
                writeln!(setup, "fresh(g.p{id},{n});").unwrap();
            }
        }
        out.push_str("};\n");
        out.push_str(&self.functions(plan)?);
        out.push_str(
            "template<uint D> inline void invoke(thread Context& c, thread Frame& f) {\nVars g;\n",
        );
        if constants {
            out.push_str(&self.constants_msl()?);
        }
        writeln!(out, "{setup}fn{}<D>(c,f,g);\n}}\n}}", self.entry).unwrap();
        Ok(out)
    }
}

fn arguments(plan: &Interface, g: &Groups, max_depth: u32) -> String {
    let mut out=String::from("struct Span { ulong address, bytes; };\nstruct Scene { PFAccelerationStructure as; ulong instances; };\nstatic_assert(__builtin_offsetof(Scene,instances)==64);\nstruct Args {\ndevice atomic_uint* status; const device Span* physical; ulong physicalCount; const device Span* records; ulong recordCount; device uint* invocations; ulong invocationCount, gridXY, gridZ;\n");
    for (i, b) in plan.bindings.iter().enumerate() {
        let ty = match b.kind {
            Kind::Scene => "const device Scene*".into(),
            Kind::Uniform | Kind::Storage | Kind::Push => "Span".into(),
            Kind::StorageImage => format!("array<texture2d<float,access::write>,{}>", b.count),
            Kind::Texture => format!("array<texture2d<float,access::sample>,{}>", b.count),
            Kind::Sampler => format!("array<sampler,{}>", b.count),
        };
        writeln!(out, "{ty} b{i};").unwrap();
    }
    out.push_str("};\n");
    for (i, b) in plan.bindings.iter().enumerate() {
        writeln!(
            out,
            "static_assert(__builtin_offsetof(Args,b{i}) == {});",
            b.word * 8
        )
        .unwrap();
    }
    writeln!(
        out,
        "static_assert(sizeof(Args) == {});",
        plan.argument_words * 8
    )
    .unwrap();
    let hit_base = 1 + g.miss.len();
    let call_base = hit_base + g.hit.len();
    let triangles = g.hit.iter().all(|h| h.intersection.is_none());
    writeln!(out,"enum : uint {{ maxDepth={max_depth}, missCount={}, hitBase={hit_base}, hitCount={}, callBase={call_base}, callCount={}, triangleOnly={}, needPositions={} }};",
        g.miss.len(),g.hit.len(),g.callable.len(),u8::from(triangles),u8::from(plan.triangle_positions)).unwrap();
    out
}

fn routers(g: &Groups) -> String {
    let mut out = String::from("inline bool procedural(uint r) { switch (r) {\n");
    let base = 1 + g.miss.len();
    for (i, h) in g.hit.iter().enumerate() {
        if h.intersection.is_some() {
            writeln!(out, "case {}u: return true;", base + i).unwrap();
        }
    }
    out.push_str("default: return false; } }\n");
    for kind in ["miss", "closest", "any", "intersection", "callable"] {
        writeln!(out,"template<uint D> inline void run_{kind}(thread Context& c, thread Frame& f) {{ switch (f.h.record) {{").unwrap();
        let mut case = |record: usize, id: Option<usize>| {
            write!(out, "case {record}u: ").unwrap();
            if let Some(i) = id {
                write!(out, "stage{i}::invoke<D>(c,f); ").unwrap();
            }
            out.push_str("return;\n");
        };
        match kind {
            "miss" => {
                for (i, &s) in g.miss.iter().enumerate() {
                    case(1 + i, Some(s));
                }
            }
            "callable" => {
                for (i, &s) in g.callable.iter().enumerate() {
                    case(base + g.hit.len() + i, Some(s));
                }
            }
            _ => {
                for (i, h) in g.hit.iter().enumerate() {
                    case(
                        base + i,
                        match kind {
                            "closest" => h.closest,
                            "any" => h.any,
                            _ => h.intersection,
                        },
                    );
                }
            }
        }
        out.push_str("default: fault(c,2); return; } }\n");
    }
    out
}

fn invocation(plan: &Interface) -> Result<String> {
    let entry = &plan.stages[0];
    let (shape, n) = if let Some(l) = &entry.incoming {
        (plan.signature(l)?, l.words()?)
    } else {
        (0, 0)
    };
    let attr = entry
        .attribute
        .as_ref()
        .map(Layout::words)
        .transpose()?
        .unwrap_or(0);
    let mut out = format!(
        "ulong idx = id.x + ulong(size.x)*(id.y + ulong(size.y)*id.z);
if (!a.invocations || idx >= a.invocationCount) {{ fault(c,1); return; }}
device uint* w = a.invocations + idx*{INVOCATION_WORDS}ul;
f.h.r.origin = as_type<float3>(uint3(w[0],w[1],w[2]));
f.h.r.tmin = as_type<float>(w[3]);
f.h.r.direction = as_type<float3>(uint3(w[4],w[5],w[6]));
f.h.r.tmax = f.h.t = as_type<float>(w[7]);
f.h.origin = as_type<float3>(uint3(w[8],w[9],w[10]));
f.h.r.flags = w[11];
f.h.direction = as_type<float3>(uint3(w[12],w[13],w[14]));
f.h.r.mask = w[15];
f.h.instance=w[16]; f.h.custom=w[17]; f.h.geometry=w[18]; f.h.primitive=w[19]; f.h.kind=w[20];
for (uint i=0;i<4;++i) {{
    f.h.objectToWorld[i]=as_type<float3>(uint3(w[24+3*i],w[25+3*i],w[26+3*i]));
    f.h.worldToObject[i]=as_type<float3>(uint3(w[36+3*i],w[37+3*i],w[38+3*i]));
}}
f.h.positions=reinterpret_cast<const device float*>(w+48);
for (uint i=0;i<{attr};++i) f.scratch[i]=f.h.attr[i]=w[57+i];
uint data[{PAYLOAD_WORDS}];
for (uint i=0;i<{n};++i) data[i]=w[65+i];
f.payload=Payload{{data,{shape}u}};
f.action=1;
stage0::invoke<0>(c,f);
if (c.failed) return;
for (uint i=0;i<{n};++i) w[65+i]=data[i];\n"
    );
    if entry.model == AnyHitKHR as u32 {
        out.push_str("w[21]=f.action;\n");
    }
    if entry.model == IntersectionKHR as u32 {
        writeln!(out, "for (uint i=0;i<{attr};++i) w[57+i]=f.scratch[i];").unwrap();
    }
    Ok(out)
}

pub(super) fn emit(modules: &[Module], plan: &Interface, name: &str, max_depth: u32) -> Result<String> {
    let empty = Groups::default();
    let g = plan.groups.as_ref().unwrap_or(&empty);
    let mut out=String::from("#include <metal_stdlib>\n#include <metal_raytracing>\nusing namespace metal;\nusing namespace metal::raytracing;\n");
    out.push_str(include_str!(
        "../../../native_dxil/ray_query/acceleration.metal"
    ));
    out.push_str(include_str!("../../../native_dxil/ray_query/query.metal"));
    out.push_str(&arguments(plan, g, max_depth));
    out.push_str(include_str!("runtime.metal"));
    for m in modules {
        out.push_str(&m.stage(plan)?);
    }
    out.push_str(&routers(g));
    writeln!(out,"kernel void {name}(constant Args& a [[buffer(0)]], uint3 id [[thread_position_in_grid]], uint3 size [[threads_per_grid]]) {{
Context c = {{&a,id,size,false}};
if (wide(size.x,size.y) != a.gridXY || size.z != a.gridZ) {{ fault(c,128); return; }}
Frame f = {{}};").unwrap();
    if plan.record_min_bytes.iter().any(|&n| n != 0) {
        writeln!(
            out,
            "if (!a.records || a.recordCount != {}ul) {{ fault(c,2); return; }}",
            plan.record_min_bytes.len()
        )
        .unwrap();
    }
    if plan.groups.is_some() {
        out.push_str("stage0::invoke<0>(c,f);\n");
    } else {
        out.push_str(&invocation(plan)?);
    }
    out.push_str(
        "if (!c.failed) atomic_fetch_add_explicit(a.status+1,1u,memory_order_relaxed);\n}\n",
    );
    Ok(out)
}
