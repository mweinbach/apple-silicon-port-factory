// dxc -T ps_6_6 -E unpack -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.unpack.dxil indexed_draw.unpack.hlsl
cbuffer Draw : register(b0) { uint job, bias, mode, side; }
struct Item {
    uint packed;
    uint gain;
    float offset;
    uint next;
    uint mask;
    float rate;
    uint spare;
};
StructuredBuffer<Item> records : register(t3, space2);
Texture2D<float4> tiles[] : register(t0, space1);

float4 unpack(float4 position : SV_Position, nointerpolation uint stream : TEXCOORD0) : SV_Target {
    uint x = uint(position.x), id = x + bias;
    uint packed = records[id].packed;
    float r = float(packed & 255), g = float((packed >> 8) & 255);
    float u = r * asfloat(records[id].gain) + records[id].offset;
    float v = g * records[id].rate;
    uint j = records[id].next;
    // The following lookup needs its own check even in the same block.
    float other = records[j].rate;
    float texel = tiles[NonUniformResourceIndex(24 + stream + (x & 1))].Load(int3(0, 0, 0)).r;
    return float4(u, v, other, texel);
}
