//! Exact descriptor-table / root-argument bind resolution and caching for
//! compute, graphics, and mesh pipelines.

use super::state::{res_bloom_bit, res_class, DrawSegExact, IaBindCache, StageBindCache};
use super::CommandList;
use crate::metal::binding::RootState;
use crate::metal::pipeline::{
    resolve_pso_hk_profile, ComputeAccess, ComputeBind, GraphicsPipeline, HandleKindProfile,
    StageSlotPlans, MAX_VERTEX_SLOTS, READS_BUF, READS_TEX,
};
use crate::metal::resource::{
    push_subrange, res_buf_gen, res_tex_gen, with_resource_registry, BufVaCache, ResRegistry,
    Resource, SubRange, TexIdCache, HK_ALL, HK_CBV_BUF, HK_RAW_STRUCT_BUF, HK_TYPED_BUF,
};

const ALL_BUF_HK: u32 = HK_RAW_STRUCT_BUF | HK_TYPED_BUF | HK_CBV_BUF;

/// Fallback unbounded class mask + slot-failed flag when a pipeline's pixel
/// shader has no parsed `ComputeAccess`.
#[inline]
fn ps_none_unbounded(ps_read_classes: u8, ps_writes_uav: bool) -> (u8, bool) {
    if ps_read_classes != 0 || ps_writes_uav {
        let unb = ps_read_classes | if ps_writes_uav { READS_BUF | READS_TEX } else { 0 };
        (unb, true)
    } else {
        (0, false)
    }
}

