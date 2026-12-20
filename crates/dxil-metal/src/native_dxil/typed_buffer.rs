//! Typed buffer operations use the renderer's 24-byte descriptor. Native
//! textures now start at the exact byte, though legacy identity views may
//! include an alignment prefix. Software views carry a format and mapping.
//! Never specialize a pipeline on the descriptors present when it is built.
use super::{emit, invalid, ir::*, unsupported, ResourceAccess, ResourceKind, Result};
use crate::{runtime::*, DescriptorRangeType as Class};
use std::{fmt::Write, sync::OnceLock};

pub(super) mod atomic;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Channels {
    Sint,
    Uint,
    Float,
    Snorm,
    Unorm,
}

impl Channels {
    fn from_dxil(component: u32) -> Result<Self> {
        Ok(match component {
            4 => Self::Sint,
            5 => Self::Uint,
            9 => Self::Float,
            13 => Self::Snorm,
            14 => Self::Unorm,
            _ => return Err(unsupported(format!("typed buffer component {component}"))),
        })
    }

    fn msl(self) -> &'static str {
        match self {
            Self::Sint => "int",
            Self::Uint => "uint",
            Self::Float | Self::Snorm | Self::Unorm => "float",
        }
    }
}

// The tags and sizes come from the same enum as the renderer. The DXIL
// component describes the shader-visible value, not its storage width.
use SwTypedFormat::*;
const FORMATS: &[(Channels, &[SwTypedFormat])] = &[
    (
        Channels::Sint,
        &[
            R32Sint,
            R32G32Sint,
            R32G32B32Sint,
            R32G32B32A32Sint,
            R16Sint,
            R16G16Sint,
            R16G16B16A16Sint,
            R8Sint,
            R8G8Sint,
            R8G8B8A8Sint,
        ],
    ),
    (
        Channels::Uint,
        &[
            R32Uint,
            R32G32Uint,
            R32G32B32Uint,
            R32G32B32A32Uint,
            R16Uint,
            R16G16Uint,
            R16G16B16A16Uint,
            R8Uint,
            R8G8Uint,
            R8G8B8A8Uint,
            R10G10B10A2Uint,
        ],
    ),
    (
        Channels::Float,
        &[
            R32Float,
            R32G32Float,
            R32G32B32Float,
            R32G32B32A32Float,
            R16Float,
            R16G16Float,
            R16G16B16A16Float,
            R11G11B10Float,
        ],
    ),
    (
        Channels::Snorm,
        &[
            R8Snorm,
            R8G8Snorm,
            R8G8B8A8Snorm,
            R16Snorm,
            R16G16Snorm,
            R16G16B16A16Snorm,
        ],
    ),
    (
        Channels::Unorm,
        &[
            R8Unorm,
            R8G8Unorm,
            R8G8B8A8Unorm,
            R16Unorm,
            R16G16Unorm,
            R16G16B16A16Unorm,
            R10G10B10A2Unorm,
            B8G8R8A8Unorm,
            B8G8R8X8Unorm,
        ],
    ),
];

fn formats() -> impl Iterator<Item = (SwTypedFormat, Channels)> {
    FORMATS
        .iter()
        .flat_map(|&(c, fs)| fs.iter().map(move |&f| (f, c)))
}

pub(super) fn kind(component: u32) -> Result<ResourceKind> {
    Channels::from_dxil(component)?;
    Ok(ResourceKind::TypedBuffer { component })
}

// Signature, handle, index, store class and live value lanes are checked by
// the common buffer verifier. Typed stores always supply all four lanes.
pub(super) fn verify_access(
    ir: &Shader,
    i: &Inst,
    op: u32,
    component: u32,
    scalar: Scalar,
) -> Result<()> {
    if !matches!(op, 68 | 69) || !ir.undef(i.args[2]) {
        return Err(invalid(
            "typed buffer requires bufferLoad/Store without a byte offset",
        ));
    }
    let expected = match Channels::from_dxil(component)? {
        Channels::Sint | Channels::Uint => Scalar::U32,
        _ => Scalar::F32,
    };
    if scalar != expected {
        return Err(invalid(
            "typed buffer overload disagrees with component type",
        ));
    }
    if op == 69 && ir.uint(i.args[7])? != 15 {
        return Err(invalid("typed buffer store requires all four lanes"));
    }
    Ok(())
}

