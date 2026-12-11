    // The principal direction is the major eigenvector of J J^T.
    // For zero, parallel or perpendicular vectors use the longer input.
    float area = abs(x.x * y.y - x.y * y.x);
    float xx = dot(x, x), yy = dot(y, y);
    float2 axis = xx > yy ? x : y;
    float major2 = max(xx, yy);
    if ((area != 0.0f) & (dot(x, y) != 0.0f)) {
        float2 u = float2(x.x, y.x), v = float2(x.y, y.y);
        float a = dot(u, u), c = dot(v, v), b = 2.0f * dot(u, v);
        // Each input component has magnitude <= 1. The gap is bounded
        // by (2, 4), so the large-vector path of length cannot occur.
        // Keep the small-vector rescale from precise float2 length.
        float2 gap = float2(a - c, b);
        float gap2 = dot(gap, gap);
        float d;
        if (gap2 < 0x1p-103f) {
            float2 wide = gap * 0x1p64f;
            d = sqrt(dot(wide, wide)) * 0x1p-64f;
        } else {
            d = sqrt(gap2);
        }
        if (d != 0.0f) {
            float high = d + abs(gap.x);
            float2 direction = select(float2(b, high), float2(high, b), bool2(a >= c));
            major2 = 0.5f * (a + c + d);
            // d is the hypotenuse of gap. After division, the high
            // component is in [1, 2] and the other magnitude <= 1
            // before rounding. Neither zero nor rescaling is possible
            // in the ensuing normalization, even for a tiny gap.
            float2 q = direction / d;
            axis = (q * rsqrt(dot(q, q))) * sqrt(major2);
        }
    }
