// dxc -T cs_6_6 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo octahedron.dxil octahedron.hlsl
// dxc -T cs_6_6 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Gis -Fo octahedron.precise.dxil octahedron.hlsl
ByteAddressBuffer input : register(t0);
RWByteAddressBuffer output : register(u0);

[numthreads(32, 1, 1)]
void main(uint id : SV_DispatchThreadID) {
    uint packed = input.Load(4 * id);
    float x = float(packed & 2047u) * (2.0f / 2047.0f) - 1.0f;
    float y = float((packed >> 11) & 4095u) * (2.0f / 4095.0f) - 1.0f;
    float z = 1.0f - abs(x) - abs(y);
    float2 p = float2(x, y);
    [branch] if (z < 0.0f) {
        float2 s = float2(x < 0.0f ? -1.0f : 1.0f, y < 0.0f ? -1.0f : 1.0f);
        p = s * (1.0f - abs(p.yx));
    }
    output.Store4(16 * id, asuint(float4(p, z, min(x, y))));
}
