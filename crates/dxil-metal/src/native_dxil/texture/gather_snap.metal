      // local in [-1,1], size <= 16384. The biased product lies in
      // [2^23,2^24], where one fused round snaps to the 1/256 grid.
      // Extract the right tap, keeping the unsigned bias until after
      // the shift. The nonfinite override below also covers NaN bits.
      float2 snapped = fma(local, size * 256.0f, float2(12582912.0f));
      float2 edge = float2((as_type<uint2>(snapped) + 128u) >> 8u) - float2(0x4b4000u);
