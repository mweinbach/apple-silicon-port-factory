// Blob, file and include conformance cases adapted from Wine 12.0-rc2,
// dlls/d3dcompiler_43/tests/{blob,hlsl_d3d9}.c (LGPL-2.1-or-later).
// Copyright 2010 Rico Schüller, 2010 Travis Athougies, and
// 2020 Zebediah Figura for CodeWeavers.

use super::dxbc::{
    build_dxbc_container, dxbc_checksum, strip_dxbc_container, D3DCOMPILER_STRIP_DEBUG_INFO,
    D3DCOMPILER_STRIP_PRIVATE_DATA, D3DCOMPILER_STRIP_REFLECTION_DATA, D3D_BLOB_ALL_SIGNATURE_BLOB,
    D3D_BLOB_INPUT_AND_OUTPUT_SIGNATURE_BLOB, D3D_BLOB_INPUT_SIGNATURE_BLOB, D3D_BLOB_PRIVATE_DATA,
    D3D_BLOB_ROOT_SIGNATURE,
};
use super::preproc::{D3dShaderMacro, D3D_COMPILE_STANDARD_FILE_INCLUDE};
use super::reflect::{
    make_cstring, D3d12ShaderDesc, D3d12ShaderInputBindDesc, D3d12SignatureParameterDesc,
    D3dShaderBufferDesc, D3dShaderTypeDesc, D3dShaderVariableDesc, D3D_CT_CBUFFER,
    D3D_DISASM_ENABLE_DEFAULT_VALUE_PRINTS, D3D_DISASM_ENABLE_INSTRUCTION_NUMBERING,
    D3D_FEATURE_LEVEL_11_1, D3D_SHADER_REQUIRES_DOUBLES, D3D_SHADER_REQUIRES_EARLY_DEPTH_STENCIL,
    D3D_SIT_CBUFFER, D3D_SIT_TEXTURE, D3D_SRV_DIMENSION_TEXTURE2D, IID_ID3D11_SHADER_REFLECTION_47,
    IID_ID3D12_SHADER_REFLECTION,
};
use super::*;

fn build_test_dxbc(parts: &[([u8; 4], &[u8])]) -> Vec<u8> {
    build_dxbc_container([1, 0, 0, 0], parts).unwrap()
}

fn parse_chunk_fourccs(bytes: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
    assert!(bytes.len() >= 32 && &bytes[0..4] == b"DXBC");
    let total = u32::from_le_bytes(bytes[24..28].try_into().unwrap()) as usize;
    assert_eq!(total, bytes.len());
    assert_eq!(&bytes[4..20], &dxbc_checksum(&bytes[20..]));
    let n = u32::from_le_bytes(bytes[28..32].try_into().unwrap()) as usize;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let off = u32::from_le_bytes(bytes[32 + i * 4..36 + i * 4].try_into().unwrap()) as usize;
        let fcc: [u8; 4] = bytes[off..off + 4].try_into().unwrap();
        let len = u32::from_le_bytes(bytes[off + 4..off + 8].try_into().unwrap()) as usize;
        out.push((fcc, bytes[off + 8..off + 8 + len].to_vec()));
    }
    out
}

pub(super) unsafe fn take_blob_bytes(blob_ptr: *mut c_void) -> Vec<u8> {
    assert!(!blob_ptr.is_null());
    let obj = blob_ptr as *mut Obj<blob::Blob>;
    let data = Obj::get(obj).0.clone();
    Obj::release(obj);
    data
}

/// Build a realistic SM 5.1 RDEF chunk with a nested struct, default values, and resource bindings.
fn build_synthetic_rdef_sm51() -> Vec<u8> {
    let mut buf: Vec<u8> = Vec::new();
    let push_u32 = |b: &mut Vec<u8>, v: u32| b.extend_from_slice(&v.to_le_bytes());
    let push_u16 = |b: &mut Vec<u8>, v: u16| b.extend_from_slice(&v.to_le_bytes());
    let push_cstr = |b: &mut Vec<u8>, s: &str| -> u32 {
        let off = b.len() as u32;
        b.extend_from_slice(s.as_bytes());
        b.push(0);
        while b.len() % 4 != 0 {
            b.push(0);
        }
        off
    };

    // Reserve 60-byte RD11 SM5.1 header
    buf.resize(60, 0);

    // Resource bindings (2 entries, stride 40 bytes = SM 5.1)
    let rb_off = buf.len() as u32;
    buf.resize(buf.len() + 2 * 40, 0);

    // Constant buffers (1 entry, stride 24 bytes)
    let cb_off = buf.len() as u32;
    buf.resize(buf.len() + 24, 0);

    // Variables (2 entries, stride 40 bytes)
    let var_off = buf.len() as u32;
    buf.resize(buf.len() + 2 * 40, 0);

    // Types (stride 36 bytes): t_mat4x4, t_struct, t_float3, t_float
    let t_mat_off = buf.len() as u32;
    buf.resize(buf.len() + 36, 0);
    let t_struct_off = buf.len() as u32;
    buf.resize(buf.len() + 36, 0);
    let t_f3_off = buf.len() as u32;
    buf.resize(buf.len() + 36, 0);
    let t_f1_off = buf.len() as u32;
    buf.resize(buf.len() + 36, 0);

    // Struct members (2 entries, stride 12 bytes)
    let mem_off = buf.len() as u32;
    buf.resize(buf.len() + 2 * 12, 0);

    // Default value for var 1 (16 bytes: 1.0, 2.0, 3.0, 4.0)
    let def_off = buf.len() as u32;
    for f in [1.0f32, 2.0, 3.0, 4.0] {
        buf.extend_from_slice(&f.to_le_bytes());
    }

    // Strings
    let s_creator = push_cstr(&mut buf, "Synthetic FXC 10.1");
    let s_cb = push_cstr(&mut buf, "PerObject");
    let s_tex = push_cstr(&mut buf, "AlbedoTex");
    let s_v_mvp = push_cstr(&mut buf, "g_MVP");
    let s_v_mat = push_cstr(&mut buf, "g_Material");
    let s_t_mat = push_cstr(&mut buf, "float4x4");
    let s_t_struct = push_cstr(&mut buf, "MaterialParams");
    let s_t_f3 = push_cstr(&mut buf, "float3");
    let s_t_f1 = push_cstr(&mut buf, "float");
    let s_m_albedo = push_cstr(&mut buf, "albedo");
    let s_m_rough = push_cstr(&mut buf, "roughness");

    // Fill header
    let mut hdr = Vec::with_capacity(60);
    push_u32(&mut hdr, 1); // cb_count
    push_u32(&mut hdr, cb_off);
    push_u32(&mut hdr, 2); // rb_count
    push_u32(&mut hdr, rb_off);
    push_u32(&mut hdr, 0xFFFE_0501); // vs_5_1
    push_u32(&mut hdr, 0x500); // flags
    push_u32(&mut hdr, s_creator);
    hdr.extend_from_slice(b"\x13\x13D%"); // SM 5.1 RD11 magic
    push_u32(&mut hdr, 60); // hdr_size
    push_u32(&mut hdr, 24); // cb_stride
    push_u32(&mut hdr, 40); // rb_stride (SM 5.1)
    push_u32(&mut hdr, 40); // var_stride
    push_u32(&mut hdr, 36); // type_stride
    push_u32(&mut hdr, 12); // member_stride
    push_u32(&mut hdr, 0);
    buf[0..60].copy_from_slice(&hdr);

    // Fill RB 0: cbuffer PerObject at b2 space 1, uID 0
    let mut rb0 = Vec::with_capacity(40);
    push_u32(&mut rb0, s_cb);
    push_u32(&mut rb0, D3D_SIT_CBUFFER);
    push_u32(&mut rb0, 0);
    push_u32(&mut rb0, 0);
    push_u32(&mut rb0, 0);
    push_u32(&mut rb0, 2); // bind_point
    push_u32(&mut rb0, 1); // bind_count
    push_u32(&mut rb0, 0);
    push_u32(&mut rb0, 1); // space
    push_u32(&mut rb0, 0); // u_id
    buf[rb_off as usize..rb_off as usize + 40].copy_from_slice(&rb0);

    // Fill RB 1: Texture2D AlbedoTex at t4 space 2, uID 7
    let mut rb1 = Vec::with_capacity(40);
    push_u32(&mut rb1, s_tex);
    push_u32(&mut rb1, D3D_SIT_TEXTURE);
    push_u32(&mut rb1, 5); // FLOAT
    push_u32(&mut rb1, D3D_SRV_DIMENSION_TEXTURE2D);
    push_u32(&mut rb1, u32::MAX);
    push_u32(&mut rb1, 4); // bind_point
    push_u32(&mut rb1, 1); // bind_count
    push_u32(&mut rb1, 0xC);
    push_u32(&mut rb1, 2); // space
    push_u32(&mut rb1, 7); // u_id
    buf[rb_off as usize + 40..rb_off as usize + 80].copy_from_slice(&rb1);

    // Fill CB 0
    let mut cb0 = Vec::with_capacity(24);
    push_u32(&mut cb0, s_cb);
    push_u32(&mut cb0, 2);
    push_u32(&mut cb0, var_off);
    push_u32(&mut cb0, 80); // 64 + 16
    push_u32(&mut cb0, 0);
    push_u32(&mut cb0, D3D_CT_CBUFFER);
    buf[cb_off as usize..cb_off as usize + 24].copy_from_slice(&cb0);

    // Fill Var 0: g_MVP (offset 0, size 64)
    let mut v0 = Vec::with_capacity(40);
    push_u32(&mut v0, s_v_mvp);
    push_u32(&mut v0, 0);
    push_u32(&mut v0, 64);
    push_u32(&mut v0, 2); // D3D_SVF_USED
    push_u32(&mut v0, t_mat_off);
    push_u32(&mut v0, 0);
    push_u32(&mut v0, u32::MAX);
    push_u32(&mut v0, 0);
    push_u32(&mut v0, u32::MAX);
    push_u32(&mut v0, 0);
    buf[var_off as usize..var_off as usize + 40].copy_from_slice(&v0);

    // Fill Var 1: g_Material (offset 64, size 16, with default value)
    let mut v1 = Vec::with_capacity(40);
    push_u32(&mut v1, s_v_mat);
    push_u32(&mut v1, 64);
    push_u32(&mut v1, 16);
    push_u32(&mut v1, 2);
    push_u32(&mut v1, t_struct_off);
    push_u32(&mut v1, def_off);
    push_u32(&mut v1, u32::MAX);
    push_u32(&mut v1, 0);
    push_u32(&mut v1, u32::MAX);
    push_u32(&mut v1, 0);
    buf[var_off as usize + 40..var_off as usize + 80].copy_from_slice(&v1);

    // Fill Types
    let fill_ty = |b: &mut Vec<u8>,
                   off: u32,
                   cls: u16,
                   ty: u16,
                   r: u16,
                   c: u16,
                   el: u16,
                   mems: u16,
                   moff: u32,
                   noff: u32| {
        let mut t = Vec::with_capacity(36);
        push_u16(&mut t, cls);
        push_u16(&mut t, ty);
        push_u16(&mut t, r);
        push_u16(&mut t, c);
        push_u16(&mut t, el);
        push_u16(&mut t, mems);
        push_u32(&mut t, moff);
        push_u32(&mut t, 0);
        push_u32(&mut t, 0);
        push_u32(&mut t, 0);
        push_u32(&mut t, 0);
        push_u32(&mut t, noff);
        b[off as usize..off as usize + 36].copy_from_slice(&t);
    };
    fill_ty(&mut buf, t_mat_off, 3, 3, 4, 4, 0, 0, 0, s_t_mat); // MATRIX_COLUMNS float4x4
    fill_ty(&mut buf, t_struct_off, 5, 0, 1, 4, 0, 2, mem_off, s_t_struct); // STRUCT 2 members
    fill_ty(&mut buf, t_f3_off, 1, 3, 1, 3, 0, 0, 0, s_t_f3); // VECTOR float3
    fill_ty(&mut buf, t_f1_off, 0, 3, 1, 1, 0, 0, 0, s_t_f1); // SCALAR float

    // Struct members
    let mut m0 = Vec::with_capacity(12);
    push_u32(&mut m0, s_m_albedo);
    push_u32(&mut m0, t_f3_off);
    push_u32(&mut m0, 0);
    buf[mem_off as usize..mem_off as usize + 12].copy_from_slice(&m0);

    let mut m1 = Vec::with_capacity(12);
    push_u32(&mut m1, s_m_rough);
    push_u32(&mut m1, t_f1_off);
    push_u32(&mut m1, 12);
    buf[mem_off as usize + 12..mem_off as usize + 24].copy_from_slice(&m1);

    buf
}

