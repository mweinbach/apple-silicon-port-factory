// dxc -T cs_6_5 -E Equal -Qstrip_debug -Qstrip_reflect -Fo equal.dxil unsupported_waves.hlsl
// dxc -T cs_6_5 -E Match -Qstrip_debug -Qstrip_reflect -Fo match.dxil unsupported_waves.hlsl
// dxc -T vs_6_7 -E Vertex -Qstrip_debug -Qstrip_reflect -Fo vertex_wave.dxil unsupported_waves.hlsl
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);

[numthreads(32,1,1)]
void Equal(uint i : SV_GroupIndex) {
    dst.Store(i * 4, WaveActiveAllEqual(asfloat(src.Load(i * 4))));
}

[numthreads(32,1,1)]
void Match(uint i : SV_GroupIndex) {
    dst.Store4(i * 16, WaveMatch(asfloat(src.Load(i * 4))));
}

float4 Vertex() : SV_Position {
    return float4(WaveGetLaneIndex(), 0, 0, 1);
}
