  // The boundary between the two D3D taps is an integer. Find it BEFORE
  // offsetting, then ask Metal for the footprint centered on that boundary.
  // This leaves half a texel of margin and keeps sampler addressing per tap.
  const auto pf_gather_coord = [](float2 uv, float2 size, uint2 raw) {
      // Remove whole mirror periods exactly. Preserve the side of the texture
      // for clamp, border and mirror-once, even at extent 1 and offset -32.
      float2 periods = rint(uv * 0.5f);
      float2 local = uv - 2.0f * periods;
      float2 cell = floor(local * size);
      // floor(roundEven((u*N - 0.5)*256)/256) + 1 advances at k + 255/512,
      // including equality. FMA tests the exact product against that threshold
      // even when ordinary multiplication rounds onto it from below.
      float2 d = fma(local, size, -(cell + 0.498046875f));
      float2 edge = cell + select(float2(0), float2(1), d >= 0.0f);
      // NaN converts to fixed zero (left tap 0). Infinity also reduces to
      // NaN for periodic addressing, but saturates on nonperiodic axes.
      edge = select(float2(1), edge, isfinite(uv));
      periods = clamp(select(periods, float2(0), isnan(uv)), -18.0f, 18.0f);
      int2 offset = int2((raw & 63u) ^ 32u) - 32;
      return (2.0f * periods * size + edge + float2(offset)) / size;
  };
