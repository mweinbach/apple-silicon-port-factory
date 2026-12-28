// dxc -T ps_6_5 -E widen -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -WX -Fo quiet_pair.dxil quiet_pair.hlsl
uint2 widen(nointerpolation uint packed : TEXCOORD0) : SV_Target {
    float lo = f16tof32(packed & 65535u);
    float hi = f16tof32(packed >> 16);
    return asuint(max(float2(lo, hi) * 1.5f + 0.25f, 0.0f));
}
