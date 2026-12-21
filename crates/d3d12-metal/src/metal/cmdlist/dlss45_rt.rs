//! Command-list integration for the real DLSS 4.5 (rrlite M/L) backend.

use super::state::FullWhy;
use super::CommandList;
use crate::metal::binding::MtlArgumentTable;
use crate::metal::dlss45;
use crate::metal::metalfx::{self, TemporalUpscaleParams};
use crate::metal::resource::{MtlTexture, Resource};
use crate::metal::taau;
use objc2::rc::Retained;
use objc2_metal::*;

fn infer_is_hdr(fmt: MTLPixelFormat) -> bool {
    matches!(
        fmt,
        MTLPixelFormat::RGBA16Float
            | MTLPixelFormat::RGBA32Float
            | MTLPixelFormat::RG11B10Float
            | MTLPixelFormat::RGB9E5Float
    )
}

fn is_readable_exposure_format(fmt: MTLPixelFormat) -> bool {
    matches!(
        fmt,
        MTLPixelFormat::R16Float
            | MTLPixelFormat::R32Float
            | MTLPixelFormat::RG16Float
            | MTLPixelFormat::RG32Float
            | MTLPixelFormat::RGBA16Float
            | MTLPixelFormat::RGBA32Float
            | MTLPixelFormat::RG11B10Float
            | MTLPixelFormat::R16Unorm
            | MTLPixelFormat::R8Unorm
            | MTLPixelFormat::RGBA8Unorm
            | MTLPixelFormat::BGRA8Unorm
    )
}

