//! Small project-owned token streams. No binary files or external assembler.
//! The guest_* containers reproduce the signed D3D11 PE guest inputs.
use dxil_metal::{
    dxbc, DescriptorRange, DescriptorRangeType as Class, RootParameter, RootParameterKind, RootSignature,
    RootSignatureDesc, RootSignatureVersion,
};
use std::sync::Arc;

pub fn words(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|v| v.to_le_bytes()).collect()
}

// Semantic, index, system value, component type, register, mask, read/write mask.
pub type Row<'a> = (&'a str, u32, u32, u32, u32, u8, u8);
pub const POS: Row = ("POSITION", 0, 0, 3, 0, 15, 15);
pub const CLIP: Row = ("SV_Position", 0, 1, 3, 0, 15, 0);
pub const COLOR: Row = ("SV_Target", 0, 0, 3, 0, 15, 0);

pub fn signature(rows: &[Row<'_>]) -> Vec<u8> {
    let mut data = words(&[rows.len() as u32, 8]);
    let mut names = vec![];
    for &(name, id, sys, ty, reg, mask, rw) in rows {
        let off = 8 + 24 * rows.len() + names.len();
        data.extend(words(&[off as u32, id, sys, ty, reg, mask as u32 | (rw as u32) << 8]));
        names.extend_from_slice(name.as_bytes());
        names.push(0);
    }
    data.extend(names);
    data.resize(data.len().next_multiple_of(4), 0);
    data
}

pub fn shader(profile: u32, inputs: &[Row<'_>], outputs: &[Row<'_>], body: &[u32]) -> Vec<u8> {
    let mut code = words(&[profile, body.len() as u32 + 2]);
    code.extend(words(body));
    let part = if profile & 0xff < 0x50 { *b"SHDR" } else { *b"SHEX" };
    dxbc::build_container(&[(*b"ISGN", &signature(inputs)), (*b"OSGN", &signature(outputs)), (part, &code)])
}

#[rustfmt::skip]
pub fn guest_vs()->Vec<u8>{
    shader(0x10050,&[POS],&[CLIP],&[
        0x0300005f,0x1010f2,0,       // dcl_input v0
        0x04000067,0x1020f2,0,1,     // dcl_output_siv o0, position
        0x05000036,0x1020f2,0,0x101e46,0,
        0x0100003e,
    ])
}

#[rustfmt::skip]
pub fn guest_ps()->Vec<u8>{
    shader(0x50,&[],&[COLOR],&[
        0x0100086a,0x04000059,0x208e46,0,1,
        0x03000065,0x1020f2,0,
        0x06000036,0x1020f2,0,0x208e46,0,0,  // mov o0, cb0[0]
        0x0100003e,
    ])
}

#[rustfmt::skip]
pub fn guest_cs()->Vec<u8>{
    shader(0x50050,&[],&[],&[
        0x0100086a,0x04000059,0x208e46,0,1,
        0x0400089c,0x11e000,0,0x5555, // RWBuffer<float4>
        0x0200005f,0x20012,0x0400009b,64,1,1,
        0x070000a4,0x11e0f2,0,0x20006,0x208e46,0,0,
        0x0100003e,
    ])
}

#[rustfmt::skip]
pub fn textured()->(Vec<u8>,Vec<u8>){
    let vs=shader(0x10040,&[POS,("TEXCOORD",0,0,3,1,3,3)],&[CLIP,("TEXCOORD",0,0,3,1,3,12)],&[
        0x0300005f,0x1010f2,0,0x0300005f,0x101032,1,
        0x04000067,0x1020f2,0,1,0x03000065,0x102032,1,
        0x05000036,0x1020f2,0,0x101e46,0,
        0x05000036,0x102032,1,0x101e46,1,
        0x0100003e,
    ]);
    let ps=shader(0x40,&[("SV_Position",0,1,3,0,15,0),("TexCoord",0,0,3,1,3,3)],&[COLOR],&[
        0x04000059,0x208e46,0,1,0x0300005a,0x106000,0,
        0x04001858,0x107000,0,0x5555,
        0x03001062,0x101032,1,0x03000065,0x1020f2,0,0x02000068,1,
        0x09000045,0x1000f2,0,0x101046,1,0x107e46,0,0x106000,0, // sample t0, s0
        0x08000038,0x1020f2,0,0x100e46,0,0x208e46,0,0,          // mul o0, r0, cb0[0]
        0x0100003e,
    ]);
    (vs,ps)
}

pub fn range(class: Class, n: u32) -> DescriptorRange {
    DescriptorRange {
        range_type: class,
        num_descriptors: n,
        base_shader_register: 0,
        register_space: 0,
        flags: 0,
        offset_in_descriptors_from_table_start: u32::MAX,
    }
}
pub fn table(visibility: u32, ranges: Vec<DescriptorRange>) -> RootParameter {
    RootParameter { visibility, kind: RootParameterKind::DescriptorTable(ranges) }
}
pub fn desc(parameters: Vec<RootParameter>) -> RootSignatureDesc {
    RootSignatureDesc { version: RootSignatureVersion::V1_1, flags: 1, parameters, static_samplers: vec![] }
}
pub fn compute_root() -> Arc<RootSignature> {
    RootSignature::new_deferred(desc(vec![
        table(0, vec![range(Class::Cbv, 14), range(Class::Srv, 128), range(Class::Uav, 8)]),
        table(0, vec![range(Class::Sampler, 16)]),
    ]))
}
pub fn graphics_root() -> Arc<RootSignature> {
    let mut params = vec![];
    for visibility in [1, 5, 4, 2, 3] {
        let mut ranges = vec![range(Class::Cbv, 14), range(Class::Srv, 128)];
        if visibility == 5 {
            ranges.push(range(Class::Uav, 8));
        }
        params.push(table(visibility, ranges));
        params.push(table(visibility, vec![range(Class::Sampler, 16)]));
    }
    RootSignature::new_deferred(desc(params))
}

#[rustfmt::skip]
pub fn guest_sample_ps()->Vec<u8>{
    shader(0x50,&[],&[COLOR],&[
        0x0100086a,0x04000059,0x208e46,0,1,
        0x0300005a,0x106000,0,0x04001858,0x107000,0,0x5555,
        0x03000065,0x1020f2,0,
        0x0a000045,0x1020f2,0,0x208e46,0,0,0x107e46,0,0x106000,0,
        0x0100003e,
    ])
}

// With vertexStart=4, raw Metal IDs have bit 2 set. Guest IDs 0,1,2
// have it clear. The flat varying also carries the local instance ID.
#[rustfmt::skip]
pub fn system_ids()->(Vec<u8>,Vec<u8>){
    let vs=shader(0x10050,&[POS,("SV_VertexID",0,6,1,1,1,1),("SV_InstanceID",0,8,1,2,1,1)],
        &[CLIP,("ID",3,0,1,1,3,12)],&[
        0x0300005f,0x1010f2,0,
        0x04000060,0x101012,1,6,0x04000060,0x101012,2,8,
        0x04000067,0x1020f2,0,1,0x03000065,0x102032,1,
        0x05000036,0x1020f2,0,0x101e46,0,
        0x07000001,0x102012,1,0x10100a,1,0x4001,4,
        0x05000036,0x102022,1,0x10100a,2,0x0100003e,
    ]);
    // Different physical registers and component positions link by semantic.
    let ps=shader(0x50,&[("id",3,0,1,2,12,12)],&[COLOR],&[
        0x03000862,0x1010c2,2,0x03000065,0x1020f2,0,
        0x05000056,0x102032,0,0x1010e6,2, // utof o0.xy, v2.zwxx
        0x05000036,0x1020c2,0,0x4001,0x3f800000,
        0x0100003e,
    ]);
    (vs,ps)
}

// Pixel coordinates advance by exactly one, avoiding interpolator rounding.
// Put dy in zw to exercise a masked write and a non-identity swizzle.
#[cfg(all(target_os="macos",feature="metal"))]
#[rustfmt::skip]
pub fn coarse()->(Vec<u8>,Vec<u8>){
    let vs=guest_vs();
    let ps=shader(0x50,&[("SV_Position",0,1,3,1,15,3)],&[COLOR],&[
        0x04002064,0x101032,1,1,0x03000065,0x1020f2,0,
        0x0500007a,0x102032,0,0x101e46,1,
        0x0500007c,0x1020c2,0,0x101446,1, // v1.xyxy
        0x0100003e,
    ]);
    (vs,ps)
}
