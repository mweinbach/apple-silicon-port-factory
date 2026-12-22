//! Use the pinned Naga writer for ordinary functions, including all original
//! expressions, branches, loops and texture operations. Give its aggregate
//! types stable names and check the pass-through parameter order before
//! calling the body. Only the patch interface is handwritten.
use super::*;
use crate::spirv_metal as sm;
use naga::{
    AddressSpace as A, ArraySize, Handle, Module, Scalar, Type, TypeInner as Ty, VectorSize,
};
use std::{collections::BTreeMap, fmt::Write};

fn aggregate(h: Handle<Type>) -> String {
    format!("pfType{}x", h.index())
}
fn member(i: u32) -> String {
    format!("pfMember{i}x")
}
pub(super) fn vector(n: u32) -> String {
    if n == 1 {
        "float".into()
    } else {
        format!("float{n}")
    }
}
fn mask(n: u32) -> &'static str {
    ["", ".x", ".xy", ".xyz", ""][n as usize]
}
fn poison(n: u32) -> String {
    format!("{}(as_type<float>(0x7fc00000u))", vector(n))
}

fn names(m: &mut Module) {
    let mut types = Vec::new();
    for (h, t) in m.types.iter() {
        if !matches!(t.inner, Ty::Array { .. } | Ty::Struct { .. }) {
            continue;
        }
        let mut t = t.clone();
        t.name = Some(aggregate(h));
        if let Ty::Struct { members, .. } = &mut t.inner {
            for (index, v) in members.iter_mut().enumerate() {
                v.name = Some(member(index as u32));
            }
        }
        types.push((h, t));
    }
    for (h, t) in types {
        m.types.replace(h, t);
    }
}

fn array(m: &Module, h: Handle<Type>) -> Result<(Handle<Type>, u32)> {
    match m.types[h].inner {
        Ty::Array {
            base,
            size: ArraySize::Constant(n),
            ..
        } => Ok((base, n.get())),
        _ => Err(unsupported("expected fixed tessellation array")),
    }
}

// Metal's native arrays have no arbitrary stride. Check real struct sizes
// and offsets again in the Metal compiler (including nested uniform blocks).
fn uniform(m: &Module, h: Handle<Type>, checks: &mut String) -> Result<u32> {
    let ty = &m.types[h].inner;
    let bytes = ty.size(m.to_ctx());
    match ty {
        Ty::Scalar(s) | Ty::Vector { scalar: s, .. }
            if matches!(*s, Scalar::F32 | Scalar::U32 | Scalar::I32) => {}
        Ty::Atomic(s) if matches!(*s, Scalar::U32 | Scalar::I32) => {}
        Ty::Matrix {
            columns: VectorSize::Quad,
            rows: VectorSize::Quad,
            scalar: Scalar::F32,
        } => {}
        Ty::Array {
            base,
            stride,
            size: ArraySize::Constant(_),
        } => {
            let size = uniform(m, *base, checks)?;
            let natural = if matches!(
                m.types[*base].inner,
                Ty::Vector {
                    size: VectorSize::Tri,
                    ..
                }
            ) {
                16
            } else {
                size
            };
            if *stride != natural {
                return Err(unsupported("non-native uniform array stride"));
            }
            writeln!(
                checks,
                "static_assert(sizeof({}) == {bytes}, \"uniform array\");",
                aggregate(h)
            )
            .unwrap();
        }
        Ty::Struct { members, .. } => {
            for (i, v) in members.iter().enumerate() {
                uniform(m, v.ty, checks)?;
                writeln!(
                    checks,
                    "static_assert(__builtin_offsetof({}, {}) == {}, \"uniform offset\");",
                    aggregate(h),
                    member(i as u32),
                    v.offset
                )
                .unwrap();
            }
            writeln!(
                checks,
                "static_assert(sizeof({}) == {bytes}, \"uniform size\");",
                aggregate(h)
            )
            .unwrap();
        }
        _ => return Err(unsupported("tessellation uniform layout")),
    }
    Ok(bytes)
}

struct Port {
    name: String,
    ty: String,
    field: Field,
    member: String,
}

