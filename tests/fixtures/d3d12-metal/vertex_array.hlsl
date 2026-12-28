// dxc -T vs_6_6 -E vs -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo vertex_array.vs.dxil vertex_array.hlsl
// Repeat for ps_6_6, entry ps. Sign unsigned output with dxil_metal::dxbc::sign_container.
Texture2DArray<float4> image : register(t7);
SamplerState linearClamp : register(s0);
cbuffer Params : register(b0) { int layer; uint mip; float z; }

struct Result {
    float4 position : SV_Position;
    nointerpolation uint4 a : TEXCOORD0;
    nointerpolation uint4 b : TEXCOORD1;
    nointerpolation uint4 texel : TEXCOORD2;
    nointerpolation uint4 dims : TEXCOORD3;
};

Result vs(uint i : SV_VertexID) {
    Result r;
    r.position = float4(i == 1 ? 3 : -1, i == 2 ? 3 : -1, 0.5, 1);
    // Average two neighboring texels. Only the array coordinate changes.
    float2 uv = float2(0.5, 0.25);
    r.a = uint4(round(255 * image.SampleLevel(linearClamp, float3(uv, z), 0)));
    r.b = uint4(round(255 * image.SampleLevel(linearClamp, float3(uv, z + 0.5), 0)));
    r.texel = uint4(round(255 * image.Load(int4(1, 0, layer, mip))));
    image.GetDimensions(0, r.dims.x, r.dims.y, r.dims.z, r.dims.w);
    return r;
}

uint4 ps(Result r) : SV_Target {
    switch (uint(r.position.x)) {
        case 0: return r.a;
        case 1: return r.b;
        case 2: return r.texel;
        default: return r.dims;
    }
}
