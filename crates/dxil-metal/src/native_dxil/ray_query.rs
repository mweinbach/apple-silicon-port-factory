//! DXR inline queries use the same top-level structure as the runtime's
//! acceleration structure build, clone and refit paths.
use super::{ir::Shader, ResourceKind};

/// MSL declaration shared by inline queries and ray stages. A D3D TLAS GPU
/// address points at this header. The Metal resource ID is its first word.
/// Index `contributions` by Metal instance ID (the array index), never user ID.
pub const ACCELERATION_STRUCTURE_MSL: &str = include_str!("ray_query/acceleration.metal");

pub(super) fn has_scene(ir: &Shader) -> bool {
    ir.resources
        .iter()
        .any(|r| r.kind == ResourceKind::AccelerationStructure)
}

#[cfg(test)]
mod tests;
