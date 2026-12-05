use super::CommandList;
use crate::metal::{
    indirect::{IndirectLayout, RootPatch, Work, MAX_PATCHES},
    native,
};
use dxil_metal::{CompiledShader, RootSignature};

impl CommandList {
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
    pub(super) fn record_native_graphics(&mut self, patches: &[RootPatch]) -> Result<(), String> {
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
        self.record_native_bindings(native::GroupKind::Graphics, &p.rs, stages, patches)
    }

    /// The expander can read all max_count records even when the GPU count
    /// disables some work. Prove source extents without reading GPU contents.
    /// Return true for native compute to disable early exact binding scans.
    pub(super) fn record_native_indirect(
        &mut self,
        l: &IndirectLayout,
        max_count: u32,
        args: u64,
        count: Option<u64>,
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
            || args % 4 != 0
            || count.is_some_and(|v| v % 4 != 0)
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
                native::GroupKind::OtherCompute,
                &p.rs,
                [p.shader.as_ref()],
                &l.patches,
            )?;
        } else if l.work == Work::DispatchMesh {
            self.record_native_mesh(&l.patches)?;
        } else {
            self.record_native_graphics(&l.patches)?;
        }
        let bytes = u64::from(max_count - 1) * u64::from(l.stride) + u64::from(end);
        let uploaded = self.predication.is_some()
            && self
                .ring
                .as_ref()
                .is_some_and(|r| r.lock().unwrap().contains_upload(args, bytes));
        let inputs = &mut self.native_checks.as_mut().unwrap().indirect;
        if !uploaded {
            inputs.push(("arguments", args, bytes));
        }
        if let Some(v) = count {
            inputs.push(("count", v, 4));
        }
        if let Some(p) = self.predication {
            inputs.push(("predicate", p.gpu_va, 8));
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
        if !self.open {
            return Err("native work requires an open command list".into());
        }
        let root = match kind {
            native::GroupKind::Graphics => &self.gfx_root,
            native::GroupKind::DirectCompute | native::GroupKind::OtherCompute => &self.compute_root,
        };
        let plan = self.native_checks.get_or_insert_with(Default::default);
        let checks = &mut plan.checks;
        let start = checks.len();
        if let Err(e) = native::record(checks, root, self.native_heaps.0, rs, shaders, patches) {
            checks.truncate(start);
            return Err(e);
        }
        if checks.len() != start {
            plan.groups.push(native::Group {
                end: checks.len(),
                kind,
            });
            // A deferred clear or a dependency must not be elided by inspecting
            // an early descriptor that can still be replaced before submission.
            self.barrier();
        }
        Ok(())
    }
}
