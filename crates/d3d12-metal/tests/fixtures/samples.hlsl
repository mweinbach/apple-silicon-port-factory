// Pair with linked.vs.dxil. Raster z=0.25 fails the test in both variants.
// Exported depth passes, and only samples 0 and 2 may contribute.
struct Pixel {
    float4 color : SV_Target0;
    uint mask : SV_Coverage;
#ifdef LESS
    float depth : SV_DepthLessEqual;
#else
    float depth : SV_DepthGreaterEqual;
#endif
};

Pixel PS(uint sampleIndex : SV_SampleIndex) {
    Pixel p;
    p.color = float4(1, sampleIndex, 0.5, 1);
    p.mask = 5;
#ifdef LESS
    p.depth = 0.125;
#else
    p.depth = 0.75;
#endif
    return p;
}
