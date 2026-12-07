// Freestanding scalar and auto-vectorized math. Keep the source operation
// order and disable contraction in both builds. Compare the result bits.
#include "loop_driver.h"

static inline float sample(const u8 *p, u32 i) {
    float x;
    __builtin_memcpy(&x, p + 4 * i, sizeof(x));
    return x;
}

static inline u32 bits(float x) {
    return word((const u8 *)&x);
}

static inline float seed(u64 salt) {
    return (float)(salt & 1023u) * 0.003f;
}

static NOINLINE u64 sum_f32(const u8 *p, u32 n, u64 salt) {
    float x = seed(salt);
    for (u32 i = 0; i < n; ++i)
        x += sample(p, i);
    return bits(x);
}

static NOINLINE u64 sum_f64(const u8 *p, u32 n, u64 salt) {
    double x = seed(salt);
    for (u32 i = 0; i < n; ++i) {
        double y;
        __builtin_memcpy(&y, p + 8 * (n + i), sizeof(y));
        x += y;
    }
    u64 result;
    __builtin_memcpy(&result, &x, sizeof(x));
    return result;
}

static NOINLINE u64 dot_f32(const u8 *p, u32 n, u64 salt) {
    float x = seed(salt);
    for (u32 i = 0; i < n; ++i)
        x += sample(p, i) * sample(p, n + i);
    return bits(x);
}

static NOINLINE u64 energy(const u8 *p, u32 n, u64 salt) {
    float x = seed(salt);
    for (u32 i = 0; i < n; ++i) {
        float y = sample(p, i);
        x += y * y;
    }
    return bits(x);
}

static NOINLINE u64 decay(const u8 *p, u32 n, u64 salt) {
    float x = seed(salt);
    for (u32 i = 0; i < n; ++i)
        x = x * 0.97f + sample(p, i);
    return bits(x);
}

static NOINLINE u64 extrema(const u8 *p, u32 n, u64 salt) {
    float lo = seed(salt), hi = lo;
    for (u32 i = 0; i < n; ++i) {
        float v = sample(p, i);
        if (v < lo)
            lo = v;
        if (v > hi)
            hi = v;
    }
    return ((u64)bits(hi) << 32) | bits(lo);
}

// The escape keeps every store observable. Sample a different output each
// call and include every last output bit in the final digest.
static float output[ELEMENTS];

static NOINLINE u64 gain(const u8 *p, u32 n, u64 salt) {
    float a = seed(salt);
    for (u32 i = 0; i < n; ++i)
        output[i] = a * sample(p, i);
    return bits(output[salt & (n - 1)]);
}

static NOINLINE u64 mix_f32(const u8 *p, u32 n, u64 salt) {
    float a = seed(salt);
    for (u32 i = 0; i < n; ++i)
        output[i] = sample(p, i) + a * sample(p, n + i);
    return bits(output[salt & (n - 1)]);
}

static NOINLINE u64 clip(const u8 *p, u32 n, u64 salt) {
    float a = seed(salt);
    for (u32 i = 0; i < n; ++i) {
        float x = sample(p, i) * a;
        output[i] = x < -1.0f ? -1.0f : x > 1.0f ? 1.0f : x;
    }
    return bits(output[salt & (n - 1)]);
}

WORKLOAD(sum_f32)
WORKLOAD(sum_f64)
WORKLOAD(dot_f32)
WORKLOAD(energy)
WORKLOAD(decay)
WORKLOAD(extrema)

#undef WORKLOAD
#define WORKLOAD(name) \
    u64 bench_##name(void) { \
        u64 digest = 0x7f4a7c159e3779b9ULL; \
        for (u32 j = 0; j < REPEATS; ++j) { \
            u64 value = name(source, ELEMENTS, digest + j); \
            __asm__ volatile("" : : "r"(output) : "memory"); \
            digest = (digest ^ value) * 0xd6e8feb86659fd93ULL; \
        } \
        for (u32 i = 0; i < ELEMENTS; ++i) \
            digest = digest * 31 + bits(output[i]); \
        return digest; \
    }

WORKLOAD(gain)
WORKLOAD(mix_f32)
WORKLOAD(clip)
