//! Host contract for Metal tier-2 descriptor arrays. Resolve the final Vulkan
//! writes at submission. Retain the resulting tables and all indirect targets
//! and make them resident through completion.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{invalid, DescriptorCount, Error, REQUIREMENT};
use crate::{
    spirv_metal::{ImageClass, MetalBinding, MetalBindingType},
    ResourceType, ShaderReflection,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DescriptorArrays {
    pub tables: Vec<Table>,
    /// Original NonUniform IDs. Metal indexing is per invocation regardless
    /// of the source compiler's placement of these decorations.
    pub non_uniform_ids: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Table {
    pub set: u32,
    pub binding: u32,
    pub buffer: u8,
    pub count: DescriptorCount,
    pub combined: bool,
    pub element: Element,
    /// For a block ending in a runtime array, the stage size buffer holds
    /// a device pointer to one visible byte length per descriptor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lengths: Option<Lengths>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lengths {
    /// First of two aligned u32 words holding the Metal GPU address.
    pub size_word: u32,
    pub offset: u32,
    pub stride: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Element {
    Uniform {
        min_bytes: u64,
        alignment: u32,
    },
    Storage {
        min_bytes: u64,
        alignment: u32,
    },
    Texture {
        dimension: String,
        arrayed: bool,
        sample: String,
        multisampled: bool,
    },
    StorageTexture {
        dimension: String,
        arrayed: bool,
        format: String,
        read: bool,
        write: bool,
    },
    Sampler {
        comparison: bool,
    },
}

impl Element {
    fn matches_binding(&self, r: &serde_json::Value) -> bool {
        match self {
            Self::Uniform {
                min_bytes,
                alignment,
            }
            | Self::Storage {
                min_bytes,
                alignment,
            } => {
                let class = if matches!(self, Self::Uniform { .. }) {
                    r["class"] == "Cbv" && r["write"] == false && r["atomic"] == false
                } else {
                    r["class"] == "Srv" || r["class"] == "Uav"
                };
                class
                    && r["image"].is_null()
                    && r["min_bytes"] == *min_bytes
                    && r["alignment"] == *alignment
                    && alignment.is_power_of_two()
            }
            Self::Sampler { comparison } => {
                r["class"] == "Sampler" && r["comparison"] == *comparison
            }
            Self::Texture {
                dimension,
                arrayed,
                sample,
                multisampled,
            } => {
                r["class"] == "Srv"
                    && r["dimension"] == *dimension
                    && r["arrayed"] == *arrayed
                    && r["multisampled"] == *multisampled
                    && if sample == "Depth" {
                        r["image"] == "depth"
                    } else {
                        r["image"] == "sampled" && r["sample_type"] == *sample
                    }
            }
            Self::StorageTexture {
                dimension,
                arrayed,
                format,
                read,
                write,
            } => {
                r["class"] == (if *write { "Uav" } else { "Srv" })
                    && r["image"] == "storage"
                    && r["dimension"] == *dimension
                    && r["arrayed"] == *arrayed
                    && r["format"] == *format
                    && r["loadable"] == *read
                    && r["storable"] == *write
                    && r["atomic_capable"] == false
            }
        }
    }
}

impl Table {
    pub(super) fn new(r: &MetalBinding, buffer: u8, count: DescriptorCount) -> Result<Self, Error> {
        let min_bytes = r.source.size_bytes;
        let alignment = r.alignment;
        let element = match r.ty {
            MetalBindingType::Buffer if r.source.resource_type == ResourceType::Cbv => {
                Element::Uniform {
                    min_bytes,
                    alignment,
                }
            }
            MetalBindingType::Buffer => Element::Storage {
                min_bytes,
                alignment,
            },
            MetalBindingType::Sampler { comparison } => Element::Sampler { comparison },
            MetalBindingType::Texture {
                dimension,
                arrayed,
                class: ImageClass::Storage { format, access },
            } => Element::StorageTexture {
                dimension: format!("{dimension:?}"),
                arrayed,
                format: format!("{format:?}"),
                read: access.contains(naga::StorageAccess::LOAD),
                write: access.contains(naga::StorageAccess::STORE),
            },
            MetalBindingType::Texture {
                dimension,
                arrayed,
                class,
            } => {
                let (sample, multisampled) = match class {
                    ImageClass::Sampled { kind, multi } => (format!("{kind:?}"), multi),
                    ImageClass::Depth { multi } => ("Depth".into(), multi),
                    ImageClass::Storage { .. } => unreachable!(),
                    ImageClass::External => return Err(invalid("external texture")),
                };
                Element::Texture {
                    dimension: format!("{dimension:?}"),
                    arrayed,
                    sample,
                    multisampled,
                }
            }
        };
        Ok(Self {
            set: r.source.space,
            binding: r.source.slot,
            buffer,
            count,
            combined: r.combined,
            element,
            lengths: r.runtime_array.map(|a| Lengths {
                size_word: a.size_index,
                offset: a.offset,
                stride: a.stride,
            }),
        })
    }
}

impl DescriptorArrays {
    pub(super) fn check_tables(&self) -> Result<(), Error> {
        let mut slots = BTreeSet::new();
        let mut lengths = BTreeSet::new();
        let mut sources = BTreeMap::new();
        for t in &self.tables {
            if let Some(a) = t.lengths {
                if !matches!(t.element, Element::Storage { .. })
                    || a.stride == 0
                    || a.size_word % 2 != 0
                    || !lengths.insert(a.size_word)
                {
                    return Err(invalid("invalid descriptor length table"));
                }
            }
            if t.buffer >= 31 || !slots.insert(t.buffer) {
                return Err(invalid("invalid or duplicate argument buffer slot"));
            }
            let key = (t.set, t.binding);
            let kind = match t.element {
                Element::Texture { .. } => 1,
                Element::Sampler { .. } => 2,
                _ => 4,
            };
            if t.combined && kind == 4 {
                return Err(invalid(
                    "combined descriptor must contain an image and sampler",
                ));
            }
            let (combined, count, seen) = sources.entry(key).or_insert((t.combined, t.count, 0));
            if *combined != t.combined
                || *count != t.count
                || *seen & kind != 0
                || (*seen != 0 && !t.combined)
            {
                return Err(invalid(format!("inconsistent descriptor table at {key:?}")));
            }
            // A selected entry may use only one half of a combined descriptor.
            *seen |= kind;
        }
        Ok(())
    }

    /// Also works on a library reopened by artifact key, without source or tools.
    /// Check agreement with the stage interface. The artifact must be trusted,
    /// including the descriptor counts, and other requirements still apply.
    pub fn from_reflection(reflection: &ShaderReflection) -> Result<Self, Error> {
        let json: serde_json::Value = serde_json::from_str(&reflection.json).map_err(invalid)?;
        let value = json["requirements"][REQUIREMENT]
            .as_str()
            .ok_or_else(|| invalid("missing descriptor array contract"))?;
        let result: Self = serde_json::from_str(value).map_err(invalid)?;
        result.check_tables()?;
        if json["stage"] != format!("{:?}", reflection.stage)
            || json["metal_function"] != reflection.function_name
            || (!result.tables.is_empty() && json["binding_abi"] != "direct-metal-arrays-v1")
        {
            return Err(invalid("descriptor array stage or ABI mismatch"));
        }
        let active = json["bindings"]
            .as_array()
            .ok_or_else(|| invalid("missing reflected bindings"))?;
        let mut buffers = BTreeSet::new();
        for slot in [&json["push_constant_buffer"], &json["sizes_buffer"]]
            .into_iter()
            .filter(|s| !s.is_null())
            .chain(
                active
                    .iter()
                    .filter(|r| r["metal"] == "buffer")
                    .map(|r| &r["index"]),
            )
        {
            if !slot.as_u64().is_some_and(|n| n < 31 && buffers.insert(n)) {
                return Err(invalid("invalid or overlapping reflected buffer slots"));
            }
        }
        let mut sizes = BTreeSet::new();
        for r in active.iter().filter(|r| !r["size_index"].is_null()) {
            let i = r["size_index"]
                .as_u64()
                .ok_or_else(|| invalid("invalid size index"))?;
            let count = if r["descriptor_array"] == true { 2 } else { 1 };
            let end = i
                .checked_add(count)
                .ok_or_else(|| invalid("size index overflow"))?;
            if json["sizes_buffer"].is_null()
                || json["sizes_word_count"].as_u64().is_none_or(|n| end > n)
                || !(i..end).all(|k| sizes.insert(k))
            {
                return Err(invalid("overlapping or out-of-range buffer size fields"));
            }
        }
        if active
            .iter()
            .filter(|r| r["descriptor_array"] == true)
            .count()
            != result.tables.len()
        {
            return Err(invalid("descriptor table count disagrees with reflection"));
        }
        for t in &result.tables {
            if !active.iter().any(|r| {
                r["descriptor_array"] == true
                    && r["metal"] == "buffer"
                    && r["index"] == t.buffer
                    && r["set"] == t.set
                    && r["binding"] == t.binding
                    && r["combined"].as_bool().unwrap_or(false) == t.combined
                    && t.element.matches_binding(r)
                    && match t.lengths {
                        Some(a) => {
                            r["size_index"] == a.size_word
                                && r["array_offset"] == a.offset
                                && r["array_stride"] == a.stride
                        }
                        None => r["size_index"].is_null(),
                    }
            }) {
                return Err(invalid("descriptor table disagrees with reflection"));
            }
        }
        Ok(result)
    }
}
