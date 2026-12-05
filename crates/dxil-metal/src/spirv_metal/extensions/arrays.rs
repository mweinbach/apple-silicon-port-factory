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
mod lengths;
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
    StorageImage(StorageAccess),
    Sampler,
}

struct Arrays {
    image_helpers: BTreeMap<String, ResourceBinding>,
    paired_samplers: Vec<(ResourceBinding, u32)>,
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

    fn paired_samplers(&self) -> &[(ResourceBinding, u32)] {
        &self.paired_samplers
    }

    fn after_import(&self, module: &mut naga::Module) -> Result<(), Error> {
        // Naga's SPIR-V reader recognizes opaque binding arrays but treats
        // arrays of blocks as contiguous data. Reclassify just the descriptor
        // variable. Its struct and all member offsets remain the shader's.
        let mut tails = BTreeMap::new();
        let mut image_access = BTreeMap::new();
        for (_, var) in module.global_variables.iter_mut() {
            let Some(rb) = var.binding else { continue };
            if let Some([(Kind::StorageImage(access), _)]) = self.source.get(&rb).map(Vec::as_slice)
            {
                let TypeInner::BindingArray { base, .. } = module.types[var.ty].inner else {
                    return Err(invalid("missing storage image table"));
                };
                image_access
                    .entry(base)
                    .and_modify(|a| *a |= *access)
                    .or_insert(*access);
                continue;
            }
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
            if module.types[base]
                .inner
                .needs_host_buffer_byte_size(&module.types)
            {
                // Such a type cannot be an ordinary array, even if unused.
                // Replace in place so pointer types see the corrected base.
                tails.insert(var.ty, TypeInner::BindingArray { base, size });
                continue;
            }
            var.ty = module.types.insert(
                naga::Type {
                    name: None,
                    inner: TypeInner::BindingArray { base, size },
                },
                module.types.get_span(var.ty),
            );
        }
        // The reader applies image permissions only to direct globals.
        // Update each indirect element type and its helper arguments
        // together. If several bindings share the type, require a Metal
        // view supporting their union. Their actual operations stay intact.
        for (ty, access) in image_access {
            let mut new = module.types[ty].clone();
            let TypeInner::Image {
                class: naga::ImageClass::Storage { access: a, .. },
                ..
            } = &mut new.inner
            else {
                return Err(invalid("expected typed storage image"));
            };
            if !a.is_empty() || access.is_empty() {
                return Err(unsupported("storage image access mismatch"));
            }
            *a = access;
            if module.types.get(&new).is_some() {
                new.name = Some(format!("indirect_image_{}", ty.index()));
                if module.types.get(&new).is_some() {
                    return Err(unsupported("ambiguous indirect storage image type"));
                }
            }
            module.types.replace(ty, new);
        }
        import::images::restore(module, &self.image_helpers)?;
        // The pinned writer derives storage access from a global. It cannot
        // print a storage image passed by value across an arbitrary call.
        for (_, f) in module.functions.iter() {
            if f.arguments
                .iter()
                .map(|a| a.ty)
                .chain(f.result.iter().map(|r| r.ty))
                .any(|ty| {
                    matches!(
                        module.types[ty].inner,
                        TypeInner::Image {
                            class: naga::ImageClass::Storage { .. },
                            ..
                        }
                    )
                })
            {
                return Err(unsupported("storage image function parameter or return"));
            }
        }
        let compact = !tails.is_empty();
        for (ty, inner) in tails {
            let new = naga::Type {
                name: module.types[ty].name.clone(),
                inner,
            };
            if module.types.get(&new).is_some() {
                return Err(unsupported("duplicate runtime block array type"));
            }
            module.types.replace(ty, new);
        }
        if compact {
            // Import leaves anonymous SPIR-V OpTypePointer declarations to
            // the old arrays. No Naga expression uses pointers to whole
            // binding arrays. Discard these obsolete types before validation
            // while retaining every function, global and entry point.
            naga::compact::compact(module, naga::compact::KeepUnused::Yes);
        }
        check_strides(module)
    }

    fn emit(&self, out: &mut ExtensionOutput<'_>) -> Result<(), Error> {
        lengths::lower(out)?;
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
                        (
                            Kind::Image | Kind::StorageImage(_),
                            MetalBindingType::Texture { .. }
                        ) | (Kind::Sampler, MetalBindingType::Sampler { .. })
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

// The pinned MSL writer uses native C arrays. A larger SPIR-V ArrayStride
// cannot be represented just by reporting it to the host.
fn check_strides(module: &naga::Module) -> Result<(), Error> {
    let mut layouts = naga::proc::Layouter::default();
    layouts.update(module.to_ctx()).map_err(invalid)?;
    let mut seen = std::collections::BTreeSet::new();
    let mut todo = module
        .global_variables
        .iter()
        .filter_map(|(_, g)| match module.types[g.ty].inner {
            TypeInner::BindingArray { base, .. } => Some(base),
            _ => None,
        })
        .collect::<Vec<_>>();
    while let Some(ty) = todo.pop() {
        if !seen.insert(ty) {
            continue;
        }
        match &module.types[ty].inner {
            TypeInner::Array { base, stride, .. } => {
                if *stride != layouts[*base].to_stride() {
                    return Err(unsupported("non-native ArrayStride in descriptor block"));
                }
                todo.push(*base);
            }
            TypeInner::Struct { members, .. } => todo.extend(members.iter().map(|m| m.ty)),
            _ => {}
        }
    }
    Ok(())
}

/// The MSL writer indexes buffer tables through a pointer. A dynamic outer
/// length confuses its data bounds checks with descriptor selection. Give
/// just that pointer the full u32 descriptorCount domain for code generation.
/// No array of this size is allocated. The inspected IR and reflected count
/// keep their actual runtime size. Validate the writer's copy independently.
pub(in crate::spirv_metal) fn writer_module(
    module: &naga::Module,
) -> Result<Option<naga::Module>, Error> {
    let mut copy = None;
    for (_, var) in module.global_variables.iter() {
        let TypeInner::BindingArray {
            base,
            size: ArraySize::Dynamic,
        } = module.types[var.ty].inner
        else {
            continue;
        };
        if !matches!(var.space, AddressSpace::Storage { .. }) {
            continue;
        }
        let m = copy.get_or_insert_with(|| module.clone());
        if matches!(
            m.types[var.ty].inner,
            TypeInner::BindingArray {
                size: ArraySize::Constant(_),
                ..
            }
        ) {
            continue;
        }
        let mut new = m.types[var.ty].clone();
        new.inner = TypeInner::BindingArray {
            base,
            size: ArraySize::Constant(NonZeroU32::MAX),
        };
        if m.types.get(&new).is_some() {
            return Err(unsupported("ambiguous buffer table type"));
        }
        m.types.replace(var.ty, new);
    }
    Ok(copy)
}

#[cfg(test)]
pub(in crate::spirv_metal) mod tests;
