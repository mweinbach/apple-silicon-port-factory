//! Conservative record-time derivation of `pf_spec_flags` for live direct
//! native DXIL dispatches and draws.
//!
//! Only immutable root arguments, static samplers, and D3D12 non-volatile
//! descriptor-table entries (`flags & DESCRIPTORS_VOLATILE == 0`) are inspected.
//! Volatile tables, indirect draws/dispatches, and any unproven slot clear the
//! matching specialization bit so the fallback stays 100% sound.

use super::registry::{bound_heaps, buffer_covers_va};
use crate::metal::{
    binding::{self, RootState},
    device,
    resource::hw_min_lod_covers_with,
    views,
};
use dxil_metal::{
    native::NativeBindings,
    native_dxil as nd,
    root_signature::flags as rs_flags,
    runtime::DESCRIPTOR_TABLE_ENTRY_SIZE,
    CompiledShader, DescriptorRangeType as Class, RootSignature,
};

const ALL_NO_INACTIVE: u32 = nd::PF_SPEC_NO_INACTIVE
    | nd::PF_SPEC_NO_INACTIVE_0
    | nd::PF_SPEC_NO_INACTIVE_1
    | nd::PF_SPEC_NO_INACTIVE_2
    | nd::PF_SPEC_NO_INACTIVE_3;

/// Bitmask covering every `PF_SPEC_*` flag derivable for live direct
/// draws/dispatches (`PF_SPEC_DIRECT_ROOT` and `PF_SPEC_EXCLUDED_*` remain
/// snapshot-only unless the live root wrapper is also specialized).
pub(crate) const PF_SPEC_ALL_MASK: u32 = nd::PF_SPEC_ALL_NON_NULL
    | nd::PF_SPEC_ZERO_BIAS
    | nd::PF_SPEC_ZERO_MIN_LOD
    | nd::PF_SPEC_NO_PACKED_FILTER
    | nd::PF_SPEC_NO_MIP_PROJECT
    | ALL_NO_INACTIVE
    | nd::PF_SPEC_ORDINARY_SAMPLER
    | nd::PF_SPEC_CBV_IN_BOUNDS
    | nd::PF_SPEC_SRV_NON_NULL
    | nd::PF_SPEC_WHOLE_RECORDS
    | nd::PF_SPEC_UAV_NON_NULL
    | nd::PF_SPEC_UNCHECKED_BUFFERS
    | nd::PF_SPEC_NATIVE_TYPED_BUFFERS;

/// True when `shader` declares the native `pf_spec_flags` `uint` constant.
#[inline]
pub(crate) fn shader_has_native_spec(shader: &CompiledShader) -> bool {
    shader.reflection.function_constants.iter().any(|c| {
        c.name == nd::PF_SPEC_FLAGS_FC_NAME && c.ty == nd::PF_SPEC_FLAGS_MTL_TYPE
    })
}

fn check_sampler(d: &views::SamplerDesc, flags: &mut u32) {
    if d.mip_lod_bias.to_bits() != 0 {
        *flags &= !nd::PF_SPEC_ZERO_BIAS;
    }
    let (_, limits) = nd::sampler::native_border_words(
        d.filter,
        d.max_anisotropy,
        d.min_lod,
        d.max_lod,
        d.address,
        d.border,
    );
    if limits != 0 {
        *flags &= !nd::PF_SPEC_ORDINARY_SAMPLER;
    }
}

fn clear_for_access(a: &nd::ResourceAccess, flags: &mut u32) {
    let guarded = a.guarded_index() || a.guarded_heap();
    let is_tex = a.kind.texture_component().is_some();
    let is_structured = matches!(a.kind, nd::ResourceKind::Structured { .. });
    let is_typed_buf = matches!(a.kind, nd::ResourceKind::TypedBuffer { .. });
    if is_typed_buf {
        *flags &= !nd::PF_SPEC_NATIVE_TYPED_BUFFERS;
    }
    match a.class {
        Class::Sampler => {
            *flags &= !(nd::PF_SPEC_ZERO_BIAS | nd::PF_SPEC_ORDINARY_SAMPLER);
        }
        Class::Cbv => {
            *flags &= !nd::PF_SPEC_CBV_IN_BOUNDS;
        }
        Class::Srv => {
            if is_tex {
                if !guarded {
                    *flags &= !nd::PF_SPEC_ALL_NON_NULL;
                }
                *flags &= !(nd::PF_SPEC_ZERO_MIN_LOD | nd::PF_SPEC_NO_PACKED_FILTER);
            } else {
                if !guarded {
                    *flags &= !nd::PF_SPEC_SRV_NON_NULL;
                }
                if is_structured {
                    *flags &= !nd::PF_SPEC_WHOLE_RECORDS;
                }
            }
        }
        Class::Uav => {
            if is_tex {
                if !guarded {
                    *flags &= !nd::PF_SPEC_ALL_NON_NULL;
                }
            } else {
                if !guarded {
                    *flags &= !nd::PF_SPEC_UAV_NON_NULL;
                }
                if is_structured {
                    *flags &= !nd::PF_SPEC_WHOLE_RECORDS;
                }
            }
        }
    }
}

