// dxc -T ps_6_7 -E Pixel -Qstrip_debug -Qstrip_reflect -Fo pixel_waves.dxil fragment_waves.hlsl
// dxc -T ps_6_7 -E Include -Qstrip_debug -Qstrip_reflect -Fo include_helpers.dxil fragment_waves.hlsl
// dxc -T ps_6_7 -E Helper -Qstrip_debug -Qstrip_reflect -Fo helper.dxil fragment_waves.hlsl
struct Outputs {
    uint4 spatial : SV_Target0;
    uint4 members : SV_Target1;
    uint4 wave : SV_Target2;
    uint4 mask : SV_Target3;
};

Outputs Pixel(float4 position : SV_Position)
{
    uint2 p = (uint2)position.xy;
    uint id = p.x + 8 * p.y;
    if (p.x == 2 && (p.y & 1)) discard;

    bool helper = IsHelperLane();
    Outputs result;
    result.spatial = uint4(QuadReadAcrossX(id), QuadReadAcrossY(id),
                           QuadAny(helper), QuadAll(!helper));
    result.members = uint4(WaveGetLaneIndex(), WaveGetLaneCount(),
                           WaveReadLaneFirst(id), WaveIsFirstLane());
    result.wave = uint4(WaveActiveCountBits(true), WavePrefixCountBits(true),
                        WaveActiveSum(id), QuadReadAcrossX(WaveIsFirstLane()));
    result.mask = WaveActiveBallot(true);
    return result;
}

[WaveOpsIncludeHelperLanes]
uint Include() : SV_Target {
    return WaveActiveCountBits(IsHelperLane());
}

uint Helper() : SV_Target {
    return IsHelperLane();
}
