//! SPV_ARM_tensors on direct Metal buffer slots. The header belongs to this
//! adapter. A VkTensorViewARM cannot be bound as a storage buffer verbatim.

mod lower;

use super::{Extension, ExtensionOutput};
use crate::spirv_metal::{spv, unsupported, MetalSlot, ResourceAccess};
use crate::Error;
use serde::{Deserialize, Serialize};
use spirv::{Capability, Op};
use std::collections::BTreeMap;

pub const REQUIREMENT: &str = "arm_tensor";
pub const SCHEMA: &str = "arm_tensor/v1";
const MAX_RANK: u32 = 32;

fn invalid(reason: impl std::fmt::Display) -> Error {
    Error::InvalidInput(format!("SPV_ARM_tensors: {reason}"))
}

/// v1 accepts linear, non-null, single-component views without conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Format {
    R32Sfloat,
    R32Uint,
    R32Sint,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TensorBinding {
    pub variable_id: u32,
    pub set: u32,
    pub binding: u32,
    pub buffer: u8,
    pub size_index: u32,
    pub rank: u32,
    pub format: Format,
    pub payload_offset_bytes: u32,
    pub writable: bool,
}

impl TensorBinding {
    /// Build the complete shader-visible buffer. Pass its byte length in the
    /// ordinary reflected sizes table at `size_index`. The payload includes
    /// padding. Read it back at `payload_offset_bytes` after the last writer.
    pub fn pack(
        &self,
        format: Format,
        dimensions: &[u32],
        byte_strides: Option<&[u64]>,
        payload: &[u8],
    ) -> Result<Vec<u8>, Error> {
        let rank = self.rank as usize;
        if self.format != format
            || !(1..=MAX_RANK).contains(&self.rank)
            || self.payload_offset_bytes != self.rank * 8
            || dimensions.len() != rank
            || byte_strides.is_some_and(|s| s.len() != rank)
        {
            return Err(invalid("view format, rank or header mismatch"));
        }
        let mut strides = vec![0u32; rank];
        let mut span = 4u64;
        let mut last = 4u64;
        for axis in (0..rank).rev() {
            let dim = u64::from(dimensions[axis]);
            let bytes = byte_strides.map_or(span, |s| s[axis]);
            if dim == 0
                || bytes < span
                || !bytes.is_multiple_of(4)
                || (axis == rank - 1 && bytes != 4)
            {
                return Err(invalid(
                    "empty, overlapping or misaligned tensor dimensions",
                ));
            }
            span = bytes
                .checked_mul(dim)
                .filter(|&n| n <= u32::MAX.into())
                .ok_or_else(|| invalid("tensor exceeds 32-bit byte range"))?;
            last += (dim - 1) * bytes;
            strides[axis] = (bytes / 4) as u32;
        }
        let len = payload.len();
        if !len.is_multiple_of(4)
            || (len as u64) < last
            || len > (u32::MAX - self.payload_offset_bytes) as usize
        {
            return Err(invalid("payload does not fit tensor layout or sizes table"));
        }
        let mut bytes = Vec::with_capacity(self.payload_offset_bytes as usize + len);
        for n in dimensions.iter().chain(&strides) {
            bytes.extend(n.to_le_bytes());
        }
        bytes.extend_from_slice(payload);
        Ok(bytes)
    }
}

/// The ordinary binding plan also carries push constants, sizes and non-tensor
/// resources. Preserve it with this entry-specific interpretation of the slots.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interface {
    pub schema: String,
    pub dimensions: String,
    pub strides: String,
    pub sizes_buffer: u8,
    pub sizes_word_count: u32,
    pub buffers: Vec<TensorBinding>,
}

