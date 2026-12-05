
// One invocation follows a checked prefix of the dispatch's control flow
// at thread (0,0,0). Never fetch an input from an unproved successor.
// The host binds only stable, exact views and private per-recording counts.
struct PFStoreScalar {
    const device uint *word;
    uint literal;
    uint scale; // nonzero bits for one multiply, otherwise the exact input
};
struct PFStoreValue {
    PFStoreScalar x, y; // scalar x, or two divisors for an origin load
    texture2d<float, access::read> image;
    uint channel;
    uint texture;
};
struct PFStoreStep {
    ulong stores;
    uint yes, no, predicate, reserved;
    PFStoreValue lhs, rhs;
};
struct PFStoreCheck {
    uint counts[3], status;
    uint requested[3], length;
    ulong required, observed;
    const device PFStoreStep *steps;
    device PFImageDiscard *discards;
    uint targets, stopped;
};
static_assert(sizeof(PFStoreScalar) == 16 && sizeof(PFStoreValue) == 48 &&
              sizeof(PFStoreStep) == 120 && sizeof(PFStoreCheck) == 72 &&
              sizeof(PFImageDiscard) == 32, "image store argument layout");

// Compare intervals in numeric order, with a common key for both zeros.
// Test encodings before arithmetic, including when the utility is built
// with relaxed math. Each nonzero factor is in [2^-50, 2^50] in magnitude.
// Products and reciprocals stay normal, even for reciprocal-based division.
inline uint pf_store_key(uint bits) {
    uint a = bits & 0x7fffffffu;
    return (bits >> 31) ? 0x80000000u - a : 0x80000000u + a;
}
inline bool pf_store_number(uint bits) {
    uint a = bits & 0x7fffffffu;
    return !a || (a >= 0x26800000u && a <= 0x58800000u);
}
inline bool pf_store_scalar(const device PFStoreScalar &s, thread uint2 &range) {
    uint x = s.word ? *s.word : s.literal;
    if (!pf_store_number(x)) return false;
    if (!s.scale) {
        range = uint2(pf_store_key(x));
        return true;
    }
    if (!pf_store_number(s.scale) || !(s.scale & 0x7fffffffu) || !(x & 0x7fffffffu))
        return false;
    uint key = pf_store_key(as_type<uint>(as_type<float>(x) * as_type<float>(s.scale)));
    // A single normal binary32 multiply. Enclose both rounded results,
    // allowing for the change in spacing at a power of two.
    range = uint2(key - 4u, key + 4u);
    return true;
}
inline bool pf_store_value(const device PFStoreValue &v, thread uint2 &range) {
    if (!v.texture) return pf_store_scalar(v.x, range);
    // Both coordinates are zero, either directly (unit divisor) or by
    // truncation of zero divided by a proven finite nonzero denominator.
    if (!pf_store_scalar(v.x, range) || range.x == 0x80000000u ||
        !pf_store_scalar(v.y, range) || range.x == 0x80000000u) return false;
    uint bits = as_type<uint>(v.image.read(uint2(0), 0)[v.channel]);
    if ((bits & 0x7fffffffu) >= 0x7f800000u) return false;
    // The host requires a stored floating component. Even if a tiny texel
    // flushes during widening, cover the entire half subnormal interval.
    range = (bits & 0x7fffffffu) <= 0x38800000u
        ? uint2(pf_store_key(0xb8800000u), pf_store_key(0x38800000u))
        : uint2(pf_store_key(bits));
    return true;
}
inline bool pf_store_edge(const device PFStoreStep &s, thread uint &next) {
    if (!s.predicate) {
        next = s.yes;
        return true;
    }
    uint2 a, b;
    if (!pf_store_value(s.lhs, a) || !pf_store_value(s.rhs, b)) return false;
    bool lt = a.y < b.x, gt = b.y < a.x;
    bool eq = a.x == a.y && a.x == b.x && b.x == b.y;
    if (!(lt || gt || eq)) return false;
    bool yes;
    switch (s.predicate) {
        case 1: yes = eq; break;
        case 2: yes = gt; break;
        case 3: yes = gt || eq; break;
        case 4: yes = lt; break;
        case 5: yes = lt || eq; break;
        case 6: yes = !eq; break;
        default: return false;
    }
    next = yes ? s.yes : s.no;
    return true;
}

kernel void port_check_image_store_v1(device PFStoreCheck &p [[buffer(0)]]) {
    // An unarmed ordinary dispatch retains its original counts.
    if (!p.length) return;
    ulong seen = 0;
    uint i = p.length;
    while (i) {
        const device PFStoreStep &s = p.steps[i - 1];
        seen |= s.stores;
        uint next;
        if (!pf_store_edge(s, next) || next >= i) break;
        i = next;
    }
    p.stopped = i;
    p.observed = seen;
    if ((seen & p.required) != p.required) {
        p.status = 2;
        return;
    }
    // Required checks start with *all* discard counts and guest counts
    // closed. A later encoder consumes these only after a producer barrier.
    if (p.required) {
        for (uint n = 0; n < p.targets; ++n) {
            device PFImageDiscard &d = p.discards[n];
            if (!d.width || !d.height) continue;
            d.counts[0] = (d.width + 7u) / 8u;
            d.counts[1] = (d.height + 7u) / 8u;
            d.counts[2] = 1;
        }
        for (uint n = 0; n < 3; ++n) p.counts[n] = p.requested[n];
    }
    p.status = 1;
}
