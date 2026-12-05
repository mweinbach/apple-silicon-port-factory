// for s in ms vs ps; do dxc -T ${s}_6_6 -E $s -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.$s.dxil indexed_draw.hlsl; done
cbuffer Draw : register(b0) { uint job, bias, mode, side; }
ByteAddressBuffer jobs : register(t0);
ByteAddressBuffer streams[] : register(t0, space2);
Texture2D<float4> tiles[] : register(t0, space1);
SamplerState pointSampler : register(s0);

struct Vertex {
    float4 position : SV_Position;
    nointerpolation uint stream : TEXCOORD0;
    float2 uv : TEXCOORD1;
};

Vertex vertex(uint i, uint stream) {
    // One oversized triangle. Two indirect commands can use independent
    // root words to cover just the left and right halves.
    float x = i == 1 ? 2 : 0;
    float y = i == 2 ? 2 : 0;
    Vertex v;
    v.position = float4(2 * x - 1, 2 * y - 1, 0.5, 1);
    v.stream = stream;
    v.uv = float2(x, y);
    return v;
}

[outputtopology("triangle")]
[numthreads(32, 1, 1)]
void ms(uint i : SV_GroupIndex, out vertices Vertex verts[3], out indices uint3 tris[1]) {
    SetMeshOutputCounts(3, 1);
    if (i < 3)
        verts[i] = vertex(i, streams[jobs.Load(4 * job)].Load(0));
    if (i == 0)
        tris[0] = uint3(0, 1, 2);
}

Vertex vs(uint i : SV_VertexID) {
    return vertex(i, jobs.Load(4 * job));
}

float4 ps(Vertex v) : SV_Target {
    uint x = uint(v.position.x);
    if ((side == 1 && x >= 2) || (side == 2 && x < 2))
        discard;
    if ((mode & 1) && (x & 1))
        discard;
    uint base = streams[NonUniformResourceIndex(v.stream)].Load(4) + bias;
    uint index = base + (x & 1);
    if (mode & 2) {
        if (x & 1) return float4(7, 8, 9, 10);
        // Direct interpolant gradients stay defined in this branch.
        return tiles[NonUniformResourceIndex(index)].Sample(pointSampler, v.uv);
    }
    float r = tiles[NonUniformResourceIndex(index)].Load(int3(0, 0, 0)).r;
    // The uncovered or discarded right neighbor still supplies r.
    float dx = ddx_fine(r);
    float sample = tiles[NonUniformResourceIndex(index)].Sample(pointSampler, v.uv).r;
    uint w, h;
    tiles[NonUniformResourceIndex(index)].GetDimensions(w, h);
    return float4(r, dx, sample, w + side);
}
