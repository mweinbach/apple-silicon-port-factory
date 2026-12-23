//! Compute pipeline/heap/root binding and `Dispatch`.

use super::state::DispatchExact;
use super::CommandList;
use dxil_metal::runtime::{
    ARGUMENT_BUFFER_BIND_POINT, DESCRIPTOR_HEAP_BIND_POINT, SAMPLER_HEAP_BIND_POINT,
};
use crate::metal::descriptor;
use crate::metal::encstats as stats;
use crate::metal::gpunan;
use crate::metal::indirect::{IndirectLayout, Work};
use crate::metal::pipeline::{
    resolve_pso_hk_profile, ComputeBind, ComputePipeline, HandleKindProfile, READS_TEX,
};
use crate::metal::resource;
use objc2_metal::{MTL4ArgumentTable, MTL4ComputeCommandEncoder, MTLSize, MTLStages};
use std::sync::Arc;

/// The heaps selected by SetDescriptorHeaps. Capture identity on the
/// calling thread, before a deferred encoder can see a recycled address.
/// This neither retains a heap nor snapshots its volatile contents.
#[derive(Clone, Copy, Default)]
pub struct DescriptorBindings(pub(in crate::metal) [crate::metal::native::BoundHeap; 2]);

impl DescriptorBindings {
    pub fn capture(resource: u64, sampler: u64) -> Self {
        Self(crate::metal::native::bound_heaps([resource, sampler]))
    }
}

impl CommandList {
    /// `SetDescriptorHeaps`: GPU addresses of the shader-visible heaps
    /// (0 = none of that type).
    pub fn set_descriptor_heaps(&mut self, resource: u64, sampler: u64) {
        self.set_bound_descriptor_heaps(DescriptorBindings::capture(resource, sampler));
    }

    /// Encode a binding captured on the D3D thread.
    pub fn set_bound_descriptor_heaps(&mut self, bindings: DescriptorBindings) {
        let [resource, sampler] = bindings.0.map(|h| h.base);
        if self.heaps != [resource, sampler] {
            self.compute_root.linear_heap_change();
        }
        self.heaps = [resource, sampler];
        self.native_heaps = bindings;
        self.heap0_cpu = (resource != 0)
            .then(|| descriptor::resolve_shader_heap(resource))
            .flatten();
        self.binds.cs_bind_cache.valid = false;
        self.binds.gfx_bind_cache.invalidate();
    }

    /// `SetPipelineState` with a compute PSO.
    pub fn set_compute_pipeline(&mut self, p: Arc<ComputePipeline>) {
        if self.hk_any_active() {
            self.rp_sync.cs_hk_profile = resolve_pso_hk_profile(p.hk_profile, &p.shader, &p.access);
        }
        if gpunan::is_capturing() {
            self.diag_last_kind = "cs";
            self.diag_last_key = p.shader.key as u64;
            self.diag_last_vs_key = 0;
        }
        if self.compute_pso.as_ref().is_some_and(|c| Arc::ptr_eq(c, &p)) {
            return;
        }
        self.binds.cs_bind_cache.valid = false;
        self.compute_pso = Some(p);
        self.compute_pso_bound = false;
    }

    /// Bind heaps and the current top-level argument buffer in the table.
    pub(super) fn bind_table(&mut self, root: u64) {
        let res_va = if self.heaps[0] != 0 {
            self.heaps[0]
        } else {
            crate::metal::binding::empty_heap_va().unwrap_or(0)
        };
        if res_va != 0 {
            self.set_table_addr(res_va, DESCRIPTOR_HEAP_BIND_POINT as usize);
        }
        let samp_va = if self.heaps[1] != 0 {
            self.heaps[1]
        } else {
            crate::metal::binding::empty_heap_va().unwrap_or(0)
        };
        if samp_va != 0 {
            self.set_table_addr(samp_va, SAMPLER_HEAP_BIND_POINT as usize);
        }
        if root != 0 {
            self.set_table_addr(root, ARGUMENT_BUFFER_BIND_POINT as usize);
        }
    }

    #[inline]
    pub(super) fn flush_root(&mut self, compute: bool) -> Result<u64, String> {
        let root = if compute { &mut self.compute_root } else { &mut self.gfx_root };
        if root.rs.is_none() {
            return Ok(0);
        }
        if !root.is_dirty() {
            return Ok(root.bound_image());
        }
        let ring = self.ring.as_ref().ok_or("command list is not open")?;
        let mut ring = ring.lock().unwrap();
        root.flush(&mut ring)
    }

