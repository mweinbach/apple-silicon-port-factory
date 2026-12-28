// dxc -T cs_6_6 -E main -Fo binary64.dxil binary64.hlsl
RWByteAddressBuffer words : register(u0);

[numthreads(64, 1, 1)]
void main(uint lane : SV_DispatchThreadID)
{
    uint offset = 48 * lane;
    uint4 ab = words.Load4(offset);
    float f = asfloat(words.Load(offset + 16));
    precise double p = asdouble(ab.x, ab.y) * asdouble(ab.z, ab.w);
    uint2 product, widened;
    asuint(p, product.x, product.y);
    asuint((double)f, widened.x, widened.y);
    // Halfway between adjacent floats. The second factor can push the
    // product just over the midpoint even though it rounds to float 1.
    double x = (lane & 1) ? 1.000000059604644775390625L : -1.000000059604644775390625L;
    double y = (lane & 2) ? 1.0000000000000002220446049250313080847263336181640625L : 1.0L;
    words.Store4(offset + 20, uint4(product, asuint((float)p), asuint((float)(x * y))));
    words.Store2(offset + 36, widened);
}
