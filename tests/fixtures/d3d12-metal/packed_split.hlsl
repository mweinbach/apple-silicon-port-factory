// dxc -T cs_6_0 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo packed_split.cs.dxil packed_split.hlsl
// For an unsigned DXC build, apply dxil_metal::dxbc::sign_container to the output.
// Separate UAV reads and stores still use Metal read_write in this stage.
Texture2D<float4> guide : register(t0);
RWTexture2D<float3> result : register(u0);
RWTexture2D<float4> previous : register(u1);
RWTexture2D<uint> tags : register(u3);

[numthreads(4, 2, 1)]
void main(uint3 tid : SV_DispatchThreadID) {
    uint2 p = tid.xy;
    uint tag = tags[p];
    float4 old = previous[p];
    float bias = guide.Load(int3(0, 0, 0)).r;
    // The last column is outside the destination view. Column zero is untouched.
    result[p + uint2(1, 0)] = float3(2 * old.g, bias + float(tag & 3), old.r);
    tags[p] = (tag & 0xffff0000) | asuint(old.a) >> 16;
}
