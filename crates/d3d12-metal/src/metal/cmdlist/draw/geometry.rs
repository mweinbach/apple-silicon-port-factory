//! Draw shape differs between MSC's batched payload and the native payload.
//! Native groups process a single candidate input primitive.
use super::CommandList;
use crate::metal::binding::UploadRing;
use crate::metal::pipeline::GeometryEmulation;
use crate::topology::{d3d, ir_primitive_type, primitive_count};
use dxil_metal::{runtime::RuntimeDrawInfo, StageInfo};

mod indirect;

pub(super) enum Dispatch {
    Direct { instances: u32 },
    Indirect { grid_va: u64 },
}

pub(super) struct Draw {
    pub root: u64,
    pub params_va: u64,
    pub info_va: u64,
    pub prepare_va: Option<u64>,
    pub vbs_va: u64,
    pub dispatch: Dispatch,
}

pub(super) struct Grid {
    info: RuntimeDrawInfo,
    native_cut: Option<u32>,
    pub groups: u32,
    pub object_threads: u32,
    pub mesh_threads: u32,
}

pub(super) fn grid(
    emu: &GeometryEmulation,
    topology: u32,
    strip_cut: u32,
    count: u32,
    indexed: Option<(u16, u64)>,
) -> Result<Grid, String> {
    // Native tag 8 is private to object.metal. The converter runtime has no
    // triangle strip with adjacency tag.
    let primitive_topology = if emu.native_fetch.is_some() && topology == d3d::TRIANGLESTRIP_ADJ {
        8
    } else {
        ir_primitive_type(topology)
            .ok_or_else(|| format!("unsupported geometry-shader topology {topology}"))?
    };
    let (vertices, overlap, primitive) = match primitive_topology {
        0 => (1, 0, 1),
        1 => (2, 0, 2),
        2 => (2, 1, 2),
        3 => (3, 0, 3),
        4 => (3, 2, 3),
        5 => (4, 0, 6),
        6 => (6, 0, 7),
        7 => (4, 3, 6),
        8 => (6, 4, 7),
        _ => {
            return Err(format!(
                "invalid geometry runtime primitive {primitive_topology}"
            ))
        }
    };
    let (index_type, index_buffer) = indexed.unwrap_or((dxil_metal::runtime::NON_INDEXED_DRAW, 0));
    let mut info = RuntimeDrawInfo {
        index_type,
        index_buffer,
        primitive_topology,
        // The draw instance count controls the object grid height. Each
        // primitive in each row launches the shader's declared GS count.
        gs_instance_count: u16::try_from(emu.instance_count)
            .map_err(|_| "geometry shader instance count out of range")?,
        threads_per_patch: vertices as u8,
        input_control_points_per_patch: vertices as u16,
        ..Default::default()
    };
    if emu.native_fetch.is_some() {
        let StageInfo::Geometry {
            input_primitive, ..
        } = emu.gs.reflection.info
        else {
            return Err("missing native geometry reflection".into());
        };
        if input_primitive != primitive || topology >= d3d::PATCHLIST_1 {
            return Err(format!("geometry input primitive {input_primitive} conflicts with draw topology {topology}"));
        }
        // Compare raw indices before applying BaseVertexLocation. D3D11
        // enables the width-specific cut even for lists and adjacency.
        let cut = match (index_type, strip_cut) {
            (0, _) | (_, 0) => 0,
            (1, 1) => 0xffff,
            (2, 2) => u32::MAX,
            _ => {
                return Err(
                    "native geometry requires the cut value to match the index width".into(),
                )
            }
        };
        let complete = primitive_count(topology, count) as u32;
        return Ok(Grid {
            info,
            native_cut: Some(cut),
            groups: if cut != 0 && complete != 0 {
                count
            } else {
                complete
            },
            object_threads: 1,
            mesh_threads: 1,
        });
    }

    // IRRuntime4Draw[Indexed]PrimitivesGeometryEmulation payload limits.
    let mesh_threads = emu.max_input_primitives_per_mesh_threadgroup.max(1);
    let by_payload = (16384 - 32) / emu.vertex_output_size_in_bytes.max(16) / vertices;
    let by_amplification = crate::mesh::MAX_MESH_GRID_THREADGROUPS.saturating_mul(mesh_threads);
    let patches = by_payload.min(by_amplification).min(256 / vertices).max(1);
    let stride = patches * vertices;
    info.max_input_primitives_per_mesh_threadgroup = mesh_threads as u16;
    info.object_threadgroup_vertex_stride = stride as u16;
    info.mesh_threadgroup_primitive_stride = mesh_threads as u16;
    info.patches_per_object_threadgroup = patches as u16;
    Ok(Grid {
        info,
        native_cut: None,
        groups: count.saturating_sub(overlap).div_ceil(stride),
        object_threads: stride + overlap,
        mesh_threads,
    })
}

