// dxc -T cs_6_5 -E Published -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo published.dxil published.hlsl
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);
groupshared uint minimum;
groupshared uint tile[64];

[numthreads(64, 1, 1)]
void Published(uint i : SV_GroupIndex, uint p : SV_DispatchThreadID)
{
    uint x = src.Load4(16 * p).x, y = i + 5;
    uint old;
    InterlockedExchange(minimum, ~0u, old);
    GroupMemoryBarrierWithGroupSync();
    InterlockedMin(minimum, x);
    GroupMemoryBarrierWithGroupSync();
    uint count = minimum & 3;
    [loop] for (uint k = 0; k < count; ++k) {
        [loop] for (uint j = 0; j < (i & 7); ++j) {
            switch ((x + j) & 3) {
                case 0: x += 73;
                case 1: x ^= y; break;
                case 2: x *= 5; continue;
                default: x ^= j + 3; break;
            }
            if (x & 16) break;
            uint t = x;
            x = y;
            y = t;
        }
        tile[i] = x + k;
        GroupMemoryBarrierWithGroupSync();
        x = tile[i ^ 63];
        GroupMemoryBarrierWithGroupSync();
    }
    dst.Store2(8 * p, uint2(x, y));
}
