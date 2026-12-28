// dxc -T cs_6_5 -E AfterLoop -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo after_loop.dxil after_loop.hlsl
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);

[numthreads(32, 1, 1)]
void AfterLoop(uint i : SV_GroupIndex)
{
    uint lane = WaveGetLaneIndex(), base = 32 * lane;
    uint x = src.Load(i * 4);
    dst.Store2(base, uint2(x, WaveActiveBallot(true).x));
    uint value = x;
    [loop] for (uint j = 0; j < (x & 15); ++j) {
        [branch] switch ((x + j) % 5) {
        case 0: value *= 37; break;
        case 1: value ^= j; break;
        case 2: value += x; break;
        case 3: value >>= 2; break;
        default: value -= 7; break;
        }
    }
    dst.Store(base + 8, value);
    if ((x & 16) != 0) return;
    dst.Store4(base + 12, uint4(WaveActiveBallot(true).x, WavePrefixCountBits(true),
                               WaveReadLaneFirst(value), WaveActiveSum(value)));
}
