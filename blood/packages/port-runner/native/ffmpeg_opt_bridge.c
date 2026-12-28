// SPDX-License-Identifier: MIT OR Apache-2.0
// Clean-room, strictly opt-in, macOS-only POSIX `dlopen` FFmpeg 9.0.1 bridge
// for `WAVE_OP_DSTORAGE_CODEC_OP` (`0x1605` subops `70..=79`: Indeo 5 video
// decode/render and WMA v1/v2/Pro/Lossless audio decode).
//
// Security and licensing invariants:
//   - Loads ONLY when `PORT_FFMPEG_LIB_DIR` is explicitly set in the host
//     environment to an absolute path starting with `/`. Zero auto-probing of
//     Homebrew, user-home, or system directories.
//   - Resolves the directory and each dylib via `realpath`, requires `S_ISDIR`
//     on the directory and `lstat` `S_ISREG` on each canonical dylib, and
//     requires all loaded FFmpeg dylibs to share the same canonical parent dir.
//   - Verifies exact FFmpeg 9.0.1 ABI major versions (`libavutil` 61,
//     `libavcodec` 63, `libswscale` 10, `libswresample` 7) and exact string
//     equality on every loaded dylib's `*_license()` string (rejecting GPL,
//     version-3, and nonfree builds).
//   - Zero private Apple SPI, zero synchronous GCD dispatch, zero new linked
//     frameworks or libraries, zero FFmpeg headers or source copied, and no
//     guest pointer dereferences (caller stages all payloads in host memory).
//   - On iOS (`TARGET_OS_IPHONE`), compiles to fail-closed stubs returning
//     `ASPF_FFMPEG_UNAVAILABLE` (`-38`) with zero `<dlfcn.h>` references.
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE
#endif

#include "ffmpeg_opt_bridge.h"

#include <stddef.h>
#include <stdint.h>
#include <string.h>

#if defined(__APPLE__)
#include <TargetConditionals.h>
#endif

#if defined(__APPLE__) && !(defined(TARGET_OS_IPHONE) && TARGET_OS_IPHONE)

#include <dlfcn.h>
#include <errno.h>
#include <limits.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/stat.h>

// ---------------------------------------------------------------------------
// HRESULT, slab, and FFmpeg 9.0.1 ABI constants (aarch64-apple-darwin)
// ---------------------------------------------------------------------------

#define FF_HR_S_OK UINT32_C(0x00000000)
#define FF_HR_E_FAIL UINT32_C(0x80004005)
#define FF_HR_E_HANDLE UINT32_C(0x80070006)
#define FF_HR_E_OUTOFMEMORY UINT32_C(0x8007000E)
#define FF_HR_E_INVALIDARG UINT32_C(0x80070057)
#define FF_HR_MF_E_INVALIDMEDIATYPE UINT32_C(0xC00D36B4)
#define FF_HR_MF_E_INVALID_STREAM_DATA UINT32_C(0xC00D36CB)

#define FF_HANDLES_MAX 64u
#define FF_SPILL_MAX 16u
#define FF_MAX_PACKET_BYTES (UINT32_C(16) * UINT32_C(1024) * UINT32_C(1024))
#define FF_SPILL_MAX_BYTES (UINT32_C(64) * UINT32_C(1024) * UINT32_C(1024))
#define FF_MAX_EXTRADATA_BYTES UINT32_C(65535)
#define FF_IV50_MAX_DIM UINT32_C(8191)
#define FF_HNS_PER_SEC UINT64_C(10000000)

#define FF_MAJOR_AVUTIL UINT32_C(61)
#define FF_MAJOR_AVCODEC UINT32_C(63)
#define FF_MAJOR_SWSCALE UINT32_C(10)
#define FF_MAJOR_SWRESAMPLE UINT32_C(7)

#define FF_CODEC_ID_INDEO5 INT32_C(112)
#define FF_CODEC_ID_WMAV1 INT32_C(86023)
#define FF_CODEC_ID_WMAV2 INT32_C(86024)
#define FF_CODEC_ID_WMAPRO INT32_C(86053)
#define FF_CODEC_ID_WMALOSSLESS INT32_C(86054)

#define FF_FOURCC_IV50 UINT32_C(0x30355649) // "IV50" little-endian

#define FF_WAVE_FORMAT_PCM UINT16_C(0x0001)
#define FF_WAVE_FORMAT_IEEE_FLOAT UINT16_C(0x0003)
#define FF_WAVE_FORMAT_MSAUDIO1 UINT16_C(0x0160)
#define FF_WAVE_FORMAT_WMAUDIO2 UINT16_C(0x0161)
#define FF_WAVE_FORMAT_WMAUDIO3 UINT16_C(0x0162)
#define FF_WAVE_FORMAT_WMAUDIO_LOSSLESS UINT16_C(0x0163)

#define FF_SAMPLE_FMT_U8 INT32_C(0)
#define FF_SAMPLE_FMT_S16 INT32_C(1)
#define FF_SAMPLE_FMT_S32 INT32_C(2)
#define FF_SAMPLE_FMT_FLT INT32_C(3)

#define FF_SWS_BILINEAR INT32_C(2)
#define FF_AVERROR_EOF INT32_C(-541478725)
#define FF_AV_NOPTS_VALUE INT64_MIN
#define FF_INPUT_BUFFER_PADDING_SIZE ((size_t)64)

// IV50 output kind indices matching `IV50_OUTPUTS` (0..=8).
enum {
    FF_IV50_KIND_YV12 = 0,
    FF_IV50_KIND_YUY2 = 1,
    FF_IV50_KIND_NV11 = 2,
    FF_IV50_KIND_NV12 = 3,
    FF_IV50_KIND_RGB32 = 4,
    FF_IV50_KIND_RGB24 = 5,
    FF_IV50_KIND_RGB565 = 6,
    FF_IV50_KIND_RGB555 = 7,
    FF_IV50_KIND_RGB8 = 8,
    FF_IV50_KIND_COUNT = 9
};

// Allowlisted `AVPixelFormat` numeric values (libavutil 61) indexed by kind.
static const int32_t k_iv50_av_formats[FF_IV50_KIND_COUNT] = {
    0,   // YV12  -> AV_PIX_FMT_YUV420P
    1,   // YUY2  -> AV_PIX_FMT_YUYV422
    7,   // NV11  -> AV_PIX_FMT_YUV411P
    23,  // NV12  -> AV_PIX_FMT_NV12
    121, // RGB32 -> AV_PIX_FMT_BGR0
    3,   // RGB24 -> AV_PIX_FMT_BGR24
    37,  // RGB565 -> AV_PIX_FMT_RGB565LE
    39,  // RGB555 -> AV_PIX_FMT_RGB555LE
    20,  // RGB8  -> AV_PIX_FMT_RGB8
};

// Verified FFmpeg 9.0.1 struct offsets (matching `scripts/build_ffmpeg.sh`).
// AVFrame (424 bytes)
#define FF_AVFRAME_DATA_OFF ((size_t)0)
#define FF_AVFRAME_LINESIZE_OFF ((size_t)64)
#define FF_AVFRAME_EXTENDED_DATA_OFF ((size_t)96)
#define FF_AVFRAME_WIDTH_OFF ((size_t)104)
#define FF_AVFRAME_HEIGHT_OFF ((size_t)108)
#define FF_AVFRAME_NB_SAMPLES_OFF ((size_t)112)
#define FF_AVFRAME_FORMAT_OFF ((size_t)116)
#define FF_AVFRAME_PTS_OFF ((size_t)136)
#define FF_AVFRAME_SAMPLE_RATE_OFF ((size_t)180)
#define FF_AVFRAME_CH_LAYOUT_OFF ((size_t)384)

// AVPacket (104 bytes)
#define FF_AVPACKET_PTS_OFF ((size_t)8)
#define FF_AVPACKET_DATA_OFF ((size_t)24)

// AVCodecContext (864 bytes)
#define FF_AVCODECCTX_CODEC_TAG_OFF ((size_t)28)
#define FF_AVCODECCTX_BIT_RATE_OFF ((size_t)56)
#define FF_AVCODECCTX_EXTRADATA_OFF ((size_t)72)
#define FF_AVCODECCTX_EXTRADATA_SIZE_OFF ((size_t)80)
#define FF_AVCODECCTX_PKT_TIMEBASE_OFF ((size_t)92)
#define FF_AVCODECCTX_WIDTH_OFF ((size_t)112)
#define FF_AVCODECCTX_HEIGHT_OFF ((size_t)116)
#define FF_AVCODECCTX_SAMPLE_RATE_OFF ((size_t)344)
#define FF_AVCODECCTX_CH_LAYOUT_OFF ((size_t)352)
#define FF_AVCODECCTX_BLOCK_ALIGNMENT_OFF ((size_t)380)
#define FF_AVCODECCTX_CODED_BITS_OFF ((size_t)648)
#define FF_AVCODECCTX_THREAD_COUNT_OFF ((size_t)656)

// Exact runtime license string required on every loaded FFmpeg dylib.
static const char k_required_license[] = "LGPL version 2.1 or later";

typedef struct {
    int32_t order;
    int32_t nb_channels;
    uint64_t u_and_opaque[2];
} FfChannelLayout;

_Static_assert(sizeof(FfChannelLayout) == 24, "FfChannelLayout ABI size mismatch");

typedef struct {
    int32_t num;
    int32_t den;
} FfRational;

_Static_assert(sizeof(FfRational) == 8, "FfRational ABI size mismatch");

// ---------------------------------------------------------------------------
// Strict-aliasing-safe unaligned struct field helpers
// ---------------------------------------------------------------------------

