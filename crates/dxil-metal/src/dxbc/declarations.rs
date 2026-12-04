//! Original SM4/5 bindings for root construction and renderer access tracking.
//! See Microsoft's d3d12TokenizedProgramFormat.hpp. This reads declarations of
//! an admitted shader, not instructions for translation or guest RDEF names.

use super::{rd32, Container, ProgramKind, PsvResource, FOURCC_DXIL, FOURCC_SHDR, FOURCC_SHEX};
use crate::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyDeclarations {
    /// Whole declared ranges, including unused slots. Kinds use DXIL numbering.
    pub resources: Vec<PsvResource>,
    /// Present exactly for compute programs.
    pub threadgroup_size: Option<[u32; 3]>,
}

const CUSTOMDATA: u32 = 0x35;
const DCL_RESOURCE: u32 = 0x58;
const DCL_CONSTANT_BUFFER: u32 = 0x59;
const DCL_SAMPLER: u32 = 0x5a;
const DCL_THREAD_GROUP: u32 = 0x9b;
const DCL_UAV_TYPED: u32 = 0x9c;
const DCL_UAV_RAW: u32 = 0x9d;
const DCL_UAV_STRUCTURED: u32 = 0x9e;
const DCL_RESOURCE_RAW: u32 = 0xa1;
const DCL_RESOURCE_STRUCTURED: u32 = 0xa2;

impl Container<'_> {
    /// Read SHDR/SHEX directly, including SM5.1 spaces and inclusive bounds.
    /// Discard the *entire* result on an ambiguous declaration or broken
    /// instruction boundary. A partially scanned table cannot bound access.
    pub fn legacy_declarations(&self) -> Result<LegacyDeclarations, Error> {
        let bad = |why: &str| Error::InvalidInput(format!("DXBC declarations: {why}"));
        let mut programs = self
            .parts
            .iter()
            .filter(|p| matches!(p.fourcc, FOURCC_SHDR | FOURCC_SHEX | FOURCC_DXIL));
        let program = programs.next().ok_or_else(|| bad("missing SHDR/SHEX"))?;
        if program.fourcc == FOURCC_DXIL || programs.next().is_some() {
            return Err(bad("expected one SHDR or SHEX program"));
        }
        let bytes = program.data;
        let info = self.program().ok_or_else(|| bad("missing version"))?;
        if !matches!((info.major, info.minor), (4 | 5, 0 | 1))
            || !matches!(
                info.kind,
                ProgramKind::Pixel
                    | ProgramKind::Vertex
                    | ProgramKind::Geometry
                    | ProgramKind::Hull
                    | ProgramKind::Domain
                    | ProgramKind::Compute
            )
            || bytes[1] != 0
        {
            return Err(bad("unsupported stage or version"));
        }
        if bytes.len() < 12
            || bytes.len() % 4 != 0
            || rd32(bytes, 4) != Some((bytes.len() / 4) as u32)
        {
            return Err(bad("invalid program length"));
        }
        let sm51 = (info.major, info.minor) == (5, 1);
        let mut resources = Vec::new();
        let mut threadgroup_size = None;
        let mut has_counter_op = false;
        let mut offset = 8;
        while offset < bytes.len() {
            let token = rd32(bytes, offset).unwrap();
            let op = token & 0x7ff;
            let invalid = |why: &str| bad(&format!("opcode {op:#x} at word {}: {why}", offset / 4));
            // CUSTOMDATA (including immediate constants) has a separate length
            // word. Its payload can contain arbitrary declaration-shaped bits.
            let words = if op == CUSTOMDATA {
                rd32(bytes, offset + 4).filter(|&n| n >= 2).unwrap_or(0)
            } else {
                (token >> 24) & 0x7f
            } as usize;
            if words == 0 || words > (bytes.len() - offset) / 4 {
                return Err(invalid("invalid instruction length"));
            }
            let inst = &bytes[offset..offset + words * 4];
            match op {
                DCL_THREAD_GROUP => {
                    if words != 4
                        || token >> 31 != 0
                        || threadgroup_size.is_some()
                        || info.kind != ProgramKind::Compute
                    {
                        return Err(invalid("invalid dcl_thread_group"));
                    }
                    let dims = [4, 8, 12].map(|o| rd32(inst, o).unwrap());
                    if dims.contains(&0)
                        || dims[2] > 64
                        || dims.into_iter().fold(1, u32::saturating_mul) > 1024
                    {
                        return Err(invalid("invalid thread group dimensions"));
                    }
                    threadgroup_size = Some(dims);
                }
                DCL_RESOURCE
                | DCL_CONSTANT_BUFFER
                | DCL_SAMPLER
                | DCL_UAV_TYPED
                | DCL_UAV_RAW
                | DCL_UAV_STRUCTURED
                | DCL_RESOURCE_RAW
                | DCL_RESOURCE_STRUCTURED => {
                    let binding = declaration(op, token, inst, sm51)
                        .ok_or_else(|| invalid("unsupported or malformed resource declaration"))?;
                    resources.push(binding);
                }
                // Append/consume can use a counter without the order-preserving
                // declaration flag. Conservatively include all structured UAVs.
                0xb2 | 0xb3 => has_counter_op = true,
                // Dynamic linkage can rebase registers. Only reflect the actual
                // specialized shader after its interface calls have been lowered.
                0x78 | 0x90..=0x92 => return Err(invalid("unspecialized shader interface")),
                0x6b | 0x70 | 0xd1 | 0xda | 0xeb.. => return Err(invalid("unknown opcode")),
                _ => {}
            }
            offset += inst.len();
        }
        if info.kind == ProgramKind::Compute && threadgroup_size.is_none() {
            return Err(bad("missing dcl_thread_group"));
        }
        if has_counter_op {
            for r in &mut resources {
                if r.res_type == 8 {
                    r.res_type = 9;
                }
            }
        }
        // Match the class order of DXILConv's PSV tables. Within each
        // class, retain declaration order for existing covering root layouts.
        resources.sort_by_key(|r| match r.res_type {
            2 => 0,
            1 => 1,
            3..=5 => 2,
            _ => 3,
        });
        Ok(LegacyDeclarations {
            resources,
            threadgroup_size,
        })
    }
}

