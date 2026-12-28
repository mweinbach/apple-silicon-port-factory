// dxc -T cs_6_5 -E Guard -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo guard.dxil guard.hlsl
StructuredBuffer<uint> src : register(t0);
RWStructuredBuffer<uint> dst : register(u0);

[numthreads(8, 1, 1)]
void Guard(uint lane : SV_DispatchThreadID)
{
    uint key = src[lane];
    uint x, active = 0;
    if (key != 0) {
        x = src[key];
        active = 1;
    }
    dst[2 * lane] = active;
    if (key != 0 && (lane & 1))
        dst[2 * lane + 1] = x * x;
}