impl CommandList {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn resolve_stage_access_with_reg(
        reg: &ResRegistry,
        va_cache: &mut BufVaCache,
        tex_cache: &mut TexIdCache,
        access: &ComputeAccess,
        root: &RootState,
        heap0: Option<(u64, u64, usize)>,
        patch_root_invalid: bool,
        scratch: &mut Vec<usize>,
        dst: &mut Vec<usize>,
    ) -> (u8, bool) {
        if access.heap_indexed_or_unknown {
            return (READS_BUF | READS_TEX, true);
        }
        if patch_root_invalid {
            return (access.uav_classes | access.read_classes, true);
        }
        let mut unbounded = access.unbounded_srv_classes;
        let mut slot_failed = false;
        match &access.uav_slots {
            Some(slots) => {
                if !slots.is_empty() {
                    if Self::resolve_slots_with_reg(
                        reg, va_cache, tex_cache, slots, root, heap0, scratch, None,
                    ) {
                        for &r in scratch.iter() {
                            if r != 0 && !dst.contains(&r) {
                                dst.push(r);
                            }
                        }
                    } else {
                        unbounded |= access.uav_classes;
                        slot_failed = true;
                    }
                }
            }
            None => {
                unbounded |= access.uav_classes;
            }
        }
        if access.read_slots.is_none()
            && access.unbounded_srv_classes == 0
            && access.bounded_read_slots.is_empty()
            && access.read_classes != 0
        {
            unbounded |= access.read_classes;
        } else if !access.bounded_read_slots.is_empty() {
            if Self::resolve_slots_with_reg(
                reg,
                va_cache,
                tex_cache,
                &access.bounded_read_slots,
                root,
                heap0,
                scratch,
                None,
            ) {
                for &r in scratch.iter() {
                    if r != 0 && !dst.contains(&r) {
                        dst.push(r);
                    }
                }
            } else {
                unbounded |= access.read_classes;
                slot_failed = true;
            }
        }
        (unbounded, slot_failed)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn resolve_uav_write_with_reg(
        reg: &ResRegistry,
        va_cache: &mut BufVaCache,
        tex_cache: &mut TexIdCache,
        access: &ComputeAccess,
        root: &RootState,
        heap0: Option<(u64, u64, usize)>,
        scratch: &mut Vec<usize>,
        dst: &mut Vec<usize>,
    ) -> bool {
        if access.heap_indexed_or_unknown {
            return true;
        }
        match &access.uav_slots {
            Some(slots) => {
                if slots.is_empty() {
                    false
                } else if Self::resolve_slots_with_reg(
                    reg, va_cache, tex_cache, slots, root, heap0, scratch, None,
                ) {
                    for &r in scratch.iter() {
                        if r != 0 && !dst.contains(&r) {
                            dst.push(r);
                        }
                    }
                    false
                } else {
                    true
                }
            }
            None => true,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn stage_access_overlaps_hazard(
        reg: &ResRegistry,
        va_cache: &mut BufVaCache,
        tex_cache: &mut TexIdCache,
        access: &ComputeAccess,
        root: &RootState,
        heap0: Option<(u64, u64, usize)>,
        hazard_res: &[usize],
        hazard_classes: u8,
        scratch: &mut Vec<usize>,
    ) -> bool {
        if access.heap_indexed_or_unknown {
            return true;
        }
        if (access.unbounded_srv_classes & hazard_classes) != 0 {
            return true;
        }
        match &access.uav_slots {
            Some(slots) => {
                if !slots.is_empty() {
                    if Self::resolve_slots_with_reg(
                        reg, va_cache, tex_cache, slots, root, heap0, scratch, None,
                    ) {
                        if scratch.iter().any(|r| *r != 0 && hazard_res.contains(r)) {
                            return true;
                        }
                    } else if (access.uav_classes & hazard_classes) != 0 {
                        return true;
                    }
                }
            }
            None => {
                if (access.uav_classes & hazard_classes) != 0 {
                    return true;
                }
            }
        }
        if access.read_slots.is_none()
            && access.unbounded_srv_classes == 0
            && access.bounded_read_slots.is_empty()
            && (access.read_classes & hazard_classes) != 0
        {
            return true;
        } else if !access.bounded_read_slots.is_empty() {
            if Self::resolve_slots_with_reg(
                reg,
                va_cache,
                tex_cache,
                &access.bounded_read_slots,
                root,
                heap0,
                scratch,
                None,
            ) {
                if scratch.iter().any(|r| *r != 0 && hazard_res.contains(r)) {
                    return true;
                }
            } else if (access.read_classes & hazard_classes) != 0 {
                return true;
            }
        }
        false
    }

    /// Resolve one graphics stage (`VS` or `PS`) into its independent [`StageBindCache`]
    /// using precompiled [`StageSlotPlans`], zero-copy `tokens_match`, and lock-free
    /// `BufVaCache` / `TexIdCache` resolution before falling back to `ResRegistry::read()`.
    ///
    /// Keeps the O(1) header/root/stripe hit check inline to avoid spilling the 18-argument
    /// slow-path frame on unchanged stages (including across PSO switches sharing an interned
    /// `StageSlotPlans::access_uid`).
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn resolve_gfx_stage_cached(
        stage: &mut StageBindCache,
        prev_exact: &mut Vec<usize>,
        prev_uav: &mut Vec<usize>,
        va_cache: &mut BufVaCache,
        tex_cache: &mut TexIdCache,
        scratch: &mut Vec<usize>,
        pso_uid: u64,
        acc: &ComputeAccess,
        plans: &StageSlotPlans,
        stage_writes_uav: bool,
        root: &RootState,
        heap0: Option<(u64, u64, usize)>,
        heap0_base: u64,
        buf_gen: u64,
        tex_gen: u64,
        do_gfx: bool,
        do_uav_eff: bool,
        patch_root_invalid: bool,
    ) {
        let want_uav = do_uav_eff && stage_writes_uav;
        let mode_flags: u8 = (do_gfx as u8)
            | ((want_uav as u8) << 1)
            | ((patch_root_invalid as u8) << 2)
            | ((heap0.is_none() as u8) << 3);
        let stage_uid = if plans.access_uid != 0 { plans.access_uid } else { pso_uid };
        if stage.matches_header(stage_uid, mode_flags, buf_gen, tex_gen, heap0_base) {
            if stage.fast_gen_valid {
                let need_uav = acc.uav_slots.as_ref().is_some_and(|s| !s.is_empty());
                let need_read = do_gfx && !acc.bounded_read_slots.is_empty();
                let tracked = plans.gfx_tracked_params(need_uav, need_read);
                let root_ok = stage.root_bind_gen == root.bind_gen
                    || (stage.params_tracked && tracked.matches_u64s(root, &stage.param_vals));
                if root_ok
                    && (!tracked.has_table_ops
                        || (stage.desc_layout_gen == crate::metal::descriptor::desc_layout_gen()
                            && stage.run_snaps.iter().all(|s| {
                                (s.stripe_mask == 0 && s.base_gpu == 0)
                                    || (s.stripe_mask != 0
                                        && crate::metal::descriptor::desc_stripe_sum(s.stripe_mask)
                                            == s.stripe_sum)
                            })))
                {
                    stage.root_bind_gen = root.bind_gen;
                    return;
                }
            } else if (!do_gfx && !want_uav)
                || patch_root_invalid
                || acc.heap_indexed_or_unknown
                || (acc.uav_slots.as_ref().is_none_or(|s| s.is_empty())
                    && (!do_gfx || acc.bounded_read_slots.is_empty()))
            {
                return;
            }
        }
        Self::resolve_gfx_stage_slow(
            stage,
            prev_exact,
            prev_uav,
            va_cache,
            tex_cache,
            scratch,
            stage_uid,
            mode_flags,
            want_uav,
            acc,
            plans,
            root,
            heap0,
            heap0_base,
            buf_gen,
            tex_gen,
            do_gfx,
            patch_root_invalid,
        );
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn resolve_gfx_stage_slow(
        stage: &mut StageBindCache,
        prev_exact: &mut Vec<usize>,
        prev_uav: &mut Vec<usize>,
        va_cache: &mut BufVaCache,
        tex_cache: &mut TexIdCache,
        scratch: &mut Vec<usize>,
        pso_uid: u64,
        mode_flags: u8,
        want_uav: bool,
        acc: &ComputeAccess,
        plans: &StageSlotPlans,
        root: &RootState,
        heap0: Option<(u64, u64, usize)>,
        heap0_base: u64,
        buf_gen: u64,
        tex_gen: u64,
        do_gfx: bool,
        patch_root_invalid: bool,
    ) {

        if !do_gfx && !want_uav {
            if stage.matches_header(pso_uid, mode_flags, buf_gen, tex_gen, heap0_base) {
                return;
            }
            prev_exact.clear();
            std::mem::swap(&mut stage.exact, prev_exact);
            prev_uav.clear();
            std::mem::swap(&mut stage.uav_exact, prev_uav);
            stage.unb = 0;
            stage.slot_failed = true;
            stage.uav_unb = false;
            stage.bump_exact_gen_if_changed(prev_exact);
            stage.bump_uav_gen_if_changed(prev_uav);
            stage.valid = true;
            stage.pso_uid = pso_uid;
            stage.mode_flags = mode_flags;
            stage.heap0_base = heap0_base;
            stage.used_buf = false;
            stage.used_tex = false;
            stage.uav_tok_end = 0;
            stage.tokens.clear();
            stage.slot_keys.clear();
            stage.slot_keys_valid = false;
            stage.fast_gen_valid = false;
            stage.run_snaps_valid = false;
            return;
        }

        if patch_root_invalid || acc.heap_indexed_or_unknown {
            if stage.matches_header(pso_uid, mode_flags, buf_gen, tex_gen, heap0_base) {
                return;
            }
            prev_exact.clear();
            std::mem::swap(&mut stage.exact, prev_exact);
            prev_uav.clear();
            std::mem::swap(&mut stage.uav_exact, prev_uav);
            stage.unb = if do_gfx {
                if acc.heap_indexed_or_unknown {
                    READS_BUF | READS_TEX
                } else {
                    acc.uav_classes | acc.read_classes
                }
            } else {
                0
            };
            stage.slot_failed = true;
            stage.uav_unb = patch_root_invalid || want_uav;
            stage.bump_exact_gen_if_changed(prev_exact);
            stage.bump_uav_gen_if_changed(prev_uav);
            stage.valid = true;
            stage.pso_uid = pso_uid;
            stage.mode_flags = mode_flags;
            stage.heap0_base = heap0_base;
            stage.used_buf = false;
            stage.used_tex = false;
            stage.uav_tok_end = 0;
            stage.tokens.clear();
            stage.slot_keys.clear();
            stage.slot_keys_valid = false;
            stage.fast_gen_valid = false;
            stage.run_snaps_valid = false;
            return;
        }

        let need_uav = acc.uav_slots.as_ref().is_some_and(|s| !s.is_empty());
        let need_read = do_gfx && !acc.bounded_read_slots.is_empty();

        if !need_uav && !need_read {
            if stage.matches_header(pso_uid, mode_flags, buf_gen, tex_gen, heap0_base) {
                return;
            }
            prev_exact.clear();
            std::mem::swap(&mut stage.exact, prev_exact);
            prev_uav.clear();
            std::mem::swap(&mut stage.uav_exact, prev_uav);
            if do_gfx {
                let mut u = acc.unbounded_srv_classes;
                if acc.uav_slots.is_none() {
                    u |= acc.uav_classes;
                }
                if acc.read_slots.is_none()
                    && acc.unbounded_srv_classes == 0
                    && acc.bounded_read_slots.is_empty()
                    && acc.read_classes != 0
                {
                    u |= acc.read_classes;
                }
                stage.unb = u;
                stage.slot_failed = false;
            } else {
                stage.unb = 0;
                stage.slot_failed = true;
            }
            stage.uav_unb = want_uav && acc.uav_slots.is_none();
            stage.bump_exact_gen_if_changed(prev_exact);
            stage.bump_uav_gen_if_changed(prev_uav);
            stage.valid = true;
            stage.pso_uid = pso_uid;
            stage.mode_flags = mode_flags;
            stage.heap0_base = heap0_base;
            stage.used_buf = false;
            stage.used_tex = false;
            stage.uav_tok_end = 0;
            stage.tokens.clear();
            stage.slot_keys.clear();
            stage.slot_keys_valid = false;
            stage.fast_gen_valid = false;
            stage.run_snaps_valid = false;
            return;
        }

        // `resolve_gfx_stage_cached` (the sole caller) already checked the
        // `stage.fast_gen_valid` + root + stripe fast path before entering here;
        // reuse the header/layout flags directly for incremental key/run reuse.
        let header_ok = stage.matches_header(pso_uid, mode_flags, buf_gen, tex_gen, heap0_base);
        let tracked = plans.gfx_tracked_params(need_uav, need_read);
        let cur_layout_gen = if tracked.has_table_ops {
            crate::metal::descriptor::desc_layout_gen()
        } else {
            0
        };

        // Single-pass fused compact match + incremental lock-free resolution with
        // per-`TableRun` O(1) skipping for unchanged descriptor tables when only a
        // sibling `RootVa` or another table changed.
        let uav_len = if need_uav { plans.uav.total_tokens_compact } else { 0 };
        let read_len = if need_read { plans.bounded_read.total_tokens_compact } else { 0 };
        let total_len = uav_len + read_len;
        let uav_runs = if need_uav { plans.uav.table_run_count } else { 0 };
        let read_runs = if need_read { plans.bounded_read.table_run_count } else { 0 };
        let total_runs = uav_runs + read_runs;
        let can_reuse_keys = header_ok
            && stage.slot_keys_valid
            && stage.uav_tok_end == uav_len
            && stage.tokens.len() == total_len
            && stage.slot_keys.len() == total_len;
        let snaps_ok = header_ok
            && stage.run_snaps_valid
            && stage.uav_run_end == uav_runs
            && stage.run_snaps.len() == total_runs
            && (!tracked.has_table_ops || stage.desc_layout_gen == cur_layout_gen);
        let can_skip_runs = can_reuse_keys && snaps_ok;
        if !can_reuse_keys {
            if stage.tokens.len() != total_len {
                stage.tokens.resize(total_len, 0);
            }
            if stage.slot_keys.len() != total_len {
                stage.slot_keys.resize(total_len, 0);
            }
        }
        if !snaps_ok {
            stage.run_snaps.fill(crate::metal::pipeline::TableRunSnap::ZERO);
            if stage.run_snaps.len() != total_runs {
                stage
                    .run_snaps
                    .resize(total_runs, crate::metal::pipeline::TableRunSnap::ZERO);
            }
        }
        let u_out = if need_uav {
            plans.uav.extract_and_resolve_compact_incremental(
                root,
                heap0,
                buf_gen,
                tex_gen,
                va_cache,
                tex_cache,
                &mut stage.tokens[..uav_len],
                &mut stage.slot_keys[..uav_len],
                &mut stage.run_snaps[..uav_runs],
                can_reuse_keys,
                can_skip_runs,
            )
        } else {
            Some(crate::metal::pipeline::CompactIncrementalOutcome {
                all_lockfree: true,
                keys_changed: false,
                used_buf: false,
                used_tex: false,
            })
        };
        let r_out = if u_out.is_some() {
            if need_read {
                plans.bounded_read.extract_and_resolve_compact_incremental(
                    root,
                    heap0,
                    buf_gen,
                    tex_gen,
                    va_cache,
                    tex_cache,
                    &mut stage.tokens[uav_len..],
                    &mut stage.slot_keys[uav_len..],
                    &mut stage.run_snaps[uav_runs..],
                    can_reuse_keys,
                    can_skip_runs,
                )
            } else {
                Some(crate::metal::pipeline::CompactIncrementalOutcome {
                    all_lockfree: true,
                    keys_changed: false,
                    used_buf: false,
                    used_tex: false,
                })
            }
        } else {
            None
        };

        if let (Some(uo), Some(ro)) = (u_out, r_out) {
            if uo.all_lockfree && ro.all_lockfree {
                let used_buf = uo.used_buf || ro.used_buf;
                let used_tex = uo.used_tex || ro.used_tex;
                if can_reuse_keys && !uo.keys_changed && !ro.keys_changed {
                    stage.buf_gen = buf_gen;
                    stage.tex_gen = tex_gen;
                    stage.used_buf = used_buf;
                    stage.used_tex = used_tex;
                    stage.root_bind_gen = root.bind_gen;
                    stage.params_tracked = tracked.capture_u64s(root, &mut stage.param_vals);
                    stage.desc_layout_gen = cur_layout_gen;
                    stage.uav_run_end = uav_runs;
                    stage.run_snaps_valid = true;
                    stage.fast_gen_valid = true;
                    return;
                }

                prev_exact.clear();
                std::mem::swap(&mut stage.exact, prev_exact);
                prev_uav.clear();
                std::mem::swap(&mut stage.uav_exact, prev_uav);

                let mut exact_bloom = 0u64;
                if need_uav && want_uav {
                    let mut uav_bloom = 0u64;
                    crate::metal::pipeline::dedup_keys_into(
                        &stage.slot_keys[..uav_len],
                        &mut stage.uav_exact,
                        &mut uav_bloom,
                    );
                    if do_gfx {
                        stage.exact.extend_from_slice(&stage.uav_exact);
                        exact_bloom = uav_bloom;
                    }
                } else if need_uav && do_gfx {
                    crate::metal::pipeline::dedup_keys_into(
                        &stage.slot_keys[..uav_len],
                        &mut stage.exact,
                        &mut exact_bloom,
                    );
                }
                if need_read {
                    crate::metal::pipeline::dedup_keys_into(
                        &stage.slot_keys[uav_len..],
                        &mut stage.exact,
                        &mut exact_bloom,
                    );
                }

                let mut base_unb = 0u8;
                if do_gfx {
                    base_unb = acc.unbounded_srv_classes;
                    if acc.uav_slots.is_none() {
                        base_unb |= acc.uav_classes;
                    }
                    if acc.read_slots.is_none()
                        && acc.unbounded_srv_classes == 0
                        && acc.bounded_read_slots.is_empty()
                        && acc.read_classes != 0
                    {
                        base_unb |= acc.read_classes;
                    }
                }
                stage.unb = base_unb;
                stage.slot_failed = !do_gfx;
                stage.uav_unb = want_uav && acc.uav_slots.is_none();
                stage.valid = true;
                stage.slot_keys_valid = true;
                stage.pso_uid = pso_uid;
                stage.mode_flags = mode_flags;
                stage.heap0_base = heap0_base;
                stage.uav_tok_end = uav_len;
                stage.buf_gen = buf_gen;
                stage.tex_gen = tex_gen;
                stage.used_buf = used_buf;
                stage.used_tex = used_tex;
                stage.root_bind_gen = root.bind_gen;
                stage.params_tracked = tracked.capture_u64s(root, &mut stage.param_vals);
                stage.desc_layout_gen = cur_layout_gen;
                stage.uav_run_end = uav_runs;
                stage.run_snaps_valid = true;
                stage.fast_gen_valid = true;
                stage.bump_exact_gen_if_changed(prev_exact);
                stage.bump_uav_gen_if_changed(prev_uav);
                return;
            }
        }

        let uav_tok_ok = u_out.is_some();
        let read_tok_ok = r_out.is_some();
        let uav_tok_end = uav_len;

        prev_exact.clear();
        std::mem::swap(&mut stage.exact, prev_exact);
        prev_uav.clear();
        std::mem::swap(&mut stage.uav_exact, prev_uav);

        let mut base_unb = 0u8;
        if do_gfx {
            base_unb = acc.unbounded_srv_classes;
            if acc.uav_slots.is_none() {
                base_unb |= acc.uav_classes;
            }
            if acc.read_slots.is_none()
                && acc.unbounded_srv_classes == 0
                && acc.bounded_read_slots.is_empty()
                && acc.read_classes != 0
            {
                base_unb |= acc.read_classes;
            }
        }

        {
            let mut unb = base_unb;
            let mut slot_failed = !do_gfx;
            let mut uav_unb = want_uav && acc.uav_slots.is_none();
            let mut reg_used_buf = false;
            let mut reg_used_tex = false;
            let mut reg_keys_valid = uav_tok_ok && read_tok_ok && stage.slot_keys.len() == total_len;
            let mut exact_bloom = 0u64;
            let (r_bg, r_tg) = with_resource_registry(|reg| {
                if need_uav {
                    if uav_tok_ok {
                        let uav_keys = if reg_keys_valid {
                            Some(&mut stage.slot_keys[..uav_tok_end])
                        } else {
                            None
                        };
                        if want_uav {
                            let mut uav_bloom = 0u64;
                            if let Some((ub, ut, single)) = plans.uav.resolve_compact_append_with_keys(
                                reg,
                                va_cache,
                                tex_cache,
                                &stage.tokens[..uav_tok_end],
                                uav_keys,
                                scratch,
                                &mut stage.uav_exact,
                                &mut uav_bloom,
                            ) {
                                reg_used_buf |= ub;
                                reg_used_tex |= ut;
                                reg_keys_valid &= single;
                                if do_gfx {
                                    stage.exact.extend_from_slice(&stage.uav_exact);
                                    exact_bloom = uav_bloom;
                                }
                            } else {
                                stage.uav_exact.clear();
                                if do_gfx {
                                    unb |= acc.uav_classes;
                                    slot_failed = true;
                                }
                                uav_unb = true;
                                reg_used_buf = true;
                                reg_used_tex = true;
                                reg_keys_valid = false;
                            }
                        } else if do_gfx {
                            if let Some((ub, ut, single)) = plans.uav.resolve_compact_append_with_keys(
                                reg,
                                va_cache,
                                tex_cache,
                                &stage.tokens[..uav_tok_end],
                                uav_keys,
                                scratch,
                                &mut stage.exact,
                                &mut exact_bloom,
                            ) {
                                reg_used_buf |= ub;
                                reg_used_tex |= ut;
                                reg_keys_valid &= single;
                            } else {
                                stage.exact.clear();
                                exact_bloom = 0;
                                unb |= acc.uav_classes;
                                slot_failed = true;
                                reg_used_buf = true;
                                reg_used_tex = true;
                                reg_keys_valid = false;
                            }
                        } else {
                            reg_keys_valid = false;
                        }
                    } else if let Some(slots) = acc.uav_slots.as_deref() {
                        if Self::resolve_slots_with_reg(
                            reg, va_cache, tex_cache, slots, root, heap0, scratch, None,
                        ) {
                            reg_used_buf = true;
                            reg_used_tex = true;
                            for &r in scratch.iter() {
                                if r != 0 {
                                    if do_gfx && !stage.exact.contains(&r) {
                                        stage.exact.push(r);
                                        exact_bloom |=
                                            crate::metal::pipeline::slot_bloom_bit(r);
                                    }
                                    if want_uav && !stage.uav_exact.contains(&r) {
                                        stage.uav_exact.push(r);
                                    }
                                }
                            }
                        } else {
                            if do_gfx {
                                unb |= acc.uav_classes;
                                slot_failed = true;
                            }
                            if want_uav {
                                uav_unb = true;
                            }
                            reg_used_buf = true;
                            reg_used_tex = true;
                        }
                    }
                }
                if need_read {
                    if read_tok_ok {
                        let start_len = stage.exact.len();
                        let saved_bloom = exact_bloom;
                        let read_keys = if reg_keys_valid {
                            Some(&mut stage.slot_keys[uav_tok_end..])
                        } else {
                            None
                        };
                        if let Some((ub, ut, single)) = plans.bounded_read.resolve_compact_append_with_keys(
                            reg,
                            va_cache,
                            tex_cache,
                            &stage.tokens[uav_tok_end..],
                            read_keys,
                            scratch,
                            &mut stage.exact,
                            &mut exact_bloom,
                        ) {
                            reg_used_buf |= ub;
                            reg_used_tex |= ut;
                            reg_keys_valid &= single;
                        } else {
                            stage.exact.truncate(start_len);
                            exact_bloom = saved_bloom;
                            unb |= acc.read_classes;
                            slot_failed = true;
                            reg_used_buf = true;
                            reg_used_tex = true;
                            reg_keys_valid = false;
                        }
                    } else if Self::resolve_slots_with_reg(
                        reg,
                        va_cache,
                        tex_cache,
                        &acc.bounded_read_slots,
                        root,
                        heap0,
                        scratch,
                        None,
                    ) {
                        reg_used_buf = true;
                        reg_used_tex = true;
                        for &r in scratch.iter() {
                            if r != 0 && !stage.exact.contains(&r) {
                                stage.exact.push(r);
                            }
                        }
                    } else {
                        unb |= acc.read_classes;
                        slot_failed = true;
                        reg_used_buf = true;
                        reg_used_tex = true;
                    }
                }
                (res_buf_gen(), res_tex_gen())
            });
            stage.unb = unb;
            stage.slot_failed = slot_failed;
            stage.uav_unb = uav_unb;
            stage.valid = uav_tok_ok && read_tok_ok;
            stage.slot_keys_valid = stage.valid && reg_keys_valid;
            stage.pso_uid = pso_uid;
            stage.mode_flags = mode_flags;
            stage.heap0_base = heap0_base;
            stage.uav_tok_end = uav_tok_end;
            stage.buf_gen = r_bg;
            stage.tex_gen = r_tg;
            stage.used_buf = reg_used_buf;
            stage.used_tex = reg_used_tex;
            if stage.valid {
                stage.root_bind_gen = root.bind_gen;
                stage.params_tracked = tracked.capture_u64s(root, &mut stage.param_vals);
                stage.desc_layout_gen = cur_layout_gen;
                stage.uav_run_end = uav_runs;
                stage.run_snaps_valid = true;
                stage.fast_gen_valid = true;
            } else {
                stage.run_snaps_valid = false;
                stage.fast_gen_valid = false;
            }
        }

        stage.bump_exact_gen_if_changed(prev_exact);
        stage.bump_uav_gen_if_changed(prev_uav);
    }

    /// Resolve IA vertex/index/indirect/predication buffer VAs into [`IaBindCache`]
    /// with zero-copy VA matching and lock-free `BufVaCache` resolution before
    /// falling back to `ResRegistry::read()`.
    #[allow(clippy::too_many_arguments)]
    fn resolve_gfx_ia_cached(
        ia: &mut IaBindCache,
        prev_exact: &mut Vec<usize>,
        va_cache: &mut BufVaCache,
        vertex_slots: u32,
        indexed: bool,
        indirect: bool,
        patch_vb: bool,
        patch_ib: bool,
        indirect_vas: Option<&[u64]>,
        do_gfx: bool,
        vbs: &[(u64, u32, u32); MAX_VERTEX_SLOTS as usize],
        ib: Option<(u64, u32, u32)>,
        pred: Option<super::state::Predication>,
        buf_gen: u64,
    ) {
        let flags: u8 = (indexed as u8)
            | ((indirect as u8) << 1)
            | ((patch_vb as u8) << 2)
            | ((patch_ib as u8) << 3)
            | ((do_gfx as u8) << 4)
            | ((indirect_vas.is_some() as u8) << 5);

        if !do_gfx {
            if ia.valid && ia.flags == flags && ia.vertex_slots == vertex_slots {
                return;
            }
            prev_exact.clear();
            std::mem::swap(&mut ia.exact, prev_exact);
            ia.unb = 0;
            ia.va_failed = false;
            ia.bump_exact_gen_if_changed(prev_exact);
            ia.valid = true;
            ia.flags = flags;
            ia.vertex_slots = vertex_slots;
            ia.used_buf = false;
            ia.vas.clear();
            return;
        }

        let pred_va = pred.map_or(0, |pr| pr.gpu_va);

        // Single-pass in-place VA match + update: walks VB bitmask ONCE on both hit and miss.
        let expected_vas = (if vertex_slots != 0 && !patch_vb {
            (vertex_slots & ((1u32 << MAX_VERTEX_SLOTS) - 1)).count_ones() as usize
        } else {
            0
        }) + usize::from(indexed && !patch_ib)
            + if indirect { indirect_vas.map_or(0, |v| v.len()) } else { 0 }
            + 1;
        let header_ok = ia.valid
            && ia.flags == flags
            && ia.vertex_slots == vertex_slots
            && (!ia.used_buf || ia.buf_gen == buf_gen);

        if ia.valid && ia.flags == flags && ia.vertex_slots == vertex_slots && ia.vas.len() == expected_vas {
            let mut pos = 0usize;
            let mut matched = true;
            if vertex_slots != 0 && !patch_vb {
                let mut vm = vertex_slots & ((1u32 << MAX_VERTEX_SLOTS) - 1);
                while vm != 0 {
                    let slot = vm.trailing_zeros() as usize;
                    vm &= vm - 1;
                    let va = vbs[slot].0;
                    if ia.vas[pos] != va {
                        ia.vas[pos] = va;
                        matched = false;
                    }
                    pos += 1;
                }
            }
            if indexed && !patch_ib {
                let ib_va = ib.map_or(0, |(va, _, _)| va);
                if ia.vas[pos] != ib_va {
                    ia.vas[pos] = ib_va;
                    matched = false;
                }
                pos += 1;
            }
            if indirect {
                if let Some(vas) = indirect_vas {
                    let end = pos + vas.len();
                    if &ia.vas[pos..end] != vas {
                        ia.vas[pos..end].copy_from_slice(vas);
                        matched = false;
                    }
                    pos = end;
                }
            }
            if ia.vas[pos] != pred_va {
                ia.vas[pos] = pred_va;
                matched = false;
            }
            if header_ok && matched {
                return;
            }
        } else {
            ia.vas.clear();
            if vertex_slots != 0 && !patch_vb {
                let mut vm = vertex_slots & ((1u32 << MAX_VERTEX_SLOTS) - 1);
                while vm != 0 {
                    let slot = vm.trailing_zeros() as usize;
                    vm &= vm - 1;
                    ia.vas.push(vbs[slot].0);
                }
            }
            if indexed && !patch_ib {
                ia.vas.push(ib.map_or(0, |(va, _, _)| va));
            }
            if indirect {
                if let Some(vas) = indirect_vas {
                    ia.vas.extend_from_slice(vas);
                }
            }
            ia.vas.push(pred_va);
        }

        prev_exact.clear();
        std::mem::swap(&mut ia.exact, prev_exact);

        let base_fail = (vertex_slots != 0 && patch_vb)
            || (indexed && patch_ib)
            || (indirect && indirect_vas.is_none());

        // Attempt lock-free resolution over all non-zero VAs via `BufVaCache`.
        let mut all_hit = true;
        let mut any_va = false;
        for &va in &ia.vas {
            if va != 0 {
                any_va = true;
                if let Some((_, _, key)) = va_cache.lookup(buf_gen, va) {
                    if ia.exact.last() != Some(&key) && !ia.exact.contains(&key) {
                        ia.exact.push(key);
                    }
                } else {
                    all_hit = false;
                    break;
                }
            }
        }

        if all_hit {
            ia.va_failed = base_fail;
            ia.unb = if base_fail { READS_BUF } else { 0 };
            ia.buf_gen = buf_gen;
            ia.used_buf = any_va;
        } else {
            ia.exact.clear();
            let mut va_failed = base_fail;
            let r_bg = with_resource_registry(|reg| {
                for &va in &ia.vas {
                    if va != 0 && !reg.push_buffer_va_cached(va_cache, va, &mut ia.exact) {
                        va_failed = true;
                    }
                }
                res_buf_gen()
            });
            ia.va_failed = va_failed;
            ia.unb = if va_failed { READS_BUF } else { 0 };
            ia.buf_gen = r_bg;
            ia.used_buf = true;
        }

        ia.valid = true;
        ia.flags = flags;
        ia.vertex_slots = vertex_slots;
        ia.bump_exact_gen_if_changed(prev_exact);
    }

    /// Compute the effective `(pre_unb_hk, ps_unb_hk)` masks from `self.binds.gfx_bind_cache`
    /// and pipeline stage handle-kind profiles (shared across draw-setup, encoder commit,
    /// and pre-pass segment snapshotting).
    #[inline]
    fn gfx_cached_unb_hk(&self, p: &GraphicsPipeline) -> (u32, u32, u32, u32) {
        let (pre_hk, ps_hk, mut pre_unb_hk, mut ps_unb_hk) = self.gfx_pso_stage_hk(p);
        let cache = &self.binds.gfx_bind_cache;
        if cache.vs.slot_failed {
            pre_unb_hk |= pre_hk;
        }
        if cache.ia.va_failed {
            pre_unb_hk |= ALL_BUF_HK;
        }
        if cache.ps.slot_failed {
            ps_unb_hk |= ps_hk;
        }
        (pre_hk, ps_hk, pre_unb_hk, ps_unb_hk)
    }

    /// Resolve a graphics draw's pre-raster (VS + IA), pixel (PS), and UAV-write
    /// bindings into the split `self.binds.gfx_bind_cache`, taking ZERO `res_registry`
    /// locks on token hits OR lock-free `BufVaCache`/`TexIdCache` hits.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn resolve_gfx_binds_cached(
        &mut self,
        p: &GraphicsPipeline,
        indexed: bool,
        indirect: bool,
        patch_root_invalid: bool,
        patch_vb: bool,
        patch_ib: bool,
        indirect_vas: Option<&[u64]>,
        do_gfx: bool,
        do_uav: bool,
    ) {
        let do_uav_eff = do_uav && !patch_root_invalid;
        let buf_gen = res_buf_gen();
        let tex_gen = res_tex_gen();
        let heap0_base = self.heaps[0];
        // Strict/admitted native table entries are resolved at submission. A
        // recording-time value cannot justify removing a graphics dependency.
        // Bypassed `compat` pipelines share the MSC exact-bind path.
        let heap0 = if ((indirect || self.pending_depth()) && p.is_native()) || p.admits_native() {
            None
        } else {
            self.heap0_cpu
        };
        let pso_uid = p.uid;

        let mut scratch = std::mem::take(&mut self.ib.ib_scratch_op);
        let gfx_root = &self.gfx_root;
        let vbs = &self.gfx.vbs;
        let ib = self.gfx.ib;
        let pred = self.predication;
        let va_cache = &mut *self.binds.buf_va_cache;
        let tex_cache = &mut *self.binds.tex_id_cache;
        let cache = &mut self.binds.gfx_bind_cache;

        // 1) Independent VS stage resolution (precompiled SlotPlans).
        let vs_plans = p.vs_plans();
        Self::resolve_gfx_stage_cached(
            &mut cache.vs,
            &mut cache.prev_exact,
            &mut cache.prev_uav,
            va_cache,
            tex_cache,
            &mut scratch,
            pso_uid,
            &p.vs_access,
            &vs_plans,
            p.vs_writes_uav,
            gfx_root,
            heap0,
            heap0_base,
            buf_gen,
            tex_gen,
            do_gfx,
            do_uav_eff,
            patch_root_invalid,
        );

        // 2) Independent IA (VB/IB/indirect/pred) buffer-VA resolution.
        Self::resolve_gfx_ia_cached(
            &mut cache.ia,
            &mut cache.prev_exact,
            va_cache,
            p.vertex_slots,
            indexed,
            indirect,
            patch_vb,
            patch_ib,
            indirect_vas,
            do_gfx,
            vbs,
            ib,
            pred,
            buf_gen,
        );

        // 3) Independent PS stage resolution (precompiled SlotPlans).
        match (&p.ps_access, p.ps_plans()) {
            (Some(ps_acc), Some(ps_plans)) => {
                Self::resolve_gfx_stage_cached(
                    &mut cache.ps,
                    &mut cache.prev_exact,
                    &mut cache.prev_uav,
                    va_cache,
                    tex_cache,
                    &mut scratch,
                    pso_uid,
                    ps_acc,
                    &ps_plans,
                    p.ps_writes_uav,
                    gfx_root,
                    heap0,
                    heap0_base,
                    buf_gen,
                    tex_gen,
                    do_gfx,
                    do_uav_eff,
                    patch_root_invalid,
                );
            }
            _ => {
                let want_ps_uav = do_uav_eff && p.ps_writes_uav;
                let mode_flags: u8 = (do_gfx as u8)
                    | ((want_ps_uav as u8) << 1)
                    | ((patch_root_invalid as u8) << 2)
                    | ((heap0.is_none() as u8) << 3);
                if !cache
                    .ps
                    .matches_header(pso_uid, mode_flags, buf_gen, tex_gen, heap0_base)
                {
                    cache.prev_exact.clear();
                    std::mem::swap(&mut cache.ps.exact, &mut cache.prev_exact);
                    cache.prev_uav.clear();
                    std::mem::swap(&mut cache.ps.uav_exact, &mut cache.prev_uav);
                    if do_gfx {
                        let (psu, psf) = ps_none_unbounded(p.ps_read_classes, p.ps_writes_uav);
                        cache.ps.unb = psu;
                        cache.ps.slot_failed = psf;
                    } else {
                        cache.ps.unb = 0;
                        cache.ps.slot_failed = true;
                    }
                    cache.ps.uav_unb = want_ps_uav;
                    cache.ps.bump_exact_gen_if_changed(&cache.prev_exact);
                    cache.ps.bump_uav_gen_if_changed(&cache.prev_uav);
                    cache.ps.valid = true;
                    cache.ps.pso_uid = pso_uid;
                    cache.ps.mode_flags = mode_flags;
                    cache.ps.heap0_base = heap0_base;
                    cache.ps.used_buf = false;
                    cache.ps.used_tex = false;
                    cache.ps.uav_tok_end = 0;
                    cache.ps.tokens.clear();
                    cache.ps.slot_keys.clear();
                    cache.ps.slot_keys_valid = false;
                    cache.ps.fast_gen_valid = false;
                    cache.ps.run_snaps_valid = false;
                }
            }
        }

        cache.uav_unb = patch_root_invalid
            || (do_uav_eff
                && ((p.vs_writes_uav && cache.vs.uav_unb)
                    || (p.ps_writes_uav && cache.ps.uav_unb)));

        self.ib.ib_scratch_op = scratch;
    }

    #[inline]
    pub(super) fn gfx_cached_overlaps_pass_hazard(&self, patch_root_invalid: bool) -> bool {
        if self.rp_sync.pass_uav_hazard_all || patch_root_invalid {
            return true;
        }
        if self.rp_sync.pass_uav_hazard_res.is_empty() {
            return false;
        }
        let mut hazard_classes = 0u8;
        for &r in &self.rp_sync.pass_uav_hazard_res {
            hazard_classes |= res_class(r);
        }
        let cache = &self.binds.gfx_bind_cache;
        if ((cache.pre_unb() | cache.ps.unb) & hazard_classes) != 0 {
            return true;
        }
        cache
            .vs
            .exact
            .iter()
            .chain(cache.ia.exact.iter())
            .chain(cache.ps.exact.iter())
            .any(|r| self.rp_sync.pass_uav_hazard_res.contains(r))
    }

    #[inline]
    pub(super) fn apply_gfx_bind_cache_to_cur_draw(&mut self, p: &GraphicsPipeline) {
        let (_, _, pre_unb_hk, ps_unb_hk) = self.gfx_cached_unb_hk(p);
        let cache = &self.binds.gfx_bind_cache;
        self.rp_sync.cur_draw_pre_exact.clear();
        self.rp_sync
            .cur_draw_pre_exact
            .extend_from_slice(&cache.vs.exact);
        for &r in &cache.ia.exact {
            if !self.rp_sync.cur_draw_pre_exact.contains(&r) {
                self.rp_sync.cur_draw_pre_exact.push(r);
            }
        }
        self.rp_sync.cur_draw_ps_exact.clear();
        self.rp_sync
            .cur_draw_ps_exact
            .extend_from_slice(&cache.ps.exact);
        self.rp_sync.cur_draw_pre_unb = cache.pre_unb();
        self.rp_sync.cur_draw_pre_unb_hk = pre_unb_hk;
        self.rp_sync.cur_draw_ps_unb = cache.ps.unb;
        self.rp_sync.cur_draw_ps_unb_hk = ps_unb_hk;
        self.rp_sync.cur_draw_exact_valid = true;
    }

    #[inline]
    pub(super) fn commit_gfx_bind_cache_to_enc(&mut self, p: &GraphicsPipeline) {
        let (_, _, pre_unb_hk, ps_unb_hk) = self.gfx_cached_unb_hk(p);
        let cache = &self.binds.gfx_bind_cache;
        self.rp_sync.enc_pre_raster_unbounded_classes |= cache.pre_unb();
        self.rp_sync.enc_pre_raster_unb_hk |= pre_unb_hk;
        if self.rp_sync.enc_committed_vs_gen != cache.vs.exact_gen {
            self.rp_sync.extend_enc_pre_exact(&cache.vs.exact);
            self.rp_sync.enc_committed_vs_gen = cache.vs.exact_gen;
        }
        if self.rp_sync.enc_committed_ia_gen != cache.ia.exact_gen {
            self.rp_sync.extend_enc_pre_exact(&cache.ia.exact);
            self.rp_sync.enc_committed_ia_gen = cache.ia.exact_gen;
        }
        self.rp_sync.enc_ps_unbounded_classes |= cache.ps.unb;
        self.rp_sync.enc_ps_unb_hk |= ps_unb_hk;
        if self.rp_sync.enc_committed_ps_gen != cache.ps.exact_gen {
            self.rp_sync.extend_enc_ps_exact(&cache.ps.exact);
            self.rp_sync.enc_committed_ps_gen = cache.ps.exact_gen;
        }
    }

    #[inline]
    pub(super) fn commit_gfx_bind_cache_uav_writes(&mut self, patch_root_invalid: bool) {
        if patch_root_invalid
            || self.rp_sync.enc_uav_write_unbounded
            || self.binds.gfx_bind_cache.uav_unb
        {
            self.rp_sync.enc_uav_write_unbounded = true;
            return;
        }
        let cache = &self.binds.gfx_bind_cache;
        if self.rp_sync.enc_committed_vs_uav_gen != cache.vs.uav_gen {
            self.rp_sync.extend_enc_uav_exact(&cache.vs.uav_exact);
            self.rp_sync.enc_committed_vs_uav_gen = cache.vs.uav_gen;
        }
        if self.rp_sync.enc_committed_ps_uav_gen != cache.ps.uav_gen {
            self.rp_sync.extend_enc_uav_exact(&cache.ps.uav_exact);
            self.rp_sync.enc_committed_ps_uav_gen = cache.ps.uav_gen;
        }
    }

    pub(super) fn mesh_uav_overlaps_pass_hazard(
        &mut self,
        p: &crate::mesh::MeshPipeline,
        indirect: bool,
    ) -> bool {
        if self.rp_sync.pass_uav_hazard_all || indirect {
            return true;
        }
        if self.rp_sync.pass_uav_hazard_res.is_empty() {
            return false;
        }
        let mut hazard_classes = 0u8;
        for &r in &self.rp_sync.pass_uav_hazard_res {
            hazard_classes |= res_class(r);
        }
        let mut scratch = std::mem::take(&mut self.ib.ib_scratch_op);
        let gfx_root = &self.gfx_root;
        let heap0 = self.heap0_cpu;
        let hazard_res = &self.rp_sync.pass_uav_hazard_res;
        let va_cache = &mut *self.binds.buf_va_cache;
        let tex_cache = &mut *self.binds.tex_id_cache;
        let hit = with_resource_registry(|reg| {
            if Self::stage_access_overlaps_hazard(
                reg,
                va_cache,
                tex_cache,
                &p.ms_access,
                gfx_root,
                heap0,
                hazard_res,
                hazard_classes,
                &mut scratch,
            ) {
                return true;
            }
            if let Some(as_acc) = &p.as_access {
                if Self::stage_access_overlaps_hazard(
                    reg,
                    va_cache,
                    tex_cache,
                    as_acc,
                    gfx_root,
                    heap0,
                    hazard_res,
                    hazard_classes,
                    &mut scratch,
                ) {
                    return true;
                }
            }
            match &p.ps_access {
                Some(ps_acc) => {
                    if Self::stage_access_overlaps_hazard(
                        reg,
                        va_cache,
                        tex_cache,
                        ps_acc,
                        gfx_root,
                        heap0,
                        hazard_res,
                        hazard_classes,
                        &mut scratch,
                    ) {
                        return true;
                    }
                }
                None => {
                    if p.ps_writes_uav || (p.ps_read_classes & hazard_classes) != 0 {
                        return true;
                    }
                }
            }
            false
        });
        self.ib.ib_scratch_op = scratch;
        hit
    }

    pub(super) fn record_mesh_uav_write_exact(
        &mut self,
        p: &crate::mesh::MeshPipeline,
        indirect: bool,
    ) {
        if indirect || self.rp_sync.enc_uav_write_unbounded {
            self.rp_sync.enc_uav_write_unbounded = true;
            return;
        }
        let mut scratch = std::mem::take(&mut self.ib.ib_scratch_op);
        let gfx_root = &self.gfx_root;
        let heap0 = self.heap0_cpu;
        let start = self.rp_sync.enc_uav_write_exact_res.len();
        let dst = &mut self.rp_sync.enc_uav_write_exact_res;
        let va_cache = &mut *self.binds.buf_va_cache;
        let tex_cache = &mut *self.binds.tex_id_cache;
        let unb = with_resource_registry(|reg| {
            let mut u = false;
            if p.ms_as_writes_uav {
                if Self::resolve_uav_write_with_reg(
                    reg,
                    va_cache,
                    tex_cache,
                    &p.ms_access,
                    gfx_root,
                    heap0,
                    &mut scratch,
                    dst,
                ) {
                    u = true;
                }
                if let Some(as_acc) = &p.as_access {
                    if Self::resolve_uav_write_with_reg(
                        reg,
                        va_cache,
                        tex_cache,
                        as_acc,
                        gfx_root,
                        heap0,
                        &mut scratch,
                        dst,
                    ) {
                        u = true;
                    }
                }
            }
            if p.ps_writes_uav {
                match &p.ps_access {
                    Some(ps_acc) => {
                        if Self::resolve_uav_write_with_reg(
                            reg,
                            va_cache,
                            tex_cache,
                            ps_acc,
                            gfx_root,
                            heap0,
                            &mut scratch,
                            dst,
                        ) {
                            u = true;
                        }
                    }
                    None => u = true,
                }
            }
            u
        });
        for &r in &self.rp_sync.enc_uav_write_exact_res[start..] {
            self.rp_sync.enc_uav_bloom |= res_bloom_bit(r);
        }
        if unb {
            self.rp_sync.enc_uav_write_unbounded = true;
        }
        self.ib.ib_scratch_op = scratch;
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn snapshot_gfx_seg_exact(
        &mut self,
        p: &GraphicsPipeline,
        indexed: bool,
        indirect: bool,
        patch_root_invalid: bool,
        patch_vb: bool,
        patch_ib: bool,
        indirect_vas: Option<&[u64]>,
    ) -> DrawSegExact {
        let writes_uav = self.gfx_pso_writes_uav(p);
        let eff_reads = self.effective_gfx_pre_raster_reads(p, indexed, indirect);
        let srv_uav_pre_reads = self.gfx_pso_srv_uav_pre_raster_reads(p);
        let do_gfx = self.opts.opt_gfx_desc_table_exact;
        let do_uav = writes_uav && self.opts.opt_rp_split_exact_keep;
        let (pre_hk, ps_hk, pre_unb_hk, ps_unb_hk, pre_unb, pre_exact, ps_unb, ps_exact, uav_unb, uav_exact) =
            if do_gfx || do_uav {
                self.resolve_gfx_binds_cached(
                    p,
                    indexed,
                    indirect,
                    patch_root_invalid,
                    patch_vb,
                    patch_ib,
                    indirect_vas,
                    do_gfx,
                    do_uav,
                );
                let (pre_hk, ps_hk, pre_unb_hk, ps_unb_hk) = self.gfx_cached_unb_hk(p);
                let cache = &self.binds.gfx_bind_cache;
                let mut pre_exact = Vec::with_capacity(cache.vs.exact.len() + cache.ia.exact.len());
                pre_exact.extend_from_slice(&cache.vs.exact);
                for &r in &cache.ia.exact {
                    if !pre_exact.contains(&r) {
                        pre_exact.push(r);
                    }
                }
                let mut uav_exact =
                    Vec::with_capacity(cache.vs.uav_exact.len() + cache.ps.uav_exact.len());
                uav_exact.extend_from_slice(&cache.vs.uav_exact);
                for &r in &cache.ps.uav_exact {
                    if !uav_exact.contains(&r) {
                        uav_exact.push(r);
                    }
                }
                (
                    pre_hk,
                    ps_hk,
                    pre_unb_hk,
                    ps_unb_hk,
                    cache.pre_unb(),
                    pre_exact,
                    cache.ps.unb,
                    cache.ps.exact.clone(),
                    cache.uav_unb,
                    uav_exact,
                )
            } else {
                let (pre_hk, ps_hk, _, _) = self.gfx_pso_stage_hk(p);
                (
                    pre_hk,
                    ps_hk,
                    pre_hk,
                    ps_hk,
                    0,
                    Vec::new(),
                    0,
                    Vec::new(),
                    patch_root_invalid,
                    Vec::new(),
                )
            };
        DrawSegExact {
            eff_reads,
            srv_uav_pre_reads,
            ps_reads: p.ps_read_classes,
            ps_srv_uav_reads: p.ps_srv_uav_classes,
            writes_uav,
            vs_writes_uav: p.vs_writes_uav,
            ps_writes_uav: p.ps_writes_uav,
            uses_uav: p.uses_uav,
            pre_unb,
            pre_exact,
            ps_unb,
            ps_exact,
            uav_unb,
            uav_exact,
            pre_hk,
            ps_hk,
            pre_unb_hk,
            ps_unb_hk,
        }
    }

    #[inline]
    fn stage_profile_hk_and_unb(
        embedded: HandleKindProfile,
        sh: &dxil_metal::CompiledShader,
        acc: &ComputeAccess,
    ) -> (u32, u32) {
        let p = resolve_pso_hk_profile(embedded, sh, acc);
        let full = p.read_kinds | p.uav_srv_kinds | p.uav_write_kinds;
        let unb = if acc.heap_indexed_or_unknown {
            full
        } else {
            let mut u = p.unbounded_srv_kinds
                | if (acc.unbounded_srv_classes & READS_BUF) != 0 {
                    p.read_kinds & HK_CBV_BUF
                } else {
                    0
                };
            if acc.uav_slots.is_none() {
                u |= p.uav_srv_kinds | p.uav_write_kinds;
            }
            if acc.read_slots.is_none()
                && acc.unbounded_srv_classes == 0
                && acc.bounded_read_slots.is_empty()
                && acc.read_classes != 0
            {
                u |= p.read_kinds;
            }
            u
        };
        (full, unb)
    }

    #[inline]
    pub(super) fn gfx_pso_stage_hk(&self, p: &GraphicsPipeline) -> (u32, u32, u32, u32) {
        if !self.hk_any_active() {
            return (0, 0, 0, 0);
        }
        let (pre_hk, pre_unb_hk) =
            Self::stage_profile_hk_and_unb(p.vs_hk_profile, &p.vs, &p.vs_access);
        let (ps_hk, ps_unb_hk) = match (&p.ps, &p.ps_access) {
            (Some(ps), Some(acc)) => {
                let emb = p
                    .ps_hk_profile
                    .unwrap_or_else(|| HandleKindProfile::OPAQUE.intersect_access(acc));
                Self::stage_profile_hk_and_unb(emb, ps, acc)
            }
            (Some(_), None) => (HK_ALL, HK_ALL),
            (None, _) => (0, 0),
        };
        (pre_hk, ps_hk, pre_unb_hk, ps_unb_hk)
    }

    #[inline]
    pub(super) fn mesh_pso_stage_hk(&self, p: &crate::mesh::MeshPipeline) -> (u32, u32, u32, u32) {
        if !self.hk_any_active() {
            return (0, 0, 0, 0);
        }
        let (mut pre_hk, mut pre_unb_hk) =
            Self::stage_profile_hk_and_unb(p.ms_hk_profile, &p.mesh, &p.ms_access);
        if let Some(as_sh) = &p.amplification {
            let (ah, auh) = match &p.as_access {
                Some(acc) => {
                    let emb = p
                        .as_hk_profile
                        .unwrap_or_else(|| HandleKindProfile::OPAQUE.intersect_access(acc));
                    Self::stage_profile_hk_and_unb(emb, as_sh, acc)
                }
                None => (HK_ALL, HK_ALL),
            };
            pre_hk |= ah;
            pre_unb_hk |= auh;
        }
        let (ps_hk, ps_unb_hk) = match (&p.pixel, &p.ps_access) {
            (Some(ps), Some(acc)) => {
                let emb = p
                    .ps_hk_profile
                    .unwrap_or_else(|| HandleKindProfile::OPAQUE.intersect_access(acc));
                Self::stage_profile_hk_and_unb(emb, ps, acc)
            }
            (Some(_), None) => (HK_ALL, HK_ALL),
            (None, _) => (0, 0),
        };
        (pre_hk, ps_hk, pre_unb_hk, ps_unb_hk)
    }

    /// Shared mesh-pipeline stage bind resolver (deduplicates `resolve_cur_draw_mesh_exact`
    /// and `record_mesh_stage_exact_binds`).
    #[allow(clippy::too_many_arguments)]
    fn resolve_mesh_stage_exact_into(
        p: &crate::mesh::MeshPipeline,
        indirect: bool,
        stage_hk: (u32, u32, u32, u32),
        gfx_root: &RootState,
        heap0: Option<(u64, u64, usize)>,
        pred: Option<super::state::Predication>,
        va_cache: &mut BufVaCache,
        tex_cache: &mut TexIdCache,
        scratch: &mut Vec<usize>,
        exact_pre: &mut Vec<usize>,
        exact_ps: &mut Vec<usize>,
    ) -> (u8, u32, u8, u32) {
        let (pre_hk, ps_hk, mut pre_unb_hk, mut ps_unb_hk) = stage_hk;
        let mut pre_slot_failed = false;
        let mut pre_va_failed = indirect;
        let mut ps_slot_failed = false;
        let (pre_unb, ps_unb) = with_resource_registry(|reg| {
            let (mut pre_u, mf) = Self::resolve_stage_access_with_reg(
                reg,
                va_cache,
                tex_cache,
                &p.ms_access,
                gfx_root,
                heap0,
                false,
                scratch,
                exact_pre,
            );
            pre_slot_failed |= mf;
            if let Some(as_acc) = &p.as_access {
                let (au, af) = Self::resolve_stage_access_with_reg(
                    reg,
                    va_cache,
                    tex_cache,
                    as_acc,
                    gfx_root,
                    heap0,
                    false,
                    scratch,
                    exact_pre,
                );
                pre_u |= au;
                pre_slot_failed |= af;
            }
            if indirect {
                pre_u |= READS_BUF;
            }
            if let Some(pr) = pred {
                if pr.gpu_va != 0 && !reg.push_buffer_va_cached(va_cache, pr.gpu_va, exact_pre) {
                    pre_u |= READS_BUF;
                    pre_va_failed = true;
                }
            }
            let ps_u = match &p.ps_access {
                Some(ps_acc) => {
                    let (psu, psf) = Self::resolve_stage_access_with_reg(
                        reg,
                        va_cache,
                        tex_cache,
                        ps_acc,
                        gfx_root,
                        heap0,
                        false,
                        scratch,
                        exact_ps,
                    );
                    ps_slot_failed = psf;
                    psu
                }
                None => {
                    let (u, failed) = ps_none_unbounded(p.ps_read_classes, p.ps_writes_uav);
                    ps_slot_failed = failed;
                    u
                }
            };
            (pre_u, ps_u)
        });
        if pre_slot_failed {
            pre_unb_hk |= pre_hk;
        }
        if pre_va_failed {
            pre_unb_hk |= ALL_BUF_HK;
        }
        if ps_slot_failed {
            ps_unb_hk |= ps_hk;
        }
        (pre_unb, pre_unb_hk, ps_unb, ps_unb_hk)
    }

    pub(super) fn resolve_cur_draw_mesh_exact(
        &mut self,
        p: &crate::mesh::MeshPipeline,
        indirect: bool,
    ) {
        let stage_hk = self.mesh_pso_stage_hk(p);
        self.rp_sync.cur_draw_pre_exact.clear();
        self.rp_sync.cur_draw_ps_exact.clear();
        let mut scratch = std::mem::take(&mut self.ib.ib_scratch_op);
        let (pre_unb, pre_unb_hk, ps_unb, ps_unb_hk) = Self::resolve_mesh_stage_exact_into(
            p,
            indirect,
            stage_hk,
            &self.gfx_root,
            self.heap0_cpu,
            self.predication,
            &mut self.binds.buf_va_cache,
            &mut self.binds.tex_id_cache,
            &mut scratch,
            &mut self.rp_sync.cur_draw_pre_exact,
            &mut self.rp_sync.cur_draw_ps_exact,
        );
        self.rp_sync.cur_draw_pre_unb = pre_unb;
        self.rp_sync.cur_draw_pre_unb_hk = pre_unb_hk;
        self.rp_sync.cur_draw_ps_unb = ps_unb;
        self.rp_sync.cur_draw_ps_unb_hk = ps_unb_hk;
        self.rp_sync.cur_draw_exact_valid = true;
        self.ib.ib_scratch_op = scratch;
    }

    #[inline]
    pub(super) fn commit_cur_draw_exact_to_enc(&mut self) {
        self.rp_sync.enc_pre_raster_unbounded_classes |= self.rp_sync.cur_draw_pre_unb;
        self.rp_sync.enc_pre_raster_unb_hk |= self.rp_sync.cur_draw_pre_unb_hk;
        let cur_pre = std::mem::take(&mut self.rp_sync.cur_draw_pre_exact);
        self.rp_sync.extend_enc_pre_exact(&cur_pre);
        self.rp_sync.cur_draw_pre_exact = cur_pre;
        self.rp_sync.enc_ps_unbounded_classes |= self.rp_sync.cur_draw_ps_unb;
        self.rp_sync.enc_ps_unb_hk |= self.rp_sync.cur_draw_ps_unb_hk;
        let cur_ps = std::mem::take(&mut self.rp_sync.cur_draw_ps_exact);
        self.rp_sync.extend_enc_ps_exact(&cur_ps);
        self.rp_sync.cur_draw_ps_exact = cur_ps;
    }

    pub(super) fn record_mesh_stage_exact_binds(
        &mut self,
        p: &crate::mesh::MeshPipeline,
        indirect: bool,
    ) {
        let stage_hk = self.mesh_pso_stage_hk(p);
        let mut scratch = std::mem::take(&mut self.ib.ib_scratch_op);
        let pre_start = self.rp_sync.enc_pre_raster_exact_res.len();
        let ps_start = self.rp_sync.enc_ps_exact_res.len();
        let (pre_unb, pre_unb_hk, ps_unb, ps_unb_hk) = Self::resolve_mesh_stage_exact_into(
            p,
            indirect,
            stage_hk,
            &self.gfx_root,
            self.heap0_cpu,
            self.predication,
            &mut self.binds.buf_va_cache,
            &mut self.binds.tex_id_cache,
            &mut scratch,
            &mut self.rp_sync.enc_pre_raster_exact_res,
            &mut self.rp_sync.enc_ps_exact_res,
        );
        for &r in &self.rp_sync.enc_pre_raster_exact_res[pre_start..] {
            self.rp_sync.enc_pre_bloom |= res_bloom_bit(r);
            if r != 0 {
                unsafe { (*(r as *const Resource)).mark_gpu_used() };
            }
        }
        for &r in &self.rp_sync.enc_ps_exact_res[ps_start..] {
            self.rp_sync.enc_ps_bloom |= res_bloom_bit(r);
            if r != 0 {
                unsafe { (*(r as *const Resource)).mark_gpu_used() };
            }
        }
        self.rp_sync.enc_pre_raster_unbounded_classes |= pre_unb;
        self.rp_sync.enc_pre_raster_unb_hk |= pre_unb_hk;
        self.rp_sync.enc_ps_unbounded_classes |= ps_unb;
        self.rp_sync.enc_ps_unb_hk |= ps_unb_hk;
        self.ib.ib_scratch_op = scratch;
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn resolve_slots_with_reg(
        reg: &ResRegistry,
        cache: &mut BufVaCache,
        tex_cache: &mut TexIdCache,
        slots: &[ComputeBind],
        root: &RootState,
        heap0: Option<(u64, u64, usize)>,
        out: &mut Vec<usize>,
        mut spans: Option<&mut Vec<SubRange>>,
    ) -> bool {
        out.clear();
        if let Some(sp) = spans.as_deref_mut() {
            sp.clear();
        }
        if slots.is_empty() {
            return true;
        }
        for &slot in slots {
            match slot {
                ComputeBind::RootVa { param } => {
                    let Some(va) = root.param_u64(param as usize) else {
                        return false;
                    };
                    if va != 0 {
                        let ok = match spans.as_deref_mut() {
                            Some(sp) => reg.push_buffer_span_cached(cache, va, 0, out, sp),
                            None => reg.push_buffer_va_cached(cache, va, out),
                        };
                        if !ok {
                            return false;
                        }
                    }
                }
                ComputeBind::TableEntry { param, byte_offset } => {
                    let Some(base_gpu) = root.param_u64(param as usize) else {
                        return false;
                    };
                    if base_gpu == 0 {
                        continue;
                    }
                    let Some((hbase, hlen, hcpu)) = heap0 else {
                        return false;
                    };
                    let Some(entry_gpu) = base_gpu.checked_add(byte_offset) else {
                        return false;
                    };
                    if entry_gpu < hbase || entry_gpu.saturating_add(24) > hbase.saturating_add(hlen)
                    {
                        return false;
                    }
                    let entry_off = (entry_gpu - hbase) as usize;
                    let (gpu_va, tex_id, meta) = unsafe {
                        let p = (hcpu + entry_off) as *const u64;
                        (
                            p.read_unaligned(),
                            p.add(1).read_unaligned(),
                            p.add(2).read_unaligned(),
                        )
                    };
                    if gpu_va != 0 {
                        let found = match spans.as_deref_mut() {
                            Some(sp) => reg.push_buffer_span_cached(
                                cache,
                                gpu_va,
                                meta & 0xffff_ffff,
                                out,
                                sp,
                            ),
                            None => reg.push_buffer_va_cached(cache, gpu_va, out),
                        };
                        if !found {
                            return false;
                        }
                        if tex_id != 0 && (meta >> 63) == 0 {
                            let Some(rk) = reg.lookup_texture_id_cached(tex_cache, tex_id) else {
                                return false;
                            };
                            if out.last() != Some(&rk) && !out.contains(&rk) {
                                out.push(rk);
                            }
                            if let Some(sp) = spans.as_deref_mut() {
                                push_subrange(sp, SubRange::whole(rk));
                            }
                        }
                    } else if tex_id != 0 {
                        let Some(rk) = reg.lookup_texture_id_cached(tex_cache, tex_id) else {
                            return false;
                        };
                        if out.last() != Some(&rk) && !out.contains(&rk) {
                            out.push(rk);
                        }
                        if let Some(sp) = spans.as_deref_mut() {
                            push_subrange(sp, SubRange::whole(rk));
                        }
                    }
                }
            }
        }
        true
    }

    #[cfg(test)]
    pub(super) fn extract_compute_slot_tokens(
        slots: &[ComputeBind],
        root: &RootState,
        heap0: Option<(u64, u64, usize)>,
        tokens: &mut Vec<u64>,
    ) -> bool {
        for &slot in slots {
            match slot {
                ComputeBind::RootVa { param } => {
                    let Some(va) = root.param_u64(param as usize) else {
                        return false;
                    };
                    tokens.push(va);
                }
                ComputeBind::TableEntry { param, byte_offset } => {
                    let Some(base_gpu) = root.param_u64(param as usize) else {
                        return false;
                    };
                    if base_gpu == 0 {
                        tokens.extend_from_slice(&[0, 0, 0]);
                        continue;
                    }
                    let Some((hbase, hlen, hcpu)) = heap0 else {
                        return false;
                    };
                    let Some(entry_gpu) = base_gpu.checked_add(byte_offset) else {
                        return false;
                    };
                    if entry_gpu < hbase || entry_gpu.saturating_add(24) > hbase.saturating_add(hlen)
                    {
                        return false;
                    }
                    let entry_off = (entry_gpu - hbase) as usize;
                    let (gpu_va, tex_id, meta) = unsafe {
                        let p = (hcpu + entry_off) as *const u64;
                        (
                            p.read_unaligned(),
                            p.add(1).read_unaligned(),
                            p.add(2).read_unaligned(),
                        )
                    };
                    tokens.extend_from_slice(&[gpu_va, tex_id, meta & 0x8000_0000_ffff_ffff]);
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metal::cmdlist::state::TrackedSet;
    use crate::metal::pipeline::SlotPlan;
    use dxil_metal::root_signature::{
        flags, DescriptorRange, DescriptorRangeType, RootDescriptor, RootDescriptorKind,
        RootParameter, RootParameterKind, RootSignatureDesc, RootSignatureVersion,
    };
    use dxil_metal::RootSignature;
    use std::sync::Arc;

    fn make_rs_a() -> Arc<RootSignature> {
        let range = |rt: DescriptorRangeType, n: u32, reg: u32| DescriptorRange {
            range_type: rt,
            num_descriptors: n,
            base_shader_register: reg,
            register_space: 0,
            flags: flags::RANGE_V1_0_DEFAULT_CBV_SRV_UAV,
            offset_in_descriptors_from_table_start: u32::MAX,
        };
        RootSignature::new_deferred(RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            parameters: vec![
                RootParameter {
                    kind: RootParameterKind::Descriptor(
                        RootDescriptorKind::Cbv,
                        RootDescriptor { shader_register: 0, register_space: 0, flags: 0 },
                    ),
                    visibility: 0,
                },
                RootParameter {
                    kind: RootParameterKind::DescriptorTable(vec![range(
                        DescriptorRangeType::Srv,
                        8,
                        0,
                    )]),
                    visibility: 0,
                },
                RootParameter {
                    kind: RootParameterKind::Constants {
                        shader_register: 1,
                        register_space: 0,
                        num_32bit_values: 4,
                    },
                    visibility: 0,
                },
                RootParameter {
                    kind: RootParameterKind::DescriptorTable(vec![range(
                        DescriptorRangeType::Uav,
                        4,
                        0,
                    )]),
                    visibility: 0,
                },
            ],
            static_samplers: vec![],
            flags: 0,
        })
    }

    fn make_rs_b() -> Arc<RootSignature> {
        RootSignature::new_deferred(RootSignatureDesc {
            version: RootSignatureVersion::V1_1,
            parameters: vec![
                RootParameter {
                    kind: RootParameterKind::Descriptor(
                        RootDescriptorKind::Cbv,
                        RootDescriptor { shader_register: 0, register_space: 0, flags: 0 },
                    ),
                    visibility: 0,
                },
                RootParameter {
                    kind: RootParameterKind::Constants {
                        shader_register: 1,
                        register_space: 0,
                        num_32bit_values: 4,
                    },
                    visibility: 0,
                },
            ],
            static_samplers: vec![],
            flags: 0,
        })
    }

    #[test]
    fn precompiled_slot_plan_matches_reference_tokens_match_and_lockfree() {
        let rs_a = make_rs_a();
        let rs_b = make_rs_b();
        assert_ne!(rs_a.hash(), rs_b.hash());

        let mut root = RootState::default();
        root.set_root_signature(rs_a.clone()).unwrap();

        let mut heap_mem = vec![0u64; 16 * 3];
        let hbase: u64 = 0x1_0000_0000;
        let hlen: u64 = (heap_mem.len() * 8) as u64;
        let hcpu: usize = heap_mem.as_ptr() as usize;
        let heap0 = Some((hbase, hlen, hcpu));

        let write_entry = |mem: &mut [u64], idx: usize, va: u64, tex_id: u64, meta: u64| {
            mem[idx * 3] = va;
            mem[idx * 3 + 1] = tex_id;
            mem[idx * 3 + 2] = meta;
        };
        write_entry(&mut heap_mem, 1, 0x10_0100, 0, (0xABCDu64 << 32) | 0x400);
        write_entry(&mut heap_mem, 4, 0, 0x7777, (0x1234u64 << 32) | 0x20);
        write_entry(&mut heap_mem, 2, 0x20_0200, 0, 0x800);
        write_entry(&mut heap_mem, 8, 0x30_0000, 0, 0x100);

        root.set_descriptor(0, 0x10_0000).unwrap();
        root.set_table(1, hbase + 24).unwrap();
        root.set_table(3, hbase + 8 * 24).unwrap();

        let mut reg = ResRegistry::default();
        reg.insert_buffer(0x10_0000, 0x12_0000, 11);
        reg.insert_buffer(0x20_0000, 0x22_0000, 22);
        reg.insert_buffer(0x30_0000, 0x31_0000, 33);
        reg.insert_tex_id(0x7777, 44);
        let bg = res_buf_gen();
        let tg = res_tex_gen();

        let slots_a = vec![
            ComputeBind::RootVa { param: 0 },
            ComputeBind::TableEntry { param: 1, byte_offset: 3 * 24 },
            ComputeBind::TableEntry { param: 1, byte_offset: 0 },
            ComputeBind::TableEntry { param: 1, byte_offset: 24 },
            ComputeBind::TableEntry { param: 3, byte_offset: 0 },
        ];
        let plan_a = SlotPlan::compile(&slots_a);

        // 1) Token extraction, zero-copy `tokens_match`, and resolution match reference identically.
        let mut plan_toks = Vec::new();
        let mut ref_toks = Vec::new();
        assert!(plan_a.extract_tokens(&root, heap0, &mut plan_toks));
        assert!(CommandList::extract_compute_slot_tokens(&slots_a, &root, heap0, &mut ref_toks));
        assert_eq!(plan_toks, ref_toks);
        assert!(plan_a.tokens_match(&root, heap0, &plan_toks));

        // Mutating one descriptor entry must immediately fail `tokens_match`.
        write_entry(&mut heap_mem, 2, 0x20_0400, 0, 0x800);
        assert!(!plan_a.tokens_match(&root, heap0, &plan_toks));
        write_entry(&mut heap_mem, 2, 0x20_0200, 0, 0x800);
        assert!(plan_a.tokens_match(&root, heap0, &plan_toks));

        let mut va_cache_plan = BufVaCache::new();
        let mut tex_cache_plan = TexIdCache::new();
        let mut va_cache_ref = BufVaCache::new();
        let mut tex_cache_ref = TexIdCache::new();
        let mut out_plan = Vec::new();
        let mut out_ref = Vec::new();
        let mut spans_plan = Vec::new();
        let mut spans_ref = Vec::new();

        // Cold caches miss lock-free resolution, then locked resolution warms both caches.
        assert!(plan_a
            .try_resolve_from_tokens_lockfree(
                bg,
                tg,
                &mut va_cache_plan,
                &mut tex_cache_plan,
                &plan_toks,
                &mut out_plan,
                Some(&mut spans_plan),
            )
            .is_none());
        assert!(plan_a.resolve_from_tokens(
            &reg,
            &mut va_cache_plan,
            &mut tex_cache_plan,
            &plan_toks,
            &mut out_plan,
            Some(&mut spans_plan),
        ));
        assert!(CommandList::resolve_slots_with_reg(
            &reg,
            &mut va_cache_ref,
            &mut tex_cache_ref,
            &slots_a,
            &root,
            heap0,
            &mut out_ref,
            Some(&mut spans_ref),
        ));
        assert_eq!(out_plan, out_ref);
        assert_eq!(spans_plan, spans_ref);

        // Warm caches resolve lock-free with identical output (even at different offsets in mega buffers!).
        let mut out_lf = Vec::new();
        let mut spans_lf = Vec::new();
        let lf = plan_a.try_resolve_from_tokens_lockfree(
            bg,
            tg,
            &mut va_cache_plan,
            &mut tex_cache_plan,
            &plan_toks,
            &mut out_lf,
            Some(&mut spans_lf),
        );
        assert_eq!(lf, Some((true, true)));
        assert_eq!(out_lf, out_ref);
        assert_eq!(spans_lf, spans_ref);

        // Different offset inside the same buffer still resolves lock-free via `BufVaCache::hot`.
        let mut shifted_toks = plan_toks.clone();
        shifted_toks[0] = 0x11_9000; // +100 KiB inside buffer 11 [0x10_0000, 0x12_0000)
        assert_eq!(
            plan_a.try_resolve_from_tokens_lockfree(
                bg,
                tg,
                &mut va_cache_plan,
                &mut tex_cache_plan,
                &shifted_toks,
                &mut out_lf,
                None,
            ),
            Some((true, true))
        );
        assert_eq!(out_lf, out_ref);

        // 2) `base_gpu == 0` emits zeroed triples and matches `tokens_match` identically.
        root.set_table(1, 0).unwrap();
        plan_toks.clear();
        ref_toks.clear();
        assert!(plan_a.extract_tokens(&root, heap0, &mut plan_toks));
        assert!(CommandList::extract_compute_slot_tokens(&slots_a, &root, heap0, &mut ref_toks));
        assert_eq!(plan_toks, ref_toks);
        assert!(plan_a.tokens_match(&root, heap0, &plan_toks));

        // 3) Out-of-bounds heap0 fails identically to reference.
        root.set_table(1, hbase + hlen - 24).unwrap();
        plan_toks.clear();
        ref_toks.clear();
        assert!(!plan_a.extract_tokens(&root, heap0, &mut plan_toks));
        assert!(!CommandList::extract_compute_slot_tokens(&slots_a, &root, heap0, &mut ref_toks));
        assert!(!plan_a.extract_tokens(&root, None, &mut plan_toks));

        // 4) Switching root signature (`rs_a` -> `rs_b`) fails `extract_tokens` & `tokens_match`
        //    dynamically because param 1 is now 16-byte constants (`param_u64(1) == None`).
        root.set_root_signature(rs_b).unwrap();
        root.set_descriptor(0, 0x10_0000).unwrap();
        plan_toks.clear();
        assert!(!plan_a.extract_tokens(&root, heap0, &mut plan_toks));
        assert!(!plan_a.tokens_match(&root, heap0, &ref_toks));

        // 5) Root-only plan succeeds on `rs_b`.
        let plan_root_only = SlotPlan::compile(&[ComputeBind::RootVa { param: 0 }]);
        plan_toks.clear();
        assert!(plan_root_only.extract_tokens(&root, heap0, &mut plan_toks));
        assert_eq!(plan_toks, vec![0x10_0000]);
        assert!(plan_root_only.tokens_match(&root, heap0, &plan_toks));
    }

    #[test]
    fn slot_resolution_tracks_uav_counter_resource_without_widening_typed_buffers() {
        let mut root = RootState::default();
        root.set_root_signature(make_rs_a()).unwrap();

        let mut heap = [0u64; 16 * 3];
        heap[0] = 0x10_0000;
        heap[1] = 0x8888;
        heap[2] = 0x200 | (3u64 << 32);

        heap[3] = 0x20_0000;
        heap[4] = 0x9999;
        heap[5] = 0x400 | (1u64 << 63);

        let hcpu = heap.as_ptr() as usize;
        let hbase = 0x5000_0000u64;
        let hlen = (heap.len() * 8) as u64;
        let heap0 = Some((hbase, hlen, hcpu));

        root.set_table(1, hbase).unwrap();

        let mut reg = ResRegistry::default();
        reg.insert_buffer(0x10_0000, 0x12_0000, 11);
        reg.insert_buffer(0x20_0000, 0x22_0000, 22);
        reg.insert_tex_id(0x8888, 55);
        reg.insert_tex_id(0x9999, 22);

        let slot_counter = vec![ComputeBind::TableEntry { param: 1, byte_offset: 0 }];
        let slot_typed = vec![ComputeBind::TableEntry { param: 1, byte_offset: 24 }];
        let plan_ctr = SlotPlan::compile(&slot_counter);
        let plan_typ = SlotPlan::compile(&slot_typed);

        let mut plan_toks = Vec::new();
        let mut ref_toks = Vec::new();
        assert!(plan_ctr.extract_tokens(&root, heap0, &mut plan_toks));
        assert!(CommandList::extract_compute_slot_tokens(&slot_counter, &root, heap0, &mut ref_toks));
        assert_eq!(plan_toks, ref_toks);

        let mut va_a = BufVaCache::new();
        let mut tex_a = TexIdCache::new();
        let mut va_b = BufVaCache::new();
        let mut tex_b = TexIdCache::new();
        let (mut out_plan, mut out_ref) = (Vec::new(), Vec::new());
        let (mut sp_plan, mut sp_ref) = (Vec::new(), Vec::new());
        assert!(plan_ctr.resolve_from_tokens(
            &reg,
            &mut va_a,
            &mut tex_a,
            &plan_toks,
            &mut out_plan,
            Some(&mut sp_plan),
        ));
        assert!(CommandList::resolve_slots_with_reg(
            &reg,
            &mut va_b,
            &mut tex_b,
            &slot_counter,
            &root,
            heap0,
            &mut out_ref,
            Some(&mut sp_ref),
        ));
        assert_eq!(out_plan, vec![11, 55]);
        assert_eq!(out_ref, vec![11, 55]);
        assert_eq!(
            sp_plan,
            vec![SubRange { r: 11, lo: 0x10_0000, hi: 0x10_0200 }, SubRange::whole(55)]
        );
        assert_eq!(sp_ref, sp_plan);

        plan_toks.clear();
        ref_toks.clear();
        assert!(plan_typ.extract_tokens(&root, heap0, &mut plan_toks));
        assert!(CommandList::extract_compute_slot_tokens(&slot_typed, &root, heap0, &mut ref_toks));
        assert_eq!(plan_toks, ref_toks);

        out_plan.clear();
        out_ref.clear();
        sp_plan.clear();
        sp_ref.clear();
        assert!(plan_typ.resolve_from_tokens(
            &reg,
            &mut va_a,
            &mut tex_a,
            &plan_toks,
            &mut out_plan,
            Some(&mut sp_plan),
        ));
        assert!(CommandList::resolve_slots_with_reg(
            &reg,
            &mut va_b,
            &mut tex_b,
            &slot_typed,
            &root,
            heap0,
            &mut out_ref,
            Some(&mut sp_ref),
        ));
        assert_eq!(out_plan, vec![22]);
        assert_eq!(out_ref, vec![22]);
        assert_eq!(sp_plan, vec![SubRange { r: 22, lo: 0x20_0000, hi: 0x20_0400 }]);
        assert_eq!(sp_ref, sp_plan);

        // Compact 2-word single-pass path must keep counter `tex_id` when bit 63 == 0,
        // suppress typed-buffer `tex_id` when bit 63 == 1, and update in place on mismatch.
        let mut ctr_compact = Vec::new();
        assert!(plan_ctr.extract_tokens_compact(&root, heap0, &mut ctr_compact));
        assert_eq!(ctr_compact, vec![0x10_0000, 0x8888]);
        assert_eq!(plan_ctr.extract_and_match_compact(&root, heap0, &mut ctr_compact), Some(true));
        let mut ctr_out = Vec::new();
        let mut ctr_bloom = 0u64;
        assert_eq!(
            plan_ctr.resolve_compact_append(
                &reg,
                &mut va_a,
                &mut tex_a,
                &ctr_compact,
                &mut ctr_out,
                &mut ctr_bloom,
            ),
            Some((true, true))
        );
        assert_eq!(ctr_out, vec![11, 55]);

        let mut typ_compact = Vec::new();
        assert!(plan_typ.extract_tokens_compact(&root, heap0, &mut typ_compact));
        assert_eq!(typ_compact, vec![0x20_0000, 0]);
        let mut typ_out = Vec::new();
        let mut typ_bloom = 0u64;
        assert_eq!(
            plan_typ.try_resolve_compact_lockfree_append(
                reg.buf_gen(),
                res_tex_gen(),
                &mut va_a,
                &mut tex_a,
                &typ_compact,
                &mut typ_out,
                &mut typ_bloom,
            ),
            Some((true, false))
        );
        assert_eq!(typ_out, vec![22]);

        // Incremental fused match+resolve: cold populate -> same-mega-buffer offset change
        // leaves `keys_changed == false` -> switching resource sets `keys_changed == true`.
        let mut inc_toks = vec![0u64; plan_ctr.total_tokens_compact];
        let mut inc_keys = vec![0usize; plan_ctr.total_tokens_compact];
        let mut inc_runs =
            vec![crate::metal::pipeline::TableRunSnap::ZERO; plan_ctr.table_run_count];
        let r0 = plan_ctr
            .extract_and_resolve_compact_incremental(
                &root,
                heap0,
                reg.buf_gen(),
                res_tex_gen(),
                &mut va_a,
                &mut tex_a,
                &mut inc_toks,
                &mut inc_keys,
                &mut inc_runs,
                false,
                false,
            )
            .expect("cold incremental resolve must succeed");
        assert!(r0.all_lockfree && r0.keys_changed && r0.used_buf && r0.used_tex);
        assert_eq!(inc_keys, vec![11, 55]);

        // Shift VA inside the SAME buffer 11 (`0x10_0000 -> 0x10_1000`): token changes,
        // `va_cache` resolves to the SAME key 11, so `keys_changed` MUST stay `false`!
        unsafe {
            *(hcpu as *mut u64) = 0x10_1000;
        }
        let r1 = plan_ctr
            .extract_and_resolve_compact_incremental(
                &root,
                heap0,
                reg.buf_gen(),
                res_tex_gen(),
                &mut va_a,
                &mut tex_a,
                &mut inc_toks,
                &mut inc_keys,
                &mut inc_runs,
                true,
                false,
            )
            .expect("warm incremental resolve must succeed");
        assert!(r1.all_lockfree && !r1.keys_changed && r1.used_buf && r1.used_tex);
        assert_eq!(inc_keys, vec![11, 55]);

        // Switch buffer VA to buffer 22 (`0x20_0000`): `keys_changed` MUST become `true`!
        unsafe {
            *(hcpu as *mut u64) = 0x20_0000;
        }
        let r2 = plan_ctr
            .extract_and_resolve_compact_incremental(
                &root,
                heap0,
                reg.buf_gen(),
                res_tex_gen(),
                &mut va_a,
                &mut tex_a,
                &mut inc_toks,
                &mut inc_keys,
                &mut inc_runs,
                true,
                false,
            )
            .expect("changed-resource incremental resolve must succeed");
        assert!(r2.all_lockfree && r2.keys_changed && r2.used_buf && r2.used_tex);
        assert_eq!(inc_keys, vec![22, 55]);
        let _ = std::hint::black_box(&heap);
    }

    #[test]
    fn tracked_set_hash_slots_deduplicate_and_rehash_cleanly() {
        let mut set: TrackedSet<usize> = TrackedSet::new_exact();
        for i in 1..=200usize {
            let key = i * 64;
            set.insert_res(key);
            assert!(set.hits_res(key));
        }
        assert_eq!(set.items.len(), 200);
        assert!(!set.hash_slots.is_empty());
        // Re-inserting all 200 keys must produce zero duplicates.
        for i in 1..=200usize {
            set.insert_res(i * 64);
        }
        assert_eq!(set.items.len(), 200);
        assert!(!set.hits_res(999 * 64));

        // `copy_from` preserves exact membership and hash index; `clear_exact` resets cleanly.
        let mut copy: TrackedSet<usize> = TrackedSet::new_exact();
        copy.copy_from(&set);
        assert_eq!(copy.items.len(), 200);
        assert!(copy.hits_res(150 * 64));
        assert!(!copy.hits_res(201 * 64));

        set.clear_exact();
        assert!(set.items.is_empty());
        assert!(set.hash_slots.is_empty());
        assert!(!set.hits_res(64));
        assert!(!set.hits_res(0));
    }

    #[test]
    fn split_gfx_bind_cache_isolates_vs_ia_and_ps_stages_and_preserves_gens() {
        use crate::metal::cmdlist::state::GfxBindCache;
        use crate::metal::pipeline::StageSlotPlans;
        use crate::metal::resource::{res_buf_gen, res_tex_gen, with_resource_registry, Resource};
        use crate::types::{dim, heap_type, HeapProperties, ResourceDesc};

        if crate::metal::device().is_none() {
            return;
        }
        let mk_buf = |size: u64| {
            let mut hp = HeapProperties::default();
            hp.Type = heap_type::UPLOAD;
            Resource::new_committed(
                &ResourceDesc {
                    Dimension: dim::BUFFER,
                    Width: size,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleCount: 1,
                    Layout: 1,
                    ..Default::default()
                },
                &hp,
                objc2_metal::MTLTextureUsage::empty(),
                "split_gfx_cache_buf",
            )
            .unwrap()
        };
        let cbv_ring = mk_buf(64 * 1024);
        let mega_vb = mk_buf(64 * 1024);
        let ps_buf = mk_buf(4096);
        cbv_ring.register_ptr();
        mega_vb.register_ptr();
        ps_buf.register_ptr();
        let cbv_key = &cbv_ring as *const Resource as usize;
        let vb_key = &mega_vb as *const Resource as usize;
        let ps_key = &ps_buf as *const Resource as usize;

        let rs = make_rs_a();
        let mut root = RootState::default();
        root.set_root_signature(rs).unwrap();
        let mut heap_mem = [0u64; 16 * 3];
        heap_mem[0] = ps_buf.gpu_va;
        heap_mem[2] = 4096;
        let hbase = 0x7000_0000u64;
        let heap0 = Some((hbase, (heap_mem.len() * 8) as u64, heap_mem.as_ptr() as usize));
        root.set_descriptor(0, cbv_ring.gpu_va).unwrap();
        root.set_table(1, hbase).unwrap();

        let vs_acc = ComputeAccess {
            uav_slots: Some(Vec::new()),
            read_slots: Some(vec![ComputeBind::RootVa { param: 0 }]),
            bounded_read_slots: vec![ComputeBind::RootVa { param: 0 }],
            unbounded_srv_classes: 0,
            uav_classes: 0,
            read_classes: READS_BUF,
            uav_srv_classes: 0,
            heap_indexed_or_unknown: false,
            touches_textures: false,
            msc_refined: true,
            msc_exact_classes: READS_BUF,
        };
        let ps_acc = ComputeAccess {
            uav_slots: Some(Vec::new()),
            read_slots: Some(vec![ComputeBind::TableEntry { param: 1, byte_offset: 0 }]),
            bounded_read_slots: vec![ComputeBind::TableEntry { param: 1, byte_offset: 0 }],
            unbounded_srv_classes: 0,
            uav_classes: 0,
            read_classes: READS_BUF,
            uav_srv_classes: 0,
            heap_indexed_or_unknown: false,
            touches_textures: false,
            msc_refined: true,
            msc_exact_classes: READS_BUF,
        };
        let vs_plans = StageSlotPlans::from_access(&vs_acc);
        let ps_plans = StageSlotPlans::from_access(&ps_acc);
        assert!(vs_plans.matches_access(&vs_acc));
        assert!(ps_plans.matches_access(&ps_acc));

        let mut cache = GfxBindCache::default();
        let mut va_cache = BufVaCache::new();
        let mut tex_cache = TexIdCache::new();
        let mut scratch = Vec::new();
        let mut vbs = [(0u64, 0u32, 0u32); MAX_VERTEX_SLOTS as usize];
        vbs[0] = (mega_vb.gpu_va, 4096, 32);

        // Draw 1: cold populate all 3 stages.
        let bg = res_buf_gen();
        let tg = res_tex_gen();
        CommandList::resolve_gfx_stage_cached(
            &mut cache.vs, &mut cache.prev_exact, &mut cache.prev_uav,
            &mut va_cache, &mut tex_cache, &mut scratch,
            1, &vs_acc, &vs_plans, false, &root, heap0, hbase, bg, tg, true, false, false,
        );
        CommandList::resolve_gfx_ia_cached(
            &mut cache.ia, &mut cache.prev_exact, &mut va_cache,
            1, false, false, false, false, Some(&[]), true, &vbs, None, None, bg,
        );
        CommandList::resolve_gfx_stage_cached(
            &mut cache.ps, &mut cache.prev_exact, &mut cache.prev_uav,
            &mut va_cache, &mut tex_cache, &mut scratch,
            1, &ps_acc, &ps_plans, false, &root, heap0, hbase, bg, tg, true, false, false,
        );
        assert_eq!(cache.vs.exact, vec![cbv_key]);
        assert_eq!(cache.ia.exact, vec![vb_key]);
        assert_eq!(cache.ps.exact, vec![ps_key]);
        let (vs_g1, ia_g1, ps_g1) = (cache.vs.exact_gen, cache.ia.exact_gen, cache.ps.exact_gen);
        assert!(vs_g1 >= 1 && ia_g1 >= 1 && ps_g1 >= 1);

        // Draw 2: shift BOTH VB offset (+16 KiB inside `mega_vb`) AND VS root CBV offset
        // (+32 KiB inside `cbv_ring`), keeping PS untouched.
        // - PS hits zero-copy `tokens_match` (gen unchanged).
        // - VS and IA miss tokens, resolve LOCK-FREE via `BufVaCache::hot` to the SAME
        //   resource keys, so `vs_gen` and `ia_gen` ALSO remain unchanged!
        root.set_descriptor(0, cbv_ring.gpu_va + 32 * 1024).unwrap();
        vbs[0].0 = mega_vb.gpu_va + 16 * 1024;
        // Hold `with_resource_registry` read lock only to assert zero deadlock; lock-free
        // path doesn't even touch it.
        let _ = with_resource_registry(|_| ());
        CommandList::resolve_gfx_stage_cached(
            &mut cache.vs, &mut cache.prev_exact, &mut cache.prev_uav,
            &mut va_cache, &mut tex_cache, &mut scratch,
            1, &vs_acc, &vs_plans, false, &root, heap0, hbase, bg, tg, true, false, false,
        );
        CommandList::resolve_gfx_ia_cached(
            &mut cache.ia, &mut cache.prev_exact, &mut va_cache,
            1, false, false, false, false, Some(&[]), true, &vbs, None, None, bg,
        );
        CommandList::resolve_gfx_stage_cached(
            &mut cache.ps, &mut cache.prev_exact, &mut cache.prev_uav,
            &mut va_cache, &mut tex_cache, &mut scratch,
            1, &ps_acc, &ps_plans, false, &root, heap0, hbase, bg, tg, true, false, false,
        );
        assert_eq!(cache.vs.exact, vec![cbv_key]);
        assert_eq!(cache.ia.exact, vec![vb_key]);
        assert_eq!(cache.ps.exact, vec![ps_key]);
        assert_eq!(cache.vs.exact_gen, vs_g1, "same mega-buffer at new offset must not bump vs.exact_gen");
        assert_eq!(cache.ia.exact_gen, ia_g1, "same mega-VB at new offset must not bump ia.exact_gen");
        assert_eq!(cache.ps.exact_gen, ps_g1, "unchanged PS table must hit cache without bumping ps.exact_gen");

        // Draw 3: switch VS root CBV to a DIFFERENT buffer (`ps_buf`) -> `vs.exact_gen` MUST bump,
        // while `ia.exact_gen` and `ps.exact_gen` remain unchanged!
        root.set_descriptor(0, ps_buf.gpu_va).unwrap();
        CommandList::resolve_gfx_stage_cached(
            &mut cache.vs, &mut cache.prev_exact, &mut cache.prev_uav,
            &mut va_cache, &mut tex_cache, &mut scratch,
            1, &vs_acc, &vs_plans, false, &root, heap0, hbase, bg, tg, true, false, false,
        );
        assert_eq!(cache.vs.exact, vec![ps_key]);
        assert_ne!(cache.vs.exact_gen, vs_g1, "different resolved resource must bump vs.exact_gen");
        assert_eq!(cache.ia.exact_gen, ia_g1);
        assert_eq!(cache.ps.exact_gen, ps_g1);
    }

    #[test]
    fn gfx_stage_fast_gen_path_skips_heap_reads_and_invalidates_on_stripe_or_param_change() {
        use crate::metal::cmdlist::state::GfxBindCache;
        use crate::metal::descriptor::{
            bump_desc_heap_gen, bump_desc_heap_range, heap_kind, DescriptorHeap,
            RESOURCE_DESCRIPTOR_SIZE,
        };
        use crate::metal::pipeline::StageSlotPlans;
        use crate::metal::resource::{res_buf_gen, res_tex_gen, Resource};
        use crate::types::{dim, heap_type, HeapProperties, ResourceDesc};

        if crate::metal::device().is_none() {
            return;
        }
        let mk_buf = |size: u64| {
            let mut hp = HeapProperties::default();
            hp.Type = heap_type::UPLOAD;
            Resource::new_committed(
                &ResourceDesc {
                    Dimension: dim::BUFFER,
                    Width: size,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleCount: 1,
                    Layout: 1,
                    ..Default::default()
                },
                &hp,
                objc2_metal::MTLTextureUsage::empty(),
                "fast_gen_test_buf",
            )
            .unwrap()
        };
        let buf_a = mk_buf(4096);
        let buf_b = mk_buf(4096);
        let vs_cbv = mk_buf(4096);
        buf_a.register_ptr();
        buf_b.register_ptr();
        vs_cbv.register_ptr();
        let key_a = &buf_a as *const Resource as usize;
        let key_b = &buf_b as *const Resource as usize;

        let cpu_only = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 16, false, "fg_cpu_only").unwrap();
        let sv = DescriptorHeap::new(heap_kind::CBV_SRV_UAV, 8192, true, "fg_sv_heap").unwrap();
        let sv_bytes = (sv.count as u64) * (RESOURCE_DESCRIPTOR_SIZE as u64);
        let heap0 = Some((sv.gpu_base, sv_bytes, sv.cpu_base));

        // Slot 0 = buf_a, Slot 1 = buf_b.
        unsafe {
            let p0 = sv.cpu_base as *mut u64;
            p0.write_unaligned(buf_a.gpu_va);
            p0.add(1).write_unaligned(0);
            p0.add(2).write_unaligned(4096);
            let p1 = (sv.cpu_base + RESOURCE_DESCRIPTOR_SIZE as usize) as *mut u64;
            p1.write_unaligned(buf_b.gpu_va);
            p1.add(1).write_unaligned(0);
            p1.add(2).write_unaligned(4096);
        }
        bump_desc_heap_range(sv.cpu_base, 2 * RESOURCE_DESCRIPTOR_SIZE as usize);

        let rs = make_rs_a();
        let mut root = RootState::default();
        root.set_root_signature(rs).unwrap();
        root.set_descriptor(0, vs_cbv.gpu_va).unwrap();
        root.set_table(1, sv.gpu_base).unwrap();

        let ps_acc = ComputeAccess {
            uav_slots: Some(Vec::new()),
            read_slots: Some(vec![ComputeBind::TableEntry { param: 1, byte_offset: 0 }]),
            bounded_read_slots: vec![ComputeBind::TableEntry { param: 1, byte_offset: 0 }],
            unbounded_srv_classes: 0,
            uav_classes: 0,
            read_classes: READS_BUF,
            uav_srv_classes: 0,
            heap_indexed_or_unknown: false,
            touches_textures: false,
            msc_refined: true,
            msc_exact_classes: READS_BUF,
        };
        let ps_plans = StageSlotPlans::from_access(&ps_acc);
        let mut cache = GfxBindCache::default();
        let mut va_cache = BufVaCache::new();
        let mut tex_cache = TexIdCache::new();
        let mut scratch = Vec::new();
        let bg = res_buf_gen();
        let tg = res_tex_gen();

        // 1) Cold populate PS stage -> caches `buf_a` without touching `DESC_STRIPES` yet
        //    (2-hit hysteresis avoids polling stripes on single-use per-draw tables).
        CommandList::resolve_gfx_stage_cached(
            &mut cache.ps, &mut cache.prev_exact, &mut cache.prev_uav,
            &mut va_cache, &mut tex_cache, &mut scratch,
            7, &ps_acc, &ps_plans, false, &root, heap0, sv.gpu_base, bg, tg, true, false, false,
        );
        assert_eq!(cache.ps.exact, vec![key_a]);
        assert!(cache.ps.fast_gen_valid);
        assert!(cache.ps.run_snaps_valid);
        assert_eq!(cache.ps.run_snaps.len(), 1);
        assert_eq!(cache.ps.run_snaps[0].stripe_mask, 0);
        assert_eq!(cache.ps.run_snaps[0].base_gpu, sv.gpu_base);
        // Second draw on the same `base_gpu` arms the stripe snapshot.
        CommandList::resolve_gfx_stage_cached(
            &mut cache.ps, &mut cache.prev_exact, &mut cache.prev_uav,
            &mut va_cache, &mut tex_cache, &mut scratch,
            7, &ps_acc, &ps_plans, false, &root, heap0, sv.gpu_base, bg, tg, true, false, false,
        );
        assert_ne!(cache.ps.run_snaps[0].stripe_mask, 0);
        let g1 = cache.ps.exact_gen;

        // 2) Unrelated VS param change + CPU-only heap write + distant (+128 KiB) shader-visible
        //    stripe write must ALL hit the O(1) fast path WITHOUT reading `heap0` (proven by
        //    passing a zero-length `Some((gpu_base, 0, 0))`, which keeps `heap0.is_some()` bit 3
        //    matching while failing extraction if the slow path ran).
        let poison_heap0 = Some((sv.gpu_base, 0, 0));
        root.set_descriptor(0, vs_cbv.gpu_va + 256).unwrap();
        bump_desc_heap_range(cpu_only.cpu_base, RESOURCE_DESCRIPTOR_SIZE as usize);
        bump_desc_heap_range(sv.cpu_base + 128 * 1024, RESOURCE_DESCRIPTOR_SIZE as usize);
        CommandList::resolve_gfx_stage_cached(
            &mut cache.ps, &mut cache.prev_exact, &mut cache.prev_uav,
            &mut va_cache, &mut tex_cache, &mut scratch,
            7, &ps_acc, &ps_plans, false, &root, poison_heap0, sv.gpu_base, bg, tg, true, false, false,
        );
        assert_eq!(cache.ps.exact, vec![key_a]);
        assert_eq!(cache.ps.exact_gen, g1);
        assert!(!cache.ps.slot_failed);
        assert_eq!(cache.ps.root_bind_gen, root.bind_gen);

        // 3) Overwriting slot 0 in `sv` and calling `bump_desc_heap_range` MUST invalidate
        //    the fast path and resolve `buf_b`.
        unsafe {
            (sv.cpu_base as *mut u64).write_unaligned(buf_b.gpu_va);
        }
        bump_desc_heap_range(sv.cpu_base, RESOURCE_DESCRIPTOR_SIZE as usize);
        CommandList::resolve_gfx_stage_cached(
            &mut cache.ps, &mut cache.prev_exact, &mut cache.prev_uav,
            &mut va_cache, &mut tex_cache, &mut scratch,
            7, &ps_acc, &ps_plans, false, &root, heap0, sv.gpu_base, bg, tg, true, false, false,
        );
        assert_eq!(cache.ps.exact, vec![key_b]);
        assert_ne!(cache.ps.exact_gen, g1);
        let g2 = cache.ps.exact_gen;

        // 4) Global `bump_desc_heap_gen()` (layout gen) MUST invalidate the fast path.
        unsafe {
            (sv.cpu_base as *mut u64).write_unaligned(buf_a.gpu_va);
        }
        bump_desc_heap_gen();
        CommandList::resolve_gfx_stage_cached(
            &mut cache.ps, &mut cache.prev_exact, &mut cache.prev_uav,
            &mut va_cache, &mut tex_cache, &mut scratch,
            7, &ps_acc, &ps_plans, false, &root, heap0, sv.gpu_base, bg, tg, true, false, false,
        );
        assert_eq!(cache.ps.exact, vec![key_a]);
        assert_ne!(cache.ps.exact_gen, g2);
        let g3 = cache.ps.exact_gen;

        // 5) Changing the stage's referenced root table (param 1 -> slot 1 = buf_b) MUST invalidate.
        root.set_table(1, sv.gpu_base + RESOURCE_DESCRIPTOR_SIZE as u64).unwrap();
        CommandList::resolve_gfx_stage_cached(
            &mut cache.ps, &mut cache.prev_exact, &mut cache.prev_uav,
            &mut va_cache, &mut tex_cache, &mut scratch,
            7, &ps_acc, &ps_plans, false, &root, heap0, sv.gpu_base, bg, tg, true, false, false,
        );
        assert_eq!(cache.ps.exact, vec![key_b]);
        assert_ne!(cache.ps.exact_gen, g3);

        // 6) Mixed stage (RootVa param 0 + TableRun param 1): changing ONLY RootVa param 0
        //    forces `extract_and_resolve_compact_incremental`, which must still skip reading
        //    `heap0` for the unchanged `TableRun` (proven by passing `heap0 = None`).
        let vs_cbv_key = &vs_cbv as *const Resource as usize;
        let mixed_acc = ComputeAccess {
            uav_slots: Some(Vec::new()),
            read_slots: Some(vec![
                ComputeBind::RootVa { param: 0 },
                ComputeBind::TableEntry { param: 1, byte_offset: 0 },
            ]),
            bounded_read_slots: vec![
                ComputeBind::RootVa { param: 0 },
                ComputeBind::TableEntry { param: 1, byte_offset: 0 },
            ],
            unbounded_srv_classes: 0,
            uav_classes: 0,
            read_classes: READS_BUF,
            uav_srv_classes: 0,
            heap_indexed_or_unknown: false,
            touches_textures: false,
            msc_refined: true,
            msc_exact_classes: READS_BUF,
        };
        let mixed_plans = StageSlotPlans::from_access(&mixed_acc);
        root.set_descriptor(0, vs_cbv.gpu_va).unwrap();
        root.set_table(1, sv.gpu_base).unwrap();
        // Cold populate (slot_keys populated via lock-free path on second pass or warm va_cache).
        CommandList::resolve_gfx_stage_cached(
            &mut cache.vs, &mut cache.prev_exact, &mut cache.prev_uav,
            &mut va_cache, &mut tex_cache, &mut scratch,
            9, &mixed_acc, &mixed_plans, false, &root, heap0, sv.gpu_base, bg, tg, true, false, false,
        );
        // Trigger one warm lock-free resolve so `slot_keys_valid == true` and `va_cache` is warm.
        root.set_descriptor(0, vs_cbv.gpu_va + 64).unwrap();
        CommandList::resolve_gfx_stage_cached(
            &mut cache.vs, &mut cache.prev_exact, &mut cache.prev_uav,
            &mut va_cache, &mut tex_cache, &mut scratch,
            9, &mixed_acc, &mixed_plans, false, &root, heap0, sv.gpu_base, bg, tg, true, false, false,
        );
        assert!(cache.vs.slot_keys_valid && cache.vs.run_snaps_valid);
        assert_eq!(cache.vs.exact, vec![vs_cbv_key, key_a]);

        // Now switch RootVa param 0 to `buf_b` (already warm in `va_cache`) with `poison_heap0`:
        // RootVa resolves `key_b`, while unchanged TableRun param 1 skips `heap0` in O(1)!
        root.set_descriptor(0, buf_b.gpu_va).unwrap();
        CommandList::resolve_gfx_stage_cached(
            &mut cache.vs, &mut cache.prev_exact, &mut cache.prev_uav,
            &mut va_cache, &mut tex_cache, &mut scratch,
            9, &mixed_acc, &mixed_plans, false, &root, poison_heap0, sv.gpu_base, bg, tg, true, false, false,
        );
        assert_eq!(cache.vs.exact, vec![key_b, key_a]);
        assert!(!cache.vs.slot_failed);

        // 7) Switching to a different `pso_uid` with an equal interned `StageSlotPlans::access_uid`
        //    must stay on the O(1) fast path without re-reading `heap0`.
        let mixed_plans_dup = StageSlotPlans::from_access(&mixed_acc);
        assert_eq!(mixed_plans_dup.access_uid, mixed_plans.access_uid);
        let g4 = cache.vs.exact_gen;
        CommandList::resolve_gfx_stage_cached(
            &mut cache.vs, &mut cache.prev_exact, &mut cache.prev_uav,
            &mut va_cache, &mut tex_cache, &mut scratch,
            42, &mixed_acc, &mixed_plans_dup, false, &root, poison_heap0, sv.gpu_base, bg, tg, true, false, false,
        );
        assert_eq!(cache.vs.exact, vec![key_b, key_a]);
        assert_eq!(cache.vs.exact_gen, g4);
        assert!(!cache.vs.slot_failed);

        // 8) Transitioning `heap0` from `Some` to `None` with the same `heap0_base` and `pso_uid`
        //    (e.g. an admitted or indirect native draw) must invalidate bit 3 of `mode_flags`
        //    instead of reusing recording-time cached table entries.
        CommandList::resolve_gfx_stage_cached(
            &mut cache.vs, &mut cache.prev_exact, &mut cache.prev_uav,
            &mut va_cache, &mut tex_cache, &mut scratch,
            9, &mixed_acc, &mixed_plans, false, &root, None, sv.gpu_base, bg, tg, true, false, false,
        );
        assert!(cache.vs.slot_failed);
    }
}
