//! Native linkage is by semantic, including the separate primitive table.
//! Registers on opposite sides of the rasterizer can be packed differently.
use crate::{
    dxbc::{Container, ProgramKind, FOURCC_PSV0},
    signature::{read_signature, SignatureKind as Sig, SignatureParameter},
    Error, StageInfo,
};

fn invalid(s: impl Into<String>) -> Error {
    Error::InvalidInput(s.into())
}

/// The portable part of the stage contract. Cross-check it with the bitcode
/// when compiling and with the persisted reflection on every native lookup.
pub(super) fn stage_info(c: &Container<'_>, kind: ProgramKind) -> Result<StageInfo, Error> {
    let profile = c
        .program()
        .ok_or_else(|| invalid("missing mesh program header"))?;
    if profile.kind != kind {
        return Err(invalid(format!("expected a {kind:?} program")));
    }
    if (profile.major, profile.minor) < (6, 5) || profile.dxil_version < 0x105 {
        return Err(invalid("mesh stages require SM 6.5 and DXIL 1.5 or later"));
    }
    if profile.major != 6 || profile.minor > 8 || profile.dxil_version >> 8 != 1 {
        return Err(Error::Unsupported(format!(
            "mesh profile {} DXIL {:#x}",
            profile.profile(),
            profile.dxil_version
        )));
    }
    let p = c
        .part(FOURCC_PSV0)
        .ok_or_else(|| invalid("missing mesh PSV0"))?;
    let size = p.get(..4).ok_or_else(|| invalid("truncated mesh PSV0"))?;
    let size = u32::from_le_bytes(size.try_into().unwrap()) as usize;
    if size > p.len() - 4 {
        return Err(invalid("truncated mesh PSV0 runtime record"));
    }
    if size < 48 {
        return Err(Error::Unsupported(
            "mesh PSV0 without group dimensions".into(),
        ));
    }
    let word = |i| u32::from_le_bytes(p[i..i + 4].try_into().unwrap());
    let threadgroup_size = [word(40), word(44), word(48)];
    let [x, y, z] = threadgroup_size;
    if x == 0 || y == 0 || z == 0 || x.saturating_mul(y).saturating_mul(z) > 128 {
        return Err(invalid("invalid AS/MS threadgroup size"));
    }
    let payload = |bytes: u32| {
        if bytes > 16384 {
            Err(invalid("mesh payload exceeds 16 KiB"))
        } else if bytes % 4 != 0 {
            Err(Error::Unsupported("sub-dword mesh payload".into()))
        } else {
            Ok(bytes)
        }
    };
    match (kind, p[28]) {
        (ProgramKind::Amplification, 14) => Ok(StageInfo::Amplification {
            threadgroup_size,
            max_payload_size_in_bytes: payload(word(4))?,
        }),
        (ProgramKind::Mesh, 13) => {
            let vertices = word(16) & 0xffff;
            let primitives = word(16) >> 16;
            if vertices > 256 || primitives > 256 {
                return Err(invalid("mesh output maximum exceeds 256"));
            }
            if vertices == 0 || primitives == 0 || !matches!(p[31], 1 | 2) {
                return Err(Error::Unsupported(format!(
                    "mesh output maxima {vertices}/{primitives}, topology {}",
                    p[31]
                )));
            }
            Ok(StageInfo::Mesh {
                threadgroup_size,
                max_payload_size_in_bytes: payload(word(12))?,
                max_vertex_output_count: vertices,
                max_primitive_output_count: primitives,
                primitive_topology: u32::from(p[31]),
            })
        }
        _ => Err(invalid("PSV0 mesh stage disagreement")),
    }
}

pub(super) fn primitives<'a>(c: &Container<'a>) -> Result<Vec<SignatureParameter<'a>>, Error> {
    if c.parts
        .iter()
        .any(|p| matches!(&p.fourcc, b"PSG1" | b"PCSG"))
    {
        read_signature(c, Sig::PatchConstant)
    } else {
        Ok(vec![])
    }
}

fn check_pixel(mesh: &Container<'_>, pixel: &Container<'_>) -> Result<(), Error> {
    if pixel.program().map(|p| p.kind) != Some(ProgramKind::Pixel) {
        return Err(invalid("expected a pixel program"));
    }
    if pixel.is_sm4_bytecode() {
        return Err(Error::Unsupported(
            "native mesh linkage requires a DXIL pixel shader".into(),
        ));
    }
    let mut outputs = read_signature(mesh, Sig::Output)?;
    outputs.extend(primitives(mesh)?);
    for input in read_signature(pixel, Sig::Input)? {
        match input.system_value_type {
            0 | 1 | 4 | 5 | 7 => {}
            9 | 10 => continue, // rasterizer supplies front-face and sample index
            other => {
                return Err(Error::Unsupported(format!(
                    "mesh pixel system input {other}"
                )))
            }
        }
        let matches = |o: &&SignatureParameter<'_>| {
            o.system_value_type == input.system_value_type
                && o.matches(input.semantic_name, input.semantic_index)
        };
        let mut found = outputs.iter().filter(matches);
        let name = format!("{}{}", input.semantic_name, input.semantic_index);
        let output = found
            .next()
            .ok_or_else(|| invalid(format!("missing mesh output {name}")))?;
        if found.next().is_some() {
            return Err(invalid(format!("ambiguous mesh output {name}")));
        }
        if output.component_type != input.component_type
            || output.mask.count_ones() != input.mask.count_ones()
            || output.min_precision != input.min_precision
        {
            return Err(Error::Unsupported(format!(
                "mesh pixel type or width mismatch for {name}"
            )));
        }
        if [output.mask, input.mask].iter().any(|&m| m == 0 || m > 15) {
            return Err(invalid("bad mesh varying mask"));
        }
        let written = (output.mask & !output.read_write_mask) >> output.mask.trailing_zeros();
        let read = (input.mask & input.read_write_mask) >> input.mask.trailing_zeros();
        if read & !written != 0 {
            return Err(invalid(format!(
                "pixel reads unwritten mesh lanes of {name}"
            )));
        }
    }
    Ok(())
}

