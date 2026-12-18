use super::{opts, state::GFX_DIRTY_ALL, view_flags, CommandList, GfxState, TargetView};
use crate::metal::{
    indirect::{IndirectLayout, RootPatch, Work, MAX_PATCHES},
    native::{self, BufferAddress, Input, RecordedResource, Step},
    pipeline::NativeDepth,
    resource::Resource,
};
use dxil_metal::{CompiledShader, RootSignature};
use objc2_metal::{MTLPixelFormat, MTLStages};
use std::ops::Range;

fn read_only_dsv(
    gfx: &GfxState,
    r: &Resource,
    v: &TargetView,
    transient: bool,
) -> Result<bool, String> {
    let Some((state, format, samples)) = gfx.depth_binding(None) else {
        return Ok(false);
    };
    let depth_flag = v.flags & view_flags::DSV_READ_ONLY_DEPTH != 0;
    let stencil_flag = v.flags & view_flags::DSV_READ_ONLY_STENCIL != 0;
    // The encoder installs the pipeline's effective state unchanged.
    // A flag alone cannot suppress a write still enabled in that state.
    if let NativeDepth::Writes { depth, stencil } = state {
        if depth_flag && depth {
            return Err("native read-only depth view conflicts with enabled depth writes".into());
        }
        if stencil_flag && stencil {
            return Err("native read-only stencil view conflicts with enabled stencil writes".into());
        }
    }
    if !v.matches_depth(r, format, samples) {
        return Ok(false);
    }
    // D3D12_RESOURCE_STATE_DEPTH_READ also permits simultaneous shader
    // reads when the PSO disables depth writes. Prove that case only for
    // a real attachment with stencil disabled. Track combined storage as
    // one alias, so a writer on either plane conflicts with either SRV.
    // A memoryless substitute retains the DSV's binding restrictions.
    let test_only = !transient
        && v.flags & view_flags::D3D11_DSV == 0
        && matches!(state, NativeDepth::TestOnly | NativeDepth::Unused)
        && matches!(r.desc.Format, 19 | 39 | 53)
        && samples == 1;
    let flagged = depth_flag && (r.mtl_format != MTLPixelFormat::Depth32Float_Stencil8 || stencil_flag);
    Ok(flagged || test_only)
}

fn graphics_inputs(
    out: &mut Vec<Input>,
    gfx: &GfxState,
    rtvs: &[TargetView],
    indexed: bool,
) -> Result<Range<usize>, String> {
    // SAFETY: The bound resources are live while the draw is recorded.
    // Use the same attachment choice as the Metal pass, including for ICB.
    let transient = unsafe { gfx.transient_dsv(None)? }.is_some();
    let start = out.len();
    for (slot, v) in rtvs
        .iter()
        .enumerate()
        .chain(gfx.dsv.iter().map(|v| (8, v)))
    {
        if v.resource != 0 {
            // SAFETY: Same lifetime contract as draw_encoder_for_pipeline.
            // Capture the exact registration now, never a movable Resource address.
            let r = unsafe { &*(v.resource as *const Resource) };
            let read_only = slot == 8 && read_only_dsv(gfx, r, v, transient)?;
            out.push(Input::attachment(
                r,
                v,
                slot as u8,
                read_only,
                slot == 8 && transient,
            )?);
        }
    }
    let attachments = start..out.len();
    let mut mask = gfx.pso.as_ref().map_or(0, |p| p.vertex_slots);
    while mask != 0 {
        let (va, bytes, _) = gfx.vbs[mask.trailing_zeros() as usize];
        out.push(Input::buffer("vertex buffer", va, bytes.into()));
        mask &= mask - 1;
    }
    if indexed {
        let (va, bytes, _) = gfx.ib.ok_or("native indexed draw needs an index buffer")?;
        out.push(Input::buffer("index buffer", va, bytes.into()));
    }
    Ok(attachments)
}

impl CommandList {
    pub(super) fn opaque_depth_work(&mut self) {
        // Opaque work can be recorded before the overlapping placements
        // even exist. Keep its admission visible on the strict path.
        if native::Plan::tracks_depth_history() {
            self.native_checks.get_or_insert_with(Default::default);
        }
        if let Some(plan) = &mut self.native_checks {
            plan.opaque_depth_work();
        }
    }

    /// Record even when the heap currently has no overlapping owner. A
    /// second placement can be created after Close and used in another list.
    #[inline]
    pub(in crate::metal) fn placed_access(&mut self, r: &Resource) {
        if r.placed_in.is_some()
            && r.native.is_some()
            && !native::compat_relaxed_placements()
        {
            self.native_checks
                .get_or_insert_with(Default::default)
                .steps
                .push(Step::Access(RecordedResource::capture(r)));
        }
    }

