// Each invocation owns two words of four components each. Preserve the
// rejected records and every visited bit, including repeated visits.
RWStructuredBuffer<uint4> records : register(u0);

[numthreads(8, 1, 1)]
void Bounds(uint3 tid : SV_DispatchThreadID) {
    uint i = tid.x * 2u;
    uint4 input = records[i];
    float3 x = asfloat(input.xyz);
    uint3 size = records[i + 1].xyz;
    bool inside = false;
    [branch]
    if (all(x >= 0.0f)) {
        inside = all(x < float3(size));
    }
    records[i + 1].w = inside ? 1u : 0u;
    [branch]
    if (inside) {
        float3 cell = floor(x);
        uint3 index = uint3(cell);
        float3 subcell = x - cell;
        uint mask = 0u;
        [loop]
        for (uint n = 0; n < (input.w & 15u); ++n) {
            float3 p = subcell * 3.0f;
            float3 child = floor(p);
            subcell = p - child;
            uint3 digit = uint3(child);
            uint bit = (digit.x + 3u * digit.y + 9u * digit.z) & 31u;
            mask |= 1u << bit;
        }
        records[i] = uint4(index, mask);
        records[i + 1] = uint4(asuint(subcell), input.w);
    }
}