impl Port {
    fn new(
        m: &Module,
        h: Handle<Type>,
        name: String,
        io: &import::Io,
        control: bool,
        ns: &str,
    ) -> Result<Self> {
        use Semantic::*;
        let semantic = io.semantic;
        let mut elem = h;
        let mut points = None;
        if semantic.point_slot().is_some() && (control || io.input) {
            let (e, n) = array(m, h)?;
            elem = e;
            points = Some(n);
        }
        let mut suffix = String::new();
        if let Some(index) = io.position_member {
            let Ty::Struct { members, .. } = &m.types[elem].inner else {
                return Err(invalid("expected position block"));
            };
            elem = members
                .get(index as usize)
                .ok_or_else(|| invalid("position member index"))?
                .ty;
            suffix = format!(".{}", member(index));
        }
        let (components, scalar) = match m.types[elem].inner {
            Ty::Scalar(Scalar::I32)
                if matches!(semantic, Invocation | Primitive | PatchVertices) =>
            {
                (1, "int".into())
            }
            Ty::Scalar(Scalar::U32)
                if matches!(semantic, Invocation | Primitive | PatchVertices) =>
            {
                (1, "uint".into())
            }
            _ if matches!(semantic, Invocation | Primitive | PatchVertices) => {
                return Err(invalid("expected 32-bit integer builtin"))
            }
            Ty::Scalar(Scalar::F32) => (1, vector(1)),
            Ty::Vector {
                size,
                scalar: Scalar::F32,
            } if !matches!(semantic, Outer | Inner) => (size as u32, vector(size as u32)),
            Ty::Array { .. } if matches!(semantic, Outer | Inner) => {
                let (base, n) = array(m, elem)?;
                if m.types[base].inner != Ty::Scalar(Scalar::F32) {
                    return Err(invalid("non-float levels"));
                }
                (n, String::new())
            }
            _ => return Err(unsupported(format!("tessellation type for {semantic:?}"))),
        };
        let ty = if matches!(m.types[h].inner, Ty::Struct { .. } | Ty::Array { .. }) {
            format!("{ns}::{}", aggregate(h))
        } else {
            scalar
        };
        Ok(Self {
            name,
            ty,
            field: Field {
                semantic,
                components,
                points,
            },
            member: suffix,
        })
    }
    fn point(&self) -> String {
        format!("{}.inner[i]{}", self.name, self.member)
    }
    fn value(&self) -> String {
        format!("{}{}", self.name, self.member)
    }

    fn input(&self, out: &mut String, control: bool, slots: u32, domain: Option<Domain>) {
        use Semantic::*;
        let Field {
            semantic: s,
            components: n,
            points,
        } = self.field;
        if let Some(count) = points {
            let slot = s.point_slot().unwrap();
            let src = if control {
                format!("vertices[(record * count + i) * {slots}u + {slot}u]")
            } else {
                format!("patches[points + i * width + {slot}u]")
            };
            // A declared array can be larger than the live patch. Do not
            // read adjacent patches, including on whole-array SPIR-V loads.
            writeln!(
                out,
                "    for (uint i=0; i<{count}u; ++i) {} = i<count ? {src}{} : {};",
                self.point(),
                mask(n),
                poison(n)
            )
            .unwrap();
            return;
        }
        let rhs = match s {
            Invocation => "lane".into(),
            Primitive => "pid".into(),
            PatchVertices => "count".into(),
            TessCoord if matches!(domain, Some(Domain::Quad | Domain::Isoline)) => {
                "float3(coord,0.0f)".into()
            }
            TessCoord => "coord".into(),
            Patch(_) => format!("patches[base + {}u]{}", s.patch_slot().unwrap(), mask(n)),
            Outer | Inner => {
                writeln!(
                    out,
                    "    for (uint i=0; i<{n}u; ++i) {}.inner[i] = patches[base + {}u][i];",
                    self.name,
                    s.patch_slot().unwrap()
                )
                .unwrap();
                return;
            }
            _ => unreachable!("checked field"),
        };
        writeln!(out, "    {} = {rhs};", self.value()).unwrap();
    }

    fn initialize(&self, out: &mut String) {
        // Unwritten source components are unspecified. Use a quiet NaN
        // solely for those holes, never read uninitialized Metal storage.
        let Field {
            semantic: s,
            components: n,
            points,
        } = self.field;
        if let Some(count) = points {
            writeln!(
                out,
                "    for (uint i=0; i<{count}u; ++i) {} = {};",
                self.point(),
                poison(n)
            )
            .unwrap();
        } else if matches!(s, Semantic::Outer | Semantic::Inner) {
            writeln!(
                out,
                "    for (uint i=0; i<{n}u; ++i) {}.inner[i] = {};",
                self.name,
                poison(1)
            )
            .unwrap();
        } else {
            writeln!(out, "    {} = {};", self.value(), poison(n)).unwrap();
        }
    }