pub(super) fn check_descriptor(
    class: Class,
    component: u32,
    slot: &DescriptorTableEntry,
) -> Result<()> {
    let channels = Channels::from_dxil(component)?;
    if !matches!(class, Class::Srv | Class::Uav) {
        return Err(invalid("typed buffer must be an SRV or UAV"));
    }
    if slot == &DescriptorTableEntry::NULL {
        return Ok(());
    }
    if class == Class::Uav && atomic::word_slot(component, slot) {
        return Ok(());
    }
    let meta = slot.metadata;
    let size = meta & BUF_SIZE_MASK;
    let tag = (meta >> SW_FORMAT_OFFSET) & SW_FORMAT_MASK;
    if slot.gpu_va == 0 || size == 0 {
        return Err(unsupported("empty non-null typed buffer descriptor"));
    }
    if slot.gpu_va.checked_add(size).is_none() {
        return Err(unsupported("typed buffer address overflow"));
    }
    let mapping = ((meta >> SWIZZLE_OFFSET) & SWIZZLE_MASK) as u32;
    if tag == 0 && mapping == 0 {
        // The pixel format and actual texture width are opaque here. The
        // caller must validate view compatibility and residency separately.
        let prefix = (meta >> TEX_VIEW_OFFSET) & TEX_VIEW_MASK;
        if slot.texture_view_id == 0 || meta != buffer_metadata(size, prefix as u32, true) {
            return Err(unsupported("native typed buffer descriptor encoding"));
        }
        return Ok(());
    }
    // A mapped native texture already applies the swizzle. The renderer
    // uses that field to identify which channels the view actually stores.
    let code = if tag == 0 { u64::from(mapping) } else { tag };
    let (fmt, storage) = formats()
        .find(|(f, _)| *f as u64 == code)
        .ok_or_else(|| unsupported(format!("unsupported typed buffer format tag {code}")))?;
    if storage != channels && !(channels == Channels::Float && storage.msl() == "float") {
        return Err(unsupported(format!(
            "typed buffer component {component} with {fmt:?}"
        )));
    }
    if tag == 0 {
        let prefix = ((meta >> TEX_VIEW_OFFSET) & TEX_VIEW_MASK) as u32;
        if class != Class::Srv
            || slot.texture_view_id == 0
            || meta != buffer_metadata_mapped_with_prefix(size, fmt, prefix)
            || slot.gpu_va % fmt.bpe().min(4) != 0
            || (size != BUF_SIZE_MASK && size % fmt.bpe() != 0)
        {
            return Err(unsupported(
                "mapped native typed buffer descriptor encoding",
            ));
        }
        return Ok(());
    }
    if class == Class::Uav
        && (mapping != DEFAULT_SWIZZLE
            || matches!(
                fmt,
                R32G32B32Float | R32G32B32Sint | R32G32B32Uint | B8G8R8X8Unorm
            ))
    {
        return Err(unsupported("swizzled or read-only typed buffer UAV"));
    }
    if size == BUF_SIZE_MASK && fmt.bpe() > 1 {
        return Err(unsupported(
            "ambiguous saturated software typed buffer size",
        ));
    }
    if slot.texture_view_id != 0
        || meta != buffer_metadata_sw(size, fmt, mapping)
        || (0..4).any(|i| (mapping >> (3 * i)) & 7 > 5)
        || size % fmt.bpe() != 0
        || slot.gpu_va % fmt.bpe().min(4) != 0
    {
        return Err(unsupported("software typed buffer descriptor encoding"));
    }
    Ok(())
}

pub(super) fn preamble() -> &'static str {
    static HELPERS: OnceLock<String> = OnceLock::new();
    HELPERS.get_or_init(|| {
        let mut s = String::from("\nnamespace pf_tb {\n");
        writeln!(s, "inline bool typed(ulong m) {{ return (m >> {TYPED_BUFFER_OFFSET}) != 0; }}").unwrap();
        writeln!(s, "inline uint format(ulong m) {{ return uint(m >> {SW_FORMAT_OFFSET}) & {SW_FORMAT_MASK}u; }}").unwrap();
        writeln!(s, "inline uint format_hi(uint hi) {{ return (hi >> {}) & {SW_FORMAT_MASK}u; }}", SW_FORMAT_OFFSET - 32).unwrap();
        writeln!(s, "inline uint prefix(ulong m) {{ return uint(m >> {TEX_VIEW_OFFSET}) & {TEX_VIEW_MASK}u; }}").unwrap();
        writeln!(s, "inline uint prefix_hi(uint hi) {{ return (hi >> {}) & {TEX_VIEW_MASK}u; }}", TEX_VIEW_OFFSET - 32).unwrap();
        writeln!(s, "inline uint mapping(ulong m) {{ return uint(m >> {SWIZZLE_OFFSET}) & {SWIZZLE_MASK}u; }}").unwrap();
        writeln!(s, "constant uint identity = {DEFAULT_SWIZZLE}u;").unwrap();
        writeln!(
            s,
            "constant uint native_hi = 1u << {};",
            TYPED_BUFFER_OFFSET - 32
        )
        .unwrap();
        writeln!(
            s,
            "constexpr uint sw_hi(uint f) {{ return (f << {}) | (identity << {}) | (1u << {}); }}",
            SW_FORMAT_OFFSET - 32,
            SWIZZLE_OFFSET - 32,
            TYPED_BUFFER_OFFSET - 32,
        )
        .unwrap();
        s.push_str("enum : uint {\n");
        for (fmt, _) in formats() {
            writeln!(s, "{fmt:?} = {}u,", fmt as u32).unwrap();
        }
        s.push_str("};\n");
        s.push_str("__attribute__((always_inline)) inline uint stride(uint f) { switch (f) {\n");
        for (fmt, _) in formats() {
            writeln!(s, "case {fmt:?}: return {}u;", fmt.bpe()).unwrap();
        }
        s.push_str("default: return 0u; } }\n");
        s.push_str(include_str!("typed_buffer.metal"));
        s.push_str("}\n");
        s
    })
}

