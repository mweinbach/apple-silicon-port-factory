// Build each DIM=2,3 and TYPE=uint,float,unorm variant with
// dxc -T cs_6_0 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect
//     -D DIM=$DIM -D PAIR_$TYPE -Fo packed_${TYPE}${DIM}.cs.dxil packed_pairs.hlsl
// For an unsigned DXC build, apply dxil_metal::dxbc::sign_container to the output.
// The two float declarations exercise both DXIL component tags for UNORM.
#if defined(PAIR_uint)
#define VALUE uint4
#define ELEMENT uint4
#elif defined(PAIR_float)
#define VALUE float4
#define ELEMENT float4
#elif defined(PAIR_unorm)
#define VALUE float4
#define ELEMENT unorm float4
#endif

#if DIM == 2
Texture2D<VALUE> guide : register(t0);
RWTexture2D<ELEMENT> target[2] : register(u0);
RWTexture2D<ELEMENT> source : register(u2);
#else
Texture3D<VALUE> guide : register(t0);
RWTexture3D<ELEMENT> target[2] : register(u0);
RWTexture3D<ELEMENT> source : register(u2);
#endif
RWByteAddressBuffer report : register(u3);

[numthreads(4, 2, 1)]
void main(uint3 tid : SV_DispatchThreadID) {
    uint i = tid.x + 4 * tid.y + 8 * tid.z;
#if DIM == 2
    uint w, h;
    target[1].GetDimensions(w, h);
    uint2 p = tid.xy, next = p + uint2(0, 1), outside = uint2(p.x, h);
    VALUE bias = guide.Load(int3(0, 0, 0));
#else
    uint w, h, d;
    target[1].GetDimensions(w, h, d);
    uint3 p = tid, next = p + uint3(0, 0, 1), outside = uint3(p.xy, d);
    VALUE bias = guide.Load(int4(0, 0, 0, 0));
#endif
    VALUE v = source[p], prior = target[1][p];
    // Leave the first row or plane intact and discard the last shifted store.
#if defined(PAIR_uint)
    target[0][next] = uint4(v.g, prior.r ^ bias.r, 37, 42);
    target[1][p] = uint4((i & 1) ? 0x80010001u : v.r + 1, prior.g ^ v.g, 37, 42);
#else
    target[0][next] = float4(v.g, prior.r + bias.r, 37, 42);
    target[1][p] = float4((i & 1) ? -1 : 0.25, prior.g, 37, 42);
#endif
    report.Store4(48 * i, asuint(v));
    report.Store4(48 * i + 16, asuint(target[1][p]));
    report.Store4(48 * i + 32, asuint(target[1][outside]));
}
