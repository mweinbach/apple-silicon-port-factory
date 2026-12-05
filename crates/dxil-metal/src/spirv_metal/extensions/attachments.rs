//! Vulkan input attachments on a native Metal render pass.
//!
//! A shader specifies descriptor and input indices, but only pass state can
//! say which aspect is bound or whether a previous fragment can write it.
//! The default translation requires separate, immutable color inputs. Select
//! depth views and in-pass programmable blending explicitly. Every consumer
//! must honor [Requirements], including when loading a cached library.

mod lower;
mod metal;

#[cfg(test)]
pub(in crate::spirv_metal) mod tests;

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{Extension, ExtensionOutput};
use crate::spirv_metal::{
    unsupported, ImageClass, ImageDimension, MetalBindingType, MetalSlot, ScalarKind,
};
use crate::Error;

pub(super) use lower::lower;

/// Key in ShaderTranslation::requirements and in the cached reflection JSON.
/// The value is a JSON-encoded [Requirements].
pub const REQUIREMENT: &str = "input-attachments-v1";

/// Pipeline choices in the original Vulkan (descriptor set, binding) namespace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// Use 2D array views indexed by the actual render target array index.
    /// Otherwise bind a single 2D view of the layer being rendered.
    pub layered: bool,
    /// Unspecified descriptors require [Source::StoredColor].
    pub sources: BTreeMap<(u32, u32), Source>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// Stored and visible at a pass boundary, with no overlapping writes.
    StoredColor,
    /// As above, using the depth aspect of a real depth texture.
    StoredDepth,
    /// Read this Metal color attachment in raster order. Requires single
    /// sampling, preserved tile contents and programmable blending support.
    FramebufferColor(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Numeric {
    Float,
    Sint,
    Uint,
}

impl Numeric {
    fn kind(self) -> ScalarKind {
        match self {
            Self::Float => ScalarKind::Float,
            Self::Sint => ScalarKind::Sint,
            Self::Uint => ScalarKind::Uint,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub set: u32,
    pub binding: u32,
    /// None is the unnumbered dynamic rendering depth attachment.
    pub input_attachment_index: Option<u32>,
    pub numeric: Numeric,
    pub multisampled: bool,
    pub source: Source,
    /// None for framebuffer fetch. Stored views use the final BindingPlan slot.
    pub texture_slot: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Requirements {
    pub layered: bool,
    pub inputs: Vec<Input>,
}

/// State resolved from the current subpass or dynamic rendering mapping AND
/// the matching descriptor view. The host must establish view identity, format
/// compatibility, preservation and visibility before reporting this state.
#[derive(Clone, Copy, Debug)]
pub struct PassView {
    pub input_attachment_index: Option<u32>,
    pub source: Source,
    pub numeric: Numeric,
    pub samples: u32,
    pub layers: u32,
    pub overlaps_writes: bool,
}

/// Only ordinary, untransformed, single-pixel framebuffer coordinates are
/// supported. Reject multiview, rate/density maps and render transforms.
#[derive(Clone, Debug)]
pub struct Pass {
    pub layers: u32,
    pub ordinary_pixel_coordinates: bool,
    pub views: BTreeMap<(u32, u32), PassView>,
}

impl Requirements {
    /// Check the pass-dependent part of this ABI. The encoder still owns
    /// synchronization, device limits and the rest of the reflected bindings.
    pub fn check_pass(&self, pass: &Pass) -> Result<(), Error> {
        if !pass.ordinary_pixel_coordinates
            || pass.layers == 0
            || (!self.layered && pass.layers != 1)
        {
            return Err(unsupported(
                "input attachment framebuffer coordinates or layers",
            ));
        }
        let mut descriptors = BTreeSet::new();
        let mut indices = BTreeSet::new();
        let mut colors = BTreeSet::new();
        let mut textures = BTreeSet::new();
        for input in &self.inputs {
            let key = (input.set, input.binding);
            let bad = || unsupported(format!("incompatible input attachment view at {key:?}"));
            let view = pass.views.get(&key).ok_or_else(bad)?;
            if !descriptors.insert(key)
                || !indices.insert(input.input_attachment_index)
                || view.input_attachment_index != input.input_attachment_index
                || view.source != input.source
                || view.numeric != input.numeric
                || !view.samples.is_power_of_two()
                || view.samples > 64
                || (view.samples > 1) != input.multisampled
                || view.layers < pass.layers
                || (input.input_attachment_index.is_none() && input.source != Source::StoredDepth)
            {
                return Err(bad());
            }
            match (input.source, input.texture_slot) {
                (Source::FramebufferColor(c), None)
                    if c < 8 && colors.insert(c) && !input.multisampled => {}
                (Source::StoredColor | Source::StoredDepth, Some(slot))
                    if !view.overlaps_writes
                        && (input.source != Source::StoredDepth
                            || input.numeric == Numeric::Float)
                        && slot < 128
                        && textures.insert(slot) => {}
                _ => return Err(bad()),
            }
        }
        Ok(())
    }
}

struct Attachments {
    requirements: Requirements,
    // Unique temporary flat locations. Naga has no color-fetch or layer input.
    attributes: BTreeMap<u32, metal::Attribute>,
}

impl Extension for Attachments {
    fn emit(&self, out: &mut ExtensionOutput<'_>) -> Result<(), Error> {
        let mut plan = Requirements {
            layered: self.requirements.layered,
            inputs: Vec::new(),
        };
        for mut input in self.requirements.inputs.iter().cloned() {
            if matches!(input.source, Source::FramebufferColor(_)) {
                plan.inputs.push(input);
                continue;
            }
            let multi = input.multisampled;
            let class = match input.source {
                Source::StoredDepth => ImageClass::Depth { multi },
                _ => ImageClass::Sampled {
                    kind: input.numeric.kind(),
                    multi,
                },
            };
            let expected = MetalBindingType::Texture {
                dimension: ImageDimension::D2,
                arrayed: plan.layered,
                class,
            };
            let mut found = out
                .bindings
                .resources
                .iter()
                .filter(|r| (r.source.space, r.source.slot) == (input.set, input.binding));
            // A specialization or dead branch can eliminate a stored input.
            let Some(binding) = found.next() else {
                continue;
            };
            let MetalSlot::Texture(slot) = binding.slot else {
                return Err(unsupported("input attachment lost its texture slot"));
            };
            if found.next().is_some() || binding.ty != expected || binding.combined {
                return Err(unsupported(
                    "input attachment changed type or aliases another descriptor",
                ));
            }
            input.texture_slot = Some(slot);
            plan.inputs.push(input);
        }
        for (&location, &attribute) in &self.attributes {
            metal::bind(out, location, attribute)?;
        }
        let json = serde_json::to_string(&plan)
            .map_err(|e| Error::InvalidInput(format!("input attachment requirements: {e}")))?;
        out.requirements.insert(REQUIREMENT.into(), json);
        Ok(())
    }
}
