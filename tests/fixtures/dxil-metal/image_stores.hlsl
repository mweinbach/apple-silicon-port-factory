// for entry in update duplicate; do
//   dxc -T cs_6_6 -E "$entry" -O3 -Qstrip_debug -Qstrip_reflect image_stores.hlsl -Fo "image_stores_$entry.cs.dxil"
// done
Texture2D<float4> colors : register(t0);
Texture2D<float> weights : register(t1);
RWTexture2D<float4> nextColor : register(u0);
RWTexture2D<float> nextWeight : register(u1);

[numthreads(4, 3, 1)]
void update(uint3 p : SV_DispatchThreadID) {
    float w = weights.Load(int3(p.xy, 0));
    if (w < 0.5) {
        nextWeight[p.xy] = -1;
        return;
    }
    nextColor[p.xy] = colors.Load(int3(p.xy, 0));
    nextWeight[p.xy] = w;
}

[numthreads(4, 3, 1)]
void duplicate(uint3 p : SV_DispatchThreadID) {
    nextColor[p.xy] = colors.Load(int3(p.xy, 0));
    float w = weights.Load(int3(p.xy, 0));
    if (w < 0.5) nextColor[p.xy] = -1;
    nextWeight[p.xy] = w;
}
