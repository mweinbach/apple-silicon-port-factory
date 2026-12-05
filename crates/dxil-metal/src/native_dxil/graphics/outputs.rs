//! Project only the final pixel exports. Signature IDs and store validation
//! always refer to the original fields, including completely unbound slots.

use super::super::ir::Shader;
use super::{unsupported, Component, Field, Interface, Result, Semantic};
use crate::{
    FragmentComponent, FragmentDepth, FragmentOutputs, FragmentProjection, FragmentTarget,
    StandaloneOutputs,
};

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
            && (self.linked.map_or(0, |o| o.float_bits_to_uint)
                | self.standalone.map_or(0, |o| o.float_bits_to_uint))
                & (1 << f.index)
                != 0
    }

    // Signature verification already checked a contiguous low mask, width
    // and unique slot for each color. Keep depth and coverage in both ABIs.
    fn visit_outputs(
        &self,
        mut color: impl FnMut(&Field, FragmentComponent) -> Result<()>,
    ) -> Result<(FragmentDepth, bool)> {
        let (mut depth, mut coverage) = (FragmentDepth::None, false);
        for f in &self.outputs {
            match f.semantic {
                Semantic::Target => color(
                    f,
                    match f.component {
                        Component::Float => FragmentComponent::Float,
                        Component::Int => FragmentComponent::Sint,
                        Component::Uint => FragmentComponent::Uint,
                    },
                )?,
                Semantic::Depth("any") => depth = FragmentDepth::Any,
                Semantic::Depth("less") => depth = FragmentDepth::LessEqual,
                Semantic::Depth("greater") => depth = FragmentDepth::GreaterEqual,
                Semantic::Coverage => coverage = true,
                other => return Err(unsupported(format!("pixel output {other:?}"))),
            }
        }
        Ok((depth, coverage))
    }

    pub(in crate::native_dxil) fn project_outputs(
        &mut self,
        targets: &FragmentProjection,
    ) -> Result<()> {
        let mut outputs = FragmentOutputs::default();
        (outputs.depth, outputs.coverage) = self.visit_outputs(|f, component| {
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
                .map_err(unsupported)
        })?;
        self.linked = Some(outputs);
        self.standalone = None;
        Ok(())
    }

    pub(in crate::native_dxil) fn standalone_outputs(&mut self, int_rt_mask: u8) -> Result<()> {
        let mut outputs = StandaloneOutputs::default();
        (outputs.depth, outputs.coverage) = self.visit_outputs(|f, mut component| {
            // IRCompilerSetIntRTMask requests bit transport for a float
            // register. Without a format there is no basis to trim channels.
            if component == FragmentComponent::Float && int_rt_mask & (1 << f.index) != 0 {
                outputs.float_bits_to_uint |= 1 << f.index;
                component = FragmentComponent::Uint;
            }
            outputs.colors[f.index as usize] = Some(FragmentTarget {
                component,
                mask: f.mask as u8,
                width: f.width as u8,
            });
            Ok(())
        })?;
        self.standalone = Some(outputs);
        self.linked = None;
        Ok(())
    }

    pub(in crate::native_dxil) fn finish_standalone(ir: &mut Shader) -> Result<()> {
        // Match the final CFG exactly. A simplification may remove a path
        // that originally needed an unspecified value.
        let ps = ir.graphics.as_ref().expect("verified pixel signature");
        let mut outputs = ps.standalone.expect("unprojected pixel entry");
        outputs.possibly_unwritten = ps.check_writes(ir)?;
        ir.graphics.as_mut().unwrap().standalone = Some(outputs);
        Ok(())
    }
}
