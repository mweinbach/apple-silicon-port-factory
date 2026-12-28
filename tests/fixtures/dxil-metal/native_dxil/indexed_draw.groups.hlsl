// dxc -T ps_6_6 -E groups -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.groups.dxil indexed_draw.groups.hlsl
// dxc -T ps_6_6 -E prefix -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.prefix.dxil indexed_draw.groups.hlsl
cbuffer Draw : register(b0) { uint job, bias, mode, side; }
Texture2D<float4> tiles[] : register(t0, space1);
struct Vertex {
    float4 position : SV_Position;
    nointerpolation uint stream : TEXCOORD0;
    float2 uv : TEXCOORD1;
};

float4 groups(Vertex v) : SV_Target {
    float dx = ddx_fine(v.uv.x);
    if (mode == 1) return dx;
    uint odd = uint(v.position.x) & 1;
    uint base = (v.stream - 7 + bias + odd) << 4;
    Texture2D<float4> a = tiles[NonUniformResourceIndex(base | 3)];
    Texture2D<float4> c = tiles[NonUniformResourceIndex(base | 4)];
    // Program order differs from bit order. Multiple holes in the same
    // page must report the first request, including the upper half.
    float red = a.Load(int3(0, 0, 0)).r;
    float green = tiles[NonUniformResourceIndex(base | 1)].Load(int3(0, 0, 0)).r;
    float blue = c.Load(int3(0, 0, 0)).r;
    float alpha = tiles[NonUniformResourceIndex(base | 2)].Load(int3(1, 0, 0)).r;
    if (mode == 2 && !odd) {
        red += a.Load(int3(1, 0, 0)).r;
        blue += c.Load(int3(1, 0, 0)).r;
    }
    return float4(red, green, blue, alpha);
}

float4 prefix(Vertex v) : SV_Target {
    uint base = (v.stream - 7 + bias + (uint(v.position.x) & 1)) << 4;
    float a = tiles[NonUniformResourceIndex(base | 3)].Load(int3(0, 0, 0)).r;
    float b = tiles[NonUniformResourceIndex(base | 1)].Load(int3(0, 0, 0)).r;
    float c = tiles[NonUniformResourceIndex(base | 4)].Load(int3(0, 0, 0)).r;
    return float4(a, b, c, ddx_fine((a + b) * c));
}
