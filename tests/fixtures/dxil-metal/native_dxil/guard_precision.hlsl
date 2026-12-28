// dxc -T cs_6_6 -E Precision -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo guard_precision.dxil guard_precision.hlsl
// Independent selectors can take either missing edge. Always export both
// words of the binary64 product and the widened minimum-precision result.
StructuredBuffer<uint> src : register(t0);
RWStructuredBuffer<uint> dst : register(u0);

[numthreads(8, 1, 1)]
void Precision(uint lane : SV_DispatchThreadID) {
    uint selector = src[lane];
    double wide;
    switch (selector & 3) {
    case 0: wide = asdouble(src[8], src[9]); break;
    case 1: wide = asdouble(src[10], src[11]); break;
    case 2: wide = asdouble(src[12], src[13]); break;
    }
    min16float narrow;
    switch ((selector >> 2) & 3) {
    case 0: narrow = (min16float)asfloat(src[14]); break;
    case 1: narrow = (min16float)asfloat(src[15]); break;
    case 2: narrow = (min16float)asfloat(src[16]); break;
    }
    uint lo, hi;
    asuint(wide * 2.0L, lo, hi);
    dst[3 * lane] = lo;
    dst[3 * lane + 1] = hi;
    dst[3 * lane + 2] = asuint((float)(narrow * (min16float)0.5));
}
