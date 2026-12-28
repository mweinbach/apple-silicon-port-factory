// SPDX-License-Identifier: MIT OR Apache-2.0
// Strictly opt-in, macOS-only `dlopen` FFmpeg 9.0.1 bridge for
// `WAVE_OP_DSTORAGE_CODEC_OP` (`0x1605` subops `70..=79`).
//
// On macOS, loads FFmpeg ONLY when `PORT_FFMPEG_LIB_DIR` is explicitly set to
// an absolute path resolving to canonical regular dylibs (`libavutil.61.dylib`,
// `libavcodec.63.dylib`, `libswscale.10.dylib`, plus `libswresample.7.dylib`
// for WMA) with matching ABI major versions (`61`/`63`/`10`/`7`) and the exact
// permissive runtime license string checked inside `ffmpeg_opt_bridge.c`.
// Never auto-probes Homebrew or system paths, never links FFmpeg dylibs at
// build time, and carries zero FFmpeg headers or source code.
//
// On iOS (`TARGET_OS_IPHONE`) and non-Apple hosts, returns
// `ASPF_FFMPEG_UNAVAILABLE` (`-38`) with zero `<dlfcn.h>` references.
#ifndef ASPF_RUNNER_FFMPEG_OPT_BRIDGE_H
#define ASPF_RUNNER_FFMPEG_OPT_BRIDGE_H

#include <stdint.h>

// Wire status codes matching `port_wave_abi.WAVE_HOST_*`.
#define ASPF_FFMPEG_OK 0
#define ASPF_FFMPEG_INVALID_ARG (-1)
#define ASPF_FFMPEG_BUFFER_TOO_SMALL (-2)
#define ASPF_FFMPEG_NOT_FOUND (-3)
#define ASPF_FFMPEG_ACCESS_DENIED (-4)
#define ASPF_FFMPEG_BUSY_REENTRANT (-5)
#define ASPF_FFMPEG_NOT_SUPPORTED (-6)
#define ASPF_FFMPEG_UNAVAILABLE (-38)

// Subop numbers on `WAVE_OP_DSTORAGE_CODEC_OP` (`0x1605`).
#define ASPF_FFMPEG_SUBOP_IV50_OPEN 70u
#define ASPF_FFMPEG_SUBOP_IV50_SUBMIT 71u
#define ASPF_FFMPEG_SUBOP_IV50_RENDER 72u
#define ASPF_FFMPEG_SUBOP_IV50_CONSUME 73u
#define ASPF_FFMPEG_SUBOP_IV50_CLOSE 74u
#define ASPF_FFMPEG_SUBOP_WMA_AVAILABLE 75u
#define ASPF_FFMPEG_SUBOP_WMA_OPEN 76u
#define ASPF_FFMPEG_SUBOP_WMA_DECODE 77u
#define ASPF_FFMPEG_SUBOP_WMA_CLOSE 78u
#define ASPF_FFMPEG_SUBOP_SPILL 79u

// Dispatch one optional FFmpeg bridge subop (`70..=79`).
// `scope` is the owning runner's shard-table handle (used to isolate decoder
// handles and spill buffers per runner instance).
// `rep_u64` must point to 6 `uint64_t` slots:
//   [0..3] = r0..r3, [4] = out_len, [5] = aux status (HRESULT/NTSTATUS).
int32_t aspf_runner_ffmpeg_dispatch(
    uint64_t scope,
    uint32_t subop,
    uint64_t a0,
    uint64_t a1,
    uint64_t a2,
    uint64_t a3,
    uint64_t a4,
    uint64_t a5,
    uint64_t a6,
    uint64_t a7,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep_u64
);

// Release all decoder handles and spill buffers tagged with non-zero `scope`.
void aspf_runner_ffmpeg_clear_scope(uint64_t scope);

#endif // ASPF_RUNNER_FFMPEG_OPT_BRIDGE_H
