// See native_dxil::sampler for the checked metadata. A zero word can only
// enter this path for a separately proved full-range linear sampler.
inline float pf_last_lod(uint limits, float last) {
    return limits == 0u ? last : min(last, float((limits >> 12) & 4095u) / 64.0f);
}

template<typename Fetch>
inline auto pf_filter_lod(uint limits, float lo, float hi, float lod, Fetch fetch) {
    // D3D11.3 §7.18.11. An ordinary sampler minimum beyond the last
    // view level still selects that last level. The caller separately
    // checks for an empty interval on instructions with a minimum.
    float l = min(hi, pf_max(lo, pf_min(hi, lod)));
    if ((limits >> 24) == 0xa3u) return fetch(floor(l + 0.5f));

    // Apple9 truncates explicit trilinear weights to six fractional bits.
    // The filtered value is linear between adjacent points on that grid.
    // Both endpoints honor the same spatial filter, offsets and comparison.
    // Retain the full remaining fraction, including D3D's 1/256 steps.
    float scaled = l * 64.0f;
    float base = floor(scaled);
    auto a = fetch(base / 64.0f);
    if (scaled == base) return a;
    auto b = fetch((base + 1.0f) / 64.0f);
    float f = scaled - base;
    return a * (1.0f - f) + b * f;
}
