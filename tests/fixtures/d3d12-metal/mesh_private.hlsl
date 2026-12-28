// dxc -T as_6_6 -E privateObject -Fo mesh_private.as.dxil mesh_private.hlsl
// Same byte layout as the two tiles and mask in mesh_grid.hlsl. Deliberately
// use different names and nesting on opposite sides of the payload ABI.
struct Record {
    uint first;
    float gain0;
    uint second;
    float gain1;
    uint mask;
};
cbuffer Constants : register(b0) { uint hide; uint base; };

[RootSignature("RootConstants(num32BitConstants=4, b0)")]
[numthreads(8, 4, 1)]
void privateObject(uint lane : SV_GroupIndex, uint3 parent : SV_GroupID)
{
    Record p;
    p.first = parent.x ^ (lane & 1);
    p.gain0 = float(base + lane) / 255.0;
    p.second = 2 + (parent.x ^ ((lane >> 1) & 1));
    p.gain1 = float(base + 16 + lane) / 255.0;
    p.mask = hide ^ lane;
    // Thread zero supplies all five private words and all grid dimensions.
    DispatchMesh(lane == 0 ? 1 : 0, 2, 1, p);
}