    fn store(&self, out: &mut String, control: bool) {
        use Semantic::*;
        let Field {
            semantic: s,
            components: n,
            points,
        } = self.field;
        if let Some(count) = points {
            writeln!(
                out,
                "    for (uint i=0; i<{count}u; ++i) patches[points + i * width + {}u]{} = {};",
                s.point_slot().unwrap(),
                mask(n),
                self.point()
            )
            .unwrap();
        } else if control {
            let slot = s.patch_slot().unwrap();
            if matches!(s, Outer | Inner) {
                writeln!(
                    out,
                    "    for (uint i=0; i<{n}u; ++i) patches[base + {slot}u][i] = {}.inner[i];",
                    self.name
                )
                .unwrap();
            } else {
                writeln!(
                    out,
                    "    patches[base + {slot}u]{} = {};",
                    mask(n),
                    self.value()
                )
                .unwrap();
            }
        } else {
            let dest = match s {
                Position => "position".to_owned(),
                Location(l) => format!("loc{l}"),
                _ => unreachable!("checked field"),
            };
            writeln!(out, "    result.{dest} = {};", self.value()).unwrap();
        }
    }
}

/// A resource argument of an entry point and of the functions it calls.
pub(super) struct Param {
    pub ty: String,
    pub name: String,
    pub space: &'static str,
    pub slot: u32,
}

impl Param {
    pub fn entry(&self) -> String {
        format!("{} {} [[{}({})]]", self.ty, self.name, self.space, self.slot)
    }
    pub fn plain(&self) -> String {
        format!("{} {}", self.ty, self.name)
    }
}

/// One stage's original body in its namespace, and what its callers must supply.
#[derive(Default)]
pub(super) struct Wrapper {
    ns: &'static str,
    inputs: Vec<Port>,
    outputs: Vec<Port>,
    args: Vec<String>,
    pub params: Vec<Param>,
    checks: String,
    buffers: u32,
    textures: u32,
    samplers: u32,
}

impl Wrapper {
    fn resource(
        &mut self,
        shader: &sm::PreparedShader<'_>,
        m: &Module,
        v: &naga::GlobalVariable,
        name: &str,
        ns: &str,
    ) -> Result<Resource> {
        use ResourceKind::*;
        let (kind, space, slot, ty, bytes, writable) = match (&v.space, &m.types[v.ty].inner) {
            (A::Uniform | A::Immediate, Ty::Struct { .. }) => {
                let n = uniform(m, v.ty, &mut self.checks)?;
                let slot = FIRST_RESOURCE + self.buffers;
                self.buffers += 1;
                (
                    if v.space == A::Immediate {
                        Push
                    } else {
                        Uniform
                    },
                    "buffer",
                    slot,
                    format!("constant {ns}::{}&", aggregate(v.ty)),
                    n,
                    false,
                )
            }
            (A::Storage { access }, Ty::Struct { .. }) => {
                let n = uniform(m, v.ty, &mut self.checks)?;
                let slot = FIRST_RESOURCE + self.buffers;
                self.buffers += 1;
                let writable = access.contains(naga::StorageAccess::STORE)
                    || access.contains(naga::StorageAccess::ATOMIC);
                let qual = if writable { "device" } else { "device const" };
                (
                    Storage,
                    "buffer",
                    slot,
                    format!("{qual} {ns}::{}&", aggregate(v.ty)),
                    n,
                    writable,
                )
            }
            (
                A::Handle,
                Ty::Image {
                    dim: naga::ImageDimension::D2,
                    arrayed: false,
                    class: naga::ImageClass::Sampled { kind, multi: false },
                },
            ) => {
                let sc = match kind {
                    naga::ScalarKind::Float => "float",
                    naga::ScalarKind::Uint => "uint",
                    naga::ScalarKind::Sint => "int",
                    _ => return Err(unsupported("tessellation sampled image scalar")),
                };
                self.textures += 1;
                (
                    Texture2d,
                    "texture",
                    self.textures - 1,
                    format!("metal::texture2d<{sc}>"),
                    0,
                    false,
                )
            }
            (
                A::Handle,
                Ty::Image {
                    dim: naga::ImageDimension::D2,
                    arrayed: false,
                    class: naga::ImageClass::Storage { format, access },
                },
            ) => {
                let sc = match naga::Scalar::from(*format).kind {
                    naga::ScalarKind::Float => "float",
                    naga::ScalarKind::Uint => "uint",
                    naga::ScalarKind::Sint => "int",
                    _ => return Err(unsupported("tessellation storage image scalar")),
                };
                let can_read = access.contains(naga::StorageAccess::LOAD);
                let can_write = access.contains(naga::StorageAccess::STORE)
                    || access.contains(naga::StorageAccess::ATOMIC);
                let acc = match (can_read, can_write) {
                    (true, true) => "access::read_write",
                    (false, true) => "access::write",
                    (true, false) => "access::read",
                    (false, false) => "access::read",
                };
                self.textures += 1;
                (
                    StorageImage2d,
                    "texture",
                    self.textures - 1,
                    format!("metal::texture2d<{sc}, metal::{acc}>"),
                    0,
                    can_write,
                )
            }
            (A::Handle, Ty::Sampler { comparison: false }) => {
                self.samplers += 1;
                (
                    Sampler,
                    "sampler",
                    self.samplers - 1,
                    "metal::sampler".into(),
                    0,
                    false,
                )
            }
            _ => return Err(unsupported(format!("tessellation resource {:?}", v.space))),
        };
        let descriptor = v.binding.map(|b| {
            let orig = shader.original_binding(b);
            [orig.group, orig.binding]
        });
        let combined = v.binding.is_some_and(|b| shader.is_combined(b));
        self.params.push(Param {
            ty,
            name: name.to_owned(),
            space,
            slot,
        });
        Ok(Resource {
            kind,
            descriptor,
            combined,
            slot,
            bytes,
            writable,
        })
    }

