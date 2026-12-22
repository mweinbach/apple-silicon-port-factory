//! Optional tessellation mesh for a fragment with no ordinary match.
//! A complete selected pair must already have passed its own backend link.

use super::super::{interface::Ports, programs::Program};
use super::{locality, Check, Device, Function, Interface, Key, Library, Location};
use dxil_metal::{
    cache::run_cache_only,
    vulkan_shader::program::{
        metal4, tessellation as tess, ExecutionModel, Function as Export, FunctionKind,
    },
};
use objc2::rc::autoreleasepool;
use objc2_metal::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(super) const API: &str = "MTL4Compiler.newRenderPipelineStateWithDescriptor:compilerTaskOptions:error:";

pub struct PatchVertex {
    index: usize,
    evaluation: String,
    lib: Library,
    name: String,
    outputs: Ports,
    draw: tess::Draw,
    layout: tess::StageLayout,
}

impl PatchVertex {
    pub fn from_linked(
        index: usize,
        row: &Program,
        functions: &[Export],
        interface: &Value,
        lib: Library,
    ) -> Result<Option<Self>, String> {
        let [control, evaluation] = row.group.stages.as_slice() else {
            return Ok(None);
        };
        if row.source.is_none()
            || !row.uses_defaults()
            || control.model != Some(ExecutionModel::TessellationControl as u32)
            || evaluation.model != Some(ExecutionModel::TessellationEvaluation as u32)
        {
            return Ok(None);
        }
        let abi = tess::Interface::parse(interface).map_err(|e| e.to_string())?;
        let layout = abi
            .evaluation
            .clone()
            .ok_or("missing evaluation layout")?;
        let [kernel, object, mesh] = functions else {
            return Err("expected three functions in the linked patch pair".into());
        };
        if (kernel.kind, object.kind, mesh.kind)
            != (FunctionKind::Kernel, FunctionKind::Object, FunctionKind::Mesh)
        {
            return Err("unexpected function kinds in the linked patch pair".into());
        }
        Ok(Some(Self {
            index,
            evaluation: evaluation.sha256.clone(),
            lib,
            name: mesh.name.clone(),
            outputs: Ports::evaluation(&layout.outputs)?,
            // Reported as evidence only. No patch counts or vertex records are
            // inferred for an application.
            draw: abi.draw(1, 1).map_err(|e| e.to_string())?,
            layout,
        }))
    }

    pub(super) fn best<'a>(
        pairs: &'a [Self],
        key: &Key,
        io: &Interface,
        paths: &BTreeMap<String, Vec<Location>>,
    ) -> Option<&'a Self> {
        pairs
            .iter()
            .filter_map(|p| {
                let extra = p.outputs.extra_outputs_for(io)?;
                let rank = locality(&key.0, &p.evaluation, &paths[&key.0], &paths[&p.evaluation]);
                Some(((rank, extra, p.index), p))
            })
            .min_by_key(|(rank, _)| *rank)
            .map(|(_, p)| p)
    }

    pub(super) fn link(&self, device: &Device, key: &Key, fs: &Function, io: &Interface) -> Check {
        autoreleasepool(|_| {
            run_cache_only(|| {
                let desc = MTL4MeshRenderPipelineDescriptor::new();
                tess::configure_mesh(&desc, &self.lib, &self.layout);
                // One sample is always supported.
                unsafe { desc.setRasterSampleCount(1) };
                desc.setRasterizationEnabled(true);
                let colors = io.set_colors(|i, format, mask| unsafe {
                    let target = desc.colorAttachments().objectAtIndexedSubscript(i);
                    target.setPixelFormat(format);
                    target.setWriteMask(mask);
                });
                let evidence = json!({
                    "kind":"post_tessellation_fragment",
                    "api":API,
                    "vertex_program":self.index, "vertex_metal_entry":self.name,
                    "vertex_outputs":self.outputs, "vertex_descriptor":null,
                    "tessellation":{"domain":self.draw.domain,"order":self.draw.order,
                                    "descriptor_only":true,"probe_patch_count":1,"probe_input_points":1},
                    "fragment":{"sha256":key.0,"entry_index":key.1,"metal_entry":fs.name},
                    "fragment_interface":io, "colors":colors, "samples":1, "rasterization":true,
                });
                desc.setFragmentFunctionDescriptor(Some(&metal4::function(&fs.lib, &fs.name)));
                let linked = device
                    .raw
                    .newCompilerWithDescriptor_error(&MTL4CompilerDescriptor::new())
                    .and_then(|c| {
                        c.newRenderPipelineStateWithDescriptor_compilerTaskOptions_error(&desc, None)
                    });
                match linked {
                    Ok(_) => Check::passed(),
                    Err(e) => Check::error(e),
                }
                .with(evidence)
            })
        })
    }
}