static inline int32_t ff_rd_i32(const void *base, size_t off) {
    int32_t v = 0;
    memcpy(&v, (const uint8_t *)base + off, sizeof(v));
    return v;
}

static inline uint32_t ff_rd_u32(const void *base, size_t off) {
    uint32_t v = 0;
    memcpy(&v, (const uint8_t *)base + off, sizeof(v));
    return v;
}

static inline int64_t ff_rd_i64(const void *base, size_t off) {
    int64_t v = 0;
    memcpy(&v, (const uint8_t *)base + off, sizeof(v));
    return v;
}

static inline void *ff_rd_ptr(const void *base, size_t off) {
    void *p = NULL;
    memcpy(&p, (const uint8_t *)base + off, sizeof(p));
    return p;
}

static inline void ff_wr_i32(void *base, size_t off, int32_t v) {
    memcpy((uint8_t *)base + off, &v, sizeof(v));
}

static inline void ff_wr_u32(void *base, size_t off, uint32_t v) {
    memcpy((uint8_t *)base + off, &v, sizeof(v));
}

static inline void ff_wr_i64(void *base, size_t off, int64_t v) {
    memcpy((uint8_t *)base + off, &v, sizeof(v));
}

static inline void ff_wr_ptr(void *base, size_t off, const void *p) {
    memcpy((uint8_t *)base + off, &p, sizeof(p));
}

static inline uint32_t ff_next_mult_u32(uint32_t v, uint32_t m) {
    return ((v + (m - 1u)) / m) * m;
}

static inline size_t ff_next_mult_sz(size_t v, size_t m) {
    return ((v + (m - 1u)) / m) * m;
}

static inline uint32_t ff_div_ceil_u32(uint32_t v, uint32_t d) {
    return (v + (d - 1u)) / d;
}

static inline uint32_t ff_next_gen(uint32_t g) {
    uint32_t n = g + 1u;
    return n == 0u ? 1u : n;
}

// ---------------------------------------------------------------------------
// Dynamic FFmpeg 9.0.1 API table (strictly opt-in via PORT_FFMPEG_LIB_DIR)
// ---------------------------------------------------------------------------

typedef uint32_t (*fn_ff_version)(void);
typedef const char *(*fn_ff_license)(void);

typedef void *(*fn_av_mallocz)(size_t);
typedef void *(*fn_av_frame_alloc)(void);
typedef void (*fn_av_frame_free)(void **);
typedef void (*fn_av_frame_unref)(void *);
typedef void (*fn_av_channel_layout_default)(FfChannelLayout *, int32_t);

typedef const void *(*fn_avcodec_find_decoder)(int32_t);
typedef void *(*fn_avcodec_alloc_context3)(const void *);
typedef void (*fn_avcodec_free_context)(void **);
typedef int32_t (*fn_avcodec_open2)(void *, const void *, void **);
typedef int32_t (*fn_avcodec_send_packet)(void *, const void *);
typedef int32_t (*fn_avcodec_receive_frame)(void *, void *);
typedef void *(*fn_av_packet_alloc)(void);
typedef void (*fn_av_packet_free)(void **);
typedef void (*fn_av_packet_unref)(void *);
typedef int32_t (*fn_av_new_packet)(void *, int32_t);

typedef void *(*fn_sws_getContext)(
    int32_t, int32_t, int32_t, int32_t, int32_t, int32_t, int32_t,
    void *, void *, const double *
);
typedef int32_t (*fn_sws_scale)(
    void *, const uint8_t *const *, const int32_t *, int32_t, int32_t,
    uint8_t *const *, const int32_t *
);
typedef void (*fn_sws_freeContext)(void *);

typedef int32_t (*fn_swr_alloc_set_opts2)(
    void **, const FfChannelLayout *, int32_t, int32_t,
    const FfChannelLayout *, int32_t, int32_t, int32_t, void *
);
typedef int32_t (*fn_swr_init)(void *);
typedef int32_t (*fn_swr_convert)(
    void *, uint8_t **, int32_t, const uint8_t *const *, int32_t
);
typedef void (*fn_swr_free)(void **);

typedef struct {
    // libavutil
    fn_av_mallocz av_mallocz;
    fn_av_frame_alloc av_frame_alloc;
    fn_av_frame_free av_frame_free;
    fn_av_frame_unref av_frame_unref;
    fn_av_channel_layout_default av_channel_layout_default;

    // libavcodec
    fn_avcodec_find_decoder avcodec_find_decoder;
    fn_avcodec_alloc_context3 avcodec_alloc_context3;
    fn_avcodec_free_context avcodec_free_context;
    fn_avcodec_open2 avcodec_open2;
    fn_avcodec_send_packet avcodec_send_packet;
    fn_avcodec_receive_frame avcodec_receive_frame;
    fn_av_packet_alloc av_packet_alloc;
    fn_av_packet_free av_packet_free;
    fn_av_packet_unref av_packet_unref;
    fn_av_new_packet av_new_packet;

    // libswscale (valid when has_sws is true)
    bool has_sws;
    fn_sws_getContext sws_getContext;
    fn_sws_scale sws_scale;
    fn_sws_freeContext sws_freeContext;

    // libswresample (valid when has_swr is true)
    bool has_swr;
    fn_swr_alloc_set_opts2 swr_alloc_set_opts2;
    fn_swr_init swr_init;
    fn_swr_convert swr_convert;
    fn_swr_free swr_free;
} FfApi;

typedef struct {
    bool core_loaded;
    char raw_dir[PATH_MAX];
    char canon_dir[PATH_MAX];
    char lib_parent[PATH_MAX];
    void *h_util;
    void *h_codec;
    void *h_sws;
    void *h_swr;
    FfApi api;
} FfLoaderState;

static pthread_mutex_t g_ff_mu = PTHREAD_MUTEX_INITIALIZER;
static FfLoaderState g_ff;

#define FF_LOAD_SYM(handle, dst, sym_name)      \
    do {                                        \
        void *_p = dlsym((handle), (sym_name)); \
        (dst) = NULL;                           \
        if (_p != NULL) {                       \
            memcpy(&(dst), &_p, sizeof(dst));   \
        }                                       \
    } while (0)

static bool ff_parent_dir(const char *canon_file, char out[PATH_MAX]) {
    const char *slash = strrchr(canon_file, '/');
    if (slash == NULL) {
        return false;
    }
    size_t len = (slash == canon_file) ? 1u : (size_t)(slash - canon_file);
    if (len >= PATH_MAX) {
        return false;
    }
    memcpy(out, canon_file, len);
    out[len] = '\0';
    return true;
}

static bool ff_file_exists_in_dir(const char *canon_dir, const char *filename) {
    char joined[PATH_MAX];
    int n = snprintf(joined, sizeof(joined), "%s/%s", canon_dir, filename);
    if (n <= 0 || (size_t)n >= sizeof(joined)) {
        return false;
    }
    struct stat st;
    return lstat(joined, &st) == 0;
}

static void *ff_open_checked_dylib(
    const char *canon_dir,
    const char *filename,
    const char *ver_sym,
    uint32_t want_major,
    const char *lic_sym,
    const char *expected_parent,
    char out_parent[PATH_MAX]
) {
    char joined[PATH_MAX];
    int n = snprintf(joined, sizeof(joined), "%s/%s", canon_dir, filename);
    if (n <= 0 || (size_t)n >= sizeof(joined)) {
        return NULL;
    }
    char canon_lib[PATH_MAX];
    if (realpath(joined, canon_lib) == NULL) {
        return NULL;
    }
    struct stat st;
    if (lstat(canon_lib, &st) != 0 || !S_ISREG(st.st_mode)) {
        return NULL;
    }
    char parent[PATH_MAX];
    if (!ff_parent_dir(canon_lib, parent)) {
        return NULL;
    }
    if (expected_parent != NULL && strcmp(parent, expected_parent) != 0) {
        return NULL;
    }
    void *h = dlopen(canon_lib, RTLD_LAZY | RTLD_LOCAL);
    if (h == NULL) {
        return NULL;
    }
    fn_ff_version fn_ver = NULL;
    fn_ff_license fn_lic = NULL;
    FF_LOAD_SYM(h, fn_ver, ver_sym);
    FF_LOAD_SYM(h, fn_lic, lic_sym);
    if (fn_ver == NULL || fn_lic == NULL) {
        dlclose(h);
        return NULL;
    }
    if ((fn_ver() >> 16u) != want_major) {
        dlclose(h);
        return NULL;
    }
    const char *lic = fn_lic();
    if (lic == NULL || strcmp(lic, k_required_license) != 0) {
        dlclose(h);
        return NULL;
    }
    if (out_parent != NULL) {
        memcpy(out_parent, parent, PATH_MAX);
    }
    return h;
}

static bool ff_load_swscale_into(
    const char *canon_dir,
    const char *expected_parent,
    void **out_handle,
    FfApi *api
) {
    void *h = ff_open_checked_dylib(
        canon_dir,
        "libswscale.10.dylib",
        "swscale_version",
        FF_MAJOR_SWSCALE,
        "swscale_license",
        expected_parent,
        NULL
    );
    if (h == NULL) {
        return false;
    }
    fn_sws_getContext p_get = NULL;
    fn_sws_scale p_scale = NULL;
    fn_sws_freeContext p_free = NULL;
    FF_LOAD_SYM(h, p_get, "sws_getContext");
    FF_LOAD_SYM(h, p_scale, "sws_scale");
    FF_LOAD_SYM(h, p_free, "sws_freeContext");
    if (p_get == NULL || p_scale == NULL || p_free == NULL) {
        dlclose(h);
        return false;
    }
    *out_handle = h;
    api->sws_getContext = p_get;
    api->sws_scale = p_scale;
    api->sws_freeContext = p_free;
    api->has_sws = true;
    return true;
}

