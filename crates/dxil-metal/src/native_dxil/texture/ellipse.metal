    // The principal direction is the major eigenvector of J J^T.
    // For zero, parallel or perpendicular vectors use the longer input.
    float area = abs(x.x * y.y - x.y * y.x);
    float xx = dot(x, x), yy = dot(y, y);
    float2 axis = xx > yy ? x : y;
    float major2 = max(xx, yy);
    if (area != 0.0f && dot(x, y) != 0.0f) {
        float2 u = float2(x.x, y.x), v = float2(x.y, y.y);
        float a = dot(u, u), c = dot(v, v), b = 2.0f * dot(u, v);
        float d = length(float2(a - c, b));
        if (d != 0.0f) {
            float2 direction = a >= c ? float2(d + (a - c), b) : float2(b, d + (c - a));
            major2 = 0.5f * (a + c + d);
            axis = normalize(direction / d) * sqrt(major2);
        }
    }
