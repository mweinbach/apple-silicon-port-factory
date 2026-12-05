// dxc -T vs_6_6 -E Vertex -validator-version 1.7 -Qstrip_reflect -Qstrip_debug -Fo standalone_ordered.vs.dxil standalone_ordered.hlsl
// dxc -T vs_6_6 -E LayerOnly -validator-version 1.7 -Qstrip_reflect -Qstrip_debug -Fo standalone_layer.vs.dxil standalone_ordered.hlsl
// dxc -T vs_6_6 -E Swapped -validator-version 1.7 -Qstrip_reflect -Qstrip_debug -Fo standalone_swapped.vs.dxil standalone_ordered.hlsl
// dxc -T ps_6_6 -E Pixel -validator-version 1.7 -Qstrip_reflect -Qstrip_debug -Fo standalone_ordered.ps.dxil standalone_ordered.hlsl
// Two overlapping triangles. The leading raw indices differ from each
// physical destination, and from the other two vertices of each triangle.
struct V {
    float4 position : SV_Position;
    uint layer : SV_RenderTargetArrayIndex;
    uint view : SV_ViewportArrayIndex;
};
V Vertex(uint id : SV_VertexID) {
    V o;
    uint lane = id % 3;
    o.position = float4(lane == 1 ? 3 : -1, lane == 2 ? -3 : 1, 0, 1);
    o.layer = 5 + id;
    o.view = 17 + id;
    return o;
}
float4 LayerOnly(uint id : SV_VertexID, out uint layer : SV_RenderTargetArrayIndex) : SV_Position {
    V o = Vertex(id);
    layer = o.layer;
    return o.position;
}
// Both names match, but the original packed component assignments differ.
struct Reversed {
    float4 position : SV_Position;
    uint view : SV_ViewportArrayIndex;
    uint layer : SV_RenderTargetArrayIndex;
};
Reversed Swapped(uint id : SV_VertexID) {
    V v = Vertex(id);
    Reversed o;
    o.position = v.position;
    o.view = v.view;
    o.layer = v.layer;
    return o;
}
RasterizerOrderedByteAddressBuffer history : register(u0);
struct Colors {
    float4 raw : SV_Target0;
    uint4 words : SV_Target1;
    float4 position : SV_Target2;
};
Colors Pixel(V input, uint primitive : SV_PrimitiveID) {
    uint2 xy = uint2(input.position.xy);
    uint address = 4 * (8 * xy.y + xy.x);
    uint old = history.Load(address);
    uint tag = input.layer + 31 * input.view + 997 * primitive;
    uint next = old * 65599 + tag;
    history.Store(address, next);
    Colors o;
    o.raw = float4(input.layer, input.view, primitive, 1);
    o.words = uint4(old, next, tag, address);
    o.position = input.position.xyxy;
    return o;
}