static bool ff_load_swresample_into(
    const char *canon_dir,
    const char *expected_parent,
    void **out_handle,
    FfApi *api
) {
    void *h = ff_open_checked_dylib(
        canon_dir,
        "libswresample.7.dylib",
        "swresample_version",
        FF_MAJOR_SWRESAMPLE,
        "swresample_license",
        expected_parent,
        NULL
    );
    if (h == NULL) {
        return false;
    }
    fn_swr_alloc_set_opts2 p_opts = NULL;
    fn_swr_init p_init = NULL;
    fn_swr_convert p_conv = NULL;
    fn_swr_free p_free = NULL;
    FF_LOAD_SYM(h, p_opts, "swr_alloc_set_opts2");
    FF_LOAD_SYM(h, p_init, "swr_init");
    FF_LOAD_SYM(h, p_conv, "swr_convert");
    FF_LOAD_SYM(h, p_free, "swr_free");
    if (p_opts == NULL || p_init == NULL || p_conv == NULL || p_free == NULL) {
        dlclose(h);
        return false;
    }
    *out_handle = h;
    api->swr_alloc_set_opts2 = p_opts;
    api->swr_init = p_init;
    api->swr_convert = p_conv;
    api->swr_free = p_free;
    api->has_swr = true;
    return true;
}

// Resolve `PORT_FFMPEG_LIB_DIR` and return a snapshot of `FfApi` by value so
// callers outside `g_ff_mu` never race with lazy `swscale`/`swresample` init.
static bool ff_ensure_api(bool need_sws, bool need_swr, FfApi *out_api) {
    memset(out_api, 0, sizeof(*out_api));
    pthread_mutex_lock(&g_ff_mu);

    const char *env_dir = getenv("PORT_FFMPEG_LIB_DIR");
    if (env_dir == NULL || env_dir[0] != '/') {
        pthread_mutex_unlock(&g_ff_mu);
        return false;
    }
    size_t env_len = strlen(env_dir);
    if (env_len >= PATH_MAX) {
        pthread_mutex_unlock(&g_ff_mu);
        return false;
    }

    char canon_dir[PATH_MAX];
    if (g_ff.core_loaded && strcmp(env_dir, g_ff.raw_dir) == 0) {
        memcpy(canon_dir, g_ff.canon_dir, PATH_MAX);
    } else {
        if (realpath(env_dir, canon_dir) == NULL) {
            pthread_mutex_unlock(&g_ff_mu);
            return false;
        }
        struct stat dst;
        if (stat(canon_dir, &dst) != 0 || !S_ISDIR(dst.st_mode)) {
            pthread_mutex_unlock(&g_ff_mu);
            return false;
        }
    }

    if (g_ff.core_loaded) {
        if (strcmp(canon_dir, g_ff.canon_dir) != 0) {
            // Do not mix a second FFmpeg installation into the same process.
            pthread_mutex_unlock(&g_ff_mu);
            return false;
        }
        if (need_sws && !g_ff.api.has_sws) {
            if (!ff_load_swscale_into(g_ff.canon_dir, g_ff.lib_parent, &g_ff.h_sws, &g_ff.api)) {
                pthread_mutex_unlock(&g_ff_mu);
                return false;
            }
        }
        if (need_swr && !g_ff.api.has_swr) {
            if (!ff_load_swresample_into(g_ff.canon_dir, g_ff.lib_parent, &g_ff.h_swr, &g_ff.api)) {
                pthread_mutex_unlock(&g_ff_mu);
                return false;
            }
        }
        *out_api = g_ff.api;
        pthread_mutex_unlock(&g_ff_mu);
        return true;
    }

    // Fresh load into a staged state; close every opened handle on any failure
    // so failed probes (e.g. GPL/nonfree or missing dylib) never poison state.
    FfApi api;
    memset(&api, 0, sizeof(api));
    char lib_parent[PATH_MAX];
    void *h_util = NULL;
    void *h_swr = NULL;
    void *h_codec = NULL;
    void *h_sws = NULL;

    h_util = ff_open_checked_dylib(
        canon_dir,
        "libavutil.61.dylib",
        "avutil_version",
        FF_MAJOR_AVUTIL,
        "avutil_license",
        NULL,
        lib_parent
    );
    if (h_util == NULL) {
        goto fail;
    }
    FF_LOAD_SYM(h_util, api.av_mallocz, "av_mallocz");
    FF_LOAD_SYM(h_util, api.av_frame_alloc, "av_frame_alloc");
    FF_LOAD_SYM(h_util, api.av_frame_free, "av_frame_free");
    FF_LOAD_SYM(h_util, api.av_frame_unref, "av_frame_unref");
    FF_LOAD_SYM(h_util, api.av_channel_layout_default, "av_channel_layout_default");
    if (api.av_mallocz == NULL || api.av_frame_alloc == NULL ||
        api.av_frame_free == NULL || api.av_frame_unref == NULL ||
        api.av_channel_layout_default == NULL) {
        goto fail;
    }

    // Validate `libswresample.7.dylib` before opening `libavcodec.63.dylib`
    // whenever it is requested or present in `canon_dir` (because `libavcodec`
    // links against `@loader_path/libswresample.7.dylib`).
    if (need_swr || ff_file_exists_in_dir(canon_dir, "libswresample.7.dylib")) {
        if (!ff_load_swresample_into(canon_dir, lib_parent, &h_swr, &api)) {
            goto fail;
        }
    }

    h_codec = ff_open_checked_dylib(
        canon_dir,
        "libavcodec.63.dylib",
        "avcodec_version",
        FF_MAJOR_AVCODEC,
        "avcodec_license",
        lib_parent,
        NULL
    );
    if (h_codec == NULL) {
        goto fail;
    }
    FF_LOAD_SYM(h_codec, api.avcodec_find_decoder, "avcodec_find_decoder");
    FF_LOAD_SYM(h_codec, api.avcodec_alloc_context3, "avcodec_alloc_context3");
    FF_LOAD_SYM(h_codec, api.avcodec_free_context, "avcodec_free_context");
    FF_LOAD_SYM(h_codec, api.avcodec_open2, "avcodec_open2");
    FF_LOAD_SYM(h_codec, api.avcodec_send_packet, "avcodec_send_packet");
    FF_LOAD_SYM(h_codec, api.avcodec_receive_frame, "avcodec_receive_frame");
    FF_LOAD_SYM(h_codec, api.av_packet_alloc, "av_packet_alloc");
    FF_LOAD_SYM(h_codec, api.av_packet_free, "av_packet_free");
    FF_LOAD_SYM(h_codec, api.av_packet_unref, "av_packet_unref");
    FF_LOAD_SYM(h_codec, api.av_new_packet, "av_new_packet");
    if (api.avcodec_find_decoder == NULL || api.avcodec_alloc_context3 == NULL ||
        api.avcodec_free_context == NULL || api.avcodec_open2 == NULL ||
        api.avcodec_send_packet == NULL || api.avcodec_receive_frame == NULL ||
        api.av_packet_alloc == NULL || api.av_packet_free == NULL ||
        api.av_packet_unref == NULL || api.av_new_packet == NULL) {
        goto fail;
    }

    if (need_sws) {
        if (!ff_load_swscale_into(canon_dir, lib_parent, &h_sws, &api)) {
            goto fail;
        }
    }

    g_ff.core_loaded = true;
    memcpy(g_ff.raw_dir, env_dir, env_len + 1u);
    memcpy(g_ff.canon_dir, canon_dir, PATH_MAX);
    memcpy(g_ff.lib_parent, lib_parent, PATH_MAX);
    g_ff.h_util = h_util;
    g_ff.h_codec = h_codec;
    g_ff.h_sws = h_sws;
    g_ff.h_swr = h_swr;
    g_ff.api = api;
    *out_api = api;
    pthread_mutex_unlock(&g_ff_mu);
    return true;

fail:
    if (h_sws != NULL) {
        dlclose(h_sws);
    }
    if (h_codec != NULL) {
        dlclose(h_codec);
    }
    if (h_swr != NULL) {
        dlclose(h_swr);
    }
    if (h_util != NULL) {
        dlclose(h_util);
    }
    pthread_mutex_unlock(&g_ff_mu);
    return false;
}

// ---------------------------------------------------------------------------
// Scope-tagged 16-slot generational spill slab (64 MiB max per entry)
// ---------------------------------------------------------------------------

typedef struct {
    bool live;
    uint32_t gen;
    uint64_t seq;
    uint64_t owner_scope;
    uint8_t *data;
    size_t len;
} FfSpillSlot;

static pthread_mutex_t g_spill_mu = PTHREAD_MUTEX_INITIALIZER;
static FfSpillSlot g_spill[FF_SPILL_MAX];
static uint64_t g_spill_seq = 0u;

// Takes ownership of `owned_buf` (always stored or freed). Returns 0 on failure.
static uint64_t ff_spill_put_owned(uint64_t scope, uint8_t *owned_buf, size_t len) {
    if (owned_buf == NULL || len == 0u || len > FF_SPILL_MAX_BYTES) {
        free(owned_buf);
        return 0u;
    }
    pthread_mutex_lock(&g_spill_mu);
    int32_t pick = -1;
    uint64_t oldest_same = UINT64_MAX;
    for (uint32_t i = 0u; i < FF_SPILL_MAX; ++i) {
        if (!g_spill[i].live) {
            pick = (int32_t)i;
            break;
        }
        if (g_spill[i].owner_scope == scope && g_spill[i].seq < oldest_same) {
            oldest_same = g_spill[i].seq;
            pick = (int32_t)i;
        }
    }
    if (pick < 0) {
        pthread_mutex_unlock(&g_spill_mu);
        free(owned_buf);
        return 0u;
    }
    FfSpillSlot *s = &g_spill[pick];
    uint8_t *evicted = s->live ? s->data : NULL;
    s->gen = ff_next_gen(s->gen);
    g_spill_seq += 1u;
    s->live = true;
    s->seq = g_spill_seq;
    s->owner_scope = scope;
    s->data = owned_buf;
    s->len = len;
    uint64_t tok = ((uint64_t)s->gen << 16u) | (uint64_t)(uint32_t)pick;
    pthread_mutex_unlock(&g_spill_mu);
    free(evicted);
    return tok;
}

