// dxc -T cs_6_5 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo extrema.dxil extrema.hlsl
// Add -Gis and change the output to extrema.precise.dxil for the precise control.
ByteAddressBuffer args : register(t0);
RWByteAddressBuffer result : register(u0);

[numthreads(1, 1, 1)]
void main(uint lane : SV_DispatchThreadID) {
    uint at = lane * 64;
    float lo = asfloat(args.Load(at));
    float hi = lo;
    uint stop = 1 + (lane & 7);
    uint i = 0;
    do {
        float x = asfloat(args.Load(at + 4 + 4 * i));
        lo = min(lo, x);
        hi = max(hi, x);
    } while (++i != stop);
    float a = hi, b = lo;
    i = 0;
    do {
        float y = asfloat(args.Load(at + 36 + 4 * i));
        bool skip = (lane & (8u << i)) != 0;
        a = min(a, skip ? a : y);
        b = max(b, skip ? b : y);
    } while (++i != 1 + (lane % 7));
    result.Store4(lane * 32, asuint(float4(lo, hi, a, b) + 1.0f));
    result.Store(lane * 32 + 16, uint(lo == hi) | (uint(a == b) << 1));
}
