//! Load descriptor pointers at the resolved root byte offsets. Resource IDs
//! occupy the second word for textures and the first for samplers. Inspect
//! the raw ID before loading an opaque Metal handle from the same bytes.
use super::binding::name;
use super::emit::{assign, bits, float, lane, swizzle};
use super::ir::Program;
use super::memory::{Action, AtomicOp, Memory, Sample, Target};
use super::signature::lanes;
use super::{Binding, Error, Location, Resource};
use crate::DescriptorRangeType as Class;
use std::fmt::Write;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Config {
    pub compat: bool,
    pub compat_fast: bool,
    pub zero_bias_min_lod: bool,
}

pub(super) fn declarations(bindings: &[Binding], types: &mut String, init: &mut String, cfg: Config) {
    if bindings.is_empty() {
        return;
    }
    types.push_str(include_str!("descriptors.metal"));
    if !cfg.compat
        && bindings
            .iter()
            .any(|b| b.filter_samplers.is_some_and(|m| m != 0))
    {
        // The LOD rules choose the ordered operand for a single NaN.
        types.push_str(
            "inline float pf_max(float a, float b) { return isnan(b) || a >= b ? a : b; }\n",
        );
        types.push_str(
            "inline float pf_min(float a, float b) { return isnan(b) || a < b ? a : b; }\n",
        );
        types.push_str(crate::native_dxil::packed_filter::LOD_MSL);
        types.push_str(crate::native_dxil::packed_filter::PACKED_MSL);
        types.push_str(crate::native_dxil::packed_filter::CUBE_MSL);
    }
    if bindings.iter().any(|b| matches!(b.resource, Resource::TypedBuffer(_))) {
        super::typed::helpers(types);
    }
    if bindings.iter().any(|b| b.counter) {
        types.push_str(
            "struct PFCounter { device uint *data; texture_buffer<uint, access::read_write, memory_coherence_device> counter; ulong meta; };\n\
             static_assert(sizeof(PFCounter) == 24, \"counter ABI\");\n",
        );
    }
    let stage_atomic = bindings.iter().any(|b| b.atomic);
    for b in bindings {
        let n = name((b.class, b.register));
        let cb_words = if let Resource::ConstantBuffer { vectors } = b.resource { vectors * 4 } else { 0 };
        let buf_atomic = stage_atomic && matches!(b.resource, Resource::RawBuffer | Resource::StructuredBuffer { .. });
        match b.location {
            Location::Constants { offset, words } => {
                writeln!(
                    init,
                    "  auto {n}_data = root + {};\n  const uint {n}_words = {}u;",
                    offset / 4,
                    words.min(cb_words)
                )
                .unwrap();
                continue;
            }
            Location::RootDescriptor { offset } => {
                let ptr_ty = if buf_atomic {
                    "device atomic_uint"
                } else if cfg.compat_fast && cb_words != 0 {
                    "constant uint4"
                } else if cfg.compat_fast && !b.write {
                    "const device uint"
                } else {
                    "device uint"
                };
                writeln!(init, "  auto {n}_data = *reinterpret_cast<{ptr_ty} *constant *>(root + {});", offset / 4)
                    .unwrap();
                // D3D root descriptors do not carry a length. A raw/structured
                // root address requires an in-bounds caller, just as in D3D12.
                if cb_words != 0 {
                    writeln!(init, "  const uint {n}_words = {cb_words}u;").unwrap();
                } else {
                    writeln!(init, "  const ulong {n}_bytes = ~0ul;").unwrap();
                }
                continue;
            }
            Location::Table { offset, index } | Location::StaticSampler { offset, index } => {
                if cfg.compat_fast {
                    writeln!(
                        init,
                        "  auto {n} = *reinterpret_cast<constant PFEntry *constant *>(root + {}) + {index}u;",
                        offset / 4
                    )
                    .unwrap();
                } else {
                    writeln!(
                        init,
                        "  auto {n}_table = *reinterpret_cast<device const PFEntry *constant *>(root + {});",
                        offset / 4
                    )
                    .unwrap();
                    writeln!(init, "  auto {n} = {n}_table ? {n}_table + {index}u : nullptr;").unwrap();
                }
            }
            Location::Linear { offset } => {
                writeln!(init, "  auto {n} = reinterpret_cast<constant PFEntry *>(root + {});", offset / 4).unwrap();
            }
        }
        let space = if cfg.compat_fast || matches!(b.location, Location::Linear { .. }) { "constant" } else { "device const" };
        match b.resource {
            Resource::RawBuffer | Resource::StructuredBuffer { .. } | Resource::ConstantBuffer { .. } => {
                if buf_atomic && cfg.compat_fast {
                    writeln!(init, "  auto {n}_data = reinterpret_cast<device atomic_uint *>({n}->data);").unwrap();
                } else if buf_atomic {
                    writeln!(init, "  auto {n}_data = {n} ? reinterpret_cast<device atomic_uint *>({n}->data) : nullptr;")
                        .unwrap();
                } else if cfg.compat_fast && cb_words != 0 {
                    writeln!(init, "  auto {n}_data = reinterpret_cast<constant uint4 *>(reinterpret_cast<constant PFReadEntry *>({n})->data);")
                        .unwrap();
                } else if cfg.compat_fast && !b.write {
                    writeln!(init, "  auto {n}_data = reinterpret_cast<const device uint *>({n}->data);").unwrap();
                } else if cfg.compat_fast {
                    writeln!(init, "  auto {n}_data = reinterpret_cast<device uint *>({n}->data);").unwrap();
                } else {
                    writeln!(init, "  auto {n}_data = {n} ? reinterpret_cast<device uint *>({n}->data) : nullptr;")
                        .unwrap();
                }
                if cb_words != 0 {
                    writeln!(init, "  const uint {n}_words = {n} ? min({cb_words}u, uint({n}->meta) / 4u) : 0u;")
                        .unwrap();
                } else {
                    writeln!(init, "  const ulong {n}_bytes = {n} ? uint({n}->meta) : 0u;").unwrap();
                }
                if b.counter {
                    writeln!(init, "  auto {n}_counter = reinterpret_cast<{space} PFCounter *>({n});").unwrap();
                }
            }
            Resource::Sampler => {
                writeln!(init, "  auto {n}_view = reinterpret_cast<{space} PFSampler *>({n});").unwrap();
                writeln!(init, "  const bool {n}_valid = {n} && *reinterpret_cast<{space} ulong *>({n}) != 0ul;")
                    .unwrap();
            }
            Resource::TypedBuffer(t)
            | Resource::Texture2D(t)
            | Resource::Texture2DArray(t)
            | Resource::TextureCube(t) => {
                let (ty, base) = match b.resource {
                    Resource::TypedBuffer(_) => ("texture_buffer", "read"),
                    Resource::Texture2D(_) if b.comparison => ("depth2d", "sample"),
                    Resource::Texture2DArray(_) if b.comparison => ("depth2d_array", "sample"),
                    Resource::TextureCube(_) if b.comparison => ("depthcube", "sample"),
                    Resource::Texture2D(_) => ("texture2d", "sample"),
                    Resource::Texture2DArray(_) => ("texture2d_array", "sample"),
                    Resource::TextureCube(_) => ("texturecube", "sample"),
                    _ => unreachable!(),
                };
                let access = match (b.read, b.write) {
                    (true, true) => "read_write",
                    (_, true) => "write",
                    _ if b.class == Class::Uav => "read",
                    _ => base,
                };
                writeln!(
                    types,
                    "struct PF_{n} {{ ulong unused; {ty}<{}, access::{access}> tex; ulong meta; }};",
                    t.msl()
                )
                .unwrap();
                writeln!(types, "static_assert(sizeof(PF_{n}) == 24, \"descriptor stride\");").unwrap();
                writeln!(init, "  auto {n}_view = reinterpret_cast<{space} PF_{n} *>({n});").unwrap();
            }
        }
    }
}

