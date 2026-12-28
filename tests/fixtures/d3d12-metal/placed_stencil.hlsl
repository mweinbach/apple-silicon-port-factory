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

// dxc -T ps_6_6 -E read_depth -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo placed_stencil.read.ps.dxil placed_stencil.hlsl
Texture2D<float4> depth : register(t1);
float4 read_depth(float4 position : SV_Position) : SV_Target
{
    return float4(depth.Load(int3(int(position.x), 0, 0)).x, 3, 5, 7);
}
