//! Command-list integration for launching compiled CUDA fatbin/PTX shaders
//! (`NvAPI_D3D12_LaunchCubinShader`).

use super::state::FullWhy;
use super::CommandList;
use crate::metal::binding::MtlArgumentTable;
use crate::metal::cubin::{self, CubinHandle};
use crate::metal::passtiming as pt;
use objc2::rc::Retained;
use objc2_metal::*;

impl CommandList {
    fn ensure_cubin_table(&mut self) -> Result<Retained<MtlArgumentTable>, String> {
        if self.cubin_table.is_none() {
            self.cubin_table = Some(cubin::new_cubin_table("port cubin kernels")?);
        }
        Ok(self.cubin_table.as_ref().unwrap().clone())
    }

    /// Encode a compiled CUDA cubin compute dispatch into this open command list.
    pub fn launch_cubin(
        &mut self,
        handle: CubinHandle,
        grid: [u32; 3],
        params: &[u8],
    ) -> Result<(), String> {
        if !self.open {
            return Err("launch_cubin: command list is not open".into());
        }
        if grid[0] == 0 || grid[1] == 0 || grid[2] == 0 {
            return Ok(());
        }
        let (shader, dyn_shared_bytes) = cubin::get_shader_with_dyn(handle)
            .ok_or_else(|| format!("launch_cubin: unknown cubin handle {handle:#x}"))?;
        // Compile before opening a compute encoder so first-use compilation does
        // not hold encoder state or leave partial mutations on failure.
        let _ = shader.pipeline()?;

        self.flush_pending_mfx_wait_fence();
        self.flush_icb_prepass_if_pending();
        self.flush_depth_handoff()?;
        if !self.icb.icb_segs.is_empty() {
            self.flush_draw_batch(false);
        }

        let ring = self.ring.clone().ok_or("launch_cubin: command list has no upload ring")?;
        let uses_icb_scratch = self.icb.icb_scratch.is_some();
        let scratch = self.icb.icb_scratch.clone().unwrap_or_else(|| ring.clone());
        let table = self.ensure_cubin_table()?;
        self.pt_split();
        self.need_full(FullWhy::ClearUav);
        let e = self.compute_touch(None).ok_or("launch_cubin: failed to open compute encoder")?;
        if shader.uses_device_shared && uses_icb_scratch && super::opts::icb_reuse_enabled() {
            // A prior closed render pass with `enc_used_icb` may have rewound
            // `icb_scratch` to offset 0; wait for all queued stages before
            // overwriting it with spilled per-threadgroup shared memory.
            e.barrierAfterQueueStages_beforeStages_visibilityOptions(
                MTLStages::All,
                MTLStages::Dispatch,
                MTL4VisibilityOptions::Device,
            );
        }
        let res = cubin::encode_launch(&e, &table, &ring, &scratch, &shader, dyn_shared_bytes, grid, params);
        // Always restore the main argument table and invalidate cached compute PSO.
        e.setArgumentTable(Some(&self.table));
        self.note_stage_ran(MTLStages::Dispatch);
        self.compute_pso_bound = false;
        self.pt_note_util(pt::synth::CUBIN, 1);
        res?;

        self.bar.has_gpu_work = true;
        self.bar.uav_passthrough.clear();
        self.bar.cs_disp_passthrough.clear();
        self.need_full(FullWhy::ClearUav);
        Ok(())
    }
}