pub(super) fn emit(p: &Program, bindings: &[Binding], m: &Memory, s: &mut String, cfg: Config) -> Result<(), Error> {
    if m.result.is_some() {
        s.push_str("uint4 result(0u);\n");
    }
    if let Action::Store { value, .. } | Action::Atomic { value, .. } = &m.action {
        writeln!(s, "const uint4 value = {};", bits(*value, false)).unwrap();
    }
    if let Action::Atomic { compare: Some(cmp), .. } = &m.action {
        writeln!(s, "const uint4 expected = {};", bits(*cmp, false)).unwrap();
    }
    // A texture fence orders this thread's store before a subsequent load
    // of the same read_write view.
    let (fence, comparison) = match m.target {
        Target::Binding(k) => {
            let d = &p.resources[&k];
            (d.read && d.write, d.comparison)
        }
        Target::Shared(_) => (false, false),
    };
    match m.resource {
        Resource::RawBuffer | Resource::StructuredBuffer { .. } => buffer(p, bindings, m, s, cfg)?,
        Resource::TypedBuffer(t) => typed(m, s, t.msl(), fence, cfg),
        Resource::Texture2D(t) | Resource::Texture2DArray(t) | Resource::TextureCube(t) => {
            texture(m, s, t.msl(), fence, comparison, cfg)
        }
        _ => unreachable!(),
    }
    if let Some((dst, sw)) = m.result {
        assign(s, dst, &format!("result{}", swizzle(sw)));
    }
    Ok(())
}

