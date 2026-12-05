// dxc -T cs_6_6 -E main -Fo min_float.dxil min_float.hlsl
// dxc -T cs_6_6 -E main -enable-16bit-types -D NATIVE_HALF -Fo native_half.dxil min_float.hlsl
#if defined(NATIVE_HALF)
typedef float16_t Small;
#else
typedef min16float Small;
#endif

RWByteAddressBuffer words : register(u0);
groupshared Small exchange[2][64];
static const Small bias[4] = { -0.5, 0.25, 1.5, 0.125 };

[numthreads(64, 1, 1)]
void main(uint id : SV_DispatchThreadID, uint lane : SV_GroupIndex)
{
    uint offset = 16 * id;
    Small x = (Small)asfloat(words.Load(offset));
    Small values[4] = { x + bias[lane & 3], x - (Small)0.25, x * (Small)0.5, x };
    Small carry = x;
    [loop] for (uint i = 0; i < 2; ++i) {
        exchange[i][lane] = carry + values[(lane + i) & 3];
        carry = values[(lane + i + 2) & 3] * (Small)0.25;
    }
    GroupMemoryBarrierWithGroupSync();
    Small left = exchange[0][lane ^ 32];
    Small right = exchange[1][63 - lane];
    Small chosen = left < (Small)7.0 ? x : carry;
    words.Store3(offset + 4, uint3(asuint((float)left), asuint((float)right), asuint((float)chosen)));
}