    /// Declare the addressing shared by both stages. `record` selects the patch
    /// in `patches` and in the assembled vertices.
    fn addressing(out: &mut String, control: bool) {
        writeln!(
            out,
            "    uint count = state[{}];",
            if control { 0 } else { 1 }
        )
        .unwrap();
        out.push_str("    uint width = state[2], base = record * (state[3] + state[1] * width), points = base + state[3];\n");
    }

    fn invoke(&self, out: &mut String) {
        writeln!(out, "    {}::pfInvoke({});", self.ns, self.args.join(", ")).unwrap();
    }

    /// Run the control stage of patch `pid`. The caller declares `state`, `record`,
    /// `vertices`, `patches`, `factors`, and with several threads also `lane`. Only
    /// thread zero continues past this code.
    pub fn control_body(&self, out: &mut String, layout: &StageLayout) {
        let parallel = layout.threads_per_patch > 1;
        Self::addressing(out, true);
        for p in &self.outputs {
            let space = if parallel { "threadgroup " } else { "" };
            writeln!(out, "    {space}{} {};", p.ty, p.name).unwrap();
        }
        if parallel {
            out.push_str("    if (lane == 0u) {\n");
        }
        for p in &self.outputs {
            p.initialize(out);
        }
        if parallel {
            out.push_str(
                "    }\n    metal::threadgroup_barrier(metal::mem_flags::mem_threadgroup);\n",
            );
        } else {
            writeln!(
                out,
                "    for (uint lane=0; lane<{}u; ++lane) {{",
                layout.modes.output_points.unwrap()
            )
            .unwrap();
        }
        for p in &self.inputs {
            writeln!(out, "    {} {};", p.ty, p.name).unwrap();
            p.input(out, true, layout.input_slots(), layout.modes.domain);
        }
        self.invoke(out);
        if parallel {
            out.push_str("    metal::threadgroup_barrier(metal::mem_flags::mem_threadgroup);\n    if (lane != 0u) return;\n");
        } else {
            out.push_str("    }\n");
        }
        for p in &self.outputs {
            p.store(out, true);
        }
        match layout.modes.effective_spacing() {
            Spacing::Equal => out.push_str(
                "    pfFactors(factors, record, state[4], patches[base], patches[base + 1].xy);\n",
            ),
            other => writeln!(
                out,
                "    pfFactorsSpaced(factors, record, state[4], patches[base], patches[base + 1].xy, {}u);",
                other.code()
            )
            .unwrap(),
        }
    }

