// Project-owned fixtures. For each entry below run
// dxc -T <stage>_6_6 -E <entry> -Qstrip_debug -Qstrip_reflect -Fo <entry>.dxil geometry.hlsl
// VS, Values, HeapValues, HeapWrite and Pull use vs.
// Color, PrimitiveColor, Readback, Bits and RoutedColor use ps.
// All other entries use gs.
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

struct PrimitiveRaster {
    float4 p : SV_Position;
    nointerpolation uint id : SV_PrimitiveID;
};

[maxvertexcount(3)]
void Forward(triangle Link v[3], uint primitive : SV_PrimitiveID,
             inout TriangleStream<PrimitiveRaster> s) {
    [unroll] for (uint i = 0; i < 3; ++i) {
        PrimitiveRaster o;
        o.p = v[i].p;
        o.id = 50 + primitive + 10 * i;
        s.Append(o);
    }
}

[maxvertexcount(1)]
void Neighbors(lineadj Link v[4], uint primitive : SV_PrimitiveID,
               inout PointStream<PrimitiveRaster> s) {
    PrimitiveRaster o;
    o.p = v[1].p;
    o.id = v[0].tag + v[3].tag + primitive;
    s.Append(o);
}

float4 PrimitiveColor(PrimitiveRaster i) : SV_Target {
    return float4(i.id, 3, 4, 255) / 255.0;
}

// Visibility distinguishes three t0 tables. Only the geometry stage writes a
// position. The primary and adjacent triples contribute to different channels.
StructuredBuffer<uint> values : register(t0);
struct Value { nointerpolation uint n : VALUE; };

Value Values(uint vertex : SV_VertexID) {
    Value v;
    v.n = values[vertex];
    return v;
}

[maxvertexcount(1)]
void Adjacent(triangleadj Value v[6], uint primitive : SV_PrimitiveID,
              inout PointStream<Raster> s) {
    Raster o;
    o.p = float4(1.0 / 32, -1.0 / 32, 0.5, 1);
    o.data = uint4(v[0].n + v[2].n + v[4].n, v[1].n + v[3].n + v[5].n,
                   values[0] + primitive, 0);
    s.Append(o);
}

float4 Readback(Raster i) : SV_Target {
    return float4(i.data.xyz, values[0]) / 255.0;
}

// Same image as the three-table case. The object stage reads resource slot
// zero and the mesh stage samples a texture through both direct heaps.
Value HeapValues(uint vertex : SV_VertexID) {
    StructuredBuffer<uint> input = ResourceDescriptorHeap[0];
    Value v;
    v.n = input[vertex];
    return v;
}

// Negative control. The object wrapper may evaluate a shared vertex twice.
Value HeapWrite(uint vertex : SV_VertexID) {
    RWStructuredBuffer<uint> output = ResourceDescriptorHeap[0];
    output[vertex] = vertex;
    Value v;
    v.n = vertex;
    return v;
}

[maxvertexcount(1)]
void HeapAdjacent(triangleadj Value v[6], uint primitive : SV_PrimitiveID,
                  inout PointStream<Raster> s) {
    Texture2D<float4> tex = ResourceDescriptorHeap[1];
    SamplerState samp = SamplerDescriptorHeap[0];
    uint n = uint(tex.SampleLevel(samp, float2(0.5, 0.5), 0).x);
    Raster o;
    o.p = float4(1.0 / 32, -1.0 / 32, 0.5, 1);
    o.data = uint4(v[0].n + v[2].n + v[4].n, v[1].n + v[3].n + v[5].n,
                   n + primitive, 0);
    s.Append(o);
}

// Expose every input lane independently at one pixel per lane and primitive.
[maxvertexcount(6)]
void Ordered(triangleadj Link v[6], uint primitive : SV_PrimitiveID,
             inout PointStream<Raster> s) {
    [loop] for (uint i = 0; i < 6; ++i) {
        Raster o;
        o.p = float4((float2(i, primitive) + 0.5) / 16.0 - 1.0, 0.5, 1);
        o.data = uint4(1 + v[i].tag, 1 + i, 1 + primitive, 255);
        s.Append(o);
    }
}

// Copy every register through integer pixels so format conversion, default
// components and draw-local IDs can be checked without color quantization.
struct Registers {
    nointerpolation uint4 normalized : DATA0;
    nointerpolation uint4 integers : DATA1;
    nointerpolation uint4 stepped : DATA2;
    nointerpolation uint4 fixedSlot : DATA3;
    nointerpolation uint2 ids : IDS;
};

Registers Pull(float4 normalized : NORMAL, int4 integers : VALUE,
               float4 stepped : STEP, uint4 fixedSlot : PIN,
               uint vertex : SV_VertexID, uint instance : SV_InstanceID) {
    Registers v;
    v.normalized = asuint(normalized);
    v.integers = asuint(integers);
    v.stepped = asuint(stepped);
    v.fixedSlot = fixedSlot;
    v.ids = uint2(vertex, instance);
    return v;
}

[maxvertexcount(5)]
void Dump(point Registers v[1], uint primitive : SV_PrimitiveID, inout PointStream<Raster> s) {
    Raster o;
    float y = (4 * v[0].ids.y + primitive + 0.5) / 16.0 - 1.0;
    o.p = float4(0.5 / 16.0 - 1.0, y, 0.5, 1);
    o.data = v[0].normalized;
    s.Append(o);
    o.p.x += 1.0 / 16.0;
    o.data = v[0].integers;
    s.Append(o);
    o.p.x += 1.0 / 16.0;
    o.data = v[0].stepped;
    s.Append(o);
    o.p.x += 1.0 / 16.0;
    o.data = v[0].fixedSlot;
    s.Append(o);
    o.p.x += 1.0 / 16.0;
    o.data = uint4(v[0].ids, primitive, 0x13579bdf);
    s.Append(o);
}

uint4 Bits(Raster i) : SV_Target {
    return i.data;
}

struct Routed {
    float4 p : SV_Position;
    nointerpolation uint tag : TAG;
    nointerpolation uint layer : SV_RenderTargetArrayIndex;
    nointerpolation uint viewport : SV_ViewportArrayIndex;
};

// The two triangles have opposite layer and viewport destinations. The last
// vertex of each triangle carries the wrong destination on purpose.
[maxvertexcount(4)]
void Route(point Link v[1], inout TriangleStream<Routed> s) {
    [unroll] for (uint i = 0; i < 4; ++i) {
        Routed o;
        o.p = float4(i < 2 ? -0.75 : 0.25, (i & 1) ? -0.5 : -0.875, 0.5, 1);
        o.tag = v[0].tag + i;
        o.layer = (i == 1 || i == 2) ? 1 : 0;
        o.viewport = 1 - o.layer;
        if (salt == 1) {
            o.layer += 5;
            o.viewport += 20;
        } else if (salt == 2 && o.layer == 0) {
            o.viewport = 2;
        }
        s.Append(o);
    }
}

float4 RoutedColor(Routed i, bool front : SV_IsFrontFace) : SV_Target {
    return float4(i.tag, 1 + i.layer, 1 + i.viewport, front ? 255 : 127) / 255.0;
}
