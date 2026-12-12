// dxc -T cs_6_5 -E PrefixLoop -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo prefix_loop.dxil prefix_loop.hlsl
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);

// One full SIMD group. The second ballot and prefix sum deliberately
// observe a smaller mask. Neither loop trip count nor lane order is fixed.
[numthreads(32, 1, 1)]
void PrefixLoop(uint i : SV_GroupIndex)
{
    uint base = WaveGetLaneIndex() * 32;
    uint x = src.Load(i * 4);
    dst.Store2(base, uint2(x, WaveActiveBallot(true).x));
    if ((x & 32) != 0) return;
    uint active = WaveActiveBallot(true).x;
    uint prefix = WavePrefixSum(x);
    dst.Store2(base + 8, uint2(active, prefix));
    uint value = x ^ prefix;
    [loop] for (uint j = 0; j < (x & 15); ++j) {
        [branch] switch ((x + j) % 5) {
        case 0: value *= 37; break;
        case 1: value ^= j; break;
        case 2: value += x; break;
        case 3: value >>= 2; break;
        default: value -= 7; break;
        }
    }
    dst.Store(base + 16, value);
}
