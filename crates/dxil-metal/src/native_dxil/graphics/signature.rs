//! Decode the signature tuple in !dx.entryPoints using DXC's
//! DxilMetadataHelper field order. The container independently describes the
//! packed registers used by the renderer. Check that both describe the same IO.
use super::super::{invalid, ir::Shader, metadata::Metadata, unsupported, Result};
use super::{Component, Field, Interface, Semantic, EARLY_DEPTH};
use crate::{
    dxbc::{Container, ProgramKind, FOURCC_PSV0},
    signature::{read_signature, SignatureKind},
};
use std::collections::BTreeSet;

impl Interface {
    pub(in crate::native_dxil) fn parse(
        md: &Metadata<'_>,
        ir: &Shader,
        stage: ProgramKind,
        signatures: u64,
        flags: u64,
    ) -> Result<Self> {
        let vertex = match stage {
            ProgramKind::Vertex => true,
            ProgramKind::Pixel | ProgramKind::Geometry => false,
            _ => return Err(unsupported(format!("graphics interface for {stage:?}"))),
        };
        let (input, output) = if signatures == 0 {
            (0, 0)
        } else {
            let &[input, output, patch] = md.node(signatures)? else {
                return Err(invalid("expected input, output and patch signatures"));
            };
            if patch != 0 {
                return Err(unsupported("patch signature on graphics entry"));
            }
            (input, output)
        };
        let inputs = fields(md, ir, input, stage, true)?;
        let outputs = fields(md, ir, output, stage, false)?;
        if stage == ProgramKind::Geometry
            && !outputs.iter().any(|f| f.semantic == Semantic::Position)
        {
            return Err(unsupported("raster geometry entry needs SV_Position"));
        }
        let early_depth = flags & EARLY_DEPTH != 0;
        let depth_count = outputs
            .iter()
            .filter(|f| matches!(f.semantic, Semantic::Depth(_)))
            .count();
        if depth_count > 1 || early_depth && depth_count != 0 {
            return Err(invalid("conflicting depth outputs or early depth tests"));
        }
        Ok(Self {
            vertex,
            early_depth,
            sample_mask: None,
            linked: None,
            standalone: None,
            inputs,
            outputs,
        })
    }

    pub(in crate::native_dxil) fn check_signatures(&self, c: &Container<'_>) -> Result<()> {
        check_packed(c, &self.inputs, SignatureKind::Input)?;
        check_packed(c, &self.outputs, SignatureKind::Output)
    }

    pub(in crate::native_dxil) fn check_container(&self, c: &Container<'_>) -> Result<(u8, u64)> {
        self.check_signatures(c)?;
        if let Some(psv) = c.part(FOURCC_PSV0) {
            // PSVRuntimeInfo0 starts after its byte length. VS records the
            // presence of position. PS records depth output and sample rate.
            let flags = psv
                .get(4..6)
                .ok_or_else(|| invalid("truncated graphics PSV0"))?;
            if self.vertex {
                // A VS feeding HS or GS may leave position to the final stage.
                let position = self.outputs.iter().any(|f| f.semantic == Semantic::Position);
                if flags[0] != u8::from(position) {
                    return Err(invalid("PSV0 disagrees with vertex position output"));
                }
            } else {
                let depth = self
                    .outputs
                    .iter()
                    .any(|f| matches!(f.semantic, Semantic::Depth(_)));
                let sample = self.inputs.iter().any(|f| {
                    f.semantic == Semantic::SampleIndex
                        || matches!(
                            f.interpolation,
                            "sample_perspective" | "sample_no_perspective"
                        )
                });
                if flags != [u8::from(depth), u8::from(sample)] {
                    return Err(invalid(
                        "PSV0 disagrees with fragment depth or sample frequency",
                    ));
                }
            }
        }
        // PSV stage and extra SFI0 capabilities. Viewport/layer, UAVs at every
        // stage, and (VS only) extended draw information have native mappings.
        Ok(if self.vertex {
            (1, 0x2004 | (1 << 32))
        } else {
            // TiledResources also marks instruction LOD clamps.
            (0, 0x2004 | 0x100 | super::super::raster_order::FEATURE)
        })
    }
}

/// A row from an input, output or patch list. Retain raw DXIL kinds and
/// interpolation so each stage can enforce its own supported semantics.
/// An unallocated system value keeps both sentinel coordinates.
#[derive(Debug, Clone)]
pub(in crate::native_dxil) struct SignatureRow {
    pub id: u32,
    pub row: u32,
    pub name: String,
    pub index: u32,
    pub component: u32,
    pub kind: u32,
    pub interpolation: u32,
    pub width: u32,
    pub register: u32,
    pub column: u32,
    pub stream: u32,
    pub dynamic_mask: u32,
}

