// Compile each entry separately with DXC. For example,
// dxc -T cs_6_6 -E Carry -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo guard_carry.dxil guard_flow.hlsl
// The other entry/output pairs are Publish/guard_publish, Pick/guard_pick,
// Tint/guard_tint, OpenFlags/guard_open_flags and OpenSelector/guard_open_selector.
// The last two are rejection tests. Never dispatch them.
StructuredBuffer<uint> src : register(t0);
RWStructuredBuffer<uint> dst : register(u0);

[numthreads(8, 1, 1)]
void Carry(uint lane : SV_DispatchThreadID)
{
    uint x;
    uint sum = 13;
    [loop] for (uint i = 0; i < 4; ++i) {
        uint key = src[4 * lane + i];
        if (key != 0) x = src[key];
        dst[5 * lane + i] = key;
        if (key != 0) sum = sum * 31 + x;
    }
    dst[5 * lane + 4] = sum;
}

groupshared uint ready, payload;
[numthreads(64, 1, 1)]
void Publish(uint lane : SV_GroupThreadID, uint3 group : SV_GroupID)
{
    if (lane == 0) {
        uint key = src[group.x];
        uint x, valid = 0;
        if (key != 0) {
            x = src[key];
            valid = 1;
        }
        payload = x;
        ready = valid;
    }
    GroupMemoryBarrierWithGroupSync();
    if (ready != 0) dst[group.x * 64 + lane] = payload ^ lane;
}

[numthreads(8, 1, 1)]
void Pick(uint lane : SV_DispatchThreadID)
{
    uint x;
    switch (src[lane] & 3) {
    case 0: x = src[8]; break;
    case 1: x = src[9]; break;
    case 2: x = src[10]; break;
    case 3: x = src[11]; break;
    }
    dst[lane] = x;
}

[numthreads(8, 1, 1)]
void Tint(uint lane : SV_DispatchThreadID)
{
    uint flags = src[lane];
    float x;
    if ((flags & 1) == 0 || src[8 + lane] != 7)
        x = asfloat(src[16 + lane]);
    dst[2 * lane] = flags;
    float tint = saturate(dot(float2(x, 0.25), float2(0.5, 1)));
    dst[2 * lane + 1] = ((flags & 1) == 0) ? asuint(tint) : 19;
}

// Negative control only. A fourth run-time selector reaches an undefined
// output, so neither compiler mode may produce this kernel.
[numthreads(8, 1, 1)]
void OpenSelector(uint lane : SV_DispatchThreadID)
{
    float mode = asfloat(src[lane]);
    float x;
    if (mode == 0) x = asfloat(src[8]);
    else if (mode == 1) x = asfloat(src[9]);
    else if (mode == 2) x = asfloat(src[10]);
    dst[lane] = asuint(x * 0.5);
}

// Negative control only. Both bits can be set in the same word.
[numthreads(8, 1, 1)]
void OpenFlags(uint lane : SV_DispatchThreadID)
{
    uint flags = src[lane];
    float x;
    if ((flags & 1) != 0) {
        if ((flags & 2) == 0) x = asfloat(src[8 + lane]);
        dst[lane] = asuint(x * 0.5);
    }
}
