// Build each entry (store, load) with
// dxc -T cs_6_6 -E $entry -validator-version 1.7 -Qstrip_debug -Qstrip_reflect
//     -Fo unorm_$entry.cs.dxil unorm_store.hlsl
// For unsigned DXC output use dxil_metal::dxbc::sign_container.
Texture2D<float4> inputImage : register(t0);
RWTexture2D<unorm float4> normalized : register(u1);
RWTexture2D<float4> floating : register(u2);

[numthreads(4, 2, 1)]
void store(uint3 tid : SV_DispatchThreadID) {
    float4 v = inputImage.Load(int3(tid.xy, 0));
    // Preserve column zero. The last column of threads writes past the edge.
    uint2 p = tid.xy + uint2(1, 0);
    normalized[p] = v;
    floating[p] = v;
}

[numthreads(4, 2, 1)]
void load(uint3 tid : SV_DispatchThreadID) {
    floating[tid.xy] = normalized[tid.xy];
}
