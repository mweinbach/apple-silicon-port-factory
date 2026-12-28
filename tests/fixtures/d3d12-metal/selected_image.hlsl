// For each STAGE (vs, ps), build the public fixture with
// dxc -T STAGE_6_6 -E STAGE -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo selected_image.STAGE.dxil selected_image.hlsl
// Sign unsigned output with dxil_metal::dxbc::sign_container.
Texture2D<uint4> image : register(t1);
Texture2D<uint4> neighbor : register(t2);
cbuffer Params : register(b0) { uint mip; }

struct Vertex {
    float4 position : SV_Position;
    nointerpolation uint4 texel : TEXCOORD0;
    nointerpolation uint4 dims : TEXCOORD1;
};

Vertex vs(uint i : SV_VertexID) {
    Vertex v;
    v.position = float4(i == 1 ? 3 : -1, i == 2 ? 3 : -1, 0.5, 1);
    v.texel = image.Load(int3(0, 0, mip));
    uint w, h, levels;
    image.GetDimensions(0, w, h, levels);
    v.dims = uint4(w, h, levels, mip);
    return v;
}

uint4 ps(Vertex v) : SV_Target {
    uint x = uint(v.position.x);
    if (x == 0) return v.texel;
    if (x == 1) return v.dims;
    if (x == 2) return image.Load(int3(0, 0, 0));
    return neighbor.Load(int3(0, 0, 0));
}
