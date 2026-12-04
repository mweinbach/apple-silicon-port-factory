// Original SM 6.6 raster-order tests. Rebuild from this directory with DXC.
// dxc ordered.hlsl -T vs_6_6 -E Vertex -validator-version 1.6 -Qstrip_reflect -Qstrip_debug -Fo ordered.vs.dxil
// for i in Late Early Depth Heap Words Pairs; do
//   dxc ordered.hlsl -T ps_6_6 -E "$i" -validator-version 1.6 -Qstrip_reflect -Qstrip_debug -Fo "ordered_$i.ps.dxil"
// done

struct Varyings {
    float4 position : SV_Position;
    nointerpolation uint serial : SERIAL;
};

Varyings Vertex(uint v : SV_VertexID) {
    Varyings o;
    o.serial = v / 3;
    uint k = v % 3;
    o.position = float4(k == 1 ? 3 : -1, k == 2 ? 3 : -1, (o.serial & 1) ? 0.75 : 0.25, 1);
    return o;
}

RasterizerOrderedTexture2D<uint4> bins[2] : register(u3);
RasterizerOrderedTexture2D<float4> sums : register(u5);

void accumulate(Varyings i) {
    uint2 p = uint2(i.position.xy);
    uint n = i.serial + 1;
    if (((p.y + n) & 7) == 0) discard;
    RasterizerOrderedTexture2D<uint4> bin = bins[NonUniformResourceIndex((p.x + n) & 1)];
    uint2 old = bin[p].xy;
    float2 pair = sums[p].xy;
    // A constant store and a nonuniform read can name the same entry.
    uint4 update = uint2(old.x * 101u + n + uint(pair.y), old.y + 1).xyxy;
    if ((p.x + n) & 1) bins[1][p] = update;
    else bins[0][p] = update;
    if (((p.x ^ n) & 3) == 0) discard;
    sums[p] = (pair + float2(n, (old.x & 15) + 1)).xyxy;
}

// Both side effects matter on an invocation which fails a late depth test.
// An early depth failure suppresses the entire invocation.
void Late(Varyings i) { accumulate(i); }
[earlydepthstencil] void Early(Varyings i) { accumulate(i); }
float Depth(Varyings i) : SV_Depth {
    accumulate(i);
    return (i.serial & 1) ? 0.125 : 0.875;
}

cbuffer Args : register(b0) { uint index; uint width; };

// No declared UAVs. DXC can encode ordering only on the two annotations.
// The texture varies across lanes. Only one raw descriptor is reachable
// after the inline root word is bound, even though two are in the layout.
uint Heap(Varyings i) : SV_Target0 {
    uint2 p = uint2(i.position.xy);
    uint n = i.serial + 1;
    RasterizerOrderedTexture2D<int> tex =
        ResourceDescriptorHeap[NonUniformResourceIndex(5 + ((p.x ^ p.y ^ n) & 1))];
    RasterizerOrderedByteAddressBuffer log = ResourceDescriptorHeap[9 + (index & 1)];
    uint addr = (p.y * width + p.x) * 4;
    uint old = asuint(tex[p]);
    uint value = log.Load(addr) * 7u + n + old;
    log.Store(addr, value);
    tex[p] = asint(old * 17u ^ value);
    return value;
}

RasterizerOrderedByteAddressBuffer history : register(u0);
RasterizerOrderedStructuredBuffer<uint2> records[2] : register(u1);
RWByteAddressBuffer ordinary : register(u6);

void Words(Varyings i) {
    uint2 p = uint2(i.position.xy);
    uint n = i.serial + 1;
    // Overlap is defined by the rasterized pixel even when the buffers
    // use an unrelated addressing scheme.
    uint id = p.y * width + (width - 1 - p.x);
    RasterizerOrderedStructuredBuffer<uint2> rec = records[NonUniformResourceIndex((p.y + n) & 1)];
    uint2 old = rec[id];
    uint h = history.Load(4 * id) * 31u + n + old.x + p.x;
    rec[id] = uint2(h ^ old.x, old.y + 1);
    history.Store(4 * id, h);
    if (n == 1) ordinary.Store(4 * id, p.x + 2 * p.y + 1);
}

// These sums stay below 2048, so they are exact with both float and half storage.
RasterizerOrderedTexture2D<uint2> pairs[2] : register(u7);
RasterizerOrderedTexture2D<float2> weights : register(u9);
RasterizerOrderedTexture2D<float> visits : register(u10);
Texture2D<float> increment : register(t0);
SamplerState pointClamp : register(s0);

void Pairs(Varyings i) {
    uint2 p = uint2(i.position.xy);
    uint n = i.serial + 1;
    if (((p.y + n) & 7) == 0) discard;
    RasterizerOrderedTexture2D<uint2> bin = pairs[NonUniformResourceIndex((p.x + n) & 1)];
    uint2 old = bin[p];
    float2 pair = weights[p];
    bin[p] = uint2(old.x * 101u + n + uint(pair.y), old.y + 1);
    if (((p.x ^ n) & 3) == 0) discard;
    // Ordinary SRV and static sampler share the same typed root as the ROVs.
    weights[p] = pair + float2(increment.SampleLevel(pointClamp, 0.5, 0), (old.x & 3) + 1);
    visits[p] = visits[p] + 1;
}
