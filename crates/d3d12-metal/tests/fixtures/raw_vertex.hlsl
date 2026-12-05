// dxc -T vs_6_6 -E vs -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo raw_vertex.vs.dxil raw_vertex.hlsl
// Repeat for ps_6_6 and ps. Sign unsigned output with dxil_metal::dxbc::sign_container.
ByteAddressBuffer words : register(t3, space1);
Buffer<int2> pairs : register(t4, space1);
RWByteAddressBuffer marker : register(u0);
cbuffer Params : register(b0) { uint address, halfIndex, mask; }

struct V {
    float4 position : SV_Position;
    nointerpolation uint4 bits : TEXCOORD0;
    nointerpolation uint part : TEXCOORD1;
};

V vs(uint i : SV_VertexID) {
    V v;
    v.position = float4(i == 1 ? 3 : -1, i == 2 ? 3 : -1, 0.5, 1);
    v.bits = uint4(11, 22, 33, 44);
    v.part = 0x12345678;
    if (mask & 1) v.bits = words.Load4(address);
    if (mask & 2) {
        uint word = words.Load((halfIndex >> 1) * 4);
        v.part = (word >> ((halfIndex & 1) * 16)) & 65535;
    }
    return v;
}

uint4 ps(V v) : SV_Target {
    if (v.position.x < 1 && v.position.y < 1) marker.Store(0, v.part);
    if (v.position.x < 2) return v.bits;
    return uint4(asuint(pairs[0]), v.part, 77);
}
