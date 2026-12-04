// dxc -T ms_6_5 -E guarded -Fo mesh_guard.ms.dxil mesh_guard.hlsl
// The guarded fields are deliberately undefined when no vertex is exported.
#define RS "RootConstants(num32BitConstants=4, b0)"
cbuffer C : register(b0) { uint enabled; uint mask; uint value; uint alpha; }
struct V {float4 p : SV_Position; float4 color : COLOR0;};
[RootSignature(RS)]
[outputtopology("triangle")]
[numthreads(4, 1, 1)]
void guarded(uint i : SV_GroupIndex, uint gid : SV_GroupID, out vertices V v[4], out indices uint3 t[2]) {
    uint skip = gid >= enabled;
    uint red, green, blue;
    [branch] if (skip == 0) {
        red = (value + gid) & 255;
        skip = (mask & (1u << (gid & 31))) == 0;
    }
    [branch] if (skip == 0) {
        green = (red * 3 + 5) & 255;
        skip = green == alpha;
    }
    uint n = 0, m = 0;
    [branch] if (skip == 0) {
        blue = (green ^ red) & 255;
        n = 4;
        m = 2;
    }
    SetMeshOutputCounts(n, m);
    if (i < n) {
        v[i].p = float4((i & 1) ? 1 : -1, (i & 2) ? 1 : -1, 0.5, 1);
        v[i].color = float4(red, green, blue, 255) / 255.0;
    }
    if (i < m) t[i] = i ? uint3(1,3,2) : uint3(0,1,2);
}
