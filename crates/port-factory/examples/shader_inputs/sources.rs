//! Project-owned inputs shared by the example and the command tests.

use dxil_metal::dxbc::build_container;

#[path = "../../../dxil-metal/tests/fixtures/vulkan_compute.rs"]
mod vulkan;
pub use vulkan::COMPUTE as VULKAN_COMPUTE;

pub const DXIL: &[u8] =
    include_bytes!("../../../dxil-metal/tests/fixtures/static_samplers.cs.dxil");
pub const GUARD: &[u8] = include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/guard.dxil");

/// Bind the two structured buffers in guard.hlsl as consecutive GPU addresses.
pub fn guard_root() -> Vec<u8> {
    use dxil_metal::{
        RootDescriptor, RootDescriptorKind, RootParameter, RootParameterKind, RootSignatureDesc,
        RootSignatureVersion,
    };
    let descriptor = |kind| RootParameter {
        kind: RootParameterKind::Descriptor(
            kind,
            RootDescriptor {
                shader_register: 0,
                register_space: 0,
                flags: 0,
            },
        ),
        visibility: 0,
    };
    RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: 0,
        parameters: vec![
            descriptor(RootDescriptorKind::Srv),
            descriptor(RootDescriptorKind::Uav),
        ],
        static_samplers: vec![],
    }
    .to_blob()
}

pub const WGSL: &str = "
    @group(1) @binding(2) var<storage, read_write> dst: array<u32, 4>;
    override value: u32 = 8u;
    @compute @workgroup_size(1) fn first() { dst[0] = 1u; }
    @compute @workgroup_size(1) fn store() { dst[1] = value; }";
pub const GLSL: &str = "#version 450
    layout(local_size_x=4) in;
    layout(set=0,binding=1) buffer Output { uint x; } result;
    void main() { if (gl_GlobalInvocationID.x == 0u) result.x = 7u; }";
pub const GL_COMPUTE: &str = "#version 430 core
    layout(local_size_x=4) in;
    layout(std430, binding=5) buffer Output { uint words[]; } result;
    layout(location=3) uniform uint addend;
    shared uint scratch[4];
    void main() {
        uint i = gl_LocalInvocationID.x;
        scratch[i] = addend + i * 3u;
        barrier();
        if (i < uint(result.words.length())) result.words[i] = scratch[3u-i];
    }";
pub const GL_VERTEX: &str = "#version 330 core
    layout(location=2) in vec2 position;
    out vec2 uv;
    void main() { uv = position; gl_Position = vec4(position, -0.5, 1.0); }";
pub const GL_FRAGMENT: &str = "#version 430 core
    in vec2 uv;
    layout(binding=2) uniform sampler2D image;
    out vec4 rgba;
    void main() { rgba = texture(image, uv); }";
pub const MSL: &str = "#include <metal_stdlib>
    using namespace metal;
    kernel void increment(device uint *x [[buffer(0)]]) { ++x[0]; }
    fragment float4 yellow() { return float4(1,1,0,1); }";

pub fn words(code: &[u32]) -> Vec<u8> {
    code.iter().flat_map(|w| w.to_le_bytes()).collect()
}

pub fn sm5() -> Vec<u8> {
    // cs_5_0, dcl_thread_group 4,8,1, ret.
    let code = words(&[0x50050, 7, 0x0400009b, 4, 8, 1, 0x0100003e]);
    let sig = words(&[0, 8]);
    build_container(&[(*b"ISGN", &sig), (*b"OSGN", &sig), (*b"SHEX", &code)])
}

pub fn sm1() -> Vec<u8> {
    // ps_1_1, tex t0, mul_x2_sat r0,t0,c2, end.
    words(&[
        0xffff0101, 66, 0xb00f0000, 5, 0x811f0000, 0xb0e40000, 0xa0e40002, 0xffff,
    ])
}
