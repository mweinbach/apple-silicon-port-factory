  // The boundary between the two D3D taps is an integer. Find it BEFORE
  // offsetting, then ask Metal for the footprint centered on that boundary.
  // This leaves half a texel of margin and keeps sampler addressing per tap.
  const auto pf_gather_coord = [](float2 uv, float2 size, uint2 raw) {
      // Remove whole mirror periods exactly. Preserve the side of the texture
      // for clamp, border and mirror-once, even at extent 1 and offset -32.
      float2 periods = rint(uv * 0.5f);
      float2 local = uv - 2.0f * periods;
