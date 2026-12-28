// dxc -T cs_6_6 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo diamonds.dxil diamonds.hlsl
// dxc -T cs_6_6 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Gis -Fo diamonds.precise.dxil diamonds.hlsl
ByteAddressBuffer input : register(t0);
RWByteAddressBuffer output : register(u0);

float project(float x, float y, float z) {
    [branch] if (z > 1.0f) {
        z = saturate(2.0f - z);
    }
    float value;
    [branch] if (abs(x) < y) {
        float t = x + y;
        value = (t * t) / y;
    } else {
        value = saturate(z);
    }
    return saturate(value * z);
}

[numthreads(32, 1, 1)]
void main(uint id : SV_DispatchThreadID) {
    float4 p = asfloat(input.Load4(16 * id));
    float a = p.z;
    [branch] if (p.w > 0) {
        float v = project(p.x, p.y, p.z);
        a = v + p.w;
    }
    float b = project(p.x, p.y, p.z);
    output.Store2(8 * id, asuint(float2(a, b)));
}
