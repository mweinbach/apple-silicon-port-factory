// dxc -T cs_6_6 -E Precision -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Vd -Fo unorm_precision.cs.dxil unorm_precision.hlsl
// Supply a and b on opposite sides of 1. The separately rounded product
// can be exactly 1 even when the fused multiply-add retains a residual.
cbuffer Inputs : register(b0) {
    float a, b, c, bias;
    float low, edge, scale, alpha;
}
RWTexture3D<unorm float4> outputImage : register(u0);

[numthreads(2, 1, 1)]
void Precision(uint3 id : SV_DispatchThreadID) {
    precise float split = a * b + c;
    float combined = mad(a, b, c);
    float blue;
    if (id.z == 0)
        blue = exp2(log2(low));
    else
        blue = dot(float3(low, alpha, c), float3(0.5, 0.5, -0.25));
    outputImage[id] = float4(split * scale + bias, combined * scale + bias,
                             id.x == 0 ? blue : edge, alpha);
}
