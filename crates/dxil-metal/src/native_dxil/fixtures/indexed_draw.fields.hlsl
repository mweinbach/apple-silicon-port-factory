// dxc -T ps_6_6 -E fields -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.fields.dxil indexed_draw.fields.hlsl
cbuffer Draw : register(b0) { uint job, bias, mode, side; }
struct Record {
    float prefix;
    float3 normal;
    float2 uv;
    uint flags;
};
StructuredBuffer<Record> records : register(t3, space2);
Texture2D<float4> tiles[] : register(t0, space1);

float4 fields(float4 position : SV_Position, nointerpolation uint stream : TEXCOORD0) : SV_Target {
    uint x = uint(position.x);
    Record row = records[x + bias];
    float red = tiles[NonUniformResourceIndex(24 + stream + (x & 1))].Load(int3(0, 0, 0)).r;
    return float4(row.normal.xy, row.uv.y, float(row.flags) + red);
}