static int32_t ff_emit_or_spill(
    uint64_t scope,
    uint8_t *owned_buf,
    size_t len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep_u64
) {
    if (len > FF_SPILL_MAX_BYTES) {
        free(owned_buf);
        rep_u64[5] = FF_HR_E_OUTOFMEMORY;
        return ASPF_FFMPEG_OK;
    }
    uint32_t eff_cap = (out_buf != NULL) ? out_cap : 0u;
    rep_u64[4] = (uint64_t)len;
    rep_u64[5] = FF_HR_S_OK;
    if (len <= (size_t)eff_cap) {
        if (len > 0u) {
            memcpy(out_buf, owned_buf, len);
        }
        free(owned_buf);
        return ASPF_FFMPEG_OK;
    }
    uint64_t tok = ff_spill_put_owned(scope, owned_buf, len);
    rep_u64[3] = tok;
    if (tok == 0u) {
        rep_u64[5] = FF_HR_E_OUTOFMEMORY;
    }
    return ASPF_FFMPEG_BUFFER_TOO_SMALL;
}

static int32_t ff_op_spill(
    uint64_t scope,
    uint64_t tok,
    uint64_t offset,
    uint64_t mode,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep_u64
) {
    if (mode > 1u) {
        return ASPF_FFMPEG_INVALID_ARG;
    }
    uint64_t idx = tok & UINT64_C(0xFFFF);
    uint64_t gen = tok >> 16u;
    if (gen == 0u || gen > UINT32_MAX || idx >= FF_SPILL_MAX) {
        return (mode == 1u) ? ASPF_FFMPEG_OK : ASPF_FFMPEG_NOT_FOUND;
    }
    pthread_mutex_lock(&g_spill_mu);
    FfSpillSlot *s = &g_spill[idx];
    if (!s->live || s->gen != (uint32_t)gen || s->owner_scope != scope) {
        pthread_mutex_unlock(&g_spill_mu);
        return (mode == 1u) ? ASPF_FFMPEG_OK : ASPF_FFMPEG_NOT_FOUND;
    }
    if (mode == 1u) {
        uint8_t *dead = s->data;
        s->data = NULL;
        s->len = 0u;
        s->owner_scope = 0u;
        s->live = false;
        pthread_mutex_unlock(&g_spill_mu);
        free(dead);
        return ASPF_FFMPEG_OK;
    }
    if (offset > s->len) {
        pthread_mutex_unlock(&g_spill_mu);
        return ASPF_FFMPEG_INVALID_ARG;
    }
    uint32_t eff_cap = (out_buf != NULL) ? out_cap : 0u;
    size_t avail = s->len - (size_t)offset;
    size_t copy_n = avail < (size_t)eff_cap ? avail : (size_t)eff_cap;
    if (copy_n > 0u) {
        memcpy(out_buf, s->data + offset, copy_n);
    }
    size_t total = s->len;
    size_t rem = avail - copy_n;
    uint8_t *dead = NULL;
    if (rem == 0u && (avail == 0u || copy_n > 0u)) {
        dead = s->data;
        s->data = NULL;
        s->len = 0u;
        s->owner_scope = 0u;
        s->live = false;
    }
    pthread_mutex_unlock(&g_spill_mu);
    free(dead);
    rep_u64[0] = (uint64_t)total;
    rep_u64[1] = (rem > 0u) ? 1u : 0u;
    rep_u64[4] = (uint64_t)copy_n;
    return ASPF_FFMPEG_OK;
}

// ---------------------------------------------------------------------------
// Scope-tagged 64-slot generational decoder handle slab
// ---------------------------------------------------------------------------

enum {
    FF_KIND_NONE = 0,
    FF_KIND_IV50 = 1,
    FF_KIND_WMA = 2
};

typedef struct {
    FfApi api;
    uint8_t kind;
    void *ctx;
    void *frame;
    void *packet;
    // WMA state
    uint16_t wma_bits;
    uint16_t wma_channels;
    uint32_t wma_rate;
    int32_t wma_out_fmt;
    bool wma_has_next_time;
    int64_t wma_next_time;
} FfDecoder;

typedef struct {
    bool active;
    bool busy;
    bool closing;
    uint8_t kind;
    uint32_t gen;
    uint64_t owner_scope;
    FfDecoder *dec;
} FfHandleSlot;

static pthread_mutex_t g_slab_mu = PTHREAD_MUTEX_INITIALIZER;
static FfHandleSlot g_slots[FF_HANDLES_MAX];

static void ff_decoder_destroy(FfDecoder *d) {
    if (d == NULL) {
        return;
    }
    if (d->packet != NULL) {
        d->api.av_packet_free(&d->packet);
    }
    if (d->frame != NULL) {
        d->api.av_frame_free(&d->frame);
    }
    if (d->ctx != NULL) {
        d->api.avcodec_free_context(&d->ctx);
    }
    free(d);
}

static uint64_t ff_slot_insert(uint64_t scope, uint8_t kind, FfDecoder *dec) {
    pthread_mutex_lock(&g_slab_mu);
    for (uint32_t i = 0u; i < FF_HANDLES_MAX; ++i) {
        FfHandleSlot *s = &g_slots[i];
        if (!s->active && !s->busy) {
            s->gen = ff_next_gen(s->gen);
            s->active = true;
            s->busy = false;
            s->closing = false;
            s->kind = kind;
            s->owner_scope = scope;
            s->dec = dec;
            uint64_t h = ((uint64_t)s->gen << 16u) | (uint64_t)i;
            pthread_mutex_unlock(&g_slab_mu);
            return h;
        }
    }
    pthread_mutex_unlock(&g_slab_mu);
    return 0u;
}

static int32_t ff_slot_acquire(
    uint64_t scope,
    uint64_t handle,
    uint8_t want_kind,
    uint32_t *out_idx,
    FfDecoder **out_dec
) {
    *out_idx = 0u;
    *out_dec = NULL;
    uint64_t idx = handle & UINT64_C(0xFFFF);
    uint64_t gen = handle >> 16u;
    if (gen == 0u || gen > UINT32_MAX || idx >= FF_HANDLES_MAX) {
        return ASPF_FFMPEG_NOT_FOUND;
    }
    pthread_mutex_lock(&g_slab_mu);
    FfHandleSlot *s = &g_slots[idx];
    if (!s->active || s->closing || s->gen != (uint32_t)gen ||
        s->owner_scope != scope || s->kind != want_kind || s->dec == NULL) {
        pthread_mutex_unlock(&g_slab_mu);
        return ASPF_FFMPEG_NOT_FOUND;
    }
    if (s->busy) {
        pthread_mutex_unlock(&g_slab_mu);
        return ASPF_FFMPEG_BUSY_REENTRANT;
    }
    s->busy = true;
    *out_idx = (uint32_t)idx;
    *out_dec = s->dec;
    pthread_mutex_unlock(&g_slab_mu);
    return ASPF_FFMPEG_OK;
}

static void ff_slot_release(uint32_t idx) {
    FfDecoder *dead = NULL;
    pthread_mutex_lock(&g_slab_mu);
    FfHandleSlot *s = &g_slots[idx];
    s->busy = false;
    if (s->closing) {
        dead = s->dec;
        s->dec = NULL;
        s->active = false;
        s->closing = false;
        s->kind = FF_KIND_NONE;
        s->owner_scope = 0u;
    }
    pthread_mutex_unlock(&g_slab_mu);
    ff_decoder_destroy(dead);
}

static void ff_slot_close(uint64_t scope, uint64_t handle, uint8_t want_kind) {
    uint64_t idx = handle & UINT64_C(0xFFFF);
    uint64_t gen = handle >> 16u;
    if (gen == 0u || gen > UINT32_MAX || idx >= FF_HANDLES_MAX) {
        return;
    }
    FfDecoder *dead = NULL;
    pthread_mutex_lock(&g_slab_mu);
    FfHandleSlot *s = &g_slots[idx];
    if (s->active && s->gen == (uint32_t)gen &&
        s->owner_scope == scope && s->kind == want_kind) {
        if (s->busy) {
            s->closing = true;
        } else {
            dead = s->dec;
            s->dec = NULL;
            s->active = false;
            s->closing = false;
            s->kind = FF_KIND_NONE;
            s->owner_scope = 0u;
        }
    }
    pthread_mutex_unlock(&g_slab_mu);
    ff_decoder_destroy(dead);
}

// ---------------------------------------------------------------------------
// IV50 subops (`70..=74`)
// ---------------------------------------------------------------------------

