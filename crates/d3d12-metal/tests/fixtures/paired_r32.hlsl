// For each entry (pair, indexed), run
// dxc -T ps_6_6 -E ENTRY -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo paired_r32.ENTRY.dxil paired_r32.hlsl
// Sign unsigned output with dxil_metal::dxbc::sign_container.
// Uses the full-screen vertex shader from single_slice.hlsl.
Texture2D<uint> words : register(t3);
Texture2D<float4> values : register(t6);
SamplerState linearClamp : register(s0);

struct Result {
    float red : SV_Target0;
    uint4 observed : SV_Target1;
};

Result pair(float4 p : SV_Position) {
    // Halfway between two neighboring centers, including the right edge.
    float4 v = values.Sample(linearClamp, (p.xy + float2(0.5, 0)) / float2(4, 2));
    Result r;
    r.red = v.r;
    r.observed = uint4(words.Load(int3(p.xy, 0)), asuint(v.gba));
    return r;
}

Texture2DArray<uint> layers : register(t8);
ByteAddressBuffer streams[4] : register(t9);

Result indexed(float4 p : SV_Position) {
    Result r = pair(p);
    uint index = layers.Load(int4(p.xy, 0, 0));
    r.observed.y = streams[index].Load(0);
    return r;
}
