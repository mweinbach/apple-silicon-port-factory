use super::{view_flags, CommandList, GfxState, TargetView};
use crate::metal::{
    indirect::{IndirectLayout, RootPatch, Work, MAX_PATCHES},
    native::{self, BufferAddress, Input, RecordedResource, Step},
    pipeline::NativeDepth,
    resource::Resource,
};
use dxil_metal::{CompiledShader, RootSignature};
use objc2_metal::MTLPixelFormat;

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
) -> Result<(), String> {
    // SAFETY: The bound resources are live while the draw is recorded.
    // Use the same attachment choice as the Metal pass, including for ICB.
    let transient = unsafe { gfx.transient_dsv(None)? }.is_some();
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
    Ok(())
}

impl CommandList {
    /// Record even when the heap currently has no overlapping owner. A
    /// second placement can be created after Close and used in another list.
    #[inline]
    pub(in crate::metal) fn placed_access(&mut self, r: &Resource) {
        if r.placed_in.is_some() && r.native.is_some() {
            self.native_checks
                .get_or_insert_with(Default::default)
                .steps
                .push(Step::Access(RecordedResource::capture(r)));
        }
    }

    #[inline]
    fn native_graphics(&self) -> bool {
        self.gfx.pso.as_ref().is_some_and(|p| {
            p.vs.producer.is_native()
                || p.ps.as_ref().is_some_and(|s| s.producer.is_native())
                || p.gs_emu.as_ref().is_some_and(|g| g.gs.producer.is_native())
        })
    }

    /// The IA validators are specific to ordinary draws. Descriptor admission
    /// covers the full group, including object/mesh emulation of VS + GS.
    #[inline]
    pub(super) fn record_native_graphics(
        &mut self,
        indexed: bool,
        patches: &[RootPatch],
    ) -> Result<(), String> {
        if !self.native_graphics() {
            return Ok(());
        }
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
        self.record_native_bindings(
            native::GroupKind::Graphics { indexed, view_lod: p.view_lod },
            &p.rs,
            stages,
            patches,
        )
    }

    // Only ordinary direct draws bind the optional private resource heap.
    // ROV fragments have a separate argument table. Indirect work can patch
    // arguments and has its own validation and binding path.
    pub(super) fn record_native_direct(&mut self, indexed: bool) -> Result<Option<u64>, String> {
        if !self.native_graphics() {
            return Ok(None);
        }
        let start = self.native_checks.as_ref().map_or(0, |p| p.checks.len());
        self.record_native_graphics(indexed, &[])?;
        if self.gfx.pso.as_ref().is_some_and(|p| p.ps_uses_rov) {
            return Ok(None);
        }
        self.native_checks.as_mut().unwrap().line_heap(start)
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
        let compute = match l.work {
            Work::Dispatch
                if self
                    .compute_pso
                    .as_ref()
                    .is_some_and(|p| p.shader.producer.is_native()) =>
            {
                true
            }
            Work::Draw | Work::DrawIndexed if self.native_graphics() => false,
            Work::DispatchMesh
                if self
                    .gfx
                    .mesh
                    .as_ref()
                    .is_some_and(|p| p.mesh.producer.is_native()) =>
            {
                false
            }
            _ => return Ok(false),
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
            self.record_native_mesh(&l.patches)?;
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
        let plan = self.native_checks.get_or_insert_with(Default::default);
        let checks = &mut plan.checks;
        let start = checks.len();
        if let Err(e) = native::record(checks, root, self.native_heaps.0, rs, shaders, patches) {
            checks.truncate(start);
            return Err(e);
        }
        let mut group = native::Group {
            end: checks.len(),
            input_end: 0,
            kind,
            tables: None,
            line_heap: None,
            projection: None,
            inactive: None,
            indexed: None,
            draw: None,
        };
        let mut image = None;
        if let Some((indexed, (rtvs, count))) = targets {
            image = match native::record_draw(&mut group, &checks[start..], root.argument_image()) {
                Ok(address) => address,
                Err(e) => {
                    checks.truncate(start);
                    return Err(e);
                }
            };
            let old = plan.inputs.len();
            if let Err(e) = graphics_inputs(&mut plan.inputs, &self.gfx, &rtvs[..count], indexed) {
                plan.inputs.truncate(old);
                checks.truncate(start);
                return Err(e);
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
        if checks.len() != start {
            // A deferred clear or a dependency must not be elided by inspecting
            // an early descriptor that can still be replaced before submission.
            self.internal_barrier();
        }
        if let Some(address) = image {
            self.gfx_root.draw_image = Some(address);
        }
        Ok(())
    }

    pub(super) fn record_dispatch_uses(
        &mut self,
        p: &crate::metal::pipeline::ComputePipeline,
        groups: Option<[u32; 3]>,
    ) -> Result<(), String> {
        if let Some(axis) = &p.axis {
            self.native_dispatch_uses(axis.get(p)?, p.threadgroup, groups)?;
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
}