fn declaration(op: u32, token: u32, inst: &[u8], sm51: bool) -> Option<PsvResource> {
    // (operand file, PSV resource type, DXIL kind, trailing type/stride/size word)
    let (file, res_type, kind, extra) = match op {
        DCL_SAMPLER => (6, 1, 14, false),
        DCL_CONSTANT_BUFFER => (8, 2, 13, sm51),
        DCL_RESOURCE => (7, 3, typed_kind(token)?, true),
        DCL_RESOURCE_RAW => (7, 4, 11, false),
        DCL_RESOURCE_STRUCTURED => (7, 5, 12, true),
        DCL_UAV_TYPED => (30, 6, typed_kind(token)?, true),
        DCL_UAV_RAW => (30, 7, 11, false),
        DCL_UAV_STRUCTURED => (30, if token & (1 << 23) != 0 { 9 } else { 8 }, 12, true),
        _ => return None,
    };
    // SM4/5.0 cb#[size] declares one register. SM5.1 uses
    // file[id][lower:upper], then any type/stride/CB size, then space.
    let indices = if sm51 {
        3
    } else if op == DCL_CONSTANT_BUFFER {
        2
    } else {
        1
    };
    let operand = rd32(inst, 4)?;
    if token >> 31 != 0 || operand >> 22 != 0 // no extensions or relative/64-bit declaration indices
        || (operand >> 12) & 0xff != file || (operand >> 20) & 3 != indices
        || inst.len() != 4 * (2 + indices as usize + extra as usize + sm51 as usize)
    {
        return None;
    }
    let (lower_bound, upper_bound, space) = if sm51 {
        (
            rd32(inst, 12)?,
            rd32(inst, 16)?,
            rd32(inst, inst.len() - 4)?,
        )
    } else {
        let reg = rd32(inst, 8)?;
        (reg, reg, 0)
    };
    if lower_bound == u32::MAX || upper_bound < lower_bound {
        return None;
    }
    Some(PsvResource {
        res_type,
        kind,
        space,
        lower_bound,
        upper_bound,
    })
}

fn typed_kind(token: u32) -> Option<u32> {
    match (token >> 11) & 31 {
        1 => Some(10),                 // Buffer
        dim @ 2..=10 => Some(dim - 1), // Texture1D through TextureCubeArray
        _ => None,
    }
}