impl Interface {
    pub fn parse(text: &str) -> Result<Self, Error> {
        let layout: Self = serde_json::from_str(text).map_err(invalid)?;
        if layout.schema != SCHEMA
            || layout.dimensions != "u32_le_outermost_first"
            || layout.strides != "u32_le_elements_after_dimensions"
            || layout.buffers.is_empty()
            || layout.sizes_buffer >= 31
        {
            return Err(invalid("unsupported tensor buffer interface"));
        }
        let mut slots = std::collections::BTreeSet::from([layout.sizes_buffer]);
        let mut sizes = std::collections::BTreeSet::new();
        let mut bindings = std::collections::BTreeSet::new();
        for b in &layout.buffers {
            if b.buffer >= 31
                || b.variable_id == 0
                || !slots.insert(b.buffer)
                || !sizes.insert(b.size_index)
                || b.size_index >= layout.sizes_word_count
                || !bindings.insert((b.set, b.binding))
                || !(1..=MAX_RANK).contains(&b.rank)
                || b.payload_offset_bytes != 8 * b.rank
            {
                return Err(invalid("inconsistent tensor slot, rank or size index"));
            }
        }
        Ok(layout)
    }
}

struct Tensors(BTreeMap<(u32, u32), (u32, u32, Format)>);

impl Extension for Tensors {
    fn emit(&self, out: &mut ExtensionOutput<'_>) -> Result<(), Error> {
        let mut buffers = Vec::new();
        for resource in &out.bindings.resources {
            let (set, binding) = (resource.source.space, resource.source.slot);
            let Some(&(variable_id, rank, format)) = self.0.get(&(set, binding)) else {
                continue;
            };
            let (MetalSlot::Buffer(buffer), Some(array)) = (resource.slot, resource.runtime_array)
            else {
                return Err(unsupported("tensor lacks a direct storage buffer"));
            };
            if resource.combined || array.stride != 4 || array.offset != rank * 8 {
                return Err(unsupported("tensor storage layout mismatch"));
            }
            buffers.push(TensorBinding {
                variable_id,
                set,
                binding,
                buffer,
                rank,
                format,
                size_index: array.size_index,
                payload_offset_bytes: array.offset,
                writable: resource.access.contains(ResourceAccess::WRITE),
            });
        }
        if buffers.is_empty() {
            return Err(unsupported(
                "selected entry has no active tensor descriptor",
            ));
        }
        let interface = Interface {
            schema: SCHEMA.into(),
            dimensions: "u32_le_outermost_first".into(),
            strides: "u32_le_elements_after_dimensions".into(),
            sizes_buffer: out
                .bindings
                .sizes_buffer
                .ok_or_else(|| invalid("missing sizes buffer"))?,
            sizes_word_count: out.bindings.sizes_word_count,
            buffers,
        };
        let json = serde_json::to_string(&interface).map_err(invalid)?;
        Interface::parse(&json)?;
        out.requirements.insert(REQUIREMENT.into(), json);
        Ok(())
    }
}

pub(super) fn lower(
    words: &mut Vec<u32>,
    _values: &BTreeMap<String, f64>,
    extensions: &mut Vec<Box<dyn Extension>>,
) -> Result<(), Error> {
    if !spv::instructions(words).any(|(_, op, w)| {
        op == Some(Op::Capability) && w.get(1) == Some(&(Capability::TensorsARM as u32))
    }) {
        return Ok(());
    }
    let (rewritten, tensors) = lower::rewrite(words)?;
    *words = rewritten;
    extensions.push(Box::new(tensors));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the offline tensor stage inputs and spirv-val"]
    fn validate_normalized_tensor_stages() {
        let dir = std::path::PathBuf::from(std::env::var_os("PORT_TEST_TENSOR_DIR").unwrap());
        let val = std::env::var_os("PORT_TEST_SPIRV_VAL").unwrap();
        for name in ["pre", "post", "two", "three", "edges", "vertex", "fragment"] {
            let original = std::fs::read(dir.join(format!("{name}.spv"))).unwrap();
            let (normalized, _) = lower::rewrite(&spv::words(&original).unwrap()).unwrap();
            let file = dir.join(format!("{name}.normalized.spv"));
            std::fs::write(
                &file,
                normalized
                    .iter()
                    .flat_map(|n| n.to_le_bytes())
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            for target in ["vulkan1.3", "vulkan1.4"] {
                let output = std::process::Command::new(&val)
                    .args(["--target-env", target])
                    .arg(&file)
                    .output()
                    .unwrap();
                assert!(
                    output.status.success(),
                    "{name} {target}: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
        }
    }
}
