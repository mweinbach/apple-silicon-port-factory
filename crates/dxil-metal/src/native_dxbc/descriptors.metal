struct PFEntry { device uchar *data; ulong id; ulong meta; };
struct PFReadEntry { constant uchar *data; ulong id; ulong meta; };
struct PFSampler { sampler state; ulong spatial; ulong meta; };
static_assert(sizeof(PFEntry) == 24 && sizeof(PFReadEntry) == 24 && sizeof(PFSampler) == 24, "descriptor stride");

inline uint4 pf_cb(constant uint4 *data, uint, uint index) {
    return data[index];
}

// Inline constants can end in a partial vector. Check each word before a
// read so the next root parameter is never exposed as a constant.
template<class Pointer>
inline uint4 pf_cb(Pointer data, uint words, uint index) {
    uint4 result(0u);
    if (data && index < (words + 3u) / 4u) {
        uint base = index * 4u;
        for (uint i = 0; i != 4; ++i)
            if (base + i < words) result[i] = data[base + i];
    }
    return result;
}
