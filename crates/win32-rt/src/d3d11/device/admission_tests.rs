//! Validation-only COM calls stop before allocating device objects.
use super::*;
use dxil_metal::dxbc::build_container;
use std::ptr::{null, null_mut};

fn words(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|v| v.to_le_bytes()).collect()
}

#[test]
fn validate_only_checks_stage_and_program_length_and_clears_failed_output() {
    let vs = build_container(&[(*b"SHDR", &words(&[0x10040, 3, 0x0100003e]))]);
    unsafe {
        assert_eq!(
            create_vertex_shader(
                null_mut(),
                vs.as_ptr().cast(),
                vs.len(),
                null_mut(),
                null_mut()
            ),
            S_FALSE
        );
        let mut out = std::ptr::dangling_mut();
        assert_eq!(
            create_compute_shader(
                null_mut(),
                vs.as_ptr().cast(),
                vs.len(),
                null_mut(),
                &mut out
            ),
            E_INVALIDARG
        );
        assert!(out.is_null());
        for invalid in [
            build_container(&[]),
            build_container(&[(*b"SHEX", &words(&[0x10050, 40, 0x0100003e]))]),
            build_container(&[(*b"SHDR", &words(&[0x10060, 3, 0x0100003e]))]),
            build_container(&[
                (*b"SHDR", &words(&[0x10040, 3, 0x0100003e])),
                (*b"SHEX", &words(&[0x10050, 3, 0x0100003e])),
            ]),
        ] {
            assert_eq!(
                create_vertex_shader(
                    null_mut(),
                    invalid.as_ptr().cast(),
                    invalid.len(),
                    null_mut(),
                    null_mut()
                ),
                E_INVALIDARG
            );
        }
    }
}

fn validate(bytes: &[u8], index: Option<u32>) -> HRESULT {
    let element = D3D11_INPUT_ELEMENT_DESC {
        SemanticName: b"pOsItIoN\0".as_ptr(),
        SemanticIndex: index.unwrap_or_default(),
        Format: 2,
        InputSlot: 0,
        AlignedByteOffset: 0,
        InputSlotClass: 0,
        InstanceDataStepRate: 0,
    };
    unsafe {
        create_input_layout(
            null_mut(),
            index.map_or(null(), |_| &element),
            index.is_some() as u32,
            bytes.as_ptr().cast(),
            bytes.len(),
            null_mut(),
        )
    }
}

#[test]
fn layout_accepts_signature_only_and_checks_consumed_names_and_indices() {
    // ISGN uses 24-byte entries. ISG1 adds stream and minimum precision.
    // Both here use a non-default offset to the first parameter.
    for extended in [false, true] {
        let stride = if extended { 32 } else { 24 };
        let name = 12 + 4 * stride;
        let mut sig = words(&[4, 12, 0]);
        for (reg, (sysval, index, mask)) in
            [(0, 2, 0xf0f), (6, 0, 0x101), (8, 0, 0x101), (0, 3, 0xf)]
                .into_iter()
                .enumerate()
        {
            if extended {
                sig.extend(words(&[0]));
            }
            let off = match sysval {
                6 => 9,
                8 => 21,
                _ => 0,
            };
            let ty = if sysval == 0 { 3 } else { 1 };
            sig.extend(words(&[name + off, index, sysval, ty, reg as u32, mask]));
            if extended {
                sig.extend(words(&[0]));
            }
        }
        sig.extend_from_slice(b"POSITION\0SV_VertexID\0SV_InstanceID\0\0");
        let tag = if extended { *b"ISG1" } else { *b"ISGN" };
        let bytes = build_container(&[(tag, &sig)]);
        assert_eq!(validate(&bytes, Some(2)), S_FALSE);
        assert_eq!(validate(&bytes, Some(0)), E_INVALIDARG);
        assert_eq!(validate(&bytes, None), E_INVALIDARG);
        // Change the first system input to overlap POSITION, use a
        // sentinel register or give it a floating-point component type.
        let base = 12 + stride as usize + if extended { 4 } else { 0 };
        for (offset, value) in [(16, 0u32), (16, u32::MAX), (12, 3)] {
            let mut invalid = sig.clone();
            let pos = base + offset;
            invalid[pos..pos + 4].copy_from_slice(&value.to_le_bytes());
            assert_eq!(
                validate(&build_container(&[(tag, &invalid)]), Some(2)),
                E_INVALIDARG
            );
        }
        sig[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            validate(&build_container(&[(tag, &sig)]), Some(2)),
            E_INVALIDARG
        );
    }
    let empty = build_container(&[(*b"ISGN", &words(&[0, 8]))]);
    assert_eq!(validate(&empty, None), S_FALSE);
    assert_eq!(validate(&build_container(&[]), None), E_INVALIDARG);
}
