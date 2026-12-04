// Independent stage compilation deliberately changes the spelling of a
// semantic across the link. Two array rows share one DXIL element ID.
struct Vertex {
    float4 pos : SV_Position;
    centroid float2 uv[2] : Coord2;
    sample noperspective float t : Detail0;
};
Vertex VS(int start : SV_StartVertexLocation, uint instance : SV_StartInstanceLocation) {
    Vertex v;
    v.pos = float4(float(start), float(instance), 0, 1);
    v.uv[0] = v.pos.xy;
    v.uv[1] = v.pos.yx;
    v.t = 1;
    return v;
}

struct Fragment {
    float depth : SV_DepthLessEqual;
    uint mask : SV_Coverage;
    int2 color : SV_Target3;
};
Fragment PS(float4 pos : SV_Position, centroid float2 uv[2] : COORD2,
            sample noperspective float t : detail, uint sampleIndex : SV_SampleIndex,
            uint mask : SV_Coverage, uint primitive : SV_PrimitiveID) {
    Fragment o;
    o.depth = pos.z;
    o.mask = mask;
    [branch] if (primitive > 2)
        o.color = int2(sampleIndex, primitive);
    else
        o.color = int2(uv[0].x * t, uv[1].y);
    return o;
}

[earlydepthstencil]
void NoColor(float4 pos : SV_Position, uint unused : SV_SampleIndex) {
    clip(pos.x - 1);
}
