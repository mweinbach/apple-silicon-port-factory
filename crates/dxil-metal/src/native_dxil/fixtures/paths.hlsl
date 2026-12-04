// dxc -T cs_6_5 -E Paths -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo paths.dxil paths.hlsl
StructuredBuffer<uint> src : register(t0);
RWStructuredBuffer<uint> dst : register(u0);

[numthreads(8, 1, 1)]
void Paths(uint lane : SV_DispatchThreadID)
{
    uint x = src[lane];
    [loop] for (uint i = 0; i < (lane & 7); ++i) {
        [loop] for (uint j = 0; j < (x & 7); ++j) {
            switch ((x >> 8) & 3) {
                case 0: x = x * 13 + i; break;
                case 1: x = x ^ (j * 0x8888 + 75); break;
                case 2: x = x * 29 - j; continue;
                default: dst[lane] = x ^ 0x5afed029; return;
            }
            if ((x & 64) != 0) break;
        }
        if ((x & 16) != 0) break;
        x = (x << 3) ^ i;
    }
    dst[lane] = x;
}