static int32_t ff_op_iv50_open(
    uint64_t scope,
    uint64_t width_u,
    uint64_t height_u,
    uint64_t *rep_u64
) {
    FfApi api;
    if (!ff_ensure_api(true, false, &api)) {
        rep_u64[5] = FF_HR_E_FAIL;
        return ASPF_FFMPEG_UNAVAILABLE;
    }
    const void *codec = api.avcodec_find_decoder(FF_CODEC_ID_INDEO5);
    if (codec == NULL) {
        rep_u64[5] = FF_HR_E_FAIL;
        return ASPF_FFMPEG_UNAVAILABLE;
    }
    if (width_u == 0u || width_u > FF_IV50_MAX_DIM ||
        height_u == 0u || height_u > FF_IV50_MAX_DIM) {
        rep_u64[5] = FF_HR_MF_E_INVALIDMEDIATYPE;
        return ASPF_FFMPEG_OK;
    }
    FfDecoder *d = (FfDecoder *)calloc(1u, sizeof(*d));
    if (d == NULL) {
        rep_u64[5] = FF_HR_E_OUTOFMEMORY;
        return ASPF_FFMPEG_OK;
    }
    d->api = api;
    d->kind = FF_KIND_IV50;
    d->ctx = api.avcodec_alloc_context3(codec);
    d->frame = api.av_frame_alloc();
    d->packet = api.av_packet_alloc();
    if (d->ctx == NULL || d->frame == NULL || d->packet == NULL) {
        ff_decoder_destroy(d);
        rep_u64[5] = FF_HR_E_OUTOFMEMORY;
        return ASPF_FFMPEG_OK;
    }
    FfRational tb = {1, (int32_t)FF_HNS_PER_SEC};
    ff_wr_u32(d->ctx, FF_AVCODECCTX_CODEC_TAG_OFF, FF_FOURCC_IV50);
    memcpy((uint8_t *)d->ctx + FF_AVCODECCTX_PKT_TIMEBASE_OFF, &tb, sizeof(tb));
    ff_wr_i32(d->ctx, FF_AVCODECCTX_THREAD_COUNT_OFF, 1);
    ff_wr_i32(d->ctx, FF_AVCODECCTX_WIDTH_OFF, (int32_t)width_u);
    ff_wr_i32(d->ctx, FF_AVCODECCTX_HEIGHT_OFF, (int32_t)height_u);
    if (api.avcodec_open2(d->ctx, codec, NULL) < 0) {
        ff_decoder_destroy(d);
        rep_u64[5] = FF_HR_MF_E_INVALIDMEDIATYPE;
        return ASPF_FFMPEG_OK;
    }
    uint64_t handle = ff_slot_insert(scope, FF_KIND_IV50, d);
    if (handle == 0u) {
        ff_decoder_destroy(d);
        rep_u64[5] = FF_HR_E_OUTOFMEMORY;
        return ASPF_FFMPEG_OK;
    }
    rep_u64[0] = handle;
    rep_u64[5] = FF_HR_S_OK;
    return ASPF_FFMPEG_OK;
}

static int32_t ff_op_iv50_submit(
    uint64_t scope,
    uint64_t handle,
    uint64_t has_pts,
    uint64_t pts_u,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint64_t *rep_u64
) {
    uint32_t idx = 0u;
    FfDecoder *d = NULL;
    int32_t arc = ff_slot_acquire(scope, handle, FF_KIND_IV50, &idx, &d);
    if (arc != ASPF_FFMPEG_OK) {
        if (arc == ASPF_FFMPEG_NOT_FOUND) {
            rep_u64[5] = FF_HR_E_HANDLE;
        }
        return arc;
    }
    if (in_len == 0u || in_len > FF_MAX_PACKET_BYTES || in_buf == NULL) {
        ff_slot_release(idx);
        rep_u64[5] = FF_HR_E_INVALIDARG;
        return ASPF_FFMPEG_OK;
    }
    d->api.av_packet_unref(d->packet);
    if (d->api.av_new_packet(d->packet, (int32_t)in_len) < 0) {
        ff_slot_release(idx);
        rep_u64[5] = FF_HR_E_OUTOFMEMORY;
        return ASPF_FFMPEG_OK;
    }
    void *dst = ff_rd_ptr(d->packet, FF_AVPACKET_DATA_OFF);
    if (dst == NULL) {
        d->api.av_packet_unref(d->packet);
        ff_slot_release(idx);
        rep_u64[5] = FF_HR_E_OUTOFMEMORY;
        return ASPF_FFMPEG_OK;
    }
    memcpy(dst, in_buf, in_len);
    ff_wr_i64(d->packet, FF_AVPACKET_PTS_OFF, (has_pts != 0u) ? (int64_t)pts_u : FF_AV_NOPTS_VALUE);
    int32_t rc = d->api.avcodec_send_packet(d->ctx, d->packet);
    d->api.av_packet_unref(d->packet);
    if (rc < 0) {
        ff_slot_release(idx);
        rep_u64[5] = FF_HR_MF_E_INVALID_STREAM_DATA;
        return ASPF_FFMPEG_OK;
    }
    rc = d->api.avcodec_receive_frame(d->ctx, d->frame);
    if (rc == -(int32_t)EAGAIN) {
        ff_slot_release(idx);
        rep_u64[0] = 0u;
        rep_u64[5] = FF_HR_S_OK;
        return ASPF_FFMPEG_OK;
    }
    if (rc < 0) {
        ff_slot_release(idx);
        rep_u64[5] = FF_HR_MF_E_INVALID_STREAM_DATA;
        return ASPF_FFMPEG_OK;
    }
    uint32_t fw = ff_rd_u32(d->frame, FF_AVFRAME_WIDTH_OFF);
    uint32_t fh = ff_rd_u32(d->frame, FF_AVFRAME_HEIGHT_OFF);
    if (fw == 0u || fw > FF_IV50_MAX_DIM || fh == 0u || fh > FF_IV50_MAX_DIM) {
        d->api.av_frame_unref(d->frame);
        ff_slot_release(idx);
        rep_u64[5] = FF_HR_MF_E_INVALIDMEDIATYPE;
        return ASPF_FFMPEG_OK;
    }
    ff_slot_release(idx);
    rep_u64[0] = 1u;
    rep_u64[1] = (uint64_t)fw;
    rep_u64[2] = (uint64_t)fh;
    rep_u64[5] = FF_HR_S_OK;
    return ASPF_FFMPEG_OK;
}

