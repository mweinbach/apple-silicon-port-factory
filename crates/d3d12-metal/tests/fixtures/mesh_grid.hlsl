// Original linkage tests. See NATIVE_MESH_SHADERS.md for DXC commands.
#define RS "RootConstants(num32BitConstants=4, b0)"
cbuffer Constants : register(b0) { uint hide; uint base; };

struct Tile { uint quadrant; float gain; };
struct Payload { Tile tiles[2]; uint mask; };
groupshared Payload data;

[RootSignature(RS)]
[numthreads(1, 1, 2)]
void scatter(uint3 parent : SV_GroupID, uint3 local : SV_GroupThreadID)
{
    uint row = local.z;
    data.tiles[row].quadrant = parent.x + 2 * row;
    data.tiles[row].gain = float(base + row * 16) / 255.0;
    if (row == 1) data.mask = hide;
    // DispatchMesh itself synchronizes both writers.
    DispatchMesh(1, 2, 1, data);
}

// Legal D3D input. A value from the root can exceed Metal's child grid limit.
[RootSignature(RS)]
[numthreads(1, 1, 1)]
void unbounded()
{
    data.tiles[0].quadrant = 0;
    data.tiles[1].quadrant = 1;
    data.tiles[0].gain = data.tiles[1].gain = 1;
    data.mask = 0;
    DispatchMesh(base & 2047, 1, 1, data);
}

struct V {
    float4 pos : SV_Position;
    noperspective float2 uv : TEXCOORD2;
    float persp : TEXCOORD5;
};
struct P {
    nointerpolation uint tile : INDEX1;
    nointerpolation int bias : BIAS;
    bool skip : SV_CullPrimitive;
};

[RootSignature(RS)]
[outputtopology("triangle")]
[numthreads(2, 1, 2)]
void gather(uint lane : SV_GroupIndex, uint3 child : SV_GroupID, in payload Payload payload,
            out vertices V v[4], out indices uint3 tri[2], out primitives P prim[2])
{
    Tile t = payload.tiles[child.y];
    SetMeshOutputCounts(4, 2);
    uint j = lane ^ 3;
    float2 uv = float2(j & 1, j >> 1);
    float2 origin = float2((t.quadrant & 1) - 1.0, -float(t.quadrant >> 1));
    float w = 1.0 + uv.x;
    v[j].pos.xy = (origin + uv) * w;
    // A different invocation supplies z,w for this same vertex.
    v[lane].pos.zw = float2(0.5, 1.0 + float(lane & 1));
    v[j].uv = uv;
    v[j].persp = uv.x;
    if (lane < 2) {
        uint p = 1 - lane;
        tri[p] = p == 0 ? uint3(0, 1, 2) : uint3(1, 3, 2);
        prim[lane].tile = t.quadrant * 32 + uint(t.gain * 255.0 + 0.5);
        prim[p].bias = -int(p) * 11;
        prim[p].skip = (payload.mask & (1u << t.quadrant)) != 0;
    }
}

[RootSignature(RS)]
float4 shade(nointerpolation int b : bias, float s : TexCoord5,
             nointerpolation uint q : index1, noperspective float2 uv : texcoord2) : SV_Target
{
    return float4(uv.x, 1.0 - uv.y, s, float(int(q) - b) / 255.0);
}

struct LineVertex {
    float4 pos : SV_Position;
    noperspective float2 dataRows[2] : TEXCOORD3;
};

[RootSignature(RS)]
[outputtopology("line")]
[numthreads(2, 1, 1)]
void lines(uint lane : SV_GroupIndex, uint3 group : SV_GroupID,
           out vertices LineVertex v[2], out indices uint2 segment[1])
{
    if (group.x >= base) return;
    SetMeshOutputCounts(2, 1);
    float y = 1.0 - (float(group.x) + 0.5) / 32.0;
    v[lane].pos = float4(lane == 0 ? -1.0 : 1.0, y, 0.5, 1.0);
    float2 pair = lane == 0 ? float2(1.0, 0.0) : float2(float(hide) / 255.0, 1.0);
    v[0].dataRows[lane] = pair;
    v[1].dataRows[lane] = pair;
    if (lane == 0) segment[0] = uint2(0, 1);
}

[RootSignature(RS)]
float4 lineColor(LineVertex v) : SV_Target
{
    return float4(v.dataRows[0], v.dataRows[1]);
}
