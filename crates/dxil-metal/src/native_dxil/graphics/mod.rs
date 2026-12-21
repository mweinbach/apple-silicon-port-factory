//! Graphics stages share the importer, root layout, instruction verifier and
//! control-flow emitter with compute. Signature IDs address DXIL elements.
//! The Metal linker sees semantic names, independent of DXIL register packing.
mod intrinsic;
mod output_vectors;
mod outputs;
mod signature;
mod stage;
#[cfg(test)]
mod tests;

use super::{ir::*, unsupported, Result};
use crate::{dxbc::ProgramKind, CompileOptions, StageInMode, StageInfo, Tristate, VertexAttribute};
pub(super) use intrinsic::{check, handles, instruction};
pub(super) use output_vectors::OutputVectors;
pub use outputs::link_pixel_writes;
pub(super) use signature::{signature_rows, varying, SignatureRow};

const EARLY_DEPTH: u64 = 1 << 3;
const VIEWPORT_OR_LAYER: u64 = 1 << 9;
// DXC sets TiledResources even for an ordinary fully resident SRV when
// Sample supplies an instruction LOD clamp. Residency status stays unsupported.
const TILED_RESOURCES: u64 = 1 << 12;
const UAV_ALL_STAGES: u64 = 1 << 16;
const EXTENDED_DRAW: u64 = 1 << 38;

pub(super) fn shader_flags(kind: ProgramKind) -> u64 {
    match kind {
        ProgramKind::Vertex => VIEWPORT_OR_LAYER | UAV_ALL_STAGES | EXTENDED_DRAW,
        ProgramKind::Pixel => {
            EARLY_DEPTH
                | VIEWPORT_OR_LAYER
                | UAV_ALL_STAGES
                | TILED_RESOURCES
                | super::raster_order::SHADER_FLAG
        }
        _ => 0,
    }
}