fn build_synthetic_sig1(entries: &[(&str, u32, u32, u32, u32, u8, u8, u32, u32)]) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    buf.extend_from_slice(&8u32.to_le_bytes());
    let mut str_off = 8 + entries.len() * 32;
    let mut strs = Vec::new();
    for &(name, idx, reg, sv, comp, mask, rw, stream, minp) in entries {
        buf.extend_from_slice(&stream.to_le_bytes());
        buf.extend_from_slice(&(str_off as u32).to_le_bytes());
        buf.extend_from_slice(&idx.to_le_bytes());
        buf.extend_from_slice(&sv.to_le_bytes());
        buf.extend_from_slice(&comp.to_le_bytes());
        buf.extend_from_slice(&reg.to_le_bytes());
        buf.push(mask);
        buf.push(rw);
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&minp.to_le_bytes());

        strs.extend_from_slice(name.as_bytes());
        strs.push(0);
        while strs.len() % 4 != 0 {
            strs.push(0);
        }
        str_off = 8 + entries.len() * 32 + strs.len();
    }
    buf.extend_from_slice(&strs);
    buf
}

#[test]
fn strip_shader_removes_requested_chunks_and_resigns_dxbc() {
    let dxbc = build_test_dxbc(&[
        (*b"RDEF", b"reflection-table"),
        (*b"STAT", b"shader-stats-payload-1234"),
        (*b"SDBG", b"debug-symbols"),
        (*b"SPDB", b"pdb-blob"),
        (*b"PRIV", b"private-user-data"),
        (*b"ISGN", b"in-sig"),
        (*b"SHEX", b"bytecode-payload-0123456789abcdef"),
    ]);

    unsafe {
        let mut blob_ptr: *mut c_void = std::ptr::null_mut();
        let flags = D3DCOMPILER_STRIP_REFLECTION_DATA
            | D3DCOMPILER_STRIP_DEBUG_INFO
            | D3DCOMPILER_STRIP_PRIVATE_DATA;
        assert_eq!(
            D3DStripShader(dxbc.as_ptr(), dxbc.len(), flags, &mut blob_ptr),
            S_OK
        );
        let stripped = take_blob_bytes(blob_ptr);

        assert!(stripped.len() < dxbc.len());
        let chunks = parse_chunk_fourccs(&stripped);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0], (*b"ISGN", b"in-sig".to_vec()));
        assert_eq!(
            chunks[1],
            (*b"SHEX", b"bytecode-payload-0123456789abcdef".to_vec())
        );

        #[cfg(any(target_os = "macos", target_os = "ios"))]
        assert!(dxil_metal::dxbc::verify_checksum(&stripped));
    }
}

#[test]
fn strip_shader_checksum_handles_both_md5_padding_branches_and_bad_input() {
    for extra in [0usize, 17, 36, 44, 55, 56, 63, 64, 91] {
        let payload = vec![0xA5u8; extra];
        let dxbc = build_test_dxbc(&[(*b"SDBG", b"dbg"), (*b"DXIL", &payload)]);
        let stripped = strip_dxbc_container(&dxbc, D3DCOMPILER_STRIP_DEBUG_INFO).unwrap();
        let chunks = parse_chunk_fourccs(&stripped);
        assert_eq!(chunks, vec![(*b"DXIL", payload)]);
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        assert!(dxil_metal::dxbc::verify_checksum(&stripped));
    }

    unsafe {
        let mut out: *mut c_void = 0x1234usize as *mut c_void;
        let junk = b"NOT_A_DXBC_BLOB";
        assert_eq!(
            D3DStripShader(junk.as_ptr(), junk.len(), 0, &mut out),
            D3DERR_INVALIDCALL
        );
        assert_eq!(out as usize, 0x1234);
        assert_eq!(
            D3DStripShader(junk.as_ptr(), junk.len(), 0, NULL.cast()),
            E_FAIL
        );

        // Null args return E_INVALIDARG and clear out pointers.
        let mut code: *mut c_void = 0x1234usize as *mut c_void;
        let mut errs: *mut c_void = 0x5678usize as *mut c_void;
        assert_eq!(
            D3DCompile(
                std::ptr::null(),
                0,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                0,
                &mut code,
                &mut errs,
            ),
            E_INVALIDARG
        );
        assert!(code.is_null() && errs.is_null());

        let mut refl: *mut c_void = 0x9999usize as *mut c_void;
        assert_eq!(
            D3DReflect(std::ptr::null(), 0, std::ptr::null(), &mut refl),
            E_INVALIDARG
        );
        assert!(refl.is_null());

        // D3DCreateBlob allocates zeroed ID3DBlob of exact size.
        let mut out_blob: *mut c_void = std::ptr::null_mut();
        assert_eq!(D3DCreateBlob(64, &mut out_blob), S_OK);
        let data = take_blob_bytes(out_blob);
        assert_eq!(data.len(), 64);
        assert!(data.iter().all(|&b| b == 0));
        assert_eq!(D3DCreateBlob(0, NULL.cast()), D3DERR_INVALIDCALL);
        assert_eq!(D3DCreateBlob(0, &mut out_blob), S_OK);
        assert!(take_blob_bytes(out_blob).is_empty());
        assert_eq!(D3DCreateBlob(usize::MAX, &mut out), E_OUTOFMEMORY);
        assert_eq!(out as usize, 0x1234);
    }
}

#[test]
fn get_and_set_blob_part_roundtrip_and_resign() {
    let isg1 = build_synthetic_sig1(&[("POSITION", 0, 0, 0, 3, 0x7, 0x7, 0, 0)]);
    let osg1 = build_synthetic_sig1(&[("SV_Position", 0, 0, 1, 3, 0xF, 0x0, 0, 0)]);
    let dxbc = build_test_dxbc(&[
        (*b"ISG1", &isg1),
        (*b"OSG1", &osg1),
        (*b"RTS0", b"root-sig-bytes"),
        (*b"DXIL", b"dummy-dxil-payload"),
    ]);

    unsafe {
        // Get raw root signature part
        let mut rs_blob: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3DGetBlobPart(
                dxbc.as_ptr().cast(),
                dxbc.len(),
                D3D_BLOB_ROOT_SIGNATURE,
                0,
                &mut rs_blob
            ),
            S_OK
        );
        assert_eq!(take_blob_bytes(rs_blob), b"root-sig-bytes");

        // Get wrapped input+output signature container
        let mut io_blob: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3DGetBlobPart(
                dxbc.as_ptr().cast(),
                dxbc.len(),
                D3D_BLOB_INPUT_AND_OUTPUT_SIGNATURE_BLOB,
                0,
                &mut io_blob
            ),
            S_OK
        );
        let io_bytes = take_blob_bytes(io_blob);
        let io_chunks = parse_chunk_fourccs(&io_bytes);
        assert_eq!(io_chunks.len(), 2);
        assert_eq!(io_chunks[0].0, *b"ISG1");
        assert_eq!(io_chunks[1].0, *b"OSG1");
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        assert!(dxil_metal::dxbc::verify_checksum(&io_bytes));

        // Set private data -> verify signed container -> get it back
        let priv_data = b"my-custom-private-metadata-12345";
        let mut with_priv: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3DSetBlobPart(
                dxbc.as_ptr().cast(),
                dxbc.len(),
                D3D_BLOB_PRIVATE_DATA,
                0,
                priv_data.as_ptr().cast(),
                priv_data.len(),
                &mut with_priv,
            ),
            S_OK
        );
        let with_priv_bytes = take_blob_bytes(with_priv);
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        assert!(dxil_metal::dxbc::verify_checksum(&with_priv_bytes));

        let mut extracted_priv: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3DGetBlobPart(
                with_priv_bytes.as_ptr().cast(),
                with_priv_bytes.len(),
                D3D_BLOB_PRIVATE_DATA,
                0,
                &mut extracted_priv,
            ),
            S_OK
        );
        assert_eq!(take_blob_bytes(extracted_priv), priv_data);

        // Replace private data with new payload
        let priv_data2 = b"updated!";
        let mut updated: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3DSetBlobPart(
                with_priv_bytes.as_ptr().cast(),
                with_priv_bytes.len(),
                D3D_BLOB_PRIVATE_DATA,
                0,
                priv_data2.as_ptr().cast(),
                priv_data2.len(),
                &mut updated,
            ),
            S_OK
        );
        let updated_bytes = take_blob_bytes(updated);
        let mut extracted_priv2: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3DGetBlobPart(
                updated_bytes.as_ptr().cast(),
                updated_bytes.len(),
                D3D_BLOB_PRIVATE_DATA,
                0,
                &mut extracted_priv2,
            ),
            S_OK
        );
        assert_eq!(take_blob_bytes(extracted_priv2), priv_data2);
    }
}

#[test]
fn reflect_rejects_truncated_or_duplicate_signature_tables_without_returning_a_prefix() {
    let valid = build_synthetic_sig1(&[("POSITION", 0, 0, 0, 3, 15, 15, 0, 0)]);
    let mut truncated = valid.clone();
    truncated[..4].copy_from_slice(&2u32.to_le_bytes());
    for bytes in [
        build_test_dxbc(&[(*b"ISG1", &truncated)]),
        build_test_dxbc(&[(*b"ISG1", &valid), (*b"ISG1", &valid)]),
    ] {
        let mut unaligned = vec![0];
        unaligned.extend_from_slice(&bytes);
        for iid in [IID_ID3D11_SHADER_REFLECTION_47, IID_ID3D12_SHADER_REFLECTION] {
            let mut out = std::ptr::dangling_mut();
            let hr = unsafe {
                D3DReflect(
                    unaligned[1..].as_ptr().cast(),
                    bytes.len(),
                    (&iid as *const Guid).cast(),
                    &mut out,
                )
            };
            assert_eq!(hr, E_FAIL);
            assert!(out.is_null());
        }
    }
}