    #[inline]
    pub(super) fn pending_depth(&self) -> bool {
        self.native_checks.as_ref().is_some_and(|p| p.pending_depth())
    }

    #[inline]
    fn native_graphics(&self) -> bool {
        self.gfx.pso.as_ref().is_some_and(|p| p.is_native())
    }

    #[inline]
    fn graphics_admission_probe(
        &self,
    ) -> (bool, Option<std::sync::Arc<std::sync::atomic::AtomicU8>>) {
        self.gfx
            .pso
            .as_ref()
            .map_or((false, None), |p| p.admission_probe())
    }

    #[inline]
    pub(super) fn admits_native_graphics(&self) -> bool {
        self.gfx.pso.as_ref().is_some_and(|p| p.admits_native())
    }

    /// The IA validators are specific to ordinary draws. Descriptor admission
    /// covers the full group, including object/mesh emulation of VS + GS.
    #[inline]
    pub(super) fn record_native_graphics(
        &mut self,
        indexed: bool,
        patches: &[RootPatch],
    ) -> Result<(), String> {
        self.finish_native_reads();
        if !self.native_graphics() {
            self.opaque_depth_work();
            return Ok(());
        }
        self.record_graphics_group(indexed, patches, false)?;
        Ok(())
    }

    fn record_graphics_group(
        &mut self,
        indexed: bool,
        patches: &[RootPatch],
        direct: bool,
    ) -> Result<Range<usize>, String> {
        let p = self.gfx.pso.as_ref().unwrap().clone();
        // The hull artifact includes independent accesses from the patch
        // function. A GS following DS lives inside tess_emu.
        let tess = p.tess_emu.as_ref();
        let stages = std::iter::once(p.vs.as_ref())
            .chain(tess.map(|t| t.hs.as_ref()))
            .chain(tess.map(|t| t.ds.as_ref()))
            .chain(tess.and_then(|t| t.gs.as_deref()))
            .chain(p.gs_emu.as_ref().map(|g| g.gs.as_ref()))
            .chain(p.ps.as_deref());
        self.record_group(
            native::GroupKind::Graphics { indexed, view_lod: p.view_lod },
            &p.rs,
            stages,
            patches,
            direct,
            false,
        )
    }

    // Only ordinary direct draws bind the optional private resource heap.
    // ROV fragments have a separate argument table. Indirect work can patch
    // arguments and has its own validation and binding path.
    #[inline]
    pub(super) fn record_native_direct(
        &mut self,
        indexed: bool,
    ) -> Result<(Option<u64>, Range<usize>, Option<usize>), String> {
        let native = self.native_graphics();
        // While a placed depth clear is deferred, keep native draws tracked so
        // they do not trigger `opaque_depth_work()` before the deferred clear.
        let (admit_native, admission_probe) = if native && self.pending_depth() {
            (true, None)
        } else {
            self.graphics_admission_probe()
        };
        if !admit_native {
            if !native || self.native_checks.is_some() {
                self.opaque_depth_work();
            }
            if !self.rp_sync.native_attachments.is_empty() || self.rp_sync.native_shared {
                self.finish_native_reads();
            }
            return Ok((None, 0..0, None));
        }
        let start = self.native_checks.as_ref().map_or(0, |p| p.checks.len());
        let attachments = self.record_graphics_group(indexed, &[], true)?;
        if let Some(probe) = admission_probe {
            if let Some(plan) = self.native_checks.as_mut() {
                plan.set_admission_probe(probe);
            }
        }
        if self.gfx.pso.as_ref().is_some_and(|p| p.ps_uses_rov) {
            return Ok((None, attachments, None));
        }
        let plan = self.native_checks.as_mut().unwrap();
        let heap = plan.line_heap(start)?;
        let reader = plan.fragment_candidate(start, self.gfx.pso.as_ref().unwrap());
        Ok((heap, attachments, reader))
    }

    /// Only consecutive ordinary draws may share the native dependency.
    /// Before unrelated draw work (including deferred ICB segments), close
    /// any shared pass so its producer barrier covers all the earlier reads.
    pub(super) fn finish_native_reads(&mut self) {
        self.rp_sync.native_attachments = 0..0;
        if self.rp_sync.native_shared {
            self.end_encoder();
        }
    }

