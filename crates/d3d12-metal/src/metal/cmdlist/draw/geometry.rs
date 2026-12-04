//! Draw shape differs between MSC's batched payload and the native payload.
//! The latter receives exactly one assembled primitive per object group.
use crate::metal::pipeline::GeometryEmulation;
use crate::topology::{d3d, ir_primitive_type, primitive_count};
use dxil_metal::{runtime::RuntimeDrawInfo, StageInfo};

pub(super) struct Grid {
    pub info: RuntimeDrawInfo,
    pub groups: u32,
    pub object_threads: u32,
    pub mesh_threads: u32,
}

pub(super) fn grid(
    emu: &GeometryEmulation,
    topology: u32,
    strip_cut: u32,
    count: u32,
    instances: u32,
    indexed: Option<(u16, u64)>,
) -> Result<Grid, String> {
    let primitive_topology = ir_primitive_type(topology)
        .ok_or_else(|| format!("unsupported geometry-shader topology {topology}"))?;
    let (vertices, overlap, primitive) = match primitive_topology {
        0 => (1, 0, 1),
        1 => (2, 0, 2),
        2 => (2, 1, 2),
        3 => (3, 0, 3),
        4 => (3, 2, 3),
        5 => (4, 0, 6),
        6 => (6, 0, 7),
        7 => (4, 3, 6),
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
        if indexed.is_some() && overlap != 0 && strip_cut != 0 {
            return Err("native geometry indexed strip restart is unsupported".into());
        }
        info.gs_instance_count = emu.instance_count as u16;
        return Ok(Grid {
            info,
            groups: primitive_count(topology, count) as u32,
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
    info.gs_instance_count = instances.min(u32::from(u16::MAX)) as u16;
    info.patches_per_object_threadgroup = patches as u16;
    Ok(Grid {
        info,
        groups: count.saturating_sub(overlap).div_ceil(stride),
        object_threads: stride + overlap,
        mesh_threads,
    })
}
