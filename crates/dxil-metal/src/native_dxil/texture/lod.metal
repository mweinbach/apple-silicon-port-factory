// See native_dxil::sampler for the checked metadata. A zero word can only
// enter this path for a separately proved full-range linear sampler.
inline float pf_last_lod(uint limits, float last) {
    return limits == 0u ? last : min(last, float((limits >> 12) & 4095u) / 64.0f);
}

template<typename Fetch>
inline auto pf_filter_lod(uint limits, float lo, float hi, float lod, Fetch fetch) {
    // D3D11.3 §§7.18.10–11. An ordinary sampler minimum beyond the last
    // view level still selects that last level. The caller separately
    // checks for an empty interval on instructions with a minimum.
    float l = min(hi, pf_max(lo, pf_min(hi, lod)));
    float base = floor(l);
    if ((limits >> 24) == 0xa3u) return fetch(base + float(l - base >= 0.5f));

    // Blend the two mip results in float. Relying on a single fractional
    // fetch loses 1/256 steps on Apple9. Interpolating already blended
    // comparisons can also lose precision to an intermediate UNORM result.
    // At a fractional sampler boundary the physical sampler itself stops
    // at that endpoint. Interpolate over just the remaining interval.
    if (l == base || l == lo || l == hi) return fetch(l);
    float a = max(lo, base);
    float b = min(hi, base + 1.0f);
    float f = (l - a) / (b - a);
    return fetch(a) * (1.0f - f) + fetch(b) * f;
}