    fn control_kernel(&self, out: &mut String, layout: &StageLayout) {
        let mut params = vec![
            format!("constant uint* state [[buffer({STATE})]]"),
            format!("device const float4* vertices [[buffer({VERTICES})]]"),
            format!("device float4* patches [[buffer({PATCHES})]]"),
            format!("device half* factors [[buffer({FACTORS})]]"),
            "uint pid [[threadgroup_position_in_grid]]".into(),
        ];
        if layout.threads_per_patch > 1 {
            params.push("uint lane [[thread_index_in_threadgroup]]".into());
        }
        params.extend(self.params.iter().map(Param::entry));
        writeln!(
            out,
            "\nkernel void {}(\n    {}\n) {{\n    uint record = pid;",
            layout.control_function().name,
            params.join(",\n    ")
        )
        .unwrap();
        self.control_body(out, layout);
        out.push_str("}\n");
    }

    /// Emit `pfEvaluate`, which runs the evaluation stage at one domain location in
    /// Vulkan clip space. Its patch records can live in any address space.
    fn evaluate(&self, out: &mut String, layout: &StageLayout) {
        out.push_str("\nstruct PfEvaluated {\n    float4 position;\n");
        for (n, components) in layout.locations() {
            writeln!(out, "    {} loc{n};", vector(components)).unwrap();
        }
        let coord = match layout.modes.domain.unwrap() {
            Domain::Triangle => "",
            Domain::Quad | Domain::Isoline => "    float2 coord = location.xy;\n",
        };
        let name = if coord.is_empty() { "coord" } else { "location" };
        let mut params: Vec<String> = [
            "S state",
            "P patches",
            "uint pid",
            "uint record",
        ]
        .map(String::from)
        .into();
        params.push(format!("float3 {name}"));
        params.extend(self.params.iter().map(Param::plain));
        writeln!(
            out,
            "}};\ntemplate<typename S, typename P>\ninline PfEvaluated pfEvaluate({}) {{\n{coord}",
            params.join(", ")
        )
        .unwrap();
        Self::addressing(out, false);
        for p in &self.outputs {
            writeln!(out, "    {} {};", p.ty, p.name).unwrap();
            p.initialize(out);
        }
        for p in &self.inputs {
            writeln!(out, "    {} {};", p.ty, p.name).unwrap();
            p.input(out, false, layout.input_slots(), layout.modes.domain);
        }
        self.invoke(out);
        out.push_str("    PfEvaluated result;\n");
        for p in &self.outputs {
            p.store(out, false);
        }
        out.push_str("    return result;\n}\n");
    }

    /// Arguments after the location in a `pfEvaluate` call.
    pub fn forwarded(&self) -> String {
        self.params
            .iter()
            .map(|p| format!(", {}", p.name))
            .collect()
    }