fn buffer(p: &Program, bindings: &[Binding], m: &Memory, s: &mut String, cfg: Config) -> Result<(), Error> {
    if let Action::Counter { increment } = m.action {
        let n = binding(m);
        let (op, adjust) = if increment { ("add", "") } else { ("sub", " - 1u") };
        let helper = p.stage == crate::ShaderStage::Fragment;
        let cond = match (!cfg.compat_fast, helper) {
            (true, true) => Some(format!("!simd_is_helper_thread() && {n} && {n}->id != 0ul")),
            (true, false) => Some(format!("{n} && {n}->id != 0ul")),
            (false, true) => Some("!simd_is_helper_thread()".into()),
            (false, false) => None,
        };
        if let Some(c) = &cond {
            writeln!(s, "if ({c}) {{").unwrap();
        }
        let pad = if cond.is_some() { "  " } else { "" };
        writeln!(
            s,
            "{pad}const uint index = uint({n}->meta >> {}) & {}u;",
            crate::runtime::TEX_VIEW_OFFSET,
            crate::runtime::TEX_VIEW_MASK
        )
        .unwrap();
        writeln!(
            s,
            "{pad}const uint ticket = {n}_counter->counter.atomic_fetch_{op}(index, uint4(1u, 0u, 0u, 0u)).x{adjust};"
        )
        .unwrap();
        if m.result.is_some() {
            writeln!(s, "{pad}result = uint4(ticket);").unwrap();
        }
        if cond.is_some() {
            s.push_str("}\n");
        }
        return Ok(());
    }
    let stage_atomic = bindings.iter().any(|b| b.atomic);
    let (ptr, len, atomic, valid) = match m.target {
        Target::Binding(key) => {
            let n = name(key);
            if matches!(m.action, Action::BufferSize)
                && bindings
                    .iter()
                    .any(|b| (b.class, b.register) == key && matches!(b.location, Location::RootDescriptor { .. }))
            {
                return Err(Error::Unsupported(format!("bufinfo needs a length for root descriptor {n}")));
            }
            (format!("{n}_data"), format!("{n}_bytes"), stage_atomic, format!("{n}_data && "))
        }
        Target::Shared(id) => {
            let g = p.shared[&id];
            (format!("g{id}"), format!("{}ul", g.bytes), g.atomic, String::new())
        }
    };
    let stride = match m.resource {
        Resource::StructuredBuffer { stride } => stride,
        _ => 1,
    };
    let (coord, member) = match m.action {
        Action::BufferSize => {
            writeln!(s, "if ({ptr}) result = uint4(uint({len} / {stride}u));").unwrap();
            return Ok(());
        }
        Action::Load { coord, member } | Action::Store { coord, member, .. } => (coord, member),
        Action::Atomic { coord, .. } => (coord, None),
        _ => unreachable!(),
    };
    writeln!(s, "const uint4 addr = {};", bits(coord, false)).unwrap();
    let member = member.map(|a| format!("{}.x", bits(a, false))).unwrap_or_else(|| "addr.y".into());
    let count = if stride == 1 {
        s.push_str("const ulong pos = addr.x;\n");
        len
    } else {
        writeln!(s, "const ulong member = {member};\nconst ulong pos = ulong(addr.x) * {stride}u + member;").unwrap();
        // Prevent a malformed member offset from escaping into the next element.
        format!("min(ulong({len}), ulong(addr.x) * {stride}u + {stride}u)")
    };
    let unchecked = cfg.compat_fast && matches!(m.target, Target::Binding(_)) && !matches!(m.action, Action::Atomic { .. });
    if !unchecked {
        writeln!(s, "if ({valid}(pos & 3ul) == 0ul) {{\n  const ulong end = {count};").unwrap();
    }
    // Read only lanes the instruction consumes. Besides preserving aliasing,
    // this matters for root descriptors without a byte count.
    let mask = match &m.action {
        Action::Store { mask, .. } => *mask,
        Action::Atomic { .. } => 1,
        _ => {
            let (dst, sw) = m.result.unwrap();
            lanes(dst.mask).fold(0, |acc, l| acc | 1 << sw[l as usize])
        }
    };
    for l in lanes(mask) {
        let elem = format!("{ptr}[pos / 4ul + {l}u]");
        let ch = lane(l);
        let statement = match &m.action {
            Action::Store { .. } if atomic => {
                format!("atomic_store_explicit(&{elem}, value.{ch}, memory_order_relaxed)")
            }
            Action::Store { .. } => format!("{elem} = value.{ch}"),
            Action::Atomic { op, .. } => {
                let save = if m.result.is_some() { " result = uint4(pf_old);" } else { "" };
                let body = match op {
                    AtomicOp::CmpStore => format!(
                        "{{ uint pf_old = expected.x; bool pf_ok; do {{ pf_ok = atomic_compare_exchange_weak_explicit(&{elem}, &pf_old, value.x, memory_order_relaxed, memory_order_relaxed); }} while (!pf_ok && pf_old == expected.x);{save} }}"
                    ),
                    AtomicOp::IMin | AtomicOp::IMax => {
                        let f = if *op == AtomicOp::IMin { "min" } else { "max" };
                        format!(
                            "{{ uint pf_old = atomic_load_explicit(&{elem}, memory_order_relaxed); uint pf_next; do {{ pf_next = as_type<uint>({f}(as_type<int>(pf_old), as_type<int>(value.x))); }} while (!atomic_compare_exchange_weak_explicit(&{elem}, &pf_old, pf_next, memory_order_relaxed, memory_order_relaxed));{save} }}"
                        )
                    }
                    AtomicOp::Exch => format!(
                        "{{ uint pf_old = atomic_exchange_explicit(&{elem}, value.x, memory_order_relaxed); (void)pf_old;{save} }}"
                    ),
                    _ => {
                        let f = match op {
                            AtomicOp::And => "and",
                            AtomicOp::Or => "or",
                            AtomicOp::Xor => "xor",
                            AtomicOp::Add => "add",
                            AtomicOp::UMin => "min",
                            AtomicOp::UMax => "max",
                            _ => unreachable!(),
                        };
                        format!(
                            "{{ uint pf_old = atomic_fetch_{f}_explicit(&{elem}, value.x, memory_order_relaxed); (void)pf_old;{save} }}"
                        )
                    }
                };
                if matches!(m.target, Target::Binding(_)) && p.stage == crate::ShaderStage::Fragment {
                    format!("if (!simd_is_helper_thread()) {body}")
                } else {
                    body
                }
            }
            _ if atomic => format!("result.{ch} = atomic_load_explicit(&{elem}, memory_order_relaxed)"),
            _ => format!("result.{ch} = {elem}"),
        };
        if unchecked {
            writeln!(s, "{statement};").unwrap();
        } else {
            writeln!(s, "  if (pos + {}ul <= end) {statement};", (l + 1) * 4).unwrap();
        }
    }
    if !unchecked {
        s.push_str("}\n");
    }
    Ok(())
}

