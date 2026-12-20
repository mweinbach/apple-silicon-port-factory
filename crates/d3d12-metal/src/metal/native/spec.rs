//! Conservative record-time derivation of `pf_spec_flags` for live direct
//! native DXIL dispatches and draws.
//!
//! Only immutable root arguments, static samplers, and D3D12 non-volatile
//! descriptor-table entries (`flags & DESCRIPTORS_VOLATILE == 0`) are inspected.
//! Volatile tables, indirect draws/dispatches, and any unproven slot clear the
//! matching specialization bit so the fallback stays 100% sound.

use super::registry::{live_read, BoundHeap};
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

pub(super) const ALL_NO_INACTIVE: u32 = nd::PF_SPEC_NO_INACTIVE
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
    let live_cell = std::cell::OnceCell::new();
    let get_live = || live_cell.get_or_init(live_read).as_deref();
    let mut heaps: Option<[BoundHeap; 2]> = None;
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
                        if va % 16 != 0
                            || !get_live().is_some_and(|r| r.buffer_covers_va(va, u64::from(bytes)))
                        {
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
                let Some(live) = get_live() else {
                    clear_for_access(a, &mut flags);
                    continue;
                };
                let bound = heaps.get_or_insert_with(|| live.bound_heaps(heap_bases));
                let Some(entry) = bound[is_sampler as usize].read_entry_in(live, kind, slot_va)
                else {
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

/// True when `PORT_GFX_NATIVE_SPEC=1` enables lazy per-draw `pf_spec_flags`
/// specialization for direct vertex/pixel `GraphicsPipeline`s (default `false`
/// so graphics draws stay on the precompiled `pf_spec_flags = 0` PSOs without
/// mid-frame Tier-2 compiles).
#[inline]
pub(crate) fn gfx_native_spec_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("PORT_GFX_NATIVE_SPEC")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map_or(false, |v| crate::metal::parse_bool_knob(&v))
    })
}

/// True when `PORT_TG_COALESCE` enables compiler-proven threadgroup coalescing
/// for `compat` native compute shaders (default `true`; set `PORT_TG_COALESCE=0`
/// to disable). `Profile::Strict` shaders always report `TgCoalesce::None`.
#[inline]
pub(crate) fn tg_coalesce_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("PORT_TG_COALESCE")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map_or(true, |v| crate::metal::parse_bool_knob(&v))
    })
}

/// Minimum remaining physical threadgroups after coalescing so the GPU stays saturated.
const TG_COALESCE_MIN_PHYS_GROUPS: u64 = 128;

/// Result of [`choose_coalesced_tg`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CoalescedDispatch {
    /// Total grid threads for `dispatchThreads` when `!exact_groups`, or
    /// physical threadgroup counts for `dispatchThreadgroups` when `exact_groups`.
    pub(crate) grid: [u32; 3],
    /// Physical `threadsPerThreadgroup`.
    pub(crate) phys_tg: [u32; 3],
    /// When `true`, `grid` divides the logical dispatch exactly and the caller
    /// must dispatch via `dispatchThreadgroups` (no partial edge groups).
    pub(crate) exact_groups: bool,
}

/// Compute a coalesced dispatch given a compiler-proven [`nd::TgCoalesce`] mode,
/// declared DXIL `[numthreads]`, logical `Dispatch(x, y, z)` groups, and the
/// compiled PSO's `maxTotalThreadsPerThreadgroup`. Returns `None` when
/// coalescing would not widen the threadgroup (caller dispatches original
/// `groups × orig_tg`).
pub(crate) fn choose_coalesced_tg(
    mode: nd::TgCoalesce,
    orig_tg: [u32; 3],
    groups: [u32; 3],
    max_tg: usize,
) -> Option<CoalescedDispatch> {
    if !tg_coalesce_enabled() {
        return None;
    }
    let min_phys_groups = crate::metal::device()
        .map_or(TG_COALESCE_MIN_PHYS_GROUPS, |d| d.native_caps.min_phys_groups);
    choose_coalesced_tg_with(mode, orig_tg, groups, max_tg, min_phys_groups)
}

