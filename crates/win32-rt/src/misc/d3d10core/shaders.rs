//! Validate D3D10 creation arguments before forwarding the original container.
//! Translation and linkage stay lazy, when the shared renderer knows the whole PSO.

use super::{ia_slot_count, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1};
use crate::d3d11::{
    sm5,
    types::{self as t11, D3D11_INPUT_ELEMENT_DESC},
};
use d3d12_metal::metal::pipeline::MAX_VERTEX_SLOTS;
use dxil_metal::dxbc::{Container, ProgramKind, FOURCC_DXIL, FOURCC_SHDR, FOURCC_SHEX};

fn word(data: &[u8], index: usize) -> Option<u32> {
    let offset = index * 4;
    Some(u32::from_le_bytes(
        data.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

// Check framing only. Unknown instructions belong to the selected compiler,
// which can report unsupported semantics at draw time.
fn validate_tokens(data: &[u8]) -> Result<(), String> {
    let words = data.len() / 4;
    if data.len() % 4 != 0 || words < 3 || word(data, 1) != Some(words as u32) {
        return Err("invalid SM4 program length".into());
    }
    let mut at = 2;
    while at < words {
        let token = word(data, at).unwrap();
        let custom_data = token & 0x7ff == 53;
        let n = if custom_data {
            word(data, at + 1).unwrap_or(0)
        } else {
            (token >> 24) & 0x7f
        } as usize;
        if n < 1 + usize::from(custom_data) || n > words - at {
            return Err(format!("invalid SM4 instruction length at word {at}"));
        }
        at += n;
    }
    Ok(())
}

pub(super) fn validate(
    bytes: &[u8],
    stage: ProgramKind,
    level: u32,
) -> Result<Vec<sm5::SigElement>, String> {
    let container = Container::parse(bytes).map_err(|e| e.to_string())?;
    if container
        .parts
        .iter()
        .filter(|p| matches!(p.fourcc, FOURCC_SHDR | FOURCC_SHEX | FOURCC_DXIL))
        .count()
        != 1
    {
        return Err("expected a single shader program".into());
    }
    let program = container.program().ok_or("invalid shader header")?;
    if program.kind != stage || (stage == ProgramKind::Geometry && level < D3D_FEATURE_LEVEL_10_0) {
        return Err(format!(
            "{} is invalid for {stage:?} at feature level {level:#x}",
            program.profile()
        ));
    }
    if let Some(dxil) = container.part(FOURCC_DXIL) {
        // D3D10CompileShader delegates to D3DCompile, whose DXC compatibility
        // path promotes legacy source profiles to SM6. Keep its result usable.
        if program.major != 6
            || !dxil_metal::bitcode::dxil_part_bitcode(dxil)
                .is_some_and(|bc| bc.starts_with(b"BC\xc0\xde"))
        {
            return Err("invalid DXIL program".into());
        }
    } else {
        let max_minor = u8::from(level >= D3D_FEATURE_LEVEL_10_1);
        if program.major != 4 || program.minor > max_minor {
            return Err(format!("{} exceeds SM4.{max_minor}", program.profile()));
        }
        validate_tokens(
            container
                .part(FOURCC_SHDR)
                .or_else(|| container.part(FOURCC_SHEX))
                .unwrap(),
        )?;
    }
    sm5::parse_output_signature(bytes)?;
    sm5::parse_input_signature(bytes)
}

/// D3D10 and D3D11 input elements have the same Win64 layout. A signature-only
/// container from D3D10GetInputSignatureBlob is also a legal layout input.
pub(super) unsafe fn validate_layout(
    bytes: &[u8],
    descs: *const D3D11_INPUT_ELEMENT_DESC,
    count: u32,
    level: u32,
) -> Result<(), String> {
    let c = Container::parse(bytes).map_err(|e| e.to_string())?;
    if c.part(*b"ISGN").is_none() && c.part(*b"ISG1").is_none() {
        return Err("missing input signature".into());
    }
    let inputs = if c.is_sm4_bytecode() || c.part(FOURCC_DXIL).is_some() {
        validate(bytes, ProgramKind::Vertex, level)?
    } else {
        sm5::parse_input_signature(bytes)?
    };
    // Both feature levels have the same limit for elements as for slots.
    let limit = ia_slot_count(level);
    if count as usize > limit || (count != 0 && descs.is_null()) {
        return Err("invalid input element count or pointer".into());
    }
    let mut names: Vec<(&[u8], u32)> = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let e = std::ptr::read_unaligned(descs.add(i));
        if e.SemanticName.is_null()
            || e.InputSlot as usize >= limit
            || e.InputSlotClass > 1
            || (e.InputSlotClass == 0 && e.InstanceDataStepRate != 0)
            || d3d12_metal::format_ext::vertex_format_size(e.Format) == 0
        {
            return Err(format!("invalid input element {i}"));
        }
        if e.InputSlot >= MAX_VERTEX_SLOTS {
            return Err(format!(
                "input slot {} exceeds the Metal vertex slot limit (highest index {})",
                e.InputSlot,
                MAX_VERTEX_SLOTS - 1
            ));
        }
        let name = crate::strings::cstr_slice(e.SemanticName);
        if name.is_empty()
            || names
                .iter()
                .any(|&(n, idx)| idx == e.SemanticIndex && name.eq_ignore_ascii_case(n))
        {
            return Err(format!("empty or duplicate semantic at input element {i}"));
        }
        names.push((name, e.SemanticIndex));
    }
    check_inputs(&inputs, |name, index| {
        names
            .iter()
            .any(|&(n, i)| index == i && n.eq_ignore_ascii_case(name.as_bytes()))
    })
}

pub(super) fn check_inputs(
    inputs: &[sm5::SigElement],
    present: impl Fn(&str, u32) -> bool,
) -> Result<(), String> {
    for input in inputs {
        // The draw supplies SV_VertexID and SV_InstanceID.
        if !matches!(input.sysval, 6 | 8) && !present(&input.semantic_name, input.semantic_index) {
            return Err(format!(
                "missing input {}{}",
                input.semantic_name, input.semantic_index
            ));
        }
    }
    Ok(())
}

// D3D10 has a single stream. Its Win64 declaration omits the leading
// Stream field in D3D11_SO_DECLARATION_ENTRY.
#[repr(C)]
#[derive(Clone, Copy)]
struct OutputEntry {
    semantic_name: *const u8,
    semantic_index: u32,
    start_component: u8,
    component_count: u8,
    output_slot: u8,
}
const _: () = assert!(std::mem::size_of::<OutputEntry>() == 16);

pub(super) struct StreamOutput {
    pub entries: Vec<t11::D3D11_SO_DECLARATION_ENTRY>,
    pub rasterized: u32,
    pub passthrough: bool,
}

pub(super) unsafe fn stream_output(
    bytes: &[u8],
    level: u32,
    declaration: *const std::ffi::c_void,
    count: u32,
) -> Result<StreamOutput, String> {
    if level < D3D_FEATURE_LEVEL_10_0
        || count > t11::D3D11_SO_OUTPUT_COMPONENT_COUNT
        || declaration.is_null() != (count == 0)
    {
        return Err("invalid feature level or stream-output declaration".into());
    }
    let c = Container::parse(bytes).map_err(|e| e.to_string())?;
    let passthrough = match c.program().map(|p| p.kind) {
        Some(stage @ (ProgramKind::Vertex | ProgramKind::Geometry)) => {
            validate(bytes, stage, level)?;
            if c.part(FOURCC_DXIL).is_some() {
                return Err("the shared stream-output interpreter requires SM4 bytecode".into());
            }
            stage == ProgramKind::Vertex
        }
        None if c.parts.len() == 1
            && [*b"OSGN", *b"OSG5", *b"OSG1"].contains(&c.parts[0].fourcc) =>
        {
            true
        }
        _ => return Err("expected a GS, VS or output signature".into()),
    };
    let outputs = sm5::parse_output_signature(bytes)?;
    let rasterized = if outputs
        .iter()
        .any(|o| o.sysval == 1 || o.semantic_name.eq_ignore_ascii_case("SV_Position"))
    {
        0
    } else {
        t11::D3D11_SO_NO_RASTERIZED_STREAM
    };
    let mut entries = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let e = std::ptr::read_unaligned(declaration.cast::<OutputEntry>().add(i));
        entries.push(t11::D3D11_SO_DECLARATION_ENTRY {
            Stream: 0,
            SemanticName: e.semantic_name,
            SemanticIndex: e.semantic_index,
            StartComponent: e.start_component,
            ComponentCount: e.component_count,
            OutputSlot: e.output_slot,
        });
    }
    Ok(StreamOutput {
        entries,
        rasterized,
        passthrough,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dxil_metal::dxbc::build_container;
    use std::ptr::null;

    fn words(w: &[u32]) -> Vec<u8> {
        w.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    #[test]
    fn shader_framing_stage_and_feature_level() {
        let vs = ProgramKind::Vertex;
        let fl = D3D_FEATURE_LEVEL_10_0;
        let ret = 0x0100_003e;
        let program = words(&[0x10040, 3, ret]);
        let shader = build_container(&[(FOURCC_SHDR, &program)]);
        assert!(validate(&shader, vs, fl).is_ok());
        assert!(validate(&shader, ProgramKind::Pixel, fl).is_err());
        assert!(validate(&shader[..shader.len() - 1], vs, fl).is_err());
        let duplicate = build_container(&[(FOURCC_SHDR, &program), (FOURCC_SHEX, &program)]);
        assert!(validate(&duplicate, vs, fl).is_err());
        let newer = build_container(&[(FOURCC_SHDR, &words(&[0x10041, 3, ret]))]);
        assert!(validate(&newer, vs, fl).is_err());
        assert!(validate(&newer, vs, D3D_FEATURE_LEVEL_10_1).is_ok());
        for bad in [
            vec![0x10050, 3, ret], // SM5
            vec![0x10040, 4, ret], // truncated
            vec![0x10040, 3, 0],   // zero-length instruction
            vec![0x10040, 3, 53],  // missing custom-data length
            vec![0x10040, 4, 53, u32::MAX],
        ] {
            let blob = build_container(&[(FOURCC_SHDR, &words(&bad))]);
            assert!(validate(&blob, vs, D3D_FEATURE_LEVEL_10_1).is_err());
        }
        let malformed = build_container(&[(FOURCC_DXIL, &words(&[0x10060, 4, 0x4c495844, 0]))]);
        assert!(validate(&malformed, vs, fl).is_err());
    }

    #[test]
    fn layout_accepts_signature_only_and_checks_semantics() {
        let mut sig = words(&[1, 8, 32, 2, 0, 3, 0, 0xf0f]);
        sig.extend_from_slice(b"POSITION\0");
        let blob = build_container(&[(*b"ISGN", &sig)]);
        let mut e = D3D11_INPUT_ELEMENT_DESC {
            SemanticName: c"position".as_ptr().cast(),
            SemanticIndex: 2,
            Format: 2,
            InputSlot: 1,
            AlignedByteOffset: u32::MAX,
            InputSlotClass: 0,
            InstanceDataStepRate: 0,
        };
        let fl = D3D_FEATURE_LEVEL_10_0;
        unsafe {
            assert!(validate_layout(&blob, &e, 1, fl).is_ok());
            assert!(validate_layout(&blob, null(), 0, fl).is_err());
            assert!(validate_layout(&blob, null(), 1, fl).is_err());
            e.SemanticIndex = 1;
            assert!(validate_layout(&blob, &e, 1, fl).is_err());
            e.SemanticIndex = 2;
            e.InputSlot = 16;
            assert!(validate_layout(&blob, &e, 1, fl).is_err());
            assert!(validate_layout(&blob, &e, 1, D3D_FEATURE_LEVEL_10_1).is_ok());
            e.InputSlot = MAX_VERTEX_SLOTS;
            assert!(validate_layout(&blob, &e, 1, D3D_FEATURE_LEVEL_10_1)
                .unwrap_err()
                .contains("Metal vertex slot limit"));
            sig[16..20].copy_from_slice(&6u32.to_le_bytes()); // SV_VertexID
            let system = build_container(&[(*b"ISGN", &sig)]);
            assert!(validate_layout(&system, null(), 0, fl).is_ok());
            let malformed = build_container(&[(*b"ISGN", &sig[..24])]);
            assert!(validate_layout(&malformed, null(), 0, fl).is_err());
        }
    }
}
