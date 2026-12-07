// Compile against a caller-supplied, unmodified zlib source tree. These
// wrappers supply storage and check results. All codec work is guest code.
#include "loop_driver.h"
#include "zlib.h"
#include "compressed.h"

static NOINLINE u64 lib_adler(const u8 *p, u32 n, u64 salt) {
    return (u32)adler32((u32)salt & 0x7fffu, p, n);
}

static NOINLINE u64 lib_crc(const u8 *p, u32 n, u64 salt) {
    return (u32)crc32((u32)salt, p, n);
}

static u64 arena[8192];
static u32 used;
static u8 output[ELEMENTS];
static int checked;

static voidpf alloc_stream(voidpf opaque, uInt items, uInt size) {
    (void)opaque;
    u64 bytes = (u64)items * size;
    if (bytes > sizeof(arena) - used)
        return 0;
    voidpf p = (u8 *)arena + used;
    used += ((u32)bytes + 7) & ~7u;
    return p;
}

static void free_stream(voidpf opaque, voidpf data) {
    // The entire arena is released between calls.
    (void)opaque;
    (void)data;
}

static NOINLINE u64 lib_inflate(const u8 *p, u32 n, u64 salt) {
    z_stream stream;
    stream.zalloc = alloc_stream;
    stream.zfree = free_stream;
    stream.opaque = 0;
    used = 0;
    if (inflateInit(&stream) != Z_OK)
        __builtin_trap();
    stream.next_in = (Bytef *)compressed;
    stream.avail_in = sizeof(compressed);
    stream.next_out = output;
    stream.avail_out = n;
    if (inflate(&stream, Z_FINISH) != Z_STREAM_END || stream.total_in != sizeof(compressed) ||
        stream.total_out != n || stream.adler != EXPECTED_ADLER || inflateEnd(&stream) != Z_OK)
        __builtin_trap();
    // The untimed warm-up also compares every decompressed byte.
    if (!checked) {
        for (u32 i = 0; i < n; i++)
            if (output[i] != p[i])
                __builtin_trap();
        checked = 1;
    }
    return ((u64)EXPECTED_ADLER << 8) | output[(u32)salt & (n - 1)];
}

WORKLOAD(lib_adler)
WORKLOAD(lib_crc)
WORKLOAD(lib_inflate)
