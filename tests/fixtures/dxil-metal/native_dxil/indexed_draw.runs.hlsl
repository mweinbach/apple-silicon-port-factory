// dxc -T ps_6_6 -E runs -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.runs.dxil indexed_draw.runs.hlsl
cbuffer Draw : register(b0) { uint job, bias, mode, side; }
Texture2D<float4> tiles[] : register(t0, space1);
struct Vertex {
    float4 position : SV_Position;
    nointerpolation uint stream : TEXCOORD0;
    float2 uv : TEXCOORD1;
};
float4 runs(Vertex v) : SV_Target {
    float dx = ddx_fine(v.uv.x);
    if (mode == 1) return dx;
    uint odd = uint(v.position.x) & 1;
    uint first = (v.stream - 7 + bias + odd) << 4;
    float a = tiles[NonUniformResourceIndex(first)].Load(int3(0, 0, 0)).r;
    float b = tiles[NonUniformResourceIndex(first | 3)].Load(int3(1, 0, 0)).r;
    // A hole on this arm is an error only for a lane that takes it.
    if (mode == 2 && !odd)
        b = tiles[NonUniformResourceIndex(first | 2)].Load(int3(0, 0, 0)).r;
    float c = tiles[NonUniformResourceIndex(first | 15)].Load(int3(0, 0, 0)).r;
    // A new base can refer to a different directory page.
    uint other = first + side;
    float d = tiles[NonUniformResourceIndex(other)].Load(int3(1, 0, 0)).r;
    return float4(a, b, c, d);
}
