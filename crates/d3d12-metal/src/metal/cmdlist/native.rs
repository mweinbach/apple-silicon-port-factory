use super::CommandList;
use crate::metal::{indirect::RootPatch, native};
use dxil_metal::{CompiledShader, RootSignature};

impl CommandList {
    /// The IA validators are specific to ordinary draws. Descriptor admission
    /// covers the full group, including object/mesh emulation of VS + GS.
    #[inline]
    pub(super) fn record_native_graphics(&mut self, patches: &[RootPatch]) -> Result<(), String> {
        let Some(p) = &self.gfx.pso else {
            return Ok(());
        };
        if !p.vs.producer.is_native()
            && !p.ps.as_ref().is_some_and(|s| s.producer.is_native())
            && !p.gs_emu.as_ref().is_some_and(|g| g.gs.producer.is_native())
        {
            return Ok(());
        }
        let p = p.clone();
        // The hull artifact includes independent accesses from the patch
        // function. A GS following DS lives inside tess_emu.
        let tess = p.tess_emu.as_ref();
        let stages = std::iter::once(p.vs.as_ref())
            .chain(tess.map(|t| t.hs.as_ref()))
            .chain(tess.map(|t| t.ds.as_ref()))
            .chain(tess.and_then(|t| t.gs.as_deref()))
            .chain(p.gs_emu.as_ref().map(|g| g.gs.as_ref()))
            .chain(p.ps.as_deref());
        self.record_native_bindings(false, &p.rs, stages, patches)
    }

    /// Call once for the entire native stage group before encoding its work.
    /// Snapshot immutable root arguments only. A closed list may see new
    /// table contents each time the caller attempts submission.
    pub(crate) fn record_native_bindings<'a>(
        &mut self,
        compute: bool,
        rs: &RootSignature,
        shaders: impl IntoIterator<Item = &'a CompiledShader>,
        patches: &[RootPatch],
    ) -> Result<(), String> {
        if !self.open {
            return Err("native work requires an open command list".into());
        }
        let root = if compute {
            &self.compute_root
        } else {
            &self.gfx_root
        };
        let checks = self.native_checks.get_or_insert_with(Vec::new);
        let start = checks.len();
        if let Err(e) = native::record(checks, root, self.heaps, rs, shaders, patches) {
            checks.truncate(start);
            return Err(e);
        }
        if checks.len() != start {
            // A deferred clear or a dependency must not be elided by inspecting
            // an early descriptor that can still be replaced before submission.
            self.barrier();
        }
        Ok(())
    }
}
