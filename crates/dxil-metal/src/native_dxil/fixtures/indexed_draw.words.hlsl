// dxc -T ps_6_6 -E words -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.words.dxil indexed_draw.words.hlsl
cbuffer Draw : register(b0) { uint job, bias, mode, side; }
ByteAddressBuffer data : register(t3, space2);
Texture2D<float4> tiles[] : register(t0, space1);
float4 words(float4 position : SV_Position, nointerpolation uint stream : TEXCOORD0) : SV_Target {
    uint x = uint(position.x);
    uint3 v = data.Load3(x * 8 + bias);
    float texel = tiles[NonUniformResourceIndex(stream + 24 + (x & 1))].Load(int3(0, 0, 0)).r;
    return float4(float3(v), texel);
}