fn binding(m: &Memory) -> String {
    let Target::Binding(k) = m.target else { unreachable!() };
    name(k)
}

fn typed(m: &Memory, s: &mut String, ty: &str, fence: bool, cfg: Config) {
    let n = binding(m);
    if let Action::Load { coord, .. } | Action::Store { coord, .. } = m.action {
        writeln!(s, "const uint index = {}.x;", bits(coord, false)).unwrap();
    }
    if cfg.compat_fast {
        writeln!(s, "const ulong meta = {n}->meta;\nconst uint fmt = pf_format(meta);\nif (__builtin_expect(fmt == 0u, 1)) {{\n  auto tex = {n}_view->tex;\n  const uint first = uint(meta >> 32) & 255u;").unwrap();
        match m.action {
            Action::BufferSize => {
                s.push_str("  result = uint4(tex.get_width() - min(first, tex.get_width()));\n");
            }
            Action::Load { .. } => {
                s.push_str("  result = as_type<uint4>(tex.read(index + first));\n");
            }
            Action::Store { .. } => {
                writeln!(s, "  tex.write(as_type<{ty}4>(value), index + first);").unwrap();
                if fence {
                    s.push_str("  tex.fence();\n");
                }
            }
            _ => unreachable!(),
        }
        s.push_str("} else {\n");
        match m.action {
            Action::Load { .. } => writeln!(s, "  if ({n}->data) result = pf_sw_read({n}->data, meta, index);").unwrap(),
            Action::Store { .. } => writeln!(s, "  if ({n}->data) pf_sw_write({n}->data, meta, index, value);").unwrap(),
            Action::BufferSize => s.push_str("  result = uint4(uint(meta) / max(pf_layout(fmt).bytes, 1u));\n"),
            _ => unreachable!(),
        }
        s.push_str("}\n");
        return;
    }
    writeln!(s,"if ({n}) {{\n  const ulong meta = {n}->meta;\n  const uint fmt = pf_format(meta);\n  if (fmt != 0u && {n}->data) {{").unwrap();
    match m.action {
        Action::Load { .. } => writeln!(s, "    result = pf_sw_read({n}->data, meta, index);").unwrap(),
        Action::Store { .. } => writeln!(s, "    pf_sw_write({n}->data, meta, index, value);").unwrap(),
        Action::BufferSize => s.push_str("    result = uint4(uint(meta) / max(pf_layout(fmt).bytes, 1u));\n"),
        _ => unreachable!(),
    }
    writeln!(s,"  }} else if ({n}->id != 0ul) {{\n    auto tex = {n}_view->tex;\n    const uint first = uint(meta >> 32) & 255u;").unwrap();
    if matches!(m.action, Action::BufferSize) {
        s.push_str("    result = uint4(tex.get_width() - min(first, tex.get_width()));\n");
    } else if matches!(m.action, Action::Load { .. }) {
        // The one-past-end coordinate uses Metal's defined out-of-bounds
        // result, including alpha=1 for formats with no alpha. Avoid wrap
        // when an invalid D3D index is added to a nonzero alignment offset.
        s.push_str("    const uint i = uint(min(ulong(index) + first, ulong(tex.get_width())));\n");
        s.push_str("    result = as_type<uint4>(tex.read(i));\n");
    } else {
        s.push_str("    if (ulong(index) + first < tex.get_width()) {\n");
        writeln!(s, "      tex.write(as_type<{ty}4>(value), index + first);").unwrap();
        if fence {
            s.push_str("      tex.fence();\n");
        }
        s.push_str("    }\n");
    }
    s.push_str("  }\n}\n");
}

