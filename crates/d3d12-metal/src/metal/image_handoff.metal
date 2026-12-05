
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
    // One whole fresh color subresource. Leave no bytes from an old owner
    // in texels skipped by the guest. Disabled records launch no threads.
    if (xy.x < p.width && xy.y < p.height) p.target.write(float4(0.0f), xy);
}
