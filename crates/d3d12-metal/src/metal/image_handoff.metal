
// Private arguments are populated from the final, admitted bindings. The
// first three scalars in each record are Metal indirect threadgroup counts.
struct PFImageOrigin {
    uint counts[3];
    uint status;
    uint requested[3];
    uint enabled;
    const device uint *words[3];
    uint observed[3];
    uint reserved;
};

kernel void port_check_image_origin_v1(device PFImageOrigin &p [[buffer(0)]]) {
    // Ordinary, nonconflicting dispatches already have the original grid.
    if (!p.enabled) return;
    bool valid = true;
    for (uint i = 0; i < 3; ++i) {
        const device uint *word = p.words[i];
        uint x = word ? *word : 0u;
        p.observed[i] = x;
        valid = valid && x == 0u;
    }
    // Enabled records start with zero counts. Only a proven full overwrite
    // may launch the original, otherwise completion reports a hard fault.
    if (valid) {
        for (uint i = 0; i < 3; ++i) p.counts[i] = p.requested[i];
    }
    p.status = valid ? 1u : 2u;
}

struct PFImageDiscard {
    uint counts[3];
    uint reserved;
    texture2d<float, access::write> target;
    uint width;
    uint height;
};

kernel void port_discard_image_2d_v1(const device PFImageDiscard &p [[buffer(0)]],
                                     uint2 xy [[thread_position_in_grid]]) {
    // One whole discarded color subresource. Leave no bytes from an old owner
    // in texels skipped by the guest. Disabled records launch no threads.
    if (xy.x < p.width && xy.y < p.height) p.target.write(float4(0.0f), xy);
}

// One group of 64. Admission starts both indirect grids at zero. In the
// ordinary case pass through all three original words, even for a no-op.
// An exceptional transfer needs a real store. Lane zero of each guest
// group hits its tile origin, the minimum of both coordinates.
struct PFImageTiles {
    uint counts[3];
    uint status;
    uint discard[3];
    uint index;
    uint observed[3];
    uint tile;
    uint width, height, capacity, enabled;
    const device uint *args;
    const device uint *tiles;
};

inline void pf_positive_tiles(device PFImageTiles &p, uint3 g, uint lane,
                              threadgroup uint2 *first) {
    bool valid = g.x > 0 && g.x <= 65535 && g.y == 1 && g.z == 1 && g.x <= p.capacity;
    uint2 hit = uint2(~0u, 0u);
    if (valid) {
        for (uint i = lane; i < g.x; i += 64) {
            uint tile = p.tiles[i];
            if ((tile & 65535u) * 8u < p.width && (tile >> 16) * 8u < p.height) {
                hit = uint2(i, tile);
                break;
            }
        }
    }
    first[lane] = hit;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (lane != 0) return;
    for (uint i = 1; i < 64; ++i) {
        if (first[i].x < hit.x) hit = first[i];
    }
    p.observed[0] = g.x;
    p.observed[1] = g.y;
    p.observed[2] = g.z;
    p.index = hit.x;
    p.tile = hit.y;
    if (!valid || hit.x == ~0u) {
        p.status = valid ? 3u : 2u;
        return;
    }
    p.discard[0] = (p.width + 7u) / 8u;
    p.discard[1] = (p.height + 7u) / 8u;
    p.discard[2] = 1;
    p.counts[0] = g.x;
    p.counts[1] = g.y;
    p.counts[2] = g.z;
    p.status = 1;
}

kernel void port_check_image_tiles_v1(device PFImageTiles &p [[buffer(0)]],
                                      uint lane [[thread_index_in_threadgroup]]) {
    threadgroup uint2 first[64];
    uint3 g = uint3(p.args[0], p.args[1], p.args[2]);
    if (!p.enabled) {
        if (lane == 0) {
            p.counts[0] = g.x;
            p.counts[1] = g.y;
            p.counts[2] = g.z;
        }
        return;
    }
    pf_positive_tiles(p, g, lane, first);
}

// Each invocation of the checker observes only its own command. A queue
// dependency orders the second checker after the first check, optional
// discard and original dispatch. The previous result is private and stays
// live even when both commands read the same mutable argument address.
struct PFImagePair {
    uint mode; // 0 forward, 1 require empty, 2 writer, 3 dependent reader
    uint reserved;
    const device PFImageTiles *writer;
    PFImageTiles task;
};

kernel void port_check_image_pair_v1(device PFImagePair &pair [[buffer(0)]],
                                     uint lane [[thread_index_in_threadgroup]]) {
    threadgroup uint2 first[64];
    device PFImageTiles &p = pair.task;
    uint3 g = uint3(p.args[0], p.args[1], p.args[2]);
    bool empty = all(g <= 65535u) && any(g == 0u);
    if (pair.mode == 2 && !empty) {
        pf_positive_tiles(p, g, lane, first);
        return;
    }
    if (lane != 0) return;
    p.observed[0] = g.x;
    p.observed[1] = g.y;
    p.observed[2] = g.z;
    // Both grids and status start closed. A missing, failed or unknown
    // predecessor cannot open even the reader. Zero takes no ownership.
    uint prior = pair.mode == 3 && pair.writer ? pair.writer->status : 0u;
    if (pair.mode == 0 || (pair.mode == 3 && prior == 1 && g.x > 0 &&
                          g.x <= 65535u && g.x <= p.capacity && g.y == 1 && g.z == 1)) {
        p.counts[0] = g.x;
        p.counts[1] = g.y;
        p.counts[2] = g.z;
        p.status = 5;
    } else if (empty && (pair.mode == 1 || pair.mode == 2 ||
                         (pair.mode == 3 && (prior == 1 || prior == 4)))) {
        p.status = 4;
    } else {
        p.status = 2;
    }
}
