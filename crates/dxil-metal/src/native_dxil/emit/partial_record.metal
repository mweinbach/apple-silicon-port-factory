// A short final record can contain the first words of a field. Keep
// these checks out of the complete-record path, including when only a
// sparse subset of a field is live. The caller caps the element index
// before multiplying and each field starts within that element.
template<typename P>
static __attribute__((noinline)) uint4 pf_partial_record(
    P p, uint words, uint first, uint mask) {
    uint4 result = uint4(0u);
    if (p == nullptr || first >= words) return result;
    if ((mask & 1u) != 0u) result.x = p[first];
    if ((mask & 2u) != 0u && first + 1u < words) result.y = p[first + 1u];
    if ((mask & 4u) != 0u && first + 2u < words) result.z = p[first + 2u];
    if ((mask & 8u) != 0u && first + 3u < words) result.w = p[first + 3u];
    return result;
}
