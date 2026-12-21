//! Project only the final pixel exports. Signature IDs and store validation
//! always refer to the original fields, including completely unbound slots.

use super::super::{decode, invalid, ir::Shader, stream};
use super::{unsupported, Component, Field, Interface, Result, Semantic};
use crate::{
    FragmentComponent, FragmentDepth, FragmentOutputs, FragmentProjection, FragmentTarget,
    StandaloneOutputs,
};

/// Source control flow is independent of the root layout and render targets.
/// Capture the choices before optimization so the linker can derive the same
/// contract from the original bytes on a cache hit. Later passes may prove a
/// path infeasible, but must never introduce another uninitialized lane.
#[derive(Clone, Copy, Default)]
pub(super) struct ColorWrites {
    pub(super) stored: [u8; 8],
    pub(super) missing: [u8; 8],
}

impl ColorWrites {
    fn project(self, outputs: &mut FragmentOutputs) -> Result<()> {
        for slot in 0..8 {
            let missing = self.missing[slot] & outputs.source_mask(slot);
            if missing & !self.stored[slot] != 0 {
                return Err(unsupported(format!(
                    "SV_Target{slot} has no source store for required lanes {:#x}",
                    missing & !self.stored[slot]
                )));
            }
            outputs.possibly_unwritten[slot] = missing;
        }
        Ok(())
    }
}

/// Complete a signature-checked native pixel contract with the exact source
/// lane choices. This inspects DXIL and control flow only. It needs no root
/// signature, code generation, toolchain or device. Multiple pipelines using
/// the same shader can share the small unprojected result.
pub fn link_pixel_writes(bytes: &[u8], outputs: &mut FragmentOutputs) -> Result<()> {
    use crate::dxbc::{Container, ProgramKind, FOURCC_DXIL};
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};

    static CACHE: LazyLock<Mutex<HashMap<u128, ColorWrites>>> = LazyLock::new(Default::default);
    let key = crate::hash::hash128(bytes);
    let cached = CACHE.lock().unwrap().get(&key).copied();
    if let Some(writes) = cached {
        return writes.project(outputs);
    }
    let c = Container::parse(bytes).map_err(|e| invalid(e.to_string()))?;
    let profile = c
        .program()
        .filter(|p| p.kind == ProgramKind::Pixel)
        .ok_or_else(|| invalid("expected a pixel shader"))?;
    let bits = c
        .part(FOURCC_DXIL)
        .and_then(crate::bitcode::dxil_part_bitcode)
        .ok_or_else(|| invalid("missing pixel DXIL bitcode"))?;
    let ir = decode::import(&stream::module(bits)?, &c, profile)?;
    let ps = ir
        .graphics
        .as_ref()
        .ok_or_else(|| invalid("missing pixel interface"))?;
    let writes = ps.check_writes(&ir, [15; 8])?;
    let mut cache = CACHE.lock().unwrap();
    if cache.len() >= 4096 {
        cache.clear();
    }
    cache.insert(key, writes);
    writes.project(outputs)
}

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
            // The source write analysis separately checks surviving returns.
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
        if self.sample_mask.is_some() {
            outputs.coverage = true;
        }
        self.linked = Some(outputs);
        self.standalone = None;
        Ok(())
    }

    pub(in crate::native_dxil) fn link_writes(ir: &mut Shader) -> Result<()> {
        let ps = ir.graphics.as_ref().expect("verified pixel signature");
        let writes = ps.check_writes(ir, [15; 8])?;
        writes.project(ir.graphics.as_mut().unwrap().linked.as_mut().unwrap())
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
        if self.sample_mask.is_some() {
            outputs.coverage = true;
        }
        self.standalone = Some(outputs);
        self.linked = None;
        Ok(())
    }

    pub(in crate::native_dxil) fn finish_standalone(ir: &mut Shader) -> Result<()> {
        // Match the final CFG exactly. A simplification may remove a path
        // that originally needed an unspecified value.
        let ps = ir.graphics.as_ref().expect("verified pixel signature");
        let mut outputs = ps.standalone.expect("unprojected pixel entry");
        outputs.possibly_unwritten = ps.check_writes(ir, [15; 8])?.missing;
        ir.graphics.as_mut().unwrap().standalone = Some(outputs);
        Ok(())
    }
}
