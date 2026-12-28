// dxc -T cs_6_5 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo gather_switch.dxil gather_switch.hlsl
Texture2D<float4> a : register(t0);
Texture2D<float4> b : register(t1);
Texture2D<float4> c : register(t2);
SamplerState ordinary : register(s0);
RWStructuredBuffer<uint4> results : register(u0);

#define READ(t) \
    r = t.GatherRed(ordinary, uv); \
    g = t.GatherGreen(ordinary, uv, int2(-1, 1)); \
    blue = t.GatherBlue(ordinary, uv)

[numthreads(8, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    float2 uv = float2(id.x, 2) * 0.125f;
    float4 r = 10, g = 20, blue = 30;
    switch (id.z) {
        case 0: READ(a); break;
        case 1: READ(b); break;
        case 2: READ(c); break;
    }
    uint at = (id.z * 8 + id.x) * 3;
    results[at] = asuint(r.wzyx);
    results[at + 1] = asuint(g);
    results[at + 2] = asuint(blue);
}