#[test]
fn reflect_sm51_dxbc_com_interfaces_and_d3d11_vs_d3d12_layouts() {
    let rdef = build_synthetic_rdef_sm51();
    let isg1 = build_synthetic_sig1(&[
        ("POSITION", 0, 0, 0, 3, 0x7, 0x7, 0, 0),
        ("TEXCOORD", 1, 1, 0, 3, 0x3, 0x3, 0, 1),
    ]);
    let osg1 = build_synthetic_sig1(&[("SV_Position", 0, 0, 1, 3, 0xF, 0x0, 0, 0)]);
    let psg1 = build_synthetic_sig1(&[("SV_TessFactor", 0, 0, 13, 3, 0x1, 0x0, 0, 0)]);

    let mut stat = [0u32; 37];
    stat[0] = 42; // InstructionCount
    stat[1] = 5; // TempRegisterCount
    stat[4] = 18; // FloatInstructionCount
    stat[19] = 7; // MovInstructionCount
    stat[20] = 2; // MovcInstructionCount
    stat[21] = 3; // ConversionInstructionCount
    stat[34] = 1; // cBarrierInstructions
    let stat_bytes: Vec<u8> = stat.iter().flat_map(|w| w.to_le_bytes()).collect();

    // Synthetic SHEX: vs_5_1 + DCL_THREAD_GROUP(8,4,2) + 2 bitwise ops (AND=1, XOR=87)
    let shex_words: [u32; 9] = [
        (1 << 16) | (5 << 4) | 1, // vs_5_1
        9,
        (4 << 24) | 155, // DCL_THREAD_GROUP, len=4
        8,
        4,
        2,
        (1 << 24) | 1,  // AND
        (1 << 24) | 87, // XOR
        (1 << 24) | 62, // RET
    ];
    let shex_bytes: Vec<u8> = shex_words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let sfi0_bytes = (D3D_SHADER_REQUIRES_DOUBLES | D3D_SHADER_REQUIRES_EARLY_DEPTH_STENCIL)
        .to_le_bytes();

    let dxbc = build_test_dxbc(&[
        (*b"RDEF", &rdef),
        (*b"ISG1", &isg1),
        (*b"OSG1", &osg1),
        (*b"PSG1", &psg1),
        (*b"STAT", &stat_bytes),
        (*b"SHEX", &shex_bytes),
        (*b"SFI0", &sfi0_bytes),
    ]);

    unsafe {
        // 1. Reflect as ID3D12ShaderReflection
        let mut refl_ptr: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3DReflect(
                dxbc.as_ptr().cast(),
                dxbc.len(),
                (&IID_ID3D12_SHADER_REFLECTION as *const Guid) as *const u8,
                &mut refl_ptr,
            ),
            S_OK
        );
        assert!(!refl_ptr.is_null());

        let vt = *(refl_ptr as *const *const usize);
        let get_desc: unsafe extern "win64" fn(*mut c_void, *mut D3d12ShaderDesc) -> HRESULT =
            std::mem::transmute(*vt.add(3));
        let get_cb_idx: unsafe extern "win64" fn(*mut c_void, u32) -> *mut c_void =
            std::mem::transmute(*vt.add(4));
        let get_cb_name: unsafe extern "win64" fn(*mut c_void, LPCSTR) -> *mut c_void =
            std::mem::transmute(*vt.add(5));
        let get_rb: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT =
            std::mem::transmute(*vt.add(6));
        let get_in: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT =
            std::mem::transmute(*vt.add(7));
        let get_out: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT =
            std::mem::transmute(*vt.add(8));
        let get_patch: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT =
            std::mem::transmute(*vt.add(9));
        let get_var_name: unsafe extern "win64" fn(*mut c_void, LPCSTR) -> *mut c_void =
            std::mem::transmute(*vt.add(10));
        let get_rb_name: unsafe extern "win64" fn(*mut c_void, LPCSTR, *mut c_void) -> HRESULT =
            std::mem::transmute(*vt.add(11));
        let get_mov: unsafe extern "win64" fn(*mut c_void) -> u32 =
            std::mem::transmute(*vt.add(12));
        let get_bitwise: unsafe extern "win64" fn(*mut c_void) -> u32 =
            std::mem::transmute(*vt.add(15));
        let get_fl: unsafe extern "win64" fn(*mut c_void, *mut u32) -> HRESULT =
            std::mem::transmute(*vt.add(19));
        let get_tg: unsafe extern "win64" fn(*mut c_void, *mut u32, *mut u32, *mut u32) -> u32 =
            std::mem::transmute(*vt.add(20));
        let get_req: unsafe extern "win64" fn(*mut c_void) -> u64 =
            std::mem::transmute(*vt.add(21));

        let mut sdesc: D3d12ShaderDesc = std::mem::zeroed();
        assert_eq!(get_desc(refl_ptr, &mut sdesc), S_OK);
        assert_eq!(sdesc.version, (1 << 16) | (5 << 4) | 1);
        assert_eq!(crate::strings::from_ansi(sdesc.creator), "Synthetic FXC 10.1");
        assert_eq!(sdesc.constant_buffers, 1);
        assert_eq!(sdesc.bound_resources, 2);
        assert_eq!(sdesc.input_parameters, 2);
        assert_eq!(sdesc.output_parameters, 1);
        assert_eq!(sdesc.patch_constant_parameters, 1);
        assert_eq!(sdesc.instruction_count, 42);
        assert_eq!(sdesc.temp_register_count, 5);
        assert_eq!(sdesc.c_barrier_instructions, 1);
        assert_eq!(get_mov(refl_ptr), 7);
        assert_eq!(get_bitwise(refl_ptr), 2);

        let mut fl = 0u32;
        assert_eq!(get_fl(refl_ptr, &mut fl), S_OK);
        assert_eq!(fl, D3D_FEATURE_LEVEL_11_1);

        let (mut gx, mut gy, mut gz) = (0, 0, 0);
        assert_eq!(get_tg(refl_ptr, &mut gx, &mut gy, &mut gz), 64);
        assert_eq!((gx, gy, gz), (8, 4, 2));
        assert_eq!(
            get_req(refl_ptr),
            D3D_SHADER_REQUIRES_DOUBLES | D3D_SHADER_REQUIRES_EARLY_DEPTH_STENCIL
        );

        // Inspect resource bindings (D3D12 includes Space and uID)
        let mut rb12: D3d12ShaderInputBindDesc = std::mem::zeroed();
        assert_eq!(
            get_rb(refl_ptr, 1, (&mut rb12 as *mut D3d12ShaderInputBindDesc).cast()),
            S_OK
        );
        assert_eq!(crate::strings::from_ansi(rb12.name), "AlbedoTex");
        assert_eq!(rb12.input_type, D3D_SIT_TEXTURE);
        assert_eq!(rb12.bind_point, 4);
        assert_eq!(rb12.space, 2);
        assert_eq!(rb12.u_id, 7);

        let mut rb12_by_name: D3d12ShaderInputBindDesc = std::mem::zeroed();
        assert_eq!(
            get_rb_name(
                refl_ptr,
                b"PerObject\0".as_ptr(),
                (&mut rb12_by_name as *mut D3d12ShaderInputBindDesc).cast()
            ),
            S_OK
        );
        assert_eq!(rb12_by_name.bind_point, 2);
        assert_eq!(rb12_by_name.space, 1);

        // Inspect signatures
        let mut ip: D3d12SignatureParameterDesc = std::mem::zeroed();
        assert_eq!(
            get_in(refl_ptr, 1, (&mut ip as *mut D3d12SignatureParameterDesc).cast()),
            S_OK
        );
        assert_eq!(crate::strings::from_ansi(ip.semantic_name), "TEXCOORD");
        assert_eq!(ip.semantic_index, 1);
        assert_eq!(ip.min_precision, 1);
        let mut op: D3d12SignatureParameterDesc = std::mem::zeroed();
        assert_eq!(
            get_out(refl_ptr, 0, (&mut op as *mut D3d12SignatureParameterDesc).cast()),
            S_OK
        );
        assert_eq!(crate::strings::from_ansi(op.semantic_name), "SV_Position");
        let mut pp: D3d12SignatureParameterDesc = std::mem::zeroed();
        assert_eq!(
            get_patch(refl_ptr, 0, (&mut pp as *mut D3d12SignatureParameterDesc).cast()),
            S_OK
        );
        assert_eq!(crate::strings::from_ansi(pp.semantic_name), "SV_TessFactor");

        // Inspect ConstantBuffer -> Variable -> Struct Type -> Members + DefaultValue
        let cb_ptr = get_cb_idx(refl_ptr, 0);
        assert_eq!(cb_ptr, get_cb_name(refl_ptr, b"PerObject\0".as_ptr()));
        let cb_vt = *(cb_ptr as *const *const usize);
        let cb_desc_fn: unsafe extern "win64" fn(*mut c_void, *mut D3dShaderBufferDesc) -> HRESULT =
            std::mem::transmute(*cb_vt.add(0));
        let cb_var_idx: unsafe extern "win64" fn(*mut c_void, u32) -> *mut c_void =
            std::mem::transmute(*cb_vt.add(1));

        let mut cb_desc: D3dShaderBufferDesc = std::mem::zeroed();
        assert_eq!(cb_desc_fn(cb_ptr, &mut cb_desc), S_OK);
        assert_eq!(crate::strings::from_ansi(cb_desc.name), "PerObject");
        assert_eq!(cb_desc.variables, 2);
        assert_eq!(cb_desc.size, 80);

        let v1_ptr = cb_var_idx(cb_ptr, 1);
        assert_eq!(v1_ptr, get_var_name(refl_ptr, b"g_Material\0".as_ptr()));
        let v_vt = *(v1_ptr as *const *const usize);
        let v_desc_fn: unsafe extern "win64" fn(*mut c_void, *mut D3dShaderVariableDesc) -> HRESULT =
            std::mem::transmute(*v_vt.add(0));
        let v_type_fn: unsafe extern "win64" fn(*mut c_void) -> *mut c_void =
            std::mem::transmute(*v_vt.add(1));
        let v_buf_fn: unsafe extern "win64" fn(*mut c_void) -> *mut c_void =
            std::mem::transmute(*v_vt.add(2));

        assert_eq!(v_buf_fn(v1_ptr), cb_ptr);
        let mut vdesc: D3dShaderVariableDesc = std::mem::zeroed();
        assert_eq!(v_desc_fn(v1_ptr, &mut vdesc), S_OK);
        assert_eq!(vdesc.start_offset, 64);
        assert_eq!(vdesc.size, 16);
        assert!(!vdesc.default_value.is_null());
        let dv_floats = std::slice::from_raw_parts(vdesc.default_value as *const f32, 4);
        assert_eq!(dv_floats, &[1.0, 2.0, 3.0, 4.0]);

        let ty_ptr = v_type_fn(v1_ptr);
        let ty_vt = *(ty_ptr as *const *const usize);
        let ty_desc_fn: unsafe extern "win64" fn(*mut c_void, *mut D3dShaderTypeDesc) -> HRESULT =
            std::mem::transmute(*ty_vt.add(0));
        let ty_mem_idx: unsafe extern "win64" fn(*mut c_void, u32) -> *mut c_void =
            std::mem::transmute(*ty_vt.add(1));
        let ty_mem_name_lookup: unsafe extern "win64" fn(*mut c_void, LPCSTR) -> *mut c_void =
            std::mem::transmute(*ty_vt.add(2));
        let ty_mem_name: unsafe extern "win64" fn(*mut c_void, u32) -> LPCSTR =
            std::mem::transmute(*ty_vt.add(3));
        let ty_eq: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT =
            std::mem::transmute(*ty_vt.add(4));

        let mut tdesc: D3dShaderTypeDesc = std::mem::zeroed();
        assert_eq!(ty_desc_fn(ty_ptr, &mut tdesc), S_OK);
        assert_eq!(tdesc.class, 5); // STRUCT
        assert_eq!(tdesc.members, 2);
        assert_eq!(crate::strings::from_ansi(tdesc.name), "MaterialParams");
        assert_eq!(crate::strings::from_ansi(ty_mem_name(ty_ptr, 0)), "albedo");
        assert_eq!(
            crate::strings::from_ansi(ty_mem_name(ty_ptr, 1)),
            "roughness"
        );

        let m1_ptr = ty_mem_idx(ty_ptr, 1);
        assert_eq!(m1_ptr, ty_mem_name_lookup(ty_ptr, b"roughness\0".as_ptr()));
        let mut m1_desc: D3dShaderTypeDesc = std::mem::zeroed();
        assert_eq!(ty_desc_fn(m1_ptr, &mut m1_desc), S_OK);
        assert_eq!(m1_desc.offset, 12);
        assert_eq!(crate::strings::from_ansi(m1_desc.name), "float");
        assert_eq!(ty_eq(m1_ptr, m1_ptr), S_OK);
        assert_eq!(ty_eq(m1_ptr, ty_ptr), S_FALSE);

        // Invalid sentinel behavior (no null crash on missing CB/var!)
        let bad_cb = get_cb_name(refl_ptr, b"DoesNotExist\0".as_ptr());
        assert!(!bad_cb.is_null());
        let bad_cb_vt = *(bad_cb as *const *const usize);
        let bad_cb_desc_fn: unsafe extern "win64" fn(*mut c_void, *mut D3dShaderBufferDesc) -> HRESULT =
            std::mem::transmute(*bad_cb_vt.add(0));
        assert_eq!(bad_cb_desc_fn(bad_cb, &mut cb_desc), E_FAIL);

        // QI check: matching IID succeeds, mismatched IID fails
        let mut qi_out: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            com::com_query(refl_ptr, &IID_ID3D12_SHADER_REFLECTION, &mut qi_out),
            S_OK
        );
        assert_eq!(qi_out, refl_ptr);
        assert_eq!(
            com::com_query(refl_ptr, &IID_ID3D11_SHADER_REFLECTION_47, &mut qi_out),
            E_NOINTERFACE
        );
        assert_eq!(com::com_release(refl_ptr), 1);
        assert_eq!(com::com_release(refl_ptr), 0);

        // 2. Reflect as ID3D11ShaderReflection (d3dcompiler_47): ensure GetResourceBindingDesc does NOT overwrite past 40 bytes!
        let mut r11_ptr: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3DReflect(
                dxbc.as_ptr().cast(),
                dxbc.len(),
                (&IID_ID3D11_SHADER_REFLECTION_47 as *const Guid) as *const u8,
                &mut r11_ptr,
            ),
            S_OK
        );
        let mut guarded_buf = [0xCCu8; 64];
        let vt11 = *(r11_ptr as *const *const usize);
        let get_rb11: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT =
            std::mem::transmute(*vt11.add(6));
        assert_eq!(get_rb11(r11_ptr, 1, guarded_buf.as_mut_ptr().cast()), S_OK);
        // Sentinel bytes past sizeof(D3D11_SHADER_INPUT_BIND_DESC) = 40 must remain untouched!
        assert!(guarded_buf[40..].iter().all(|&b| b == 0xCC));
        assert_eq!(com::com_release(r11_ptr), 0);

        // 3. Disassemble produces structured summary
        let mut dis_blob: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3DDisassemble(
                dxbc.as_ptr().cast(),
                dxbc.len(),
                D3D_DISASM_ENABLE_DEFAULT_VALUE_PRINTS | D3D_DISASM_ENABLE_INSTRUCTION_NUMBERING,
                b"Test Shader Comment\0".as_ptr(),
                &mut dis_blob,
            ),
            S_OK
        );
        let dis_text = String::from_utf8_lossy(&take_blob_bytes(dis_blob))
            .trim_end_matches('\0')
            .to_string();
        assert!(dis_text.contains("Test Shader Comment"));
        assert!(dis_text.contains("PerObject"));
        assert!(dis_text.contains("AlbedoTex"));
        assert!(dis_text.contains("POSITION"));
        assert!(dis_text.contains("SV_Position"));
        assert!(dis_text.contains("vs_5_1"));
    }
}