/// Derive conservative `pf_spec_flags` for one native DXIL shader stage at
/// direct command-recording time. Returns `0` when the shader does not declare
/// `pf_spec_flags` or lacks `NativeBindings::Dxil`.
pub(crate) fn live_flags(
    rs: &RootSignature,
    root: &RootState,
    heap_bases: [u64; 2],
    shader: &CompiledShader,
) -> u32 {
    if !shader_has_native_spec(shader) {
        return 0;
    }
    let Some(NativeBindings::Dxil(access)) = &shader.native_bindings else {
        return 0;
    };
    let heaps = bound_heaps(heap_bases);
    let hw_min_lod = device().is_some_and(|d| d.supports_texture_view_min_lod());
    let mut flags = PF_SPEC_ALL_MASK;

    for a in access {
        // Mip projection and inactive-SRV exclusions are decided at submission
        // time, so keep those guards live whenever the shader references them.
        if a.mip_guard.is_some() {
            flags &= !nd::PF_SPEC_NO_MIP_PROJECT;
        }
        if let Some(g) = a.inactive {
            flags &= !nd::PF_SPEC_NO_INACTIVE;
            if let Some(bit) = nd::pf_spec_no_inactive_bit(g.group) {
                flags &= !bit;
            }
        }
        match a.binding {
            nd::Binding::Constants { .. } => {}
            nd::Binding::StaticSampler { index, .. } => {
                if let Some(ss) = rs.desc().static_samplers.get(index as usize) {
                    check_sampler(&binding::static_sampler_desc(ss), &mut flags);
                } else {
                    flags &= !(nd::PF_SPEC_ZERO_BIAS | nd::PF_SPEC_ORDINARY_SAMPLER);
                }
            }
            nd::Binding::Root { offset } => {
                let Some(va) = root.argument_u64(offset).filter(|&v| v != 0) else {
                    clear_for_access(a, &mut flags);
                    continue;
                };
                match (a.class, a.kind) {
                    (Class::Cbv, nd::ResourceKind::ConstantBuffer { bytes }) => {
                        if va % 16 != 0 || !buffer_covers_va(va, u64::from(bytes)) {
                            flags &= !nd::PF_SPEC_CBV_IN_BOUNDS;
                        }
                    }
                    (Class::Cbv, _) => flags &= !nd::PF_SPEC_CBV_IN_BOUNDS,
                    (Class::Srv | Class::Uav, nd::ResourceKind::Structured { stride }) => {
                        if stride == 0
                            || va % u64::from(nd::pf_spec_structured_align(stride)) != 0
                        {
                            flags &= !nd::PF_SPEC_WHOLE_RECORDS;
                        }
                    }
                    _ => {}
                }
            }
            nd::Binding::Table { offset, index } => {
                if (a.flags & rs_flags::DESCRIPTORS_VOLATILE) != 0
                    || a.count != Some(1)
                    || a.index_value.is_some()
                    || a.guarded_index()
                    || a.guarded_heap()
                {
                    clear_for_access(a, &mut flags);
                    continue;
                }
                let Some(table_va) = root.argument_u64(offset).filter(|&v| v != 0) else {
                    clear_for_access(a, &mut flags);
                    continue;
                };
                let is_sampler = a.class == Class::Sampler;
                let kind = u32::from(is_sampler);
                let Some(slot_va) = u64::from(index)
                    .checked_mul(DESCRIPTOR_TABLE_ENTRY_SIZE as u64)
                    .and_then(|d| table_va.checked_add(d))
                else {
                    clear_for_access(a, &mut flags);
                    continue;
                };
                let Some(entry) = heaps[is_sampler as usize].read_entry(kind, slot_va) else {
                    clear_for_access(a, &mut flags);
                    continue;
                };
                match a.class {
                    Class::Sampler => {
                        if (entry.metadata as u32) != 0 {
                            flags &= !nd::PF_SPEC_ZERO_BIAS;
                        }
                        if (entry.metadata >> 32) != 0 {
                            flags &= !nd::PF_SPEC_ORDINARY_SAMPLER;
                        }
                    }
                    Class::Srv | Class::Uav if a.kind.texture_component().is_some() => {
                        if entry.texture_view_id == 0 {
                            flags &= !nd::PF_SPEC_ALL_NON_NULL;
                        }
                        let min_bits = entry.metadata as u32;
                        if min_bits != 0
                            && !(a.class == Class::Srv
                                && hw_min_lod_covers_with(
                                    hw_min_lod,
                                    (0, 1),
                                    f32::from_bits(min_bits),
                                ))
                        {
                            flags &= !nd::PF_SPEC_ZERO_MIN_LOD;
                        }
                        if (entry.metadata >> 32) != 0 {
                            flags &= !nd::PF_SPEC_NO_PACKED_FILTER;
                        }
                    }
                    Class::Cbv => {
                        if let nd::ResourceKind::ConstantBuffer { bytes } = a.kind {
                            if entry.gpu_va == 0
                                || entry.gpu_va % 16 != 0
                                || (entry.metadata as u32) < bytes
                            {
                                flags &= !nd::PF_SPEC_CBV_IN_BOUNDS;
                            }
                        } else {
                            flags &= !nd::PF_SPEC_CBV_IN_BOUNDS;
                        }
                    }
                    Class::Srv | Class::Uav => {
                        if matches!(a.kind, nd::ResourceKind::TypedBuffer { .. }) {
                            use dxil_metal::runtime as rt;
                            let is_typed = (entry.metadata >> rt::TYPED_BUFFER_OFFSET) != 0;
                            let fmt_tag = (entry.metadata >> rt::SW_FORMAT_OFFSET) & rt::SW_FORMAT_MASK;
                            if !is_typed || fmt_tag != 0 || entry.texture_view_id == 0 {
                                flags &= !nd::PF_SPEC_NATIVE_TYPED_BUFFERS;
                            }
                        }
                        if entry.gpu_va == 0 {
                            if a.class == Class::Srv {
                                flags &= !nd::PF_SPEC_SRV_NON_NULL;
                            } else {
                                flags &= !nd::PF_SPEC_UAV_NON_NULL;
                            }
                            if matches!(a.kind, nd::ResourceKind::Structured { .. }) {
                                flags &= !nd::PF_SPEC_WHOLE_RECORDS;
                            }
                        } else if let nd::ResourceKind::Structured { stride } = a.kind {
                            let view_bytes = entry.metadata as u32;
                            if stride == 0
                                || entry.gpu_va % u64::from(nd::pf_spec_structured_align(stride)) != 0
                                || view_bytes % stride != 0
                            {
                                flags &= !nd::PF_SPEC_WHOLE_RECORDS;
                            }
                        }
                    }
                }
            }
            nd::Binding::Heap { .. } => {
                clear_for_access(a, &mut flags);
            }
        }
    }
    flags
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metal::resource::hw_min_lod_covers_with;

    #[test]
    fn hw_min_lod_covers_finite_on_apple10_only() {
        assert!(!hw_min_lod_covers_with(false, (0, 6), 1.5));
        assert!(hw_min_lod_covers_with(true, (0, 6), 0.0));
        assert!(hw_min_lod_covers_with(true, (0, 6), 1.5));
        assert!(hw_min_lod_covers_with(true, (2, 4), 1.5));
        assert!(hw_min_lod_covers_with(true, (1, 5), 10.0));
        assert!(!hw_min_lod_covers_with(true, (0, 0), 1.5));
        assert!(!hw_min_lod_covers_with(true, (0, 6), f32::NAN));
        assert!(!hw_min_lod_covers_with(true, (0, 6), f32::INFINITY));
        assert!(!hw_min_lod_covers_with(true, (0, 6), f32::NEG_INFINITY));
    }

    #[test]
    fn spec_all_mask_fits_in_live_bits() {
        assert_eq!(PF_SPEC_ALL_MASK & !0x1_ffff, 0);
        assert_eq!(PF_SPEC_ALL_MASK, (1u32 << 17) - 1);
    }
}
