//! Optional preflight at an existing render pass boundary. No synthetic
//! grid, shader replacement, extra draw, query or change to the depth test.
//! A kept pass never enters this code. All uncertain cases leave the
//! original table marker and the ordinary guarded fragment path in place.
use super::{view_flags, CommandList, ListType};
use crate::metal::{
    binding::new_argument_table,
    pipeline::NativeDepth,
    resource::{mtl_tex_id, MtlTexture, Resource},
};
use objc2::rc::Retained;
use objc2_metal::*;

fn covers_target(v: &MTLViewport, width: usize, height: usize) -> bool {
    v.originX == 0.0
        && v.originY == 0.0
        && v.width == width as f64
        && v.height == height as f64
        && v.znear == 0.0
        && v.zfar == 1.0
}

impl CommandList {
    fn visibility_source(&self, pass: &MTL4RenderPassDescriptor) -> Option<Retained<MtlTexture>> {
        let v = self.gfx.dsv?;
        if self.kind != ListType::Direct
            || self.predication.is_some()
            || self.occlusion.is_some()
            || self.enc_vis_buf.is_some()
            || self.pipeline_stats.is_some()
            || self.enc_ts_count != 0
            || self.pending_mfx_wait_fence.is_some()
            || self.copy_pass.is_some()
            || self.native_checks.as_ref()?.pending_depth()
            || !self.gfx.sample_positions.is_empty()
            || self.gfx.pso.is_some()
            || !matches!(
                self.gfx.depth_binding(None),
                Some((NativeDepth::TestOnly, 40, 1))
            )
            || v.flags != view_flags::IS_DSV
            || v.format != MTLPixelFormat::Depth32Float.0 as u32
            || v.ty != MTLTextureType::Type2D.0 as u32
            || v.resource == 0
            || v.mip != 0
            || v.first_slice != 0
            || v.slices != 1
            || v.plane != 0
        {
            return None;
        }
        let d = pass.depthAttachment();
        if d.loadAction() != MTLLoadAction::Load
            || d.storeAction() != MTLStoreAction::Store
            || d.level() != 0
            || d.slice() != 0
            || d.depthPlane() != 0
            || d.resolveTexture().is_some()
            || pass.stencilAttachment().texture().is_some()
        {
            return None;
        }
        let t = d.texture()?;
        // SAFETY: The native mesh group has just recorded and validated
        // this attachment. It is live through command encoding and its
        // registration, placement and lifetime are checked again at Execute.
        let r = unsafe { &*(v.resource as *const Resource) };
        if r.native.is_none()
            || mtl_tex_id(&t) != mtl_tex_id(r.texture()?)
            || t.pixelFormat() != MTLPixelFormat::Depth32Float
            || t.textureType() != MTLTextureType::Type2D
            || t.storageMode() == MTLStorageMode::Memoryless
            || t.mipmapLevelCount() != 1
            || t.arrayLength() != 1
            || t.sampleCount() != 1
            || t.isFramebufferOnly()
            || self
                .gfx
                .viewports
                .iter()
                .any(|v| !covers_target(v, t.width(), t.height()))
            || self.gfx.scissors.iter().any(|s| {
                s.left != 0
                    || s.top != 0
                    || s.right != t.width() as i32
                    || s.bottom != t.height() as i32
            })
        {
            return None;
        }
        Some(t)
    }

    /// Only a plain single DispatchMesh can supply this address. Admission
    /// retains and bounds-checks all three indirect words just as for the
    /// original draw, including a grid produced by earlier GPU work.
    pub(super) fn check_fragment_visibility(
        &mut self,
        pass: &MTL4RenderPassDescriptor,
        root: u64,
        grid: u64,
    ) -> Result<(), String> {
        let Some(p) = self.gfx.mesh.as_ref() else {
            return Ok(());
        };
        let Some(kernel) = p.fragment_visibility.clone() else {
            return Ok(());
        };
        if grid == 0
            || grid & 3 != 0
            || self.gfx_root.draw_image != Some(root)
            || p.ps_writes_uav
            || p.ps_uses_rov
            || p.object_threads.is_some()
            || p.needs_tbuf_respec()
            || p.tbuf_spec_gen() != 0
        {
            return Ok(());
        }
        let Some(src) = self.visibility_source(pass) else {
            return Ok(());
        };
        let Some(table) = new_argument_table("fragment visibility") else {
            return Ok(());
        };
        let Some((copy, decision)) = self
            .native_checks
            .as_mut()
            .and_then(|plan| plan.visibility_input(root, &src))
        else {
            return Ok(());
        };
        // render_pass_with_sync already ends the preceding encoder here.
        // Do so before copying, preserving any tile stores. These barriers
        // order private work, never grant a guest alias or clear permission.
        self.end_encoder();
        let Some(e) = self.cb.computeCommandEncoder() else {
            let error = "cannot encode fragment visibility preflight".to_owned();
            self.native_checks
                .as_mut()
                .unwrap()
                .error
                .get_or_insert_with(|| error.clone());
            return Err(error);
        };
        let stages = MTLStages::Blit | MTLStages::Dispatch;
        let visibility = MTL4VisibilityOptions::Device | MTL4VisibilityOptions::ResourceAlias;
        e.barrierAfterQueueStages_beforeStages_visibilityOptions(
            MTLStages::All,
            stages,
            visibility,
        );
        // SAFETY: The source and private destination have identical complete
        // subresources. Neither the preflight nor the original draw writes
        // the source. The kernel does not read the copy or mutate the grid.
        unsafe {
            e.copyFromTexture_toTexture(&src, &copy);
            table.setAddress_atIndex(root, 2);
            table.setAddress_atIndex(decision, 3);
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
            stages,
            MTLStages::All,
            visibility,
        );
        e.endEncoding();
        crate::metal::encstats::inc(&crate::metal::encstats::c::fragment_preflight);
        self.bar.has_gpu_work = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visibility_requires_the_original_depth_range_and_extent() {
        let full = MTLViewport {
            originX: 0.,
            originY: 0.,
            width: 16.,
            height: 9.,
            znear: 0.,
            zfar: 1.,
        };
        assert!(covers_target(&full, 16, 9));
        assert!(!covers_target(&full, 15, 9));
        for v in [
            MTLViewport {
                znear: 1.,
                zfar: 0.,
                ..full
            },
            MTLViewport {
                originY: -0.5,
                ..full
            },
            MTLViewport {
                znear: f64::NAN,
                ..full
            },
        ] {
            assert!(!covers_target(&v, 16, 9));
        }
    }
}