// Only a checked half pair takes this branch. Keep all other token
// operations on their original path, including standalone zero-word
// descriptors. Both resource and sampler selections are fixed registers.
fn half_sample(
    s: &mut String,
    n: &str,
    sam: &str,
    mode: &Sample,
    cube: bool,
    array: bool,
    offset: &str,
) {
    writeln!(s, "    uint pf_image = uint({n}->meta >> 32);").unwrap();
    writeln!(s, "    uint pf_word = uint({sam}->meta >> 32);").unwrap();
    s.push_str("    if (min_lod <= float(tex.get_num_mip_levels()-1u) && pf_word != 0u && pf_image != 0u && (pf_image & 255u) != 26u) {\n");
    writeln!(s, "      auto pf_tex = tex; ulong pf_state = {sam}_view->spatial;").unwrap();
    writeln!(s, "      float pf_bias = as_type<float>(uint({sam}->meta));").unwrap();
    let line = !cube && !matches!(mode, Sample::Level(_));
    let requested = if let Sample::Level(lod) = mode {
        format!("{}.x + pf_bias", float(*lod))
    } else {
        let sw = if cube { "xyz" } else { "xy" };
        let (dx, dy) = if let Sample::Grad(x, y) = mode {
            (format!("{}.{sw}", float(*x)), format!("{}.{sw}", float(*y)))
        } else {
            (format!("dfdx(uv.{sw})"), format!("dfdy(uv.{sw})"))
        };
        let base = if cube {
            format!("pf_cube_lod(uv.xyz, {dx}, {dy}, float(tex.get_width()))")
        } else {
            writeln!(s, "      auto pf_fp = pf_footprint(pf_read_limits(pf_word), float2(tex.get_width(), tex.get_height()), {dx}, {dy});").unwrap();
            "pf_fp.lod".into()
        };
        let mut lod = format!("{base} + pf_bias");
        if let Sample::Bias(b) = mode {
            write!(lod, " + {}.x", float(*b)).unwrap();
        }
        lod
    };
    writeln!(s, "      float pf_requested = {requested};").unwrap();
    crate::native_dxil::packed_filter::token_fetch(s, cube, array, offset, line);
    s.push_str("      result = as_type<uint4>(pf_packed_filter(pf_state, pf_word, pf_image, float(tex.get_num_mip_levels()-1u), min_lod, pf_requested, false, 0.0f, pf_level_color, [&]() { return pf_mapped_color(pf_image, 0u); }));\n    } else\n");
}

