
inline float pf_quant_ratio(float x, float y) {
    float d = copysign(max(abs(y), 1.0f), y);
    float r = copysign(pf_rcp(abs(d)), d);
    float g = x * r;
    return fma(fma(-g, d, x), r, g);
}
