//! A private one-thread check between encoders. At most one of the
//! following two grids can be nonempty. Both draw inside the original
//! render pass, preserving attachment loads, stores, depth and ordering.
use super::{CommandList, ListType};
use crate::{
    mesh::{encode_dispatch_indirect, MeshPipeline},
    metal::{binding::new_argument_table, encstats},
};
use dxil_metal::native_dxil::indexed::draw::prepared::ORDINARY_OFFSET;
use objc2::runtime::ProtocolObject;
use objc2_metal::*;

pub(super) struct Preflight<'a> {
    pub root: u64,
    pub grid: u64,
    pub output: &'a mut Option<u64>,
}

impl CommandList {
    pub(super) fn check_fragment_filters(
        &mut self,
        root: u64,
        grid: u64,
    ) -> Result<Option<u64>, String> {
        let Some(p) = self.gfx.mesh.as_ref() else {
            return Ok(None);
        };
        let Some(filters) = &p.fragment_filters else {
            return Ok(None);
        };
        if self.kind != ListType::Direct
            || self.predication.is_some()
            || self.occlusion.is_some()
            || self.enc_vis_buf.is_some()
            || self.pipeline_stats.is_some()
            || self.enc_ts_count != 0
            || self.pending_mfx_wait_fence.is_some()
            || self.copy_pass.is_some()
            || self.gfx.pso.is_some()
            || grid == 0
            || grid & 3 != 0
            || self.gfx_root.draw_image != Some(root)
            || p.ps_writes_uav
            || p.ps_uses_rov
            || p.object_threads.is_some()
            || p.needs_tbuf_respec()
            || p.tbuf_spec_gen() != 0
            || p.fragment_visibility.is_some()
        {
            return Ok(None);
        }
        let kernel = filters.check.clone();
        let Some(table) = new_argument_table("fragment filters") else {
            return Ok(None);
        };
        let Some(output) = self
            .native_checks
            .as_mut()
            .filter(|plan| !plan.pending_depth())
            .and_then(|plan| plan.filter_output(root))
        else {
            return Ok(None);
        };
        // Only reached when the render pass already needs a new encoder.
        // Consume the original indirect arguments after prior GPU writes.
        self.end_encoder();
        let Some(e) = self.cb.computeCommandEncoder() else {
            let error = "cannot encode fragment filter check".to_owned();
            self.native_checks
                .as_mut()
                .unwrap()
                .error
                .get_or_insert_with(|| error.clone());
            return Err(error);
        };
        let visibility = MTL4VisibilityOptions::Device | MTL4VisibilityOptions::ResourceAlias;
        e.barrierAfterQueueStages_beforeStages_visibilityOptions(
            MTLStages::All,
            MTLStages::Dispatch,
            visibility,
        );
        // SAFETY: Native admission retains and checks the complete root
        // and indirect range exactly as for the original single dispatch.
        // The fresh route belongs exclusively to this group.
        unsafe {
            table.setAddress_atIndex(root, 2);
            table.setAddress_atIndex(output, 3);
            table.setAddress_atIndex(grid, 4);
        }
        e.setArgumentTable(Some(&table));
        e.setComputePipelineState(&kernel);
        let one = MTLSize {
            width: 1,
            height: 1,
            depth: 1,
        };
        e.dispatchThreadgroups_threadsPerThreadgroup(one, one);
        e.barrierAfterStages_beforeQueueStages_visibilityOptions(
            MTLStages::Dispatch,
            MTLStages::All,
            visibility,
        );
        e.endEncoding();
        encstats::inc(&encstats::c::fragment_filter_preflight);
        self.bar.has_gpu_work = true;
        Ok(Some(output))
    }

    pub(super) fn dispatch_filtered_mesh(
        &mut self,
        e: &ProtocolObject<dyn MTL4RenderCommandEncoder>,
        p: &MeshPipeline,
        output: u64,
    ) -> Result<(), String> {
        let filters = p
            .fragment_filters
            .as_ref()
            .ok_or("missing prepared fragment")?;
        let root = self
            .gfx_root
            .draw_image
            .ok_or("missing prepared fragment root")?;
        let (ordinary, generation) = p.active_pso_with_gen()?;
        if generation != 0 {
            return Err("prepared fragment cannot respecialize typed buffers".into());
        }
        let fast = self.opts.opt_fast_enc_state;
        let cache = &mut self.rp_sync.enc_render_cache;
        // Always leave both the encoder and its state cache on the ordinary
        // PSO, including when the ordinary grid has no work.
        cache.apply_pso(e, &filters.render, fast);
        encode_dispatch_indirect(e, p, output)?;
        cache.apply_pso(e, &ordinary, fast);
        cache.pso_tbuf_gen = Some(generation);
        // A second indirect mesh draw with unchanged argument state can
        // reuse the first grid on Apple9, even with different buffers or
        // a mesh barrier. Reassert the actual root on the bound table.
        // SAFETY: Both draws use this admission-checked immutable shadow.
        unsafe {
            self.table.setAddress_atIndex(
                root,
                dxil_metal::runtime::ARGUMENT_BUFFER_BIND_POINT as usize,
            );
        }
        encode_dispatch_indirect(e, p, output + ORDINARY_OFFSET as u64)
    }
}