fn texture(m: &Memory, s: &mut String, ty: &str, fence: bool, comparison: bool, cfg: Config) {
    let n = binding(m);
    let array = matches!(m.resource, Resource::Texture2DArray(_));
    let cube = matches!(m.resource, Resource::TextureCube(_));
    let [x, y] = m.offset;
    let offset = format!("int2({x}, {y})");
    if cfg.compat_fast {
        writeln!(s, "auto tex = {n}_view->tex;").unwrap();
    } else {
        writeln!(s, "if ({n} && {n}->id != 0ul) {{\n  auto tex = {n}_view->tex;").unwrap();
    }
    let zero_slice = if array || cube { ", 0u" } else { "" };
    let out_of_bounds = if comparison {
        "float4(0.0f)".to_owned()
    } else {
        format!("tex.read(uint2(tex.get_width(),0u){zero_slice}, 0u)")
    };
    // The legacy descriptor has no base-mip field. The native binding
    // contract requires the clamp in the view's mip number space.
    let clamp = if cfg.zero_bias_min_lod {
        "0.0f".to_owned()
    } else {
        format!("max(as_type<float>(uint({n}->meta)), 0.0f)")
    };
    match &m.action {
        Action::Load { coord, .. } | Action::Store { coord, .. } => {
            let Target::Binding((class, _)) = m.target else { unreachable!() };
            let srv = class == Class::Srv;
            writeln!(s, "  const uint4 addr = {};\n  const uint2 xy = addr.xy + uint2({offset});", bits(*coord, false))
                .unwrap();
            let mip = if srv { "addr.w" } else { "0u" };
            let slice = if array { ", addr.z" } else { "" };
            if cfg.compat_fast {
                if matches!(m.action, Action::Store { .. }) {
                    writeln!(s, "  tex.write(as_type<{ty}4>(value), xy{slice});").unwrap();
                    if fence {
                        s.push_str("  tex.fence();\n");
                    }
                } else {
                    writeln!(s, "  result = as_type<uint4>(tex.read(xy{slice}, {mip}));").unwrap();
                }
            } else {
                let check = if array { " && addr.z < tex.get_array_size()" } else { "" };
                let mip_check = if srv {
                    writeln!(s, "  const float min_lod = {clamp};").unwrap();
                    "addr.w < tex.get_num_mip_levels() && min_lod <= float(tex.get_num_mip_levels()-1u) && floor(min_lod) <= float(addr.w) && "
                } else {
                    ""
                };
                writeln!(s, "  if ({mip_check}xy.x < tex.get_width({mip}) && xy.y < tex.get_height({mip}){check}) {{")
                    .unwrap();
                if matches!(m.action, Action::Store { .. }) {
                    writeln!(s, "    tex.write(as_type<{ty}4>(value), xy{slice});").unwrap();
                    if fence {
                        s.push_str("    tex.fence();\n");
                    }
                } else {
                    writeln!(s, "    result = as_type<uint4>(tex.read(xy{slice}, {mip}));").unwrap();
                    writeln!(s, "  }} else {{\n    result = as_type<uint4>({out_of_bounds});").unwrap();
                }
                s.push_str("  }\n");
            }
        }
        Action::Sample { coord, sampler, mode } => {
            let sam = name(*sampler);
            if cfg.compat_fast {
                writeln!(
                    s,
                    "  auto state = {sam}_view->state;\n  const float4 uv = {};",
                    float(*coord)
                )
                .unwrap();
            } else {
                writeln!(
                    s,
                    "  if ({sam}_valid) {{\n    auto state = {sam}_view->state;\n    const float4 uv = {};",
                    float(*coord)
                )
                .unwrap();
            }
            let uv = if array {
                "uv.xy, min(pf_ftou(rint(uv)).z, tex.get_array_size() - 1u)"
            } else if cube {
                "uv.xyz"
            } else {
                "uv.xy"
            };
            let texel_offset = if cube { String::new() } else { format!(", {offset}") };
            let bias = if cfg.zero_bias_min_lod {
                "0.0f".to_owned()
            } else {
                format!("as_type<float>(uint({sam}->meta))")
            };
            let (extra, missing) = match mode {
                Sample::Gather(ch, _) => (" && min_lod < 1.0f", format!("{ty}4({out_of_bounds}.{})", lane(*ch))),
                Sample::GatherCompare { .. } => (" && min_lod < 1.0f", out_of_bounds),
                _ => ("", out_of_bounds),
            };
            if !cfg.zero_bias_min_lod || !cfg.compat_fast {
                writeln!(s, "    [[maybe_unused]] const float min_lod = {clamp};").unwrap();
            }
            let call = match mode {
                Sample::Compare { reference, level_zero } => {
                    let r = format!("{}.x", float(*reference));
                    let lod = if *level_zero {
                        "level(0.0f)".to_owned()
                    } else if cfg.zero_bias_min_lod {
                        "bias(0.0f)".to_owned()
                    } else {
                        format!("bias({bias}), min_lod_clamp(min_lod)")
                    };
                    format!("float4(tex.sample_compare(state, {uv}, {r}, {lod}{texel_offset}))")
                }
                Sample::GatherCompare { reference, offset: programmable } => {
                    let r = format!("{}.x", float(*reference));
                    let off = if let Some(v) = programmable {
                        format!(", (int2(({}.xy & 63u) ^ 32u) - 32)", bits(*v, false))
                    } else {
                        texel_offset
                    };
                    format!("tex.gather_compare(state, {uv}, {r}{off})")
                }
                Sample::Gather(ch, programmable) => {
                    // D3D sign extends the low six bits. Analysis proved both
                    // components fit the narrower Metal range on every path.
                    let offset = if let Some(v) = programmable {
                        format!(", (int2(({}.xy & 63u) ^ 32u) - 32)", bits(*v, false))
                    } else {
                        texel_offset
                    };
                    format!("tex.gather(state, {uv}{offset}, component::{})", lane(*ch))
                }
                Sample::Level(lod) => {
                    if cfg.zero_bias_min_lod {
                        format!("tex.sample(state, {uv}, level({}.x){texel_offset})", float(*lod))
                    } else {
                        // D3D11 sections 7.18 and 22.4.18 apply sampler bias
                        // even when the instruction supplies an explicit LOD.
                        format!("tex.sample(state, {uv}, level(max({}.x + {bias}, min_lod)){texel_offset})", float(*lod))
                    }
                }
                Sample::Implicit | Sample::Bias(_) | Sample::Grad(..) => {
                    let lod = match mode {
                        Sample::Implicit if cfg.zero_bias_min_lod => "bias(0.0f)".to_owned(),
                        Sample::Implicit => format!("bias({bias})"),
                        Sample::Bias(v) if cfg.zero_bias_min_lod => format!("bias({}.x)", float(*v)),
                        Sample::Bias(v) => format!("bias({bias} + {}.x)", float(*v)),
                        Sample::Grad(dx, dy) => {
                            let (grad, sw) = if cube { ("gradientcube", "xyz") } else { ("gradient2d", "xy") };
                            if cfg.zero_bias_min_lod {
                                format!("{grad}({}.{sw}, {}.{sw})", float(*dx), float(*dy))
                            } else {
                                format!("{grad}({}.{sw} * exp2({bias}), {}.{sw} * exp2({bias}))", float(*dx), float(*dy))
                            }
                        }
                        _ => unreachable!(),
                    };
                    if cfg.zero_bias_min_lod {
                        format!("tex.sample(state, {uv}, {lod}{texel_offset})")
                    } else {
                        format!("tex.sample(state, {uv}, {lod}, min_lod_clamp(min_lod){texel_offset})")
                    }
                }
            };
            if cfg.compat_fast {
                writeln!(s, "    result = as_type<uint4>({call});").unwrap();
            } else {
                if !cfg.compat && !matches!(mode, Sample::Gather(..) | Sample::Compare { .. } | Sample::GatherCompare { .. }) {
                    half_sample(s, &n, &sam, mode, cube, array, &offset);
                }
                writeln!(
                    s,
                    "    if (min_lod <= float(tex.get_num_mip_levels()-1u){extra}) result = as_type<uint4>({call});"
                )
                .unwrap();
                writeln!(s, "    else result = as_type<uint4>({missing});\n  }}").unwrap();
            }
        }
        Action::TextureSize { mip, mode } => {
            let count = if array { "tex.get_array_size()" } else { "0u" };
            writeln!(
                s,
                "  const uint mip = {}.x;\n  result.w = tex.get_num_mip_levels();\n  result.z = {count};",
                bits(*mip, false)
            )
            .unwrap();
            s.push_str("  if (mip < result.w) result.xy = uint2(tex.get_width(mip), tex.get_height(mip));\n");
            if *mode != 2 {
                s.push_str("  float4 sizes = float4(result);\n");
                if *mode == 1 {
                    s.push_str("  sizes.xy = 1.0f / sizes.xy;\n");
                }
                s.push_str("  result = as_type<uint4>(sizes);\n");
            }
        }
        _ => unreachable!(),
    }
    if !cfg.compat_fast {
        s.push_str("}\n");
    }
}
