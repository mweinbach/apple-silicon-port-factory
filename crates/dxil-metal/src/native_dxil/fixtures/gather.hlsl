// dxc -T cs_6_6 -E Color -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo gather.dxil gather.hlsl
// dxc -T cs_6_6 -E Depth -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo gather_depth.dxil gather.hlsl
// dxc -T cs_6_5 -E Integer -D INTEGER -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo gather_int.dxil gather.hlsl
// dxc -T cs_6_7 -E Raw -D RAW -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo gather_raw.dxil gather.hlsl
// dxc -T cs_6_6 -E Loads -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo gather_loads.dxil gather.hlsl
struct Probe {
    float2 uv;
    float layer;
    float reference;
    int2 offset;
};
StructuredBuffer<Probe> probes : register(t2);
SamplerState ordinary : register(s0);
RWStructuredBuffer<uint4> results : register(u0);

#ifdef RAW
// Negative fixture. Packed raw data requires different format and view checks.
Texture2D<uint> image : register(t0);

[numthreads(8, 1, 1)]
void Raw(uint i : SV_DispatchThreadID) {
    Probe p = probes[i];
    results[i] = image.GatherRaw(ordinary, p.uv, p.offset);
}
#elif defined(INTEGER)
Texture2D<int4> image : register(t0);
Texture2DArray<uint4> layers : register(t1);

[numthreads(8, 1, 1)]
void Integer(uint i : SV_DispatchThreadID) {
    Probe p = probes[i];
    results[2*i] = asuint(image.GatherRed(ordinary, p.uv, p.offset));
    results[2*i+1] = layers.GatherAlpha(ordinary, float3(p.uv, p.layer), p.offset);
}
#else
Texture2D<float4> image : register(t0);
Texture2DArray<float4> layers : register(t1);
SamplerComparisonState compareDepth : register(s1);

[numthreads(8, 1, 1)]
void Color(uint i : SV_DispatchThreadID) {
    Probe p = probes[i];
    float3 uvw = float3(p.uv, p.layer);
    results[5*i] = asuint(image.GatherRed(ordinary, p.uv, p.offset));
    results[5*i+1] = asuint(layers.GatherGreen(ordinary, uvw, int2(8, 9)));
    results[5*i+2] = asuint(layers.GatherBlue(ordinary, uvw, p.offset));
    results[5*i+3] = asuint(image.GatherAlpha(ordinary, p.uv,
        int2(-7, 11), p.offset, int2(0, -1), int2(9, 8)));
    results[5*i+4] = asuint(image.GatherRed(ordinary, p.uv, int2(-32, 31)));
}

[numthreads(8, 1, 1)]
void Depth(uint i : SV_DispatchThreadID) {
    Probe p = probes[i];
    results[3*i] = asuint(image.GatherCmpRed(compareDepth, p.uv, p.reference, p.offset));
    results[3*i+1] = asuint(layers.GatherCmpRed(compareDepth, float3(p.uv, p.layer),
        p.reference, int2(9, -11)));
    results[3*i+2] = asuint(image.GatherRed(ordinary, p.uv, int2(8, 9)));
}

// Independent GPU reference for Color on the repeat/mirror test. The test
// uses dyadic UVs whose scaled coordinates are exact in float. This entry
// runs through Metal Shader Converter and contains no gather instructions.
int2 address(int2 size, int2 origin, int2 raw, uint tap) {
    int2 delta = asint(asuint(raw) << 26) >> 26;
    int2 t = origin + delta + int2(tap == 1 || tap == 2, tap < 2);
    // Add whole periods before taking the remainder. The finite test
    // coordinates and signed six-bit offsets fit within 64 periods.
    int2 a = (t + 64 * size) % int2(size.x, 2 * size.y);
    return int2(a.x, min(a.y, 2 * size.y - 1 - a.y));
}

[numthreads(8, 1, 1)]
void Loads(uint i : SV_DispatchThreadID) {
    Probe p = probes[i];
    uint w, h, slices;
    layers.GetDimensions(w, h, slices);
    int2 size = int2(w, h);
    int2 origin = int2(round((p.uv * size - 0.5) * 256)) >> 8;
    int z = clamp(int(round(p.layer)), 0, int(slices) - 1);
    uint4 r, g, b, a, edge;
    int2 offsets[4] = {int2(-7, 11), p.offset, int2(0, -1), int2(9, 8)};
    [unroll] for (uint tap = 0; tap < 4; ++tap) {
        int2 pos = address(size, origin, p.offset, tap);
        r[tap] = asuint(image.Load(int3(pos, 0)).r);
        g[tap] = asuint(layers.Load(int4(address(size, origin, int2(8, 9), tap), z, 0)).g);
        b[tap] = asuint(layers.Load(int4(pos, z, 0)).b);
        a[tap] = asuint(image.Load(int3(address(size, origin, offsets[tap], tap), 0)).a);
        edge[tap] = asuint(image.Load(int3(address(size, origin, int2(-32, 31), tap), 0)).r);
    }
    results[5*i] = r;
    results[5*i+1] = g;
    results[5*i+2] = b;
    results[5*i+3] = a;
    results[5*i+4] = edge;
}
#endif
