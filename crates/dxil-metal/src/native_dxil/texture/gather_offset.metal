      // NaN converts to fixed zero (left tap 0). Infinity also reduces to
      // NaN for periodic addressing, but saturates on nonperiodic axes.
      edge = select(float2(1), edge, isfinite(uv));
      periods = clamp(select(periods, float2(0), isnan(uv)), -18.0f, 18.0f);
      int2 offset = int2((raw & 63u) ^ 32u) - 32;
      return (2.0f * periods * size + edge + float2(offset)) / size;
  };