static int32_t ff_op_iv50_render(
    uint64_t scope,
    uint64_t handle,
    uint64_t width_u,
    uint64_t height_u,
    uint64_t av_fmt_u,
    uint64_t kind_u,
    uint64_t stride_u,
    uint64_t row_bytes_u,
    uint64_t total_bytes_u,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep_u64
) {
    uint32_t idx = 0u;
    FfDecoder *d = NULL;
    int32_t arc = ff_slot_acquire(scope, handle, FF_KIND_IV50, &idx, &d);
    if (arc != ASPF_FFMPEG_OK) {
        if (arc == ASPF_FFMPEG_NOT_FOUND) {
            rep_u64[5] = FF_HR_E_HANDLE;
        }
        return arc;
    }
    if (kind_u >= FF_IV50_KIND_COUNT ||
        width_u == 0u || width_u > FF_IV50_MAX_DIM ||
        height_u == 0u || height_u > FF_IV50_MAX_DIM) {
        ff_slot_release(idx);
        rep_u64[5] = FF_HR_MF_E_INVALIDMEDIATYPE;
        return ASPF_FFMPEG_OK;
    }
    uint32_t kind = (uint32_t)kind_u;
    if (av_fmt_u > (uint64_t)UINT32_MAX) {
        ff_slot_release(idx);
        rep_u64[5] = FF_HR_MF_E_INVALIDMEDIATYPE;
        return ASPF_FFMPEG_OK;
    }
    int32_t av_fmt = (int32_t)(uint32_t)av_fmt_u;
    if (av_fmt != k_iv50_av_formats[kind]) {
        ff_slot_release(idx);
        rep_u64[5] = FF_HR_MF_E_INVALIDMEDIATYPE;
        return ASPF_FFMPEG_OK;
    }
    uint32_t w = (uint32_t)width_u;
    uint32_t h = (uint32_t)height_u;
    uint32_t exp_row = 0u;
    switch (kind) {
        case FF_IV50_KIND_YV12:
        case FF_IV50_KIND_NV12:
            exp_row = ff_next_mult_u32(w, 2u);
            break;
        case FF_IV50_KIND_YUY2:
            exp_row = ff_next_mult_u32(w, 2u) * 2u;
            break;
        case FF_IV50_KIND_NV11:
            exp_row = ff_next_mult_u32(w, 4u);
            break;
        case FF_IV50_KIND_RGB32:
            exp_row = w * 4u;
            break;
        case FF_IV50_KIND_RGB24:
            exp_row = w * 3u;
            break;
        case FF_IV50_KIND_RGB565:
        case FF_IV50_KIND_RGB555:
            exp_row = w * 2u;
            break;
        case FF_IV50_KIND_RGB8:
            exp_row = w;
            break;
        default:
            ff_slot_release(idx);
            rep_u64[5] = FF_HR_MF_E_INVALIDMEDIATYPE;
            return ASPF_FFMPEG_OK;
    }
    bool yuv = (kind <= FF_IV50_KIND_NV12);
    int32_t stride = (int32_t)(uint32_t)stride_u;
    uint32_t guest_pitch = (stride < 0) ? (uint32_t)(-(int64_t)stride) : (uint32_t)stride;
    if (guest_pitch < exp_row ||
        (yuv && stride < 0) ||
        ((kind == FF_IV50_KIND_YV12 || kind == FF_IV50_KIND_NV12) && (guest_pitch % 2u) != 0u) ||
        (kind == FF_IV50_KIND_NV11 && (guest_pitch % 4u) != 0u) ||
        row_bytes_u != (uint64_t)exp_row) {
        ff_slot_release(idx);
        rep_u64[5] = FF_HR_MF_E_INVALIDMEDIATYPE;
        return ASPF_FFMPEG_OK;
    }
    uint64_t luma_total = (uint64_t)guest_pitch * (uint64_t)h;
    uint64_t exp_total = luma_total;
    if (kind == FF_IV50_KIND_YV12 || kind == FF_IV50_KIND_NV12) {
        exp_total += (uint64_t)guest_pitch * (uint64_t)ff_div_ceil_u32(h, 2u);
    } else if (kind == FF_IV50_KIND_NV11) {
        exp_total += luma_total / 2u;
    }
    if (total_bytes_u != exp_total) {
        ff_slot_release(idx);
        rep_u64[5] = FF_HR_MF_E_INVALIDMEDIATYPE;
        return ASPF_FFMPEG_OK;
    }
    if (exp_total > FF_SPILL_MAX_BYTES) {
        ff_slot_release(idx);
        rep_u64[5] = FF_HR_E_OUTOFMEMORY;
        return ASPF_FFMPEG_OK;
    }

    const uint8_t *planes[8];
    int32_t lines[8];
    memcpy(planes, (const uint8_t *)d->frame + FF_AVFRAME_DATA_OFF, sizeof(planes));
    memcpy(lines, (const uint8_t *)d->frame + FF_AVFRAME_LINESIZE_OFF, sizeof(lines));
    int32_t src_fmt = ff_rd_i32(d->frame, FF_AVFRAME_FORMAT_OFF);
    int32_t src_w = ff_rd_i32(d->frame, FF_AVFRAME_WIDTH_OFF);
    int32_t src_h = ff_rd_i32(d->frame, FF_AVFRAME_HEIGHT_OFF);
    if (planes[0] == NULL) {
        ff_slot_release(idx);
        rep_u64[5] = FF_HR_MF_E_INVALID_STREAM_DATA;
        return ASPF_FFMPEG_OK;
    }
    if (src_fmt < 0 || src_w != (int32_t)w || src_h != (int32_t)h) {
        ff_slot_release(idx);
        rep_u64[5] = FF_HR_MF_E_INVALIDMEDIATYPE;
        return ASPF_FFMPEG_OK;
    }

    size_t row = (size_t)exp_row;
    size_t pitch = ff_next_mult_sz(row, 64u);
    size_t luma_len = (size_t)h * pitch;
    bool planar = (kind == FF_IV50_KIND_YV12 || kind == FF_IV50_KIND_NV11);
    size_t chroma_h = 0u;
    if (kind == FF_IV50_KIND_YV12 || kind == FF_IV50_KIND_NV12) {
        chroma_h = (size_t)ff_div_ceil_u32(h, 2u);
    } else if (kind == FF_IV50_KIND_NV11) {
        chroma_h = (size_t)h;
    }
    size_t chroma_pitch = planar
        ? ff_next_mult_sz(row / (kind == FF_IV50_KIND_NV11 ? 4u : 2u), 64u)
        : pitch;
    size_t chroma_len = chroma_h * chroma_pitch;
    size_t temp_size = luma_len + chroma_len * (planar ? 2u : 1u) + 64u;
    void *temp_raw = NULL;
    if (posix_memalign(&temp_raw, 64u, temp_size) != 0 || temp_raw == NULL) {
        ff_slot_release(idx);
        rep_u64[5] = FF_HR_E_OUTOFMEMORY;
        return ASPF_FFMPEG_OK;
    }
    memset(temp_raw, 0, temp_size);
    uint8_t *temp = (uint8_t *)temp_raw;
    uint8_t *dst[4] = {temp, NULL, NULL, NULL};
    int32_t dst_strides[4] = {(int32_t)pitch, (int32_t)chroma_pitch, (int32_t)chroma_pitch, 0};
    if (chroma_len > 0u) {
        dst[1] = temp + luma_len;
    }
    if (planar) {
        dst[2] = temp + luma_len + chroma_len;
    }

    void *sws = d->api.sws_getContext(
        src_w, src_h, src_fmt,
        (int32_t)w, (int32_t)h, av_fmt,
        FF_SWS_BILINEAR, NULL, NULL, NULL
    );
    if (sws == NULL) {
        free(temp);
        ff_slot_release(idx);
        rep_u64[5] = FF_HR_MF_E_INVALIDMEDIATYPE;
        return ASPF_FFMPEG_OK;
    }
    int32_t rows = d->api.sws_scale(
        sws, planes, lines, 0, (int32_t)h, (uint8_t *const *)dst, dst_strides
    );
    d->api.sws_freeContext(sws);
    ff_slot_release(idx);
    if (rows != (int32_t)h) {
        free(temp);
        rep_u64[5] = FF_HR_E_FAIL;
        return ASPF_FFMPEG_OK;
    }

    size_t out_len = (size_t)exp_total;
    uint8_t *out = (uint8_t *)calloc(1u, out_len > 0u ? out_len : 1u);
    if (out == NULL) {
        free(temp);
        rep_u64[5] = FF_HR_E_OUTOFMEMORY;
        return ASPF_FFMPEG_OK;
    }
    size_t gpitch = (size_t)guest_pitch;
    for (size_t y = 0u; y < (size_t)h; ++y) {
        size_t dest_y = (stride < 0) ? ((size_t)h - 1u - y) : y;
        memcpy(out + dest_y * gpitch, temp + y * pitch, row);
    }
    size_t guest_luma = (size_t)h * gpitch;
    for (size_t y = 0u; y < chroma_h; ++y) {
        size_t u_off = luma_len + y * chroma_pitch;
        size_t v_off = u_off + chroma_len;
        if (kind == FF_IV50_KIND_NV12) {
            memcpy(out + guest_luma + y * gpitch, temp + u_off, row);
        } else if (kind == FF_IV50_KIND_YV12) {
            size_t dest_v = guest_luma + y * (gpitch / 2u);
            size_t dest_u = dest_v + chroma_h * (gpitch / 2u);
            memcpy(out + dest_v, temp + v_off, row / 2u);
            memcpy(out + dest_u, temp + u_off, row / 2u);
        } else if (kind == FF_IV50_KIND_NV11) {
            size_t dest = guest_luma + y * (gpitch / 2u);
            for (size_t x = 0u; x < row / 4u; ++x) {
                out[dest + x * 2u] = temp[u_off + x];
                out[dest + x * 2u + 1u] = temp[v_off + x];
            }
        }
    }
    free(temp);
    return ff_emit_or_spill(scope, out, out_len, out_buf, out_cap, rep_u64);
}

static int32_t ff_op_iv50_consume(uint64_t scope, uint64_t handle) {
    uint32_t idx = 0u;
    FfDecoder *d = NULL;
    int32_t arc = ff_slot_acquire(scope, handle, FF_KIND_IV50, &idx, &d);
    if (arc == ASPF_FFMPEG_BUSY_REENTRANT) {
        return arc;
    }
    if (arc == ASPF_FFMPEG_OK) {
        d->api.av_frame_unref(d->frame);
        ff_slot_release(idx);
    }
    return ASPF_FFMPEG_OK;
}

// ---------------------------------------------------------------------------
// WMA subops (`75..=78`)
// ---------------------------------------------------------------------------

typedef struct {
    uint8_t *data;
    size_t len;
    size_t cap;
} FfPcmBuf;

static bool ff_pcm_reserve(FfPcmBuf *b, size_t extra) {
    if (extra > FF_SPILL_MAX_BYTES || extra > SIZE_MAX - b->len) {
        return false;
    }
    size_t need = b->len + extra;
    if (need > FF_SPILL_MAX_BYTES) {
        return false;
    }
    if (need <= b->cap) {
        return true;
    }
    size_t ncap = (b->cap == 0u) ? 4096u : b->cap;
    while (ncap < need) {
        if (ncap >= FF_SPILL_MAX_BYTES / 2u) {
            ncap = FF_SPILL_MAX_BYTES;
            break;
        }
        ncap *= 2u;
    }
    uint8_t *p = (uint8_t *)realloc(b->data, ncap);
    if (p == NULL) {
        return false;
    }
    b->data = p;
    b->cap = ncap;
    return true;
}

static int32_t ff_op_wma_available(uint64_t *rep_u64) {
    FfApi api;
    if (!ff_ensure_api(false, true, &api)) {
        return ASPF_FFMPEG_UNAVAILABLE;
    }
    if (api.avcodec_find_decoder(FF_CODEC_ID_WMAV2) == NULL) {
        return ASPF_FFMPEG_UNAVAILABLE;
    }
    rep_u64[0] = 1u;
    rep_u64[5] = FF_HR_S_OK;
    return ASPF_FFMPEG_OK;
}

