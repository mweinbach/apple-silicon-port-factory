
// One meshlet's share of a patch. The generator visits every primitive in the same order
// as the compute path. This sink keeps [first, end) and indexes vertices shared by
// neighboring primitives, so each is evaluated once.
struct PfTessWindow {
    uint at, first, end;
    uint vertices, primitives;
    threadgroup metal::packed_float3* coords;
    threadgroup uchar* indices;

    bool done() thread const {
        return at >= end;
    }

    bool skip(uint n) thread {
        if (at + n > first && at < end) return false;
        at += n;
        return true;
    }
    bool take() thread {
        bool hit = at >= first && at < end;
        ++at;
        return hit;
    }
    uchar vertexAt(float3 p) thread {
        for (uint i = vertices; i > 0u && i + 6u > vertices; --i)
            if (metal::all(float3(coords[i - 1u]) == p)) return uchar(i - 1u);
        coords[vertices] = metal::packed_float3(p);
        return uchar(vertices++);
    }
    void pt(float3 a) thread {
        if (!take()) return;
        indices[primitives++] = vertexAt(a);
    }
    void line(float3 a, float3 b) thread {
        if (!take()) return;
        uint i = 2u * primitives++;
        indices[i] = vertexAt(a);
        indices[i + 1u] = vertexAt(b);
    }
    void tri(float3 a, float3 b, float3 c) thread {
        if (!take()) return;
        uint i = 3u * primitives++;
        indices[i] = vertexAt(a);
        indices[i + 1u] = vertexAt(b);
        indices[i + 2u] = vertexAt(c);
    }
};
