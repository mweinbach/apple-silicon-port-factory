// dxc -T cs_6_6 -E main -O3 -Qstrip_debug -Qstrip_reflect image_witness_many.hlsl -Fo image_witness_many.cs.dxil
Texture2D<float4> selector : register(t0);
Texture2D<float4> a : register(t1);
Texture2D<float4> b : register(t2);
RWTexture2D<float4> full : register(u0);
RWTexture2D<float4> first : register(u1);
RWTexture2D<float4> second : register(u2);

[numthreads(4, 3, 1)]
void main(uint3 p : SV_DispatchThreadID) {
    float4 choose = selector.Load(int3(0, 0, 0));
    full[p.xy] = choose;
    if (choose.y > 0.5)
        first[p.xy] = a.Load(int3(p.xy, 0));
    if (choose.z < -0.5)
        second[p.xy] = b.Load(int3(p.xy, 0));
}
