// dxc -T cs_6_6 -E main -O3 -Qstrip_debug -Qstrip_reflect dispatch_axis.hlsl -Fo dispatch_axis.cs.dxil
Texture2D<uint> baseImage : register(t0);
Texture2D<uint> gapImage : register(t1);
Texture2D<uint> highImage : register(t2);
Texture2D<uint> sharedImage : register(t3);
Texture2D<uint> middleImage : register(t4);
RWByteAddressBuffer result : register(u0);

[numthreads(2, 1, 2)]
void main(uint3 tid : SV_DispatchThreadID) {
    uint3 p = uint3(tid.x, 0, 0);
    uint value;
    switch (tid.z) {
        case 0: value = baseImage.Load(p); break;
        case 1: value = 11 + baseImage.Load(p); break;
        case 2: value = middleImage.Load(p); break;
        case 4: value = highImage.Load(p); break;
        case 5: value = sharedImage.Load(p); break;
        default: value = gapImage.Load(p); break;
    }
    // Even a dispatch that cannot take case 5 still needs this descriptor.
    uint width, height;
    sharedImage.GetDimensions(width, height);
    result.Store(4 * (tid.z * 2 + tid.x), value + width * 100 + height);
}
