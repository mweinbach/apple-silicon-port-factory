//! Project only the final pixel exports. Signature IDs and store validation
//! always refer to the original fields, including completely unbound slots.

use super::{unsupported, Component, Field, Interface, Result, Semantic};
use crate::{FragmentComponent, FragmentDepth, FragmentOutputs};

impl Interface {
    pub(super) fn output_mask(&self, f: &Field) -> u8 {
        if let (Semantic::Target, Some(targets)) = (f.semantic, &self.targets) {
            return targets[f.index as usize].map_or(0, |t| t.mask);
        }
        (1 << f.width) - 1
    }

    pub(super) fn output_width(&self, f: &Field) -> u32 {
        if let (Semantic::Target, Some(targets)) = (f.semantic, &self.targets) {
            return targets[f.index as usize]
                .filter(|t| t.mask != 0)
                .map_or(0, |t| u32::from(t.width));
        }
        f.width
    }

    pub(super) fn linked_outputs(&self) -> Result<Option<FragmentOutputs>> {
        let Some(targets) = &self.targets else {
            return Ok(None);
        };
        let mut outputs = FragmentOutputs::default();
        for f in &self.outputs {
            match f.semantic {
                Semantic::Target => {
                    let i = f.index as usize;
                    if let Some(target) = targets[i] {
                        let component = match f.component {
                            Component::Float => FragmentComponent::Float,
                            Component::Int => FragmentComponent::Sint,
                            Component::Uint => FragmentComponent::Uint,
                        };
                        outputs.colors[i] = target
                            .export(f.index, component, f.mask as u8)
                            .map_err(unsupported)?;
                    }
                }
                Semantic::Depth("any") => outputs.depth = FragmentDepth::Any,
                Semantic::Depth("less") => outputs.depth = FragmentDepth::LessEqual,
                Semantic::Depth("greater") => outputs.depth = FragmentDepth::GreaterEqual,
                Semantic::Coverage => outputs.coverage = true,
                other => return Err(unsupported(format!("linked pixel output {other:?}"))),
            }
        }
        Ok(Some(outputs))
    }
}
