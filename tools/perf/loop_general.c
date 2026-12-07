// Freestanding code for measuring how the interpreter behaves outside
// selected loop shapes. Keep every result visible, including slow paths.
#include "loop_driver.h"

static NOINLINE u64 adler(const u8 *p, u32 n, u64 salt) {
    u64 a = (salt & 0xffffu) + 1, b = (salt >> 16) & 0xffffu;
    for (u32 i = 0; i < n; ++i) {
        a += p[i];
        b += a;
    }
    return ((b % 65521u) << 16) | (a % 65521u);
}

static NOINLINE u64 varints(const u8 *p, u32 n, u64 salt) {
    // Bounded stream of up to four 7-bit groups per value.
    u32 value = 0, shift = 0, result = (u32)salt;
    for (u32 i = 0; i < n; ++i) {
        value |= (p[i] & 127u) << shift;
        if (p[i] < 128 || shift == 21) {
            result = 31 * result + value;
            value = shift = 0;
        } else {
            shift += 7;
        }
    }
    return ((u64)result << 32) | value;
}

static NOINLINE u64 bounds(const u8 *p, u32 n, u64 salt) {
    u32 x = (u8)salt, y = (u8)(salt >> 8), hits = 0;
    for (u32 i = 0; i < n; ++i) {
        const u8 *r = p + 4 * i;
        if (x - r[0] < r[2] && y - r[1] < r[3])
            hits += i + 1;
    }
    return hits;
}

static NOINLINE u64 stereo(const u8 *p, u32 n, u64 salt) {
    u64 energy = 0;
    for (u32 i = 0; i < n; ++i) {
        u32 samples = word(p + 4 * i);
        int diff = (int)(samples & 65535) - (int)(samples >> 16);
        energy += (u32)diff * (u32)diff;
    }
    return energy ^ salt;
}

static NOINLINE u64 palettes(const u8 *p, u32 n, u64 salt) {
    const u8 *colors = p + n;
    u32 sum = (u32)salt;
    for (u32 i = 0; i < n; ++i) {
        const u8 *c = colors + 4 * p[i];
        sum += (77u * c[0] + 150u * c[1] + 29u * c[2]) >> 8;
    }
    return sum;
}

static NOINLINE u64 resample(const u8 *p, u32 n, u64 salt) {
    u32 phase = (u32)salt & 255, step = 256 + ((u32)(salt >> 16) & 127);
    u32 acc = 0;
    for (u32 i = 0; i < n; ++i) {
        u32 k = phase >> 8, frac = phase & 255;
        acc += (p[k] * (256 - frac) + p[k + 1] * frac + 128) >> 8;
        phase += step;
    }
    return acc;
}

static NOINLINE u64 dense_keys(const u8 *p, u32 n, u64 salt) {
    u32 table[32];
    for (u32 i = 0; i < 32; ++i)
        table[i] = word(p + i * 4);
    for (u32 i = 0; i < n; ++i) {
        u32 x = word(p + 128 + i * 4);
        u32 slot = (x * 2654435761u) >> 27;
        if (x < table[slot])
            table[slot] = x;
    }
    for (u32 i = 0; i < 32; ++i)
        salt = salt * 257u + table[i];
    return salt;
}

static NOINLINE u64 blend(const u8 *p, u32 n, u64 salt) {
    u32 a = (u32)salt & 255;
    u32 sum = 0;
    for (u32 i = 0; i < n; ++i)
        sum += (a * p[i] + (255 - a) * p[n + i] + 128) >> 8;
    return sum;
}

WORKLOAD(adler)
WORKLOAD(varints)
WORKLOAD(bounds)
WORKLOAD(stereo)
WORKLOAD(palettes)
WORKLOAD(resample)
WORKLOAD(dense_keys)
WORKLOAD(blend)
