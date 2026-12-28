// for s in ms vs ps; do dxc -T ${s}_6_6 -E $s -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.$s.dxil indexed_draw.hlsl; done
// dxc -T ps_6_6 -E tail -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.tail.dxil indexed_draw.hlsl
// for s in checked unstable; do dxc -T vs_6_6 -E $s -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.$s.dxil indexed_draw.hlsl; done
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

float4 tail(Vertex v) : SV_Target {
    uint odd = uint(v.position.x) & 1;
    if ((mode & 1) && odd)
        discard;
    // Scale just x. The covered pixel needs its horizontal neighbor's
    // actual coordinate to select mip one, even if that neighbor has
    // no output and no texture of its own.
    uint index = 25 + v.stream + odd;
    return tiles[NonUniformResourceIndex(index)].Sample(pointSampler, v.uv * float2(2, 1));
}

// dxc -T ps_6_6 -E repeated -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.repeated.dxil indexed_draw.hlsl
float4 repeated(Vertex v) : SV_Target {
    uint odd = uint(v.position.x) & 1;
    uint index = 24 + v.stream + bias + odd;
    Texture2D<float4> t = tiles[NonUniformResourceIndex(index)];
    uint w, h;
    t.GetDimensions(w, h);
    float l = t.Load(int3(0, 0, 0)).r;
    float r = t.Load(int3(1, 0, 0)).r;
    float dx = ddx_fine(l);
    // The new selection can point at a different resource, a null or a
    // missing view. The subsequent read must reselect the original handle.
    float other = tiles[NonUniformResourceIndex(index + mode)].Load(int3(0, 0, 0)).r;
    float again = t.Load(int3(side, 0, 0)).r;
    return float4(l, r, dx, w + other + again);
}

// dxc -T ps_6_6 -E filtered -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.filtered.dxil indexed_draw.hlsl
float4 filtered(Vertex v) : SV_Target {
    uint odd = uint(v.position.x) & 1;
    uint index = 24 + v.stream + bias + odd;
    Texture2D<float4> t = tiles[NonUniformResourceIndex(index)];
    float2 gx = float2(0.125, 0);
    float2 gy = float2(0, 0.125);
    return float4(t.SampleLevel(pointSampler, v.uv, 0).r,
                  t.SampleLevel(pointSampler, 1.0 - v.uv, 0).r,
                  t.SampleGrad(pointSampler, v.uv, gx, gy, int2(1, 0)).r,
                  t.SampleGrad(pointSampler, v.uv, gx, gy, int2(-1, 0)).r);
}

// dxc -T ps_6_6 -E gradients -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo indexed_draw.gradients.dxil indexed_draw.hlsl
float4 gradients(Vertex v) : SV_Target {
    uint odd = uint(v.position.x) & 1;
    uint index = 24 + v.stream + bias + odd;
    Texture2D<float4> t = tiles[NonUniformResourceIndex(index)];
    float2 gx = float2(0.125, 0);
    float2 gy = float2(0, 0.125);
    // With a two-texel view, moving half the width reproduces the
    // signed texel offsets used in the independent filtered entry.
    return float4(t.SampleGrad(pointSampler, v.uv, gx, gy).r,
                  t.SampleGrad(pointSampler, 1.0 - v.uv, -gx, -gy).r,
                  t.SampleGrad(pointSampler, v.uv + float2(0.5, 0), gx, gy).r,
                  t.SampleGrad(pointSampler, v.uv - float2(0.5, 0), gx, gy).r);
}

Vertex checked(uint i : SV_VertexID, uint instance : SV_InstanceID) {
    // Distinct vertices of a triangle can use distinct registers. Keep
    // the original vertex and instance offsets visible in the result.
    uint slot = jobs.Load(4 * (job + ((mode & 1) && i == 2)));
    uint stream = streams[NonUniformResourceIndex(slot)].Load(0);
    if ((mode & 4) && instance == 1)
        stream ^= streams[NonUniformResourceIndex(jobs.Load(4 * job + 4))].Load(0);
    Vertex v = vertex(i, stream);
    if (instance != 0 || (mode & 2))
        v.position.x = 3;
    return v;
}

Vertex unstable(uint i : SV_VertexID) {
    // A floating calculation chooses whether to perform a checked read.
    // The reporting entry cannot prove the same access trace.
    float x = asfloat(jobs.Load(4 * job));
    uint stream = 7;
    if (sin(x) > 0)
        stream = streams[jobs.Load(4 * job + 4)].Load(0);
    return vertex(i, stream);
}