impl CommandList {
    fn ensure_dlss45_table(&mut self) -> Result<Retained<MtlArgumentTable>, String> {
        if self.dlss45_table.is_none() {
            self.dlss45_table = Some(dlss45::new_dlss45_table("port dlss45 kernels")?);
        }
        Ok(self.dlss45_table.as_ref().unwrap().clone())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn try_upscale_temporal_dlss45(
        &mut self,
        params: &TemporalUpscaleParams<'_>,
        sv: &MtlTexture,
        dv: &MtlTexture,
        x0: u32,
        y0: u32,
        w: u32,
        h: u32,
        d_fmt: MTLPixelFormat,
        touch: &[usize],
        tight_stages: bool,
    ) -> Result<bool, String> {
        if !self.open || !dlss45::is_enabled() {
            return Ok(false);
        }
        let eval_ow = w.div_ceil(2) * 2;
        let eval_oh = h.div_ceil(2) * 2;
        if x0 == 0
            || y0 == 0
            || w == 0
            || h == 0
            || x0 > 16384
            || y0 > 16384
            || (eval_ow / 2) * 3 > 16384
            || (eval_oh / 2) * 3 > 16384
        {
            return Ok(false);
        }
        if sv.textureType() != MTLTextureType::Type2D || dv.textureType() != MTLTextureType::Type2D {
            return Ok(false);
        }
        if params.motion.texture().is_none() || params.depth.texture().is_none() {
            return Ok(false);
        }
        let color_fmt = sv.pixelFormat();
        let depth_fmt = crate::format::view_format(params.depth.desc.Format, params.depth.mtl_format);
        let motion_fmt =
            crate::format::view_format(params.motion.desc.Format, params.motion.mtl_format);
        let depth_is_depth = taau::is_depth_pixel_format(depth_fmt);
        let Some(depth_v) =
            params.depth.texture_view(depth_fmt, MTLTextureType::Type2D, (0, 1), (0, 1))
        else {
            return Ok(false);
        };
        let Some(motion_v) =
            params.motion.texture_view(motion_fmt, MTLTextureType::Type2D, (0, 1), (0, 1))
        else {
            return Ok(false);
        };
        if depth_v.textureType() != MTLTextureType::Type2D
            || motion_v.textureType() != MTLTextureType::Type2D
        {
            return Ok(false);
        }
        let (mv_w, mv_h) = if params.output_resolution_motion_vectors { (w, h) } else { (x0, y0) };
        if params.color_origin[0].saturating_add(x0) > sv.width() as u32
            || params.color_origin[1].saturating_add(y0) > sv.height() as u32
            || params.depth_origin[0].saturating_add(x0) > depth_v.width() as u32
            || params.depth_origin[1].saturating_add(y0) > depth_v.height() as u32
            || params.motion_origin[0].saturating_add(mv_w) > motion_v.width() as u32
            || params.motion_origin[1].saturating_add(mv_h) > motion_v.height() as u32
        {
            return Ok(false);
        }

        let (work_fmt, is_srgb) = match d_fmt {
            MTLPixelFormat::RGBA8Unorm_sRGB => (MTLPixelFormat::RGBA8Unorm, true),
            MTLPixelFormat::BGRA8Unorm_sRGB => (MTLPixelFormat::BGRA8Unorm, true),
            other => (other, false),
        };
        if !taau::is_writable_color_format(work_fmt) {
            return Ok(false);
        }

        // Resolve engine before touching command-list barriers/encoder state so
        // missing/invalid DLL errors log once and fall back cleanly.
        let Some(engine) = dlss45::active_engine() else {
            return Ok(false);
        };

        let out_ptr = params.output as *const Resource as usize;
        let aliases_input = out_ptr == params.color as *const Resource as usize
            || out_ptr == params.depth as *const Resource as usize
            || out_ptr == params.motion as *const Resource as usize
            || params.reactive_mask.is_some_and(|r| out_ptr == r as *const Resource as usize)
            || params.exposure.is_some_and(|r| out_ptr == r as *const Resource as usize);
        let direct_write =
            !is_srgb && !aliases_input && dv.usage().contains(MTLTextureUsage::ShaderWrite);
        let scratch = if direct_write {
            None
        } else {
            let Some(st) =
                metalfx::scratch_output_texture_with_usage(w, h, work_fmt, MTLTextureUsage::ShaderWrite)
            else {
                return Ok(false);
            };
            Some(st)
        };

        // Optional 1x1 HDR exposure texture.
        let exp_raw = params.exposure.and_then(|exp| {
            let ef = crate::format::view_format(exp.desc.Format, exp.mtl_format);
            is_readable_exposure_format(ef)
                .then(|| exp.texture_view(ef, MTLTextureType::Type2D, (0, 1), (0, 1)))
                .flatten()
                .filter(|v| v.width() >= 1 && v.height() >= 1)
                .map(|v| (v, ef))
        });

        // Optional reactive / current-color-bias mask (render-res or output-res).
        let react_raw = params.reactive_mask.and_then(|rm| {
            let rf = crate::format::view_format(rm.desc.Format, rm.mtl_format);
            if !metalfx::temporal_reactive_format_supported(rf) {
                return None;
            }
            let rv = rm.texture_view(rf, MTLTextureType::Type2D, (0, 1), (0, 1))?;
            let (rw_av, rh_av) = (
                (rv.width() as u32).saturating_sub(params.reactive_origin[0]),
                (rv.height() as u32).saturating_sub(params.reactive_origin[1]),
            );
            if rw_av >= x0 && rh_av >= y0 && ((rw_av == x0 && rh_av == y0) || (x0 != w && rw_av < w))
            {
                Some((rv, rf, [x0, y0]))
            } else if rw_av >= w && rh_av >= h {
                Some((rv, rf, [w, h]))
            } else if rw_av >= x0 && rh_av >= y0 {
                Some((rv, rf, [x0, y0]))
            } else {
                None
            }
        });

        // Stage any input lacking ShaderRead into a dedicated MetalFX scratch slot
        // (1=color, 2=depth, 3=motion, 4=reactive, 7=exposure).
        let mut color_staged: Option<Retained<MtlTexture>> = None;
        let mut color_origin = [params.color_origin[0] as i32, params.color_origin[1] as i32];
        if !sv.usage().contains(MTLTextureUsage::ShaderRead) {
            let Some(st) = self.blit_subrect_to_scratch(
                sv,
                params.color_origin,
                x0,
                y0,
                1,
                color_fmt,
                MTLTextureUsage::ShaderRead,
                touch,
                tight_stages,
            )?
            else {
                return Ok(false);
            };
            color_staged = Some(st);
            color_origin = [0, 0];
        }
        let mut depth_staged: Option<Retained<MtlTexture>> = None;
        let mut depth_origin = [params.depth_origin[0] as i32, params.depth_origin[1] as i32];
        if !depth_v.usage().contains(MTLTextureUsage::ShaderRead) {
            let Some(st) = self.blit_subrect_to_scratch(
                &depth_v,
                params.depth_origin,
                x0,
                y0,
                2,
                depth_fmt,
                MTLTextureUsage::ShaderRead,
                touch,
                tight_stages,
            )?
            else {
                return Ok(false);
            };
            depth_staged = Some(st);
            depth_origin = [0, 0];
        }
        let mut motion_staged: Option<Retained<MtlTexture>> = None;
        let mut motion_origin = [params.motion_origin[0] as i32, params.motion_origin[1] as i32];
        if !motion_v.usage().contains(MTLTextureUsage::ShaderRead) {
            let Some(st) = self.blit_subrect_to_scratch(
                &motion_v,
                params.motion_origin,
                mv_w,
                mv_h,
                3,
                motion_fmt,
                MTLTextureUsage::ShaderRead,
                touch,
                tight_stages,
            )?
            else {
                return Ok(false);
            };
            motion_staged = Some(st);
            motion_origin = [0, 0];
        }
        let mut react_staged: Option<Retained<MtlTexture>> = None;
        let mut reactive_origin = [params.reactive_origin[0] as i32, params.reactive_origin[1] as i32];
        let mut reactive_size = [0u32, 0u32];
        if let Some((ref rv, rf, rsize)) = react_raw {
            reactive_size = rsize;
            if !rv.usage().contains(MTLTextureUsage::ShaderRead) {
                if let Some(st) = self.blit_subrect_to_scratch(
                    rv,
                    params.reactive_origin,
                    rsize[0],
                    rsize[1],
                    4,
                    rf,
                    MTLTextureUsage::ShaderRead,
                    touch,
                    tight_stages,
                )? {
                    react_staged = Some(st);
                    reactive_origin = [0, 0];
                }
            }
        }
        let mut exp_staged: Option<Retained<MtlTexture>> = None;
        if let Some((ref ev, ef)) = exp_raw {
            if !ev.usage().contains(MTLTextureUsage::ShaderRead) {
                exp_staged = self.blit_subrect_to_scratch(
                    ev,
                    [0, 0],
                    1,
                    1,
                    7,
                    ef,
                    MTLTextureUsage::ShaderRead,
                    touch,
                    tight_stages,
                )?;
            }
        }

        let color_use: &MtlTexture = color_staged.as_deref().unwrap_or(sv);
        let depth_use: &MtlTexture = depth_staged.as_deref().unwrap_or(&depth_v);
        let motion_use: &MtlTexture = motion_staged.as_deref().unwrap_or(&motion_v);
        let reactive_use: Option<&MtlTexture> = react_staged.as_deref().or_else(|| {
            react_raw
                .as_ref()
                .filter(|(rv, _, _)| rv.usage().contains(MTLTextureUsage::ShaderRead))
                .map(|(rv, _, _)| &**rv)
        });
        let exp_use: Option<&MtlTexture> = exp_staged.as_deref().or_else(|| {
            exp_raw
                .as_ref()
                .filter(|(ev, _)| ev.usage().contains(MTLTextureUsage::ShaderRead))
                .map(|(ev, _)| &**ev)
        });

        self.flush_pending_mfx_wait_fence();
        if !self.icb.icb_segs.is_empty() {
            self.flush_draw_batch(false);
        }
        let ring = self.ring.clone().ok_or("command list is not open")?;
        let table = self.ensure_dlss45_table()?;
        self.need_full(FullWhy::ClearUav);
        let e = self.compute_touch(None).ok_or("dlss45 compute encoder")?;
        let (out_tex, out_origin): (&MtlTexture, [i32; 2]) = match scratch.as_deref() {
            Some(st) => (st, [0, 0]),
            None => (dv, [params.output_origin[0] as i32, params.output_origin[1] as i32]),
        };
        let hdr = params.color_is_hdr.unwrap_or_else(|| infer_is_hdr(color_fmt));
        let input = dlss45::FrameInput {
            context_id: params.context_id,
            render_w: x0,
            render_h: y0,
            out_w: w,
            out_h: h,
            color: color_use,
            depth: depth_use,
            depth_is_depth,
            motion: motion_use,
            exposure: exp_use,
            reactive: reactive_use,
            out_tex,
            color_origin,
            depth_origin,
            motion_origin,
            reactive_origin,
            reactive_size,
            out_origin,
            jitter: params.jitter_offset,
            motion_scale: params.motion_vector_scale,
            pre_exposure: params.pre_exposure,
            exposure_scale: params.exposure_scale,
            auto_exposure: params.auto_exposure,
            reset: params.reset,
            depth_reversed: params.depth_reversed,
            display_motion: params.output_resolution_motion_vectors,
            jittered_motion: params.jittered_motion_vectors,
            hdr,
            srgb_out: is_srgb,
            render_preset: params.render_preset,
            preset_override: None,
        };
        let res = engine.encode_frame(&e, &table, &ring, &input, None);
        if res.is_ok() && scratch.is_some() {
            e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
                MTLStages::Dispatch,
                MTLStages::Blit,
                MTL4VisibilityOptions::Device,
            );
        }
        // Always restore the command list's main argument table and invalidate
        // the cached compute PSO before propagating an error.
        e.setArgumentTable(Some(&self.table));
        self.note_stage_ran(MTLStages::Dispatch);
        self.compute_pso_bound = false;
        res?;

        self.bar.has_gpu_work = true;
        self.bar.uav_passthrough.clear();
        self.bar.cs_disp_passthrough.clear();
        if !touch.is_empty() && touch[0] != 0 && !self.bar.written.contains(&touch[0]) {
            self.bar.written.push(touch[0]);
        }
        self.need_full(FullWhy::ClearUav);
        if let Some(st) = scratch {
            self.finish_metalfx_output_blit(
                Some(st),
                dv,
                params.output_origin,
                w,
                h,
                touch,
                tight_stages,
                "dlss45 output blit",
            )?;
        }
        Ok(true)
    }
}
