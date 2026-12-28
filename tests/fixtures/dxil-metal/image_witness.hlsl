// dxc -T cs_6_6 -E main -O3 -Qstrip_debug -Qstrip_reflect image_witness.hlsl -Fo image_witness.cs.dxil
Texture2D<float4> colors : register(t0);
Texture2D<float> mask : register(t1);
RWTexture2D<float4> partial : register(u0);
RWTexture2D<float> full : register(u1);
cbuffer Control : register(b0) {
    float4 limits;
    float4 scale;
};

[numthreads(4, 3, 1)]
void main(uint3 p : SV_DispatchThreadID) {
    if (limits.z != 0) {
        int2 xy = (int2)(float2(p.xy) / (scale.xy * float2(2, 4)));
        if (mask.Load(int3(xy, 0)) < limits.w * 0.75) {
            full[p.xy] = -1;
            return;
        }
    }
    partial[p.xy] = colors.Load(int3(p.xy, 0));
    full[p.xy] = 1;
}
