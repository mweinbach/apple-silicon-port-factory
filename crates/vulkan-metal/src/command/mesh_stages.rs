//! Geometry and tessellation draws that stay inside the current render encoder.

use super::*;
use crate::mesh_programs::{self, GeometryMeshDraw, TessMeshDraw};
use std::sync::atomic::{AtomicU64, Ordering};

/// Draws encoded by this module, so that tests can tell which path ran.
pub(crate) static MESH_STAGE_DRAWS: AtomicU64 = AtomicU64::new(0);

/// Vulkan has no grid limit for these draws. Split larger ones, up to this many
/// commands, before preferring one compute pre-pass.
pub(super) const MAX_CHUNKS: u32 = 64;
const ONE: MTLSize = MTLSize { width: 1, height: 1, depth: 1 };

/// The vertex range of one draw command, before instancing.
pub(super) struct DrawRange<'a> {
    pub vertices: u32,
    pub instances: u32,
    pub first_vertex: u32,
    pub first_instance: u32,
    pub indexed: Option<&'a (Arc<VkBufferObj>, u64, u32, i32)>,
    pub topology: u32,
}

impl Encoder<'_> {
    /// True when `groups` root threadgroups can run in the open render pass. Pipeline
    /// statistics count stage invocations that only the compute stages record.
    fn mesh_stages_allowed(&self, groups: u32) -> bool {
        mesh_programs::enabled()
            && self.active_pstats.is_none()
            && self.saved_render.is_some()
            && groups.div_ceil(self.dev.profile.max_mesh_grid_dim) <= MAX_CHUNKS
    }

    /// Encode a geometry draw as one mesh threadgroup per invocation. Returns false,
    /// with nothing encoded, when the draw needs the compute expansion.
    pub(super) fn exec_geometry_mesh_draw(
        &mut self,
        g: &GeometryPipelineData,
        range: &DrawRange<'_>,
        attrs: &[UnpackAttr],
        invocations: u32,
    ) -> Result<bool, String> {
        let Some(pso) = &g.mesh_pso else {
            return Ok(false);
        };
        let pack = g.iface.mesh_pack();
        let groups = invocations.div_ceil(pack);
        if !self.mesh_stages_allowed(groups) {
            return Ok(false);
        }
        self.resume_render_encoder()?;
        if !self.apply_raster_state(pso, &g.raster)? {
            // Nothing reaches the rasterizer, but shader side effects still must happen.
            return Ok(false);
        }
        let (addrs, textures, samplers) = self.resolve_geom_bindings(&g.iface)?;
        let atd = MTL4ArgumentTableDescriptor::new();
        atd.setInitializeBindings(true);
        atd.setMaxBufferBindCount(4 + g.iface.bindings.len());
        atd.setMaxTextureBindCount(textures.len());
        atd.setMaxSamplerStateBindCount(samplers.len());
        let table = self
            .dev
            .dev
            .newArgumentTableWithDescriptor_error(&atd)
            .map_err(|e| format!("geometry mesh argument table: {e}"))?;
        // Reflected slots are dense and within the counts above.
        unsafe {
            for (slot, addr) in addrs {
                table.setAddress_atIndex(addr, slot);
            }
            for (slot, id) in textures {
                table.setTexture_atIndex(id, slot);
            }
            for (slot, id) in samplers {
                table.setSamplerState_atIndex(id, slot);
            }
        }
        {
            let ActiveEncoder::Render(ref e, _, _) = self.enc else {
                return Err("geometry draw outside active render pass".into());
            };
            e.setArgumentTable_atStages(&table, MTLRenderStages::Mesh | MTLRenderStages::Fragment);
        }
        let mut pull = self.vertex_pull_params(
            attrs,
            range.vertices,
            g.iface.input.words,
            range.topology,
            range.first_vertex,
            range.first_instance,
            range.indexed,
        )?;
        let mesh_tg = MTLSize { width: pack as usize, height: 1, depth: 1 };
        let step_y = self.dev.profile.max_mesh_grid_dim;
        for inst_off in (0..range.instances).step_by(step_y as usize) {
            let inst_count = (range.instances - inst_off).min(step_y);
            pull.instance_id = range.first_instance.wrapping_add(inst_off);
            self.draw_mesh_chunks(
                &table,
                groups,
                inst_count,
                |first_group| GeometryMeshDraw {
                    pull,
                    first: first_group * pack,
                    count: invocations,
                },
                vk_geom::MESH_DRAW_SLOT,
                MTLRenderStages::Mesh,
                (ONE, mesh_tg),
            )?;
        }
        self.scratch.keep.tables.push(table);
        MESH_STAGE_DRAWS.fetch_add(1, Ordering::Relaxed);
        Ok(true)
    }

    /// Encode a patch list as one object threadgroup per patch. Returns false, with
    /// nothing encoded, when the draw needs the compute subdivision.
    pub(super) fn exec_tessellation_mesh_draw(
        &mut self,
        t: &TessellationPipelineData,
        range: &DrawRange<'_>,
        attrs: &[UnpackAttr],
        input_points: u32,
    ) -> Result<bool, String> {
        let Some(m) = &t.mesh else {
            return Ok(false);
        };
        let patches = range.vertices / input_points;
        if !self.mesh_stages_allowed(patches) {
            return Ok(false);
        }
        self.resume_render_encoder()?;
        if !self.apply_raster_state(&m.pso, &t.raster)? {
            return Ok(false);
        }
        let (Some(control), Some(evaluation)) = (&t.iface.control, &t.iface.evaluation) else {
            return Err("tessellation pipeline missing a stage layout".into());
        };
        let object = self.build_argument_table(&m.vertex_meta, false, &[])?;
        self.bind_tess_stage_resources(&object, &control.resources, "TCS")?;
        let mesh = self.new_stage_table()?;
        self.bind_tess_stage_resources(&mesh, &evaluation.resources, "TES")?;
        let fragment = t
            .fs_meta
            .as_ref()
            .map(|f| self.build_argument_table(f, false, &[]))
            .transpose()?;
        {
            let ActiveEncoder::Render(ref e, _, _) = self.enc else {
                return Err("tessellation draw outside active render pass".into());
            };
            e.setArgumentTable_atStages(&mesh, MTLRenderStages::Mesh);
            if let Some(f) = &fragment {
                e.setArgumentTable_atStages(f, MTLRenderStages::Fragment);
            }
        }
        let mut pull = self.vertex_pull_params(
            attrs,
            range.vertices,
            m.iface.vertex.in_words,
            range.topology,
            range.first_vertex,
            range.first_instance,
            range.indexed,
        )?;
        let line = |n: u32| MTLSize { width: n as usize, height: 1, depth: 1 };
        {
            let ActiveEncoder::Render(ref e, _, _) = self.enc else {
                return Err("tessellation draw outside active render pass".into());
            };
            e.setArgumentTable_atStages(&object, MTLRenderStages::Object);
        }
        let step_y = self.dev.profile.max_mesh_grid_dim;
        for inst_off in (0..range.instances).step_by(step_y as usize) {
            let inst_count = (range.instances - inst_off).min(step_y);
            pull.instance_id = range.first_instance.wrapping_add(inst_off);
            self.draw_mesh_chunks(
                &object,
                patches,
                inst_count,
                |first_patch| TessMeshDraw { pull, first_patch, input_points },
                vk_tess::DRAW,
                MTLRenderStages::Object,
                (line(m.iface.object_threads), line(m.iface.mesh_threads)),
            )?;
        }
        self.scratch.keep.tables.extend([object, mesh]);
        self.scratch.keep.tables.extend(fragment);
        MESH_STAGE_DRAWS.fetch_add(1, Ordering::Relaxed);
        Ok(true)
    }

    /// Draw `groups × instances` root threadgroups. `constants` receives the first group of
    /// each command and is bound at `slot` of `table`, which Metal snapshots at encode time.
    fn draw_mesh_chunks<T: Copy>(
        &mut self,
        table: &ProtocolObject<dyn MTL4ArgumentTable>,
        groups: u32,
        instances: u32,
        constants: impl Fn(u32) -> T,
        slot: usize,
        _stages: MTLRenderStages,
        (object, mesh): (MTLSize, MTLSize),
    ) -> Result<(), String> {
        let step = self.dev.profile.max_mesh_grid_dim;
        for first in (0..groups).step_by(step as usize) {
            let addr = self.scratch.alloc_addr(struct_bytes(&constants(first)))?;
            let ActiveEncoder::Render(ref e, _, _) = self.enc else {
                return Err("mesh draw outside active render pass".into());
            };
            unsafe { table.setAddress_atIndex(addr, slot) };
            e.drawMeshThreadgroups_threadsPerObjectThreadgroup_threadsPerMeshThreadgroup(
                MTLSize {
                    width: (groups - first).min(step) as usize,
                    height: instances as usize,
                    depth: 1,
                },
                object,
                mesh,
            );
        }
        Ok(())
    }
}
