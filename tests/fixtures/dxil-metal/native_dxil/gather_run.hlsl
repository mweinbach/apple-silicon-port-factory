// dxc -T cs_6_6 -E Run -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo gather_run.dxil gather_run.hlsl
struct Probe {
    float2 uv;
    float layer;
    float reference;
    int2 offset;
};
Texture2D<float4> image : register(t0);
StructuredBuffer<Probe> probes : register(t2);
SamplerState ordinary : register(s0);
RWStructuredBuffer<uint4> results : register(u0);

[numthreads(8, 1, 1)]
void Run(uint i : SV_DispatchThreadID) {
    Probe p = probes[i];
    float4 r = image.GatherRed(ordinary, p.uv, p.offset);
    float4 g = image.GatherGreen(ordinary, p.uv, int2(-32, 31));
    float4 b = image.GatherBlue(ordinary, p.uv, p.offset);
    float4 a = image.GatherAlpha(ordinary, p.uv, int2(-32, 31));
    results[4*i] = asuint(r);
    results[4*i+1] = asuint(g);
    results[4*i+2] = asuint(b);
    results[4*i+3] = asuint(a);
}