pub(in crate::native_dxil) fn varying(name: &str, index: u32) -> Result<String> {
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(unsupported(format!("semantic spelling {name:?}")));
    }
    Ok(format!("pf_{}_{index}", name.to_ascii_lowercase()))
}

pub(in crate::native_dxil) fn signature_rows(
    md: &Metadata<'_>,
    ir: &Shader,
    list: u64,
) -> Result<Vec<SignatureRow>> {
    let mut out = Vec::new();
    if list == 0 {
        return Ok(out);
    }
    let mut ids = BTreeSet::new();
    let u = |v| md.uint(ir, v);
    for &element in md.node(list)? {
        let &[id, name, component, kind, indices, mode, rows, width, start, column, props] =
            md.node(element)?
        else {
            return Err(invalid("bad DXIL signature element"));
        };
        let id = u(id)?;
        let name = md.string(name)?;
        if !ids.insert(id) || name.is_empty() {
            return Err(invalid(format!(
                "duplicate signature id {id} or empty semantic"
            )));
        }
        let indices = md.node(indices)?;
        let (rows, width, start, column) = (u(rows)?, u(width)?, u(start)?, u(column)?);
        if !(1..=32).contains(&rows) || indices.len() != rows as usize || !(1..=4).contains(&width)
        {
            return Err(invalid(format!("{name} signature dimensions or indices")));
        }
        let (mut stream, mut dynamic_mask) = (0, 0);
        for (key, value) in md.properties(ir, props)? {
            match (key, u(value)?) {
                (0, s) if s < 4 => stream = s,
                (2, mask) if mask < 1 << width => dynamic_mask = mask,
                (3, mask) if mask < 1 << width => {} // Usage is advisory. Check the instructions.
                (0 | 2 | 3, _) => return Err(invalid(format!("{name} signature stream or mask"))),
                _ => return Err(unsupported(format!("{name} signature property {key}"))),
            }
        }
        for (row, &index) in indices.iter().enumerate() {
            let row = row as u32;
            let register = if start == u32::MAX {
                start
            } else {
                start
                    .checked_add(row)
                    .ok_or_else(|| invalid("signature register overflow"))?
            };
            out.push(SignatureRow {
                id,
                row,
                name: name.clone(),
                index: u(index)?,
                component: u(component)?,
                kind: u(kind)?,
                interpolation: u(mode)?,
                width,
                register,
                column,
                stream,
                dynamic_mask,
            });
        }
    }
    Ok(out)
}

