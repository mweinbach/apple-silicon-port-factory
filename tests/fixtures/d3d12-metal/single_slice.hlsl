// dxc -T vs_6_6 -E vs -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo single_slice.vs.dxil single_slice.hlsl
// Repeat for ps_6_6 entries ps, checked and mixed. Sign unsigned DXC output with dxil_metal::dxbc::sign_container.
Texture2DArray<uint4> layers : register(t0);
Texture2D<uint4> plain : register(t1);
Texture2D<uint4> neighbor : register(t2);
ByteAddressBuffer streams[4] : register(t3);
cbuffer Params : register(b0) { uint layer, mip, x; }

float4 vs(uint i : SV_VertexID) : SV_Position {
    return float4(i == 1 ? 3 : -1, i == 2 ? 3 : -1, 0.5, 1);
}

uint4 inspect(uint column) {
    uint w, h, n, levels;
    layers.GetDimensions(0, w, h, n, levels);
    if (column == 0) return layers.Load(int4(x, 0, layer, mip));
    if (column == 1) return uint4(w, h, n, levels);
    if (column == 2) return plain.Load(int3(0, 0, 0));
    return neighbor.Load(int3(0, 0, 0));
}

uint4 ps(float4 p : SV_Position) : SV_Target {
    return inspect(uint(p.x));
}

uint4 checked(float4 p : SV_Position) : SV_Target {
    uint4 value = inspect(uint(p.x));
    uint index = neighbor.Load(int3(0, 0, 0)).x;
    value.w += streams[index].Load(0);
    return value;
}

Texture2DArray<float4> color : register(t7);
SamplerState point_filter : register(s0);

uint4 mixed(float4 p : SV_Position) : SV_Target {
    float4 sample_value = color.SampleLevel(point_filter, float3(0.25, 0.5, asfloat(x)), 0);
    float4 load_value = color.Load(int4(1, 0, layer, 0));
    return asuint(float4(sample_value.xw, load_value.xw));
}
