//! A draw with repeatable vertex lookups carries an offline reporting entry.
//! Keep the same pass, visibility slot and raster state. Neither companion
//! emits any primitives. Rebinding a visibility slot can reset its count.
use super::*;
use crate::metal::pipeline::VertexCheck;
use crate::topology::{self, IndexFormat};
use dxil_metal::native_dxil::indexed::draw::{CHECK_THREADS, WORK_BYTES};

pub(in crate::metal::cmdlist) enum VertexArgs<'a> {
    Direct(&'a [u8]),
    // Effective arguments after GPU count, predication and root expansion.
    Indirect { args: u64, root: u64 },
}

impl CommandList {
    fn vertex_work(
        &self,
        work: VertexArgs<'_>,
        index: Option<(u64, u32, IndexFormat)>,
    ) -> Result<u64, String> {
        let (address, bytes, width, restart) = match index {
            Some((address, bytes, f)) => {
                let restart = topology::topology(self.gfx.topology)
                    .ok_or("invalid indexed topology")?
                    .is_strip();
                // validate_native_draw already checked the strip cut.
                if address % u64::from(f.size) != 0 {
                    return Err("unaligned vertex check index view".into());
                }
                (address, bytes, f.size, u32::from(restart))
            }
            None => (0, 0, 0, 0),
        };
        let mut ring = self
            .ring
            .as_ref()
            .ok_or("command list is not open")?
            .lock()
            .unwrap();
        let (args, root) = match work {
            VertexArgs::Direct(b) => (ring.upload(b, 16)?, self.gfx_root.bound_image()),
            VertexArgs::Indirect { args, root } => (args, root),
        };
        // PFVertexWork uses the start of the original view. FirstIndex is
        // in args for both direct and indirect draws, including subviews.
        let mut packet = [0u8; WORK_BYTES];
        packet[..8].copy_from_slice(&root.to_le_bytes());
        packet[8..16].copy_from_slice(&args.to_le_bytes());
        packet[16..24].copy_from_slice(&address.to_le_bytes());
        packet[24..28].copy_from_slice(&bytes.to_le_bytes());
        packet[28..32].copy_from_slice(&width.to_le_bytes());
        packet[32..36].copy_from_slice(&restart.to_le_bytes());
        ring.upload(&packet, 16)
    }

    pub(in crate::metal::cmdlist) fn vertex_draw(
        &mut self,
        e: &ProtocolObject<dyn MTL4RenderCommandEncoder>,
        p: &GraphicsPipeline,
        work: VertexArgs<'_>,
        index: Option<(u64, u32, IndexFormat)>,
        issue: impl Fn(),
    ) -> Result<(), String> {
        if let Some(check) = p.admits_native().then_some(p.vertex_check.as_ref()).flatten() {
            let raster = p.active_pso()?;
            let order = |after, before| {
                e.barrierAfterEncoderStages_beforeEncoderStages_visibilityOptions(
                    after,
                    before,
                    MTL4VisibilityOptions::Device,
                )
            };
            // Commands share a sticky report. Order prior readers before
            // each update, then publish to the actual rasterizing vertices.
            match check {
                VertexCheck::Legacy(check) => {
                    order(MTLStages::Vertex, MTLStages::Vertex);
                    e.setRenderPipelineState(check);
                    issue();
                    order(MTLStages::Vertex, MTLStages::Vertex);
                }
                VertexCheck::Mesh(check) => {
                    let packet = self.vertex_work(work, index)?;
                    let table = self.ensure_util_table()?;
                    unsafe { table.setAddress_atIndex(packet, 0) };
                    // The checker reads expanded GPU arguments, patched
                    // roots and immutable draw inputs at the mesh stage.
                    e.barrierAfterQueueStages_beforeStages_visibilityOptions(
                        MTLStages::All,
                        MTLStages::Mesh,
                        MTL4VisibilityOptions::Device,
                    );
                    order(MTLStages::Vertex | MTLStages::Mesh, MTLStages::Mesh);
                    e.setRenderPipelineState(check);
                    e.setArgumentTable_atStages(&table, MTLRenderStages::Mesh);
                    let one = MTLSize {
                        width: 1,
                        height: 1,
                        depth: 1,
                    };
                    e.drawMeshThreadgroups_threadsPerObjectThreadgroup_threadsPerMeshThreadgroup(
                        one,
                        one,
                        MTLSize {
                            width: CHECK_THREADS,
                            ..one
                        },
                    );
                    order(MTLStages::Mesh, MTLStages::Vertex);
                    e.setArgumentTable_atStages(&self.table, MTLRenderStages::Mesh);
                    self.note_stage_ran(MTLStages::Mesh);
                }
            }
            e.setRenderPipelineState(&raster);
        }
        issue();
        Ok(())
    }
}
