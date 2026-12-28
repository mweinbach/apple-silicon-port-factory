// Authored compute test. Dispatch one group. Preload eight reference words
// and initialize the output and the untouched lane to 0xcccccccc.
Texture2D<float4> image : register(t0);
ByteAddressBuffer depth : register(t1);
SamplerState filtering : register(s0);
RWByteAddressBuffer result : register(u0);
static const float horizontal[4] = {0.125f, 0.875f, 0.375f, 0.625f};
static const float vertical[4] = {0.625f, 0.125f, 0.875f, 0.375f};

[numthreads(8, 1, 1)]
void PrivateTables(uint id : SV_GroupIndex) {
    if (id == 7) return;
    float reference = asfloat(depth.Load(id * 4));
    uint index = 0;
    float score = 0.0f;
    float x = horizontal[0], y = vertical[0];
    [loop]
    for (;;) {
        float red = image.SampleLevel(filtering, float2(x, y), 0.0f).r;
        score += float(reference <= red);
        uint next = index + 1;
        if (next == 4) break;
        x = horizontal[next];
        y = vertical[next];
        index = next;
    }
    result.Store(id * 4, asuint(score));
}
