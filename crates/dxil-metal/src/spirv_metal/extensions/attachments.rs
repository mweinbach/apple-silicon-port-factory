//! Vulkan input attachments on a native Metal render pass.
//!
//! A shader specifies descriptor and input indices, but only pass state can
//! say which aspect is bound or whether a previous fragment can write it.
//! The default translation requires separate, immutable color inputs. Select
//! depth views and in-pass programmable blending explicitly. Every consumer
//! must honor [Requirements], including when loading a cached library.

mod lower;
mod metal;
#[cfg(feature = "metal")]
pub mod native;

#[cfg(test)]
pub(in crate::spirv_metal) mod tests;

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{Extension, ExtensionOutput};
use crate::spirv_metal::{
    unsupported, ImageClass, ImageDimension, MetalBindingType, MetalSlot, ScalarKind,
};
use crate::{Error, ShaderReflection, ShaderStage};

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

impl Input {
    fn class(&self) -> Option<ImageClass> {
        let multi = self.multisampled;
        match self.source {
            Source::FramebufferColor(_) => None,
            Source::StoredDepth => Some(ImageClass::Depth { multi }),
            Source::StoredColor => Some(ImageClass::Sampled {
                kind: self.numeric.kind(),
                multi,
            }),
        }
    }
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
    /// A one-slice array is still a different Metal texture type from 2D.
    pub arrayed: bool,
    pub layers: u32,
    pub overlaps_writes: bool,
}

/// Only ordinary, untransformed, single-pixel framebuffer coordinates are
/// supported. Reject multiview, rate/density maps and render transforms.
#[derive(Clone, Debug)]
pub struct Pass {
    pub layers: u32,
    pub raster_samples: u32,
    /// The source requires and the render pass supplies the necessary
    /// dependencies or raster order for any overlapping color writes.
    pub ordered_color_access: bool,
    pub ordinary_pixel_coordinates: bool,
    pub views: BTreeMap<(u32, u32), PassView>,
}

impl Requirements {
    /// Read the contract from a freshly produced or cache-only library. Check
    /// stored views against the other half of the ABI in the binding plan.
    pub fn from_reflection(reflection: &ShaderReflection) -> Result<Self, Error> {
        let bad = || unsupported("missing or inconsistent input attachment reflection");
        if reflection.stage != ShaderStage::Fragment {
            return Err(bad());
        }
        let json: serde_json::Value = serde_json::from_str(&reflection.json).map_err(|_| bad())?;
        let contract = json["requirements"][REQUIREMENT].as_str().ok_or_else(bad)?;
        let req: Self = serde_json::from_str(contract).map_err(|_| bad())?;
        req.check_layout()?;
        let bindings = json["bindings"].as_array().ok_or_else(bad)?;
        for i in &req.inputs {
            let mut found = bindings
                .iter()
                .filter(|r| r["set"] == i.set && r["binding"] == i.binding);
            let Some(slot) = i.texture_slot else {
                if found.next().is_some() {
                    return Err(bad());
                }
                continue;
            };
            let r = found.next().ok_or_else(bad)?;
            if found.next().is_some()
                || r["metal"] != "texture"
                || r["index"] != slot
                || r["dimension"] != "D2"
                || r["arrayed"] != req.layered
                || r["multisampled"] != i.multisampled
                || r["write"] != false
                || r["combined"] == true
                || r["descriptor_array"] == true
                || bindings
                    .iter()
                    .filter(|b| b["metal"] == "texture" && b["index"] == slot)
                    .count()
                    != 1
            {
                return Err(bad());
            }
            let valid = match i.source {
                Source::StoredDepth => r["image"] == "depth",
                Source::StoredColor => {
                    r["image"] == "sampled" && r["sample_type"] == format!("{:?}", i.numeric.kind())
                }
                Source::FramebufferColor(_) => false,
            };
            if !valid {
                return Err(bad());
            }
        }
        Ok(req)
    }