#[test]
fn shader_arguments_reject_unreadable_strings_descriptors_and_callbacks() {
    unsafe {
        let bad = usize::MAX as *mut c_void;
        let src = b"#include \"test.hlsli\"\n";
        let mut out = std::ptr::null_mut();
        let mut err = std::ptr::null_mut();
        let broken = D3dShaderMacro {
            name: b"VALUE\0".as_ptr(),
            definition: bad.cast(),
        };
        let null = std::ptr::null_mut();
        let vtable = [0usize; 2];
        let mut invalid_table = bad;
        let mut missing_methods = vtable.as_ptr();
        for (name, macros) in [
            (bad.cast(), null),
            (std::ptr::null_mut(), bad),
            (std::ptr::null_mut(), std::ptr::addr_of!(broken).cast_mut().cast()),
        ] {
            assert_eq!(
                D3DPreprocess(src.as_ptr().cast(), src.len(), name, macros, null, &mut out, &mut err),
                E_INVALIDARG
            );
            assert!(out.is_null() && err.is_null());
        }
        for include in [
            bad,
            std::ptr::addr_of_mut!(invalid_table).cast(),
            std::ptr::addr_of_mut!(missing_methods).cast(),
        ] {
            assert_eq!(
                D3DPreprocess(src.as_ptr().cast(), src.len(), null.cast(), null, include, &mut out, &mut err),
                E_FAIL
            );
            assert!(out.is_null());
            assert!(String::from_utf8_lossy(&take_blob_bytes(err)).contains("ID3DInclude"));
        }
        assert_eq!(D3DReadFileToBlob(bad.cast(), &mut out), E_INVALIDARG);
        assert_eq!(D3DCreateBlob(8, bad.cast()), D3DERR_INVALIDCALL);
    }
}

#[test]
fn preprocess_macros_conditionals_and_guest_include_callback() {
    #[repr(C)]
    struct TestInclude {
        vtbl: *const usize,
        open_calls: u32,
        close_calls: u32,
        saw_parent_data: bool,
    }

    static INC_HEADER: &[u8] = b"#define INC_SCALE(v) ((v) * 2.0f)\n#include \"nested.hlsli\"\n";
    static NESTED_HEADER: &[u8] = b"static const float kNested = 3.5f;\n";

    unsafe extern "win64" fn mock_open(
        this: *mut TestInclude,
        _inc_type: u32,
        file_name: LPCSTR,
        parent_data: *const c_void,
        out_data: *mut *const c_void,
        out_bytes: *mut u32,
    ) -> HRESULT {
        let m = &mut *this;
        m.open_calls += 1;
        let name = crate::strings::from_ansi(file_name);
        if name == "helper.hlsli" {
            out_data.write_unaligned(INC_HEADER.as_ptr().cast());
            out_bytes.write_unaligned(INC_HEADER.len() as u32);
            S_OK
        } else if name == "nested.hlsli" {
            if parent_data == INC_HEADER.as_ptr().cast() {
                m.saw_parent_data = true;
            }
            out_data.write_unaligned(NESTED_HEADER.as_ptr().cast());
            out_bytes.write_unaligned(NESTED_HEADER.len() as u32);
            S_OK
        } else {
            E_FAIL
        }
    }

    unsafe extern "win64" fn mock_close(this: *mut TestInclude, _data: *const c_void) -> HRESULT {
        let m = &mut *this;
        m.close_calls += 1;
        S_OK
    }

    let inc_vtbl: [usize; 2] = [
        mock_open as *const () as usize,
        mock_close as *const () as usize,
    ];
    let mut inc_obj = TestInclude {
        vtbl: inc_vtbl.as_ptr(),
        open_calls: 0,
        close_calls: 0,
        saw_parent_data: false,
    };

    let src = r#"
// Comment should be stripped
#include "helper.hlsli"
#if defined(QUALITY) && (QUALITY >= 2)
float eval(float x) { return INC_SCALE(x) + kNested + EXTRA_BIAS; }
#else
float eval(float x) { return 0.0f; }
#endif
"#;
    let defs = [
        D3dShaderMacro {
            name: b"QUALITY\0".as_ptr(),
            definition: b"3\0".as_ptr(),
        },
        D3dShaderMacro {
            name: b"EXTRA_BIAS\0".as_ptr(),
            definition: b"0.25f\0".as_ptr(),
        },
        D3dShaderMacro {
            name: std::ptr::null(),
            definition: std::ptr::null(),
        },
    ];

    unsafe {
        let mut out_blob: *mut c_void = std::ptr::null_mut();
        let mut err_blob: *mut c_void = std::ptr::null_mut();
        let hr = D3DPreprocess(
            src.as_ptr().cast(),
            src.len(),
            b"shader.hlsl\0".as_ptr(),
            defs.as_ptr().cast(),
            (&mut inc_obj as *mut TestInclude).cast(),
            &mut out_blob,
            &mut err_blob,
        );
        assert_eq!(hr, S_OK);
        assert!(err_blob.is_null());
        let text = String::from_utf8_lossy(&take_blob_bytes(out_blob))
            .trim_end_matches('\0')
            .to_string();
        assert!(text.contains("kNested = 3.5f"));
        assert!(text.contains("((x) * 2.0f) + kNested + 0.25f"));
        assert!(!text.contains("return 0.0f"));
        assert_eq!(inc_obj.open_calls, 2);
        assert_eq!(inc_obj.close_calls, 2);
        assert!(inc_obj.saw_parent_data);

        // Standard file include with #pragma once
        let tmp_dir = std::env::temp_dir().join(format!("d3dc_pp_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let hdr_path = tmp_dir.join("common.hlsli");
        let _mount = crate::path::tests::scoped_mount_for_test(
            &crate::path::absolute("d3d47-headers"),
            &tmp_dir,
        );
        std::fs::write(&hdr_path, "#pragma once\nfloat shared_fn() { return 42.0f; }\n").unwrap();
        let std_src =
            "#include \"common.hlsli\"\n#include \"common.hlsli\"\nfloat main() { return shared_fn(); }\n";
        let main_c = make_cstring(r"d3d47-headers\main.hlsl");
        let mut std_out: *mut c_void = std::ptr::null_mut();
        let mut std_err: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3DPreprocess(
                std_src.as_ptr().cast(),
                std_src.len(),
                main_c.as_ptr() as LPCSTR,
                std::ptr::null(),
                D3D_COMPILE_STANDARD_FILE_INCLUDE as *mut c_void,
                &mut std_out,
                &mut std_err,
            ),
            S_OK
        );
        let std_text = String::from_utf8_lossy(&take_blob_bytes(std_out)).into_owned();
        assert_eq!(std_text.matches("shared_fn() { return 42.0f; }").count(), 1);
        let include = D3D_COMPILE_STANDARD_FILE_INCLUDE as *mut c_void;
        let unnamed = "#include \"d3d47-headers/common.hlsli\"\n";
        assert_eq!(
            D3DPreprocess(
                unnamed.as_ptr().cast(),
                unnamed.len(),
                NULL.cast(),
                NULL,
                include,
                &mut std_out,
                &mut std_err,
            ),
            S_OK
        );
        assert!(std_err.is_null());
        assert!(String::from_utf8_lossy(&take_blob_bytes(std_out)).contains("return 42.0f"));

        // Native filenames that happen to exist are not guest include paths.
        let native = format!("#include \"{}\"\n", hdr_path.display());
        assert_eq!(
            D3DPreprocess(
                native.as_ptr().cast(),
                native.len(),
                NULL.cast(),
                NULL,
                include,
                &mut std_out,
                &mut std_err,
            ),
            E_FAIL
        );
        assert!(std_out.is_null());
        assert!(String::from_utf8_lossy(&take_blob_bytes(std_err)).contains("cannot open include"));
        let _ = std::fs::remove_dir_all(&tmp_dir);

        // #error produces diagnostic error blob and E_FAIL
        let bad_src = "#error intentional preprocessor failure\n";
        let mut bad_out: *mut c_void = std::ptr::null_mut();
        let mut bad_err: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3DPreprocess(
                bad_src.as_ptr().cast(),
                bad_src.len(),
                b"bad.hlsl\0".as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                &mut bad_out,
                &mut bad_err,
            ),
            E_FAIL
        );
        assert!(bad_out.is_null());
        let err_msg = String::from_utf8_lossy(&take_blob_bytes(bad_err)).into_owned();
        assert!(err_msg.contains("intentional preprocessor failure"));
    }
}

#[cfg(target_os = "macos")]
#[test]
fn compile_real_hlsl_with_dxc_reflect_and_error_diagnostics() {
    let vs_hlsl = r#"
cbuffer FrameCB : register(b0) {
    float4x4 g_MVP;
    float4 g_Tint;
};
Texture2D g_Tex : register(t0);
SamplerState g_Samp : register(s0);

struct VSIn {
    float3 pos : POSITION;
    float2 uv  : TEXCOORD0;
};
struct VSOut {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
    float4 col : COLOR0;
};
VSOut VSMain(VSIn input) {
    VSOut o;
    o.pos = mul(g_MVP, float4(input.pos, 1.0f));
    o.uv = input.uv;
    o.col = g_Tint * GAIN;
    return o;
}
"#;
    let defs = [
        D3dShaderMacro {
            name: b"GAIN\0".as_ptr(),
            definition: b"2.0f\0".as_ptr(),
        },
        D3dShaderMacro {
            name: std::ptr::null(),
            definition: std::ptr::null(),
        },
    ];

    unsafe {
        // Compile vs_5_0 natively to signed SM 5.0 DXBC (no external DXC required)
        let mut code_blob: *mut c_void = std::ptr::null_mut();
        let mut err_blob: *mut c_void = std::ptr::null_mut();
        let hr = D3DCompile(
            vs_hlsl.as_ptr().cast(),
            vs_hlsl.len(),
            b"test_vs.hlsl\0".as_ptr(),
            defs.as_ptr().cast(),
            std::ptr::null_mut(),
            b"VSMain\0".as_ptr(),
            b"vs_5_0\0".as_ptr(),
            0,
            0,
            &mut code_blob,
            &mut err_blob,
        );
        let vs_diag = if !err_blob.is_null() {
            String::from_utf8_lossy(&take_blob_bytes(err_blob)).into_owned()
        } else {
            String::new()
        };
        assert_eq!(hr, S_OK, "D3DCompile should succeed natively: {vs_diag}");
        let dxbc_bytes = take_blob_bytes(code_blob);
        assert!(dxbc_bytes.len() > 64 && &dxbc_bytes[0..4] == b"DXBC");
        assert!(dxil_metal::dxbc::verify_checksum(&dxbc_bytes));
        let opts = dxil_metal::CompileOptions::default();
        dxil_metal::native_dxbc::translate(&dxil_metal::CompileRequest::new(
            &dxbc_bytes,
            None,
            &opts,
        ))
        .expect("native_dxbc must translate natively compiled vs_5_0");

        // Reflect the compiled RDEF+ISG1+OSG1+SHEX container using pure-Rust D3DReflect
        let mut refl_ptr: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3DReflect(
                dxbc_bytes.as_ptr().cast(),
                dxbc_bytes.len(),
                (&IID_ID3D12_SHADER_REFLECTION as *const Guid) as *const u8,
                &mut refl_ptr,
            ),
            S_OK
        );
        let vt = *(refl_ptr as *const *const usize);
        let get_desc: unsafe extern "win64" fn(*mut c_void, *mut D3d12ShaderDesc) -> HRESULT =
            std::mem::transmute(*vt.add(3));
        let get_in: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT =
            std::mem::transmute(*vt.add(7));
        let get_out: unsafe extern "win64" fn(*mut c_void, u32, *mut c_void) -> HRESULT =
            std::mem::transmute(*vt.add(8));
        let mut sdesc: D3d12ShaderDesc = std::mem::zeroed();
        assert_eq!(get_desc(refl_ptr, &mut sdesc), S_OK);
        assert_eq!((sdesc.version >> 16) & 0xFFFF, 1); // Vertex shader
        assert_eq!((sdesc.version >> 4) & 0xF, 5); // SM 5.0
        assert_eq!(sdesc.input_parameters, 2);
        assert_eq!(sdesc.output_parameters, 3);
        assert!(sdesc.bound_resources >= 1); // FrameCB

        let mut in0: D3d12SignatureParameterDesc = std::mem::zeroed();
        assert_eq!(
            get_in(refl_ptr, 0, (&mut in0 as *mut D3d12SignatureParameterDesc).cast()),
            S_OK
        );
        assert_eq!(crate::strings::from_ansi(in0.semantic_name), "POSITION");
        let mut out0: D3d12SignatureParameterDesc = std::mem::zeroed();
        assert_eq!(
            get_out(refl_ptr, 0, (&mut out0 as *mut D3d12SignatureParameterDesc).cast()),
            S_OK
        );
        assert_eq!(crate::strings::from_ansi(out0.semantic_name), "SV_Position");
        assert_eq!(com::com_release(refl_ptr), 0);

        // Compile a compute shader via D3DCompile2 and check threadgroup size from PSV0
        let cs_hlsl = r#"
RWStructuredBuffer<uint> g_Out : register(u0);
[numthreads(8, 4, 1)]
void CSMain(uint3 tid : SV_DispatchThreadID) {
    g_Out[tid.x] = tid.x + tid.y;
}
"#;
        let mut cs_blob: *mut c_void = std::ptr::null_mut();
        let mut cs_err: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3DCompile2(
                cs_hlsl.as_ptr().cast(),
                cs_hlsl.len(),
                b"test_cs.hlsl\0".as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                b"CSMain\0".as_ptr(),
                b"cs_5_0\0".as_ptr(),
                0,
                0,
                0,
                std::ptr::null(),
                0,
                &mut cs_blob,
                &mut cs_err,
            ),
            S_OK
        );
        if !cs_err.is_null() {
            let _ = take_blob_bytes(cs_err);
        }
        let cs_bytes = take_blob_bytes(cs_blob);
        assert!(dxil_metal::dxbc::verify_checksum(&cs_bytes));
        dxil_metal::native_dxbc::translate(&dxil_metal::CompileRequest::new(
            &cs_bytes,
            None,
            &opts,
        ))
        .expect("native_dxbc must translate natively compiled cs_5_0");
        let mut cs_refl: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3DReflect(
                cs_bytes.as_ptr().cast(),
                cs_bytes.len(),
                (&IID_ID3D12_SHADER_REFLECTION as *const Guid) as *const u8,
                &mut cs_refl,
            ),
            S_OK
        );
        let cs_vt = *(cs_refl as *const *const usize);
        let get_tg: unsafe extern "win64" fn(*mut c_void, *mut u32, *mut u32, *mut u32) -> u32 =
            std::mem::transmute(*cs_vt.add(20));
        let (mut x, mut y, mut z) = (0, 0, 0);
        assert_eq!(get_tg(cs_refl, &mut x, &mut y, &mut z), 32);
        assert_eq!((x, y, z), (8, 4, 1));
        assert_eq!(com::com_release(cs_refl), 0);

        // Syntax error returns E_FAIL + real DXC diagnostic error blob
        let broken_hlsl = "float4 PSMain() : SV_Target { return undeclared_symbol + ; }";
        let mut bad_code: *mut c_void = std::ptr::null_mut();
        let mut bad_err: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            D3DCompile(
                broken_hlsl.as_ptr().cast(),
                broken_hlsl.len(),
                b"broken.hlsl\0".as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                b"PSMain\0".as_ptr(),
                b"ps_5_0\0".as_ptr(),
                0,
                0,
                &mut bad_code,
                &mut bad_err,
            ),
            E_FAIL
        );
        assert!(bad_code.is_null());
        assert!(!bad_err.is_null());
        let diag = String::from_utf8_lossy(&take_blob_bytes(bad_err)).into_owned();
        assert!(
            diag.contains("error") || diag.contains("undeclared"),
            "expected real compiler diagnostic, got: {diag:?}"
        );
    }
}

