// Included inside namespace pf_tb. Both view representations fit one slot.
template<typename T, access A> struct Slot {
    device uchar* data;
    texture_buffer<T, A> tex;
    ulong meta;
};
static_assert(sizeof(Slot<uint, access::read>) == 24, "typed buffer descriptor ABI");

template<typename T, access A> inline uint width(constant Slot<T, A>& v) {
    if (!typed(v.meta)) return 0u;
    uint f = format(v.meta);
    if (f != 0u) {
        uint bytes = stride(f);
        return v.data != nullptr && bytes != 0u ? uint(v.meta) / bytes : 0u;
    }
    if (is_null_texture(v.tex)) return 0u;
    uint n = v.tex.get_width(), offset = prefix(v.meta);
    return n > offset ? n - offset : 0u;
}