    // Volatile tables are resolved at Execute. Order any potential transfer
    // while recording, then let admission select only its proven destinations.
    // No D3D alias step is synthesized. An old utility library without these
    // kernels keeps the ordinary, explicit-only checks.
    fn prepare_handoff(&mut self, pso: &ComputePipeline, groups: [u32; 3]) -> Result<Option<u64>, String> {
        let Some(proof) = pso.axis.as_ref().and_then(|p| p.stores.as_ref()) else {
            return Ok(None);
        };
        if pso.linear_trial().is_some() {
            return Ok(None);
        }
        let plan = self.native_checks.as_ref().ok_or("missing native image recording")?;
        let checker = if proof.witness().is_empty() {
            None
        } else {
            crate::metal::clear::store_kernel().unwrap_or_else(|e| {
                log::warn!(target: "d3d", "conditional image checker unavailable: {e}");
                None
            })
        };
        let Some(args) = crate::metal::native::handoff::Arguments::new(
            proof, pso.threadgroup, groups, plan, checker.is_some(),
        )? else {
            return Ok(None);
        };
        let prior = args.orders_placements();
        let kernels = if prior {
            let Some(pair) = crate::metal::clear::handoff_kernels()? else {
                return Ok(None);
            };
            Some(pair)
        } else {
            None
        };
        let check = match (args.origin(), args.witness_address()) {
            (Some(address), None) => Some((address, &*kernels.ok_or("missing image origin checker")?[0])),
            (None, Some(address)) => Some((address, checker.ok_or("missing image store checker")?)),
            (None, None) => None,
            _ => return Err("conflicting image checks".into()),
        };
        self.native_checks.as_mut().unwrap().arm_handoff(args.clone())?;
        if !prior && check.is_none() {
            return Ok(None);
        }
        self.flush_clears(&stats::c::cf_barrier_res, |_| true)?;
        self.order_placements();
        self.end_encoder();
        if let Some((address, kernel)) = check {
            let table = self.ensure_util_table()?;
            let e = self.compute().ok_or("image handoff compute encoder")?;
            unsafe { table.setAddress_atIndex(address, 0) };
            e.setArgumentTable(Some(&table));
            e.setComputePipelineState(kernel);
            let one = MTLSize { width: 1, height: 1, depth: 1 };
            e.dispatchThreadgroups_threadsPerThreadgroup(one, one);
            self.note_stage_ran(MTLStages::Dispatch);
            // Discard consumes the proof's indirect counts too. It must
            // start in a later encoder, before touching either alias.
            self.order_placements();
            self.end_encoder();
        }
        if let Some([_, discard]) = kernels.filter(|_| args.discards().next().is_some()) {
            let table = self.ensure_util_table()?;
            let e = self.compute().ok_or("image handoff discard encoder")?;
            e.setComputePipelineState(discard);
            for address in args.discards() {
                unsafe { table.setAddress_atIndex(address, 0) };
                e.setArgumentTable(Some(&table));
                unsafe {
                    e.dispatchThreadgroupsWithIndirectBuffer_threadsPerThreadgroup(
                        address, MTLSize { width: 8, height: 8, depth: 1 },
                    );
                }
            }
            self.note_stage_ran(MTLStages::Dispatch);
            self.order_placements();
            self.end_encoder();
        }
        Ok(check.filter(|_| prior).map(|(address, _)| address))
    }