fn fields(
    md: &Metadata<'_>,
    ir: &Shader,
    list: u64,
    stage: ProgramKind,
    input: bool,
) -> Result<Vec<Field>> {
    let vertex = stage == ProgramKind::Vertex;
    let geometry = stage == ProgramKind::Geometry;
    let mut fields = Vec::new();
    let mut names = BTreeSet::new();
    let mut occupied = [0u32; 32];
    let mut next_attribute = 0;
    for super::SignatureRow {
        id,
        row,
        name,
        index,
        component,
        kind,
        interpolation: mode,
        width,
        register,
        column,
        stream,
        dynamic_mask,
    } in super::signature_rows(md, ir, list)?
    {
        let name = name.to_ascii_uppercase();
        if stream != 0 || dynamic_mask != 0 {
            return Err(unsupported(format!(
                "stream or dynamic signature indexing of {name}"
            )));
        }
        let component = match component {
            4 => Component::Int,
            5 => Component::Uint,
            9 => Component::Float,
            t => return Err(unsupported(format!("{name} signature component {t}"))),
        };
        let interpolation = match mode {
            0 => "",
            1 => "flat",
            2 => "center_perspective",
            3 => "centroid_perspective",
            4 => "center_no_perspective",
            5 => "centroid_no_perspective",
            6 => "sample_perspective",
            7 => "sample_no_perspective",
            m => return Err(unsupported(format!("{name} interpolation {m}"))),
        };
        if !names.insert(format!("{name}{index}")) {
            return Err(invalid(format!("duplicate semantic {name}{index}")));
        }
        use Semantic::*;
        let semantic = match (vertex, input, kind, name.as_str()) {
            (_, _, 0, s) if s.starts_with("SV_") => {
                return Err(unsupported(format!("arbitrary system semantic {name}")))
            }
            (true, true, 0, _) => {
                if next_attribute >= 20 {
                    return Err(unsupported("more than 20 vertex attributes"));
                }
                next_attribute += 1;
                Attribute(next_attribute - 1)
            }
            (_, _, 0, _) if geometry => Varying,
            (_, _, 3, "SV_POSITION") if geometry => Position,
            (_, false, 4, "SV_RENDERTARGETARRAYINDEX") if geometry => Layer,
            (_, false, 5, "SV_VIEWPORTARRAYINDEX") if geometry => Viewport,
            (_, _, 10, "SV_PRIMITIVEID") if geometry => PrimitiveId,
            _ if geometry => return Err(unsupported(format!("geometry semantic {name}{index}"))),
            (true, false, 0, _) | (false, true, 0, _) => Varying,
            (true, true, 1, "SV_VERTEXID") => VertexId,
            (true, true, 2, "SV_INSTANCEID") => InstanceId,
            (v, i, 3, "SV_POSITION") if v != i => Position,
            (v, i, 4, "SV_RENDERTARGETARRAYINDEX") if v != i => Layer,
            (v, i, 5, "SV_VIEWPORTARRAYINDEX") if v != i => Viewport,
            (false, true, 10, "SV_PRIMITIVEID") => PrimitiveId,
            (false, true, 12, "SV_SAMPLEINDEX") => SampleIndex,
            (false, true, 13, "SV_ISFRONTFACE") => FrontFace,
            (false, false, 14, "SV_COVERAGE") => Coverage,
            (false, false, 16, "SV_TARGET") if index < 8 => Target,
            (false, false, 17, "SV_DEPTH") => Depth("any"),
            (false, false, 18, "SV_DEPTHLESSEQUAL") => Depth("less"),
            (false, false, 19, "SV_DEPTHGREATEREQUAL") => Depth("greater"),
            (_, _, k, _) => {
                return Err(unsupported(format!(
                    "signature semantic {name}{index} (kind {k})"
                )))
            }
        };
        let shape_ok = match semantic {
            Attribute(_) | Varying | Target => true,
            Position => width == 4 && component == Component::Float,
            Depth(_) => width == 1 && component == Component::Float,
            _ => width == 1 && component == Component::Uint,
        };
        if !shape_ok || !matches!(semantic, Attribute(_) | Varying | Target) && index != 0 {
            return Err(unsupported(format!(
                "{name}{index} signature type or index"
            )));
        }
        if stage == ProgramKind::Pixel && input {
            match semantic {
                Position if mode != 4 => {
                    return Err(unsupported(format!("SV_Position interpolation {mode}")))
                }
                Varying if mode == 0 || component != Component::Float && mode != 1 => {
                    return Err(invalid(format!("{name} fragment interpolation {mode}")))
                }
                _ => {}
            }
        }
        let (register, mask) = if matches!(semantic, Depth(_) | Coverage | SampleIndex)
            || geometry && input && semantic == PrimitiveId
        {
            if register != u32::MAX || column != 255 {
                return Err(invalid(format!("allocated special semantic {name}")));
            }
            (u32::MAX, 1)
        } else {
            if register >= 32 || column >= 4 || column + width > 4 {
                return Err(invalid(format!("{name} register or column out of range")));
            }
            let mask = ((1 << width) - 1) << column;
            if occupied[register as usize] & mask != 0
                || semantic == Target && (register != index || column != 0)
            {
                return Err(invalid(format!("overlapping or misplaced {name}{index}")));
            }
            occupied[register as usize] |= mask;
            (register, mask)
        };
        fields.push(Field {
            id,
            row,
            name,
            index,
            semantic,
            component,
            width,
            interpolation,
            register,
            mask,
        });
    }
    Ok(fields)
}

// DXC may reorder rows when it serializes the packed signature.
fn check_packed(c: &Container<'_>, fields: &[Field], kind: SignatureKind) -> Result<()> {
    let table = read_signature(c, kind).map_err(|e| invalid(e.to_string()))?;
    if table.len() != fields.len() {
        return Err(invalid("packed signature size disagrees with DXIL"));
    }
    let mut seen = BTreeSet::new();
    for param in table {
        if param.stream != 0 || param.min_precision != 0 {
            return Err(unsupported("signature stream or minimum precision"));
        }
        let f = fields
            .iter()
            .find(|f| param.matches(&f.name, f.index))
            .ok_or_else(|| invalid("packed semantic disagrees with DXIL"))?;
        let component = match f.component {
            Component::Uint => 1,
            Component::Int => 2,
            Component::Float => 3,
        };
        use Semantic::*;
        let system = match f.semantic {
            Attribute(_) | Varying => 0,
            Position => 1,
            Layer => 4,
            Viewport => 5,
            VertexId => 6,
            PrimitiveId => 7,
            InstanceId => 8,
            FrontFace => 9,
            SampleIndex => 10,
            Target => 64,
            Depth("any") => 65,
            Coverage => 66,
            Depth("greater") => 67,
            Depth(_) => 68,
        };
        if !seen.insert((f.id, f.row))
            || param.system_value_type != system
            || param.component_type != component
            || param.register != f.register
            || u32::from(param.mask) != f.mask
        {
            return Err(invalid(format!(
                "packed signature disagrees with DXIL for {}{}",
                f.name, f.index
            )));
        }
    }
    Ok(())
}