    /// Each admitted draw excludes its own writable attachments from every
    /// ordinary and guarded read, including overlapping placements. Matching
    /// the exact same attachments and access modes extends that exclusion to
    /// the entire pass. Private GPU fault records are distinct per draw.
    fn can_share_native_wait(&self, attachments: Range<usize>) -> bool {
        let previous = self.rp_sync.native_attachments.clone();
        if previous.is_empty()
            || previous.len() != attachments.len()
            || !self.gfx.draw_pass
            || !self.gfx.targets_clean
            || self.gfx.pass_uav_hazard
            || self.bar.needs_barrier
            || self.bar.enc_sync_after != MTLStages::All
            || self.bar.enc_sync_before != MTLStages::All
            || !self.clears.pending_clears.is_empty()
            || !self.icb.icb_segs.is_empty()
            || self.occlusion.is_some()
            || self.enc_vis_buf.is_some()
            || self.enc_ts_count != 0
            || !self.batch_targets_compatible()
        {
            return false;
        }
        let inputs = &self.native_checks.as_ref().unwrap().inputs;
        inputs[previous]
            .iter()
            .zip(&inputs[attachments])
            .all(|(a, b)| a.same_attachment(b))
    }

    /// The expander can read all max_count records even when the GPU count
    /// disables some work. Prove source extents without reading GPU contents.
    /// Return true for native compute to disable early exact binding scans.
    pub(super) fn record_native_indirect(
        &mut self,
        l: &IndirectLayout,
        max_count: u32,
        args: BufferAddress,
        count: Option<BufferAddress>,
    ) -> Result<bool, String> {
        let (compute, admission_probe) = match l.work {
            Work::Dispatch => {
                let Some(p) = self
                    .compute_pso
                    .as_ref()
                    .filter(|p| p.shader.producer.is_native())
                else {
                    self.opaque_depth_work();
                    return Ok(false);
                };
                // Keep compute pipelines with `PFMips`/`PFInactive` wrappers on
                // indirect admission because indirect encoding does not re-bind
                // the direct-root specialized variant.
                let (admit, probe) = if p.direct_wrapper_flags() == 0 && !self.pending_depth() {
                    p.admission_probe()
                } else {
                    (true, None)
                };
                if !admit {
                    if self.native_checks.is_some() {
                        self.opaque_depth_work();
                    }
                    return Ok(false);
                }
                (true, if l.patches.is_empty() { probe } else { None })
            }
            Work::Draw | Work::DrawIndexed => {
                if !self.native_graphics() {
                    self.opaque_depth_work();
                    return Ok(false);
                }
                let (admit, probe) = if self.pending_depth() {
                    (true, None)
                } else {
                    self.graphics_admission_probe()
                };
                if !admit {
                    if self.native_checks.is_some() {
                        self.opaque_depth_work();
                    }
                    self.finish_native_reads();
                    return Ok(false);
                }
                (false, if l.patches.is_empty() { probe } else { None })
            }
            Work::DispatchMesh => {
                let Some(p) = self
                    .gfx
                    .mesh
                    .as_ref()
                    .filter(|p| p.mesh.producer.is_native())
                else {
                    self.opaque_depth_work();
                    return Ok(false);
                };
                let (admit, probe) = if self.pending_depth() {
                    (true, None)
                } else {
                    p.admission_probe()
                };
                if !admit {
                    if self.native_checks.is_some() {
                        self.opaque_depth_work();
                    }
                    return Ok(false);
                }
                (false, if l.patches.is_empty() { probe } else { None })
            }
        };
        let end = l
            .work_offset
            .checked_add(l.work.size())
            .ok_or("native indirect work offset overflow")?;
        if end > l.stride
            || l.stride % 4 != 0
            || l.work_offset % 4 != 0
            || args.va() % 4 != 0
            || count.is_some_and(|v| v.va() % 4 != 0)
            || self.predication.is_some_and(|p| p.gpu_va % 8 != 0)
            || l.patches.len() > MAX_PATCHES
        {
            return Err("invalid native indirect extent, alignment or patch count".into());
        }
        for patch in &l.patches {
            let valid = match patch.src {
                Some(off) => {
                    off % 4 == 0
                        && patch
                            .dwords
                            .checked_mul(4)
                            .and_then(|n| off.checked_add(n))
                            .is_some_and(|n| n <= l.work_offset)
                }
                None => patch.dwords == 1,
            };
            if !valid {
                return Err("native indirect patch source outside the command".into());
            }
        }
        if compute {
            let p = self.compute_pso.clone().unwrap();
            self.record_native_bindings(
                native::GroupKind::IndirectCompute,
                &p.rs,
                [p.shader.as_ref()],
                &l.patches,
            )?;
            self.record_dispatch_uses(&p, None)?;
        } else if l.work == Work::DispatchMesh {
            self.record_native_mesh(&l.patches, false)?;
        } else {
            self.record_native_graphics(l.work == Work::DrawIndexed, &l.patches)?;
        }
        let bytes = u64::from(max_count - 1) * u64::from(l.stride) + u64::from(end);
        let uploaded = matches!(args, BufferAddress::Volatile(_))
            && self.predication.is_some()
            && self
                .ring
                .as_ref()
                .is_some_and(|r| r.lock().unwrap().contains_upload(args.va(), bytes));
        let plan = self.native_checks.as_mut().unwrap();
        if !uploaded {
            plan.inputs
                .push(Input::buffer("indirect arguments", args, bytes));
        }
        if let Some(v) = count {
            plan.inputs.push(Input::buffer("indirect count", v, 4));
        }
        let Some(Step::Group(group)) = plan.steps.last_mut() else {
            return Err("missing native indirect operation".into());
        };
        group.input_end = plan.inputs.len();
        if let Some(probe) = admission_probe {
            plan.set_admission_probe(probe);
        }
        Ok(compute)
    }

