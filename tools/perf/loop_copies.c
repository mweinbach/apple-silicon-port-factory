// Let the Windows compiler choose the vector width, unrolling and load/store
// schedule. Packed types keep the intentionally skewed addresses valid.
#include "loop_driver.h"

typedef struct __attribute__((packed, may_alias)) { unsigned short x; } Sample;
typedef struct __attribute__((packed, may_alias)) { u32 x; } Pixel;
typedef struct __attribute__((packed, may_alias)) { u64 x; } Record;
typedef struct __attribute__((packed, may_alias)) { u64 x, y; } Block;
static u8 output[16 * ELEMENTS + 64] __attribute__((aligned(64)));

#define COPY(name, T, from, to) \
    static NOINLINE u64 name(const u8 *p, u32 n, u64 salt) { \
        const T *src = (const T *)(p + (from)); \
        T *dst = (T *)(output + (to)); \
        for (u32 i = 0; i < n; ++i) \
            dst[i] = src[i]; \
        __asm__ volatile("" : : "r"(dst) : "memory"); \
        u32 k = (u32)salt & (n - 1); \
        return word(output + (to) + k) + (u64)word(output + (to) + sizeof(T) * n - 4) * 0x100000001ULL; \
    }

COPY(pixels, Pixel, 1, 3)
COPY(samples, Sample, 1, 3)
COPY(records, Record, 1, 3)
COPY(blocks, Block, 0, 0)
COPY(ordered, volatile Pixel, 1, 3)

WORKLOAD(pixels)
WORKLOAD(samples)
WORKLOAD(records)
WORKLOAD(blocks)
WORKLOAD(ordered)
