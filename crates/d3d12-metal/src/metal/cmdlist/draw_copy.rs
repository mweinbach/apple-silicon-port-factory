//! A read of the writable first color attachment can use a private copy
//! only across a complete direct draw. Record the boundary now, while the
//! encoders exist. Native admission decides whether to use it at submission.
use super::{view_flags, CommandList, ListType, TargetView};
use crate::metal::{
    encstats,
    resource::{mtl_tex_id, MtlTexture},
};
use objc2_metal::*;

// From the copy through the return from encode_draw[_indexed]. A failed
// encode must poison the plan even for callers submitting the raw buffer.
pub(super) struct Pending {
    source: u64,
    opened: bool,
}

impl Pending {
    pub(super) fn check(&mut self, pass: &MTL4RenderPassDescriptor) -> Result<(), String> {
        fn preserved(a: &MTLRenderPassAttachmentDescriptor) -> bool {
            a.texture().is_none_or(|t| {
                t.storageMode() != MTLStorageMode::Memoryless
                    && a.loadAction() == MTLLoadAction::Load
                    && a.storeAction() == MTLStoreAction::Store
            })
        }
        let colors = pass.colorAttachments();
        // SAFETY: Metal exposes eight color descriptors, including empty ones.
        let color = |i| unsafe { colors.objectAtIndexedSubscript(i) };
        let first = color(0);
        if self.opened
            || first
                .texture()
                .is_none_or(|t| mtl_tex_id(&t) != self.source)
            || first.level() != 0
            || first.slice() != 0
            || first.depthPlane() != 0
            || !(0..8).all(|i| preserved(&color(i)))
            || !preserved(&pass.depthAttachment())
            || !preserved(&pass.stencilAttachment())
        {
            return Err(
                "native draw input copy needs the same color target and preserved attachments"
                    .into(),
            );
        }
        self.opened = true;
        Ok(())
    }
}

impl CommandList {
    pub(super) fn copy_target(&self, rtvs: &[TargetView]) -> Option<TargetView> {
        let &v = rtvs.first()?;
        if v.flags != view_flags::EXACT_R32_RTV
            || v.resource == 0
            || v.format != MTLPixelFormat::R32Float.0 as u32
            || v.ty != MTLTextureType::Type2D.0 as u32
            || (v.mip, v.plane, v.first_slice, v.slices) != (0, 0, 0, 1)
            || self.kind != ListType::Direct
            || self.predication.is_some()
            || self.occlusion.is_some()
            || self.enc_vis_buf.is_some()
            || self.enc_ts_count != 0
            || self.pipeline_stats.is_some()
            || self
                .native_checks
                .as_ref()
                .is_some_and(|p| p.pending_depth())
        {
            return None;
        }
        // Draw passes always store every color. A real depth/stencil
        // attachment with no read-only flags always stores both used
        // planes. Exclude optional DontCare and transient substitutions.
        if self.gfx.draw_pass && self.gfx.open_dsv.is_some_and(|d| d.flags != view_flags::IS_DSV)
            || self.gfx.dsv.is_some_and(|d| d.flags != view_flags::IS_DSV)
            || rtvs.iter().chain(&self.gfx.dsv).any(|a| self.clears.discards.contains(&a.resource))
            // SAFETY: The same bound targets are live for graphics_inputs.
            || unsafe { self.gfx.transient_dsv(None) }.ok()?.is_some()
        {
            return None;
        }
        Some(v)
    }

    pub(super) fn copy_draw_input(
        &mut self,
        src: &MtlTexture,
        dst: &MtlTexture,
    ) -> Result<(), String> {
        // Materialize deferred segments and clears on the real attachments.
        // An internal dependency must never become a guest alias handoff.
        self.flush_draw_batch(true);
        self.flush_clears(&encstats::c::cf_copy, |_| true)?;
        self.internal_barrier();
        self.flush_pending_mfx_wait_fence_on_close();
        self.end_encoder();
        let e = self
            .cb
            .computeCommandEncoder()
            .ok_or("cannot encode native draw input copy")?;
        let visibility = MTL4VisibilityOptions::Device | MTL4VisibilityOptions::ResourceAlias;
        // Include tile stores and any previous reader of the reused private
        // image. Order the complete blit before the new render pass.
        e.barrierAfterQueueStages_beforeStages_visibilityOptions(
            MTLStages::All,
            MTLStages::Blit,
            visibility,
        );
        // SAFETY: Whole identical single-level, single-slice images, distinct
        // allocations. Both are pinned for every admitted execution.
        unsafe { e.copyFromTexture_toTexture(src, dst) };
        e.barrierAfterStages_beforeQueueStages_visibilityOptions(
            MTLStages::Blit,
            MTLStages::All,
            visibility,
        );
        e.endEncoding();
        self.bar.has_gpu_work = true;
        self.copy_pass = Some(Pending {
            source: mtl_tex_id(src),
            opened: false,
        });
        Ok(())
    }

    #[inline]
    pub(super) fn finish_copy_draw(&mut self, result: Result<(), String>) -> Result<(), String> {
        let Some(pending) = self.copy_pass.take() else {
            return result;
        };
        let result = result.and_then(|()| {
            if pending.opened {
                Ok(())
            } else {
                Err("native draw input copy requires its own render pass".into())
            }
        });
        if let Err(e) = &result {
            self.native_checks
                .as_mut()
                .unwrap()
                .error
                .get_or_insert_with(|| e.clone());
        }
        result
    }
}
