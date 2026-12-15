// dxc -T ps_6_5 -E widen -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -WX -Fo draw_half.dxil draw_half.hlsl
uint2 widen(nointerpolation uint packed : TEXCOORD0) : SV_Target {
    return uint2(asuint(f16tof32(packed)), asuint(f16tof32(packed >> 16)));
}
