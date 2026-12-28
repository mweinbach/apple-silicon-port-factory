// dxc -T cs_6_6 -E main -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo selected_gather.cs.dxil selected_gather.hlsl
// Sign unsigned output with dxil_metal::dxbc::sign_container.
Texture2D<float4> a : register(t0);
Texture2D<float4> b : register(t1);
Texture2D<float4> c : register(t2);
Texture2D<float4> d : register(t3);
Texture2D<float4> e : register(t4);
Texture2D<float4> f : register(t5);
SamplerState s : register(s0);
RWByteAddressBuffer output : register(u0);

void inspect(uint index, Texture2D<float4> image) {
    uint w, h, levels;
    image.GetDimensions(0, w, h, levels);
    float2 uv = float2(0.25, 0.5);
    uint offset = index * 64;
    output.Store4(offset, uint4(w, h, levels, index));
    output.Store4(offset + 16, asuint(image.GatherRed(s, uv)));
    output.Store4(offset + 32, asuint(image.GatherBlue(s, uv)));
    output.Store4(offset + 48, asuint(image.Load(int3(0, 0, 1))));
}

[numthreads(1, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    switch (id.z) {
        case 0: inspect(0, a); break;
        case 1: inspect(1, b); break;
        case 2: inspect(2, c); break;
        case 3: inspect(3, d); break;
        case 4: inspect(4, e); break;
        case 5: inspect(5, f); break;
    }
}
