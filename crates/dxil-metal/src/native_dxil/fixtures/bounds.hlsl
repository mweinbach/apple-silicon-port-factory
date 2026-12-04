// dxc -T cs_6_6 -E Bounds -validator-version 1.7 -Qstrip_debug -Qstrip_reflect -Fo bounds.dxil bounds.hlsl
Texture2DArray<uint4> src : register(t0);
RWStructuredBuffer<uint4> report : register(u0);

[numthreads(8, 1, 1)]
void Bounds(uint id : SV_DispatchThreadID)
{
    uint mip = id == 1 ? 1 : id == 2 ? 256 : id == 3 ? ~0u : 0;
    uint x = id == 4 ? 65536 : id == 5 ? ~0u : 0;
    uint layer = id == 6 ? 65536 : id == 7 ? ~0u : 1;
    uint w, h, count, levels;
    src.GetDimensions(mip, w, h, count, levels);
    report[2 * id] = src.Load(int4(x, 0, layer, mip));
    report[2 * id + 1] = uint4(w, h, count, levels);
}