fn finalize_coalesced_dispatch(grid: [u32; 3], phys_tg: [u32; 3]) -> CoalescedDispatch {
    if grid[0].is_multiple_of(phys_tg[0])
        && grid[1].is_multiple_of(phys_tg[1])
        && grid[2].is_multiple_of(phys_tg[2])
    {
        CoalescedDispatch {
            grid: [grid[0] / phys_tg[0], grid[1] / phys_tg[1], grid[2] / phys_tg[2]],
            phys_tg,
            exact_groups: true,
        }
    } else {
        CoalescedDispatch { grid, phys_tg, exact_groups: false }
    }
}

fn choose_coalesced_tg_with(
    mode: nd::TgCoalesce,
    orig_tg: [u32; 3],
    groups: [u32; 3],
    max_tg: usize,
    min_phys_groups: u64,
) -> Option<CoalescedDispatch> {
    if mode == nd::TgCoalesce::None {
        return None;
    }
    let orig_total = orig_tg.into_iter().try_fold(1u32, u32::checked_mul)?;
    let mode_cap = mode.max_threads(orig_total) as usize;
    let total_groups = groups.into_iter().try_fold(1u64, |a, g| a.checked_mul(u64::from(g)))?;
    let limit = u32::try_from(max_tg.min(mode_cap).min(1024)).ok()?;
    let total_threads = total_groups.checked_mul(u64::from(orig_total))?;
    // Skip tiny dispatches with fewer than `256 * min_phys_groups` threads
    // (32,768 = 1,024 SIMD32 groups at the default floor) so widening does not
    // under-fill wide GPUs.
    if orig_total == 0
        || orig_total >= limit
        || total_groups < min_phys_groups.saturating_mul(2)
        || total_threads < min_phys_groups.saturating_mul(256)
    {
        return None;
    }
    let grid = [
        groups[0].checked_mul(orig_tg[0])?,
        groups[1].checked_mul(orig_tg[1])?,
        groups[2].checked_mul(orig_tg[2])?,
    ];
    match mode {
        nd::TgCoalesce::None => None,
        nd::TgCoalesce::Any(_) => {
            let mut ptg = orig_tg;
            let mut factor = 1u32;
            let prefer_1d = orig_tg[1] == 1 && orig_tg[2] == 1;
            let keep_2d_slice = orig_tg[2] == 1;
            while orig_total.saturating_mul(factor).saturating_mul(2) <= limit
                && total_groups / u64::from(factor * 2) >= min_phys_groups
            {
                let mut best: Option<usize> = None;
                let has_xy_room = (ptg[0] * 2 <= 1024 && ptg[0] < grid[0])
                    || (ptg[1] * 2 <= 1024 && ptg[1] < grid[1]);
                for d in 0..3 {
                    let dim_max = if d == 2 { 64 } else { 1024 };
                    if ptg[d] * 2 > dim_max || ptg[d] >= grid[d] {
                        continue;
                    }
                    if d == 2 && keep_2d_slice && has_xy_room {
                        continue;
                    }
                    best = match best {
                        None => Some(d),
                        Some(b) => {
                            if prefer_1d && b == 0 {
                                Some(0)
                            } else if ptg[d] < ptg[b]
                                || (ptg[d] == ptg[b] && d == 1 && b == 0 && !prefer_1d)
                            {
                                Some(d)
                            } else {
                                Some(b)
                            }
                        }
                    };
                }
                let Some(d) = best else { break };
                ptg[d] *= 2;
                factor *= 2;
            }
            (factor > 1).then(|| finalize_coalesced_dispatch(grid, ptg))
        }
        nd::TgCoalesce::Outer(_) | nd::TgCoalesce::SimdPacked(_) => {
            // Metal caps threadgroup depth at 64. For `Outer` `[1, 1, 64]`
            // shaders (no shared memory or barriers), pack logical z=64 groups
            // contiguously along x (`[64 * kx, ky, 1]`) so every 32-lane
            // SIMDgroup retains exact logical membership while matching the
            // coordinate remap emitted in `native_dxil::emit`.
            if matches!(mode, nd::TgCoalesce::Outer(_)) && orig_tg == [1, 1, 64] {
                let mut kx = 1u32;
                while kx * 2 * 64 <= limit
                    && kx < groups[0]
                    && total_groups / u64::from(kx * 2) >= min_phys_groups
                {
                    kx *= 2;
                }
                let mut ky = 1u32;
                while kx * ky * 2 * 64 <= limit
                    && ky < groups[1]
                    && total_groups / u64::from(kx * ky * 2) >= min_phys_groups
                {
                    ky *= 2;
                }
                return if kx * ky > 1 {
                    let packed_grid = [groups[0].checked_mul(64)?, groups[1], groups[2]];
                    Some(finalize_coalesced_dispatch(packed_grid, [64 * kx, ky, 1]))
                } else {
                    None
                };
            }
            let outer = if orig_tg[2] > 1 {
                2
            } else if orig_tg[1] > 1 {
                1
            } else {
                0
            };
            let dim_max = if outer == 2 { 64 } else { 1024 };
            let k_cap = match mode {
                nd::TgCoalesce::SimdPacked(m) => m,
                _ => u32::MAX,
            };
            let mut k = 1u32;
            while k * 2 <= k_cap
                && orig_total.saturating_mul(k * 2) <= limit
                && orig_tg[outer].saturating_mul(k * 2) <= dim_max
                && orig_tg[outer].saturating_mul(k) < grid[outer]
                && total_groups / u64::from(k * 2) >= min_phys_groups
            {
                k *= 2;
            }
            if k > 1 {
                let mut ptg = orig_tg;
                ptg[outer] *= k;
                Some(finalize_coalesced_dispatch(grid, ptg))
            } else {
                None
            }
        }
        nd::TgCoalesce::GroupPacked(max_k) => {
            // Widen only the outermost non-1 dimension by an exact divisor so every
            // 32-lane SIMDgroup preserves its original thread membership and lane
            // order (required for shaders that assume intra-SIMD lockstep between
            // shared-memory reads and writes) and `local_index / orig_total` maps
            // cleanly to each replicated shared-memory slice.
            let outer = if orig_tg[2] > 1 {
                2
            } else if orig_tg[1] > 1 {
                1
            } else {
                0
            };
            let dim_max = if outer == 2 { 64 } else { 1024 };
            let mut best_k = 0u32;
            for k in 2..=max_k {
                if groups[outer].is_multiple_of(k)
                    && orig_tg[outer].saturating_mul(k) <= dim_max
                    && orig_total.saturating_mul(k) <= limit
                    && total_groups / u64::from(k) >= min_phys_groups
                {
                    best_k = k;
                }
            }
            if best_k >= 2 {
                let mut g = groups;
                let mut ptg = orig_tg;
                g[outer] /= best_k;
                ptg[outer] *= best_k;
                Some(CoalescedDispatch { grid: g, phys_tg: ptg, exact_groups: true })
            } else {
                None
            }
        }
    }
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

    #[test]
    fn choose_coalesced_tg_respects_mode_cap_and_divisors() {
        assert_eq!(choose_coalesced_tg_with(nd::TgCoalesce::None, [8, 8, 1], [100, 100, 1], 1024, 128), None);
        // Any respects its compiler cap, stays 2D-balanced, and uses exact_groups when divisible.
        let any_256 = choose_coalesced_tg_with(nd::TgCoalesce::Any(256), [8, 8, 1], [100, 100, 1], 1024, 128).unwrap();
        assert_eq!(any_256, CoalescedDispatch { grid: [50, 50, 1], phys_tg: [16, 16, 1], exact_groups: true });
        // Odd grids stay on dispatchThreads (exact_groups: false).
        let any_odd = choose_coalesced_tg_with(nd::TgCoalesce::Any(256), [8, 8, 1], [101, 100, 1], 1024, 128).unwrap();
        assert_eq!(any_odd, CoalescedDispatch { grid: [808, 800, 1], phys_tg: [16, 16, 1], exact_groups: false });
        // Any skips tiny dispatches below 2 * min_phys_groups or 256 * min_phys_groups threads.
        assert_eq!(choose_coalesced_tg_with(nd::TgCoalesce::Any(1024), [8, 8, 1], [16, 15, 1], 1024, 128), None);
        assert_eq!(choose_coalesced_tg_with(nd::TgCoalesce::Any(1024), [8, 8, 1], [30, 17, 1], 1024, 128), None);
        // Any keeps 2D slices flat when x/y can grow and breaks x/y ties toward y.
        let any_slice = choose_coalesced_tg_with(nd::TgCoalesce::Any(128), [8, 8, 1], [4, 4, 32], 1024, 128).unwrap();
        assert_eq!(any_slice, CoalescedDispatch { grid: [4, 2, 32], phys_tg: [8, 16, 1], exact_groups: true });
        // Any still widens z when x/y are already full.
        let any_z = choose_coalesced_tg_with(nd::TgCoalesce::Any(128), [8, 8, 1], [1, 1, 512], 1024, 128).unwrap();
        assert_eq!(any_z, CoalescedDispatch { grid: [1, 1, 256], phys_tg: [8, 8, 2], exact_groups: true });
        // SimdPacked widens only the outermost non-1 dimension up to k.
        let simd = choose_coalesced_tg_with(nd::TgCoalesce::SimdPacked(4), [8, 4, 1], [120, 120, 1], 1024, 128).unwrap();
        assert_eq!(simd, CoalescedDispatch { grid: [120, 30, 1], phys_tg: [8, 16, 1], exact_groups: true });
        // Outer [1, 1, 64] packs along x/y so Metal's z<=64 cap does not block coalescing.
        let outer_z = choose_coalesced_tg_with(nd::TgCoalesce::Outer(1024), [1, 1, 64], [1024, 1, 1], 1024, 128).unwrap();
        assert_eq!(outer_z, CoalescedDispatch { grid: [128, 1, 1], phys_tg: [512, 1, 1], exact_groups: true });
        let outer_z_odd = choose_coalesced_tg_with(nd::TgCoalesce::Outer(1024), [1, 1, 64], [1025, 1, 1], 1024, 128).unwrap();
        assert_eq!(outer_z_odd, CoalescedDispatch { grid: [1025 * 64, 1, 1], phys_tg: [512, 1, 1], exact_groups: false });
        let outer_z_xy = choose_coalesced_tg_with(nd::TgCoalesce::Outer(1024), [1, 1, 64], [2, 1024, 1], 1024, 128).unwrap();
        assert_eq!(outer_z_xy, CoalescedDispatch { grid: [1, 128, 1], phys_tg: [128, 8, 1], exact_groups: true });
        assert_eq!(choose_coalesced_tg_with(nd::TgCoalesce::Outer(1024), [1, 1, 64], [1, 1, 1024], 1024, 128), None);
        // GroupPacked widens only the outermost non-1 dimension by an exact divisor.
        let gp = choose_coalesced_tg_with(nd::TgCoalesce::GroupPacked(8), [8, 8, 1], [160, 90, 1], 512, 128).unwrap();
        assert_eq!(gp, CoalescedDispatch { grid: [160, 15, 1], phys_tg: [8, 48, 1], exact_groups: true });
        let gp_odd = choose_coalesced_tg_with(nd::TgCoalesce::GroupPacked(8), [8, 8, 1], [115, 65, 1], 512, 128).unwrap();
        assert_eq!(gp_odd, CoalescedDispatch { grid: [115, 13, 1], phys_tg: [8, 40, 1], exact_groups: true });
        // Prime outer dimension above max_k cannot pack without partial edge groups.
        assert_eq!(choose_coalesced_tg_with(nd::TgCoalesce::GroupPacked(8), [8, 8, 1], [160, 103, 1], 512, 128), None);
        // min_phys_groups bounds GroupPacked factor (1980 / 11 = 180 >= 128).
        let gp_lum = choose_coalesced_tg_with(nd::TgCoalesce::GroupPacked(16), [8, 8, 1], [60, 33, 1], 1024, 128).unwrap();
        assert_eq!(gp_lum, CoalescedDispatch { grid: [60, 3, 1], phys_tg: [8, 88, 1], exact_groups: true });
    }
}
