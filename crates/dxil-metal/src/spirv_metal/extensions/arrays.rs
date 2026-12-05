//! SPIR-V descriptor arrays on Metal tier 2. Each half occupies one buffer
//! slot, independent of the number of descriptors. The selector stays in
//! the original expression, including separate texture and sampler indices.

use std::{collections::BTreeMap, num::NonZeroU32};

use naga::{AddressSpace, ArraySize, ResourceBinding, StorageAccess, TypeInner};
use serde::{Deserialize, Serialize};

use super::{Extension, ExtensionOutput};
use crate::{
    spirv_metal::{unsupported, MetalBindingType, MetalSlot, ResourceAccess},
    Error, ResourceType,
};

mod import;
#[cfg(feature = "metal")]
pub mod metal;
mod tables;
pub use tables::*;

pub const REQUIREMENT: &str = "descriptor_arrays.v1";

fn invalid(reason: impl std::fmt::Display) -> Error {
    Error::InvalidInput(format!("SPIR-V descriptor array: {reason}"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DescriptorCount {
    Fixed(NonZeroU32),
    Runtime,
}

impl DescriptorCount {
    pub(in crate::spirv_metal) fn from_ir(size: ArraySize) -> Result<Self, Error> {
        match size {
            ArraySize::Constant(n) => Ok(Self::Fixed(n)),
            ArraySize::Dynamic => Ok(Self::Runtime),
            ArraySize::Pending(_) => Err(unsupported("unresolved descriptor count")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Uniform,
    Storage(StorageAccess),
    Image,
    Sampler,
}

struct Arrays {
    // A combined descriptor has two entries, selected by element kind.
    source: BTreeMap<ResourceBinding, Vec<(Kind, bool)>>,
    non_uniform: Vec<u32>,
}

pub(super) fn lower(
    words: &mut Vec<u32>,
    _values: &BTreeMap<String, f64>,
    extensions: &mut Vec<Box<dyn Extension>>,
) -> Result<(), Error> {
    if let Some(arrays) = import::lower(words)? {
        extensions.push(Box::new(arrays));
    }
    Ok(())
}

impl Extension for Arrays {
    fn descriptor_arrays(&self) -> bool {
        true
    }

    fn after_import(&self, module: &mut naga::Module) -> Result<(), Error> {
        // Naga's SPIR-V reader recognizes opaque binding arrays but treats
        // arrays of blocks as contiguous data. Reclassify just the descriptor
        // variable. Its struct and all member offsets remain the shader's.
        for (_, var) in module.global_variables.iter_mut() {
            let Some(rb) = var.binding else { continue };
            let Some([(kind @ (Kind::Uniform | Kind::Storage(_)), runtime)]) =
                self.source.get(&rb).map(Vec::as_slice)
            else {
                continue;
            };
            let TypeInner::Array { base, size, .. } = module.types[var.ty].inner else {
                return Err(invalid(format!("expected block array at {rb:?}")));
            };
            if matches!(size, ArraySize::Dynamic) != *runtime
                || !matches!(module.types[base].inner, TypeInner::Struct { .. })
            {
                return Err(invalid(format!("block array type mismatch at {rb:?}")));
            }
            if !var.memory_decorations.is_empty() {
                return Err(unsupported("memory qualifiers on buffer descriptor arrays"));
            }
            // The MSL backend represents buffer elements as device pointers.
            // Expose uniform blocks to it as read-only storage, then restore
            // the original descriptor class in the public plan below.
            let access = match kind {
                Kind::Uniform => StorageAccess::LOAD,
                Kind::Storage(access) => *access,
                _ => unreachable!(),
            };
            var.space = AddressSpace::Storage { access };
            // Binding arrays emit a pointer, never an inline array. For an
            // unsized buffer table the only static limit is Vulkan's u32
            // descriptorCount domain. Naga would otherwise treat the selector
            // as an index into a runtime data member and use its byte length.
            let size = match size {
                ArraySize::Dynamic => ArraySize::Constant(NonZeroU32::MAX),
                other => other,
            };
            var.ty = module.types.insert(
                naga::Type {
                    name: None,
                    inner: TypeInner::BindingArray { base, size },
                },
                module.types.get_span(var.ty),
            );
        }
        Ok(())
    }

    fn emit(&self, out: &mut ExtensionOutput<'_>) -> Result<(), Error> {
        let mut tables = Vec::new();
        for r in &mut out.bindings.resources {
            let Some(ir_count) = r.descriptor_array else {
                continue;
            };
            let rb = ResourceBinding {
                group: r.source.space,
                binding: r.source.slot,
            };
            let candidates = self
                .source
                .get(&rb)
                .ok_or_else(|| invalid(format!("unexpected array at {rb:?}")))?;
            let &(kind, runtime) = candidates
                .iter()
                .find(|(kind, _)| {
                    matches!(
                        (kind, r.ty),
                        (Kind::Image, MetalBindingType::Texture { .. })
                            | (Kind::Sampler, MetalBindingType::Sampler { .. })
                            | (Kind::Uniform | Kind::Storage(_), MetalBindingType::Buffer)
                    )
                })
                .ok_or_else(|| invalid(format!("unexpected descriptor class at {rb:?}")))?;
            let count = if runtime {
                DescriptorCount::Runtime
            } else {
                ir_count
            };
            if kind == Kind::Uniform {
                if r.access
                    .intersects(ResourceAccess::WRITE | ResourceAccess::ATOMIC)
                {
                    return Err(invalid("writable uniform buffer"));
                }
                r.source.resource_type = ResourceType::Cbv;
            }
            let MetalSlot::Buffer(buffer) = r.slot else {
                return Err(invalid("missing argument buffer slot"));
            };
            r.descriptor_array = Some(count);
            tables.push(Table::new(r, buffer, count)?);
        }
        let abi = DescriptorArrays {
            tables,
            non_uniform_ids: self.non_uniform.clone(),
        };
        abi.check_tables()?;
        out.requirements.insert(
            REQUIREMENT.into(),
            serde_json::to_string(&abi).map_err(invalid)?,
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests;