    /// Call once for the entire native stage group before encoding its work.
    /// Snapshot immutable root arguments only. A closed list may see new
    /// table contents each time the caller attempts submission.
    pub(in crate::metal) fn record_native_bindings<'a>(
        &mut self,
        kind: native::GroupKind,
        rs: &RootSignature,
        shaders: impl IntoIterator<Item = &'a CompiledShader>,
        patches: &[RootPatch],
    ) -> Result<(), String> {
        self.record_group(kind, rs, shaders, patches, false, false)?;
        Ok(())
    }

    pub(super) fn record_native_compute_bindings<'a>(
        &mut self,
        rs: &RootSignature,
        shader: &'a CompiledShader,
        compat_projection_only: bool,
    ) -> Result<(), String> {
        self.record_group(
            native::GroupKind::Compute,
            rs,
            [shader],
            &[],
            false,
            compat_projection_only,
        )?;
        Ok(())
    }

    fn record_group<'a>(
        &mut self,
        kind: native::GroupKind,
        rs: &RootSignature,
        shaders: impl IntoIterator<Item = &'a CompiledShader>,
        patches: &[RootPatch],
        direct: bool,
        compat_projection_only: bool,
    ) -> Result<Range<usize>, String> {
        if !self.open {
            return Err("native work requires an open command list".into());
        }
        let (root, targets) = match kind {
            native::GroupKind::Graphics { indexed, .. } => {
                (&self.gfx_root, Some((indexed, self.effective_rtvs())))
            }
            native::GroupKind::Compute | native::GroupKind::IndirectCompute | native::GroupKind::OtherCompute => {
                (&self.compute_root, None)
            }
        };
        let target = targets.as_ref().filter(|_| direct)
            .and_then(|(_, (rtvs, count))| self.copy_target(&rtvs[..*count]));
        let plan = self.native_checks.get_or_insert_with(|| {
            let mut p = native::Plan::default();
            p.checks.reserve(64);
            p.steps.reserve(16);
            Box::new(p)
        });
        let checks = &mut plan.checks;
        let start = checks.len();
        if let Err(e) = native::record_with(
            checks,
            root,
            self.native_heaps.0,
            rs,
            shaders,
            patches,
            compat_projection_only,
        ) {
            checks.truncate(start);
            return Err(e);
        }
        let mut group = native::Group {
            direct: false,
            fragment_reader: false,
            handoff: None,
            plain_indirect: false,
            tiles: None,
            empty: None,
            end: checks.len(),
            input_end: 0,
            kind,
            tables: None,
            line_heap: None,
            projection: None,
            inactive: None,
            indexed: None,
            draw: None,
            admission_probe: None,
        };
        let mut image = None;
        let mut copy = None;
        let mut attachments = 0..0;
        if let Some((indexed, (rtvs, count))) = targets {
            image = match native::record_draw(
                &mut plan.roots,
                &mut group,
                &checks[start..],
                root.argument_image(),
            ) {
                Ok(address) => address,
                Err(e) => {
                    checks.truncate(start);
                    return Err(e);
                }
            };
            let old = plan.inputs.len();
            attachments = match graphics_inputs(&mut plan.inputs, &self.gfx, &rtvs[..count], indexed) {
                Ok(range) => range,
                Err(e) => {
                    plan.roots.discard(&group);
                    plan.inputs.truncate(old);
                    checks.truncate(start);
                    return Err(e);
                }
            };
            if let (Some(v), Some(tables), Some(p)) =
                (target, &mut group.tables, self.gfx.pso.as_deref())
            {
                // SAFETY: The same attachment just passed graphics_inputs.
                let r = unsafe { &*(v.resource as *const Resource) };
                copy = native::draw_copy::prepare(
                    &mut plan.copy_images, tables, &checks[start..], p, r, self.native_view_chunks,
                );
            }
        }
        if let Some(p) = self.predication {
            let address = self.named_predicate.unwrap_or_else(|| p.gpu_va.into());
            plan.inputs
                .push(Input::buffer("indirect predicate", address, 8));
        }
        // Even with no shader descriptors an attachment, IA or indirect
        // operand may use placed storage. The caller adds any indirect inputs.
        group.input_end = plan.inputs.len();
        plan.steps.push(Step::Group(group));
        let checked = checks.len() != start;
        let eligible = direct
            && copy.is_none()
            && checked
            && !attachments.is_empty()
            && checks[start..].iter().all(|c| c.read_only_draw())
            && self.gfx.pso.as_ref().is_some_and(|p|
                !p.ps_uses_rov && p.ordered_route.is_none() && p.sample_count == 1)
            && !opts::legacy_barriers()
            && opts::barrier_masks()
            && !crate::metal::passtiming::split()
            && !crate::metal::gpunan::is_capturing();
        if direct && self.predication.is_none()
            && self.gfx.depth_binding(None).is_some_and(|(state, format, samples)|
                state == NativeDepth::TestOnly && format == 20 && samples == 1)
            && self.gfx.dsv.is_some_and(|v| v.flags == view_flags::IS_DSV
                && v.mip == 0 && v.plane == 0 && v.first_slice == 0 && v.slices == 1)
        {
            plan.depth_tests(attachments.clone());
        }
        if !eligible {
            attachments = 0..0;
        }
        if let Some((src, image)) = copy {
            if let Err(e) = self.copy_draw_input(&src, &image.texture) {
                self.native_checks.as_mut().unwrap().error.get_or_insert_with(|| e.clone());
                return Err(e);
            }
        } else if eligible && self.can_share_native_wait(attachments.clone()) {
            // Metal orders attachment updates per fragment. The opening
            // All -> All wait covers all other inputs, even replacements
            // made after Close. Keep all per-draw roots and admission steps.
            self.rp_sync.native_shared = true;
            // Preserve the state a fresh encoder would bind, even when
            // callers changed public graphics fields without a setter.
            self.rp_sync.enc_render_cache.reset();
            self.gfx.dirty = GFX_DIRTY_ALL;
        } else if checked && !native::compat_relaxed_placements() {
            self.internal_barrier();
        } else if direct {
            self.finish_native_reads();
        }
        if let Some(address) = image {
            self.gfx_root.draw_image = Some(address);
        }
        Ok(attachments)
    }

    pub(super) fn record_dispatch_uses(
        &mut self,
        p: &crate::metal::pipeline::ComputePipeline,
        groups: Option<[u32; 3]>,
    ) -> Result<(), String> {
        if let Some(axis) = &p.axis {
            axis.check(p)?;
            if let Some(proof) = &axis.proof {
                self.native_dispatch_uses(proof, p.threadgroup, groups)?;
            }
        }
        Ok(())
    }

    pub(in crate::metal) fn native_dispatch_uses(
        &mut self,
        proof: &dxil_metal::native_dxil::DispatchUses,
        threads: [u32; 3],
        groups: Option<[u32; 3]>,
    ) -> Result<(), String> {
        self.native_checks
            .as_mut()
            .ok_or("missing native dispatch checks")?
            .dispatch_uses(proof, threads, groups)
    }

    /// Call only for the direct dispatch about to bind this exact address.
    /// Checked indirect work binds its own per-command records during expansion.
    pub(in crate::metal) fn native_dispatch_root(
        &mut self,
        root: u64,
        require_indexed: bool,
    ) -> Result<u64, String> {
        self.native_checks.as_mut().ok_or("missing native dispatch checks")?
            .direct_root(root, self.compute_root.argument_image(), require_indexed)
    }

    #[cfg(target_os = "macos")]
    pub(in crate::metal) fn native_dispatch_root_with_spec(
        &mut self,
        root: u64,
        require_indexed: bool,
        spec_flags: u32,
    ) -> Result<u64, String> {
        self.native_checks.as_mut().ok_or("missing native dispatch checks")?
            .direct_root_with_spec(root, self.compute_root.argument_image(), require_indexed, spec_flags)
    }
}