pub(crate) fn check_link(
    amplification: Option<&[u8]>,
    mesh: &[u8],
    pixel: Option<&[u8]>,
) -> Result<(Option<StageInfo>, StageInfo), Error> {
    let mesh = Container::parse(mesh)?;
    let m = stage_info(&mesh, ProgramKind::Mesh)?;
    let a = amplification
        .map(|bytes| stage_info(&Container::parse(bytes)?, ProgramKind::Amplification))
        .transpose()?;
    let expected = match &a {
        Some(StageInfo::Amplification {
            max_payload_size_in_bytes,
            ..
        }) => *max_payload_size_in_bytes,
        _ => 0,
    };
    if !matches!(m, StageInfo::Mesh { max_payload_size_in_bytes, .. } if max_payload_size_in_bytes == expected)
    {
        return Err(invalid("amplification and mesh payload sizes disagree"));
    }
    if let Some(bytes) = pixel {
        check_pixel(&mesh, &Container::parse(bytes)?)?;
    }
    Ok((a, m))
}

#[cfg(test)]
mod tests {
    use super::*;
    const AS: &[u8] = include_bytes!("../../../../d3d12-metal/tests/fixtures/mesh.as.dxil");
    const MS: &[u8] = include_bytes!("../../../../d3d12-metal/tests/fixtures/mesh.ms.dxil");
    const DIRECT: &[u8] =
        include_bytes!("../../../../d3d12-metal/tests/fixtures/mesh_direct.ms.dxil");
    const PS: &[u8] = include_bytes!("../../../../d3d12-metal/tests/fixtures/mesh.ps.dxil");

    #[test]
    fn original_contract_is_available_without_a_compiler() {
        let (a, m) = check_link(Some(AS), MS, Some(PS)).unwrap();
        assert_eq!(
            a,
            Some(StageInfo::Amplification {
                threadgroup_size: [4, 1, 1],
                max_payload_size_in_bytes: 16,
            })
        );
        assert_eq!(
            m,
            StageInfo::Mesh {
                threadgroup_size: [4, 1, 1],
                max_payload_size_in_bytes: 16,
                max_vertex_output_count: 4,
                max_primitive_output_count: 2,
                primitive_topology: 2,
            }
        );
        check_link(None, DIRECT, None).unwrap();
        check_link(None, DIRECT, Some(PS)).unwrap();
        for bad in [
            check_link(None, MS, None),
            check_link(Some(AS), DIRECT, None),
            check_link(Some(MS), MS, None),
            check_link(None, DIRECT, Some(AS)),
        ] {
            assert!(matches!(bad, Err(Error::InvalidInput(_))), "{bad:?}");
        }
    }

    #[test]
    fn linkage_uses_the_original_semantic_and_its_read_lanes() {
        let mut bytes = PS.to_vec();
        let start = Container::parse(PS)
            .unwrap()
            .part(*b"ISG1")
            .unwrap()
            .as_ptr() as usize
            - PS.as_ptr() as usize;
        let color = start + 8 + 32;
        bytes[color + 20..color + 24].copy_from_slice(&7u32.to_le_bytes());
        let name =
            start + u32::from_le_bytes(bytes[color + 4..color + 8].try_into().unwrap()) as usize;
        bytes[name..name + 5].copy_from_slice(b"CoLoR");
        check_link(None, DIRECT, Some(&bytes)).unwrap();
        bytes[color + 24] = 3;
        assert!(matches!(
            check_link(None, DIRECT, Some(&bytes)),
            Err(Error::Unsupported(_))
        ));
        bytes[color + 24] = 15;
        bytes[name] = b'X';
        assert!(matches!(
            check_link(None, DIRECT, Some(&bytes)),
            Err(Error::InvalidInput(_))
        ));
    }

    #[test]
    fn link_rejects_a_pre_mesh_dxil_revision_without_importing_the_body() {
        let c = Container::parse(DIRECT).unwrap();
        let part = c.part(crate::dxbc::FOURCC_DXIL).unwrap();
        let at = part.as_ptr() as usize - DIRECT.as_ptr() as usize + 12;
        let mut bytes = DIRECT.to_vec();
        bytes[at..at + 4].copy_from_slice(&0x104u32.to_le_bytes());
        assert!(matches!(
            check_link(None, &bytes, None),
            Err(Error::InvalidInput(e)) if e.contains("DXIL 1.5")
        ));
    }
}
