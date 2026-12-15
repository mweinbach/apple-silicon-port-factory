// dxc -T ms_6_6 -E emit_tile -DLANES=4 -validator-version 1.7 -Qstrip_debug -Qstrip_reflect
struct Varying {
    float4 pos : SV_Position;
    float2 value : TEXCOORD0;
};
#ifdef LANES
[outputtopology("triangle")]
[numthreads(LANES,1,1)]
void emit_tile(uint lane : SV_GroupIndex, uint3 group : SV_GroupID,
               out vertices Varying verts[LANES], out indices uint3 tris[LANES/2]) {
    SetMeshOutputCounts(LANES, LANES/2);
    uint2 cell = uint2(group.x*(LANES/4) + (lane>>2),group.y);
    uint2 corner = uint2(lane & 1u,(lane >> 1) & 1u);
    float2 xy = float2(cell+corner)*(1.0f/128.0f)-1.0f;
    uint id = cell.x + cell.y * 256u;
    verts[lane].pos = float4(xy.x,-xy.y,0.5f,1.0f);
    verts[lane].value = float2(id,(id * 73u + 17u)&65535u);
    if (lane < LANES/2) {
        uint base = (lane>>1)*4u;
        tris[lane] = base + ((lane & 1u) ? uint3(1,3,2) : uint3(0,1,2));
    }
}
#endif
uint2 shade(Varying v) : SV_Target {
    return asuint(v.value);
}
