//! Native binding contract. Keep TLAS instance, BLAS geometry, and primitive
//! order identical to Vulkan. Build static triangles and/or boxes with their
//! original opacity and duplicate-invocation policy. Retain all allocations
//! and make the header, offsets, TLAS and referenced BLASes resident. Order
//! builds and writes before traversal, including refits on subsequent uses.

use super::{invalid, Error};
use crate::{ShaderReflection, ShaderStage};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Key in the stage requirements map. The value is JSON [Requirements].
pub const REQUIREMENT: &str = "ray_query.v1";
pub const HEADER_BYTES: usize = 64;
pub const HEADER_ALIGNMENT: u32 = 16;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Descriptor {
    pub set: u32,
    pub binding: u32,
    pub buffer: u8,
}

/// Every [Descriptor] names a read-only Metal device buffer in the original
/// set/binding namespace. Device address operands use the same header by GPU
/// address. Both require a ray-tracing-capable device. See [encode_header].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Requirements {
    pub descriptors: Vec<Descriptor>,
    pub device_addresses: bool,
    pub reads_sbt_offset: bool,
    pub ray_tracing_from_render: bool,
    pub layout: Layout,
}

/// Static two-level scene. Each instance ordinal is its Vulkan instance ID.
/// Its user ID is the Vulkan custom index. Offsets are u32s indexed by ordinal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Layout {
    #[serde(rename = "static_tlas64")]
    StaticTlas,
}

impl Requirements {
    /// Recover the scene obligations from a compiled or cached stage. Reject
    /// ambiguous slots and disagreement with ordinary binding reflection.
    /// The artifact must be trusted and all *other* requirements honored too.
    pub fn from_reflection(reflection: &ShaderReflection) -> Result<Self, Error> {
        let json: serde_json::Value = serde_json::from_str(&reflection.json).map_err(invalid)?;
        let text = json["requirements"][REQUIREMENT]
            .as_str()
            .ok_or_else(|| invalid("missing ray query contract"))?;
        let r: Self = serde_json::from_str(text).map_err(invalid)?;
        let render = match reflection.stage {
            ShaderStage::Vertex | ShaderStage::Fragment => true,
            ShaderStage::Compute => false,
            _ => return Err(invalid("unsupported ray query stage")),
        };
        if r.ray_tracing_from_render != render || json["stage"] != format!("{:?}", reflection.stage)
        {
            return Err(invalid("ray query stage mismatch"));
        }
        let bindings = json["bindings"]
            .as_array()
            .ok_or_else(|| invalid("missing bindings"))?;
        let mut seen = BTreeSet::new();
        for d in &r.descriptors {
            let mut matches = bindings.iter().filter(|b| {
                (b["set"] == d.set && b["binding"] == d.binding)
                    || (b["metal"] == "buffer" && b["index"] == d.buffer)
            });
            let b = matches
                .next()
                .ok_or_else(|| invalid("missing TLAS binding"))?;
            if !seen.insert((d.set, d.binding))
                || matches.next().is_some()
                || d.buffer >= 31
                || b["metal"] != "buffer"
                || b["index"] != d.buffer
                || b["set"] != d.set
                || b["binding"] != d.binding
                || b["class"] != "Srv"
                || b["min_bytes"] != HEADER_BYTES
                || b["alignment"] != HEADER_ALIGNMENT
                || b["read"] != true
                || b["write"] != false
                || b["atomic"] != false
                || b["combined"] == true
                || b["descriptor_array"] == true
            {
                return Err(invalid("TLAS contract disagrees with reflection"));
            }
        }
        Ok(r)
    }
}

/// One active Vulkan instance translated to an indirect Metal BLAS. For an
/// inactive instance keep its ordinal, use a resident dummy BLAS and mask 0.
#[derive(Clone, Copy, Debug)]
pub struct Instance {
    /// Original row-major Vulkan object-to-world transform.
    pub transform: [[f32; 4]; 3],
    pub custom_index: u32,
    pub mask: u8,
    /// Vulkan cull-disable, flip-facing, force-opaque and force-nonopaque bits.
    pub flags: u32,
    pub sbt_offset: u32,
    pub blas_resource_id: u64,
}

impl Instance {
    /// MTLIndirectAccelerationStructureInstanceDescriptor as 18 little-endian
    /// words. Use the default column-major Metal transform layout. The first
    /// four instance option bits match Vulkan. Set the Metal function table
    /// offset to zero because inline traversal invokes no intersection shader.
    pub fn metal_descriptor(&self) -> Result<[u32; 18], Error> {
        if self.flags & !15 != 0
            || self.flags & 12 == 12
            || self.blas_resource_id == 0
            || self.custom_index > 0xff_ffff
            || self.sbt_offset > 0xff_ffff
            || self.transform.iter().flatten().any(|v| !v.is_finite())
        {
            return Err(invalid("invalid or unsupported static TLAS instance"));
        }
        let mut words = [0; 18];
        for (row, values) in self.transform.iter().enumerate() {
            for (column, v) in values.iter().enumerate() {
                words[3 * column + row] = v.to_bits().to_le();
            }
        }
        words[12..].copy_from_slice(
            &[
                self.flags,
                self.mask.into(),
                0,
                self.custom_index,
                self.blas_resource_id as u32,
                (self.blas_resource_id >> 32) as u32,
            ]
            .map(u32::to_le),
        );
        Ok(words)
    }
}

/// Allocation size for [encode_header], including the instance offset array.
pub fn scene_bytes(instance_count: usize) -> Result<usize, Error> {
    instance_count
        .checked_mul(4)
        .and_then(|n| n.checked_add(HEADER_BYTES))
        .ok_or_else(|| invalid("TLAS record size overflow"))
}

/// Encode the 64-byte PFAccelerationStructure header and adjacent offset
/// array directly into a shared allocation. Pass its final bound GPU address,
/// the built TLAS's gpuResourceID and the exact ordered instance list.
pub fn encode_header(
    dst: &mut [u8],
    address: u64,
    tlas_id: u64,
    instances: &[Instance],
) -> Result<(), Error> {
    let size = scene_bytes(instances.len())?;
    if dst.len() < size
        || address == 0
        || !address.is_multiple_of(HEADER_ALIGNMENT.into())
        || address.checked_add(size as u64).is_none()
        || tlas_id == 0
    {
        return Err(invalid("invalid TLAS allocation, address or resource ID"));
    }
    for instance in instances {
        instance.metal_descriptor()?;
    }
    dst[..8].copy_from_slice(&tlas_id.to_le_bytes());
    dst[8..16].copy_from_slice(&(address + HEADER_BYTES as u64).to_le_bytes());
    dst[16..HEADER_BYTES].fill(0); // Reserved by the shared header ABI.
    for (word, instance) in dst[HEADER_BYTES..size].chunks_exact_mut(4).zip(instances) {
        word.copy_from_slice(&instance.sbt_offset.to_le_bytes());
    }
    Ok(())
}