impl Grid {
    /// The GPU grid expander rounds up. The object entry drops incomplete
    /// primitives, including those straddling a restart.
    fn indirect_stride(&self) -> u32 {
        if self.native_cut != Some(0) || matches!(self.info.primitive_topology, 2 | 4 | 7) {
            1
        } else if self.info.primitive_topology == 8 {
            2
        } else {
            self.info.threads_per_patch.into()
        }
    }

    /// With restart, reserve one prefix per 64 indices plus a sentinel. For
    /// indirect draws the view bounds the scratch even with GPU-only arguments.
    pub fn upload(
        &self,
        list: &CommandList,
        ring: &mut UploadRing,
        index_bytes: u32,
        max_indices: u32,
    ) -> Result<(u64, Option<u64>), String> {
        let Some(cut) = self.native_cut else {
            return Ok((ring.upload(&self.info.to_bytes(), 16)?, None));
        };
        let mut bytes = [0u8; 40];
        bytes[..24].copy_from_slice(&self.info.to_bytes());
        bytes[4..8].copy_from_slice(&index_bytes.to_le_bytes());
        // validate_native_draw checked equal layer counts on the effective
        // attachments. Native meshes use two otherwise unused ushort fields
        // to select a legal layer and suppress disabled viewport slots.
        let (rtvs, count) = list.effective_rtvs();
        let layers = rtvs[..count]
            .iter()
            .chain(list.gfx.dsv.iter())
            .find(|v| v.resource != 0)
            .map_or(1, |v| v.slices.max(1));
        let layers = u16::try_from(layers).map_err(|_| "too many geometry target layers")?;
        bytes[12..14].copy_from_slice(&layers.to_le_bytes());
        bytes[14..16].copy_from_slice(&(list.gfx.viewports.len() as u16).to_le_bytes());
        let prepare = if cut == 0 {
            None
        } else {
            let width = if self.info.index_type == 1 { 2 } else { 4 };
            let limit = max_indices.min(index_bytes / width);
            let tiles = limit.div_ceil(dxil_metal::native_dxil::geometry::ASSEMBLY_THREADS as u32);
            let (map, _) = ring.alloc((tiles as usize + 1) * 16, 16)?;
            bytes[24..32].copy_from_slice(&map.to_le_bytes());
            bytes[32..36].copy_from_slice(&cut.to_le_bytes());
            bytes[36..40].copy_from_slice(&1u32.to_le_bytes());
            let va = ring.upload(&bytes, 16)?;
            bytes[36..40].fill(0);
            Some(va)
        };
        Ok((ring.upload(&bytes, 16)?, prepare))
    }
}

impl CommandList {
    pub(super) fn geometry_vertices(
        &self,
        emu: &GeometryEmulation,
        ring: &mut UploadRing,
    ) -> Result<u64, String> {
        let mut bytes = [0u8; 31 * 16 + 32 * 16];
        for (dst, &(addr, length, stride)) in
            bytes[..31 * 16].chunks_exact_mut(16).zip(&self.gfx.vbs)
        {
            let view = dxil_metal::runtime::RuntimeVertexBuffer {
                addr,
                length,
                stride,
            };
            dst.copy_from_slice(&view.to_bytes());
        }
        if let Some(fetch) = &emu.native_fetch {
            bytes[31 * 16..].copy_from_slice(fetch.bytes());
            ring.upload(&bytes, 16)
        } else {
            ring.upload(&bytes[..31 * 16], 16)
        }
    }
}