#[derive(Debug)]
pub(super) struct Interface {
    pub(super) vertex: bool,
    early_depth: bool,
    pub(in crate::native_dxil) sample_mask: Option<u32>,
    linked: Option<crate::FragmentOutputs>,
    standalone: Option<crate::StandaloneOutputs>,
    pub inputs: Vec<Field>,
    pub outputs: Vec<Field>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Component {
    Float,
    Int,
    Uint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Semantic {
    Attribute(u8),
    Varying,
    VertexId,
    InstanceId,
    Position,
    Layer,
    Viewport,
    PrimitiveId,
    SampleIndex,
    FrontFace,
    Coverage,
    Target,
    Depth(&'static str),
}

/// One semantic index, including one row of an array or matrix. Columns on
/// loadInput/storeOutput are relative to this field, even in a packed register.
#[derive(Debug)]
pub(super) struct Field {
    pub id: u32,
    pub row: u32,
    pub name: String,
    pub index: u32,
    pub semantic: Semantic,
    pub component: Component,
    pub width: u32,
    pub interpolation: &'static str,
    pub register: u32,
    pub mask: u32,
}

impl Field {
    pub(super) fn member(&self) -> String {
        format!("s{}_{}", self.id, self.row)
    }

    fn lane(&self, column: u32, width: u32) -> String {
        if width == 1 {
            self.member()
        } else {
            format!("{}[{column}]", self.member())
        }
    }
}

fn uses(ir: &Shader, opcode: u32) -> bool {
    ir.blocks
        .iter()
        .flat_map(|b| &b.code)
        .any(|i| matches!(i.op, Op::Dx { opcode: op, .. } if op == opcode))
}

pub(super) fn derivative(i: &Inst) -> bool {
    matches!(
        i.op,
        Op::Dx {
            opcode: 60 | 61 | 64 | 83..=86,
            ..
        }
    )
}

pub(super) fn uses_derivatives(ir: &Shader) -> bool {
    ir.graphics.is_some() && ir.blocks.iter().flat_map(|b| &b.code).any(derivative)
}

impl Interface {
    pub(super) fn can_cull_quads(&self) -> bool {
        !self.vertex
            && !self.early_depth
            && self.linked.is_some_and(|outputs| {
                !outputs.coverage
                    && outputs.depth == crate::FragmentDepth::None
                    && outputs.colors.iter().flatten().any(|t| t.mask != 0)
            })
            && self.inputs.iter().any(|f| f.semantic == Semantic::Position)
            && self.inputs.iter().all(|f| {
                matches!(
                    f.semantic,
                    Semantic::Position | Semantic::Varying | Semantic::FrontFace | Semantic::PrimitiveId
                )
            })
            && self.outputs.iter().all(|f| f.semantic == Semantic::Target)
    }

    pub(super) fn flat_input(&self, ir: &Shader, i: &Inst) -> bool {
        self.is_pixel(ir)
            && self
                .field(ir, &i.args, true)
                .is_ok_and(|(_, f, _)| f.semantic == Semantic::Varying && f.interpolation == "flat")
    }

    pub(in crate::native_dxil) fn is_pixel(&self, ir: &Shader) -> bool {
        !self.vertex && ir.geometry.is_none()
    }

    pub(in crate::native_dxil) fn visibility(&self) -> u32 {
        if self.vertex {
            1
        } else {
            5
        }
    }

    pub(in crate::native_dxil) fn ordered_inputs(&self) -> Option<crate::OrderedFragmentInputs> {
        let has = |kind| self.inputs.iter().any(|f| f.semantic == kind);
        let layer = has(Semantic::Layer);
        let viewport = has(Semantic::Viewport);
        (layer || viewport).then(|| crate::OrderedFragmentInputs {
            layer,
            viewport,
            primitive_base: has(Semantic::PrimitiveId),
        })
    }

    pub(in crate::native_dxil) fn reflection(
        &self,
        ir: &Shader,
        opts: &CompileOptions,
        standalone_route: Option<crate::OrderedFragmentInputs>,
    ) -> Result<StageInfo> {
        if opts.geometry_tessellation_emulation
            || opts.input_topology.is_some()
            || opts.stage_in_mode != StageInMode::MetalVertexFetch
            || opts.dual_source_blending == Tristate::ForceEnabled
            || opts.depth_feedback == Tristate::ForceEnabled
            || (self.vertex && opts.sample_mask.is_some())
        {
            return Err(unsupported(format!("graphics compile options {opts:?}")));
        }
        if self.vertex {
            if !self
                .outputs
                .iter()
                .any(|f| f.semantic == Semantic::Position)
            {
                return Err(unsupported("raster vertex entry needs SV_Position"));
            }
            let inputs = self
                .inputs
                .iter()
                .filter_map(|f| {
                    let Semantic::Attribute(attribute_index) = f.semantic else {
                        return None;
                    };
                    Some(VertexAttribute {
                        name: format!("{}{}", f.name, f.index),
                        attribute_index,
                    })
                })
                .collect();
            // Size of the MSL output struct. All supported scalar fields are
            // dwords. Metal aligns and pads three-component vectors like four.
            let mut size = 0u32;
            let mut align = 1;
            for f in &self.outputs {
                let bytes = 4 * f.width.next_power_of_two();
                align = align.max(bytes);
                size = size.next_multiple_of(bytes) + bytes;
            }
            if opts.native_ordered_routing {
                // Raw flat copies follow the original fields, then the
                // primitive ID offset for draws split across target slices.
                let indices = self.outputs.iter().filter(|f| {
                    matches!(f.semantic, Semantic::Layer | Semantic::Viewport)
                }).count();
                size += 4 * (1 + indices as u32);
            }
            return Ok(StageInfo::Vertex {
                instance_id_index: -1,
                vertex_id_index: -1,
                vertex_output_size_in_bytes: size.next_multiple_of(align),
                needs_draw_params: false,
                inputs,
            });
        }
        if let Some(inputs) = standalone_route {
            return Ok(StageInfo::OrderedStandaloneFragment {
                inputs,
                outputs: self.standalone.expect("verified standalone pixel exports"),
                discards: uses(ir, 82),
            });
        }
        if let Some(outputs) = self.linked {
            return Ok(StageInfo::LinkedFragment {
                outputs,
                discards: uses(ir, 82),
            });
        }
        if let Some(outputs) = self.standalone.filter(crate::StandaloneOutputs::adapted) {
            return Ok(StageInfo::StandaloneFragment {
                outputs,
                discards: uses(ir, 82),
            });
        }
        let mut num_render_targets = 0;
        let mut rt_index_int = 0;
        for f in &self.outputs {
            if f.semantic == Semantic::Target {
                // Count declared colors, including sparse target layouts.
                // Only the integer mask is indexed by attachment number.
                num_render_targets += 1;
                if f.component != Component::Float {
                    rt_index_int |= 1 << f.index;
                }
            }
        }
        Ok(StageInfo::Fragment {
            num_render_targets,
            rt_index_int,
            discards: uses(ir, 82),
        })
    }
}