#[test]
fn get_blob_part_flags_and_composite_signature_requirements() {
    let isg1 = build_synthetic_sig1(&[("POSITION", 0, 0, 0, 3, 0x7, 0x7, 0, 0)]);
    let osg1 = build_synthetic_sig1(&[("SV_Position", 0, 0, 1, 3, 0xF, 0x0, 0, 0)]);
    let psg1 = build_synthetic_sig1(&[("SV_TessFactor", 0, 0, 13, 3, 0x1, 0x0, 0, 0)]);

    let input_only = build_test_dxbc(&[(*b"ISG1", &isg1)]);
    let input_output = build_test_dxbc(&[(*b"ISG1", &isg1), (*b"OSG1", &osg1)]);
    let all_sigs = build_test_dxbc(&[(*b"ISG1", &isg1), (*b"OSG1", &osg1), (*b"PSG1", &psg1)]);

    unsafe {
        // A caller may be holding a reference already. Failed calls leave it intact.
        let mut out: *mut c_void = 0x1usize as *mut c_void;
        assert_eq!(
            D3DGetBlobPart(
                input_output.as_ptr().cast(),
                input_output.len(),
                D3D_BLOB_INPUT_SIGNATURE_BLOB,
                1,
                &mut out,
            ),
            D3DERR_INVALIDCALL
        );
        assert_eq!(out as usize, 1);

        // INPUT_AND_OUTPUT_SIGNATURE_BLOB requires BOTH input and output signatures.
        assert_eq!(
            D3DGetBlobPart(
                input_only.as_ptr().cast(),
                input_only.len(),
                D3D_BLOB_INPUT_AND_OUTPUT_SIGNATURE_BLOB,
                0,
                &mut out,
            ),
            E_FAIL
        );
        assert_eq!(out as usize, 1);

        // ALL_SIGNATURE_BLOB requires input, output, AND patch constant signatures.
        assert_eq!(
            D3DGetBlobPart(
                input_output.as_ptr().cast(),
                input_output.len(),
                D3D_BLOB_ALL_SIGNATURE_BLOB,
                0,
                &mut out,
            ),
            E_FAIL
        );
        assert_eq!(out as usize, 1);

        assert_eq!(
            D3DGetBlobPart(
                all_sigs.as_ptr().cast(),
                all_sigs.len(),
                D3D_BLOB_ALL_SIGNATURE_BLOB,
                0,
                &mut out,
            ),
            S_OK
        );
        let bytes = take_blob_bytes(out);
        let chunks = parse_chunk_fourccs(&bytes);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].0, *b"ISG1");
        assert_eq!(chunks[1].0, *b"OSG1");
        assert_eq!(chunks[2].0, *b"PSG1");
    }
}

#[test]
fn signature_and_debug_exports_keep_table_order_padding_and_raw_bytes() {
    // Non-DWORD payloads exercise the inter-section padding, including a
    // reversed signature table and an odd-sized final chunk.
    let debug = b"\0\xffdebug\0data";
    let shader = build_test_dxbc(&[
        (*b"OSG5", b"odd"),
        (*b"SPDB", b"separate pdb"),
        (*b"ISGN", b"fives"),
        (*b"SDBG", debug),
    ]);
    let mut guest = vec![0xcc];
    guest.extend_from_slice(&shader);
    let mut slot = [u64::MAX; 2];
    unsafe {
        let src = guest.as_ptr().add(1).cast();
        let out = slot.as_mut_ptr().cast::<u8>().add(1).cast::<*mut c_void>();
        assert_eq!(D3DGetInputSignatureBlob(src, shader.len(), out), S_OK);
        let input = take_blob_bytes(out.read_unaligned());
        assert_eq!(parse_chunk_fourccs(&input), [(*b"ISGN", b"fives".to_vec())]);
        assert_eq!(D3DGetOutputSignatureBlob(src, shader.len(), out), S_OK);
        let output = take_blob_bytes(out.read_unaligned());
        assert_eq!(parse_chunk_fourccs(&output), [(*b"OSG5", b"odd".to_vec())]);
        assert_eq!(
            D3DGetInputAndOutputSignatureBlob(src, shader.len(), out),
            S_OK
        );
        let both = take_blob_bytes(out.read_unaligned());
        assert_eq!(both.len(), 65);
        assert_eq!(crate::strings::le_u32(&both, 32), Some(40));
        assert_eq!(crate::strings::le_u32(&both, 36), Some(52));
        assert_eq!(both[51], 0xab);
        assert_eq!(
            parse_chunk_fourccs(&both),
            [(*b"OSG5", b"odd".to_vec()), (*b"ISGN", b"fives".to_vec())]
        );
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        for signature in [&input, &output, &both] {
            assert!(dxil_metal::dxbc::verify_checksum(signature));
        }
        assert_eq!(
            D3DGetInputSignatureBlob(both.as_ptr().cast(), both.len(), out),
            S_OK
        );
        assert_eq!(take_blob_bytes(out.read_unaligned()), input);
        assert_eq!(
            D3DGetOutputSignatureBlob(both.as_ptr().cast(), both.len(), out),
            S_OK
        );
        assert_eq!(take_blob_bytes(out.read_unaligned()), output);
        assert_eq!(D3DGetDebugInfo(src, shader.len(), out), S_OK);
        assert_eq!(take_blob_bytes(out.read_unaligned()), debug);
        assert_eq!(slot[0] & 0xff, 0xff);
        assert_eq!(slot[1] >> 8, u64::MAX >> 8);
        assert_eq!(&guest[1..], shader);
    }
}

#[test]
fn debug_info_requires_sdbg_and_keeps_pdb_separate() {
    let pdb = b"pdb bytes";
    let shader = build_test_dxbc(&[(*b"SPDB", pdb)]);
    let mut out = NULL;
    unsafe {
        let src = shader.as_ptr().cast();
        assert_eq!(D3DGetDebugInfo(src, shader.len(), &mut out), E_FAIL);
        assert!(out.is_null());
        assert_eq!(
            D3DGetBlobPart(src, shader.len(), dxbc::D3D_BLOB_PDB, 0, &mut out),
            S_OK
        );
        assert_eq!(take_blob_bytes(out), pdb);
    }
}

#[test]
fn blob_part_exports_reject_invalid_or_ambiguous_inputs_without_writing() {
    type Extract = unsafe extern "win64" fn(*const c_void, usize, *mut *mut c_void) -> HRESULT;
    let getters: [Extract; 4] = [
        D3DGetInputSignatureBlob,
        D3DGetOutputSignatureBlob,
        D3DGetInputAndOutputSignatureBlob,
        D3DGetDebugInfo,
    ];
    let shader = build_test_dxbc(&[(*b"ISGN", b"in"), (*b"OSGN", b"out"), (*b"SDBG", b"data")]);
    let duplicates = build_test_dxbc(&[
        (*b"ISGN", b"in"),
        (*b"ISG1", b"second input"),
        (*b"OSGN", b"out"),
        (*b"OSG5", b"second output"),
        (*b"SDBG", b"one"),
        (*b"SDBG", b"two"),
    ]);
    let mut corrupt = shader.clone();
    corrupt[4] ^= 1;
    let mut bad_offset = shader.clone();
    bad_offset[32..36].copy_from_slice(&u32::MAX.to_le_bytes());
    let digest = dxbc_checksum(&bad_offset[20..]);
    bad_offset[4..20].copy_from_slice(&digest);
    let mut bad_version = shader.clone();
    bad_version[20] = 2;
    let digest = dxbc_checksum(&bad_version[20..]);
    bad_version[4..20].copy_from_slice(&digest);
    let mut aliased = shader.clone();
    aliased.copy_within(32..36, 36);
    let digest = dxbc_checksum(&aliased[20..]);
    aliased[4..20].copy_from_slice(&digest);
    let mut out = 0x1234usize as *mut c_void;
    unsafe {
        let src = shader.as_ptr().cast();
        for get in getters {
            assert_eq!(get(NULL, shader.len(), &mut out), D3DERR_INVALIDCALL);
            assert_eq!(get(src, shader.len(), NULL.cast()), D3DERR_INVALIDCALL);
            for size in [0, 28, 32, shader.len() - 1, usize::MAX] {
                assert_eq!(get(src, size, &mut out), D3DERR_INVALIDCALL);
            }
            for broken in [&corrupt, &bad_offset, &bad_version, &duplicates, &aliased] {
                assert_eq!(get(broken.as_ptr().cast(), broken.len(), &mut out), E_FAIL);
            }
            assert_eq!(out as usize, 0x1234);
        }
        for part in [13, 0x7fff, 0x8004, u32::MAX] {
            assert_eq!(
                D3DGetBlobPart(src, shader.len(), part, 0, &mut out),
                D3DERR_INVALIDCALL
            );
        }
        assert_eq!(
            D3DStripShader(corrupt.as_ptr(), corrupt.len(), 0, &mut out),
            E_FAIL
        );
        assert_eq!(
            D3DStripShader(aliased.as_ptr(), aliased.len(), 0, &mut out),
            E_FAIL
        );
        assert_eq!(out as usize, 0x1234);
        assert_eq!(
            D3DSetBlobPart(
                src,
                shader.len(),
                D3D_BLOB_PRIVATE_DATA,
                0,
                src,
                usize::MAX,
                &mut out
            ),
            E_INVALIDARG
        );
        assert!(out.is_null());
    }
}

