// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx9_36/xfile.c, dlls/d3dxof/parsing.c
// and include/d3dx9xof.h. Copyright 2008, 2012 Christian Costa and
// 2011 Dylan Smith.
// See LICENSE-LGPL-2.1.
//! D3DX read-only X files. The same bounded template reader feeds mesh
//! loading and ID3DXFileData::Lock. Names are ANSI byte strings and the
//! locked records use Win64 pointer widths with no alignment padding.

use crate::com::{guid, Guid};
use crate::types::{E_NOTIMPL, E_OUTOFMEMORY, HRESULT};
use std::sync::{Arc, OnceLock};

mod lexer;
mod parser;
mod reader;
mod templates;

type Hr<T> = Result<T, HRESULT>;
const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_NAME: usize = 1024;
const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 65_536;
const MAX_FIELDS: usize = 256;
const MAX_TEMPLATES: usize = 1024;
const MAX_DIMENSIONS: usize = 8;

const fn xerr(code: u32) -> HRESULT {
    (0x8876_0000 | code) as HRESULT
}
const BAD_VALUE: HRESULT = xerr(901);
const NOT_FOUND: HRESULT = xerr(903);
const FILE_NOT_FOUND: HRESULT = xerr(905);
const RESOURCE_NOT_FOUND: HRESULT = xerr(906);
const BAD_FILE_TYPE: HRESULT = xerr(908);
const BAD_VERSION: HRESULT = xerr(909);
const BAD_FLOAT_SIZE: HRESULT = xerr(910);
const PARSE_ERROR: HRESULT = xerr(912);
const BAD_ARRAY_SIZE: HRESULT = xerr(913);
const BAD_REFERENCE: HRESULT = xerr(914);

pub(super) const FRAME: Guid = guid("3d82ab46-62da-11cf-ab39-0020af71e433");
pub(super) const FRAME_TRANSFORM_MATRIX: Guid = guid("f6f23f41-7686-11cf-8f52-0040333594a3");
pub(super) const MESH: Guid = guid("3d82ab44-62da-11cf-ab39-0020af71e433");
pub(super) const MESH_NORMALS: Guid = guid("f6f23f43-7686-11cf-8f52-0040333594a3");
pub(super) const MESH_TEXTURE_COORDS: Guid = guid("f6f23f40-7686-11cf-8f52-0040333594a3");
pub(super) const MESH_VERTEX_COLORS: Guid = guid("1630b821-7842-11cf-8f52-0040333594a3");
pub(super) const MESH_MATERIAL_LIST: Guid = guid("f6f23f42-7686-11cf-8f52-0040333594a3");
pub(super) const MATERIAL: Guid = guid("3d82ab4d-62da-11cf-ab39-0020af71e433");
pub(super) const TEXTURE_FILENAME: Guid = guid("a42790e1-7810-11cf-8f52-0040333594a3");
pub(super) const SKIN_WEIGHTS: Guid = guid("6f0d123b-bad2-4167-a0d0-80224f25fabb");
pub(super) const XSKIN_MESH_HEADER: Guid = guid("3cf169ce-ff7c-44ab-93c0-f78f62d172e2");
pub(super) const ANIMATION_SET: Guid = guid("3d82ab50-62da-11cf-ab39-0020af71e433");

pub(super) struct Node {
    pub(super) kind: Guid,
    pub(super) name: Vec<u8>,
    pub(super) data: Vec<u8>,
    pub(super) children: Vec<Arc<Node>>,
    pub(super) is_reference: bool,
    id: Guid,
    // Finalize this once, after reading the last embedded declaration.
    // A detached hierarchy callback must retain the same template
    // dictionary even when the original document has been dropped.
    dictionary: Arc<OnceLock<Arc<templates::Templates>>>,
    // STRING values in data point into these independent allocations.
    // A reference shares their ownership even after the defining document
    // and the source file have both been released.
    strings: Arc<[Box<[u8]>]>,
    height: usize,
    expanded_nodes: usize,
    expanded_bytes: usize,
}

impl Node {
    pub(super) fn external(kind: Guid, data: Vec<u8>, children: Vec<Arc<Node>>) -> Self {
        Self {
            kind,
            name: Vec::new(),
            data,
            children,
            is_reference: false,
            id: Guid::ZERO,
            dictionary: Default::default(),
            strings: Arc::default(),
            height: 1,
            expanded_nodes: 1,
            expanded_bytes: 0,
        }
    }
}

