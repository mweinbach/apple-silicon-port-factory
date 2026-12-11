// fmax sends a NaN to zero. No binary32 value lies strictly between
// 2^32 - 256 and 2^32. The conversion always sees a valid input, and
// the ordered comparison sets every result bit for +inf and overflow.
inline uint pf_ftou(float x) {
    float pos = metal::fmax(0.0f, x);
    float safe = min(pos, 0x1.fffffep31f);
    return uint(safe) | (0u - uint(x >= 0x1p32f));
}