static int32_t ff_op_wma_open(
    uint64_t scope,
    uint64_t a0,
    uint64_t a1,
    uint64_t a2,
    uint64_t a3,
    uint64_t a4,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint64_t *rep_u64
) {
    FfApi api;
    if (!ff_ensure_api(false, true, &api)) {
        rep_u64[5] = FF_HR_E_FAIL;
        return ASPF_FFMPEG_UNAVAILABLE;
    }
    uint16_t format_tag = (uint16_t)(a0 & 0xFFFFu);
    uint16_t channels = (uint16_t)((a0 >> 16u) & 0xFFFFu);
    uint32_t sample_rate = (uint32_t)(a1 & UINT32_MAX);
    uint32_t avg_bytes_per_sec = (uint32_t)(a2 & UINT32_MAX);
    uint16_t block_align = (uint16_t)(a3 & 0xFFFFu);
    uint16_t bits_per_sample = (uint16_t)((a3 >> 16u) & 0xFFFFu);
    uint16_t out_format_tag = (uint16_t)(a4 & 0xFFFFu);
    uint16_t out_bits = (uint16_t)((a4 >> 16u) & 0xFFFFu);

    if (channels == 0u || channels > 8u ||
        a1 > (uint64_t)INT32_MAX || sample_rate == 0u ||
        block_align == 0u ||
        in_len > FF_MAX_EXTRADATA_BYTES ||
        (in_len > 0u && in_buf == NULL)) {
        rep_u64[5] = FF_HR_MF_E_INVALIDMEDIATYPE;
        return ASPF_FFMPEG_OK;
    }
    int32_t codec_id = 0;
    switch (format_tag) {
        case FF_WAVE_FORMAT_MSAUDIO1:
            codec_id = FF_CODEC_ID_WMAV1;
            break;
        case FF_WAVE_FORMAT_WMAUDIO2:
            codec_id = FF_CODEC_ID_WMAV2;
            break;
        case FF_WAVE_FORMAT_WMAUDIO3:
            codec_id = FF_CODEC_ID_WMAPRO;
            break;
        case FF_WAVE_FORMAT_WMAUDIO_LOSSLESS:
            codec_id = FF_CODEC_ID_WMALOSSLESS;
            break;
        default:
            rep_u64[5] = FF_HR_MF_E_INVALIDMEDIATYPE;
            return ASPF_FFMPEG_OK;
    }
    int32_t out_fmt = -1;
    if (out_format_tag == FF_WAVE_FORMAT_PCM && out_bits == 8u) {
        out_fmt = FF_SAMPLE_FMT_U8;
    } else if (out_format_tag == FF_WAVE_FORMAT_PCM && out_bits == 16u) {
        out_fmt = FF_SAMPLE_FMT_S16;
    } else if (out_format_tag == FF_WAVE_FORMAT_PCM && out_bits == 24u) {
        out_fmt = FF_SAMPLE_FMT_S32;
    } else if (out_format_tag == FF_WAVE_FORMAT_IEEE_FLOAT && out_bits == 32u) {
        out_fmt = FF_SAMPLE_FMT_FLT;
    } else {
        rep_u64[5] = FF_HR_MF_E_INVALIDMEDIATYPE;
        return ASPF_FFMPEG_OK;
    }

    const void *codec = api.avcodec_find_decoder(codec_id);
    if (codec == NULL) {
        rep_u64[5] = FF_HR_MF_E_INVALIDMEDIATYPE;
        return ASPF_FFMPEG_OK;
    }
    FfDecoder *d = (FfDecoder *)calloc(1u, sizeof(*d));
    if (d == NULL) {
        rep_u64[5] = FF_HR_E_OUTOFMEMORY;
        return ASPF_FFMPEG_OK;
    }
    d->api = api;
    d->kind = FF_KIND_WMA;
    d->wma_bits = out_bits;
    d->wma_channels = channels;
    d->wma_rate = sample_rate;
    d->wma_out_fmt = out_fmt;
    d->ctx = api.avcodec_alloc_context3(codec);
    d->frame = api.av_frame_alloc();
    d->packet = api.av_packet_alloc();
    if (d->ctx == NULL || d->frame == NULL || d->packet == NULL) {
        ff_decoder_destroy(d);
        rep_u64[5] = FF_HR_E_OUTOFMEMORY;
        return ASPF_FFMPEG_OK;
    }

    FfRational tb = {1, (int32_t)FF_HNS_PER_SEC};
    ff_wr_i64(d->ctx, FF_AVCODECCTX_BIT_RATE_OFF, (int64_t)avg_bytes_per_sec * 8);
    ff_wr_i32(d->ctx, FF_AVCODECCTX_SAMPLE_RATE_OFF, (int32_t)sample_rate);
    ff_wr_i32(d->ctx, FF_AVCODECCTX_BLOCK_ALIGNMENT_OFF, (int32_t)block_align);
    ff_wr_i32(d->ctx, FF_AVCODECCTX_CODED_BITS_OFF, (int32_t)bits_per_sample);
    memcpy((uint8_t *)d->ctx + FF_AVCODECCTX_PKT_TIMEBASE_OFF, &tb, sizeof(tb));
    ff_wr_i32(d->ctx, FF_AVCODECCTX_THREAD_COUNT_OFF, 1);

    FfChannelLayout ch_layout;
    memset(&ch_layout, 0, sizeof(ch_layout));
    api.av_channel_layout_default(&ch_layout, (int32_t)channels);
    memcpy((uint8_t *)d->ctx + FF_AVCODECCTX_CH_LAYOUT_OFF, &ch_layout, sizeof(ch_layout));

    if (in_len > 0u) {
        void *extra = api.av_mallocz((size_t)in_len + FF_INPUT_BUFFER_PADDING_SIZE);
        if (extra == NULL) {
            ff_decoder_destroy(d);
            rep_u64[5] = FF_HR_E_OUTOFMEMORY;
            return ASPF_FFMPEG_OK;
        }
        memcpy(extra, in_buf, in_len);
        ff_wr_ptr(d->ctx, FF_AVCODECCTX_EXTRADATA_OFF, extra);
        ff_wr_i32(d->ctx, FF_AVCODECCTX_EXTRADATA_SIZE_OFF, (int32_t)in_len);
    }
    if (api.avcodec_open2(d->ctx, codec, NULL) < 0) {
        ff_decoder_destroy(d);
        rep_u64[5] = FF_HR_MF_E_INVALIDMEDIATYPE;
        return ASPF_FFMPEG_OK;
    }
    uint64_t handle = ff_slot_insert(scope, FF_KIND_WMA, d);
    if (handle == 0u) {
        ff_decoder_destroy(d);
        rep_u64[5] = FF_HR_E_OUTOFMEMORY;
        return ASPF_FFMPEG_OK;
    }
    rep_u64[0] = handle;
    rep_u64[5] = FF_HR_S_OK;
    return ASPF_FFMPEG_OK;
}

static uint32_t ff_wma_copy_frame(FfDecoder *d, FfPcmBuf *acc) {
    int32_t count = ff_rd_i32(d->frame, FF_AVFRAME_NB_SAMPLES_OFF);
    int32_t rate = ff_rd_i32(d->frame, FF_AVFRAME_SAMPLE_RATE_OFF);
    int32_t src_fmt = ff_rd_i32(d->frame, FF_AVFRAME_FORMAT_OFF);
    FfChannelLayout layout;
    memcpy(&layout, (const uint8_t *)d->frame + FF_AVFRAME_CH_LAYOUT_OFF, sizeof(layout));
    if (count <= 0 || layout.nb_channels != (int32_t)d->wma_channels ||
        rate != (int32_t)d->wma_rate || src_fmt < 0) {
        return FF_HR_MF_E_INVALIDMEDIATYPE;
    }
    uint8_t *const *decoded = (uint8_t *const *)ff_rd_ptr(d->frame, FF_AVFRAME_EXTENDED_DATA_OFF);
    if (decoded == NULL) {
        return FF_HR_MF_E_INVALID_STREAM_DATA;
    }
    size_t swr_sample_bytes = (d->wma_bits == 24u) ? 4u : (size_t)(d->wma_bits / 8u);
    size_t out_sample_bytes = (size_t)(d->wma_bits / 8u);
    size_t total_samples = 0u;
    size_t conv_bytes = 0u;
    size_t pack_bytes = 0u;
    if (__builtin_mul_overflow((size_t)count, (size_t)d->wma_channels, &total_samples) ||
        __builtin_mul_overflow(total_samples, swr_sample_bytes, &conv_bytes) ||
        __builtin_mul_overflow(total_samples, out_sample_bytes, &pack_bytes) ||
        conv_bytes > FF_SPILL_MAX_BYTES) {
        return FF_HR_E_OUTOFMEMORY;
    }
    if (!ff_pcm_reserve(acc, pack_bytes)) {
        return FF_HR_E_OUTOFMEMORY;
    }
    void *swr = NULL;
    int32_t rc = d->api.swr_alloc_set_opts2(
        &swr,
        &layout, d->wma_out_fmt, rate,
        &layout, src_fmt, rate,
        0, NULL
    );
    if (rc < 0 || swr == NULL) {
        d->api.swr_free(&swr);
        return FF_HR_E_FAIL;
    }
    uint8_t *conv = (uint8_t *)calloc(1u, conv_bytes > 0u ? conv_bytes : 1u);
    if (conv == NULL) {
        d->api.swr_free(&swr);
        return FF_HR_E_OUTOFMEMORY;
    }
    uint8_t *out_ptr = conv;
    int32_t got = (d->api.swr_init(swr) < 0)
        ? -1
        : d->api.swr_convert(swr, &out_ptr, count, (const uint8_t *const *)decoded, count);
    d->api.swr_free(&swr);
    if (got != count) {
        free(conv);
        return FF_HR_MF_E_INVALID_STREAM_DATA;
    }
    if (d->wma_bits == 24u) {
        uint8_t *dst = acc->data + acc->len;
        for (size_t i = 0u; i < total_samples; ++i) {
            dst[i * 3u] = conv[i * 4u + 1u];
            dst[i * 3u + 1u] = conv[i * 4u + 2u];
            dst[i * 3u + 2u] = conv[i * 4u + 3u];
        }
    } else if (pack_bytes > 0u) {
        memcpy(acc->data + acc->len, conv, pack_bytes);
    }
    acc->len += pack_bytes;
    free(conv);
    return FF_HR_S_OK;
}

