// dxc -T cs_6_0 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo shared_arguments.cs.dxil shared_arguments.hlsl
// For an unsigned DXC build, apply dxil_metal::dxbc::sign_container to the output.
RWByteAddressBuffer rawArgs : register(u0);
RWStructuredBuffer<uint> words : register(u1);
RWByteAddressBuffer result : register(u2);

[numthreads(1, 1, 1)]
void main(uint3 tid : SV_DispatchThreadID) {
    uint size = rawArgs.Load(80) * words[21] * words[22];
    result.Store(4 * tid.x, size + words[tid.x] + rawArgs.Load(124));
}
