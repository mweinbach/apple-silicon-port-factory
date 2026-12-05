// dxc -T cs_6_6 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo placed_stencil.cs.dxil placed_stencil.hlsl
Texture2D<uint4> plane : register(t0);
RWByteAddressBuffer output : register(u0);

[numthreads(8, 1, 1)]
void main(uint x : SV_DispatchThreadID)
{
    output.Store(4 + 4 * x, plane.Load(int3(x, 0, 0)).y);
}

// dxc -T ps_6_6 -E color -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo placed_stencil.ps.dxil placed_stencil.hlsl
float4 color() : SV_Target
{
    return float4(2, 3, 5, 7);
}
