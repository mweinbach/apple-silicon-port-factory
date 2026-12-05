// dxc -T cs_6_5 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo independent.dxil independent.hlsl
// For unsigned DXC builds apply dxil_metal::dxbc::sign_container to the output.
cbuffer Params : register(b2) {
    uint first;
    uint end;
    uint base;
    uint count;
    float limit;
    float weight;
};
Texture2DArray<uint> lookup : register(t5);
StructuredBuffer<uint2> terms : register(t6);
RWByteAddressBuffer output : register(u0);

[numthreads(2, 1, 1)]
void main(uint i : SV_DispatchThreadID) {
    if (float(i) >= limit || i < first || i >= end)
        return;
    uint value = base + i;
    [loop]
    for (uint j = 0; j < count; ++j)
        value += terms[j].y;
    if (weight != 0.0f)
        value += lookup.Load(int4(0, 0, 0, 0));
    output.Store(4 * i, value);
}
