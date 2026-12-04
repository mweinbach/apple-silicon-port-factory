//! Object and mesh adapters for Direct3D geometry. Vertex pulling is also
//! usable by other pre-raster stages. Keep the draw-time input layout out of
//! the stage library key. Both the validation and bytes come from VertexFetch.

mod fetch;

pub use fetch::{VertexFetch, VERTEX_FETCH_MSL};

/// Link pre-raster stages by the physical DXIL signature register and column.
/// Bits, including signed integers and floating point, travel unchanged.
pub const REGISTER_MSL: &str = r#"
#ifndef PF_REGISTERS_DEFINED
#define PF_REGISTERS_DEFINED
struct PFRegisters { uint4 row[32]; };
static_assert(sizeof(PFRegisters) == 512, "pre-raster register ABI");
#endif
"#;
