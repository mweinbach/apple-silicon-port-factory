//! Apple ROG overlap is local to a render-target layer. Keep one hardware
//! draw whenever the effective indices permit it. Otherwise gather the
//! leading vertex on the GPU and order potentially cross-layer fragments.
use super::{CommandList, Work};
use crate::topology::{d3d, primitive_count, strip_cut_matches};
use objc2_metal::{
    MTL4CommandEncoder, MTL4RenderCommandEncoder, MTL4VisibilityOptions, MTLPrimitiveType,
    MTLStages,
};

/// Header preceding the pulled vertex layout in PFOrderedDraw. A zero step
/// selects the original hardware draw, with its own bases and indices.
#[derive(Default)]
struct Assembly {
    indices: u64,
    width: u32,
    base: u32,
    first: u32,
    step: u32,
    split: bool,
}

impl CommandList {
    pub(in crate::metal::cmdlist) fn expand_ordered_draw(
        &self,
        indexed: bool,
    ) -> Result<bool, String> {
        let Some(p) = &self.gfx.pso else {
            return Ok(false);
        };
        let Some(route) = &p.ordered_route else {
            return Ok(false);
        };
        let (layers, _) = self.native_raster_counts()?;
        // In one layer every possible raw slice selects zero, including an
        // out-of-range value. A viewport can instead be disabled. Its value
        // (and any nonconstant physical layer) must agree across vertices.
        let rewrite_strip = indexed
            && self.gfx.ib.is_some_and(|(_, _, format)| {
                !strip_cut_matches(p.strip_cut, format, self.gfx.topology)
            });
        Ok(route.viewport || (route.layer && layers > 1) || rewrite_strip)
    }

    pub(in crate::metal::cmdlist) fn ordered_native_va(&self) -> Result<Option<u64>, String> {
        if self
            .gfx
            .pso
            .as_ref()
            .is_some_and(|p| p.ordered_route.is_some())
        {
            Ok(Some(self.upload_ordered_draw(Assembly::default())?))
        } else {
            Ok(None)
        }
    }

    fn upload_ordered_draw(&self, draw: Assembly) -> Result<u64, String> {
        let p = self
            .gfx
            .pso
            .as_ref()
            .ok_or("ordered draw without pipeline")?;
        let route = p
            .ordered_route
            .as_ref()
            .ok_or("missing ordered draw layout")?;
        let mut bytes = [0u8; 32 + 31 * 16 + 32 * 16];
        bytes[..8].copy_from_slice(&draw.indices.to_le_bytes());
        bytes[8..12].copy_from_slice(&draw.base.to_le_bytes());
        bytes[12..16].copy_from_slice(&draw.first.to_le_bytes());
        bytes[16..20].copy_from_slice(&draw.width.to_le_bytes());
        bytes[20..24].copy_from_slice(&self.native_raster_limits()?);
        bytes[24..28].copy_from_slice(&draw.step.to_le_bytes());
        bytes[28..32].copy_from_slice(&u32::from(draw.split).to_le_bytes());
        self.write_vertex_views(&mut bytes[32..]);
        bytes[32 + 31 * 16..].copy_from_slice(route.fetch.bytes());
        self.ring
            .as_ref()
            .ok_or("command list is not open")?
            .lock()
            .unwrap()
            .upload(&bytes, 16)
    }

    pub(super) fn draw_ordered_triangles(
        &mut self,
        index: Option<(u64, u32)>,
        count: u32,
        instances: u32,
        base: u32,
        first: u32,
    ) -> Result<(), String> {
        let step = match self.gfx.topology {
            d3d::TRIANGLELIST => 3,
            d3d::TRIANGLESTRIP => 1,
            _ => return Err("ordered routing requires triangles".into()),
        };
        let triangles = primitive_count(self.gfx.topology, count);
        let vertices = u32::try_from(triangles * 3)
            .map_err(|_| "expanded ordered vertex count exceeds Metal vertex ID")?;
        let (layers, _) = self.native_raster_counts()?;
        let route = self
            .gfx
            .pso
            .as_ref()
            .and_then(|p| p.ordered_route.as_ref())
            .ok_or("missing ordered route")?;
        let split = route.layer && layers > 1;
        let (indices, width) = index.unwrap_or_default();
        let va = self.upload_ordered_draw(Assembly {
            indices,
            width,
            base,
            first,
            step,
            split,
        })?;
        // Keep the original IA inputs in admission even though the emitted
        // Metal draws use pulled vertices and non-indexed triples.
        if self.admits_native_graphics() || self.pending_depth() {
            self.record_native_graphics(index.is_some(), &[])?;
        } else {
            if self.native_checks.is_some() {
                self.opaque_depth_work();
            }
            self.finish_native_reads();
        }
        if triangles == 0 {
            return Ok(());
        }
        let commands = if split {
            triangles * u64::from(instances)
        } else {
            1
        };
        let arguments = |n: u64| {
            if split {
                [3, 1, (n % triangles) as u32 * 3, (n / triangles) as u32]
            } else {
                [vertices, instances, 0, 0]
            }
        };
        let indirect = if let Some(pred) = self.predication {
            if pred.gpu_va == 0 || pred.gpu_va % 8 != 0 {
                return Err("invalid ordered predicate address".into());
            }
            let count =
                u32::try_from(commands).map_err(|_| "too many predicated ordered commands")?;
            self.prepare_predicated_commands(Work::Draw, count, |dst| {
                for (n, cmd) in dst.chunks_exact_mut(16).enumerate() {
                    for (word, value) in cmd.chunks_exact_mut(4).zip(arguments(n as u64)) {
                        word.copy_from_slice(&value.to_le_bytes());
                    }
                }
            })?
        } else {
            None
        };
        // D3D defines overlap by pixel (and sample for sample-frequency
        // shading). Metal ROGs alone cannot order two different target layers
        // writing the same UAV. Preserve instance-major primitive order and
        // make each primitive's device writes visible to the next one's PS.
        for n in 0..commands {
            if n != 0 {
                // Metal 4 encoder barriers cannot wait on the fragment stage.
                // Store the attachments and reopen with their contents.
                self.end_encoder();
            }
            let (e, _, _) =
                self.begin_draw_with_ia(index.is_some(), &[], indirect.is_some(), va, None)?;
            if n != 0 {
                e.barrierAfterQueueStages_beforeStages_visibilityOptions(
                    MTLStages::Fragment,
                    MTLStages::Fragment,
                    MTL4VisibilityOptions::Device,
                );
            }
            // The allocator retains the expanded arguments through completion.
            unsafe {
                if let Some(args) = indirect {
                    e.drawPrimitives_indirectBuffer(MTLPrimitiveType::Triangle, args + n * 16);
                } else {
                    let [vertices, instances, first, base] = arguments(n).map(|v| v as usize);
                    e.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
                        MTLPrimitiveType::Triangle,
                        first,
                        vertices,
                        instances,
                        base,
                    );
                }
            }
        }
        Ok(())
    }
}