pub(super) fn mesh_document(bytes: &[u8]) -> Hr<Vec<Arc<Node>>> {
    let templates = templates::standard()?.clone();
    parser::document(bytes, templates).map(|doc| doc.roots)
}

pub(super) fn data_for_node(node: &Arc<Node>) -> Hr<*mut std::ffi::c_void> {
    reader::for_node(node)
}

pub unsafe extern "win64" fn D3DXFileCreate(out: *mut *mut std::ffi::c_void) -> HRESULT {
    reader::create(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xfile_registration_has_the_win64_factory_signature() {
        let factory: unsafe extern "win64" fn(*mut *mut std::ffi::c_void) -> HRESULT =
            D3DXFileCreate;
        for version in 24..=43 {
            let dll = format!("d3dx9_{version}.dll");
            assert_eq!(
                crate::lookup(&dll, "D3DXFileCreate"),
                Some(factory as *const ()),
                "{dll}!D3DXFileCreate"
            );
        }
    }

    fn value(node: &Node, n: usize) -> u32 {
        u32::from_le_bytes(node.data[4 * n..4 * n + 4].try_into().unwrap())
    }

    #[test]
    fn frame_mesh_material_and_skin_members_are_packed_without_host_padding() {
        let input = br#"xof 0303txt 0032
            # definition preceding a material reference
            Material satin { 1; .5; .25; 1;; 5; 1; 1; 1;; 0; 0; 0;;
                TextureFilename { "art\cloth.tga"; } }
            Frame root {
                FrameTransformMatrix { 1,0,0,0, 0,1,0,0, 0,0,1,0, 2e0,3,4,1;; }
                Mesh tri {
                    3; 0;0;0;, 1;0;0;, 0;1;0;; 1; 3;0,1,2;;
                    MeshNormals { 1; 0;0;1;; 1; 3;0,0,0;; }
                    MeshTextureCoords { 3;0;0;, 1;0;, 0;1;; }
                    MeshVertexColors { 1; 2; 1;0;0;1;;; }
                    MeshMaterialList { 1; 1; 0;; { satin } }
                    XSkinMeshHeader { 1;1;1; }
                    SkinWeights { "spine"; 2; 0,2; .75,.25; 1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1;; }
                }
            }"#;
        let nodes = mesh_document(input).unwrap();
        let frame = &nodes[1];
        assert_eq!(
            (frame.kind, frame.name.as_slice()),
            (FRAME, b"root".as_slice())
        );
        let transform = &frame.children[0];
        assert_eq!(transform.kind, FRAME_TRANSFORM_MATRIX);
        assert_eq!(transform.data.len(), 64);
        assert_eq!(value(transform, 12), 2.0f32.to_bits());
        let mesh = &frame.children[1];
        assert_eq!(mesh.kind, MESH);
        assert_eq!(mesh.data.len(), 60);
        assert_eq!(
            (
                value(mesh, 0),
                value(mesh, 10),
                value(mesh, 11),
                value(mesh, 14)
            ),
            (3, 1, 3, 2)
        );
        for (item, (kind, bytes)) in mesh.children.iter().zip([
            (MESH_NORMALS, 36),
            (MESH_TEXTURE_COORDS, 28),
            (MESH_VERTEX_COLORS, 24),
            (MESH_MATERIAL_LIST, 12),
            (XSKIN_MESH_HEADER, 6),
            (SKIN_WEIGHTS, 92),
        ]) {
            assert_eq!((item.kind, item.data.len()), (kind, bytes));
        }
        assert_eq!(mesh.children.len(), 6);
        let material = &mesh.children[3].children[0];
        assert_eq!(material.kind, MATERIAL);
        assert!(material.is_reference);
        assert_eq!(material.data, nodes[0].data);
        assert_eq!(material.data.len(), 44);
        let texture = material.children[0].clone();
        assert_eq!(texture.kind, TEXTURE_FILENAME);
        let weights = &mesh.children[5];
        assert_eq!(value(weights, 2), 2);
        assert_eq!(value(weights, 5), 0.75f32.to_bits());
        drop(nodes);
        assert_eq!(texture.data.len(), 8);
        let p = usize::from_le_bytes(texture.data.as_slice().try_into().unwrap());
        let name = unsafe { std::ffi::CStr::from_ptr(p as *const i8) };
        assert_eq!(name.to_bytes(), br"art\cloth.tga");
        let external = Node::external(FRAME, vec![], vec![texture]);
        assert_eq!(external.children.len(), 1);
    }

    fn token(out: &mut Vec<u8>, n: u16) {
        out.extend(n.to_le_bytes());
    }
    fn counted(out: &mut Vec<u8>, n: u16, bytes: &[u8]) {
        token(out, n);
        out.extend((bytes.len() as u32).to_le_bytes());
        out.extend(bytes);
    }

    #[test]
    fn both_binary_float_encodings_and_combined_integer_lists_match_text() {
        let expected =
            mesh_document(b"xof 0302txt 0032Mesh t {3;1.5;0;0;,0;1;0;,0;0;-1;;1;3;2,1,0;;}")
                .unwrap();
        for double in [true, false] {
            let mut bytes = if double {
                b"xof 0303bin 0064"
            } else {
                b"xof 0302bin 0032"
            }
            .to_vec();
            counted(&mut bytes, 1, b"Mesh");
            counted(&mut bytes, 1, b"t");
            token(&mut bytes, 10);
            token(&mut bytes, 6);
            bytes.extend(1u32.to_le_bytes());
            bytes.extend(3u32.to_le_bytes());
            token(&mut bytes, 7);
            bytes.extend(9u32.to_le_bytes());
            for value in [1.5f64, 0., 0., 0., 1., 0., 0., 0., -1.] {
                if double {
                    bytes.extend(value.to_le_bytes());
                } else {
                    bytes.extend((value as f32).to_le_bytes());
                }
            }
            token(&mut bytes, 6);
            for n in [5u32, 1, 3, 2, 1, 0] {
                bytes.extend(n.to_le_bytes());
            }
            token(&mut bytes, 11);
            let parsed = mesh_document(&bytes).unwrap();
            assert_eq!(parsed[0].data, expected[0].data);
            assert_eq!(parsed[0].name, b"t");
            for cut in 18..bytes.len() {
                assert!(mesh_document(&bytes[..cut]).is_err(), "cut {cut}");
            }
            counted(&mut bytes, 1, b"TextureFilename");
            token(&mut bytes, 10);
            counted(&mut bytes, 2, b"name.bmp");
            bytes.extend(20u32.to_le_bytes());
            token(&mut bytes, 11);
            let roots = mesh_document(&bytes).unwrap();
            assert_eq!(roots[1].strings[0].as_ref(), b"name.bmp\0");
        }
    }

    #[test]
    fn binary_template_members_with_optional_names_and_signed_narrow_data() {
        let text = b"xof 0303txt 0032template Pair {<127a5412-8eda-42a3-ae67-72fc7f501a70> CHAR; SWORD; BYTE;}
         template Wrapper {<d719ea86-a68d-49a8-be09-1018a9fb5871> Pair; WORD count; array DWORD list[count];}
         Wrapper { -1;-2;255;; 2; 0,1;}";
        let expected = mesh_document(text).unwrap();
        assert_eq!(
            expected[0].data,
            [255, 254, 255, 255, 2, 0, 0, 0, 0, 0, 1, 0, 0, 0]
        );

        let mut bytes = b"xof 0303bin 0032".to_vec();
        token(&mut bytes, 31);
        counted(&mut bytes, 1, b"Pair");
        token(&mut bytes, 10);
        token(&mut bytes, 5);
        let pair = guid("127a5412-8eda-42a3-ae67-72fc7f501a70");
        bytes.extend(pair.to_bytes());
        for ty in [44, 46, 45] {
            token(&mut bytes, ty);
            token(&mut bytes, 20);
        }
        token(&mut bytes, 11);
        counted(&mut bytes, 1, b"Pair");
        token(&mut bytes, 10);
        token(&mut bytes, 6);
        for n in [3u32, u32::MAX, u32::MAX - 1, 255] {
            bytes.extend(n.to_le_bytes());
        }
        token(&mut bytes, 11);
        let binary = mesh_document(&bytes).unwrap();
        assert_eq!(binary[0].kind, pair);
        assert_eq!(binary[0].data, &expected[0].data[..4]);

        let invalid = b"xof 0303txt 0032template Bad {<127a5412-8eda-42a3-ae67-72fc7f501a70> array FLOAT [3];}";
        assert_eq!(mesh_document(invalid).err(), Some(PARSE_ERROR));
    }

    #[test]
    fn mszip_checks_framing_sizes_and_uses_cross_block_history() {
        fn stored(header: &[u8], body: &[u8]) -> Vec<u8> {
            let mut data = header.to_vec();
            let size = body.len() as u16;
            data.extend((16 + u32::from(size)).to_le_bytes());
            data.extend(size.to_le_bytes());
            data.extend((size + 7).to_le_bytes());
            data.extend(b"CK\x01");
            data.extend(size.to_le_bytes());
            data.extend((!size).to_le_bytes());
            data.extend(body);
            data
        }
        let mut text = stored(b"xof 0303tzip0032", b"Frame {} Frame {} Frame {} ");
        assert_eq!(mesh_document(&text).unwrap().len(), 3);
        // Fixed-Huffman stream with a backwards match in the first frame.
        text[16] += 27;
        text.extend(b"\x1b\0\x06\0CK\xc3\xc3\0\0");
        let roots = mesh_document(&text).unwrap();
        assert_eq!(roots.len(), 6);
        assert!(roots.iter().all(|node| node.kind == FRAME));
        for cut in 16..text.len() {
            assert_eq!(mesh_document(&text[..cut]).err(), Some(BAD_FILE_TYPE));
        }
        for (index, replacement) in [
            (16, 69),
            (16, 71),
            (19, 4),
            (20, 0),
            (21, 128),
            (23, 129),
            (24, 0),
            (26, 7),
        ] {
            let mut corrupt = text.clone();
            corrupt[index] = replacement;
            assert_eq!(mesh_document(&corrupt).err(), Some(BAD_FILE_TYPE));
        }
        let binary = stored(b"xof 0302bzip0064", b"\x01\0\x05\0\0\0Frame\x0a\0\x0b\0");
        assert_eq!(mesh_document(&binary).unwrap()[0].kind, FRAME);

        let mut trailing = stored(b"xof 0303tzip0032", b"Frame {}");
        trailing[22] += 1;
        trailing.push(0);
        assert_eq!(mesh_document(&trailing).err(), Some(BAD_FILE_TYPE));
        let mut empty = stored(b"xof 0303bzip0032", b"");
        assert!(mesh_document(&empty).unwrap().is_empty());
        empty.extend(b"\0\0\x04\0CK\x03\0".repeat(4096));
        assert_eq!(mesh_document(&empty).err(), Some(BAD_FILE_TYPE));

        let mut large = stored(b"xof 0303tzip0032", &[b' '; 32768]);
        assert!(mesh_document(&large).unwrap().is_empty());
        large[20] = 1;
        assert_eq!(mesh_document(&large).err(), Some(BAD_FILE_TYPE));
    }

    #[test]
    fn unsupported_malformed_and_excessive_documents_return_errors() {
        for (bytes, error) in [
            (b"xOf 0303txt 0032".as_slice(), BAD_FILE_TYPE),
            (b"xof 0304txt 0032",BAD_VERSION),
            (b"xof 0303zoo 0032",BAD_FILE_TYPE),
            (b"xof 0303bin 0016",BAD_FLOAT_SIZE),
            (b"xof 0303bzip0032",BAD_FILE_TYPE),
            (b"xof 0303txt 0032Mesh { 4294967295; }", BAD_ARRAY_SIZE),
            (b"xof 0303txt 0032Frame a { {a} }",BAD_REFERENCE),
            (b"xof 0303txt 0032Frame { {later} } Frame later {}", BAD_REFERENCE),
            (b"xof 0303txt 0032Frame x {} Frame x {} Frame { {x} }",BAD_REFERENCE),
            (b"xof 0303txt 0032MeshMaterialList {0;0;; Frame {}}",PARSE_ERROR),
            (b"xof 0303txt 0032TextureFilename { \"bad }",PARSE_ERROR),
            (b"xof 0303txt 0032Mesh { 1; 1;2; }",PARSE_ERROR),
            (b"xof 0303txt 0032Mesh { 1; 1;2;3;;1;3; 0,0,0,, }",PARSE_ERROR),
            (b"xof 0303txt 0032template Fake {<a42790e1-7810-11cf-8f52-0040333594a3> DWORD pointer;}",PARSE_ERROR),
            (b"xof 0303bin 0032\x07\0\xff\xff\xff\xff",PARSE_ERROR),
        ] {
            assert_eq!(mesh_document(bytes).err(), Some(error),"{bytes:?}");
        }
        let deep = format!(
            "xof 0303txt 0032{}{}",
            "Frame {".repeat(MAX_DEPTH + 1),
            "}".repeat(MAX_DEPTH + 1)
        );
        assert!(mesh_document(deep.as_bytes()).is_err());
        let mut repeat = "xof 0303txt 0032Frame a0 {}".to_owned();
        for n in 0..20 {
            repeat.push_str(&format!("Frame a{} {{ {{a{n}}} {{a{n}}} }}", n + 1));
        }
        assert!(mesh_document(repeat.as_bytes()).is_err());
    }
}