#[test]
fn blob_apis_preflight_the_entire_guest_mapping() {
    unsafe {
        let page_size = libc::sysconf(libc::_SC_PAGESIZE) as usize;
        let mapping = libc::mmap(
            NULL,
            page_size * 3,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_ANON | libc::MAP_PRIVATE,
            -1,
            0,
        );
        assert_ne!(mapping, libc::MAP_FAILED);
        let guard = mapping.cast::<u8>().add(page_size);
        assert_eq!(libc::mprotect(guard.cast(), page_size, libc::PROT_NONE), 0);
        let sentinel = 0x1234usize as *mut c_void;
        let mut out = sentinel;
        for start in [guard.sub(31), guard, (usize::MAX - 8) as *mut u8] {
            assert_eq!(
                D3DGetInputSignatureBlob(start.cast(), 32, &mut out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(out, sentinel);
        }
        // Both ends of the second range are readable. Its middle is not.
        let src = guard.sub(33);
        for size in [34, page_size + 34, u32::MAX as usize] {
            let mut header = [0u8; 32];
            header[..4].copy_from_slice(b"DXBC");
            header[24..28].copy_from_slice(&(size as u32).to_le_bytes());
            std::ptr::copy_nonoverlapping(header.as_ptr(), src, header.len());
            assert_eq!(
                D3DGetInputSignatureBlob(src.cast(), size, &mut out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(
                D3DStripShader(src, size, 0, &mut out),
                D3DERR_INVALIDCALL
            );
            assert_eq!(out, sentinel);
        }
        let shader = build_test_dxbc(&[(*b"ISGN", b"value")]);
        let start = guard.sub(shader.len());
        std::ptr::copy_nonoverlapping(shader.as_ptr(), start, shader.len());
        assert_eq!(
            D3DGetInputSignatureBlob(start.cast(), shader.len(), &mut out),
            S_OK
        );
        assert_eq!(take_blob_bytes(out), shader);
        assert_eq!(
            D3DSetBlobPart(
                start.cast(),
                shader.len(),
                D3D_BLOB_PRIVATE_DATA,
                0,
                guard.sub(1).cast(),
                2,
                &mut out
            ),
            E_INVALIDARG
        );
        assert!(out.is_null());
        out = sentinel;
        assert_eq!(
            D3DDisassemble(guard.cast(), 1, 0, NULL.cast(), &mut out),
            E_INVALIDARG
        );
        assert!(out.is_null());
        assert_eq!(libc::munmap(mapping, page_size * 3), 0);
    }
}

#[test]
fn blob_file_apis_roundtrip_guest_com_and_respect_create_disposition() {
    // A foreign blob does not have our Obj<Blob> layout. Both its vtable and
    // the object itself start one byte off alignment.
    unsafe extern "win64" fn get_pointer(this: *const u8) -> *const u8 {
        this.add(16)
    }
    unsafe extern "win64" fn unreadable_pointer(_this: *const u8) -> *const u8 {
        (usize::MAX - 1) as *const u8
    }
    unsafe extern "win64" fn get_size(this: *const u8) -> usize {
        this.add(8).cast::<usize>().read_unaligned()
    }
    let dir = std::env::temp_dir().join(format!("d3d47-blob-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\d3d47-blob", &dir);
    let mut wide = vec![0xff];
    wide.extend(
        r"Q:\d3d47-blob\test-α.cso"
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes),
    );
    let mut table = [0usize; 6];
    let mut object = [0u64; 4];
    let mut slot = [0u64; 2];
    let payload = b"\0\x80\xff\x31\0";
    unsafe {
        let file = wide.as_ptr().add(1).cast();
        let out = slot.as_mut_ptr().cast::<u8>().add(1).cast::<*mut c_void>();
        assert_eq!(
            D3DReadFileToBlob(file, NULL.cast()),
            0x8007_0002u32 as HRESULT
        );
        assert_eq!(D3DReadFileToBlob(file, out), 0x8007_0002u32 as HRESULT);
        assert!(out.read_unaligned().is_null());

        let vtbl = table.as_mut_ptr().cast::<u8>().add(1).cast::<usize>();
        let guest = object.as_mut_ptr().cast::<u8>().add(1);
        for (index, method) in [
            (3, get_pointer as *const () as usize),
            (4, get_size as *const () as usize),
        ] {
            crate::register_native_va(method as u64, method);
            vtbl.add(index).write_unaligned(method);
        }
        guest.cast::<*const usize>().write_unaligned(vtbl);
        guest.add(8).cast::<usize>().write_unaligned(payload.len());
        std::ptr::copy_nonoverlapping(payload.as_ptr(), guest.add(16), payload.len());
        assert_eq!(D3DWriteBlobToFile(guest.cast(), file, FALSE), S_OK);
        assert_eq!(D3DReadFileToBlob(file, out), S_OK);
        assert_eq!(take_blob_bytes(out.read_unaligned()), payload);
        assert_eq!(D3DReadFileToBlob(file, NULL.cast()), E_INVALIDARG);

        // Invalid arguments and failed CREATE_NEW must leave existing bytes alone.
        let method = unreadable_pointer as *const () as usize;
        crate::register_native_va(method as u64, method);
        vtbl.add(3).write_unaligned(method);
        assert_eq!(D3DWriteBlobToFile(guest.cast(), file, TRUE), E_INVALIDARG);
        assert_eq!(std::fs::read(dir.join("test-α.cso")).unwrap(), payload);
        guest.add(8).cast::<usize>().write_unaligned(usize::MAX);
        assert_eq!(
            D3DWriteBlobToFile(guest.cast(), file, TRUE),
            0x8007_00dfu32 as HRESULT
        );
        assert_eq!(D3DWriteBlobToFile(NULL, file, TRUE), E_INVALIDARG);
        assert_eq!(
            D3DWriteBlobToFile((usize::MAX - 1) as *mut c_void, file, TRUE),
            E_INVALIDARG
        );
        let empty = blob::new(Vec::new());
        assert_eq!(
            D3DWriteBlobToFile(empty, file, FALSE),
            0x8007_0050u32 as HRESULT
        );
        assert_eq!(std::fs::read(dir.join("test-α.cso")).unwrap(), payload);
        assert_eq!(D3DWriteBlobToFile(empty, file, TRUE), S_OK);
        assert!(take_blob_bytes(empty).is_empty());
        assert_eq!(D3DReadFileToBlob(file, out), S_OK);
        assert!(take_blob_bytes(out.read_unaligned()).is_empty());
        let native = blob::new(payload.to_vec());
        let device = crate::strings::to_wide_z(r"\\.\PhysicalDrive177");
        assert!(D3DWriteBlobToFile(native, device.as_ptr(), TRUE) < 0);
        out.write_unaligned(native);
        assert!(D3DReadFileToBlob(device.as_ptr(), out) < 0);
        assert_eq!(out.read_unaligned(), native);
        assert_eq!(D3DWriteBlobToFile(native, file, TRUE), S_OK);
        assert_eq!(take_blob_bytes(native), payload);
        assert_eq!(std::fs::read(dir.join("test-α.cso")).unwrap(), payload);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn standard_includes_preserve_unc_names_and_nested_mounts() {
    let dir = std::env::temp_dir().join(format!("d3d47-unc-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let _mount = crate::path::tests::scoped_mount_for_test(r"\\d3d47-test\shaders\include", &dir);
    std::fs::write(dir.join("common.hlsli"), "#error mounted UNC include\n").unwrap();
    let src = "#include \"include/common.hlsli\"\n";
    let name = make_cstring(r"\\d3d47-test\shaders\main.hlsl");
    unsafe {
        let mut out = NULL;
        let mut errors = NULL;
        assert_eq!(
            D3DPreprocess(
                src.as_ptr().cast(),
                src.len(),
                name.as_ptr().cast(),
                NULL,
                D3D_COMPILE_STANDARD_FILE_INCLUDE as *mut c_void,
                &mut out,
                &mut errors,
            ),
            E_FAIL
        );
        assert!(out.is_null());
        let diagnostic = take_blob_bytes(errors);
        let diagnostic = String::from_utf8_lossy(&diagnostic);
        assert!(diagnostic.contains(r"\\d3d47-test\shaders\include\common.hlsli"), "{diagnostic}");
        assert!(diagnostic.contains("mounted UNC include"));
        assert!(!diagnostic.contains(dir.to_string_lossy().as_ref()));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn compile_from_file_routes_guest_paths_includes_and_diagnostics() {
    let dir = std::env::temp_dir().join(format!("d3d47-source-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\d3d47-source", &dir);
    let source = crate::strings::to_wide_z(r"Q:\d3d47-source\Shader.hlsl");
    let defines = [
        D3dShaderMacro {
            name: b"LEVEL\0".as_ptr(),
            definition: b"3\0".as_ptr(),
        },
        D3dShaderMacro {
            name: std::ptr::null(),
            definition: std::ptr::null(),
        },
    ];
    let mut code = NULL;
    let mut errors = NULL;
    let compile = |include, code: &mut *mut c_void, errors: &mut *mut c_void| unsafe {
        D3DCompileFromFile(
            source.as_ptr(),
            defines.as_ptr().cast(),
            include,
            b"PSMain\0".as_ptr(),
            b"ps_5_0\0".as_ptr(),
            0,
            0,
            code,
            errors,
        )
    };
    assert_eq!(
        compile(NULL, &mut code, &mut errors),
        0x8007_0002u32 as HRESULT
    );
    assert!(code.is_null() && errors.is_null());
    std::fs::create_dir(dir.join("header-overlay")).unwrap();
    let _overlay = crate::path::tests::scoped_mount_for_test(
        r"Q:\d3d47-source\sub",
        &dir.join("header-overlay"),
    );
    std::fs::write(
        dir.join("Shader.hlsl"),
        "#include \"sub/header.hlsli\"\nfloat4 PSMain() : SV_Target { return value(); }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("header-overlay/header.hlsli"),
        "#include \"config.hlsli\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("header-overlay/config.hlsli"),
        "#error wrong include directory\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("config.hlsli"),
        "#if LEVEL == 3\n#error guest diagnostic\n#endif\n",
    )
    .unwrap();
    assert_eq!(compile(NULL, &mut code, &mut errors), E_FAIL);
    assert!(code.is_null());
    let diagnostic = unsafe { take_blob_bytes(errors) };
    let diagnostic = String::from_utf8_lossy(&diagnostic);
    assert!(diagnostic.contains(r"Q:\d3d47-source\Shader.hlsl"));
    assert!(diagnostic.contains("sub/header.hlsli"));
    let standard = D3D_COMPILE_STANDARD_FILE_INCLUDE as *mut c_void;
    assert_eq!(compile(standard, &mut code, &mut errors), E_FAIL);
    assert!(code.is_null());
    let diagnostic = unsafe { take_blob_bytes(errors) };
    let diagnostic = String::from_utf8_lossy(&diagnostic);
    assert!(diagnostic.contains(r"Q:\d3d47-source\config.hlsli"));
    assert!(diagnostic.contains("guest diagnostic"));
    assert!(!diagnostic.contains("wrong include directory"));

    unsafe {
        std::fs::write(
            dir.join("config.hlsli"),
            "float4 value() { return float4(LEVEL, 0.0f, 0.0f, 1.0f); }\n",
        )
        .unwrap();
        let hr = compile(standard, &mut code, &mut errors);
        let diagnostics = if errors.is_null() {
            Vec::new()
        } else {
            take_blob_bytes(errors)
        };
        assert_eq!(hr, S_OK, "{}", String::from_utf8_lossy(&diagnostics));
        let compiled = take_blob_bytes(code);
        assert!(dxil_metal::dxbc::verify_checksum(&compiled));
        let mut signature = NULL;
        assert_eq!(
            D3DGetOutputSignatureBlob(compiled.as_ptr().cast(), compiled.len(), &mut signature),
            S_OK
        );
        let signature = take_blob_bytes(signature);
        assert!(dxil_metal::dxbc::verify_checksum(&signature));
        assert_eq!(parse_chunk_fourccs(&signature)[0].0, *b"OSG1");

        // The in-memory DXC path must also retain the Windows filename when
        // the backend itself, rather than our preprocessor, reports an error.
        std::fs::write(
            dir.join("Shader.hlsl"),
            "float4 PSMain() : SV_Target { return undeclared_value; }\n",
        )
        .unwrap();
        assert_eq!(compile(standard, &mut code, &mut errors), E_FAIL);
        assert!(code.is_null());
        let diagnostic = take_blob_bytes(errors);
        let diagnostic = String::from_utf8_lossy(&diagnostic);
        assert!(diagnostic.contains("undeclared_value"), "{diagnostic}");
        assert!(
            diagnostic.contains(r"Q:\d3d47-source\Shader.hlsl"),
            "{diagnostic}"
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn legacy_compiler_tables_preserve_the_sdk_names_and_d3d10_descriptor_sizes() {
    let shdr: Vec<u8> = [0x40u32, 3, (1 << 24) | 62]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    let sig = build_synthetic_sig1(&[("SV_Target", 0, 0, 64, 3, 15, 0, 0, 0)]);
    let shader = build_test_dxbc(&[(*b"SHDR", &shdr), (*b"OSG1", &sig)]);
    let iid = crate::misc::d3d10::IID_ID3D10ShaderReflection;
    for sdk in 33..=39 {
        let dll = format!("d3dcompiler_{sdk}.dll");
        for (old, new) in [
            ("D3DCompileFromMemory", "D3DCompile"),
            ("D3DDisassembleCode", "D3DDisassemble"),
            ("D3DGetCodeDebugInfo", "D3DGetDebugInfo"),
            ("D3DPreprocessFromMemory", "D3DPreprocess"),
        ] {
            let target = crate::lookup("d3dcompiler_47", new).unwrap();
            assert_eq!(crate::lookup(&dll, old), Some(target));
            assert!(crate::lookup(&dll, new).is_none());
            assert!(crate::lookup("d3dcompiler_47", old).is_none());
        }
        assert!(crate::lookup(&dll, "D3DReflect").is_none());
        assert!(crate::lookup("d3dcompiler_40", "D3DReflectCode").is_none());
        let entry = crate::lookup(&dll, "D3DReflectCode").unwrap();
        unsafe {
            let reflect: unsafe extern "win64" fn(
                *const c_void, usize, *const u8, *mut *mut c_void,
            ) -> HRESULT = std::mem::transmute(entry);
            let mut result = [0xabu8; 10];
            let slot = result.as_mut_ptr().add(1).cast::<*mut c_void>();
            let input = shader.as_ptr().cast();
            let id = std::ptr::addr_of!(iid).cast();
            assert_eq!(reflect(input, shader.len() - 1, id, slot), E_INVALIDARG);
            assert!(slot.read_unaligned().is_null());
            assert_eq!(reflect(input, shader.len(), id, slot), S_OK);
            let obj = slot.read_unaligned();
            assert!(!obj.is_null());
            let mut desc = [0xcdu8; 34];
            let dst = desc.as_mut_ptr().add(1);
            assert_eq!(crate::com::com_call_slot(obj, 8, 0, dst as u64, 0), S_OK);
            assert_eq!(dst.add(16).cast::<u32>().read_unaligned(), if sdk < 35 { 0 } else { 64 });
            assert_eq!(desc[0], 0xcd);
            assert_eq!(&desc[27..], &[0xcd; 7]);
            assert_eq!((result[0], result[9]), (0xab, 0xab));
            assert_eq!(crate::com::com_call_release(obj), 0);
        }
    }
}

#[test]
fn sdk_40_to_46_names_and_iids_are_versioned() {
    let program: Vec<_> = [0x40u32, 3, 0x0100003e]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    let sig = build_synthetic_sig1(&[("SV_Target", 0, 0, 64, 3, 15, 0, 0, 0)]);
    let bytes = build_test_dxbc(&[(*b"SHDR", &program), (*b"OSG1", &sig)]);
    let older = com::guid("17f27486-a342-4d10-8842-ab0874e7f670");
    let middle = com::guid("0a233719-3960-4578-9d7c-203b8b1d9cc1");
    for sdk in [40, 41, 42, 43, 46] {
        let dll = format!("d3dcompiler_{sdk}.dll");
        assert!(crate::lookup(&dll, "D3DCompile").is_some());
        for (name, first) in [
            ("D3DCreateBlob", 43),
            ("D3DGetBlobPart", 43),
            ("D3DCompile2", 46),
            ("D3DCompileFromFile", 46),
            ("D3DReadFileToBlob", 46),
            ("D3DWriteBlobToFile", 46),
            ("D3DSetBlobPart", 46),
            ("D3DLoadModule", 47),
            ("D3DCreateLinker", 47),
            ("D3DCreateFunctionLinkingGraph", 47),
            ("D3DReflectLibrary", 47),
        ] {
            assert_eq!(
                crate::lookup(&dll, name).is_some(),
                sdk >= first,
                "{dll}!{name}"
            );
        }
        let expected = match sdk {
            40..=42 => older,
            43 => middle,
            _ => IID_ID3D11_SHADER_REFLECTION_47,
        };
        unsafe {
            type Reflect = unsafe extern "win64" fn(
                *const c_void,
                usize,
                *const u8,
                *mut *mut c_void,
            ) -> HRESULT;
            let reflect: Reflect = std::mem::transmute(crate::lookup(&dll, "D3DReflect").unwrap());
            let mut buf = [0xadu8; 10];
            let out = buf.as_mut_ptr().add(1).cast::<*mut c_void>();
            for iid in [
                older,
                middle,
                IID_ID3D11_SHADER_REFLECTION_47,
                IID_ID3D12_SHADER_REFLECTION,
            ] {
                let hr = reflect(
                    bytes.as_ptr().cast(),
                    bytes.len(),
                    std::ptr::addr_of!(iid).cast(),
                    out,
                );
                let obj = out.read_unaligned();
                assert_eq!((buf[0], buf[9]), (0xad, 0xad));
                if iid != expected {
                    assert_eq!(hr, E_NOINTERFACE);
                    assert!(obj.is_null());
                    continue;
                }
                assert_eq!(hr, S_OK);
                assert!(!obj.is_null());
                let mut other = obj;
                let forbidden = if sdk < 43 { middle } else { older };
                assert_eq!(com::com_query(obj, &forbidden, &mut other), E_NOINTERFACE);
                assert!(other.is_null());
                let mut desc = [0xcdu8; 42];
                let dst = desc.as_mut_ptr().add(1);
                assert_eq!(crate::com::com_call_slot(obj, 8, 0, dst as u64, 0), S_OK);
                assert_eq!(dst.add(16).cast::<u32>().read_unaligned(), 64);
                assert_eq!(desc[0], 0xcd);
                let end = if sdk < 46 { 33 } else { 41 };
                assert!(desc[end..].iter().all(|&x| x == 0xcd));
                assert_eq!(crate::com::com_call_release(obj), 0);
            }
            let id = std::ptr::addr_of!(expected).cast();
            let truncated = reflect(bytes.as_ptr().cast(), bytes.len() - 1, id, out);
            assert_eq!(
                truncated,
                match sdk {
                    40..=42 => E_INVALIDARG,
                    43 => E_FAIL,
                    _ => D3DERR_INVALIDCALL,
                }
            );
            assert!(out.read_unaligned().is_null());
        }
    }
}

#[test]
fn retail_debug_entry_points_are_inert_and_failure_injection_starts_at_sdk_38() {
    for sdk in (33..=43).chain([46, 47]) {
        let dll = format!("d3dcompiler_{sdk}.dll");
        let mute = crate::lookup(&dll, "DebugSetMute");
        let inject = crate::lookup(&dll, "D3DReturnFailure1");
        assert_eq!(inject.is_some(), sdk >= 38, "{dll}");
        let previous = crate::teb::last_error();
        crate::teb::set_last_error(0x1234_5678);
        let mute: unsafe extern "win64" fn() = unsafe { std::mem::transmute(mute.unwrap()) };
        unsafe { mute() };
        if let Some(address) = inject {
            let inject: extern "win64" fn(usize, usize, usize) -> u8 =
                unsafe { std::mem::transmute(address) };
            assert_eq!(inject(0, 0, 0), 0);
            assert_eq!(inject(usize::MAX, 1, 0xdead_beef), 0);
        }
        assert_eq!(crate::teb::last_error(), 0x1234_5678);
        crate::teb::set_last_error(previous);
    }
}

#[test]
fn native_hlsl_compile_translate_reflect_and_honest_rejects() {
    let compile = |src: &str, name: &str, entry: &str, target: &str| -> Result<Vec<u8>, String> {
        let cname = std::ffi::CString::new(name).unwrap();
        let centry = std::ffi::CString::new(entry).unwrap();
        let ctarget = std::ffi::CString::new(target).unwrap();
        let mut code: *mut c_void = std::ptr::null_mut();
        let mut err: *mut c_void = std::ptr::null_mut();
        unsafe {
            let hr = D3DCompile(
                src.as_ptr().cast(),
                src.len(),
                cname.as_ptr().cast(),
                std::ptr::null(),
                std::ptr::null_mut(),
                centry.as_ptr().cast(),
                ctarget.as_ptr().cast(),
                0,
                0,
                &mut code,
                &mut err,
            );
            let diag = if err.is_null() {
                String::new()
            } else {
                String::from_utf8_lossy(&take_blob_bytes(err)).into_owned()
            };
            if hr == S_OK {
                assert!(!code.is_null());
                Ok(take_blob_bytes(code))
            } else {
                assert!(code.is_null());
                Err(diag)
            }
        }
    };
    let check_dxbc = |bytes: &[u8], stage: dxil_metal::ShaderStage| {
        assert!(dxil_metal::dxbc::verify_checksum(bytes));
        let opts = dxil_metal::CompileOptions::default();
        let mut req = dxil_metal::CompileRequest::new(bytes, None, &opts);
        req.expected_stage = Some(stage);
        let tr = dxil_metal::native_dxbc::translate(&req).unwrap_or_else(|e| panic!("native_dxbc failed: {e}"));
        assert!(tr.msl.contains(&tr.reflection.function_name));
        unsafe {
            let mut dis: *mut c_void = std::ptr::null_mut();
            assert_eq!(D3DDisassemble(bytes.as_ptr().cast(), bytes.len(), 0, std::ptr::null(), &mut dis), S_OK);
            let text = String::from_utf8_lossy(&take_blob_bytes(dis)).into_owned();
            assert!(!text.is_empty());
        }
    };

    // 1. Rich VS with static const ICB array, row_major + column_major mul, helper with out/inout
    let vs = r#"
cbuffer PerDraw : register(b0) {
    float4x4 colMat;
    row_major float4x4 rowMat;
    float4 scale : packoffset(c8);
};
static const float2 kTri[3] = { float2(-1, -1), float2(3, -1), float2(-1, 3) };
struct VSOut { float4 pos : SV_Position; float2 uv : TEXCOORD0; nointerpolation uint id : TEXCOORD1; };
void adjust(inout float2 uv, out float w) {
    uv = uv * 0.5f + 0.5f;
    w = 1.0f;
}
VSOut main(uint vid : SV_VertexID) {
    VSOut o = (VSOut)0;
    float2 p = kTri[vid % 3u];
    float w;
    float2 uv = p;
    adjust(uv, w);
    o.pos = mul(colMat, mul(float4(p, 0.0f, w), rowMat)) * scale;
    o.uv = uv;
    o.id = vid;
    return o;
}
"#;
    check_dxbc(&compile(vs, "rich_vs.hlsl", "main", "vs_4_0").unwrap(), dxil_metal::ShaderStage::Vertex);

    // 2. Rich PS with Texture2D.Sample, Load, for/switch/if, early-return helper, discard, SV_Depth
    let ps = r#"
Texture2D<float4> gTex : register(t0);
SamplerState gSam : register(s0);
struct PSIn { float4 pos : SV_Position; float2 uv : TEXCOORD0; nointerpolation uint id : TEXCOORD1; };
struct PSOut { float4 c0 : SV_Target0; float depth : SV_Depth; };
float pick(int k) {
    for (int i = 0; i < 4; ++i) {
        if (i == k) return float(i) * 0.25f;
    }
    return 1.0f;
}
[earlydepthstencil]
PSOut PSMain(PSIn i) {
    if (i.uv.x < -10.0f) discard;
    float4 s = gTex.Sample(gSam, i.uv, int2(1, -1));
    float4 l = gTex.Load(int3(0, 0, 0));
    float gain = 0.0f;
    switch (i.id) {
        case 0: gain = pick(1); break;
        case 1:
        case 2: gain = pick(2); break;
        default: gain = 0.75f; break;
    }
    PSOut o;
    o.c0 = saturate(lerp(s, l, gain));
    o.depth = 0.5f;
    return o;
}
"#;
    check_dxbc(&compile(ps, "rich_ps.hlsl", "PSMain", "ps_5_0").unwrap(), dxil_metal::ShaderStage::Fragment);

    // 3. Rich CS with RWStructuredBuffer counter, Append/Consume, raw buffer, groupshared + InterlockedAdd
    let cs = r#"
struct Item { float4 v; uint tag; };
RWStructuredBuffer<Item> gOut : register(u0);
AppendStructuredBuffer<uint> gApp : register(u1);
ConsumeStructuredBuffer<uint> gCon : register(u2);
ByteAddressBuffer gRawIn : register(t0);
RWByteAddressBuffer gRawOut : register(u3);
groupshared uint gShared[64];
groupshared uint gTotal;
[numthreads(64, 1, 1)]
void CSMain(uint3 tid : SV_DispatchThreadID, uint gidx : SV_GroupIndex) {
    if (gidx == 0) gTotal = 0;
    uint x = gRawIn.Load(tid.x * 4u);
    gShared[gidx] = x;
    GroupMemoryBarrierWithGroupSync();
    InterlockedAdd(gTotal, gShared[gidx]);
    GroupMemoryBarrierWithGroupSync();
    uint c = gCon.Consume();
    uint slot = gOut.IncrementCounter();
    Item it;
    it.v = float4(asfloat(x), float(c), float(gTotal), 1.0f);
    it.tag = slot;
    gOut[slot] = it;
    gApp.Append(slot);
    gRawOut.Store(tid.x * 4u, gTotal);
}
"#;
    let cs_bytes = compile(cs, "rich_cs.hlsl", "CSMain", "cs_5_0").unwrap();
    let opts = dxil_metal::CompileOptions::default();
    let tr = dxil_metal::native_dxbc::translate(&dxil_metal::CompileRequest::new(&cs_bytes, None, &opts)).unwrap();
    assert_eq!(tr.bindings.iter().filter(|b| b.counter).count(), 3);
    check_dxbc(&cs_bytes, dxil_metal::ShaderStage::Compute);

    // 4. rootsig_1_0 / rootsig_1_1 (macro + string concat) & embedded [RootSignature]
    let rs_src = r#"
#define MyRS "RootFlags(ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT | DENY_HULL_SHADER_ROOT_ACCESS), " \
             "RootConstants(num32BitConstants=4, b0, visibility=SHADER_VISIBILITY_VERTEX), " \
             "CBV(b1, flags=DATA_STATIC_WHILE_SET_AT_EXECUTE), " \
             "DescriptorTable(SRV(t0, numDescriptors=2), UAV(u0, numDescriptors=unbounded, flags=DESCRIPTORS_VOLATILE), visibility=SHADER_VISIBILITY_PIXEL), " \
             "StaticSampler(s0, filter=FILTER_COMPARISON_MIN_MAG_LINEAR_MIP_POINT, addressU=TEXTURE_ADDRESS_CLAMP, comparisonFunc=COMPARISON_LESS_EQUAL, maxLOD=FLT_MAX)"
"#;
    let rs_blob = compile(rs_src, "rs.hlsl", "MyRS", "rootsig_1_1").unwrap();
    let rs_desc = dxil_metal::RootSignatureDesc::from_blob(&rs_blob).unwrap();
    assert_eq!(rs_desc.parameters.len(), 3);
    assert_eq!(rs_desc.static_samplers.len(), 1);
    assert_eq!(rs_desc.flags, 0x1 | 0x4);
    assert_eq!(rs_desc.static_samplers[0].filter, 0x94);
    let rs10_blob = compile("#define R0 \"RootFlags(0), CBV(b0)\"", "rs10.hlsl", "R0", "rootsig_1_0").unwrap();
    assert_eq!(dxil_metal::RootSignatureDesc::from_blob(&rs10_blob).unwrap().version, dxil_metal::root_signature::RootSignatureVersion::V1_0);
    let emb_ps = compile(
        "cbuffer C : register(b0) { float4 c; };\n[RootSignature(\"RootFlags(0), RootConstants(num32BitConstants=4, b0)\")]\nfloat4 main() : SV_Target { return c; }",
        "emb.hlsl",
        "main",
        "ps_5_0",
    ).unwrap();
    assert!(dxil_metal::dxbc::Container::parse(&emb_ps).unwrap().part(dxil_metal::dxbc::FOURCC_RTS0).is_some());
    check_dxbc(&emb_ps, dxil_metal::ShaderStage::Fragment);

    // 5. Phase 2 intrinsics: SampleCmp*, GatherCmp*, ddx_fine/ddy_fine, PS counter, all barriers,
    //    all Interlocked* (with orig, TGSM/structured/byte-address), dynamically-indexed local x#.
    let ps2 = r#"
Texture2D<float> gShadow : register(t0);
SamplerComparisonState gCmp : register(s0);
RWStructuredBuffer<uint> gHits : register(u0);
struct In { float4 pos : SV_Position; float2 uv : TEXCOORD0; nointerpolation uint layer : SV_RenderTargetArrayIndex; };
float4 main(In i) : SV_Target0 {
    float a = gShadow.SampleCmp(gCmp, i.uv, 0.5f, int2(1, 0));
    float b = gShadow.SampleCmpLevelZero(gCmp, i.uv, 0.25f);
    float4 g = gShadow.GatherCmpRed(gCmp, i.uv, 0.5f);
    float df = ddx_fine(a) + ddy_fine(b);
    uint slot = gHits.IncrementCounter();
    gHits[slot] = i.layer;
    return float4(a + df, b, g.x, 1.0f);
}
"#;
    let ps2_bc = compile(ps2, "ps2.hlsl", "main", "ps_5_0").unwrap();
    let ps2_tr = dxil_metal::native_dxbc::translate(&dxil_metal::CompileRequest::new(&ps2_bc, None, &opts)).unwrap();
    assert!(ps2_tr.bindings.iter().any(|b| b.counter));
    assert!(ps2_tr.bindings.iter().filter(|b| b.comparison).count() == 2);
    assert!(ps2_tr.msl.contains("simd_is_helper_thread") && ps2_tr.msl.contains("sample_compare"));

    let cs2 = r#"
RWStructuredBuffer<int> gS : register(u0);
RWStructuredBuffer<uint> gU : register(u1);
RWByteAddressBuffer gRaw : register(u2);
groupshared int gG[4];
[numthreads(4, 1, 1)]
void main(uint3 tid : SV_DispatchThreadID) {
    uint local[4];
    local[0] = 10u; local[1] = 20u; local[2] = 30u; local[3] = 40u;
    uint picked = local[tid.x & 3u];
    int origI = 0;
    uint origU = 0;
    InterlockedAdd(gS[0], int(picked), origI);
    InterlockedMin(gS[1], -int(tid.x), origI);
    InterlockedMax(gS[1], int(tid.x), origI);
    InterlockedAnd(gU[0], picked, origU);
    InterlockedOr(gU[0], picked, origU);
    InterlockedXor(gU[0], picked, origU);
    InterlockedMin(gU[1], picked, origU);
    InterlockedMax(gU[1], picked, origU);
    InterlockedExchange(gU[2], picked, origU);
    InterlockedCompareStore(gU[3], 0u, 1u);
    InterlockedCompareExchange(gU[3], 1u, 2u, origU);
    InterlockedAdd(gG[tid.x], 1, origI);
    gRaw.InterlockedAdd(0u, picked, origU);
    gRaw.InterlockedCompareExchange(4u, 0u, 9u, origU);
    GroupMemoryBarrier();
    GroupMemoryBarrierWithGroupSync();
    DeviceMemoryBarrier();
    DeviceMemoryBarrierWithGroupSync();
    AllMemoryBarrier();
    AllMemoryBarrierWithGroupSync();
}
"#;
    let cs2_bc = compile(cs2, "cs2.hlsl", "main", "cs_5_0").unwrap();
    let cs2_tr = dxil_metal::native_dxbc::translate(&dxil_metal::CompileRequest::new(&cs2_bc, None, &opts)).unwrap();
    assert!(cs2_tr.bindings.iter().filter(|b| b.atomic).count() == 3);
    assert!(cs2_tr.msl.contains("pf_xload") && cs2_tr.msl.contains("thread_scope_device"));

    // 6. gs_5_0, hs_5_0, ds_5_0 compilation + native_dxbc + tessellation link check
    let gs_src = r#"
struct V { float4 pos : SV_Position; };
struct G { float4 pos : SV_Position; uint rt : SV_RenderTargetArrayIndex; };
[maxvertexcount(3)]
[instance(2)]
void GSMain(triangle V inp[3], uint pid : SV_PrimitiveID, uint iid : SV_GSInstanceID, inout TriangleStream<G> tri) {
    for (int i = 0; i < 3; ++i) {
        G o;
        o.pos = inp[i].pos;
        o.rt = pid + iid;
        tri.Append(o);
    }
    tri.RestartStrip();
}
"#;
    let gs_bc = compile(gs_src, "gs.hlsl", "GSMain", "gs_5_0").unwrap();
    let mut gs_opts = dxil_metal::CompileOptions::default();
    gs_opts.geometry_tessellation_emulation = true;
    assert!(dxil_metal::native_dxbc::translate(&dxil_metal::CompileRequest::new(&gs_bc, None, &gs_opts)).is_ok());

    let t_vs = compile("struct V { float4 pos : POSITION; }; V main(V i) { return i; }", "tvs.hlsl", "main", "vs_5_0").unwrap();
    let t_hs = compile(r#"
struct CP { float4 pos : POSITION; };
struct PC { float edges[3] : SV_TessFactor; float inside : SV_InsideTessFactor; };
PC PCF(InputPatch<CP, 3> p) {
    PC o;
    o.edges[0] = 2.0f; o.edges[1] = 2.0f; o.edges[2] = 2.0f; o.inside = 2.0f;
    return o;
}
[domain("tri")]
[partitioning("integer")]
[outputtopology("triangle_cw")]
[outputcontrolpoints(3)]
[patchconstantfunc("PCF")]
CP HSMain(InputPatch<CP, 3> p, uint id : SV_OutputControlPointID) {
    return p[id];
}
"#, "ths.hlsl", "HSMain", "hs_5_0").unwrap();
    let t_ds = compile(r#"
struct CP { float4 pos : POSITION; };
struct PC { float edges[3] : SV_TessFactor; float inside : SV_InsideTessFactor; };
struct Out { float4 pos : SV_Position; };
[domain("tri")]
Out DSMain(PC pc, float3 uvw : SV_DomainLocation, const OutputPatch<CP, 3> p) {
    Out o;
    o.pos = p[0].pos * uvw.x + p[1].pos * uvw.y + p[2].pos * uvw.z;
    return o;
}
"#, "tds.hlsl", "DSMain", "ds_5_0").unwrap();
    let link = dxil_metal::native_dxil::tessellation::check_link(&t_vs, &t_hs, &t_ds, None, None).unwrap();
    assert_eq!((link.inputs, link.outputs, link.domain, link.topology), (3, 3, 2, 3));
    let (hs_opts, ds_opts) = link.native_compat_pair_options();
    assert!(dxil_metal::native_dxbc::translate(&dxil_metal::CompileRequest::new(&t_hs, None, &hs_opts)).is_ok());
    assert!(dxil_metal::native_dxbc::translate(&dxil_metal::CompileRequest::new(&t_ds, None, &ds_opts)).is_ok());

    // 7. Honest #line diagnostic preservation
    let err = compile("#line 42 \"C:\\\\shaders\\\\bad.hlsl\"\nfloat4 main() : SV_Target { return nope; }", "x.hlsl", "main", "ps_5_0").unwrap_err();
    assert!(err.contains(r"C:\shaders\bad.hlsl") && err.contains("42") && err.contains("nope"), "{err}");

    // 8. Honest Unsupported rejections (forced native so optional DXC doesn't mask them)
    let prev = std::env::var_os("PORT_HLSL_COMPILER");
    std::env::set_var("PORT_HLSL_COMPILER", "native");
    for (src, entry, target, needle) in [
        ("[numthreads(1,1,1)] void main() {}", "main", "cs_6_0", "unsupported"),
        ("export float f(float x) { return x; }", "f", "lib_6_3", "unsupported"),
        ("float4 main() : COLOR { return 0; }", "main", "ps_3_0", "unsupported"),
        ("[numthreads(1,1,1)] void main() {}", "main", "cs_5_1", "unsupported"),
        ("float4 main() : SV_Target { double d = 1.0; return float4(d,0,0,1); }", "main", "ps_5_0", "double"),
        ("float f(float x) { return f(x); } float4 main() : SV_Target { return f(1.0); }", "main", "ps_5_0", "recursive"),
    ] {
        let msg = compile(src, "unsup.hlsl", entry, target).unwrap_err();
        assert!(msg.to_ascii_lowercase().contains(needle), "target={target}: {msg}");
    }
    match prev {
        Some(v) => std::env::set_var("PORT_HLSL_COMPILER", v),
        None => std::env::remove_var("PORT_HLSL_COMPILER"),
    }
}
