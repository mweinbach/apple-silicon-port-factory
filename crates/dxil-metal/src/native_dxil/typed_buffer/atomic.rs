//! R32 integer UAVs have one exact device word per element in either view
//! representation. Use the same memory and relaxed ordering as the shared
//! interlocked lowering, including for ordinary accesses which may alias it.
use super::*;

// Compute the complete upper words from the renderer's encoders. In
// particular a mapped native SRV and an unmarked legacy texture cannot
// establish a writable R32 range. A native word UAV may carry an 8-bit
// texture-view prefix in bits 32..40 while `gpu_va` and `size` still name the
// exact writable word range.
fn tags(component: u32) -> Option<(u64, u64)> {
    let fmt = match component {
        4 => R32Sint,
        5 => R32Uint,
        _ => return None,
    };
    Some((
        buffer_metadata_word_uav(0, fmt == R32Sint),
        buffer_metadata_sw(0, fmt, DEFAULT_SWIZZLE),
    ))
}

pub(super) fn word_slot(component: u32, slot: &DescriptorTableEntry) -> bool {
    let Some((native, software)) = tags(component) else {
        return false;
    };
    let bytes = slot.metadata & BUF_SIZE_MASK;
    let tag = if slot.texture_view_id == 0 {
        software
    } else {
        native | (slot.metadata & (TEX_VIEW_MASK << TEX_VIEW_OFFSET))
    };
    slot.metadata == (tag | bytes)
        && bytes != 0
        && bytes % 4 == 0
        && slot.gpu_va != 0
        && slot.gpu_va % 4 == 0
        && slot.gpu_va.checked_add(bytes).is_some()
}

impl ResourceAccess {
    /// Whether this stage accesses the buffer through device atomic words,
    /// including ordinary loads and stores that could alias an interlocked
    /// operation. Use the complete access list for this stage and the final
    /// validated slot (None for a root address). This only identifies the
    /// generated access path. Check provenance, residency, D3D aliasing
    /// rules and actual byte ranges separately before allowing overlap.
    pub fn uses_atomic_buffer_words(
        &self,
        stage: &[Self],
        slot: Option<&DescriptorTableEntry>,
    ) -> bool {
        if !super::super::memory::atomic::may_alias(stage, self) {
            return false;
        }
        match self.kind {
            ResourceKind::Raw | ResourceKind::Structured { .. } => true,
            ResourceKind::TypedBuffer { component } if self.class == Class::Uav => {
                slot.is_some_and(|s| word_slot(component, s))
            }
            _ => false,
        }
    }
}

pub(in crate::native_dxil) fn check(
    r: &ResourceAccess,
    component: u32,
    slot: &DescriptorTableEntry,
) -> Result<()> {
    if r.class != Class::Uav || !r.read || !r.write || tags(component).is_none() {
        return Err(unsupported(
            "typed interlocked requires an integer read/write UAV",
        ));
    }
    if slot != &DescriptorTableEntry::NULL && !word_slot(component, slot) {
        return Err(unsupported(
            "typed interlocked requires an exact matching R32_UINT/SINT UAV word range",
        ));
    }
    Ok(())
}

fn guard(component: u32) -> Result<String> {
    let (native, software) = tags(component).ok_or_else(|| invalid("non-integer typed atomic"))?;
    let keep = !(TEX_VIEW_MASK as u32);
    Ok(format!(
        "((uint(slot.meta >> 32) & {keep:#x}u) == {}u || uint(slot.meta >> 32) == {}u)",
        native >> 32,
        software >> 32
    ))
}

/// The shared emitter loads the slot and checks the pointer and byte range.
/// The submitter validates base alignment and the exact format beforehand.
pub(in crate::native_dxil) fn offset(s: &mut String, component: u32, index: &str) -> Result<()> {
    writeln!(s, "    if (!{}) size = 0ul;", guard(component)?).unwrap();
    writeln!(s, "    ulong offset = ulong({index}) * 4ul;").unwrap();
    Ok(())
}

pub(super) fn ordinary(
    s: &mut String,
    ir: &Shader,
    i: &Inst,
    op: u32,
    r: &ResourceAccess,
    component: u32,
    access: &str,
) -> Result<()> {
    s.push_str("  {\n");
    emit::buffer(s, r)?;
    writeln!(s, "    if ({}) {{", guard(component)?).unwrap();
    let v = |n: usize| emit::value(ir, i.args[n]);
    match op {
        68 => writeln!(
            s,
            "      v{} = uint4(pf_atomic_load(p, size, ulong({}) * 4ul), 0u, 0u, 1u);",
            i.result.unwrap(),
            v(1)?
        )
        .unwrap(),
        69 => writeln!(
            s,
            "      pf_atomic_store(p, size, ulong({}) * 4ul, {});",
            v(1)?,
            v(3)?
        )
        .unwrap(),
        72 => writeln!(s, "      v{}.x = uint(size >> 2);", i.result.unwrap()).unwrap(),
        _ => return Err(invalid("unexpected ordinary typed word operation")),
    }
    s.push_str("    } else {\n");
    if r.atomic {
        // A checked interlocked binding can only take this path when null.
        if let Some(id) = i.result {
            writeln!(s, "      v{id} = uint4(0u);").unwrap();
        }
    } else {
        // Another UAV in the same program may legitimately use a different
        // format. The submitter must exclude overlapping non-word views.
        let view = emit::table(r, &descriptor_type(component, access)?)?;
        emit_view(s, ir, i, op, &view, component, "")?;
    }
    s.push_str("    }\n  }\n");
    Ok(())
}
