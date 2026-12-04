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

pub fn guest_sample_ps() -> Vec<u8> {
    sample_ps(3)
}

// The D3D11 runtime tests use this same token sequence with a cube or array
// declaration and the third coordinate supplied by cb0[0].z.
#[rustfmt::skip]
pub fn sample_ps(dimension:u32)->Vec<u8>{
    shader(0x50,&[],&[COLOR],&[
        0x0100086a,0x04000059,0x208e46,0,1,
        0x0300005a,0x106000,0,0x04000058|(dimension<<11),0x107000,0,0x5555,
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

// Assemble just the length prefix. Keep the original operand words visible
// so the same bytes can go to the reference converter unchanged.
pub(super) fn inst(body: &mut Vec<u32>, token: u32, args: &[u32]) {
    assert!(args.len() < 127);
    body.push(token | ((args.len() as u32 + 1) << 24));
    body.extend_from_slice(args);
}

#[rustfmt::skip]
pub fn grouped()->Vec<u8>{
    let mut b=vec![];
    let mut op=|token,args:&[u32]|inst(&mut b,token,args);
    op(0x406a,&[]);                             // enable raw / structured
    op(0x859,&[0x208e46,0,8]);                  // cb0[8], dynamic
    op(162,&[0x107000,0,8]);                    // structured t0, stride 8
    op(157,&[0x11e000,0]);                      // raw u0
    op(95,&[0x22012]);                          // thread id in group
    op(104,&[2]);
    op(160,&[0x11f000,0,4,8]);                  // g0[8]
    op(160,&[0x11f000,1,4,2]);                  // even and odd sums
    op(155,&[8,1,1]);
    op(167,&[0x100012,0,0x2200a,0x4001,4,0x107006,0]);
    op(54,&[0x100012,1,0x2200a]);              // relative addressing uses a temporary
    op(30,&[0x100012,0,0x10000a,0,0x420801a,0,0x10000a,1]); // += cb0[id].y
    op(168,&[0x11f012,0,0x2200a,0x4001,0,0x10000a,0]);
    op(79,&[0x100042,1,0x2200a,0x4001,2]);
    op(0x4001f,&[0x10002a,1]);                 // initialize the two sums
    op(168,&[0x11f012,1,0x2200a,0x4001,0,0x4001,0]);
    op(21,&[]);
    op(0x18be,&[]);
    op(1,&[0x100042,1,0x2200a,0x4001,1]);
    op(54,&[0x100082,1,0x4001,0]);
    op(173,&[0x11f000,1,0x1000e6,1,0x10000a,0]); // atomic_iadd sum
    op(87,&[0x100022,0,0x2200a,0x4001,7]);     // reverse lane index
    op(167,&[0x100042,0,0x10001a,0,0x4001,0,0x11f006,0]);
    op(138,&[0x100082,0,0x4001,4,0x4001,1,0x10002a,0]);
    op(1,&[0x100012,1,0x2200a,0x4001,3]);
    op(76,&[0x10000a,1]);                      // switch id & 3
    op(6,&[0x4001,0]);
    op(30,&[0x100042,0,0x10002a,0,0x4001,17]);
    op(2,&[]);
    op(6,&[0x4001,1]);
    op(41,&[0x100042,0,0x10002a,0,0x4001,34]);
    op(2,&[]);
    op(10,&[]);
    op(87,&[0x100042,0,0x10002a,0,0x4001,0xabcd]);
    op(2,&[]);
    op(23,&[]);
    op(0x18be,&[]);
    op(167,&[0x100022,0,0x10002a,1,0x4001,0,0x11f006,1]);
    op(41,&[0x100022,1,0x2200a,0x4001,4]);
    op(166,&[0x11e0f2,0,0x10001a,1,0x100e46,0]);
    op(62,&[]);
    shader(0x50050,&[],&[],&b)
}

// Single-stream triangle input. Reverse the vertex order, tag each
// snapshot from a GS-visible constant, then cut and return.
pub fn geometry(last_vertex: u32, stream: u32) -> Vec<u8> {
    let mut b = vec![];
    let mut op = |token, args: &[u32]| inst(&mut b, token, args);
    op(89, &[0x208e46, 1, 1]);
    op(97, &[0x2010f2, 3, 0, 1]);
    op(93 | (3 << 11), &[]);
    op(143, &[0x110000, stream]);
    op(92 | (5 << 11), &[]);
    op(103, &[0x1020f2, 0, 1]);
    op(103, &[0x102012, 1, 4]);
    op(94, &[3]);
    for (i, v) in [2, 1, last_vertex].into_iter().enumerate() {
        op(54, &[0x1020f2, 0, 0x201e46, v, 0]);
        op(54, &[0x102012, 1, 0x20800a, 1, 0]);
        op(if i == 2 { 119 } else { 117 }, &[0x110000, stream]);
    }
    op(62, &[]);
    shader(
        0x20050,
        &[("SV_Position", 0, 1, 3, 0, 15, 15)],
        &[CLIP, ("SV_RenderTargetArrayIndex", 0, 4, 1, 1, 1, 14)],
        &b,
    )
}

pub fn geometry_root() -> Arc<RootSignature> {
    RootSignature::new_deferred(desc(vec![RootParameter {
        visibility: 4,
        kind: RootParameterKind::Constants { shader_register: 1, register_space: 0, num_32bit_values: 1 },
    }]))
}

// Offset selected per lane from two possible values. Insertions exercise
// invalidation after partial writes, flow joins and memory results.
#[rustfmt::skip]
pub fn gather(left:u32,right:u32,insert:&[u32])->Vec<u8>{
    let mut b=vec![];
    inst(&mut b,0x406a,&[]);
    inst(&mut b,90,&[0x106000,0]);
    inst(&mut b,88|(3<<11),&[0x107000,0,0x5555]);
    inst(&mut b,157,&[0x11e000,0]);
    inst(&mut b,95,&[0x20012]);
    inst(&mut b,104,&[2]);
    inst(&mut b,155,&[2,1,1]);
    inst(&mut b,54,&[0x100032,0,0x4001,0xbad]); // overwritten
    inst(&mut b,54,&[0x100032,0,0x4002,left.wrapping_sub(1),0,0,0]);
    inst(&mut b,30,&[0x100012,0,0x10000a,0,0x4001,1]);
    inst(&mut b,55,&[0x100032,0,0x2000a,0x4002,right,0,0,0,0x100e46,0]);
    b.extend_from_slice(insert);
    // gather4_po r1, (0.5,0.5), r0.xy, t0.xyzw, s0.y
    inst(&mut b,0x8000007f,&[0x800000c2,0x155543,0x1000f2,1,
        0x4002,0x3f000000,0x3f000000,0,0,0x100046,0,0x107e46,0,0x10601a,0]);
    inst(&mut b,41,&[0x100012,0,0x2000a,0x4001,4]);
    inst(&mut b,166,&[0x11e0f2,0,0x10000a,0,0x100e46,1]);
    inst(&mut b,62,&[]);
    shader(0x50050,&[],&[],&b)
}

/// A one-pixel triangle per (draw instance, primitive, GS instance).
/// X encodes vPrim. Y encodes vGSInstanceID plus the VS input offset.
#[rustfmt::skip]
pub fn instanced_geometry(instances: u32, combined: bool) -> Vec<u8> {
    let mut code = vec![
        0x0100085d,                   // dcl_inputprimitive point
        0x0100285c,                   // dcl_outputtopology trianglestrip
        0x0200005e, 3,                // dcl_maxout 3
        0x020000ce, instances,        // dcl_gsinstances
        0x0200005f, 0xb001,           // dcl_input vPrim
        0x05000061, 0x201012, 1, 0, 1,// dcl_input_siv v[1][0].x, position
        0x04000067, 0x1020f2, 0, 1,   // dcl_output_siv o0, position
        0x02000068, 1,                // dcl_temps 1
        0x04000056, 0x100012, 0, 0xb001,   // utof r0.x, vPrim
        0x04000056, 0x100022, 0, 0x25001,  // utof r0.y, vGSInstanceID
        0x09000032, 0x100032, 0, 0x100046, 0, 0x4001, 0x3f000000, 0x4001, 0xbef00000,
        0x0a000032, 0x100022, 0, 0x20100a, 0, 0, 0x4001, 0x3e800000, 0x10001a, 0,
        0x08000036, 0x1000c2, 0, 0x4002, 0, 0, 0x3f000000, 0x3f800000,
        // Three offsets of 3/4 pixel. Only the center lies inside.
        0x0a000000, 0x1020f2, 0, 0x100e46, 0, 0x4002, 0xbd400000, 0xbd400000, 0, 0,
        0x01000013,
        0x0a000000, 0x1020f2, 0, 0x100e46, 0, 0x4002, 0, 0x3d400000, 0, 0,
        0x01000013,
        0x0a000000, 0x1020f2, 0, 0x100e46, 0, 0x4002, 0x3d400000, 0xbd400000, 0, 0,
    ];
    if combined {
        code.push(0x01000014); // emitThenCut
    } else {
        code.extend([0x01000013, 0x01000009]); // emit, cut
    }
    code.push(0x0100003e);
    shader(0x20050, &[("SV_Position", 0, 1, 3, 0, 15, 1),
                      ("SV_PrimitiveID", 0, 7, 1, u32::MAX, 1, 1)], &[CLIP], &code)
}

#[rustfmt::skip]
pub fn solid_cyan() -> Vec<u8> {
    shader(0x50, &[], &[COLOR], &[
        0x03000065, 0x1020f2, 0,
        0x08000036, 0x1020f2, 0, 0x4002, 0, 0x3f800000, 0x3f800000, 0x3f800000,
        0x0100003e,
    ])
}
