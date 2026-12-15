//! Native amplification and mesh stages. The cache checks the original
//! payload and raster interfaces even when no build tools are available.

pub(super) mod direct;
mod emit;
mod grid;
mod interface;
mod link;
mod payload;
mod verify;

use super::{graphics::SignatureRow, unsupported, Result};
use crate::{dxbc::ProgramKind, CompileOptions, StageInMode, StageInfo, Tristate};
pub(crate) use link::check_link;

pub(super) fn shader_flags(kind: ProgramKind) -> u64 {
    match kind {
        // Layer/viewport output and UAV access at every stage.
        ProgramKind::Mesh | ProgramKind::Amplification => (1 << 9) | (1 << 16),
        _ => 0,
    }
}

#[derive(Debug)]
pub(super) struct Interface {
    info: StageInfo,
    vertex: Outputs,
    primitive: Outputs,
}

#[derive(Debug, Default)]
struct Outputs {
    fields: Vec<Field>,
    /// Packed scalar slots per output. Independent DXIL scalar writes can
    /// come from different lanes, including writes to one vector.
    words: u32,
}

#[derive(Debug)]
struct Field {
    row: SignatureRow,
    offset: u32,
    attribute: String,
    system: u32,
    mask: u8,
}

impl Field {
    fn scalar(&self) -> &'static str {
        match self.row.component {
            1 => "bool",
            4 => "int",
            5 => "uint",
            9 => "float",
            _ => unreachable!("checked mesh output"),
        }
    }
}

impl Interface {
    pub(super) fn visibility(&self) -> u32 {
        if matches!(self.info, StageInfo::Amplification { .. }) {
            6
        } else {
            7
        }
    }

    pub(super) fn reflection(&self, opts: &CompileOptions) -> Result<StageInfo> {
        if opts.geometry_tessellation_emulation
            || opts.input_topology.is_some()
            || opts.stage_in_mode != StageInMode::MetalVertexFetch
            || opts.dual_source_blending == Tristate::ForceEnabled
            || opts.depth_feedback == Tristate::ForceEnabled
            || opts.int_rt_mask != 0
            || opts.sample_mask.is_some()
        {
            return Err(unsupported(format!("mesh compile options {opts:?}")));
        }
        Ok(self.info.clone())
    }
}

#[cfg(test)]
mod tests;
