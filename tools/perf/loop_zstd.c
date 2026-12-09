// Run each independent frame through a statically allocated decoder.
#define ZSTD_STATIC_LINKING_ONLY
#include "zstd.h"
#include "loop_driver.h"
#include "frames.h"

static u64 workspace[32768];
static u8 output[ELEMENTS];

static NOINLINE u64 decode(const u8 *frame, size_t size, const u8 *expected, u32 n, u64 salt, int *checked) {
    ZSTD_DCtx *ctx = ZSTD_initStaticDCtx(workspace, sizeof(workspace));
    if (!ctx || ZSTD_decompressDCtx(ctx, output, n, frame, size) != n)
        __builtin_trap();
    if (!*checked) {
        for (u32 i = 0; i < n; ++i)
            if (output[i] != expected[i])
                __builtin_trap();
        *checked = 1;
    }
    u32 k = (u32)salt & (n - 1);
    return ((u64)output[k] << 8) | output[(k + n / 2) & (n - 1)];
}

static NOINLINE u64 zstd_periodic(const u8 *p, u32 n, u64 salt) {
    static int checked;
    return decode(periodic, sizeof(periodic), p, n, salt, &checked);
}

static NOINLINE u64 zstd_symbols(const u8 *p, u32 n, u64 salt) {
    static int checked;
    return decode(symbols, sizeof(symbols), stream, n, salt, &checked);
}

WORKLOAD(zstd_periodic)
WORKLOAD(zstd_symbols)
