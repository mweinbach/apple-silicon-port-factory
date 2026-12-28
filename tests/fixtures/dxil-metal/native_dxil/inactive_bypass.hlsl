// dxc -T cs_6_5 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo inactive_bypass.dxil inactive_bypass.hlsl
// For unsigned DXC builds apply dxil_metal::dxbc::sign_container to the output.
cbuffer Params : register(b2) {
    uint first;
    uint end;
    uint base;
    uint unused0;
    uint unused1;
    uint count;
};
Texture2DArray<uint> lookup : register(t5);
StructuredBuffer<uint2> terms : register(t6);
RWByteAddressBuffer output : register(u0);

[numthreads(2, 1, 1)]
void main(uint i : SV_DispatchThreadID) {
    if (i >= end) return;
    if (i < first) {
        output.Store(4 * i, 77 + i);
        return;
    }
    uint value = base + i;
    [loop]
    for (uint j = 0; j < count; ++j)
        value += lookup.Load(int4(0, 0, 1, 0)) + terms[j].y;
    output.Store(4 * i, value);
}
