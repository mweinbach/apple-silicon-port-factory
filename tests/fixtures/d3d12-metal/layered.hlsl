// Project-owned layer, viewport and depth control. Build as for linked.hlsl.
struct Raster {
    float4 position : SV_Position;
    uint layer : SV_RenderTargetArrayIndex;
    uint viewport : SV_ViewportArrayIndex;
};

Raster VS(float4 position : POSITION, uint instance : SV_InstanceID) {
    Raster o;
    o.position = position;
    o.layer = instance;
    o.viewport = instance;
    return o;
}

struct Pixel {
    float4 color : SV_Target;
    float depth : SV_Depth;
};

Pixel PS(Raster v, uint primitive : SV_PrimitiveID, bool front : SV_IsFrontFace) {
    Pixel o;
    o.color = float4(v.layer + 1, v.viewport + 1, primitive + 1, front ? 1 : 0);
    o.depth = 0.25 + float(v.layer) * 0.25;
    return o;
}