    fn check_layout(&self) -> Result<(), Error> {
        let mut descriptors = BTreeSet::new();
        let mut indices = BTreeSet::new();
        let mut colors = BTreeSet::new();
        let mut textures = BTreeSet::new();
        for i in &self.inputs {
            let valid = match (i.source, i.texture_slot) {
                (Source::FramebufferColor(c), None) => c < 8 && colors.insert(c) && !i.multisampled,
                (Source::StoredColor | Source::StoredDepth, Some(slot)) => {
                    slot < 128
                        && textures.insert(slot)
                        && (i.source != Source::StoredDepth || i.numeric == Numeric::Float)
                }
                _ => false,
            };
            if !valid
                || !descriptors.insert((i.set, i.binding))
                || !indices.insert(i.input_attachment_index)
                || (i.input_attachment_index.is_none() && i.source != Source::StoredDepth)
            {
                return Err(unsupported("invalid input attachment layout"));
            }
        }
        Ok(())
    }

    /// Check the pass-dependent part of this ABI. The encoder still owns
    /// synchronization, device limits and the rest of the reflected bindings.
    pub fn check_pass(&self, pass: &Pass) -> Result<(), Error> {
        self.check_layout()?;
        let samples = |n: u32| n.is_power_of_two() && n <= 64;
        if !pass.ordinary_pixel_coordinates
            || pass.layers == 0
            || (!self.layered && pass.layers != 1)
            || !samples(pass.raster_samples)
        {
            return Err(unsupported(
                "input attachment framebuffer coordinates, samples or layers",
            ));
        }
        for input in &self.inputs {
            let key = (input.set, input.binding);
            let bad = || unsupported(format!("incompatible input attachment view at {key:?}"));
            let view = pass.views.get(&key).ok_or_else(bad)?;
            let valid = match input.source {
                Source::FramebufferColor(_) => {
                    pass.raster_samples == 1 && (!view.overlaps_writes || pass.ordered_color_access)
                }
                Source::StoredColor | Source::StoredDepth => {
                    !view.overlaps_writes && view.arrayed == self.layered
                }
            };
            if !valid
                || view.input_attachment_index != input.input_attachment_index
                || view.source != input.source
                || view.numeric != input.numeric
                || !samples(view.samples)
                || (view.samples > 1) != input.multisampled
                || view.layers < pass.layers
                || (!view.arrayed && view.layers != 1)
            {
                return Err(bad());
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
    fn after_import(&self, module: &mut naga::Module) -> Result<(), Error> {
        // Establish descriptor identity before specialization can remove an
        // inactive global. A failed import must never look like dead code.
        for i in &self.requirements.inputs {
            let Some(class) = i.class() else { continue };
            let expected = naga::TypeInner::Image {
                dim: ImageDimension::D2,
                arrayed: self.requirements.layered,
                class,
            };
            let mut found = module.global_variables.iter().filter(|(_, v)| {
                v.binding
                    .is_some_and(|b| (b.group, b.binding) == (i.set, i.binding))
            });
            let valid = found.next().is_some_and(|(_, v)| {
                v.space == naga::AddressSpace::Handle && module.types[v.ty].inner == expected
            });
            if !valid || found.next().is_some() {
                return Err(unsupported(
                    "input attachment identity changed during import",
                ));
            }
        }
        Ok(())
    }

    fn emit(&self, out: &mut ExtensionOutput<'_>) -> Result<(), Error> {
        let mut plan = Requirements {
            layered: self.requirements.layered,
            inputs: Vec::new(),
        };
        for mut input in self.requirements.inputs.iter().cloned() {
            let Some(class) = input.class() else {
                plan.inputs.push(input);
                continue;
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
                let uses = out.prepared.info().get_entry_point(0);
                let missing = out.prepared.module().global_variables.iter().any(|(h, v)| {
                    v.binding
                        .is_some_and(|b| (b.group, b.binding) == (input.set, input.binding))
                        && !uses[h].is_empty()
                });
                if missing {
                    return Err(unsupported(
                        "active input attachment missing from binding plan",
                    ));
                }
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
        plan.check_layout()?;
        let json = serde_json::to_string(&plan)
            .map_err(|e| Error::InvalidInput(format!("input attachment requirements: {e}")))?;
        out.requirements.insert(REQUIREMENT.into(), json);
        Ok(())
    }
}
