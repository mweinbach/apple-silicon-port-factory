// dxc -T ps_6_6 -E rows -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.rows.dxil indexed_draw.rows.hlsl
cbuffer Draw : register(b0) {
    uint4 control;
    float4 palette[16];
    uint2 tail;
}
Texture2D<float4> tiles[] : register(t0, space1);
struct Vertex {
    float4 position : SV_Position;
    nointerpolation uint stream : TEXCOORD0;
    float2 uv : TEXCOORD1;
};

// Sparse lanes, the end of the first 256 bytes and a dynamic index.
// Leave the final pair of words to the individual bounds checks.
float4 rows(Vertex v) : SV_Target {
    uint x = uint(v.position.x);
    float r = tiles[NonUniformResourceIndex(v.stream + (x & 3))].Load(int3(0,0,0)).x;
    return float4(palette[1].x + palette[1].w, palette[14].y - palette[14].z,
                  palette[15].x + palette[15].z + palette[(x + control.y) & 15].w + float(tail.x),
                  r + float(tail.y));
}
