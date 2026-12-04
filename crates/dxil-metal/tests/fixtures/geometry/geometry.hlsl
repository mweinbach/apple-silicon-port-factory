// Project-owned fixtures. For each entry below run
// dxc -T <stage>_6_6 -E <entry> -Qstrip_debug -Qstrip_reflect -Fo <entry>.dxil geometry.hlsl
// VS uses vs, Color uses ps, all other entries use gs.
struct Link {
    float4 p : SV_Position;
    nointerpolation uint tag : TAG;
};
struct Raster {
    float4 p : SV_Position;
    nointerpolation uint4 data : DATA;
};
cbuffer Params : register(b1) { uint salt; }

Link VS(float2 xy : POSITION, uint tag : TAG, float2 shift : SHIFT,
        uint vertex : SV_VertexID, uint drawInstance : SV_InstanceID) {
    Link v;
    v.p = float4(xy + shift, 0.5, 1);
    v.tag = tag + vertex + drawInstance * 8;
    return v;
}

[maxvertexcount(5)] [instance(2)]
void Triangles(triangle Link v[3], uint primitive : SV_PrimitiveID,
               uint copy : SV_GSInstanceID, inout TriangleStream<Raster> s) {
    if (salt == 0) return;
    // An incomplete strip must not connect to the following triangle.
    Raster o;
    o.data = uint4(250, 250, 250, 250);
    o.p = float4(-1, -1, 0.5, 1);
    s.Append(o);
    o.p.x = 1;
    s.Append(o);
    s.RestartStrip();
    [loop] for (uint i = 0; i < 3; ++i) {
        o.p = v[i].p + float4(copy, 0, 0, 0);
        o.data = uint4(v[i].tag, v[1].tag, primitive + 1, salt + copy);
        s.Append(o);
    }
}

[maxvertexcount(8)]
void Quads(point Link v[1], inout TriangleStream<Raster> s) {
    [loop] for (uint strip = 0; strip < 2; ++strip) {
        [loop] for (uint i = 0; i < 4; ++i) {
            Raster o;
            o.p = v[0].p + float4(strip + 0.5 * (i >> 1), 0.5 * (i & 1), 0, 0);
            o.data = uint4(v[0].tag, i + 1, strip + 1, 255);
            s.Append(o);
        }
        s.RestartStrip();
    }
}

[maxvertexcount(2)]
void Lines(line Link v[2], inout LineStream<Raster> s) {
    [unroll] for (uint i = 0; i < 2; ++i) {
        Raster o;
        o.p = v[i].p;
        o.data = uint4(v[i].tag, 1, 2, 255);
        s.Append(o);
    }
}

[maxvertexcount(1)]
void Points(point Link v[1], uint primitive : SV_PrimitiveID, inout PointStream<Raster> s) {
    Raster o;
    o.p = v[0].p;
    o.data = uint4(v[0].tag, primitive + 1, 17, 255);
    s.Append(o);
}

[maxvertexcount(2)]
void Multiple(point Link v[1], inout PointStream<Link> a, inout PointStream<Link> b) {
    a.Append(v[0]);
    b.Append(v[0]);
}

float4 Color(Raster i) : SV_Target {
    return float4(i.data) / 255.0;
}
