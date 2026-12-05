//! Project only the final pixel exports. Signature IDs and store validation
//! always refer to the original fields, including completely unbound slots.

use super::{unsupported, Component, Field, Interface, Result, Semantic};
use crate::{FragmentComponent, FragmentDepth, FragmentOutputs, FragmentProjection};

impl Interface {
    pub(super) fn output_mask(&self, f: &Field) -> u8 {
        if let (Semantic::Target, Some(linked)) = (f.semantic, &self.linked) {
            return linked.source_mask(f.index as usize);
        }
        (1 << f.width) - 1
    }

    pub(super) fn output_width(&self, f: &Field) -> u32 {
        if let (Semantic::Target, Some(linked)) = (f.semantic, &self.linked) {
            return linked.colors[f.index as usize].map_or(0, |t| u32::from(t.width));
        }
        f.width
    }

    pub(super) fn exports_float_bits(&self, f: &Field) -> bool {
        f.semantic == Semantic::Target
            && self
                .linked
                .is_some_and(|o| o.float_bits_to_uint & (1 << f.index) != 0)
    }

    pub(in crate::native_dxil) fn project_outputs(
        &mut self,
        targets: &FragmentProjection,
    ) -> Result<()> {
        let mut outputs = FragmentOutputs::default();
        for f in &self.outputs {
            match f.semantic {
                Semantic::Target => {
                    let component = match f.component {
                        Component::Float => FragmentComponent::Float,
                        Component::Int => FragmentComponent::Sint,
                        Component::Uint => FragmentComponent::Uint,
                    };
                    // check_writes independently proves every required store
                    // at every surviving return, including after CFG joins.
                    let declared = f.mask as u8;
                    targets
                        .link_color(
                            &mut outputs,
                            f.index as usize,
                            component,
                            declared,
                            declared,
                        )
                        .map_err(unsupported)?;
                }
                Semantic::Depth("any") => outputs.depth = FragmentDepth::Any,
                Semantic::Depth("less") => outputs.depth = FragmentDepth::LessEqual,
                Semantic::Depth("greater") => outputs.depth = FragmentDepth::GreaterEqual,
                Semantic::Coverage => outputs.coverage = true,
                other => return Err(unsupported(format!("linked pixel output {other:?}"))),
            }
        }
        self.linked = Some(outputs);
        Ok(())
    }
}
