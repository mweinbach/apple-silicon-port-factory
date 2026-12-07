// A broader set of portable workloads. These deliberately include operations
// and data dependencies for which a loop plan may never be available.
#include "loop_driver.h"

static NOINLINE u64 differences(const u8 *p, u32 n, u64 salt) {
    for (u32 i = 0; i < n; ++i) {
        int d = p[i] - p[n + i];
        salt += d < 0 ? -d : d;
    }
    return salt;
}

static NOINLINE u64 bit_count(const u8 *p, u32 n, u64 salt) {
    for (u32 i = 0; i < n; ++i)
        salt += __builtin_popcount(word(p + 4*i));
    return salt;
}

static NOINLINE u64 strided(const u8 *p, u32 n, u64 salt) {
    for (u32 i = 0; i < n; ++i)
        salt += word(p + 12*i + 3);
    return salt;
}

static NOINLINE u64 longest(const u8 *p, u32 n, u64 salt) {
    u32 current = 0, best = 0;
    for (u32 i = 0; i < n; ++i) {
        current = p[i] < (u8)salt ? current + 1 : 0;
        if (current > best)
            best = current;
    }
    return best;
}

static NOINLINE u64 fletcher(const u8 *p, u32 n, u64 salt) {
    u32 a = salt & 255, b = (salt >> 8) & 255;
    for (u32 i = 0; i < n; ++i) {
        a = (a + p[i]) % 255;
        b = (b + a) % 255;
    }
    return (b << 8) | a;
}

static NOINLINE u64 packed_hash(const u8 *p, u32 n, u64 salt) {
    u32 h = (u32)salt;
    for (u32 i = 0; i < n; ++i) {
        h += word(p + 4*i);
        h = (h >> 13) | (h << 19);
        h *= 0x9e3779b1u;
    }
    return h;
}

static NOINLINE u64 threshold_sum(const u8 *p, u32 n, u64 salt) {
    u32 sum = 0;
    for (u32 i = 0; i < n; ++i)
        if (p[i] >= (u8)salt)
            sum += p[i];
    return sum;
}

static NOINLINE u64 permuted(const u8 *p, u32 n, u64 salt) {
    u32 index = (u32)salt;
    for (u32 i = 0; i < n; ++i) {
        index = (index * 1664525u + 1013904223u) & 1023;
        salt ^= word(p + index * 4);
    }
    return salt;
}

static NOINLINE u64 minmax(const u8 *p, u32 n, u64 salt) {
    u32 lo = (u32)salt, hi = lo;
    for (u32 i = 0; i < n; ++i) {
        u32 x = word(p + 4*i);
        if (x < lo)
            lo = x;
        if (x > hi)
            hi = x;
    }
    return ((u64)hi << 32) | lo;
}

static NOINLINE u64 moving_avg(const u8 *p, u32 n, u64 salt) {
    u32 x = (u32)salt & 255;
    for (u32 i = 0; i < n; ++i)
        x = (7*x + p[i] + 4) >> 3;
    return x;
}

WORKLOAD(differences)
WORKLOAD(bit_count)
WORKLOAD(strided)
WORKLOAD(longest)
WORKLOAD(fletcher)
WORKLOAD(packed_hash)
WORKLOAD(threshold_sum)
WORKLOAD(permuted)
WORKLOAD(minmax)
WORKLOAD(moving_avg)
