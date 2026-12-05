//! Additional SPIR-V lowerings use the same validation, specialization,
//! reflection and Apple producer as ordinary modules. An extension must
//! describe every extra host contract in its emitted requirements.

use std::collections::BTreeMap;

use super::{BindingOptions, BindingPlan, MslCompileOptions, PreparedShader, ShaderOptions};
use crate::{Error, StageInfo};

pub mod address;
pub mod arrays;
pub mod attachments;
pub mod image;
pub mod query;
pub mod tensor;

pub struct ExtensionOutput<'a> {
    pub prepared: &'a PreparedShader<'a>,
    pub options: &'a ShaderOptions,
    /// Requested layout, in the source descriptor namespace.
    pub layout: &'a BindingOptions,
    pub msl: MslCompileOptions,
    pub metal_function_name: &'a str,
    pub msl_source: &'a mut String,
    /// Final slots, with original descriptor identities restored.
    pub bindings: &'a mut BindingPlan,
    pub stage_info: &'a mut StageInfo,
    /// Use distinct keys across extensions. Each extension receives its own map.
    pub requirements: &'a mut BTreeMap<String, String>,
}

pub(super) trait Extension: Send + Sync {
    /// Only the descriptor-array lowering supplies a table ABI for BindingArray.
    fn descriptor_arrays(&self) -> bool {
        false
    }

    /// Already normalized pairs. Each sampler variable ID needs a private
    /// importer binding. Allocate these together with the ordinary pairs.
    fn paired_samplers(&self) -> &[(naga::ResourceBinding, u32)] {
        &[]
    }

    /// Finish lowering before the complete module is validated.
    fn after_import(&self, _module: &mut naga::Module) -> Result<(), Error> {
        Ok(())
    }

    /// Finish emission and record the obligations for the stage consumer.
    fn emit(&self, out: &mut ExtensionOutput<'_>) -> Result<(), Error>;
}

/// Register lowerings here in normalization order. Input is native-endian,
/// with checked header and instruction lengths. Only remove semantics once
/// their implementation has taken ownership. A decline must propagate.
pub(super) fn lower(
    words: &mut Vec<u32>,
    values: &BTreeMap<String, f64>,
    inputs: &attachments::Options,
) -> Result<Vec<Box<dyn Extension>>, Error> {
    let mut extensions = Vec::new();
    attachments::lower(words, inputs, &mut extensions)?;
    tensor::lower(words, values, &mut extensions)?;
    query::lower(words, values, &mut extensions)?;
    address::lower(words, values, &mut extensions)?;
    image::lower(words, values, &mut extensions)?;
    arrays::lower(words, values, &mut extensions)?;
    Ok(extensions)
}