    /// Evaluate a buffer of domain locations into packed words.
    fn evaluation_kernel(&self, out: &mut String, layout: &StageLayout) {
        let mut params = vec![
            format!("constant uint* state [[buffer({STATE})]]"),
            format!("constant PfEvalParams& pf_ep [[buffer({VERTICES})]]"),
            format!("device const float4* patches [[buffer({PATCHES})]]"),
            "uint pf_gid [[thread_position_in_grid]]".into(),
        ];
        params.extend(self.params.iter().map(Param::entry));
        writeln!(
            out,
            r#"
struct PfEvalParams {{
    ulong coords_addr;
    ulong field_map_addr;
    ulong out_words_addr;
    uint vertex_count;
    uint dst_stride;
    uint field_count;
    uint _pad;
}};
struct PfEvalFieldMap {{
    uint src_slot;
    uint dst_word;
    uint lanes;
    uint _pad;
}};
kernel void {}(
    {}
) {{
    if (pf_gid >= pf_ep.vertex_count) return;
    float4 pf_tc = reinterpret_cast<device const float4*>(pf_ep.coords_addr)[pf_gid];
    uint pid = as_type<uint>(pf_tc.w);
    PfEvaluated result = pfEvaluate(state, patches, pid, pid, pf_tc.xyz{});
    // Preserve Vulkan clip-space Y. A geometry stage or the fetch function negates it.
    device uint* pf_dst = reinterpret_cast<device uint*>(pf_ep.out_words_addr) + ulong(pf_gid) * ulong(pf_ep.dst_stride);
    device const PfEvalFieldMap* pf_fm = reinterpret_cast<device const PfEvalFieldMap*>(pf_ep.field_map_addr);
    for (uint pf_i = 0u; pf_i < pf_ep.field_count; ++pf_i) {{
        PfEvalFieldMap pf_m = pf_fm[pf_i];
        float4 pf_v = float4(0.0f);
        switch (pf_m.src_slot) {{
            case 0u: pf_v = result.position; break;"#,
            layout.compute_eval_function().name,
            params.join(",\n    "),
            self.forwarded()
        )
        .unwrap();
        for (n, components) in layout.locations() {
            let pad = ", 0.0f".repeat(4 - components as usize);
            writeln!(
                out,
                "            case {}u: pf_v = float4(result.loc{n}{pad}); break;",
                n + 1
            )
            .unwrap();
        }
        out.push_str(
            r#"            default: break;
        }
        for (uint pf_k = 0u; pf_k < pf_m.lanes && pf_k < 4u; ++pf_k) {
            pf_dst[pf_m.dst_word + pf_k] = as_type<uint>(pf_v[pf_k]);
        }
    }
}
"#,
        );
        write_fetch(out, layout);
    }
}

pub(super) fn write_fetch(out: &mut String, layout: &StageLayout) {
    let fetch_name = layout.fetch_function().name;
    let (fields, stride) = layout.fetch_fields();
    out.push_str("\nstruct PfTessFetchOut {\n    float4 position [[position]];\n");
    if layout.modes.point_mode {
        out.push_str("    float point_size [[point_size]];\n");
    }
    for &(src_slot, _, lanes) in &fields {
        if src_slot > 0 {
            let loc = src_slot - 1;
            writeln!(out, "    {} loc{loc} [[user(loc{loc})]];", vector(lanes)).unwrap();
        }
    }
    writeln!(
        out,
        "}};\nvertex PfTessFetchOut {fetch_name}(\n    device const uint* pf_verts [[buffer(0)]],\n    uint pf_vid [[vertex_id]]) {{\n    device const uint* pf_v = pf_verts + ulong(pf_vid) * {stride}ul;\n    PfTessFetchOut pf_out;\n    pf_out.position = as_type<float4>(uint4(pf_v[0], pf_v[1], pf_v[2], pf_v[3]));\n    pf_out.position.y = -pf_out.position.y;"
    )
    .unwrap();
    if layout.modes.point_mode {
        out.push_str("    pf_out.point_size = 1.0f;\n");
    }
    for &(src_slot, dst_word, lanes) in &fields {
        if src_slot > 0 {
            let loc = src_slot - 1;
            let expr = match lanes {
                1 => format!("as_type<float>(pf_v[{dst_word}])"),
                n => {
                    let args: Vec<String> = (0..n).map(|k| format!("pf_v[{}]", dst_word + k)).collect();
                    format!("as_type<float{n}>(uint{n}({}))", args.join(", "))
                }
            };
            writeln!(out, "    pf_out.loc{loc} = {expr};").unwrap();
        }
    }
    out.push_str("    return pf_out;\n}\n");
}

/// Emit the control body and its compute kernel.
pub(super) fn control(body: import::Body, out: &mut String) -> Result<(Wrapper, StageLayout)> {
    let (wrapper, layout) = stage(body, true, out)?;
    out.push_str(include_str!("factors.metal"));
    wrapper.control_kernel(out, &layout);
    Ok((wrapper, layout))
}

/// Emit the evaluation body and `pfEvaluate` for a mesh function.
pub(super) fn evaluation(body: import::Body, out: &mut String) -> Result<(Wrapper, StageLayout)> {
    let (wrapper, layout) = stage(body, false, out)?;
    wrapper.evaluate(out, &layout);
    Ok((wrapper, layout))
}

/// [`evaluation`], and also the compute kernel and its fetch vertex function.
pub(super) fn evaluation_compute(
    body: import::Body,
    out: &mut String,
) -> Result<(Wrapper, StageLayout)> {
    let (wrapper, layout) = evaluation(body, out)?;
    wrapper.evaluation_kernel(out, &layout);
    Ok((wrapper, layout))
}

/// The control body for an object function, without the compute kernel.
pub(super) fn control_object(
    body: import::Body,
    out: &mut String,
) -> Result<(Wrapper, StageLayout)> {
    let (wrapper, layout) = stage(body, true, out)?;
    out.push_str(include_str!("factors.metal"));
    Ok((wrapper, layout))
}

fn stage(body: import::Body, control: bool, out: &mut String) -> Result<(Wrapper, StageLayout)> {
    let ns = if control { "pfControl" } else { "pfEvaluation" };
    let import::Body {
        bytes,
        io,
        mut layout,
        parallel,
    } = body;
    let options = sm::ShaderOptions {
        optimize: false,
        ..Default::default()
    };
    let shader = sm::prepare(sm::ShaderSource::Spirv(&bytes), &options).map_err(|e| match e {
        crate::Error::InvalidInput(s) => invalid(s),
        crate::Error::Unsupported(s) => unsupported(s),
        other => Failure::Compiler(other.to_string()),
    })?;
    if shader.has_extensions() {
        return Err(unsupported("additional host lowering in tessellation body"));
    }
    let mut m = shader.module().clone();
    names(&mut m);
    // Promote Naga's entire entry wrapper to an ordinary function. This
    // keeps any setup and all transitive globals, including resources used
    // only inside a callee. No synthetic compute entry survives emission.
    let mut fun = m.entry_points.remove(0).function;
    if fun.result.is_some() || !fun.arguments.is_empty() {
        return Err(invalid("unexpected internal entry signature"));
    }
    fun.name = Some("pfInvoke".into());
    let body = m.functions.append(fun, naga::Span::UNDEFINED);
    let mut vars = BTreeMap::new();
    for (h, v) in m.global_variables.iter_mut() {
        if let Some(port) = v.name.as_ref().and_then(|n| io.get(n)) {
            vars.insert(h, port);
        }
        v.name = Some(format!("pfArg{}x", h.index()));
    }
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        options.effective_capabilities(),
    )
    .validate(&m)
    .map_err(|e| invalid(format!("tessellation IR: {e:?}")))?;
    let mut wrapper = Wrapper {
        ns,
        ..Default::default()
    };
    let mut fields = BTreeMap::new();
    for (h, v) in m.global_variables.iter() {
        let usage = info[body][h];
        if usage.is_empty() {
            continue;
        }
        let name = v.name.clone().unwrap();
        if let Some(io) = vars.get(&h) {
            if usage.contains(naga::valid::GlobalUse::WRITE) == io.input {
                return Err(unsupported("written input or never-written active output"));
            }
            let port = Port::new(&m, v.ty, name.clone(), io, control, ns)?;
            fields.insert(h, port.field);
            if io.input {
                layout.inputs.push(port.field);
                wrapper.inputs.push(port);
            } else {
                layout.outputs.push(port.field);
                wrapper.outputs.push(port);
            }
        } else {
            layout
                .resources
                .push(wrapper.resource(&shader, &m, v, &name, ns)?);
        }
        wrapper.args.push(name);
    }
    layout.check(control)?;
    if parallel {
        super::phases::check(&m, &fields)?;
    }
    let options = naga::back::msl::Options {
        lang_version: (4, 0),
        fake_missing_bindings: false,
        bounds_check_policies: naga::proc::BoundsCheckPolicies {
            index: naga::proc::BoundsCheckPolicy::Restrict,
            buffer: naga::proc::BoundsCheckPolicy::Restrict,
            ..Default::default()
        },
        zero_initialize_workgroup_memory: false,
        force_loop_bounding: false,
        ..Default::default()
    };
    let (source, exports) = naga::back::msl::write_string(&m, &info, &options, &Default::default())
        .map_err(|e| unsupported(format!("tessellation MSL: {e}")))?;
    let args = source
        .split_once("void pfInvoke(")
        .and_then(|(_, s)| s.split_once(')'))
        .ok_or_else(|| unsupported("missing Metal body signature"))?
        .0;
    let names = args
        .lines()
        .filter_map(|arg| arg.trim_end_matches(',').split_whitespace().last());
    if !exports.entry_point_names.is_empty() || !names.eq(wrapper.args.iter().map(String::as_str)) {
        return Err(unsupported("unexpected Naga Metal function ABI"));
    }
    writeln!(out, "namespace {ns} {{").unwrap();
    for line in source.lines() {
        if !matches!(line, "#include <metal_stdlib>" | "#include <simd/simd.h>") {
            writeln!(out, "{line}").unwrap();
        }
    }
    writeln!(out, "{}\n}}", wrapper.checks).unwrap();
    Ok((wrapper, layout))
}