pub(super) fn descriptor_type(component: u32, access: &str) -> Result<String> {
    let t = Channels::from_dxil(component)?.msl();
    Ok(format!("pf_tb::Slot<{t}, access::{access}>"))
}

pub(super) fn emit(
    s: &mut String,
    ir: &Shader,
    i: &Inst,
    op: u32,
    r: &ResourceAccess,
    plan: &super::bindings::Plan,
) -> Result<()> {
    let stage = &plan.access;
    let ResourceKind::TypedBuffer { component } = r.kind else {
        return Err(invalid("expected typed buffer"));
    };
    let access = if r.needs_texture_read_write_for(stage, plan.compat && !plan.ordered.typed(r)) {
        "read_write"
    } else if r.write {
        "write"
    } else {
        "read"
    };
    if r.class == Class::Uav
        && (r.atomic || super::memory::atomic::may_alias_for(stage, r, plan.compat))
    {
        return atomic::ordinary(s, ir, i, op, r, component, access);
    }
    let slot = if plan.ordered.typed(r) {
        plan.ordered.slot(r)?
    } else {
        emit::table(r, &descriptor_type(component, access)?)?
    };
    let compat_flag = if plan.compat_fast && !plan.ordered.typed(r) && !r.guarded_heap() {
        ", true"
    } else {
        ""
    };
    let native_expr = if plan.compat
        && plan.function_constants
        && !plan.ordered.typed(r)
        && r.count == Some(1)
        && r.index_value.is_none()
        && !r.guarded_index()
        && !r.guarded_heap()
    {
        if let Some(g) = r.inactive {
            Some(format!(
                "(({} & {}u) != 0u && !pf_exclude{})",
                super::PF_SPEC_FLAGS_FC_NAME,
                super::PF_SPEC_NATIVE_TYPED_BUFFERS,
                g.group
            ))
        } else {
            Some(format!(
                "({} & {}u) != 0u",
                super::PF_SPEC_FLAGS_FC_NAME,
                super::PF_SPEC_NATIVE_TYPED_BUFFERS
            ))
        }
    } else {
        None
    };
    let omit_fence = op == 69 && plan.terminal_texture_writes.contains(&i.loc);
    let native_only = if omit_fence {
        let native_arg = native_expr.as_deref().unwrap_or("false");
        let compat_arg = if compat_flag.is_empty() { "false" } else { "true" };
        format!(", {native_arg}, {compat_arg}, false")
    } else if let Some(native_arg) = native_expr {
        format!(", {native_arg}{compat_flag}")
    } else if !compat_flag.is_empty() {
        ", false, true".to_owned()
    } else {
        String::new()
    };
    emit_view(s, ir, i, op, &slot, component, &native_only)
}

fn emit_view(
    s: &mut String,
    ir: &Shader,
    i: &Inst,
    op: u32,
    slot: &str,
    component: u32,
    native_only: &str,
) -> Result<()> {
    let t = Channels::from_dxil(component)?.msl();
    let vector = if t == "float" { "float4" } else { "uint4" };
    let v = |n: usize| emit::value(ir, i.args[n]);
    match op {
        68 => writeln!(
            s,
            "  v{} = as_type<{vector}>(pf_tb::load({slot}, {}{native_only}));",
            i.result.unwrap(),
            v(1)?
        )
        .unwrap(),
        69 => {
            let lanes = (3..7).map(v).collect::<Result<Vec<_>>>()?.join(", ");
            writeln!(
                s,
                "  pf_tb::store({slot}, {}, as_type<{t}4>({vector}({lanes})){native_only});",
                v(1)?
            )
            .unwrap();
        }
        72 => writeln!(
            s,
            "  v{}.x = pf_tb::width({slot}{native_only});",
            i.result.unwrap()
        )
        .unwrap(),
        _ => return Err(invalid(format!("unverified typed buffer opcode {op}"))),
    }
    Ok(())
}

#[cfg(test)]
mod tests;