static int32_t ff_op_wma_decode(
    uint64_t scope,
    uint64_t handle,
    uint64_t has_packet_u,
    uint64_t has_time_u,
    uint64_t time_hns_u,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep_u64
) {
    uint32_t idx = 0u;
    FfDecoder *d = NULL;
    int32_t arc = ff_slot_acquire(scope, handle, FF_KIND_WMA, &idx, &d);
    if (arc != ASPF_FFMPEG_OK) {
        if (arc == ASPF_FFMPEG_NOT_FOUND) {
            rep_u64[5] = FF_HR_E_HANDLE;
        }
        return arc;
    }
    bool has_packet = (has_packet_u != 0u);
    bool has_time = (has_time_u != 0u);
    int64_t time_hns = (int64_t)time_hns_u;
    const void *pkt_ptr = NULL;

    if (has_packet) {
        if (in_len == 0u || in_len > FF_MAX_PACKET_BYTES || in_buf == NULL) {
            ff_slot_release(idx);
            rep_u64[5] = FF_HR_E_INVALIDARG;
            return ASPF_FFMPEG_OK;
        }
        d->api.av_packet_unref(d->packet);
        if (d->api.av_new_packet(d->packet, (int32_t)in_len) < 0) {
            ff_slot_release(idx);
            rep_u64[5] = FF_HR_E_OUTOFMEMORY;
            return ASPF_FFMPEG_OK;
        }
        void *dst = ff_rd_ptr(d->packet, FF_AVPACKET_DATA_OFF);
        if (dst == NULL) {
            d->api.av_packet_unref(d->packet);
            ff_slot_release(idx);
            rep_u64[5] = FF_HR_E_OUTOFMEMORY;
            return ASPF_FFMPEG_OK;
        }
        memcpy(dst, in_buf, in_len);
        ff_wr_i64(d->packet, FF_AVPACKET_PTS_OFF, has_time ? time_hns : FF_AV_NOPTS_VALUE);
        pkt_ptr = d->packet;
    }

    int32_t rc = d->api.avcodec_send_packet(d->ctx, pkt_ptr);
    d->api.av_packet_unref(d->packet);
    if (rc == FF_AVERROR_EOF && !has_packet) {
        ff_slot_release(idx);
        rep_u64[0] = 0u;
        rep_u64[5] = FF_HR_S_OK;
        return ASPF_FFMPEG_OK;
    }
    if (rc < 0) {
        ff_slot_release(idx);
        rep_u64[5] = FF_HR_MF_E_INVALID_STREAM_DATA;
        return ASPF_FFMPEG_OK;
    }
    if (!d->wma_has_next_time && has_time) {
        d->wma_has_next_time = true;
        d->wma_next_time = time_hns;
    }

    FfPcmBuf acc = {NULL, 0u, 0u};
    bool has_pts = false;
    int64_t pts = 0;
    for (;;) {
        rc = d->api.avcodec_receive_frame(d->ctx, d->frame);
        if (rc == -(int32_t)EAGAIN || rc == FF_AVERROR_EOF) {
            break;
        }
        if (rc < 0) {
            free(acc.data);
            ff_slot_release(idx);
            rep_u64[5] = FF_HR_MF_E_INVALID_STREAM_DATA;
            return ASPF_FFMPEG_OK;
        }
        int64_t frame_pts = ff_rd_i64(d->frame, FF_AVFRAME_PTS_OFF);
        if (acc.len == 0u && frame_pts != FF_AV_NOPTS_VALUE) {
            has_pts = true;
            pts = frame_pts;
        }
        uint32_t hr = ff_wma_copy_frame(d, &acc);
        d->api.av_frame_unref(d->frame);
        if (hr != FF_HR_S_OK) {
            free(acc.data);
            ff_slot_release(idx);
            rep_u64[5] = hr;
            return ASPF_FFMPEG_OK;
        }
    }

    if (acc.len == 0u) {
        free(acc.data);
        ff_slot_release(idx);
        rep_u64[0] = 0u;
        rep_u64[5] = FF_HR_S_OK;
        return ASPF_FFMPEG_OK;
    }

    size_t frame_bytes = (size_t)(d->wma_bits / 8u) * (size_t)d->wma_channels;
    uint64_t frames = (uint64_t)(acc.len / frame_bytes);
    uint64_t dur_num = 0u;
    int64_t duration = INT64_MAX;
    if (!__builtin_mul_overflow(frames, FF_HNS_PER_SEC, &dur_num)) {
        uint64_t dur_u = dur_num / (uint64_t)d->wma_rate;
        duration = (dur_u > (uint64_t)INT64_MAX) ? INT64_MAX : (int64_t)dur_u;
    }

    bool out_has_time = has_pts || d->wma_has_next_time;
    int64_t out_time = has_pts ? pts : (d->wma_has_next_time ? d->wma_next_time : 0);
    if (out_has_time) {
        int64_t next = 0;
        if (__builtin_add_overflow(out_time, duration, &next)) {
            d->wma_has_next_time = false;
            d->wma_next_time = 0;
        } else {
            d->wma_has_next_time = true;
            d->wma_next_time = next;
        }
    } else {
        d->wma_has_next_time = false;
        d->wma_next_time = 0;
    }
    ff_slot_release(idx);

    rep_u64[0] = UINT64_C(1) | (out_has_time ? UINT64_C(2) : UINT64_C(0));
    rep_u64[1] = (uint64_t)out_time;
    rep_u64[2] = (uint64_t)duration;
    return ff_emit_or_spill(scope, acc.data, acc.len, out_buf, out_cap, rep_u64);
}

// ---------------------------------------------------------------------------
// Public `aspf_runner_` entry points
// ---------------------------------------------------------------------------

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
) {
    if (rep_u64 == NULL) {
        return ASPF_FFMPEG_INVALID_ARG;
    }
    memset(rep_u64, 0, 6u * sizeof(uint64_t));

    switch (subop) {
        case ASPF_FFMPEG_SUBOP_IV50_OPEN:
            return ff_op_iv50_open(scope, a0, a1, rep_u64);
        case ASPF_FFMPEG_SUBOP_IV50_SUBMIT:
            return ff_op_iv50_submit(scope, a0, a1, a2, in_buf, in_len, rep_u64);
        case ASPF_FFMPEG_SUBOP_IV50_RENDER:
            return ff_op_iv50_render(
                scope, a0, a1, a2, a3, a4, a5, a6, a7, out_buf, out_cap, rep_u64
            );
        case ASPF_FFMPEG_SUBOP_IV50_CONSUME:
            return ff_op_iv50_consume(scope, a0);
        case ASPF_FFMPEG_SUBOP_IV50_CLOSE:
            ff_slot_close(scope, a0, FF_KIND_IV50);
            return ASPF_FFMPEG_OK;
        case ASPF_FFMPEG_SUBOP_WMA_AVAILABLE:
            return ff_op_wma_available(rep_u64);
        case ASPF_FFMPEG_SUBOP_WMA_OPEN:
            return ff_op_wma_open(scope, a0, a1, a2, a3, a4, in_buf, in_len, rep_u64);
        case ASPF_FFMPEG_SUBOP_WMA_DECODE:
            return ff_op_wma_decode(
                scope, a0, a1, a2, a3, in_buf, in_len, out_buf, out_cap, rep_u64
            );
        case ASPF_FFMPEG_SUBOP_WMA_CLOSE:
            ff_slot_close(scope, a0, FF_KIND_WMA);
            return ASPF_FFMPEG_OK;
        case ASPF_FFMPEG_SUBOP_SPILL:
            return ff_op_spill(scope, a0, a1, a2, out_buf, out_cap, rep_u64);
        default:
            return ASPF_FFMPEG_NOT_SUPPORTED;
    }
}

void aspf_runner_ffmpeg_clear_scope(uint64_t scope) {
    if (scope == 0u) {
        return;
    }
    FfDecoder *dead_dec[FF_HANDLES_MAX];
    size_t n_dec = 0u;
    pthread_mutex_lock(&g_slab_mu);
    for (uint32_t i = 0u; i < FF_HANDLES_MAX; ++i) {
        FfHandleSlot *s = &g_slots[i];
        if (s->active && s->owner_scope == scope) {
            if (s->busy) {
                s->closing = true;
            } else {
                dead_dec[n_dec++] = s->dec;
                s->dec = NULL;
                s->active = false;
                s->closing = false;
                s->kind = FF_KIND_NONE;
                s->owner_scope = 0u;
            }
        }
    }
    pthread_mutex_unlock(&g_slab_mu);
    for (size_t i = 0u; i < n_dec; ++i) {
        ff_decoder_destroy(dead_dec[i]);
    }

    uint8_t *dead_spill[FF_SPILL_MAX];
    size_t n_spill = 0u;
    pthread_mutex_lock(&g_spill_mu);
    for (uint32_t i = 0u; i < FF_SPILL_MAX; ++i) {
        FfSpillSlot *s = &g_spill[i];
        if (s->live && s->owner_scope == scope) {
            dead_spill[n_spill++] = s->data;
            s->data = NULL;
            s->len = 0u;
            s->owner_scope = 0u;
            s->live = false;
        }
    }
    pthread_mutex_unlock(&g_spill_mu);
    for (size_t i = 0u; i < n_spill; ++i) {
        free(dead_spill[i]);
    }
}

#else

// iOS (`TARGET_OS_IPHONE`) and non-Apple hosts: fail closed with zero `<dlfcn.h>`.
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
) {
    (void)scope;
    (void)subop;
    (void)a0;
    (void)a1;
    (void)a2;
    (void)a3;
    (void)a4;
    (void)a5;
    (void)a6;
    (void)a7;
    (void)in_buf;
    (void)in_len;
    (void)out_buf;
    (void)out_cap;
    if (rep_u64 != NULL) {
        memset(rep_u64, 0, 6u * sizeof(uint64_t));
    }
    return ASPF_FFMPEG_UNAVAILABLE;
}

void aspf_runner_ffmpeg_clear_scope(uint64_t scope) {
    (void)scope;
}

#endif
