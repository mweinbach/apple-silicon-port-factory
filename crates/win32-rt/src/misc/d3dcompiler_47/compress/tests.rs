use super::*;

fn sample(large: bool) -> Vec<u8> {
    let private = vec![0x5b; if large { 72531 } else { 15 }];
    let code = [0x40u32, 3, 0x100003e].map(u32::to_le_bytes).concat();
    build_dxbc_container(
        1u32.to_le_bytes(),
        &[
            (*b"SHDR", &code),
            (*b"STAT", &private),
            (*b"ISGN", EMPTY),
            (*b"OSGN", EMPTY),
        ],
    )
    .unwrap()
}

#[test]
fn bscd_groups_by_tag_preserves_payloads_and_recovers_empty_signatures() {
    let program = sample(true);
    let raw = [0xffff0300u32, 0xffff].map(u32::to_le_bytes).concat();
    let keep = pack(&[&program, &raw], true).unwrap();
    assert_eq!(&keep[..8], b"BSCD\x01\x00\x01\x00");
    assert_eq!(&keep[32..36], b"MSCF");
    assert!(keep.len() < program.len());
    let all = BTreeMap::from([(1, 0), (0, 1), (20, 2)]);
    let (total, decoded) = unpack(&keep, &all).unwrap();
    assert_eq!(total, 2);
    assert_eq!(decoded, vec![(0, raw), (1, program.clone())]);
    let reduced = pack(&[&program], false).unwrap();
    let (total, decoded) = unpack(&reduced, &all).unwrap();
    assert_eq!(total, 1);
    let parsed = ParsedDxbc::parse_signed(&decoded[0].1).unwrap();
    assert_eq!(parsed.part(b"ISGN"), Some(EMPTY));
    assert_eq!(parsed.part(b"OSGN"), Some(EMPTY));
    assert!(parsed.part(b"STAT").is_none());
    for n in 0..reduced.len() {
        assert!(unpack(&reduced[..n], &all).is_none());
    }
    for index in [0, 4, 8, 16, 32, 40, 62, 74, reduced.len() - 1] {
        let mut invalid = reduced.clone();
        invalid[index] ^= 1;
        assert!(unpack(&invalid, &all).is_none(), "{index}");
    }
}

#[test]
fn lzx_frame_alignment_and_repeated_history() {
    // Intel transform bit clear, uncompressed LZX block length 4.
    let bytes = [
        0x00, 0x30, 0x40, 0x00, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 2, 3, 4,
    ];
    let mut out = Vec::new();
    let mut reader = lzx::Lzx::new(21).unwrap();
    reader.frame(&bytes, 4, &mut out).unwrap();
    reader.finish(&mut out).unwrap();
    assert_eq!(out, [1, 2, 3, 4]);
    for n in 0..bytes.len() {
        let mut state = lzx::Lzx::new(21).unwrap();
        assert!(state.frame(&bytes[..n], 4, &mut Vec::new()).is_none());
    }
}

#[test]
fn unaligned_export_buffers_and_rejected_input() {
    unsafe {
        let shader = sample(false);
        let arg = ShaderData {
            data: shader.as_ptr().cast(),
            size: shader.len(),
        };
        let mut args = [0xadu8; 18];
        let ptr = args.as_mut_ptr().add(1).cast::<ShaderData>();
        ptr.write_unaligned(arg);
        let mut result = [0xedu8; 18];
        let out = result.as_mut_ptr().add(1).cast::<*mut c_void>();
        assert_eq!(D3DCompressShaders(1, ptr, 2, out), E_FAIL);
        assert!(out.read_unaligned().is_null());
        assert_eq!(D3DCompressShaders(1, ptr, 1, out), S_OK);
        let blob = out.read_unaligned();
        let bytes = super::super::tests::take_blob_bytes(blob);
        let sentinel = 0x1234usize as *mut c_void;
        out.write_unaligned(sentinel);
        out.add(1).write_unaligned(sentinel);
        let mut total = [0xcdu8; 6];
        let n = total.as_mut_ptr().add(1).cast::<u32>();
        let indices = [0u32, 0];
        for (len, flags) in [(bytes.len() - 1, 0), (bytes.len(), 2)] {
            assert_eq!(
                D3DDecompressShaders(
                    bytes.as_ptr().cast(),
                    len,
                    2,
                    0,
                    indices.as_ptr(),
                    flags,
                    out,
                    n
                ),
                E_FAIL
            );
            assert_eq!(out.read_unaligned(), sentinel);
            assert_eq!(total, [0xcd; 6]);
        }
        assert_eq!(
            D3DDecompressShaders(
                bytes.as_ptr().cast(),
                bytes.len(),
                2,
                15,
                indices.as_ptr(),
                0,
                out,
                n
            ),
            S_OK
        );
        assert_eq!(
            super::super::tests::take_blob_bytes(out.read_unaligned()),
            shader
        );
        assert_eq!(out.add(1).read_unaligned(), sentinel);
        assert_eq!(n.read_unaligned(), 1);
        assert_eq!(
            (total[0], total[5], result[0], result[17]),
            (0xcd, 0xcd, 0xed, 0xed)
        );
    }
}