    /// `Dispatch(x, y, z)`.
    pub fn dispatch(&mut self, x: u32, y: u32, z: u32) -> Result<(), String> {
        self.disc_unmark(0);
        let pso = self.compute_pso.clone().ok_or("Dispatch without a compute PSO")?;
        if x == 0 || y == 0 || z == 0 {
            return Ok(());
        }
        if self.predication.is_some() {
            let ring = self.ring.clone().ok_or("command list is not open")?;
            let mut bytes = [0u8; 12];
            bytes[0..4].copy_from_slice(&x.to_le_bytes());
            bytes[4..8].copy_from_slice(&y.to_le_bytes());
            bytes[8..12].copy_from_slice(&z.to_le_bytes());
            let args = ring.lock().unwrap().upload(&bytes, 16)?;
            let layout = IndirectLayout {
                stride: 12,
                work: Work::Dispatch,
                work_offset: 0,
                patches: Vec::new(),
                vb_offsets: Vec::new(),
                ib_offset: None,
            };
            return self.execute_indirect(&layout, 1, args, None, None);
        }
        let native = pso.shader.producer.is_native();
        let (admit_native, admission_probe) = if native && self.pending_depth() {
            (true, None)
        } else {
            pso.admission_probe()
        };
        if admit_native {
            let compat_proj_only = pso.is_compat_compute() && pso.axis.is_none();
            self.record_native_compute_bindings(&pso.rs, pso.shader.as_ref(), compat_proj_only)?;
            if let Some(probe) = admission_probe {
                if let Some(plan) = self.native_checks.as_mut() {
                    plan.set_admission_probe(probe);
                }
            }
            self.record_dispatch_uses(&pso, Some([x, y, z]))?;
        } else if !native || self.native_checks.is_some() {
            // Keep opaque depth tracking for MSC dispatches and for mixed lists
            // that already carry strict native checks, without allocating a new
            // admission Plan on pure-compat direct command lists.
            self.opaque_depth_work();
        }
        self.flush_icb_prepass_if_pending();
        let indirect = if admit_native {
            self.prepare_handoff(&pso, [x, y, z]).inspect_err(|e| {
                self.native_checks.get_or_insert_with(Default::default).error = Some(e.clone());
            })?
        } else {
            None
        };
        self.pt_split();
        let root = self.flush_root(true)?;
        let compat_tight = admit_native
            && crate::metal::native::compat_relaxed_placements()
            && pso.is_compat_compute()
            && pso.axis.is_none()
            && indirect.is_none()
            && !self.pending_depth();
        let e = if (!admit_native || compat_tight) && self.ib_tight_active() {
            let mut scratch_uav = std::mem::take(&mut self.ib.ib_scratch_uav);
            let mut scratch_read = std::mem::take(&mut self.ib.ib_scratch_read);
            let mut scratch_op = std::mem::take(&mut self.ib.ib_scratch_op);
            let mut scratch_uav_spans = std::mem::take(&mut self.ib.ib_scratch_uav_spans);
            let mut scratch_read_spans = std::mem::take(&mut self.ib.ib_scratch_read_spans);
            let want_spans = self.opts.opt_subrange_uav_barrier;
            let opt_cache_mode = self.opts.opt_desc_table_cs_fast
                || self.opts.opt_cs_intra_barrier_exact
                || self.ps_to_cs_active()
                || self.opts.opt_cs_intra_barrier_v2
                || self.opts.opt_cs_bind_intra_safe
                || self.opts.opt_cs_fast_bind_exact
                || self.hk_v2_active();
            let want_bounded = (opt_cache_mode
                || self.opts.opt_ib_bindless_war
                || self.opts.opt_ib_exact_obl
                || self.opts.opt_subrange_uav_barrier
                || self.opts.opt_desc_table_res_exact
                || self.cs_intra_safe_active())
                && !pso.access.heap_indexed_or_unknown;
            let uav_slots = pso.access.uav_slots.as_deref();
            let read_slots = pso.access.read_slots.as_deref();
            let has_any_slots = uav_slots.is_some_and(|s| !s.is_empty())
                || read_slots.is_some_and(|s| !s.is_empty())
                || (want_bounded && !pso.access.bounded_read_slots.is_empty());
            let use_bind_cache = opt_cache_mode || self.opts.opt_cs_bind_cache;
            // Tier-1 generation check requires `bump_desc_heap_gen()` on every descriptor copy;
            // keep it gated to `opt_cs_bind_intra_safe` so default `opt_cs_bind_cache` uses
            // atomic-free Tier-2 token matching with zero global cache-line contention in
            // `CopyDescriptorsSimple`.
            let want_gen_cache = self.opts.opt_cs_bind_intra_safe;
            let (uav_exact, full_read_exact, bounded_read_exact) = if (use_bind_cache
                || has_any_slots)
                && !pso.access.heap_indexed_or_unknown
            {
                let pso_uid = pso.uid;
                let buf_gen = resource::res_buf_gen();
                let tex_gen = resource::res_tex_gen();
                let desc_gen = if want_gen_cache { descriptor::desc_heap_gen() } else { 0 };
                let root_gen = self.compute_root.bind_gen;
                let heap0_base = self.heaps[0];
                if want_gen_cache
                    && self.binds.cs_bind_cache.matches_gen(
                        pso_uid,
                        want_spans,
                        buf_gen,
                        tex_gen,
                        desc_gen,
                        root_gen,
                        heap0_base,
                    )
                {
                    scratch_uav.clear();
                    scratch_uav.extend_from_slice(&self.binds.cs_bind_cache.uavs);
                    scratch_read.clear();
                    scratch_read.extend_from_slice(&self.binds.cs_bind_cache.reads);
                    if want_spans {
                        scratch_uav_spans.clear();
                        scratch_uav_spans.extend_from_slice(&self.binds.cs_bind_cache.uav_spans);
                        scratch_read_spans.clear();
                        scratch_read_spans.extend_from_slice(&self.binds.cs_bind_cache.read_spans);
                    }
                    if self.opts.opt_cs_bind_intra_safe {
                        stats::inc(&stats::c::cs_bind_intra_safe);
                    } else if self.opts.opt_cs_fast_bind_exact {
                        stats::inc(&stats::c::cs_fast_bind_exact);
                    } else if self.opts.opt_desc_table_cs_fast {
                        stats::inc(&stats::c::desc_table_cs_fast);
                    } else if self.opts.opt_cs_intra_barrier_exact {
                        stats::inc(&stats::c::cs_intra_barrier_exact);
                    } else if self.opts.opt_cs_intra_barrier_v2 {
                        stats::inc(&stats::c::cs_intra_barrier_v2);
                    }
                    (
                        self.binds.cs_bind_cache.uav_exact,
                        self.binds.cs_bind_cache.full_read_exact,
                        self.binds.cs_bind_cache.bounded_read_exact,
                    )
                } else {
                    let plans = pso.slot_plans();
                    let need_uav_plan = uav_slots.is_some_and(|s| !s.is_empty());
                    let use_full_read_plan = read_slots.is_some_and(|s| !s.is_empty());
                    let use_bounded_read_plan =
                        read_slots.is_none() && want_bounded && !pso.access.bounded_read_slots.is_empty();
                    let read_plan = if use_full_read_plan {
                        Some(&plans.read)
                    } else if use_bounded_read_plan {
                        Some(&plans.bounded_read)
                    } else {
                        None
                    };
                    let uav_len = if need_uav_plan { plans.uav.total_tokens } else { 0 };
                    let read_len = read_plan.map_or(0, |pl| pl.total_tokens);
                    let total_len = uav_len + read_len;
                    let header_ok = self.binds.cs_bind_cache.matches_header(
                        pso_uid,
                        want_spans,
                        want_bounded,
                        buf_gen,
                        tex_gen,
                        heap0_base,
                    );
                    // Single-pass in-place match+extract on `cs_bind_cache.tokens` (zero
                    // writes on hit, zero second `heap0` read on miss).
                    let (tok_hit, in_place_ok) = if self.binds.cs_bind_cache.valid
                        && self.binds.cs_bind_cache.uav_tok_end == uav_len
                        && self.binds.cs_bind_cache.tokens.len() == total_len
                    {
                        let u_res = if need_uav_plan {
                            plans.uav.extract_and_match_full(
                                &self.compute_root,
                                self.heap0_cpu,
                                &mut self.binds.cs_bind_cache.tokens[..uav_len],
                            )
                        } else {
                            Some(true)
                        };
                        let r_res = if u_res.is_some() {
                            if let Some(pl) = read_plan {
                                pl.extract_and_match_full(
                                    &self.compute_root,
                                    self.heap0_cpu,
                                    &mut self.binds.cs_bind_cache.tokens[uav_len..],
                                )
                            } else {
                                Some(true)
                            }
                        } else {
                            None
                        };
                        (
                            header_ok && u_res == Some(true) && r_res == Some(true),
                            Some((u_res.is_some(), r_res.is_some())),
                        )
                    } else {
                        (false, None)
                    };
                    if tok_hit {
                        scratch_uav.clear();
                        scratch_uav.extend_from_slice(&self.binds.cs_bind_cache.uavs);
                        scratch_read.clear();
                        scratch_read.extend_from_slice(&self.binds.cs_bind_cache.reads);
                        if want_spans {
                            scratch_uav_spans.clear();
                            scratch_uav_spans
                                .extend_from_slice(&self.binds.cs_bind_cache.uav_spans);
                            scratch_read_spans.clear();
                            scratch_read_spans
                                .extend_from_slice(&self.binds.cs_bind_cache.read_spans);
                        }
                        if want_gen_cache {
                            self.binds.cs_bind_cache.desc_gen = desc_gen;
                            self.binds.cs_bind_cache.root_gen = root_gen;
                            self.binds.cs_bind_cache.heap0_base = heap0_base;
                        }
                        if self.opts.opt_cs_bind_intra_safe {
                            stats::inc(&stats::c::cs_bind_intra_safe);
                        } else if self.opts.opt_cs_fast_bind_exact {
                            stats::inc(&stats::c::cs_fast_bind_exact);
                        } else if self.opts.opt_desc_table_cs_fast {
                            stats::inc(&stats::c::desc_table_cs_fast);
                        } else if self.opts.opt_cs_intra_barrier_exact {
                            stats::inc(&stats::c::cs_intra_barrier_exact);
                        } else if self.opts.opt_cs_intra_barrier_v2 {
                            stats::inc(&stats::c::cs_intra_barrier_v2);
                        }
                        (
                            self.binds.cs_bind_cache.uav_exact,
                            self.binds.cs_bind_cache.full_read_exact,
                            self.binds.cs_bind_cache.bounded_read_exact,
                        )
                    } else {
                        let (mut tokens, u_ok, uav_tok_end, r_ok) =
                            if let Some((u_ok, r_ok)) = in_place_ok {
                                (
                                    std::mem::take(&mut self.binds.cs_bind_cache.tokens),
                                    u_ok,
                                    uav_len,
                                    r_ok,
                                )
                            } else {
                                let mut toks = std::mem::take(&mut self.binds.cs_bind_tokens);
                                toks.clear();
                                let u_ok = if need_uav_plan {
                                    plans.uav.extract_tokens(
                                        &self.compute_root,
                                        self.heap0_cpu,
                                        &mut toks,
                                    )
                                } else {
                                    true
                                };
                                let u_end = toks.len();
                                let r_ok = if !u_ok {
                                    false
                                } else if let Some(pl) = read_plan {
                                    pl.extract_tokens(
                                        &self.compute_root,
                                        self.heap0_cpu,
                                        &mut toks,
                                    )
                                } else {
                                    true
                                };
                                (toks, u_ok, u_end, r_ok)
                            };
                        let (ue, fre, bre, resolved_buf_gen, resolved_tex_gen, used_buf, used_tex) =
                            if has_any_slots {
                                let va_cache = &mut *self.binds.buf_va_cache;
                                let tex_cache = &mut *self.binds.tex_id_cache;
                                // Attempt lock-free resolution via `BufVaCache` + `TexIdCache`
                                // before taking the global `ResRegistry` read lock.
                                let lockfree = if u_ok && r_ok {
                                    let mut ub = false;
                                    let mut ut = false;
                                    let mut ok = true;
                                    let ue = if let Some(s) = uav_slots {
                                        if s.is_empty() {
                                            scratch_uav.clear();
                                            if want_spans {
                                                scratch_uav_spans.clear();
                                            }
                                            true
                                        } else if let Some((b, t)) =
                                            plans.uav.try_resolve_from_tokens_lockfree(
                                                buf_gen,
                                                tex_gen,
                                                va_cache,
                                                tex_cache,
                                                &tokens[..uav_tok_end],
                                                &mut scratch_uav,
                                                want_spans.then_some(&mut scratch_uav_spans),
                                            )
                                        {
                                            ub |= b;
                                            ut |= t;
                                            true
                                        } else {
                                            ok = false;
                                            false
                                        }
                                    } else {
                                        false
                                    };
                                    let (fre, bre) = if !ok {
                                        (false, false)
                                    } else if let Some(s) = read_slots {
                                        if s.is_empty() {
                                            scratch_read.clear();
                                            if want_spans {
                                                scratch_read_spans.clear();
                                            }
                                            (true, true)
                                        } else if let Some((b, t)) =
                                            plans.read.try_resolve_from_tokens_lockfree(
                                                buf_gen,
                                                tex_gen,
                                                va_cache,
                                                tex_cache,
                                                &tokens[uav_tok_end..],
                                                &mut scratch_read,
                                                want_spans.then_some(&mut scratch_read_spans),
                                            )
                                        {
                                            ub |= b;
                                            ut |= t;
                                            (true, true)
                                        } else {
                                            ok = false;
                                            (false, false)
                                        }
                                    } else if want_bounded {
                                        if pso.access.bounded_read_slots.is_empty() {
                                            scratch_read.clear();
                                            if want_spans {
                                                scratch_read_spans.clear();
                                            }
                                            (false, true)
                                        } else if let Some((b, t)) =
                                            plans.bounded_read.try_resolve_from_tokens_lockfree(
                                                buf_gen,
                                                tex_gen,
                                                va_cache,
                                                tex_cache,
                                                &tokens[uav_tok_end..],
                                                &mut scratch_read,
                                                want_spans.then_some(&mut scratch_read_spans),
                                            )
                                        {
                                            ub |= b;
                                            ut |= t;
                                            (false, true)
                                        } else {
                                            ok = false;
                                            (false, false)
                                        }
                                    } else {
                                        (false, false)
                                    };
                                    ok.then_some((ue, fre, bre, buf_gen, tex_gen, ub, ut))
                                } else {
                                    None
                                };
                                if let Some(hit) = lockfree {
                                    hit
                                } else {
                                    let compute_root = &self.compute_root;
                                    let heap0 = self.heap0_cpu;
                                    resource::with_resource_registry(|reg| {
                                        let mut ub = false;
                                        let mut ut = false;
                                        let ue = if let Some(s) = uav_slots {
                                            if s.is_empty() {
                                                scratch_uav.clear();
                                                if want_spans {
                                                    scratch_uav_spans.clear();
                                                }
                                                true
                                            } else if u_ok {
                                                if let Some((b, t)) = plans.uav.resolve_from_tokens_ex(
                                                    reg,
                                                    va_cache,
                                                    tex_cache,
                                                    &tokens[..uav_tok_end],
                                                    &mut scratch_uav,
                                                    want_spans.then_some(&mut scratch_uav_spans),
                                                ) {
                                                    ub |= b;
                                                    ut |= t;
                                                    true
                                                } else {
                                                    ub = true;
                                                    ut = true;
                                                    false
                                                }
                                            } else {
                                                ub = true;
                                                ut = true;
                                                Self::resolve_slots_with_reg(
                                                    reg,
                                                    va_cache,
                                                    tex_cache,
                                                    s,
                                                    compute_root,
                                                    heap0,
                                                    &mut scratch_uav,
                                                    want_spans.then_some(&mut scratch_uav_spans),
                                                )
                                            }
                                        } else {
                                            false
                                        };
                                        let mut resolve_reads =
                                            |s: &[ComputeBind],
                                             plan: &crate::metal::pipeline::SlotPlan,
                                             out: &mut Vec<usize>,
                                             sp: Option<&mut Vec<crate::metal::resource::SubRange>>|
                                             -> bool {
                                                if s.is_empty() {
                                                    out.clear();
                                                    if let Some(sp) = sp {
                                                        sp.clear();
                                                    }
                                                    true
                                                } else if r_ok {
                                                    if let Some((b, t)) = plan.resolve_from_tokens_ex(
                                                        reg,
                                                        va_cache,
                                                        tex_cache,
                                                        &tokens[uav_tok_end..],
                                                        out,
                                                        sp,
                                                    ) {
                                                        ub |= b;
                                                        ut |= t;
                                                        true
                                                    } else {
                                                        ub = true;
                                                        ut = true;
                                                        false
                                                    }
                                                } else {
                                                    ub = true;
                                                    ut = true;
                                                    Self::resolve_slots_with_reg(
                                                        reg,
                                                        va_cache,
                                                        tex_cache,
                                                        s,
                                                        compute_root,
                                                        heap0,
                                                        out,
                                                        sp,
                                                    )
                                                }
                                            };
                                        let fre = read_slots.is_some_and(|s| {
                                            resolve_reads(
                                                s,
                                                &plans.read,
                                                &mut scratch_read,
                                                want_spans.then_some(&mut scratch_read_spans),
                                            )
                                        });
                                        let bre = if fre {
                                            true
                                        } else if want_bounded {
                                            resolve_reads(
                                                &pso.access.bounded_read_slots,
                                                &plans.bounded_read,
                                                &mut scratch_read,
                                                want_spans.then_some(&mut scratch_read_spans),
                                            )
                                        } else {
                                            false
                                        };
                                        (
                                            ue,
                                            fre,
                                            bre,
                                            resource::res_buf_gen(),
                                            resource::res_tex_gen(),
                                            ub,
                                            ut,
                                        )
                                    })
                                }
                            } else {
                                let ue = uav_slots.is_some();
                                if ue {
                                    scratch_uav.clear();
                                    if want_spans {
                                        scratch_uav_spans.clear();
                                    }
                                }
                                let fre = read_slots.is_some();
                                if fre || want_bounded {
                                    scratch_read.clear();
                                    if want_spans {
                                        scratch_read_spans.clear();
                                    }
                                }
                                (ue, fre, fre || want_bounded, buf_gen, tex_gen, false, false)
                            };
                        if self.cs_intra_safe_active() && (ue || fre || bre) {
                            self.bump_cs_intra_stat();
                        }
                        if r_ok {
                            self.binds.cs_bind_cache.store(
                                pso_uid,
                                want_spans,
                                want_bounded,
                                resolved_buf_gen,
                                resolved_tex_gen,
                                used_buf,
                                used_tex,
                                desc_gen,
                                root_gen,
                                heap0_base,
                                uav_tok_end,
                                &mut tokens,
                                ue,
                                fre,
                                bre,
                                &scratch_uav,
                                &scratch_read,
                                &scratch_uav_spans,
                                &scratch_read_spans,
                            );
                        } else {
                            self.binds.cs_bind_cache.valid = false;
                        }
                        self.binds.cs_bind_tokens = tokens;
                        (ue, fre, bre)
                    }
                }
            } else {
                let need_reg = uav_slots.is_some_and(|s| !s.is_empty())
                    || read_slots.is_some_and(|s| !s.is_empty())
                    || (want_bounded && !pso.access.bounded_read_slots.is_empty());
                if need_reg {
                    let va_cache = &mut *self.binds.buf_va_cache;
                    let tex_cache = &mut *self.binds.tex_id_cache;
                    let compute_root = &self.compute_root;
                    let heap0 = self.heap0_cpu;
                    resource::with_resource_registry(|reg| {
                        let ue = uav_slots.is_some_and(|s| {
                            Self::resolve_slots_with_reg(
                                reg,
                                va_cache,
                                tex_cache,
                                s,
                                compute_root,
                                heap0,
                                &mut scratch_uav,
                                want_spans.then_some(&mut scratch_uav_spans),
                            )
                        });
                        let fre = read_slots.is_some_and(|s| {
                            Self::resolve_slots_with_reg(
                                reg,
                                va_cache,
                                tex_cache,
                                s,
                                compute_root,
                                heap0,
                                &mut scratch_read,
                                want_spans.then_some(&mut scratch_read_spans),
                            )
                        });
                        let bre = if fre {
                            true
                        } else if want_bounded {
                            Self::resolve_slots_with_reg(
                                reg,
                                va_cache,
                                tex_cache,
                                &pso.access.bounded_read_slots,
                                compute_root,
                                heap0,
                                &mut scratch_read,
                                want_spans.then_some(&mut scratch_read_spans),
                            )
                        } else {
                            false
                        };
                        (ue, fre, bre)
                    })
                } else {
                    let ue = if uav_slots.is_some() {
                        scratch_uav.clear();
                        if want_spans {
                            scratch_uav_spans.clear();
                        }
                        true
                    } else {
                        false
                    };
                    let fre = if read_slots.is_some() {
                        scratch_read.clear();
                        if want_spans {
                            scratch_read_spans.clear();
                        }
                        true
                    } else {
                        false
                    };
                    let bre = if fre {
                        true
                    } else if want_bounded {
                        scratch_read.clear();
                        if want_spans {
                            scratch_read_spans.clear();
                        }
                        true
                    } else {
                        false
                    };
                    (ue, fre, bre)
                }
            };
            let msc_class = self.msc_class_active();
            if msc_class && pso.access.msc_refined {
                stats::inc(&stats::c::msc_access_exact);
            }
            if !self.bar.clear_tex_cs.is_empty() {
                if (self.opts.opt_stagesync_barrier_v2 || msc_class) && !pso.access.touches_textures
                {
                    stats::inc(&stats::c::clear_tex_cs_keep);
                } else {
                    let exact_tex = full_read_exact
                        || (bounded_read_exact
                            && !pso.access.heap_indexed_or_unknown
                            && (pso.access.unbounded_srv_classes & READS_TEX) == 0);
                    if !exact_tex || !uav_exact {
                        self.flush_clear_tex_cs_all();
                    } else {
                        let mut hit = false;
                        self.bar.clear_tex_cs.retain(|r| {
                            if scratch_read.contains(r) || scratch_uav.contains(r) {
                                hit = true;
                                false
                            } else {
                                true
                            }
                        });
                        if hit {
                            self.add_pend(MTLStages::Fragment, MTLStages::Dispatch);
                        }
                    }
                }
            }
            let war_read_exact =
                full_read_exact || (self.opts.opt_ib_bindless_war && bounded_read_exact);
            let op_exact = uav_exact && full_read_exact;
            if op_exact {
                scratch_op.clear();
                scratch_op.extend_from_slice(&scratch_uav);
                for &r in &scratch_read {
                    if !scratch_op.contains(&r) {
                        scratch_op.push(r);
                    }
                }
            }
            let use_exact_cs_ro = self.opts.opt_cs_mid_qb_exact_v2
                || self.opts.opt_sm66_cs_stage_exact
                || self.hk_v2_active();
            if self.opts.opt_sm66_cs_stage_exact
                && (pso.access.msc_refined
                    || pso.access.msc_exact_classes != pso.access.read_classes)
            {
                stats::inc(&stats::c::sm66_cs_exact);
            }
            let exact_read_only_classes = if use_exact_cs_ro {
                pso.access.msc_exact_classes
            } else {
                pso.access.read_classes
            };
            let read_classes = if use_exact_cs_ro {
                pso.access.uav_classes | exact_read_only_classes
            } else {
                pso.access.read_classes
            };
            let uav_srv_classes = if (self.opts.opt_ib_uav0_unbounded_exact
                || self.opts.opt_cs_intra_barrier_exact
                || self.opts.opt_cs_intra_barrier_v2
                || self.cs_intra_safe_active()
                || self.hk_v2_active())
                && use_exact_cs_ro
            {
                let n = pso.access.uav_classes
                    | (pso.access.uav_srv_classes
                        & (pso.access.uav_classes | exact_read_only_classes));
                if n != pso.access.uav_srv_classes {
                    if self.cs_intra_safe_active() {
                        self.bump_cs_intra_stat();
                    } else if self.hk_v2_active() {
                        self.bump_hk_stat();
                    } else if self.opts.opt_ib_uav0_unbounded_exact {
                        stats::inc(&stats::c::ib_uav0_exact);
                    } else if self.opts.opt_cs_intra_barrier_exact {
                        stats::inc(&stats::c::cs_intra_barrier_exact);
                    } else {
                        stats::inc(&stats::c::cs_intra_barrier_v2);
                    }
                }
                n
            } else {
                pso.access.uav_srv_classes
            };
            let hk = if self.hk_any_active() {
                self.rp_sync.cs_hk_profile
            } else {
                HandleKindProfile::OPAQUE
            };
            let exact = (self.opts.opt_ib_exact_obl
                || self.opts.opt_subrange_uav_barrier
                || self.opts.opt_desc_table_res_exact
                || self.opts.opt_desc_table_cs_fast
                || self.opts.opt_cs_intra_barrier_exact
                || self.opts.opt_cs_intra_barrier_v2
                || self.cs_intra_safe_active()
                || self.ps_to_cs_active()
                || self.opts.opt_cs_mid_qb_touch_defer
                || self.opts.opt_cs_mid_qb_exact_v2
                || self.opts.opt_cs_mid_qb_defer_v3
                || self.opts.opt_cs_mid_qb_unpoison_v4
                || self.opts.opt_cs_mid_qb_res_defer_v5
                || self.hk_any_active()
                || msc_class)
                .then_some(DispatchExact {
                    uav_exact,
                    full_read_exact,
                    bounded_read_exact,
                    touches_textures: pso.access.touches_textures,
                    unbounded_srv_classes: if use_exact_cs_ro {
                        pso.access.unbounded_srv_classes & exact_read_only_classes
                    } else {
                        pso.access.unbounded_srv_classes
                    },
                    uav_classes: pso.access.uav_classes,
                    read_classes,
                    exact_read_only_classes,
                    uav_srv_classes,
                    hk,
                    uavs: scratch_uav.as_slice(),
                    bounded_reads: scratch_read.as_slice(),
                    uav_spans: (want_spans && uav_exact).then_some(scratch_uav_spans.as_slice()),
                    bounded_read_spans: (want_spans && bounded_read_exact)
                        .then_some(scratch_read_spans.as_slice()),
                });
            let enc = self.compute_op_tight_exact(
                MTLStages::Dispatch,
                uav_exact.then_some(scratch_uav.as_slice()),
                war_read_exact.then_some(scratch_read.as_slice()),
                op_exact.then_some(scratch_op.as_slice()),
                exact,
            );
            if crate::metal::hazard_audit::is_capturing() {
                crate::metal::hazard_audit::on_compute_dispatch(
                    self as *const Self as usize,
                    pso.shader.key as u64,
                    &pso.shader.function_name,
                    uav_exact.then_some(scratch_uav.as_slice()),
                    (full_read_exact || bounded_read_exact).then_some(scratch_read.as_slice()),
                    pso.access.uav_classes,
                    pso.access.read_classes,
                    self.opts.opt_cs_implicit_uav_barrier,
                );
            }
            self.ib.ib_scratch_uav = scratch_uav;
            self.ib.ib_scratch_read = scratch_read;
            self.ib.ib_scratch_op = scratch_op;
            self.ib.ib_scratch_uav_spans = scratch_uav_spans;
            self.ib.ib_scratch_read_spans = scratch_read_spans;
            enc.ok_or("compute encoder")?
        } else {
            let enc = self.compute().ok_or("compute encoder")?;
            if crate::metal::hazard_audit::is_capturing() {
                crate::metal::hazard_audit::on_compute_dispatch(
                    self as *const Self as usize,
                    pso.shader.key as u64,
                    &pso.shader.function_name,
                    None,
                    None,
                    pso.access.uav_classes,
                    pso.access.read_classes,
                    self.opts.opt_cs_implicit_uav_barrier,
                );
            }
            enc
        };
        // Keep the original root, barriers and indirect state intact. Switch both the
        // PSO and slot 2 only after every live guard succeeds. The table address cache
        // sees the actual upload, so a subsequent compatible bind restores slot 2.
        let linear = pso.linear_trial().and_then(|trial| {
            trial.direct(self.ring.as_deref()?, &self.compute_root, self.heaps)
        });
        let mut active_spec_flags = 0u32;
        if let Some((candidate, address)) = linear {
            e.setComputePipelineState(&candidate.pso);
            self.compute_pso_bound = false;
            self.compute_pso_tbuf_gen = None;
            self.pt_record_work(candidate.contributor, candidate.shader_key as u64, 0, 1, 0);
            self.bind_table(address);
        } else {
            let mut spec_flags = if indirect.is_none() && native && pso.has_native_spec() {
                if pso.is_compat_compute() {
                    // Static `PF_SPEC_COMPAT_BAKED` bits are baked into the MSL at
                    // Tier-1 compile time; skip the per-dispatch `LIVE` lock read.
                    if admit_native { 0 } else { pso.direct_wrapper_flags() }
                } else {
                    let mut f = crate::metal::native::live_flags(
                        &pso.rs,
                        &self.compute_root,
                        self.heaps,
                        &pso.shader,
                    );
                    if !admit_native {
                        f |= pso.direct_wrapper_flags();
                    }
                    f
                }
            } else {
                0
            };
            if indirect.is_none()
                && native
                && pso.tg_coalesce() != dxil_metal::native_dxil::TgCoalesce::None
                && crate::metal::native::spec::tg_coalesce_enabled()
                && crate::metal::native::spec::choose_coalesced_tg(
                    pso.tg_coalesce(),
                    pso.threadgroup,
                    [x, y, z],
                    1024,
                )
                .is_some()
            {
                spec_flags |= dxil_metal::native_dxil::PF_SPEC_COALESCE_TG;
            }
            active_spec_flags = spec_flags;
            if spec_flags != 0 {
                let tag = (1u64 << 63) | u64::from(spec_flags);
                if !self.compute_pso_bound || self.compute_pso_tbuf_gen != Some(tag) {
                    let mtl_pso = pso.specialize_flags(spec_flags)?;
                    e.setComputePipelineState(&mtl_pso);
                    self.compute_pso_bound = true;
                    self.compute_pso_tbuf_gen = Some(tag);
                }
            } else if !self.compute_pso_bound
                || pso.needs_tbuf_respec()
                || self.compute_pso_tbuf_gen != Some(pso.tbuf_spec_gen())
            {
                let (mtl_pso, gen) = pso.active_pso_with_gen()?;
                e.setComputePipelineState(&mtl_pso);
                self.compute_pso_bound = true;
                self.compute_pso_tbuf_gen = Some(gen);
            }
            self.pt_record_work(pso.active_contrib_id(), pso.shader.key as u64, 0, 1, 0);
            let bound = if admit_native { self.native_dispatch_root(root, false)? } else { root };
            self.bind_table(bound);
        }
        let tg = pso.threadgroup;
        #[cfg(target_os = "macos")]
        let capture = if crate::metal::dispatch_snapshot::armed() {
            crate::metal::dispatch_snapshot::begin(
                &self.cb,
                &e,
                &pso,
                self.compute_pso_tbuf_gen,
                &self.compute_root,
                root,
                self.ring.as_deref(),
                self.heaps,
                [x, y, z],
            )
        } else {
            None
        };
        let threads = MTLSize { width: tg[0] as usize, height: tg[1] as usize, depth: tg[2] as usize };
        if let Some(address) = indirect {
            unsafe { e.dispatchThreadgroupsWithIndirectBuffer_threadsPerThreadgroup(address, threads) };
        } else if (active_spec_flags & dxil_metal::native_dxil::PF_SPEC_COALESCE_TG) != 0 {
            let max_tg = pso.specialized_max_tg(active_spec_flags);
            if let Some(c) = crate::metal::native::spec::choose_coalesced_tg(
                pso.tg_coalesce(),
                tg,
                [x, y, z],
                max_tg,
            ) {
                let g = MTLSize { width: c.grid[0] as usize, height: c.grid[1] as usize, depth: c.grid[2] as usize };
                let p = MTLSize { width: c.phys_tg[0] as usize, height: c.phys_tg[1] as usize, depth: c.phys_tg[2] as usize };
                if c.exact_groups {
                    e.dispatchThreadgroups_threadsPerThreadgroup(g, p);
                } else {
                    e.dispatchThreads_threadsPerThreadgroup(g, p);
                }
            } else {
                e.dispatchThreadgroups_threadsPerThreadgroup(
                    MTLSize { width: x as usize, height: y as usize, depth: z as usize },
                    threads,
                );
            }
        } else {
            e.dispatchThreadgroups_threadsPerThreadgroup(
                MTLSize { width: x as usize, height: y as usize, depth: z as usize },
                threads,
            );
        }
        if admit_native && linear.is_none() {
            self.native_checks.as_mut().unwrap().finish_direct();
        }
        #[cfg(target_os = "macos")]
        if let Some(capture) = capture {
            capture.finish_encoding(&e);
        }
        self.note_stage_ran(MTLStages::Dispatch);
        self.note_pipeline_stats_compute(x, y, z, tg);
        Ok(())
    }
}
