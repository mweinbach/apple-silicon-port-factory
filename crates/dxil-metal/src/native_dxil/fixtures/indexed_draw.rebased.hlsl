// dxc -T ps_6_6 -E rebased -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.rebased.dxil indexed_draw.rebased.hlsl
cbuffer Draw : register(b0) { uint job, bias, mode, side; }
Texture2D<float4> tiles[] : register(t13, space1);

struct Vertex {
    float4 position : SV_Position;
    nointerpolation uint stream : TEXCOORD0;
    float2 uv : TEXCOORD1;
};

// t13 starts at table entry 14. Adjacent lanes can straddle a sparse
// directory page. A second, independently indexed read follows ddx.
float4 rebased(Vertex v) : SV_Target {
    uint odd = uint(v.position.x) & 1;
    uint index = v.stream + 11 + bias + odd;
    float first = tiles[NonUniformResourceIndex(index)].Load(int3(0, 0, 0)).r;
    float dx = ddx_fine(first);
    float second = tiles[NonUniformResourceIndex(index + mode)].Load(int3(1, 0, 0)).r;
    return float4(first, dx, second, float(odd));
}
