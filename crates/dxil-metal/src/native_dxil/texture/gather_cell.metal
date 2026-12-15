      float2 cell = floor(local * size);
      // floor(roundEven((u*N - 0.5)*256)/256) + 1 advances at k + 255/512,
      // including equality. FMA tests the exact product against that threshold
      // even when ordinary multiplication rounds onto it from below.
      float2 d = fma(local, size, -(cell + 0.498046875f));
      float2 edge = cell + select(float2(0), float2(1), d >= 0.0f);
