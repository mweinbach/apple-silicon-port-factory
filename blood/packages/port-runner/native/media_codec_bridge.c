// SPDX-License-Identifier: MIT OR Apache-2.0
// Native media/codec C11 bridge for `WAVE_OP_DSTORAGE_CODEC_OP` (`0x1605`
// subops `20..=59`) on macOS and iOS, backed by Apple VideoToolbox, CoreVideo,
// CoreMedia, AudioToolbox, and CoreFoundation.
//
// All exported symbols are prefixed `aspf_runner_` (only
// `aspf_runner_media_dispatch` has external linkage). Guest pointers are never
// dereferenced; all handles are bounded, mutex-protected, 16-bit-generational
// slots (`(gen << 16) | idx`, non-zero when valid).

#include "media_codec_bridge.h"

#include <limits.h>
#include <math.h>
#include <pthread.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#if defined(__APPLE__)
#include <AudioToolbox/AudioToolbox.h>
#include <CoreFoundation/CoreFoundation.h>
#include <CoreMedia/CoreMedia.h>
#include <CoreVideo/CoreVideo.h>
#include <TargetConditionals.h>
#include <VideoToolbox/VideoToolbox.h>
#define ASPF_HAVE_APPLE_MEDIA 1
#else
#define ASPF_HAVE_APPLE_MEDIA 0
#endif

// ---------------------------------------------------------------------------
// Constants & HRESULT helpers
// ---------------------------------------------------------------------------

#define ASPF_HR_S_OK UINT32_C(0x00000000)
#define ASPF_HR_E_NOTIMPL UINT32_C(0x80004001)
#define ASPF_HR_E_FAIL UINT32_C(0x80004005)
#define ASPF_HR_E_OUTOFMEMORY UINT32_C(0x8007000E)
#define ASPF_HR_E_INVALIDARG UINT32_C(0x80070057)
#define ASPF_HR_MF_E_UNSUPPORTED_BS UINT32_C(0xC00D36C4)
#define ASPF_HR_MF_E_INVALID_FORMAT UINT32_C(0xC00D36BE)
#define ASPF_HR_MF_E_NOT_SEEKABLE UINT32_C(0xC00D36D1)
#define ASPF_HR_MF_E_CODEC_NOT_FOUND UINT32_C(0xC00D5212)
#define ASPF_HR_MF_E_INVALIDREQUEST UINT32_C(0xC00D36B2)
#define ASPF_HR_AVIERR_UNSUPPORTED UINT32_C(0x80044065)
#define ASPF_HR_AVIERR_BADFORMAT UINT32_C(0x80044066)
#define ASPF_HR_AVIERR_MEMORY UINT32_C(0x80044067)

#define ASPF_BS_READABLE UINT32_C(0x00000001)
#define ASPF_BS_WRITABLE UINT32_C(0x00000002)
#define ASPF_BS_SEEKABLE UINT32_C(0x00000004)

#define ASPF_AV_CODEC_H264 INT32_C(27)
#define ASPF_AV_CODEC_HEVC INT32_C(173)
#define ASPF_AV_CODEC_MP3 INT32_C(86017)
#define ASPF_AV_CODEC_AAC INT32_C(86018)
#define ASPF_AV_CODEC_MP2 INT32_C(86058)
#define ASPF_AV_CODEC_OPUS INT32_C(86076)

#define ASPF_SLOTS_MAX 256u
#define ASPF_SPILL_MAX 64u
#define ASPF_SPILL_MAX_BYTES (UINT32_C(64) * UINT32_C(1024) * UINT32_C(1024))
#define ASPF_MAX_TRACKS 32u
#define ASPF_MAX_SAMPLES 262144u
#define ASPF_MAX_VIDEO_DIM 16384u
#define ASPF_AUDIO_NO_MORE_DATA ((OSStatus)0x6E6F6461) // 'noda'
#define ASPF_OS_PARAM_ERR ((OSStatus)-50)

static inline uint32_t aspf_make_handle(uint16_t gen, uint16_t idx) {
    return ((uint32_t)gen << 16u) | (uint32_t)idx;
}

static inline uint16_t aspf_next_gen(uint16_t g) {
    uint16_t n = (uint16_t)(g + 1u);
    return n == 0u ? 1u : n;
}

static inline uint16_t aspf_rd16_le(const uint8_t *p) {
    return (uint16_t)((uint32_t)p[0] | ((uint32_t)p[1] << 8u));
}

static inline uint32_t aspf_rd32_le(const uint8_t *p) {
    return (uint32_t)p[0] | ((uint32_t)p[1] << 8u) | ((uint32_t)p[2] << 16u) |
           ((uint32_t)p[3] << 24u);
}

static inline uint16_t aspf_rd16_be(const uint8_t *p) {
    return (uint16_t)(((uint32_t)p[0] << 8u) | (uint32_t)p[1]);
}

static inline uint32_t aspf_rd32_be(const uint8_t *p) {
    return ((uint32_t)p[0] << 24u) | ((uint32_t)p[1] << 16u) | ((uint32_t)p[2] << 8u) |
           (uint32_t)p[3];
}

static inline uint64_t aspf_rd64_be(const uint8_t *p) {
    return ((uint64_t)aspf_rd32_be(p) << 32u) | (uint64_t)aspf_rd32_be(p + 4);
}

static inline uint32_t aspf_fcc(char a, char b, char c, char d) {
    return ((uint32_t)(uint8_t)a << 24u) | ((uint32_t)(uint8_t)b << 16u) |
           ((uint32_t)(uint8_t)c << 8u) | (uint32_t)(uint8_t)d;
}

static inline uint32_t aspf_f32_bits(float v) {
    uint32_t b = 0u;
    memcpy(&b, &v, sizeof(b));
    return b;
}

static inline uint64_t aspf_f64_bits(double v) {
    uint64_t b = 0u;
    memcpy(&b, &v, sizeof(b));
    return b;
}

// ---------------------------------------------------------------------------
// Growable byte builder
// ---------------------------------------------------------------------------

typedef struct {
    uint8_t *data;
    size_t len;
    size_t cap;
    bool oom;
} AspfBuf;

static void buf_free(AspfBuf *b) {
    free(b->data);
    b->data = NULL;
    b->len = 0u;
    b->cap = 0u;
    b->oom = false;
}

static bool buf_reserve(AspfBuf *b, size_t extra) {
    if (b->oom) {
        return false;
    }
    if (extra > SIZE_MAX - b->len) {
        b->oom = true;
        return false;
    }
    size_t need = b->len + extra;
    if (need <= b->cap) {
        return true;
    }
    size_t ncap = b->cap == 0u ? 256u : b->cap;
    while (ncap < need) {
        if (ncap > SIZE_MAX / 2u) {
            ncap = need;
            break;
        }
        ncap *= 2u;
    }
    uint8_t *p = (uint8_t *)realloc(b->data, ncap);
    if (p == NULL) {
        b->oom = true;
        return false;
    }
    b->data = p;
    b->cap = ncap;
    return true;
}

static void buf_push(AspfBuf *b, const void *src, size_t n) {
    if (n == 0u || !buf_reserve(b, n)) {
        return;
    }
    memcpy(b->data + b->len, src, n);
    b->len += n;
}

static void buf_push_u8(AspfBuf *b, uint8_t v) {
    buf_push(b, &v, 1u);
}

static void buf_push_u16_le(AspfBuf *b, uint16_t v) {
    uint8_t t[2] = {(uint8_t)(v & 0xFFu), (uint8_t)((v >> 8u) & 0xFFu)};
    buf_push(b, t, 2u);
}

static void buf_push_u32_le(AspfBuf *b, uint32_t v) {
    uint8_t t[4] = {(uint8_t)(v & 0xFFu), (uint8_t)((v >> 8u) & 0xFFu),
                    (uint8_t)((v >> 16u) & 0xFFu), (uint8_t)((v >> 24u) & 0xFFu)};
    buf_push(b, t, 4u);
}

static void buf_push_u64_le(AspfBuf *b, uint64_t v) {
    uint8_t t[8];
    for (unsigned i = 0u; i < 8u; i++) {
        t[i] = (uint8_t)((v >> (i * 8u)) & 0xFFu);
    }
    buf_push(b, t, 8u);
}

static void buf_push_u16_be(AspfBuf *b, uint16_t v) {
    uint8_t t[2] = {(uint8_t)((v >> 8u) & 0xFFu), (uint8_t)(v & 0xFFu)};
    buf_push(b, t, 2u);
}

static void buf_push_u32_be(AspfBuf *b, uint32_t v) {
    uint8_t t[4] = {(uint8_t)((v >> 24u) & 0xFFu), (uint8_t)((v >> 16u) & 0xFFu),
                    (uint8_t)((v >> 8u) & 0xFFu), (uint8_t)(v & 0xFFu)};
    buf_push(b, t, 4u);
}

static void buf_push_u64_be(AspfBuf *b, uint64_t v) {
    for (int i = 7; i >= 0; i--) {
        buf_push_u8(b, (uint8_t)((v >> ((unsigned)i * 8u)) & 0xFFu));
    }
}

static void buf_push_zeros(AspfBuf *b, size_t n) {
    if (n == 0u || !buf_reserve(b, n)) {
        return;
    }
    memset(b->data + b->len, 0, n);
    b->len += n;
}

static void buf_patch_u32_be(AspfBuf *b, size_t off, uint32_t v) {
    if (b->oom || off > b->len || b->len - off < 4u) {
        return;
    }
    b->data[off] = (uint8_t)((v >> 24u) & 0xFFu);
    b->data[off + 1u] = (uint8_t)((v >> 16u) & 0xFFu);
    b->data[off + 2u] = (uint8_t)((v >> 8u) & 0xFFu);
    b->data[off + 3u] = (uint8_t)(v & 0xFFu);
}

// ---------------------------------------------------------------------------
// Bounded spill buffer table (subops 38 = take, 39 = drop)
// ---------------------------------------------------------------------------

typedef struct {
    bool live;
    uint32_t gen;
    uint64_t seq;
    uint8_t *data;
    size_t len;
} AspfSpillSlot;

static pthread_mutex_t g_spill_mu = PTHREAD_MUTEX_INITIALIZER;
static AspfSpillSlot g_spill[ASPF_SPILL_MAX];
static uint64_t g_spill_seq = 0u;

static uint64_t spill_put(const uint8_t *src, size_t len) {
    if (len == 0u || len > ASPF_SPILL_MAX_BYTES) {
        return 0u;
    }
    uint8_t *copy = (uint8_t *)malloc(len);
    if (copy == NULL) {
        return 0u;
    }
    memcpy(copy, src, len);
    pthread_mutex_lock(&g_spill_mu);
    uint32_t pick = 0u;
    bool found_free = false;
    uint64_t oldest = UINT64_MAX;
    for (uint32_t i = 0u; i < ASPF_SPILL_MAX; i++) {
        if (!g_spill[i].live) {
            pick = i;
            found_free = true;
            break;
        }
        if (g_spill[i].seq < oldest) {
            oldest = g_spill[i].seq;
            pick = i;
        }
    }
    if (!found_free) {
        free(g_spill[pick].data);
        g_spill[pick].data = NULL;
    }
    g_spill[pick].gen += 1u;
    if (g_spill[pick].gen == 0u) {
        g_spill[pick].gen = 1u;
    }
    g_spill_seq += 1u;
    g_spill[pick].live = true;
    g_spill[pick].seq = g_spill_seq;
    g_spill[pick].data = copy;
    g_spill[pick].len = len;
    uint64_t tok = ((uint64_t)g_spill[pick].gen << 16u) | (uint64_t)pick;
    pthread_mutex_unlock(&g_spill_mu);
    return tok;
}

static int32_t emit_or_spill(const AspfBuf *b, uint8_t *out_buf, uint32_t out_cap,
                             uint64_t *rep_u64) {
    if (b->oom || b->len > UINT32_MAX) {
        rep_u64[5] = ASPF_HR_E_OUTOFMEMORY;
        return ASPF_MEDIA_INVALID_ARG;
    }
    if (b->len <= (size_t)out_cap) {
        if (b->len > 0u && out_buf != NULL) {
            memcpy(out_buf, b->data, b->len);
        }
        rep_u64[4] = (uint64_t)b->len;
        return ASPF_MEDIA_OK;
    }
    uint64_t tok = spill_put(b->data, b->len);
    rep_u64[3] = tok;
    rep_u64[4] = (uint64_t)b->len;
    return ASPF_MEDIA_BUFFER_TOO_SMALL;
}

static int32_t op_take_spill(uint64_t tok, uint64_t offset, uint64_t flags, uint8_t *out_buf,
                             uint32_t out_cap, uint64_t *rep_u64) {
    uint32_t idx = (uint32_t)(tok & 0xFFFFu);
    uint32_t gen = (uint32_t)(tok >> 16u);
    if (gen == 0u || idx >= ASPF_SPILL_MAX) {
        return ASPF_MEDIA_NOT_FOUND;
    }
    bool keep = (flags & 1u) != 0u;
    pthread_mutex_lock(&g_spill_mu);
    AspfSpillSlot *s = &g_spill[idx];
    if (!s->live || s->gen != gen) {
        pthread_mutex_unlock(&g_spill_mu);
        return ASPF_MEDIA_NOT_FOUND;
    }
    if (offset > s->len) {
        pthread_mutex_unlock(&g_spill_mu);
        return ASPF_MEDIA_INVALID_ARG;
    }
    size_t avail = s->len - (size_t)offset;
    size_t copy_n = avail < (size_t)out_cap ? avail : (size_t)out_cap;
    if (copy_n > 0u && out_buf != NULL) {
        memcpy(out_buf, s->data + offset, copy_n);
    }
    size_t total = s->len;
    size_t rem = avail - copy_n;
    if (!keep && rem == 0u && (avail == 0u || copy_n > 0u)) {
        free(s->data);
        s->data = NULL;
        s->len = 0u;
        s->live = false;
    }
    pthread_mutex_unlock(&g_spill_mu);
    rep_u64[0] = (uint64_t)total;
    rep_u64[1] = (uint64_t)rem;
    rep_u64[4] = (uint64_t)copy_n;
    return ASPF_MEDIA_OK;
}

static int32_t op_drop_spill(uint64_t tok) {
    uint32_t idx = (uint32_t)(tok & 0xFFFFu);
    uint32_t gen = (uint32_t)(tok >> 16u);
    if (gen == 0u || idx >= ASPF_SPILL_MAX) {
        return ASPF_MEDIA_OK;
    }
    pthread_mutex_lock(&g_spill_mu);
    AspfSpillSlot *s = &g_spill[idx];
    if (s->live && s->gen == gen) {
        free(s->data);
        s->data = NULL;
        s->len = 0u;
        s->live = false;
    }
    pthread_mutex_unlock(&g_spill_mu);
    return ASPF_MEDIA_OK;
}

// ---------------------------------------------------------------------------
// Packed EncodedPacket & DecodedVideoFrame helpers
// ---------------------------------------------------------------------------

typedef struct AspfVideoFrameNode {
    struct AspfVideoFrameNode *next;
    uint32_t width;
    uint32_t height;
    bool has_ts;
    bool has_dur;
    int64_t pts;
    int64_t dur;
    uint8_t *y;
    uint8_t *u;
    uint8_t *v;
    size_t y_len;
    size_t uv_len;
} AspfVideoFrameNode;

static void vframe_free(AspfVideoFrameNode *f) {
    if (f == NULL) {
        return;
    }
    free(f->y);
    free(f->u);
    free(f->v);
    free(f);
}

static void vframe_list_free(AspfVideoFrameNode *head) {
    while (head != NULL) {
        AspfVideoFrameNode *n = head->next;
        vframe_free(head);
        head = n;
    }
}

typedef struct AspfEncPktNode {
    struct AspfEncPktNode *next;
    int64_t pts_100ns;
    int64_t dur_100ns;
    uint8_t is_keyframe;
    uint8_t framing;
    uint8_t *data;
    size_t len;
} AspfEncPktNode;

static void epkt_list_free(AspfEncPktNode *head) {
    while (head != NULL) {
        AspfEncPktNode *n = head->next;
        free(head->data);
        free(head);
        head = n;
    }
}

static uint32_t pack_h264_frames(AspfBuf *out, AspfVideoFrameNode *head, bool want_nv12) {
    uint32_t cnt = 0u;
    for (AspfVideoFrameNode *f = head; f != NULL; f = f->next) {
        cnt += 1u;
    }
    buf_push_u32_le(out, cnt);
    for (AspfVideoFrameNode *f = head; f != NULL; f = f->next) {
        uint32_t fl = (want_nv12 ? 1u : 0u) | (f->has_ts ? 2u : 0u) | (f->has_dur ? 4u : 0u);
        buf_push_u32_le(out, f->width);
        buf_push_u32_le(out, f->height);
        buf_push_u32_le(out, fl);
        buf_push_u64_le(out, (uint64_t)f->pts);
        buf_push_u64_le(out, (uint64_t)f->dur);
        if (!want_nv12) {
            buf_push_u32_le(out, (uint32_t)f->y_len);
            buf_push_u32_le(out, (uint32_t)f->uv_len);
            buf_push_u32_le(out, (uint32_t)f->uv_len);
            buf_push(out, f->y, f->y_len);
            buf_push(out, f->u, f->uv_len);
            buf_push(out, f->v, f->uv_len);
        } else {
            size_t total = f->y_len + f->uv_len * 2u;
            buf_push_u32_le(out, (uint32_t)total);
            buf_push(out, f->y, f->y_len);
            if (buf_reserve(out, f->uv_len * 2u)) {
                uint8_t *dst = out->data + out->len;
                for (size_t i = 0u; i < f->uv_len; i++) {
                    dst[i * 2u] = f->u[i];
                    dst[i * 2u + 1u] = f->v[i];
                }
                out->len += f->uv_len * 2u;
            }
        }
    }
    return cnt;
}

static uint32_t pack_enc_packets(AspfBuf *out, AspfEncPktNode *head) {
    uint32_t cnt = 0u;
    for (AspfEncPktNode *p = head; p != NULL; p = p->next) {
        cnt += 1u;
    }
    buf_push_u32_le(out, cnt);
    for (AspfEncPktNode *p = head; p != NULL; p = p->next) {
        buf_push_u64_le(out, (uint64_t)p->pts_100ns);
        buf_push_u64_le(out, (uint64_t)p->dur_100ns);
        buf_push_u8(out, p->is_keyframe);
        buf_push_u8(out, p->framing);
        buf_push_u16_le(out, 0u);
        buf_push_u32_le(out, (uint32_t)p->len);
        buf_push(out, p->data, p->len);
    }
    return cnt;
}

// ---------------------------------------------------------------------------
// MPEG-1/2/2.5 Layer III header & AAC AudioSpecificConfig helpers
// ---------------------------------------------------------------------------

typedef struct {
    uint32_t sample_rate;
    uint16_t channels;
    uint16_t samples_per_frame;
    uint32_t bitrate_bps;
    uint32_t frame_bytes;
    bool mpeg1;
    uint8_t layer; // 1, 2, 3
    uint8_t ver_bits;
} AspfMpegHdr;

static bool parse_mpeg_header(const uint8_t *p, size_t len, AspfMpegHdr *out) {
    if (len < 4u || p[0] != 0xFFu || (p[1] & 0xE0u) != 0xE0u) {
        return false;
    }
    uint8_t ver = (uint8_t)((p[1] >> 3u) & 3u);
    uint8_t lyr = (uint8_t)((p[1] >> 1u) & 3u);
    uint8_t br_idx = (uint8_t)((p[2] >> 4u) & 0x0Fu);
    uint8_t sr_idx = (uint8_t)((p[2] >> 2u) & 3u);
    uint8_t pad = (uint8_t)((p[2] >> 1u) & 1u);
    uint8_t mode = (uint8_t)((p[3] >> 6u) & 3u);
    if (ver == 1u || lyr == 0u || br_idx == 0u || br_idx == 15u || sr_idx == 3u) {
        return false;
    }
    static const uint16_t br_v1_l3[16] = {0,   32,  40,  48,  56,  64,  80,  96,
                                          112, 128, 160, 192, 224, 256, 320, 0};
    static const uint16_t br_v2_l3[16] = {0,  8,  16, 24,  32,  40,  48,  56,
                                          64, 80, 96, 112, 128, 144, 160, 0};
    static const uint16_t br_v1_l2[16] = {0,   32,  48,  56,  64,  80,  96,  112,
                                          128, 160, 192, 224, 256, 320, 384, 0};
    static const uint32_t sr_tbl[4][3] = {
        {11025u, 12000u, 8000u},  // MPEG 2.5
        {0u, 0u, 0u},             // reserved
        {22050u, 24000u, 16000u}, // MPEG 2
        {44100u, 48000u, 32000u}, // MPEG 1
    };
    uint32_t sr = sr_tbl[ver][sr_idx];
    uint8_t layer = (uint8_t)(4u - lyr);
    uint32_t kbps = 0u;
    uint16_t spf = 0u;
    uint32_t fbytes = 0u;
    if (layer == 3u) {
        kbps = (ver == 3u) ? br_v1_l3[br_idx] : br_v2_l3[br_idx];
        spf = (ver == 3u) ? 1152u : 576u;
        fbytes = ((ver == 3u ? 144000u : 72000u) * kbps) / sr + pad;
    } else if (layer == 2u) {
        kbps = (ver == 3u) ? br_v1_l2[br_idx] : br_v2_l3[br_idx];
        spf = 1152u;
        fbytes = (144000u * kbps) / sr + pad;
    } else {
        return false;
    }
    if (fbytes < 4u) {
        return false;
    }
    out->sample_rate = sr;
    out->channels = (mode == 3u) ? 1u : 2u;
    out->samples_per_frame = spf;
    out->bitrate_bps = kbps * 1000u;
    out->frame_bytes = fbytes;
    out->mpeg1 = (ver == 3u);
    out->layer = layer;
    out->ver_bits = ver;
    return true;
}

static size_t skip_id3v2(const uint8_t *p, size_t len) {
    size_t pos = 0u;
    while (len - pos >= 10u && p[pos] == 'I' && p[pos + 1u] == 'D' && p[pos + 2u] == '3') {
        uint8_t flags = p[pos + 5u];
        if ((p[pos + 6u] & 0x80u) || (p[pos + 7u] & 0x80u) || (p[pos + 8u] & 0x80u) ||
            (p[pos + 9u] & 0x80u)) {
            break;
        }
        size_t sz = ((size_t)p[pos + 6u] << 21u) | ((size_t)p[pos + 7u] << 14u) |
                    ((size_t)p[pos + 8u] << 7u) | (size_t)p[pos + 9u];
        size_t total = 10u + sz + ((flags & 0x10u) ? 10u : 0u);
        if (total > len - pos) {
            break;
        }
        pos += total;
    }
    return pos;
}

static bool is_xing_or_vbri_frame(const uint8_t *p, size_t flen, const AspfMpegHdr *h) {
    size_t xoff = h->mpeg1 ? (h->channels == 1u ? 21u : 36u) : (h->channels == 1u ? 13u : 21u);
    if (xoff + 4u <= flen) {
        if ((memcmp(p + xoff, "Xing", 4u) == 0) || (memcmp(p + xoff, "Info", 4u) == 0)) {
            return true;
        }
    }
    if (36u + 4u <= flen && memcmp(p + 36u, "VBRI", 4u) == 0) {
        return true;
    }
    return false;
}

static const uint32_t g_aac_sr[13] = {96000u, 88200u, 64000u, 48000u, 44100u, 32000u, 24000u,
                                      22050u, 16000u, 12000u, 11025u, 8000u,  7350u};

static void build_aac_lc_asc(uint32_t sr, uint16_t ch, uint8_t out[2]) {
    uint8_t sr_idx = 3u; // 48 kHz fallback
    for (uint8_t i = 0u; i < 13u; i++) {
        if (g_aac_sr[i] == sr) {
            sr_idx = i;
            break;
        }
    }
    uint8_t aot = 2u; // AAC-LC
    uint8_t cc = (ch == 0u || ch > 7u) ? 2u : (uint8_t)ch;
    out[0] = (uint8_t)((aot << 3u) | (sr_idx >> 1u));
    out[1] = (uint8_t)(((sr_idx & 1u) << 7u) | (cc << 3u));
}

static void parse_aac_asc(const uint8_t *asc, size_t len, uint32_t *sr_out, uint16_t *ch_out) {
    if (len < 2u) {
        return;
    }
    uint8_t aot = (uint8_t)(asc[0] >> 3u);
    uint8_t sr_idx = (uint8_t)(((asc[0] & 7u) << 1u) | (asc[1] >> 7u));
    uint8_t cc = 0u;
    if (aot != 31u) {
        if (sr_idx < 13u) {
            *sr_out = g_aac_sr[sr_idx];
            cc = (uint8_t)((asc[1] >> 3u) & 0x0Fu);
        } else if (sr_idx == 15u && len >= 5u) {
            *sr_out = ((uint32_t)(asc[1] & 0x7Fu) << 17u) | ((uint32_t)asc[2] << 9u) |
                      ((uint32_t)asc[3] << 1u) | (uint32_t)(asc[4] >> 7u);
            cc = (uint8_t)((asc[4] >> 3u) & 0x0Fu);
        }
    }
    if (cc >= 1u && cc <= 6u) {
        *ch_out = cc;
    } else if (cc == 7u) {
        *ch_out = 8u;
    }
}

static bool read_mp4_desc_len(const uint8_t *p, size_t len, size_t *pos, size_t *out) {
    size_t v = 0u;
    for (int i = 0; i < 4; i++) {
        if (*pos >= len) {
            return false;
        }
        uint8_t b = p[*pos];
        *pos += 1u;
        v = (v << 7u) | (size_t)(b & 0x7Fu);
        if ((b & 0x80u) == 0u) {
            *out = v;
            return true;
        }
    }
    *out = v;
    return true;
}

static bool extract_asc_from_esds(const uint8_t *p, size_t len, uint8_t **out_ptr, size_t *out_len,
                                  uint8_t *oti_out) {
    size_t i = 0u;
    while (i < len) {
        uint8_t tag = p[i++];
        size_t dlen = 0u;
        if (!read_mp4_desc_len(p, len, &i, &dlen) || dlen > len - i) {
            break;
        }
        if (tag == 0x03u) {
            if (dlen < 3u) {
                break;
            }
            uint8_t fl = p[i + 2u];
            size_t sub = i + 3u;
            if ((fl & 0x80u) && sub + 2u <= i + dlen) {
                sub += 2u;
            }
            if ((fl & 0x40u) && sub < i + dlen) {
                size_t ul = p[sub++];
                if (ul <= i + dlen - sub) {
                    sub += ul;
                }
            }
            if ((fl & 0x20u) && sub + 2u <= i + dlen) {
                sub += 2u;
            }
            i = sub;
            continue;
        }
        if (tag == 0x04u) {
            if (dlen < 13u) {
                break;
            }
            if (oti_out != NULL) {
                *oti_out = p[i];
            }
            i += 13u;
            continue;
        }
        if (tag == 0x05u) {
            if (dlen == 0u) {
                return false;
            }
            uint8_t *cp = (uint8_t *)malloc(dlen);
            if (cp == NULL) {
                return false;
            }
            memcpy(cp, p + i, dlen);
            *out_ptr = cp;
            *out_len = dlen;
            return true;
        }
        i += dlen;
    }
    return false;
}

static void build_esds_from_asc(AspfBuf *out, const uint8_t *asc, size_t asc_len,
                                uint32_t avg_bitrate, uint8_t oti) {
    if (asc_len > 120u) {
        asc_len = 120u;
    }
    uint8_t dsi_total = (uint8_t)(2u + asc_len);
    uint8_t dcd_payload = (uint8_t)(13u + (asc_len > 0u ? dsi_total : 0u));
    uint8_t es_payload = (uint8_t)(3u + 2u + dcd_payload + 3u);
    buf_push_u8(out, 0x03u);
    buf_push_u8(out, es_payload);
    buf_push_u16_be(out, 1u); // ES_ID
    buf_push_u8(out, 0u);     // flags
    buf_push_u8(out, 0x04u);
    buf_push_u8(out, dcd_payload);
    buf_push_u8(out, oti);      // 0x40 AAC, 0x6B MP3
    buf_push_u8(out, 0x15u);    // audio streamType
    buf_push_u8(out, 0u);       // bufferSizeDB (24-bit)
    buf_push_u16_be(out, 0u);
    buf_push_u32_be(out, avg_bitrate > 0u ? avg_bitrate : 128000u);
    buf_push_u32_be(out, avg_bitrate > 0u ? avg_bitrate : 128000u);
    if (asc_len > 0u) {
        buf_push_u8(out, 0x05u);
        buf_push_u8(out, (uint8_t)asc_len);
        buf_push(out, asc, asc_len);
    }
    buf_push_u8(out, 0x06u);
    buf_push_u8(out, 1u);
    buf_push_u8(out, 2u);
}

// ---------------------------------------------------------------------------
// Apple VideoToolbox & AudioToolbox codec implementations
// ---------------------------------------------------------------------------

#if ASPF_HAVE_APPLE_MEDIA

typedef struct {
    pthread_mutex_t mu;
    AspfVideoFrameNode *head;
    AspfVideoFrameNode *tail;
    OSStatus last_status;
    uint32_t queued;
} AspfVtDecSink;

static void vt_dec_sink_push(AspfVtDecSink *sink, AspfVideoFrameNode *node) {
    pthread_mutex_lock(&sink->mu);
    if (sink->queued >= 256u) {
        AspfVideoFrameNode *drop = sink->head;
        sink->head = drop->next;
        if (sink->head == NULL) {
            sink->tail = NULL;
        }
        vframe_free(drop);
        sink->queued -= 1u;
    }
    if (sink->tail != NULL) {
        sink->tail->next = node;
    } else {
        sink->head = node;
    }
    sink->tail = node;
    sink->queued += 1u;
    pthread_mutex_unlock(&sink->mu);
}

static AspfVideoFrameNode *vt_dec_sink_take_all(AspfVtDecSink *sink) {
    pthread_mutex_lock(&sink->mu);
    AspfVideoFrameNode *h = sink->head;
    sink->head = NULL;
    sink->tail = NULL;
    sink->queued = 0u;
    pthread_mutex_unlock(&sink->mu);
    return h;
}

static void vt_dec_output_cb(void *refcon, void *frame_refcon, OSStatus status,
                             VTDecodeInfoFlags info_flags, CVImageBufferRef img, CMTime pts,
                             CMTime dur) {
    (void)info_flags;
    if (refcon == NULL) {
        return;
    }
    AspfVtDecSink *sink = (AspfVtDecSink *)refcon;
    pthread_mutex_lock(&sink->mu);
    sink->last_status = status;
    pthread_mutex_unlock(&sink->mu);
    if (status != noErr || img == NULL) {
        return;
    }
    if (CVPixelBufferLockBaseAddress(img, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) {
        return;
    }
    size_t planes = CVPixelBufferGetPlaneCount(img);
    const uint8_t *yp = (const uint8_t *)CVPixelBufferGetBaseAddressOfPlane(img, 0u);
    size_t w = CVPixelBufferGetWidthOfPlane(img, 0u);
    size_t h = CVPixelBufferGetHeightOfPlane(img, 0u);
    size_t ys = CVPixelBufferGetBytesPerRowOfPlane(img, 0u);
    AspfVideoFrameNode *node = NULL;
    if (yp != NULL && w > 0u && h > 0u && w <= ASPF_MAX_VIDEO_DIM && h <= ASPF_MAX_VIDEO_DIM &&
        ys >= w) {
        size_t cw = (w + 1u) / 2u;
        size_t ch = (h + 1u) / 2u;
        size_t y_len = w * h;
        size_t uv_len = cw * ch;
        node = (AspfVideoFrameNode *)calloc(1u, sizeof(*node));
        if (node != NULL) {
            node->y = (uint8_t *)malloc(y_len);
            node->u = (uint8_t *)malloc(uv_len);
            node->v = (uint8_t *)malloc(uv_len);
            if (node->y == NULL || node->u == NULL || node->v == NULL) {
                vframe_free(node);
                node = NULL;
            }
        }
        if (node != NULL) {
            for (size_t r = 0u; r < h; r++) {
                memcpy(node->y + r * w, yp + r * ys, w);
            }
            memset(node->u, 128, uv_len);
            memset(node->v, 128, uv_len);
            bool ok = false;
            if (planes >= 3u) {
                const uint8_t *up = (const uint8_t *)CVPixelBufferGetBaseAddressOfPlane(img, 1u);
                size_t uw = CVPixelBufferGetWidthOfPlane(img, 1u);
                size_t uh = CVPixelBufferGetHeightOfPlane(img, 1u);
                size_t us = CVPixelBufferGetBytesPerRowOfPlane(img, 1u);
                const uint8_t *vp = (const uint8_t *)CVPixelBufferGetBaseAddressOfPlane(img, 2u);
                size_t vw = CVPixelBufferGetWidthOfPlane(img, 2u);
                size_t vh = CVPixelBufferGetHeightOfPlane(img, 2u);
                size_t vs = CVPixelBufferGetBytesPerRowOfPlane(img, 2u);
                if (uw > cw) {
                    uw = cw;
                }
                if (uh > ch) {
                    uh = ch;
                }
                if (vw > cw) {
                    vw = cw;
                }
                if (vh > ch) {
                    vh = ch;
                }
                if (up != NULL && vp != NULL && us >= uw && vs >= vw) {
                    for (size_t r = 0u; r < uh; r++) {
                        memcpy(node->u + r * cw, up + r * us, uw);
                    }
                    for (size_t r = 0u; r < vh; r++) {
                        memcpy(node->v + r * cw, vp + r * vs, vw);
                    }
                    ok = true;
                }
            } else if (planes == 2u) {
                const uint8_t *uvp = (const uint8_t *)CVPixelBufferGetBaseAddressOfPlane(img, 1u);
                size_t uvw = CVPixelBufferGetWidthOfPlane(img, 1u);
                size_t uvh = CVPixelBufferGetHeightOfPlane(img, 1u);
                size_t uvs = CVPixelBufferGetBytesPerRowOfPlane(img, 1u);
                if (uvw > cw) {
                    uvw = cw;
                }
                if (uvh > ch) {
                    uvh = ch;
                }
                if (uvp != NULL && uvs >= uvw * 2u) {
                    for (size_t r = 0u; r < uvh; r++) {
                        const uint8_t *row = uvp + r * uvs;
                        for (size_t c = 0u; c < uvw; c++) {
                            node->u[r * cw + c] = row[c * 2u];
                            node->v[r * cw + c] = row[c * 2u + 1u];
                        }
                    }
                    ok = true;
                }
            }
            if (ok) {
                uintptr_t tag = (uintptr_t)frame_refcon;
                node->width = (uint32_t)w;
                node->height = (uint32_t)h;
                node->y_len = y_len;
                node->uv_len = uv_len;
                node->has_ts = (tag != 0u) && ((pts.flags & kCMTimeFlags_Valid) != 0u);
                node->pts = node->has_ts ? pts.value : 0;
                node->has_dur = ((dur.flags & kCMTimeFlags_Valid) != 0u) && dur.value > 0;
                node->dur = node->has_dur ? dur.value : 0;
            } else {
                vframe_free(node);
                node = NULL;
            }
        }
    }
    CVPixelBufferUnlockBaseAddress(img, kCVPixelBufferLock_ReadOnly);
    if (node != NULL) {
        vt_dec_sink_push(sink, node);
    }
}

static OSStatus vt_dec_create_session(CMVideoFormatDescriptionRef fmt, AspfVtDecSink *sink,
                                      VTDecompressionSessionRef *out_sess) {
    VTDecompressionOutputCallbackRecord cb;
    cb.decompressionOutputCallback = vt_dec_output_cb;
    cb.decompressionOutputRefCon = sink;
    const int32_t fmts[2] = {(int32_t)kCVPixelFormatType_420YpCbCr8Planar,
                             (int32_t)kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange};
    OSStatus last = -1;
    CFDictionaryRef spec = NULL;
#if TARGET_OS_OSX
    const void *skeys[1] = {kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder};
    const void *svals[1] = {kCFBooleanTrue};
    spec = CFDictionaryCreate(kCFAllocatorDefault, skeys, svals, 1,
                              &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
#endif
    for (int i = 0; i < 2; i++) {
        CFNumberRef num =
            CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &fmts[i]);
        const void *keys[1] = {kCVPixelBufferPixelFormatTypeKey};
        const void *vals[1] = {num};
        CFDictionaryRef attrs =
            CFDictionaryCreate(kCFAllocatorDefault, keys, vals, 1,
                               &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
        VTDecompressionSessionRef s = NULL;
        last = VTDecompressionSessionCreate(kCFAllocatorDefault, fmt, spec, attrs, &cb, &s);
        if (attrs != NULL) {
            CFRelease(attrs);
        }
        if (num != NULL) {
            CFRelease(num);
        }
        if (last == noErr && s != NULL) {
            if (spec != NULL) {
                CFRelease(spec);
            }
            *out_sess = s;
            return noErr;
        }
    }
    if (spec != NULL) {
        CFRelease(spec);
    }
    return last;
}

typedef struct {
    bool is_hevc;
    uint8_t nal_len_size;
    uint8_t *cfg_bytes;
    size_t cfg_len;
    CMVideoFormatDescriptionRef fmt;
    VTDecompressionSessionRef sess;
    AspfVtDecSink *sink;
    int64_t next_synth_pts;
    uint8_t *pending_nv12;
    size_t pending_nv12_len;
    uint32_t pending_w;
    uint32_t pending_h;
    uint32_t pending_au_len;
} AspfVtDec;

static void vt_dec_clear_pending(AspfVtDec *d) {
    free(d->pending_nv12);
    d->pending_nv12 = NULL;
    d->pending_nv12_len = 0u;
    d->pending_w = 0u;
    d->pending_h = 0u;
    d->pending_au_len = 0u;
}

static AspfVtDec *vt_dec_new(bool is_hevc) {
    AspfVtDec *d = (AspfVtDec *)calloc(1u, sizeof(*d));
    if (d == NULL) {
        return NULL;
    }
    d->sink = (AspfVtDecSink *)calloc(1u, sizeof(*d->sink));
    if (d->sink == NULL) {
        free(d);
        return NULL;
    }
    pthread_mutex_init(&d->sink->mu, NULL);
    d->is_hevc = is_hevc;
    d->nal_len_size = 4u;
    d->next_synth_pts = 1;
    return d;
}

static void vt_dec_teardown(AspfVtDec *d) {
    if (d->sess != NULL) {
        VTDecompressionSessionInvalidate(d->sess);
        CFRelease(d->sess);
        d->sess = NULL;
    }
    if (d->fmt != NULL) {
        CFRelease(d->fmt);
        d->fmt = NULL;
    }
}

static void vt_dec_free(AspfVtDec *d) {
    if (d == NULL) {
        return;
    }
    vt_dec_teardown(d);
    if (d->sink != NULL) {
        vframe_list_free(vt_dec_sink_take_all(d->sink));
        pthread_mutex_destroy(&d->sink->mu);
        free(d->sink);
    }
    vt_dec_clear_pending(d);
    free(d->cfg_bytes);
    free(d);
}

static OSStatus vt_dec_set_fmt(AspfVtDec *d, CMVideoFormatDescriptionRef fmt,
                               const uint8_t *cfg_tag, size_t cfg_len, uint8_t nls) {
    VTDecompressionSessionRef s = NULL;
    OSStatus st = vt_dec_create_session(fmt, d->sink, &s);
    if (st != noErr) {
        CFRelease(fmt);
        return st;
    }
    uint8_t *cp = NULL;
    if (cfg_len > 0u) {
        cp = (uint8_t *)malloc(cfg_len);
        if (cp != NULL) {
            memcpy(cp, cfg_tag, cfg_len);
        }
    }
    vt_dec_teardown(d);
    free(d->cfg_bytes);
    d->cfg_bytes = cp;
    d->cfg_len = cp != NULL ? cfg_len : 0u;
    d->nal_len_size = nls;
    d->fmt = fmt;
    d->sess = s;
    return noErr;
}

static OSStatus vt_dec_configure_h264(AspfVtDec *d, const uint8_t *sps, size_t sps_len,
                                      const uint8_t *pps, size_t pps_len) {
    if (sps_len == 0u || pps_len == 0u) {
        return ASPF_OS_PARAM_ERR;
    }
    size_t tag_len = 8u + sps_len + pps_len;
    if (d->sess != NULL && d->cfg_len == tag_len && d->cfg_bytes != NULL &&
        aspf_rd32_le(d->cfg_bytes) == (uint32_t)sps_len &&
        aspf_rd32_le(d->cfg_bytes + 4u) == (uint32_t)pps_len &&
        memcmp(d->cfg_bytes + 8u, sps, sps_len) == 0 &&
        memcmp(d->cfg_bytes + 8u + sps_len, pps, pps_len) == 0) {
        return noErr;
    }
    const uint8_t *ptrs[2] = {sps, pps};
    const size_t sizes[2] = {sps_len, pps_len};
    CMVideoFormatDescriptionRef fmt = NULL;
    OSStatus st = CMVideoFormatDescriptionCreateFromH264ParameterSets(
        kCFAllocatorDefault, 2u, ptrs, sizes, 4, &fmt);
    if (st != noErr || fmt == NULL) {
        return st != noErr ? st : -1;
    }
    AspfBuf tag = {0};
    buf_push_u32_le(&tag, (uint32_t)sps_len);
    buf_push_u32_le(&tag, (uint32_t)pps_len);
    buf_push(&tag, sps, sps_len);
    buf_push(&tag, pps, pps_len);
    st = vt_dec_set_fmt(d, fmt, tag.data, tag.len, 4u);
    buf_free(&tag);
    return st;
}

static OSStatus vt_dec_configure_avcc(AspfVtDec *d, const uint8_t *avcc, size_t len) {
    if (len < 7u || avcc[0] != 1u) {
        return ASPF_OS_PARAM_ERR;
    }
    if (d->sess != NULL && d->cfg_len == len && d->cfg_bytes != NULL &&
        memcmp(d->cfg_bytes, avcc, len) == 0) {
        return noErr;
    }
    uint8_t nls = (uint8_t)((avcc[4] & 3u) + 1u);
    if (nls != 1u && nls != 2u && nls != 4u) {
        return ASPF_OS_PARAM_ERR;
    }
    const uint8_t *ptrs[64];
    size_t sizes[64];
    size_t cnt = 0u;
    size_t pos = 5u;
    uint8_t nsps = (uint8_t)(avcc[pos++] & 0x1Fu);
    for (uint8_t i = 0u; i < nsps; i++) {
        if (len - pos < 2u) {
            return ASPF_OS_PARAM_ERR;
        }
        uint16_t sl = aspf_rd16_be(avcc + pos);
        pos += 2u;
        if (sl > len - pos) {
            return ASPF_OS_PARAM_ERR;
        }
        if (sl > 0u && cnt < 64u) {
            ptrs[cnt] = avcc + pos;
            sizes[cnt] = sl;
            cnt += 1u;
        }
        pos += sl;
    }
    if (pos >= len) {
        return ASPF_OS_PARAM_ERR;
    }
    uint8_t npps = avcc[pos++];
    for (uint8_t i = 0u; i < npps; i++) {
        if (len - pos < 2u) {
            return ASPF_OS_PARAM_ERR;
        }
        uint16_t pl = aspf_rd16_be(avcc + pos);
        pos += 2u;
        if (pl > len - pos) {
            return ASPF_OS_PARAM_ERR;
        }
        if (pl > 0u && cnt < 64u) {
            ptrs[cnt] = avcc + pos;
            sizes[cnt] = pl;
            cnt += 1u;
        }
        pos += pl;
    }
    if (cnt == 0u) {
        return ASPF_OS_PARAM_ERR;
    }
    CMVideoFormatDescriptionRef fmt = NULL;
    OSStatus st = CMVideoFormatDescriptionCreateFromH264ParameterSets(
        kCFAllocatorDefault, cnt, ptrs, sizes, (int)nls, &fmt);
    if (st != noErr || fmt == NULL) {
        return st != noErr ? st : -1;
    }
    return vt_dec_set_fmt(d, fmt, avcc, len, nls);
}

static OSStatus vt_dec_configure_hvcc(AspfVtDec *d, const uint8_t *hvcc, size_t len) {
    if (len < 23u) {
        return ASPF_OS_PARAM_ERR;
    }
    uint8_t nls = (uint8_t)((hvcc[21] & 3u) + 1u);
    if (nls != 1u && nls != 2u && nls != 4u) {
        return ASPF_OS_PARAM_ERR;
    }
    const uint8_t *ptrs[64];
    size_t sizes[64];
    size_t cnt = 0u;
    uint8_t narr = hvcc[22];
    size_t pos = 23u;
    for (uint8_t i = 0u; i < narr; i++) {
        if (len - pos < 3u) {
            return ASPF_OS_PARAM_ERR;
        }
        pos += 1u;
        uint16_t nnal = aspf_rd16_be(hvcc + pos);
        pos += 2u;
        for (uint16_t j = 0u; j < nnal; j++) {
            if (len - pos < 2u) {
                return ASPF_OS_PARAM_ERR;
            }
            uint16_t nl = aspf_rd16_be(hvcc + pos);
            pos += 2u;
            if (nl > len - pos) {
                return ASPF_OS_PARAM_ERR;
            }
            if (nl > 0u && cnt < 64u) {
                ptrs[cnt] = hvcc + pos;
                sizes[cnt] = nl;
                cnt += 1u;
            }
            pos += nl;
        }
    }
    if (cnt == 0u) {
        return ASPF_OS_PARAM_ERR;
    }
    CMVideoFormatDescriptionRef fmt = NULL;
    OSStatus st = CMVideoFormatDescriptionCreateFromHEVCParameterSets(
        kCFAllocatorDefault, cnt, ptrs, sizes, (int)nls, NULL, &fmt);
    if (st != noErr || fmt == NULL) {
        return st != noErr ? st : -1;
    }
    return vt_dec_set_fmt(d, fmt, hvcc, len, nls);
}

static bool is_annex_b(const uint8_t *p, size_t len) {
    return (len >= 3u && p[0] == 0u && p[1] == 0u && p[2] == 1u) ||
           (len >= 4u && p[0] == 0u && p[1] == 0u && p[2] == 0u && p[3] == 1u);
}

static OSStatus vt_dec_decode_framed(AspfVtDec *d, const uint8_t *au, size_t au_len, bool has_ts,
                                     int64_t pts_val, bool has_dur, int64_t dur_val,
                                     AspfVideoFrameNode **out_frames) {
    *out_frames = NULL;
    if (d->sess == NULL || d->fmt == NULL || au_len < 2u) {
        return ASPF_OS_PARAM_ERR;
    }
    CMBlockBufferRef bb = NULL;
    OSStatus st = CMBlockBufferCreateWithMemoryBlock(kCFAllocatorDefault, (void *)(uintptr_t)au,
                                                     au_len, kCFAllocatorNull, NULL, 0u, au_len, 0u,
                                                     &bb);
    if (st != noErr || bb == NULL) {
        return st != noErr ? st : -1;
    }
    int64_t use_pts = pts_val;
    if (!has_ts) {
        use_pts = d->next_synth_pts;
        d->next_synth_pts = (d->next_synth_pts > INT64_MAX - 333333) ? 1 : d->next_synth_pts + 333333;
    }
    CMSampleTimingInfo timing;
    timing.duration =
        (has_dur && dur_val > 0) ? CMTimeMake(dur_val, 10000000) : kCMTimeInvalid;
    timing.presentationTimeStamp = CMTimeMake(use_pts, 10000000);
    timing.decodeTimeStamp = kCMTimeInvalid;
    size_t ssz = au_len;
    CMSampleBufferRef sb = NULL;
    st = CMSampleBufferCreateReady(kCFAllocatorDefault, bb, d->fmt, 1, 1, &timing, 1, &ssz, &sb);
    if (st != noErr || sb == NULL) {
        CFRelease(bb);
        return st != noErr ? st : -1;
    }
    pthread_mutex_lock(&d->sink->mu);
    d->sink->last_status = noErr;
    pthread_mutex_unlock(&d->sink->mu);
    void *tag = (void *)(uintptr_t)(has_ts ? 1u : 0u);
    VTDecodeInfoFlags ifl = 0u;
    st = VTDecompressionSessionDecodeFrame(d->sess, sb, 0u, tag, &ifl);
    pthread_mutex_lock(&d->sink->mu);
    OSStatus cbst = d->sink->last_status;
    pthread_mutex_unlock(&d->sink->mu);
    if (st == -12903 || st == -12911 || cbst == -12903 || cbst == -12911) {
        VTDecompressionSessionRef ns = NULL;
        if (vt_dec_create_session(d->fmt, d->sink, &ns) == noErr) {
            VTDecompressionSessionInvalidate(d->sess);
            CFRelease(d->sess);
            d->sess = ns;
            pthread_mutex_lock(&d->sink->mu);
            d->sink->last_status = noErr;
            pthread_mutex_unlock(&d->sink->mu);
            ifl = 0u;
            st = VTDecompressionSessionDecodeFrame(d->sess, sb, 0u, tag, &ifl);
        }
    }
    CFRelease(sb);
    CFRelease(bb);
    pthread_mutex_lock(&d->sink->mu);
    OSStatus final_cb = d->sink->last_status;
    pthread_mutex_unlock(&d->sink->mu);
    if (st != noErr) {
        return st;
    }
    if (final_cb != noErr) {
        return final_cb;
    }
    *out_frames = vt_dec_sink_take_all(d->sink);
    return noErr;
}

static OSStatus vt_dec_decode_annex_b(AspfVtDec *d, const uint8_t *data, size_t len, bool has_ts,
                                      int64_t pts_val, bool has_dur, int64_t dur_val,
                                      AspfVideoFrameNode **out_frames) {
    const uint8_t *sps_p[32];
    size_t sps_l[32];
    size_t n_ps = 0u;
    AspfBuf avcc = {0};
    size_t i = 0u;
    while (i < len) {
        size_t sc = 0u;
        if (i + 3u <= len && data[i] == 0u && data[i + 1u] == 0u && data[i + 2u] == 1u) {
            sc = 3u;
        } else if (i + 4u <= len && data[i] == 0u && data[i + 1u] == 0u && data[i + 2u] == 0u &&
                   data[i + 3u] == 1u) {
            sc = 4u;
        } else {
            i += 1u;
            continue;
        }
        size_t start = i + sc;
        size_t end = start;
        while (end < len) {
            if (end + 3u <= len && data[end] == 0u && data[end + 1u] == 0u && data[end + 2u] == 1u) {
                break;
            }
            if (end + 4u <= len && data[end] == 0u && data[end + 1u] == 0u &&
                data[end + 2u] == 0u && data[end + 3u] == 1u) {
                break;
            }
            end += 1u;
        }
        size_t nlen = end - start;
        if (nlen > 0u) {
            bool is_ps = false;
            if (!d->is_hevc) {
                uint8_t nt = (uint8_t)(data[start] & 0x1Fu);
                is_ps = (nt == 7u || nt == 8u);
            } else {
                uint8_t nt = (uint8_t)((data[start] >> 1u) & 0x3Fu);
                is_ps = (nt == 32u || nt == 33u || nt == 34u);
            }
            if (is_ps) {
                if (n_ps < 32u) {
                    sps_p[n_ps] = data + start;
                    sps_l[n_ps] = nlen;
                    n_ps += 1u;
                }
            } else {
                buf_push_u32_be(&avcc, (uint32_t)nlen);
                buf_push(&avcc, data + start, nlen);
            }
        }
        i = end;
    }
    if (n_ps > 0u) {
        CMVideoFormatDescriptionRef fmt = NULL;
        OSStatus st = d->is_hevc
                          ? CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                                kCFAllocatorDefault, n_ps, sps_p, sps_l, 4, NULL, &fmt)
                          : CMVideoFormatDescriptionCreateFromH264ParameterSets(
                                kCFAllocatorDefault, n_ps, sps_p, sps_l, 4, &fmt);
        if (st == noErr && fmt != NULL) {
            (void)vt_dec_set_fmt(d, fmt, NULL, 0u, 4u);
        }
    }
    OSStatus st = noErr;
    if (avcc.len > 0u) {
        st = vt_dec_decode_framed(d, avcc.data, avcc.len, has_ts, pts_val, has_dur, dur_val,
                                  out_frames);
    }
    buf_free(&avcc);
    return st;
}

static AspfVideoFrameNode *vt_dec_drain(AspfVtDec *d) {
    if (d->sess != NULL) {
        (void)VTDecompressionSessionFinishDelayedFrames(d->sess);
        (void)VTDecompressionSessionWaitForAsynchronousFrames(d->sess);
    }
    return vt_dec_sink_take_all(d->sink);
}

// H.264 decoder handle table (subops 20..=25)
typedef struct {
    bool live;
    bool busy;
    uint16_t gen;
    AspfVtDec *dec;
} AspfH264Slot;

static pthread_mutex_t g_h264_mu = PTHREAD_MUTEX_INITIALIZER;
static AspfH264Slot g_h264[ASPF_SLOTS_MAX];

static AspfVtDec *h264_acquire(uint64_t h, uint16_t *out_idx) {
    uint16_t idx = (uint16_t)(h & 0xFFFFu);
    uint16_t gen = (uint16_t)((h >> 16u) & 0xFFFFu);
    if ((h >> 32u) != 0u || gen == 0u || idx >= ASPF_SLOTS_MAX) {
        return NULL;
    }
    pthread_mutex_lock(&g_h264_mu);
    AspfH264Slot *s = &g_h264[idx];
    if (!s->live || s->busy || s->gen != gen) {
        pthread_mutex_unlock(&g_h264_mu);
        return NULL;
    }
    s->busy = true;
    AspfVtDec *d = s->dec;
    pthread_mutex_unlock(&g_h264_mu);
    *out_idx = idx;
    return d;
}

static void h264_release(uint16_t idx) {
    pthread_mutex_lock(&g_h264_mu);
    g_h264[idx].busy = false;
    pthread_mutex_unlock(&g_h264_mu);
}

// ---------------------------------------------------------------------------
// VideoToolbox H.264/HEVC encoder (subops 26..=29, 36..=37)
// ---------------------------------------------------------------------------

typedef struct {
    pthread_mutex_t mu;
    bool is_hevc;
    AspfEncPktNode *head;
    AspfEncPktNode *tail;
    uint8_t *codec_cfg;
    size_t codec_cfg_len;
    OSStatus last_err;
} AspfVtEncSink;

static void vt_enc_extract_cfg(AspfVtEncSink *sink, CMFormatDescriptionRef fmt) {
    if (sink->codec_cfg != NULL || fmt == NULL) {
        return;
    }
    CFPropertyListRef ext = CMFormatDescriptionGetExtension(
        fmt, kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms);
    if (ext != NULL && CFGetTypeID(ext) == CFDictionaryGetTypeID()) {
        const char *name = sink->is_hevc ? "hvcC" : "avcC";
        CFStringRef key = CFStringCreateWithCString(kCFAllocatorDefault, name, kCFStringEncodingUTF8);
        if (key != NULL) {
            const void *val = CFDictionaryGetValue((CFDictionaryRef)ext, key);
            CFRelease(key);
            if (val != NULL && CFGetTypeID(val) == CFDataGetTypeID()) {
                CFIndex n = CFDataGetLength((CFDataRef)val);
                const uint8_t *p = CFDataGetBytePtr((CFDataRef)val);
                if (n > 0 && p != NULL) {
                    sink->codec_cfg = (uint8_t *)malloc((size_t)n);
                    if (sink->codec_cfg != NULL) {
                        memcpy(sink->codec_cfg, p, (size_t)n);
                        sink->codec_cfg_len = (size_t)n;
                        return;
                    }
                }
            }
        }
    }
    if (!sink->is_hevc) {
        size_t cnt = 0u;
        if (CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fmt, 0u, NULL, NULL, &cnt, NULL) ==
                noErr &&
            cnt >= 2u) {
            AspfBuf sps = {0};
            AspfBuf pps = {0};
            uint8_t ns = 0u;
            uint8_t np = 0u;
            uint8_t prof = 0x42u, compat = 0xC0u, lvl = 0x1Eu;
            for (size_t i = 0u; i < cnt; i++) {
                const uint8_t *p = NULL;
                size_t sz = 0u;
                if (CMVideoFormatDescriptionGetH264ParameterSetAtIndex(fmt, i, &p, &sz, NULL,
                                                                       NULL) == noErr &&
                    p != NULL && sz > 0u && sz <= 0xFFFFu) {
                    uint8_t nt = (uint8_t)(p[0] & 0x1Fu);
                    if (nt == 7u && ns < 31u) {
                        if (ns == 0u && sz >= 4u) {
                            prof = p[1];
                            compat = p[2];
                            lvl = p[3];
                        }
                        buf_push_u16_be(&sps, (uint16_t)sz);
                        buf_push(&sps, p, sz);
                        ns += 1u;
                    } else if (nt == 8u && np < 255u) {
                        buf_push_u16_be(&pps, (uint16_t)sz);
                        buf_push(&pps, p, sz);
                        np += 1u;
                    }
                }
            }
            if (ns > 0u && np > 0u) {
                AspfBuf cfg = {0};
                buf_push_u8(&cfg, 1u);
                buf_push_u8(&cfg, prof);
                buf_push_u8(&cfg, compat);
                buf_push_u8(&cfg, lvl);
                buf_push_u8(&cfg, 0xFFu);
                buf_push_u8(&cfg, (uint8_t)(0xE0u | ns));
                buf_push(&cfg, sps.data, sps.len);
                buf_push_u8(&cfg, np);
                buf_push(&cfg, pps.data, pps.len);
                if (!cfg.oom && cfg.len > 0u) {
                    sink->codec_cfg = cfg.data;
                    sink->codec_cfg_len = cfg.len;
                    cfg.data = NULL;
                }
                buf_free(&cfg);
            }
            buf_free(&sps);
            buf_free(&pps);
        }
    }
}

static void vt_enc_output_cb(void *refcon, void *src_refcon, OSStatus status,
                             VTEncodeInfoFlags info_flags, CMSampleBufferRef sb) {
    (void)src_refcon;
    if (refcon == NULL) {
        return;
    }
    AspfVtEncSink *sink = (AspfVtEncSink *)refcon;
    pthread_mutex_lock(&sink->mu);
    if (status != noErr) {
        if (sink->last_err == noErr) {
            sink->last_err = status;
        }
        pthread_mutex_unlock(&sink->mu);
        return;
    }
    if ((info_flags & kVTEncodeInfo_FrameDropped) != 0u || sb == NULL) {
        pthread_mutex_unlock(&sink->mu);
        return;
    }
    vt_enc_extract_cfg(sink, CMSampleBufferGetFormatDescription(sb));
    CMBlockBufferRef bb = CMSampleBufferGetDataBuffer(sb);
    if (bb != NULL) {
        size_t total = CMBlockBufferGetDataLength(bb);
        if (total > 0u && total <= ASPF_SPILL_MAX_BYTES) {
            uint8_t *cp = (uint8_t *)malloc(total);
            if (cp != NULL && CMBlockBufferCopyDataBytes(bb, 0u, total, cp) == kCMBlockBufferNoErr) {
                AspfEncPktNode *n = (AspfEncPktNode *)calloc(1u, sizeof(*n));
                if (n != NULL) {
                    CMTime pts = CMSampleBufferGetPresentationTimeStamp(sb);
                    CMTime dur = CMSampleBufferGetDuration(sb);
                    if ((pts.flags & kCMTimeFlags_Valid) != 0u && pts.timescale > 0) {
                        n->pts_100ns = (pts.timescale == 10000000)
                                           ? pts.value
                                           : (int64_t)(((__int128)pts.value * 10000000) / pts.timescale);
                    }
                    if ((dur.flags & kCMTimeFlags_Valid) != 0u && dur.timescale > 0) {
                        n->dur_100ns = (dur.timescale == 10000000)
                                           ? dur.value
                                           : (int64_t)(((__int128)dur.value * 10000000) / dur.timescale);
                    }
                    bool is_key = true;
                    CFArrayRef atts = CMSampleBufferGetSampleAttachmentsArray(sb, false);
                    if (atts != NULL && CFArrayGetCount(atts) > 0) {
                        CFDictionaryRef d = (CFDictionaryRef)CFArrayGetValueAtIndex(atts, 0);
                        if (d != NULL) {
                            CFBooleanRef ns = (CFBooleanRef)CFDictionaryGetValue(
                                d, kCMSampleAttachmentKey_NotSync);
                            if (ns != NULL && CFBooleanGetValue(ns)) {
                                is_key = false;
                            }
                        }
                    }
                    n->is_keyframe = is_key ? 1u : 0u;
                    n->framing = 1u; // AVCC/HVCC 4-byte length prefixed
                    n->data = cp;
                    n->len = total;
                    if (sink->tail != NULL) {
                        sink->tail->next = n;
                    } else {
                        sink->head = n;
                    }
                    sink->tail = n;
                } else {
                    free(cp);
                }
            } else {
                free(cp);
            }
        }
    }
    pthread_mutex_unlock(&sink->mu);
}

typedef struct {
    bool is_hevc;
    uint32_t input_fmt; // 0=Bgra32, 1=Nv12, 2=I420, 3=Yuy2
    uint32_t width;
    uint32_t height;
    bool force_key;
    VTCompressionSessionRef sess;
    AspfVtEncSink *sink;
} AspfVtEnc;

static void vt_enc_free(AspfVtEnc *e) {
    if (e == NULL) {
        return;
    }
    if (e->sess != NULL) {
        VTCompressionSessionInvalidate(e->sess);
        CFRelease(e->sess);
    }
    if (e->sink != NULL) {
        epkt_list_free(e->sink->head);
        free(e->sink->codec_cfg);
        pthread_mutex_destroy(&e->sink->mu);
        free(e->sink);
    }
    free(e);
}

typedef struct {
    bool live;
    bool busy;
    uint16_t gen;
    AspfVtEnc *enc;
} AspfVEncSlot;

static pthread_mutex_t g_venc_mu = PTHREAD_MUTEX_INITIALIZER;
static AspfVEncSlot g_venc[ASPF_SLOTS_MAX];

static AspfVtEnc *venc_acquire(uint64_t h, uint16_t *out_idx) {
    uint16_t idx = (uint16_t)(h & 0xFFFFu);
    uint16_t gen = (uint16_t)((h >> 16u) & 0xFFFFu);
    if ((h >> 32u) != 0u || gen == 0u || idx >= ASPF_SLOTS_MAX) {
        return NULL;
    }
    pthread_mutex_lock(&g_venc_mu);
    AspfVEncSlot *s = &g_venc[idx];
    if (!s->live || s->busy || s->gen != gen) {
        pthread_mutex_unlock(&g_venc_mu);
        return NULL;
    }
    s->busy = true;
    AspfVtEnc *e = s->enc;
    pthread_mutex_unlock(&g_venc_mu);
    *out_idx = idx;
    return e;
}

static void venc_release(uint16_t idx) {
    pthread_mutex_lock(&g_venc_mu);
    g_venc[idx].busy = false;
    pthread_mutex_unlock(&g_venc_mu);
}

static bool copy_plane_stride(uint8_t *dst, size_t dst_stride, const uint8_t *src, size_t src_len,
                              size_t row_bytes, size_t rows, int32_t src_stride, size_t *consumed) {
    size_t abs_s = src_stride < 0 ? (size_t)(-(int64_t)src_stride) : (size_t)src_stride;
    if (abs_s < row_bytes || dst_stride < row_bytes) {
        return false;
    }
    if (rows > 0u && abs_s > src_len / rows) {
        return false;
    }
    for (size_t r = 0u; r < rows; r++) {
        size_t sr = src_stride < 0 ? (rows - 1u - r) : r;
        memcpy(dst + r * dst_stride, src + sr * abs_s, row_bytes);
    }
    *consumed = abs_s * rows;
    return true;
}

// ---------------------------------------------------------------------------
// AudioToolbox MP3 decode (40) & AAC-LC encode (41..=44)
// ---------------------------------------------------------------------------

typedef struct {
    const uint8_t *data;
    uint32_t len;
    uint32_t channels;
    bool consumed;
    AudioStreamPacketDescription desc;
} AspfAudioPktFeed;

static OSStatus audio_pkt_feed_proc(AudioConverterRef conv, UInt32 *io_num_pkts,
                                    AudioBufferList *io_data,
                                    AudioStreamPacketDescription **out_desc, void *user_data) {
    (void)conv;
    AspfAudioPktFeed *f = (AspfAudioPktFeed *)user_data;
    if (f->consumed || f->len == 0u || *io_num_pkts == 0u) {
        *io_num_pkts = 0u;
        io_data->mNumberBuffers = 1u;
        io_data->mBuffers[0].mNumberChannels = f->channels;
        io_data->mBuffers[0].mDataByteSize = 0u;
        io_data->mBuffers[0].mData = NULL;
        return ASPF_AUDIO_NO_MORE_DATA;
    }
    f->consumed = true;
    *io_num_pkts = 1u;
    io_data->mNumberBuffers = 1u;
    io_data->mBuffers[0].mNumberChannels = f->channels;
    io_data->mBuffers[0].mDataByteSize = f->len;
    io_data->mBuffers[0].mData = (void *)(uintptr_t)f->data;
    if (out_desc != NULL) {
        f->desc.mStartOffset = 0;
        f->desc.mVariableFramesInPacket = 0u;
        f->desc.mDataByteSize = f->len;
        *out_desc = &f->desc;
    }
    return noErr;
}

static bool audio_format_has_decoder(AudioFormatID fid) {
    UInt32 sz = 0u;
    OSStatus st = AudioFormatGetPropertyInfo(kAudioFormatProperty_Decoders, (UInt32)sizeof(fid),
                                             &fid, &sz);
    return st == noErr && sz >= sizeof(AudioClassDescription);
}

static int32_t op_decode_mp3_packet(const uint8_t *in_buf, uint32_t in_len, uint16_t out_ch,
                                    uint32_t out_sr, uint16_t out_tag, uint16_t out_bits,
                                    uint8_t *out_buf, uint32_t out_cap, uint64_t *rep_u64) {
    if (in_len < 4u || in_buf == NULL) {
        return ASPF_MEDIA_OK; // r1 = 0
    }
    if (out_tag == 0u) {
        out_tag = 1u;
    }
    if (out_bits == 0u) {
        out_bits = (out_tag == 3u) ? 32u : 16u;
    }
    if (!((out_tag == 1u && (out_bits == 8u || out_bits == 16u)) ||
          (out_tag == 3u && out_bits == 32u))) {
        rep_u64[5] = ASPF_HR_E_INVALIDARG;
        return ASPF_MEDIA_OK;
    }
    size_t scan_lim = in_len < 4096u ? in_len : 4096u;
    size_t pos = 0u;
    AspfMpegHdr first;
    bool found = false;
    while (pos + 4u <= scan_lim) {
        if (parse_mpeg_header(in_buf + pos, in_len - pos, &first) && first.layer == 3u) {
            found = true;
            break;
        }
        pos += 1u;
    }
    if (!found) {
        return ASPF_MEDIA_OK;
    }
    uint32_t dst_sr = out_sr > 0u ? out_sr : first.sample_rate;
    uint16_t dst_ch = out_ch > 0u ? out_ch : first.channels;
    AudioStreamBasicDescription src_asbd;
    memset(&src_asbd, 0, sizeof(src_asbd));
    src_asbd.mSampleRate = (Float64)first.sample_rate;
    src_asbd.mFormatID = kAudioFormatMPEGLayer3;
    src_asbd.mFramesPerPacket = first.samples_per_frame;
    src_asbd.mChannelsPerFrame = first.channels;
    // Decode to float32 at source channel count if downmixing, then convert cleanly.
    uint16_t conv_ch = dst_ch <= first.channels ? dst_ch : first.channels;
    AudioStreamBasicDescription dst_asbd;
    memset(&dst_asbd, 0, sizeof(dst_asbd));
    dst_asbd.mSampleRate = (Float64)dst_sr;
    dst_asbd.mFormatID = kAudioFormatLinearPCM;
    dst_asbd.mFormatFlags = kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked;
    dst_asbd.mBitsPerChannel = 32u;
    dst_asbd.mChannelsPerFrame = conv_ch;
    dst_asbd.mFramesPerPacket = 1u;
    dst_asbd.mBytesPerFrame = (UInt32)(conv_ch * 4u);
    dst_asbd.mBytesPerPacket = dst_asbd.mBytesPerFrame;
    AudioConverterRef conv = NULL;
    OSStatus st = AudioConverterNew(&src_asbd, &dst_asbd, &conv);
    if (st != noErr && conv_ch != first.channels) {
        conv_ch = first.channels;
        dst_asbd.mChannelsPerFrame = conv_ch;
        dst_asbd.mBytesPerFrame = (UInt32)(conv_ch * 4u);
        dst_asbd.mBytesPerPacket = dst_asbd.mBytesPerFrame;
        st = AudioConverterNew(&src_asbd, &dst_asbd, &conv);
    }
    if (st != noErr || conv == NULL) {
        rep_u64[5] = (uint32_t)st;
        return ASPF_MEDIA_OK;
    }
    AspfBuf pcm = {0};
    float tmp[4096];
    while (pos + 4u <= in_len) {
        AspfMpegHdr h;
        if (!parse_mpeg_header(in_buf + pos, in_len - pos, &h) || h.layer != 3u) {
            break;
        }
        uint32_t flen = h.frame_bytes;
        if (flen > in_len - pos) {
            flen = (uint32_t)(in_len - pos);
        }
        AspfAudioPktFeed feed;
        memset(&feed, 0, sizeof(feed));
        feed.data = in_buf + pos;
        feed.len = flen;
        feed.channels = first.channels;
        for (int iter = 0; iter < 64; iter++) {
            UInt32 n_frames = (UInt32)(4096u / conv_ch);
            AudioBufferList abl;
            abl.mNumberBuffers = 1u;
            abl.mBuffers[0].mNumberChannels = conv_ch;
            abl.mBuffers[0].mDataByteSize = n_frames * conv_ch * 4u;
            abl.mBuffers[0].mData = tmp;
            OSStatus fst = AudioConverterFillComplexBuffer(conv, audio_pkt_feed_proc, &feed,
                                                           &n_frames, &abl, NULL);
            if (n_frames > 0u) {
                for (UInt32 f = 0u; f < n_frames; f++) {
                    for (uint16_t c = 0u; c < dst_ch; c++) {
                        float s = 0.0f;
                        if (conv_ch == dst_ch) {
                            s = tmp[f * conv_ch + c];
                        } else if (dst_ch == 1u) {
                            float acc = 0.0f;
                            for (uint16_t sc = 0u; sc < conv_ch; sc++) {
                                acc += tmp[f * conv_ch + sc];
                            }
                            s = acc / (float)conv_ch;
                        } else {
                            s = tmp[f * conv_ch + (c % conv_ch)];
                        }
                        if (out_tag == 3u) {
                            buf_push_u32_le(&pcm, aspf_f32_bits(s));
                        } else {
                            if (s > 1.0f) {
                                s = 1.0f;
                            } else if (s < -1.0f) {
                                s = -1.0f;
                            }
                            if (out_bits == 16u) {
                                int32_t q = (int32_t)lrintf(s * 32767.0f);
                                if (q > 32767) {
                                    q = 32767;
                                } else if (q < -32768) {
                                    q = -32768;
                                }
                                buf_push_u16_le(&pcm, (uint16_t)(int16_t)q);
                            } else {
                                int32_t q = (int32_t)lrintf(s * 127.0f) + 128;
                                if (q > 255) {
                                    q = 255;
                                } else if (q < 0) {
                                    q = 0;
                                }
                                buf_push_u8(&pcm, (uint8_t)q);
                            }
                        }
                    }
                }
            }
            if (fst == ASPF_AUDIO_NO_MORE_DATA || n_frames == 0u) {
                break;
            }
            if (fst != noErr) {
                break;
            }
        }
        pos += h.frame_bytes;
    }
    AudioConverterDispose(conv);
    rep_u64[0] = (uint64_t)first.sample_rate | ((uint64_t)first.channels << 32u);
    rep_u64[1] = pcm.len > 0u ? 1u : 0u;
    int32_t rc = emit_or_spill(&pcm, out_buf, out_cap, rep_u64);
    buf_free(&pcm);
    return rc;
}

typedef struct {
    AudioConverterRef conv;
    uint32_t sample_rate;
    uint16_t channels;
    size_t frame_bytes;
    uint32_t max_out_pkt;
    uint32_t leading_prime;
    AspfBuf queue;
    uint8_t *active_buf;
    size_t active_cap;
    bool has_seg;
    int64_t seg_pts;
    uint64_t samples_emitted;
} AspfAacEnc;

typedef struct {
    AspfAacEnc *enc;
    bool eof;
    size_t consumed;
} AspfAacFeedCtx;

static OSStatus aac_enc_input_proc(AudioConverterRef conv, UInt32 *io_num_pkts,
                                   AudioBufferList *io_data,
                                   AudioStreamPacketDescription **out_desc, void *user_data) {
    (void)conv;
    (void)out_desc;
    AspfAacFeedCtx *ctx = (AspfAacFeedCtx *)user_data;
    AspfAacEnc *e = ctx->enc;
    size_t avail = e->frame_bytes > 0u ? e->queue.len / e->frame_bytes : 0u;
    size_t req = (size_t)*io_num_pkts;
    size_t give = avail < req ? avail : req;
    if (give == 0u) {
        *io_num_pkts = 0u;
        io_data->mNumberBuffers = 1u;
        io_data->mBuffers[0].mNumberChannels = e->channels;
        io_data->mBuffers[0].mDataByteSize = 0u;
        io_data->mBuffers[0].mData = NULL;
        return (req == 0u || ctx->eof) ? noErr : ASPF_AUDIO_NO_MORE_DATA;
    }
    size_t nbytes = give * e->frame_bytes;
    if (nbytes > e->active_cap) {
        uint8_t *nb = (uint8_t *)realloc(e->active_buf, nbytes);
        if (nb == NULL) {
            *io_num_pkts = 0u;
            return ASPF_AUDIO_NO_MORE_DATA;
        }
        e->active_buf = nb;
        e->active_cap = nbytes;
    }
    memcpy(e->active_buf, e->queue.data, nbytes);
    size_t rem = e->queue.len - nbytes;
    if (rem > 0u) {
        memmove(e->queue.data, e->queue.data + nbytes, rem);
    }
    e->queue.len = rem;
    ctx->consumed += nbytes;
    *io_num_pkts = (UInt32)give;
    io_data->mNumberBuffers = 1u;
    io_data->mBuffers[0].mNumberChannels = e->channels;
    io_data->mBuffers[0].mDataByteSize = (UInt32)nbytes;
    io_data->mBuffers[0].mData = e->active_buf;
    return noErr;
}

typedef struct {
    bool live;
    bool busy;
    uint16_t gen;
    AspfAacEnc *enc;
} AspfAEncSlot;

static pthread_mutex_t g_aenc_mu = PTHREAD_MUTEX_INITIALIZER;
static AspfAEncSlot g_aenc[ASPF_SLOTS_MAX];

static AspfAacEnc *aenc_acquire(uint64_t h, uint16_t *out_idx) {
    uint16_t idx = (uint16_t)(h & 0xFFFFu);
    uint16_t gen = (uint16_t)((h >> 16u) & 0xFFFFu);
    if ((h >> 32u) != 0u || gen == 0u || idx >= ASPF_SLOTS_MAX) {
        return NULL;
    }
    pthread_mutex_lock(&g_aenc_mu);
    AspfAEncSlot *s = &g_aenc[idx];
    if (!s->live || s->busy || s->gen != gen) {
        pthread_mutex_unlock(&g_aenc_mu);
        return NULL;
    }
    s->busy = true;
    AspfAacEnc *e = s->enc;
    pthread_mutex_unlock(&g_aenc_mu);
    *out_idx = idx;
    return e;
}

static void aenc_release(uint16_t idx) {
    pthread_mutex_lock(&g_aenc_mu);
    g_aenc[idx].busy = false;
    pthread_mutex_unlock(&g_aenc_mu);
}

static void aac_enc_free(AspfAacEnc *e) {
    if (e == NULL) {
        return;
    }
    if (e->conv != NULL) {
        AudioConverterDispose(e->conv);
    }
    buf_free(&e->queue);
    free(e->active_buf);
    free(e);
}

// ---------------------------------------------------------------------------
// Generic MediaDecoders session (subops 53..=56)
// ---------------------------------------------------------------------------

typedef struct {
    int32_t codec_id;
    bool is_video;
    AspfVtDec *vdec;
    AudioConverterRef aconv;
    uint32_t a_sr;
    uint16_t a_ch;
    uint8_t *extradata;
    size_t extradata_len;
} AspfMediaDec;

static void media_dec_free(AspfMediaDec *m) {
    if (m == NULL) {
        return;
    }
    vt_dec_free(m->vdec);
    if (m->aconv != NULL) {
        AudioConverterDispose(m->aconv);
    }
    free(m->extradata);
    free(m);
}

static OSStatus media_dec_init_audio(AspfMediaDec *m, uint32_t sr, uint16_t ch, uint32_t fpp) {
    if (m->aconv != NULL) {
        return noErr;
    }
    if (sr == 0u) {
        sr = 48000u;
    }
    if (ch == 0u || ch > 8u) {
        ch = 2u;
    }
    AudioStreamBasicDescription src;
    memset(&src, 0, sizeof(src));
    src.mSampleRate = (Float64)sr;
    src.mChannelsPerFrame = ch;
    src.mFramesPerPacket = fpp;
    switch (m->codec_id) {
        case ASPF_AV_CODEC_MP3:
            src.mFormatID = kAudioFormatMPEGLayer3;
            break;
        case ASPF_AV_CODEC_MP2:
            src.mFormatID = kAudioFormatMPEGLayer2;
            break;
        case ASPF_AV_CODEC_AAC:
            src.mFormatID = kAudioFormatMPEG4AAC;
            if (src.mFramesPerPacket == 0u) {
                src.mFramesPerPacket = 1024u;
            }
            break;
        case ASPF_AV_CODEC_OPUS:
            src.mFormatID = kAudioFormatOpus;
            break;
        default:
            return ASPF_OS_PARAM_ERR;
    }
    AudioStreamBasicDescription dst;
    memset(&dst, 0, sizeof(dst));
    dst.mSampleRate = (Float64)sr;
    dst.mFormatID = kAudioFormatLinearPCM;
    dst.mFormatFlags = kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked;
    dst.mBitsPerChannel = 32u;
    dst.mChannelsPerFrame = ch;
    dst.mFramesPerPacket = 1u;
    dst.mBytesPerFrame = (UInt32)(ch * 4u);
    dst.mBytesPerPacket = dst.mBytesPerFrame;
    AudioConverterRef conv = NULL;
    OSStatus st = AudioConverterNew(&src, &dst, &conv);
    if (st != noErr || conv == NULL) {
        return st != noErr ? st : -1;
    }
    if (m->codec_id == ASPF_AV_CODEC_AAC && m->extradata_len > 0u) {
        if (m->extradata[0] == 0x03u) {
            (void)AudioConverterSetProperty(conv, kAudioConverterDecompressionMagicCookie,
                                            (UInt32)m->extradata_len, m->extradata);
        } else {
            AspfBuf esds = {0};
            build_esds_from_asc(&esds, m->extradata, m->extradata_len, 128000u, 0x40u);
            if (!esds.oom && esds.len > 0u) {
                (void)AudioConverterSetProperty(conv, kAudioConverterDecompressionMagicCookie,
                                                (UInt32)esds.len, esds.data);
            }
            buf_free(&esds);
        }
    }
    m->aconv = conv;
    m->a_sr = sr;
    m->a_ch = ch;
    return noErr;
}

typedef struct {
    bool live;
    bool busy;
    uint16_t gen;
    AspfMediaDec *dec;
} AspfMDecSlot;

static pthread_mutex_t g_mdec_mu = PTHREAD_MUTEX_INITIALIZER;
static AspfMDecSlot g_mdec[ASPF_SLOTS_MAX];

static AspfMediaDec *mdec_acquire(uint64_t h, uint16_t *out_idx) {
    uint16_t idx = (uint16_t)(h & 0xFFFFu);
    uint16_t gen = (uint16_t)((h >> 16u) & 0xFFFFu);
    if ((h >> 32u) != 0u || gen == 0u || idx >= ASPF_SLOTS_MAX) {
        return NULL;
    }
    pthread_mutex_lock(&g_mdec_mu);
    AspfMDecSlot *s = &g_mdec[idx];
    if (!s->live || s->busy || s->gen != gen) {
        pthread_mutex_unlock(&g_mdec_mu);
        return NULL;
    }
    s->busy = true;
    AspfMediaDec *m = s->dec;
    pthread_mutex_unlock(&g_mdec_mu);
    *out_idx = idx;
    return m;
}

static void mdec_release(uint16_t idx) {
    pthread_mutex_lock(&g_mdec_mu);
    g_mdec[idx].busy = false;
    pthread_mutex_unlock(&g_mdec_mu);
}

#endif // ASPF_HAVE_APPLE_MEDIA

// ---------------------------------------------------------------------------
// ISO-BMFF MP4/3GP/fMP4 muxer (subops 30..=34)
// ---------------------------------------------------------------------------

typedef struct {
    uint64_t offset;
    uint32_t size;
    uint32_t dur_ticks;
    int32_t cto_ticks;
    bool is_key;
} AspfMp4Sample;

typedef struct {
    uint32_t track_id;
    uint8_t kind; // 1=H264, 2=HEVC, 3=AAC, 4=MP3
    uint32_t width;
    uint32_t height;
    uint32_t fps_num;
    uint32_t fps_den;
    uint32_t avg_bitrate;
    uint32_t sample_rate;
    uint16_t channels;
    uint16_t bits_per_sample;
    uint32_t timescale;
    uint8_t *cfg;
    size_t cfg_len;
    AspfMp4Sample *samples;
    size_t sample_len;
    size_t sample_cap;
    uint64_t total_ticks;
    bool has_ctts;
    bool has_non_key;
} AspfMp4Track;

typedef struct {
    uint32_t mode; // 0=File, 1=ThreeGp, 2=Fragmented
    uint32_t track_count;
    AspfMp4Track tracks[2];
    bool started;
    bool finalized;
    uint64_t cur_offset;
    uint64_t mdat_pos;
    uint64_t mdat_bytes;
    uint32_t frag_seq;
} AspfMp4Sink;

static void mp4_sink_free(AspfMp4Sink *s) {
    if (s == NULL) {
        return;
    }
    for (uint32_t i = 0u; i < s->track_count; i++) {
        free(s->tracks[i].cfg);
        free(s->tracks[i].samples);
    }
    free(s);
}

static size_t box_begin(AspfBuf *b, const char tag[4]) {
    size_t off = b->len;
    buf_push_u32_be(b, 0u);
    buf_push(b, tag, 4u);
    return off;
}

static void box_end(AspfBuf *b, size_t off) {
    if (b->len >= off) {
        buf_patch_u32_be(b, off, (uint32_t)(b->len - off));
    }
}

static void wop_push(AspfBuf *out, uint8_t kind, uint64_t offset, const uint8_t *data, size_t len) {
    buf_push_u8(out, kind);
    buf_push_zeros(out, 3u);
    buf_push_u64_le(out, offset);
    buf_push_u32_le(out, (uint32_t)len);
    buf_push(out, data, len);
}

static void mp4_emit_ftyp(AspfBuf *b, uint32_t mode) {
    size_t off = box_begin(b, "ftyp");
    if (mode == 1u) {
        buf_push(b, "3gp4", 4u);
        buf_push_u32_be(b, 0x200u);
        buf_push(b, "isom3gp4", 8u);
    } else if (mode == 2u) {
        buf_push(b, "iso5", 4u);
        buf_push_u32_be(b, 0x200u);
        buf_push(b, "isomiso2iso5mp41", 16u);
    } else {
        buf_push(b, "isom", 4u);
        buf_push_u32_be(b, 0x200u);
        buf_push(b, "isomiso2avc1mp41", 16u);
    }
    box_end(b, off);
}

static void mp4_emit_moov(AspfBuf *b, const AspfMp4Sink *s, bool fragmented) {
    uint32_t mvhd_ts = 1000u;
    uint64_t max_dur_ms = 0u;
    if (!fragmented) {
        for (uint32_t i = 0u; i < s->track_count; i++) {
            const AspfMp4Track *t = &s->tracks[i];
            if (t->timescale > 0u) {
                uint64_t ms = (uint64_t)(((__uint128_t)t->total_ticks * mvhd_ts) / t->timescale);
                if (ms > max_dur_ms) {
                    max_dur_ms = ms;
                }
            }
        }
    }
    size_t moov = box_begin(b, "moov");
    // mvhd (v1)
    size_t mvhd = box_begin(b, "mvhd");
    buf_push_u32_be(b, 0x01000000u); // version 1
    buf_push_u64_be(b, 0u);          // creation
    buf_push_u64_be(b, 0u);          // modification
    buf_push_u32_be(b, mvhd_ts);
    buf_push_u64_be(b, max_dur_ms);
    buf_push_u32_be(b, 0x00010000u); // rate 1.0
    buf_push_u16_be(b, 0x0100u);     // volume 1.0
    buf_push_zeros(b, 10u);
    static const uint32_t mat[9] = {0x00010000u, 0u, 0u, 0u, 0x00010000u, 0u, 0u, 0u, 0x40000000u};
    for (int m = 0; m < 9; m++) {
        buf_push_u32_be(b, mat[m]);
    }
    buf_push_zeros(b, 24u);
    buf_push_u32_be(b, s->track_count + 1u);
    box_end(b, mvhd);

    for (uint32_t i = 0u; i < s->track_count; i++) {
        const AspfMp4Track *t = &s->tracks[i];
        bool is_vid = (t->kind == 1u || t->kind == 2u);
        uint64_t tk_dur_ms =
            (!fragmented && t->timescale > 0u)
                ? (uint64_t)(((__uint128_t)t->total_ticks * mvhd_ts) / t->timescale)
                : 0u;
        size_t trak = box_begin(b, "trak");
        // tkhd (v1)
        size_t tkhd = box_begin(b, "tkhd");
        buf_push_u32_be(b, 0x01000003u); // v1, enabled + in_movie
        buf_push_u64_be(b, 0u);
        buf_push_u64_be(b, 0u);
        buf_push_u32_be(b, t->track_id);
        buf_push_u32_be(b, 0u);
        buf_push_u64_be(b, tk_dur_ms);
        buf_push_zeros(b, 8u);
        buf_push_u16_be(b, 0u);
        buf_push_u16_be(b, is_vid ? 0u : 1u);
        buf_push_u16_be(b, is_vid ? 0u : 0x0100u);
        buf_push_u16_be(b, 0u);
        for (int m = 0; m < 9; m++) {
            buf_push_u32_be(b, mat[m]);
        }
        buf_push_u32_be(b, is_vid ? (t->width << 16u) : 0u);
        buf_push_u32_be(b, is_vid ? (t->height << 16u) : 0u);
        box_end(b, tkhd);

        size_t mdia = box_begin(b, "mdia");
        size_t mdhd = box_begin(b, "mdhd");
        buf_push_u32_be(b, 0x01000000u);
        buf_push_u64_be(b, 0u);
        buf_push_u64_be(b, 0u);
        buf_push_u32_be(b, t->timescale);
        buf_push_u64_be(b, fragmented ? 0u : t->total_ticks);
        buf_push_u16_be(b, 0x55C4u); // und
        buf_push_u16_be(b, 0u);
        box_end(b, mdhd);

        size_t hdlr = box_begin(b, "hdlr");
        buf_push_u32_be(b, 0u);
        buf_push_u32_be(b, 0u);
        buf_push(b, is_vid ? "vide" : "soun", 4u);
        buf_push_zeros(b, 12u);
        const char *hn = is_vid ? "VideoHandler" : "SoundHandler";
        buf_push(b, hn, 13u);
        box_end(b, hdlr);

        size_t minf = box_begin(b, "minf");
        if (is_vid) {
            size_t vmhd = box_begin(b, "vmhd");
            buf_push_u32_be(b, 1u);
            buf_push_zeros(b, 8u);
            box_end(b, vmhd);
        } else {
            size_t smhd = box_begin(b, "smhd");
            buf_push_zeros(b, 8u);
            box_end(b, smhd);
        }
        size_t dinf = box_begin(b, "dinf");
        size_t dref = box_begin(b, "dref");
        buf_push_u32_be(b, 0u);
        buf_push_u32_be(b, 1u);
        size_t url = box_begin(b, "url ");
        buf_push_u32_be(b, 1u);
        box_end(b, url);
        box_end(b, dref);
        box_end(b, dinf);

        size_t stbl = box_begin(b, "stbl");
        size_t stsd = box_begin(b, "stsd");
        buf_push_u32_be(b, 0u);
        buf_push_u32_be(b, 1u);
        if (is_vid) {
            size_t se = box_begin(b, t->kind == 2u ? "hvc1" : "avc1");
            buf_push_zeros(b, 6u);
            buf_push_u16_be(b, 1u);
            buf_push_zeros(b, 16u);
            buf_push_u16_be(b, (uint16_t)t->width);
            buf_push_u16_be(b, (uint16_t)t->height);
            buf_push_u32_be(b, 0x00480000u);
            buf_push_u32_be(b, 0x00480000u);
            buf_push_u32_be(b, 0u);
            buf_push_u16_be(b, 1u);
            buf_push_zeros(b, 32u);
            buf_push_u16_be(b, 0x0018u);
            buf_push_u16_be(b, 0xFFFFu);
            if (t->cfg_len > 0u) {
                size_t cb = box_begin(b, t->kind == 2u ? "hvcC" : "avcC");
                buf_push(b, t->cfg, t->cfg_len);
                box_end(b, cb);
            }
            box_end(b, se);
        } else {
            size_t se = box_begin(b, "mp4a");
            buf_push_zeros(b, 6u);
            buf_push_u16_be(b, 1u);
            buf_push_zeros(b, 8u);
            buf_push_u16_be(b, t->channels);
            buf_push_u16_be(b, t->bits_per_sample > 0u ? t->bits_per_sample : 16u);
            buf_push_zeros(b, 4u);
            buf_push_u32_be(b, t->sample_rate << 16u);
            size_t es = box_begin(b, "esds");
            buf_push_u32_be(b, 0u);
            if (t->kind == 3u) {
                uint8_t def_asc[2];
                const uint8_t *asc = t->cfg;
                size_t alen = t->cfg_len;
                if (alen == 0u) {
                    build_aac_lc_asc(t->sample_rate, t->channels, def_asc);
                    asc = def_asc;
                    alen = 2u;
                }
                build_esds_from_asc(b, asc, alen, t->avg_bitrate, 0x40u);
            } else {
                build_esds_from_asc(b, NULL, 0u, t->avg_bitrate, 0x6Bu);
            }
            box_end(b, es);
            box_end(b, se);
        }
        box_end(b, stsd);

        // stts (run-length encoded)
        size_t stts = box_begin(b, "stts");
        buf_push_u32_be(b, 0u);
        size_t stts_cnt_off = b->len;
        buf_push_u32_be(b, 0u);
        uint32_t stts_cnt = 0u;
        if (!fragmented) {
            size_t k = 0u;
            while (k < t->sample_len) {
                uint32_t d = t->samples[k].dur_ticks;
                uint32_t run = 1u;
                while (k + run < t->sample_len && t->samples[k + run].dur_ticks == d) {
                    run += 1u;
                }
                buf_push_u32_be(b, run);
                buf_push_u32_be(b, d);
                stts_cnt += 1u;
                k += run;
            }
        }
        buf_patch_u32_be(b, stts_cnt_off, stts_cnt);
        box_end(b, stts);

        if (!fragmented && t->has_ctts) {
            size_t ctts = box_begin(b, "ctts");
            buf_push_u32_be(b, 0x01000000u); // v1 signed
            buf_push_u32_be(b, (uint32_t)t->sample_len);
            for (size_t k = 0u; k < t->sample_len; k++) {
                buf_push_u32_be(b, 1u);
                buf_push_u32_be(b, (uint32_t)t->samples[k].cto_ticks);
            }
            box_end(b, ctts);
        }

        // stsc: 1 sample per chunk when non-empty
        size_t stsc = box_begin(b, "stsc");
        buf_push_u32_be(b, 0u);
        if (!fragmented && t->sample_len > 0u) {
            buf_push_u32_be(b, 1u);
            buf_push_u32_be(b, 1u);
            buf_push_u32_be(b, 1u);
            buf_push_u32_be(b, 1u);
        } else {
            buf_push_u32_be(b, 0u);
        }
        box_end(b, stsc);

        // stsz
        size_t stsz = box_begin(b, "stsz");
        buf_push_u32_be(b, 0u);
        buf_push_u32_be(b, 0u);
        buf_push_u32_be(b, fragmented ? 0u : (uint32_t)t->sample_len);
        if (!fragmented) {
            for (size_t k = 0u; k < t->sample_len; k++) {
                buf_push_u32_be(b, t->samples[k].size);
            }
        }
        box_end(b, stsz);

        // co64
        size_t co64 = box_begin(b, "co64");
        buf_push_u32_be(b, 0u);
        buf_push_u32_be(b, fragmented ? 0u : (uint32_t)t->sample_len);
        if (!fragmented) {
            for (size_t k = 0u; k < t->sample_len; k++) {
                buf_push_u64_be(b, t->samples[k].offset);
            }
        }
        box_end(b, co64);

        if (!fragmented && is_vid && t->has_non_key) {
            size_t stss = box_begin(b, "stss");
            buf_push_u32_be(b, 0u);
            size_t sc_off = b->len;
            buf_push_u32_be(b, 0u);
            uint32_t sc = 0u;
            for (size_t k = 0u; k < t->sample_len; k++) {
                if (t->samples[k].is_key) {
                    buf_push_u32_be(b, (uint32_t)(k + 1u));
                    sc += 1u;
                }
            }
            buf_patch_u32_be(b, sc_off, sc);
            box_end(b, stss);
        }

        box_end(b, stbl);
        box_end(b, minf);
        box_end(b, mdia);
        box_end(b, trak);
    }

    if (fragmented) {
        size_t mvex = box_begin(b, "mvex");
        for (uint32_t i = 0u; i < s->track_count; i++) {
            size_t trex = box_begin(b, "trex");
            buf_push_u32_be(b, 0u);
            buf_push_u32_be(b, s->tracks[i].track_id);
            buf_push_u32_be(b, 1u);
            buf_push_u32_be(b, 0u);
            buf_push_u32_be(b, 0u);
            buf_push_u32_be(b, 0u);
            box_end(b, trex);
        }
        box_end(b, mvex);
    }
    box_end(b, moov);
}

typedef struct {
    bool live;
    uint16_t gen;
    AspfMp4Sink *sink;
} AspfMp4Slot;

static pthread_mutex_t g_mp4_mu = PTHREAD_MUTEX_INITIALIZER;
static AspfMp4Slot g_mp4[ASPF_SLOTS_MAX];

static int32_t op_mp4_open(uint32_t mode, uint32_t caps, uint32_t track_count, const uint8_t *in_buf,
                           uint32_t in_len, uint8_t *out_buf, uint32_t out_cap, uint64_t *rep_u64) {
    if (mode > 2u || track_count == 0u || track_count > 2u || in_buf == NULL) {
        rep_u64[1] = ASPF_HR_E_INVALIDARG;
        return ASPF_MEDIA_OK;
    }
    if ((caps & ASPF_BS_WRITABLE) == 0u) {
        rep_u64[1] = ASPF_HR_E_INVALIDARG;
        return ASPF_MEDIA_OK;
    }
    if (mode != 2u && (caps & ASPF_BS_SEEKABLE) == 0u) {
        rep_u64[1] = ASPF_HR_MF_E_NOT_SEEKABLE;
        return ASPF_MEDIA_OK;
    }
    AspfMp4Sink *s = (AspfMp4Sink *)calloc(1u, sizeof(*s));
    if (s == NULL) {
        rep_u64[1] = ASPF_HR_E_OUTOFMEMORY;
        return ASPF_MEDIA_OK;
    }
    s->mode = mode;
    s->track_count = track_count;
    size_t pos = 0u;
    for (uint32_t i = 0u; i < track_count; i++) {
        if (in_len - pos < 40u) {
            mp4_sink_free(s);
            rep_u64[1] = ASPF_HR_E_INVALIDARG;
            return ASPF_MEDIA_OK;
        }
        AspfMp4Track *t = &s->tracks[i];
        t->track_id = aspf_rd32_le(in_buf + pos);
        if (t->track_id == 0u) {
            t->track_id = i + 1u;
        }
        t->kind = in_buf[pos + 4u];
        t->width = aspf_rd32_le(in_buf + pos + 8u);
        t->height = aspf_rd32_le(in_buf + pos + 12u);
        t->fps_num = aspf_rd32_le(in_buf + pos + 16u);
        t->fps_den = aspf_rd32_le(in_buf + pos + 20u);
        t->avg_bitrate = aspf_rd32_le(in_buf + pos + 24u);
        t->sample_rate = aspf_rd32_le(in_buf + pos + 28u);
        t->channels = aspf_rd16_le(in_buf + pos + 32u);
        t->bits_per_sample = aspf_rd16_le(in_buf + pos + 34u);
        uint32_t clen = aspf_rd32_le(in_buf + pos + 36u);
        pos += 40u;
        if (clen > in_len - pos) {
            mp4_sink_free(s);
            rep_u64[1] = ASPF_HR_E_INVALIDARG;
            return ASPF_MEDIA_OK;
        }
        if (t->kind < 1u || t->kind > 4u || (mode == 1u && (t->kind == 2u || t->kind == 4u))) {
            mp4_sink_free(s);
            rep_u64[1] = ASPF_HR_MF_E_UNSUPPORTED_BS;
            return ASPF_MEDIA_OK;
        }
        if (t->kind == 1u || t->kind == 2u) {
            t->timescale = 90000u;
        } else {
            t->timescale = t->sample_rate > 0u ? t->sample_rate : 48000u;
            if (t->channels == 0u) {
                t->channels = 2u;
            }
        }
        if (clen > 0u) {
            t->cfg = (uint8_t *)malloc(clen);
            if (t->cfg == NULL) {
                mp4_sink_free(s);
                rep_u64[1] = ASPF_HR_E_OUTOFMEMORY;
                return ASPF_MEDIA_OK;
            }
            memcpy(t->cfg, in_buf + pos, clen);
            t->cfg_len = clen;
        }
        pos += clen;
    }
    AspfBuf hdr = {0};
    mp4_emit_ftyp(&hdr, mode);
    if (mode == 2u) {
        mp4_emit_moov(&hdr, s, true);
    } else {
        s->mdat_pos = hdr.len;
        buf_push_u32_be(&hdr, 1u); // 64-bit extended size
        buf_push(&hdr, "mdat", 4u);
        buf_push_u64_be(&hdr, 16u);
    }
    s->cur_offset = hdr.len;
    AspfBuf wops = {0};
    buf_push_u32_le(&wops, 1u);
    wop_push(&wops, 0u, 0u, hdr.data, hdr.len);
    buf_free(&hdr);

    pthread_mutex_lock(&g_mp4_mu);
    uint32_t handle = 0u;
    for (uint16_t i = 0u; i < ASPF_SLOTS_MAX; i++) {
        if (!g_mp4[i].live) {
            g_mp4[i].gen = aspf_next_gen(g_mp4[i].gen);
            g_mp4[i].live = true;
            g_mp4[i].sink = s;
            handle = aspf_make_handle(g_mp4[i].gen, i);
            break;
        }
    }
    pthread_mutex_unlock(&g_mp4_mu);
    if (handle == 0u) {
        mp4_sink_free(s);
        buf_free(&wops);
        rep_u64[1] = ASPF_HR_E_OUTOFMEMORY;
        return ASPF_MEDIA_OK;
    }
    rep_u64[0] = handle;
    rep_u64[1] = ASPF_HR_S_OK;
    int32_t rc = emit_or_spill(&wops, out_buf, out_cap, rep_u64);
    buf_free(&wops);
    return rc;
}

static int32_t op_mp4_sample(uint64_t h, uint64_t tidx, uint64_t flags, int64_t pts, int64_t dts,
                             int64_t dur, const uint8_t *in_buf, uint32_t in_len, uint8_t *out_buf,
                             uint32_t out_cap, uint64_t *rep_u64) {
    uint16_t idx = (uint16_t)(h & 0xFFFFu);
    uint16_t gen = (uint16_t)((h >> 16u) & 0xFFFFu);
    pthread_mutex_lock(&g_mp4_mu);
    if (gen == 0u || idx >= ASPF_SLOTS_MAX || !g_mp4[idx].live || g_mp4[idx].gen != gen) {
        pthread_mutex_unlock(&g_mp4_mu);
        return ASPF_MEDIA_NOT_FOUND;
    }
    AspfMp4Sink *s = g_mp4[idx].sink;
    if (s->finalized || tidx >= s->track_count) {
        pthread_mutex_unlock(&g_mp4_mu);
        rep_u64[1] = s->finalized ? ASPF_HR_MF_E_INVALIDREQUEST : ASPF_HR_E_INVALIDARG;
        return ASPF_MEDIA_OK;
    }
    AspfMp4Track *t = &s->tracks[tidx];
    bool is_key = (flags & 1u) != 0u;
    bool has_dts = (flags & 2u) != 0u;
    bool has_dur = (flags & 4u) != 0u;
    int64_t use_dts = has_dts ? dts : pts;
    uint32_t dur_ticks = 0u;
    if (has_dur && dur > 0) {
        dur_ticks = (uint32_t)(((__int128)dur * t->timescale + 5000000) / 10000000);
    }
    if (dur_ticks == 0u) {
        if (t->kind == 1u || t->kind == 2u) {
            dur_ticks = (t->fps_num > 0u && t->fps_den > 0u)
                            ? (uint32_t)(((uint64_t)t->timescale * t->fps_den) / t->fps_num)
                            : 3000u;
        } else {
            dur_ticks = (t->kind == 3u) ? 1024u : 1152u;
        }
    }
    int32_t cto = 0;
    if (pts != use_dts) {
        int64_t diff = pts - use_dts;
        cto = (int32_t)(((__int128)diff * t->timescale) / 10000000);
    }
    AspfBuf wops = {0};
    if (s->mode == 2u) {
        // Fragmented: moof + mdat
        s->frag_seq += 1u;
        uint64_t base_dt =
            use_dts > 0 ? (uint64_t)(((__uint128_t)(uint64_t)use_dts * t->timescale + 5000000u) /
                                     10000000u)
                        : t->total_ticks;
        AspfBuf frag = {0};
        size_t moof = box_begin(&frag, "moof");
        size_t mfhd = box_begin(&frag, "mfhd");
        buf_push_u32_be(&frag, 0u);
        buf_push_u32_be(&frag, s->frag_seq);
        box_end(&frag, mfhd);
        size_t traf = box_begin(&frag, "traf");
        size_t tfhd = box_begin(&frag, "tfhd");
        buf_push_u32_be(&frag, 0x00020000u); // default-base-is-moof
        buf_push_u32_be(&frag, t->track_id);
        box_end(&frag, tfhd);
        size_t tfdt = box_begin(&frag, "tfdt");
        buf_push_u32_be(&frag, 0x01000000u);
        buf_push_u64_be(&frag, base_dt);
        box_end(&frag, tfdt);
        size_t trun = box_begin(&frag, "trun");
        uint32_t tr_fl = 0x000001u | 0x000100u | 0x000200u | 0x000400u | (cto != 0 ? 0x000800u : 0u);
        buf_push_u32_be(&frag, 0x01000000u | tr_fl);
        buf_push_u32_be(&frag, 1u);
        size_t doff_pos = frag.len;
        buf_push_u32_be(&frag, 0u);
        buf_push_u32_be(&frag, dur_ticks);
        buf_push_u32_be(&frag, in_len);
        buf_push_u32_be(&frag, is_key ? 0x02000000u : 0x01010000u);
        if (cto != 0) {
            buf_push_u32_be(&frag, (uint32_t)cto);
        }
        box_end(&frag, trun);
        box_end(&frag, traf);
        box_end(&frag, moof);
        buf_patch_u32_be(&frag, doff_pos, (uint32_t)(frag.len + 8u));
        buf_push_u32_be(&frag, 8u + in_len);
        buf_push(&frag, "mdat", 4u);
        buf_push(&frag, in_buf, in_len);
        t->total_ticks += dur_ticks;
        s->cur_offset += frag.len;
        buf_push_u32_le(&wops, 1u);
        wop_push(&wops, 0u, 0u, frag.data, frag.len);
        buf_free(&frag);
    } else {
        if (t->sample_len >= ASPF_MAX_SAMPLES) {
            pthread_mutex_unlock(&g_mp4_mu);
            rep_u64[1] = ASPF_HR_E_OUTOFMEMORY;
            return ASPF_MEDIA_OK;
        }
        if (t->sample_len == t->sample_cap) {
            size_t nc = t->sample_cap == 0u ? 64u : t->sample_cap * 2u;
            AspfMp4Sample *ns = (AspfMp4Sample *)realloc(t->samples, nc * sizeof(*ns));
            if (ns == NULL) {
                pthread_mutex_unlock(&g_mp4_mu);
                rep_u64[1] = ASPF_HR_E_OUTOFMEMORY;
                return ASPF_MEDIA_OK;
            }
            t->samples = ns;
            t->sample_cap = nc;
        }
        AspfMp4Sample *sm = &t->samples[t->sample_len++];
        sm->offset = s->cur_offset;
        sm->size = in_len;
        sm->dur_ticks = dur_ticks;
        sm->cto_ticks = cto;
        sm->is_key = is_key;
        if (cto != 0) {
            t->has_ctts = true;
        }
        if (!is_key) {
            t->has_non_key = true;
        }
        t->total_ticks += dur_ticks;
        s->mdat_bytes += in_len;
        s->cur_offset += in_len;
        buf_push_u32_le(&wops, 1u);
        wop_push(&wops, 0u, 0u, in_buf, in_len);
    }
    s->started = true;
    uint64_t total_out = s->cur_offset;
    pthread_mutex_unlock(&g_mp4_mu);
    rep_u64[0] = total_out;
    rep_u64[1] = ASPF_HR_S_OK;
    int32_t rc = emit_or_spill(&wops, out_buf, out_cap, rep_u64);
    buf_free(&wops);
    return rc;
}

static int32_t op_mp4_finalize(uint64_t h, uint8_t *out_buf, uint32_t out_cap, uint64_t *rep_u64) {
    uint16_t idx = (uint16_t)(h & 0xFFFFu);
    uint16_t gen = (uint16_t)((h >> 16u) & 0xFFFFu);
    pthread_mutex_lock(&g_mp4_mu);
    if (gen == 0u || idx >= ASPF_SLOTS_MAX || !g_mp4[idx].live || g_mp4[idx].gen != gen) {
        pthread_mutex_unlock(&g_mp4_mu);
        return ASPF_MEDIA_NOT_FOUND;
    }
    AspfMp4Sink *s = g_mp4[idx].sink;
    if (s->finalized) {
        pthread_mutex_unlock(&g_mp4_mu);
        rep_u64[1] = ASPF_HR_S_OK;
        AspfBuf empty = {0};
        buf_push_u32_le(&empty, 0u);
        int32_t rc = emit_or_spill(&empty, out_buf, out_cap, rep_u64);
        buf_free(&empty);
        return rc;
    }
    AspfBuf wops = {0};
    if (s->mode == 2u) {
        buf_push_u32_le(&wops, 0u);
    } else {
        AspfBuf moov = {0};
        mp4_emit_moov(&moov, s, false);
        uint8_t mdat_sz[8];
        uint64_t sz64 = 16u + s->mdat_bytes;
        for (int i = 7; i >= 0; i--) {
            mdat_sz[7 - i] = (uint8_t)((sz64 >> ((unsigned)i * 8u)) & 0xFFu);
        }
        buf_push_u32_le(&wops, 2u);
        wop_push(&wops, 1u, s->mdat_pos + 8u, mdat_sz, 8u);
        wop_push(&wops, 1u, s->cur_offset, moov.data, moov.len);
        s->cur_offset += moov.len;
        buf_free(&moov);
    }
    s->finalized = true;
    s->started = true;
    pthread_mutex_unlock(&g_mp4_mu);
    rep_u64[1] = ASPF_HR_S_OK;
    int32_t rc = emit_or_spill(&wops, out_buf, out_cap, rep_u64);
    buf_free(&wops);
    return rc;
}

// ---------------------------------------------------------------------------
// ISO-BMFF MP4/MOV parser (shared by subops 50 & 58)
// ---------------------------------------------------------------------------

typedef struct {
    uint64_t offset;
    uint32_t size;
    bool clean;
    int64_t pts_100ns;
    int64_t dts_100ns;
    int64_t dur_100ns;
} AspfDemuxSample;

typedef struct {
    uint32_t id;
    uint8_t kind; // 1=H264, 2=HEVC, 3=AAC, 4=MP3, 5=PCM
    uint8_t nalu_len_size;
    uint8_t is_be_pcm;
    uint32_t width;
    uint32_t height;
    uint32_t timescale;
    uint32_t avg_bitrate;
    uint32_t fps_num;
    uint32_t fps_den;
    uint32_t sample_rate;
    uint16_t channels;
    uint16_t bits_per_sample;
    uint8_t *cfg;
    size_t cfg_len;
    AspfDemuxSample *samples;
    size_t sample_count;
} AspfDemuxTrack;

typedef struct {
    bool is_mov;
    double duration_secs;
    AspfDemuxTrack tracks[ASPF_MAX_TRACKS];
    uint32_t track_count;
} AspfDemuxMovie;

static void demux_movie_free(AspfDemuxMovie *m) {
    for (uint32_t i = 0u; i < m->track_count; i++) {
        free(m->tracks[i].cfg);
        free(m->tracks[i].samples);
    }
    memset(m, 0, sizeof(*m));
}

static bool mp4_next_box(const uint8_t *p, size_t len, size_t pos, uint32_t *type_out,
                         size_t *body_off, size_t *body_len, size_t *next_pos) {
    if (pos >= len || len - pos < 8u) {
        return false;
    }
    uint64_t sz = aspf_rd32_be(p + pos);
    uint32_t ty = aspf_rd32_be(p + pos + 4u);
    size_t hdr = 8u;
    if (sz == 1u) {
        if (len - pos < 16u) {
            return false;
        }
        sz = aspf_rd64_be(p + pos + 8u);
        hdr = 16u;
    } else if (sz == 0u) {
        sz = len - pos;
    }
    if (sz < hdr || sz > len - pos) {
        return false;
    }
    *type_out = ty;
    *body_off = pos + hdr;
    *body_len = (size_t)(sz - hdr);
    *next_pos = pos + (size_t)sz;
    return true;
}

typedef struct {
    uint32_t count;
    uint32_t delta;
} SttsEntry;
typedef struct {
    uint32_t count;
    int32_t offset;
} CttsEntry;
typedef struct {
    uint32_t first_chunk;
    uint32_t spc;
} StscEntry;

static void parse_mp4_trak(const uint8_t *p, size_t len, AspfDemuxMovie *mv) {
    if (mv->track_count >= ASPF_MAX_TRACKS) {
        return;
    }
    AspfDemuxTrack tr;
    memset(&tr, 0, sizeof(tr));
    tr.id = mv->track_count + 1u;
    tr.nalu_len_size = 4u;
    uint32_t hdlr_type = 0u;

    const uint8_t *stts_p = NULL, *ctts_p = NULL, *stsc_p = NULL, *stsz_p = NULL, *stco_p = NULL,
                  *stss_p = NULL;
    size_t stts_l = 0u, ctts_l = 0u, stsc_l = 0u, stsz_l = 0u, stco_l = 0u, stss_l = 0u;
    bool stco_64 = false;

    size_t pos = 0u, bo = 0u, bl = 0u, np = 0u;
    uint32_t ty = 0u;
    while (mp4_next_box(p, len, pos, &ty, &bo, &bl, &np)) {
        if (ty == aspf_fcc('t', 'k', 'h', 'd') && bl >= 24u) {
            uint8_t ver = p[bo];
            if (ver == 0u && bl >= 20u) {
                tr.id = aspf_rd32_be(p + bo + 12u);
            } else if (ver == 1u && bl >= 28u) {
                tr.id = aspf_rd32_be(p + bo + 20u);
            }
        } else if (ty == aspf_fcc('m', 'd', 'i', 'a')) {
            size_t mp = bo, mbo = 0u, mbl = 0u, mnp = 0u;
            uint32_t mty = 0u;
            while (mp4_next_box(p, bo + bl, mp, &mty, &mbo, &mbl, &mnp)) {
                if (mty == aspf_fcc('m', 'd', 'h', 'd') && mbl >= 16u) {
                    uint8_t ver = p[mbo];
                    if (ver == 0u && mbl >= 20u) {
                        tr.timescale = aspf_rd32_be(p + mbo + 12u);
                    } else if (ver == 1u && mbl >= 28u) {
                        tr.timescale = aspf_rd32_be(p + mbo + 20u);
                    }
                } else if (mty == aspf_fcc('h', 'd', 'l', 'r') && mbl >= 12u) {
                    hdlr_type = aspf_rd32_be(p + mbo + 8u);
                } else if (mty == aspf_fcc('m', 'i', 'n', 'f')) {
                    size_t ip = mbo, ibo = 0u, ibl = 0u, inp = 0u;
                    uint32_t ity = 0u;
                    while (mp4_next_box(p, mbo + mbl, ip, &ity, &ibo, &ibl, &inp)) {
                        if (ity == aspf_fcc('s', 't', 'b', 'l')) {
                            size_t sp = ibo, sbo = 0u, sbl = 0u, snp = 0u;
                            uint32_t sty = 0u;
                            while (mp4_next_box(p, ibo + ibl, sp, &sty, &sbo, &sbl, &snp)) {
                                if (sty == aspf_fcc('s', 't', 's', 'd') && sbl >= 8u) {
                                    uint32_t ec = aspf_rd32_be(p + sbo + 4u);
                                    if (ec >= 1u) {
                                        size_t ebo = 0u, ebl = 0u, enp = 0u;
                                        uint32_t ety = 0u;
                                        if (mp4_next_box(p, sbo + sbl, sbo + 8u, &ety, &ebo, &ebl,
                                                         &enp)) {
                                            if ((ety == aspf_fcc('a', 'v', 'c', '1') ||
                                                 ety == aspf_fcc('a', 'v', 'c', '3')) &&
                                                ebl >= 78u) {
                                                tr.kind = 1u;
                                                tr.width = aspf_rd16_be(p + ebo + 24u);
                                                tr.height = aspf_rd16_be(p + ebo + 26u);
                                                size_t cp = ebo + 78u, cbo = 0u, cbl = 0u, cnp = 0u;
                                                uint32_t cty = 0u;
                                                while (mp4_next_box(p, ebo + ebl, cp, &cty, &cbo,
                                                                    &cbl, &cnp)) {
                                                    if (cty == aspf_fcc('a', 'v', 'c', 'C') &&
                                                        cbl >= 7u && tr.cfg == NULL) {
                                                        tr.cfg = (uint8_t *)malloc(cbl);
                                                        if (tr.cfg != NULL) {
                                                            memcpy(tr.cfg, p + cbo, cbl);
                                                            tr.cfg_len = cbl;
                                                            tr.nalu_len_size =
                                                                (uint8_t)((p[cbo + 4u] & 3u) + 1u);
                                                        }
                                                    }
                                                    cp = cnp;
                                                }
                                            } else if ((ety == aspf_fcc('h', 'v', 'c', '1') ||
                                                        ety == aspf_fcc('h', 'e', 'v', '1')) &&
                                                       ebl >= 78u) {
                                                tr.kind = 2u;
                                                tr.width = aspf_rd16_be(p + ebo + 24u);
                                                tr.height = aspf_rd16_be(p + ebo + 26u);
                                                size_t cp = ebo + 78u, cbo = 0u, cbl = 0u, cnp = 0u;
                                                uint32_t cty = 0u;
                                                while (mp4_next_box(p, ebo + ebl, cp, &cty, &cbo,
                                                                    &cbl, &cnp)) {
                                                    if (cty == aspf_fcc('h', 'v', 'c', 'C') &&
                                                        cbl >= 23u && tr.cfg == NULL) {
                                                        tr.cfg = (uint8_t *)malloc(cbl);
                                                        if (tr.cfg != NULL) {
                                                            memcpy(tr.cfg, p + cbo, cbl);
                                                            tr.cfg_len = cbl;
                                                            tr.nalu_len_size =
                                                                (uint8_t)((p[cbo + 21u] & 3u) + 1u);
                                                        }
                                                    }
                                                    cp = cnp;
                                                }
                                            } else if ((ety == aspf_fcc('m', 'p', '4', 'a') ||
                                                        ety == aspf_fcc('.', 'm', 'p', '3')) &&
                                                       ebl >= 28u) {
                                                tr.kind = (ety == aspf_fcc('.', 'm', 'p', '3')) ? 4u : 3u;
                                                tr.channels = aspf_rd16_be(p + ebo + 16u);
                                                tr.bits_per_sample = aspf_rd16_be(p + ebo + 18u);
                                                tr.sample_rate = aspf_rd32_be(p + ebo + 24u) >> 16u;
                                                uint16_t sver = aspf_rd16_be(p + ebo + 8u);
                                                size_t aoff = 28u;
                                                if (sver == 1u && ebl >= 44u) {
                                                    aoff = 44u;
                                                } else if (sver == 2u && ebl >= 64u) {
                                                    aoff = 64u;
                                                }
                                                size_t cp = ebo + aoff, cbo = 0u, cbl = 0u, cnp = 0u;
                                                uint32_t cty = 0u;
                                                while (mp4_next_box(p, ebo + ebl, cp, &cty, &cbo,
                                                                    &cbl, &cnp)) {
                                                    if (cty == aspf_fcc('e', 's', 'd', 's') &&
                                                        cbl >= 4u && tr.cfg == NULL) {
                                                        uint8_t oti = 0u;
                                                        (void)extract_asc_from_esds(
                                                            p + cbo + 4u, cbl - 4u, &tr.cfg,
                                                            &tr.cfg_len, &oti);
                                                        if (oti == 0x69u || oti == 0x6Bu) {
                                                            tr.kind = 4u;
                                                        }
                                                    }
                                                    cp = cnp;
                                                }
                                            } else if ((ety == aspf_fcc('s', 'o', 'w', 't') ||
                                                        ety == aspf_fcc('t', 'w', 'o', 's') ||
                                                        ety == aspf_fcc('r', 'a', 'w', ' ')) &&
                                                       ebl >= 28u) {
                                                tr.kind = 5u;
                                                tr.is_be_pcm =
                                                    (ety == aspf_fcc('t', 'w', 'o', 's')) ? 1u : 0u;
                                                tr.channels = aspf_rd16_be(p + ebo + 16u);
                                                tr.bits_per_sample = aspf_rd16_be(p + ebo + 18u);
                                                tr.sample_rate = aspf_rd32_be(p + ebo + 24u) >> 16u;
                                            }
                                        }
                                    }
                                } else if (sty == aspf_fcc('s', 't', 't', 's')) {
                                    stts_p = p + sbo;
                                    stts_l = sbl;
                                } else if (sty == aspf_fcc('c', 't', 't', 's')) {
                                    ctts_p = p + sbo;
                                    ctts_l = sbl;
                                } else if (sty == aspf_fcc('s', 't', 's', 'c')) {
                                    stsc_p = p + sbo;
                                    stsc_l = sbl;
                                } else if (sty == aspf_fcc('s', 't', 's', 'z')) {
                                    stsz_p = p + sbo;
                                    stsz_l = sbl;
                                } else if (sty == aspf_fcc('s', 't', 'c', 'o')) {
                                    stco_p = p + sbo;
                                    stco_l = sbl;
                                    stco_64 = false;
                                } else if (sty == aspf_fcc('c', 'o', '6', '4')) {
                                    stco_p = p + sbo;
                                    stco_l = sbl;
                                    stco_64 = true;
                                } else if (sty == aspf_fcc('s', 't', 's', 's')) {
                                    stss_p = p + sbo;
                                    stss_l = sbl;
                                }
                                sp = snp;
                            }
                        }
                        ip = inp;
                    }
                }
                mp = mnp;
            }
        }
        pos = np;
    }

    if (tr.kind == 0u || tr.timescale == 0u || stsz_p == NULL || stsz_l < 12u || stsc_p == NULL ||
        stsc_l < 8u || stco_p == NULL || stco_l < 8u || stts_p == NULL || stts_l < 8u) {
        free(tr.cfg);
        return;
    }
    if (hdlr_type != aspf_fcc('v', 'i', 'd', 'e') && hdlr_type != aspf_fcc('s', 'o', 'u', 'n')) {
        free(tr.cfg);
        return;
    }
    uint32_t const_sz = aspf_rd32_be(stsz_p + 4u);
    uint32_t scnt = aspf_rd32_be(stsz_p + 8u);
    if (scnt > ASPF_MAX_SAMPLES) {
        free(tr.cfg);
        return;
    }
    if (const_sz == 0u && (size_t)scnt * 4u > stsz_l - 12u) {
        free(tr.cfg);
        return;
    }
    uint32_t n_stsc = aspf_rd32_be(stsc_p + 4u);
    uint32_t n_stco = aspf_rd32_be(stco_p + 4u);
    uint32_t n_stts = aspf_rd32_be(stts_p + 4u);
    if ((size_t)n_stsc * 12u > stsc_l - 8u ||
        (size_t)n_stco * (stco_64 ? 8u : 4u) > stco_l - 8u ||
        (size_t)n_stts * 8u > stts_l - 8u) {
        free(tr.cfg);
        return;
    }
    if (scnt > 0u) {
        tr.samples = (AspfDemuxSample *)calloc(scnt, sizeof(*tr.samples));
        if (tr.samples == NULL) {
            free(tr.cfg);
            return;
        }
        tr.sample_count = scnt;
        // Sample sizes
        for (uint32_t i = 0u; i < scnt; i++) {
            tr.samples[i].size =
                const_sz > 0u ? const_sz : aspf_rd32_be(stsz_p + 12u + (size_t)i * 4u);
            tr.samples[i].clean = (stss_p == NULL);
        }
        // Chunk offsets via stsc + stco/co64
        uint32_t si = 0u;
        for (uint32_t ci = 0u; ci < n_stsc && si < scnt; ci++) {
            uint32_t fc = aspf_rd32_be(stsc_p + 8u + (size_t)ci * 12u);
            uint32_t spc = aspf_rd32_be(stsc_p + 12u + (size_t)ci * 12u);
            uint32_t nc = (ci + 1u < n_stsc)
                              ? aspf_rd32_be(stsc_p + 8u + (size_t)(ci + 1u) * 12u)
                              : (n_stco + 1u);
            if (fc == 0u || nc < fc) {
                break;
            }
            for (uint32_t ch = fc; ch < nc && ch <= n_stco && si < scnt; ch++) {
                uint64_t coff = stco_64 ? aspf_rd64_be(stco_p + 8u + (size_t)(ch - 1u) * 8u)
                                        : (uint64_t)aspf_rd32_be(stco_p + 8u + (size_t)(ch - 1u) * 4u);
                for (uint32_t k = 0u; k < spc && si < scnt; k++) {
                    tr.samples[si].offset = coff;
                    coff += tr.samples[si].size;
                    si += 1u;
                }
            }
        }
        // Timestamps via stts
        si = 0u;
        uint64_t dts_t = 0u;
        uint32_t first_delta = 0u;
        for (uint32_t i = 0u; i < n_stts && si < scnt; i++) {
            uint32_t rc = aspf_rd32_be(stts_p + 8u + (size_t)i * 8u);
            uint32_t delta = aspf_rd32_be(stts_p + 12u + (size_t)i * 8u);
            if (first_delta == 0u && delta > 0u) {
                first_delta = delta;
            }
            for (uint32_t k = 0u; k < rc && si < scnt; k++) {
                int64_t dts_100 = (int64_t)(((__uint128_t)dts_t * 10000000u) / tr.timescale);
                int64_t dur_100 = (int64_t)(((__uint128_t)delta * 10000000u) / tr.timescale);
                tr.samples[si].dts_100ns = dts_100;
                tr.samples[si].pts_100ns = dts_100;
                tr.samples[si].dur_100ns = dur_100;
                dts_t += delta;
                si += 1u;
            }
        }
        if (first_delta > 0u && (tr.kind == 1u || tr.kind == 2u)) {
            tr.fps_num = tr.timescale;
            tr.fps_den = first_delta;
        }
        double tdur = (double)dts_t / (double)tr.timescale;
        if (tdur > mv->duration_secs) {
            mv->duration_secs = tdur;
        }
        // Optional ctts
        if (ctts_p != NULL && ctts_l >= 8u) {
            uint8_t cv = ctts_p[0];
            uint32_t n_ctts = aspf_rd32_be(ctts_p + 4u);
            if ((size_t)n_ctts * 8u <= ctts_l - 8u) {
                si = 0u;
                for (uint32_t i = 0u; i < n_ctts && si < scnt; i++) {
                    uint32_t rc = aspf_rd32_be(ctts_p + 8u + (size_t)i * 8u);
                    int64_t off_t = (cv == 1u)
                                        ? (int64_t)(int32_t)aspf_rd32_be(ctts_p + 12u + (size_t)i * 8u)
                                        : (int64_t)aspf_rd32_be(ctts_p + 12u + (size_t)i * 8u);
                    int64_t off_100 = (int64_t)(((__int128)off_t * 10000000) / tr.timescale);
                    for (uint32_t k = 0u; k < rc && si < scnt; k++) {
                        tr.samples[si].pts_100ns += off_100;
                        si += 1u;
                    }
                }
            }
        }
        // Optional stss
        if (stss_p != NULL && stss_l >= 8u) {
            uint32_t n_stss = aspf_rd32_be(stss_p + 4u);
            if ((size_t)n_stss * 4u <= stss_l - 8u) {
                for (uint32_t i = 0u; i < n_stss; i++) {
                    uint32_t snum = aspf_rd32_be(stss_p + 8u + (size_t)i * 4u);
                    if (snum >= 1u && snum <= scnt) {
                        tr.samples[snum - 1u].clean = true;
                    }
                }
            }
        }
    }
    mv->tracks[mv->track_count++] = tr;
}

typedef struct {
    uint32_t track_id;
    uint32_t def_dur;
    uint32_t def_size;
    uint32_t def_flags;
} Mp4Trex;

static bool mp4_append_frag_samples(size_t buf_len, size_t moof_off,
                                    const uint8_t *moof_body, size_t moof_len,
                                    const Mp4Trex *trexs, size_t trex_count, AspfDemuxMovie *mv) {
    size_t pos = 0u, bo = 0u, bl = 0u, np = 0u;
    uint32_t ty = 0u;
    while (mp4_next_box(moof_body, moof_len, pos, &ty, &bo, &bl, &np)) {
        if (ty != aspf_fcc('t', 'r', 'a', 'f')) {
            pos = np;
            continue;
        }
        const uint8_t *tp = moof_body + bo;
        size_t tl = bl;
        bool has_tfhd = false;
        uint32_t track_id = 0u;
        uint32_t def_dur = 0u, def_size = 0u, def_flags = 0u;
        bool has_base_data_off = false, base_is_moof = false, empty_dur = false;
        uint64_t base_data_off = (uint64_t)moof_off;
        bool has_tfdt = false;
        uint64_t base_dt = 0u;
        size_t tpos = 0u, tbo = 0u, tbl = 0u, tnp = 0u;
        uint32_t tty = 0u;
        while (mp4_next_box(tp, tl, tpos, &tty, &tbo, &tbl, &tnp)) {
            if (tty == aspf_fcc('t', 'f', 'h', 'd') && tbl >= 8u) {
                uint32_t vf = aspf_rd32_be(tp + tbo);
                uint32_t fl = vf & 0x00FFFFFFu;
                track_id = aspf_rd32_be(tp + tbo + 4u);
                size_t cur = tbo + 8u;
                for (size_t k = 0u; k < trex_count; k++) {
                    if (trexs[k].track_id == track_id) {
                        def_dur = trexs[k].def_dur;
                        def_size = trexs[k].def_size;
                        def_flags = trexs[k].def_flags;
                        break;
                    }
                }
                if ((fl & 0x000001u) != 0u && cur + 8u <= tbo + tbl) {
                    base_data_off = aspf_rd64_be(tp + cur);
                    has_base_data_off = true;
                    cur += 8u;
                }
                if ((fl & 0x000002u) != 0u && cur + 4u <= tbo + tbl) {
                    cur += 4u;
                }
                if ((fl & 0x000008u) != 0u && cur + 4u <= tbo + tbl) {
                    def_dur = aspf_rd32_be(tp + cur);
                    cur += 4u;
                }
                if ((fl & 0x000010u) != 0u && cur + 4u <= tbo + tbl) {
                    def_size = aspf_rd32_be(tp + cur);
                    cur += 4u;
                }
                if ((fl & 0x000020u) != 0u && cur + 4u <= tbo + tbl) {
                    def_flags = aspf_rd32_be(tp + cur);
                    cur += 4u;
                }
                empty_dur = (fl & 0x010000u) != 0u;
                base_is_moof = (fl & 0x020000u) != 0u;
                has_tfhd = true;
            } else if (tty == aspf_fcc('t', 'f', 'd', 't') && tbl >= 8u) {
                uint8_t ver = tp[tbo];
                if (ver == 0u && tbl >= 8u) {
                    base_dt = aspf_rd32_be(tp + tbo + 4u);
                    has_tfdt = true;
                } else if (ver == 1u && tbl >= 12u) {
                    base_dt = aspf_rd64_be(tp + tbo + 4u);
                    has_tfdt = true;
                }
            }
            tpos = tnp;
        }
        if (!has_tfhd) {
            pos = np;
            continue;
        }
        AspfDemuxTrack *tr = NULL;
        for (uint32_t ti = 0u; ti < mv->track_count; ti++) {
            if (mv->tracks[ti].id == track_id) {
                tr = &mv->tracks[ti];
                break;
            }
        }
        if (tr == NULL || tr->timescale == 0u) {
            pos = np;
            continue;
        }
        uint64_t cur_dts = base_dt;
        if (!has_tfdt && tr->sample_count > 0u) {
            const AspfDemuxSample *prev = &tr->samples[tr->sample_count - 1u];
            int64_t end_100 = prev->dts_100ns + prev->dur_100ns;
            if (end_100 > 0) {
                cur_dts = (uint64_t)(((__uint128_t)(uint64_t)end_100 * tr->timescale + 5000000u) /
                                     10000000u);
            }
        }
        uint64_t run_base = has_base_data_off ? base_data_off
                                              : (base_is_moof ? (uint64_t)moof_off : (uint64_t)moof_off);
        uint64_t prev_run_end = run_base;
        tpos = 0u;
        while (mp4_next_box(tp, tl, tpos, &tty, &tbo, &tbl, &tnp)) {
            if (tty != aspf_fcc('t', 'r', 'u', 'n') || tbl < 8u) {
                tpos = tnp;
                continue;
            }
            uint32_t vf = aspf_rd32_be(tp + tbo);
            uint8_t ver = (uint8_t)(vf >> 24u);
            uint32_t fl = vf & 0x00FFFFFFu;
            uint32_t scnt = aspf_rd32_be(tp + tbo + 4u);
            size_t cur = tbo + 8u;
            size_t end = tbo + tbl;
            int32_t data_off = 0;
            bool has_data_off = (fl & 0x000001u) != 0u;
            if (has_data_off) {
                if (end - cur < 4u) {
                    return false;
                }
                data_off = (int32_t)aspf_rd32_be(tp + cur);
                cur += 4u;
            }
            bool has_first_fl = (fl & 0x000004u) != 0u;
            uint32_t first_fl = def_flags;
            if (has_first_fl) {
                if (end - cur < 4u) {
                    return false;
                }
                first_fl = aspf_rd32_be(tp + cur);
                cur += 4u;
            }
            size_t row_bytes = 0u;
            if ((fl & 0x000100u) != 0u) row_bytes += 4u;
            if ((fl & 0x000200u) != 0u) row_bytes += 4u;
            if ((fl & 0x000400u) != 0u) row_bytes += 4u;
            if ((fl & 0x000800u) != 0u) row_bytes += 4u;
            if (scnt > ASPF_MAX_SAMPLES || (size_t)scnt > ASPF_MAX_SAMPLES - tr->sample_count) {
                return false;
            }
            if (row_bytes > 0u && (size_t)scnt > (end - cur) / row_bytes) {
                return false;
            }
            uint64_t data_pos = prev_run_end;
            if (has_data_off) {
                if (data_off < 0) {
                    uint64_t neg = (uint64_t)(-(int64_t)data_off);
                    if (neg > run_base) {
                        return false;
                    }
                    data_pos = run_base - neg;
                } else {
                    if ((uint64_t)data_off > UINT64_MAX - run_base) {
                        return false;
                    }
                    data_pos = run_base + (uint64_t)data_off;
                }
            }
            if (scnt > 0u) {
                size_t new_cnt = tr->sample_count + (size_t)scnt;
                AspfDemuxSample *ns =
                    (AspfDemuxSample *)realloc(tr->samples, new_cnt * sizeof(*ns));
                if (ns == NULL) {
                    return false;
                }
                tr->samples = ns;
            }
            for (uint32_t i = 0u; i < scnt; i++) {
                uint32_t sdur = empty_dur ? 0u : def_dur;
                uint32_t ssz = def_size;
                uint32_t sfl = (i == 0u && has_first_fl) ? first_fl : def_flags;
                int64_t cto = 0;
                if ((fl & 0x000100u) != 0u) {
                    sdur = aspf_rd32_be(tp + cur);
                    cur += 4u;
                }
                if ((fl & 0x000200u) != 0u) {
                    ssz = aspf_rd32_be(tp + cur);
                    cur += 4u;
                }
                if ((fl & 0x000400u) != 0u) {
                    sfl = aspf_rd32_be(tp + cur);
                    cur += 4u;
                }
                if ((fl & 0x000800u) != 0u) {
                    uint32_t raw_cto = aspf_rd32_be(tp + cur);
                    cto = (ver == 0u) ? (int64_t)raw_cto : (int64_t)(int32_t)raw_cto;
                    cur += 4u;
                }
                if (data_pos > (uint64_t)buf_len || (uint64_t)ssz > (uint64_t)buf_len - data_pos) {
                    return false;
                }
                int64_t dts_100 = (int64_t)(((__uint128_t)cur_dts * 10000000u) / tr->timescale);
                int64_t dur_100 = (int64_t)(((__uint128_t)sdur * 10000000u) / tr->timescale);
                int64_t pts_ticks = (int64_t)cur_dts + cto;
                int64_t pts_100 =
                    pts_ticks >= 0
                        ? (int64_t)(((__uint128_t)(uint64_t)pts_ticks * 10000000u) / tr->timescale)
                        : -(int64_t)(((__uint128_t)(uint64_t)(-pts_ticks) * 10000000u) /
                                     tr->timescale);
                bool clean = (tr->kind >= 3u) ? true : (((sfl >> 16u) & 1u) == 0u);
                AspfDemuxSample *dst = &tr->samples[tr->sample_count++];
                dst->offset = data_pos;
                dst->size = ssz;
                dst->clean = clean;
                dst->pts_100ns = pts_100;
                dst->dts_100ns = dts_100;
                dst->dur_100ns = dur_100;
                if ((tr->kind == 1u || tr->kind == 2u) && tr->fps_num == 0u && sdur > 0u) {
                    tr->fps_num = tr->timescale;
                    tr->fps_den = sdur;
                }
                data_pos += (uint64_t)ssz;
                cur_dts += (uint64_t)sdur;
                double tdur = (double)cur_dts / (double)tr->timescale;
                if (tdur > mv->duration_secs) {
                    mv->duration_secs = tdur;
                }
            }
            prev_run_end = data_pos;
            tpos = tnp;
        }
        pos = np;
    }
    return true;
}

static bool parse_mp4_moov(const uint8_t *buf, size_t buf_len, const uint8_t *moov_buf,
                           size_t moov_len, AspfDemuxMovie *mv) {
    memset(mv, 0, sizeof(*mv));
    const uint8_t *moov_body = NULL;
    size_t moov_body_len = 0u;
    size_t pos = 0u, bo = 0u, bl = 0u, np = 0u;
    uint32_t ty = 0u;
    while (mp4_next_box(buf, buf_len, pos, &ty, &bo, &bl, &np)) {
        if (ty == aspf_fcc('f', 't', 'y', 'p') && bl >= 4u) {
            if (aspf_rd32_be(buf + bo) == aspf_fcc('q', 't', ' ', ' ')) {
                mv->is_mov = true;
            }
        } else if (ty == aspf_fcc('m', 'o', 'o', 'v') && moov_body == NULL) {
            moov_body = buf + bo;
            moov_body_len = bl;
        }
        pos = np;
    }
    if (moov_body == NULL && moov_buf != NULL && moov_len >= 8u) {
        pos = 0u;
        while (mp4_next_box(moov_buf, moov_len, pos, &ty, &bo, &bl, &np)) {
            if (ty == aspf_fcc('m', 'o', 'o', 'v')) {
                moov_body = moov_buf + bo;
                moov_body_len = bl;
                break;
            }
            pos = np;
        }
    }
    if (moov_body == NULL) {
        return false;
    }
    Mp4Trex trexs[ASPF_MAX_TRACKS];
    size_t trex_count = 0u;
    pos = 0u;
    while (mp4_next_box(moov_body, moov_body_len, pos, &ty, &bo, &bl, &np)) {
        if (ty == aspf_fcc('m', 'v', 'h', 'd') && bl >= 20u) {
            uint8_t ver = moov_body[bo];
            if (ver == 0u && bl >= 20u) {
                uint32_t ts = aspf_rd32_be(moov_body + bo + 12u);
                uint32_t d = aspf_rd32_be(moov_body + bo + 16u);
                if (ts > 0u) {
                    mv->duration_secs = (double)d / (double)ts;
                }
            } else if (ver == 1u && bl >= 32u) {
                uint32_t ts = aspf_rd32_be(moov_body + bo + 20u);
                uint64_t d = aspf_rd64_be(moov_body + bo + 24u);
                if (ts > 0u) {
                    mv->duration_secs = (double)d / (double)ts;
                }
            }
        } else if (ty == aspf_fcc('t', 'r', 'a', 'k')) {
            parse_mp4_trak(moov_body + bo, bl, mv);
        } else if (ty == aspf_fcc('m', 'v', 'e', 'x')) {
            size_t mpos = 0u, mbo = 0u, mbl = 0u, mnp = 0u;
            uint32_t mty = 0u;
            while (mp4_next_box(moov_body + bo, bl, mpos, &mty, &mbo, &mbl, &mnp)) {
                if (mty == aspf_fcc('t', 'r', 'e', 'x') && mbl >= 24u &&
                    trex_count < ASPF_MAX_TRACKS) {
                    const uint8_t *xp = moov_body + bo + mbo;
                    trexs[trex_count].track_id = aspf_rd32_be(xp + 4u);
                    trexs[trex_count].def_dur = aspf_rd32_be(xp + 12u);
                    trexs[trex_count].def_size = aspf_rd32_be(xp + 16u);
                    trexs[trex_count].def_flags = aspf_rd32_be(xp + 20u);
                    trex_count++;
                }
                mpos = mnp;
            }
        }
        pos = np;
    }
    pos = 0u;
    while (mp4_next_box(buf, buf_len, pos, &ty, &bo, &bl, &np)) {
        if (ty == aspf_fcc('m', 'o', 'o', 'f')) {
            if (!mp4_append_frag_samples(buf_len, pos, buf + bo, bl, trexs, trex_count, mv)) {
                break;
            }
        }
        pos = np;
    }
    return true;
}

typedef struct {
    uint32_t track_idx;
    uint32_t sample_idx;
    int64_t pts_100ns;
} AspfPktRef;

static int pkt_ref_cmp(const void *a, const void *b) {
    const AspfPktRef *pa = (const AspfPktRef *)a;
    const AspfPktRef *pb = (const AspfPktRef *)b;
    if (pa->pts_100ns != pb->pts_100ns) {
        return pa->pts_100ns < pb->pts_100ns ? -1 : 1;
    }
    if (pa->track_idx != pb->track_idx) {
        return pa->track_idx < pb->track_idx ? -1 : 1;
    }
    return pa->sample_idx < pb->sample_idx ? -1 : (pa->sample_idx > pb->sample_idx ? 1 : 0);
}

// ---------------------------------------------------------------------------
// RIFF/AVI inspector (subop 51)
// ---------------------------------------------------------------------------

typedef struct {
    uint64_t offset;
    uint64_t length;
    uint8_t key;
} AspfAviFrame;

typedef struct {
    uint32_t fcc_type;
    uint32_t fcc_handler;
    uint32_t rate;
    uint32_t scale;
    uint32_t start;
    uint32_t length;
    uint32_t sample_size;
    const uint8_t *fmt;
    uint32_t fmt_len;
    AspfAviFrame *frames;
    size_t frame_len;
    size_t frame_cap;
} AspfAviTrack;

static int avi_chunk_stream(const uint8_t id[4]) {
    if (id[0] < '0' || id[0] > '9' || id[1] < '0' || id[1] > '9') {
        return -1;
    }
    return (int)(id[0] - '0') * 10 + (int)(id[1] - '0');
}

static bool avi_push_frame(AspfAviTrack *t, uint64_t off, uint64_t len, uint8_t key) {
    if (t->frame_len >= ASPF_MAX_SAMPLES) {
        return false;
    }
    if (t->frame_len == t->frame_cap) {
        size_t nc = t->frame_cap == 0u ? 64u : t->frame_cap * 2u;
        AspfAviFrame *nf = (AspfAviFrame *)realloc(t->frames, nc * sizeof(*nf));
        if (nf == NULL) {
            return false;
        }
        t->frames = nf;
        t->frame_cap = nc;
    }
    t->frames[t->frame_len].offset = off;
    t->frames[t->frame_len].length = len;
    t->frames[t->frame_len].key = key;
    t->frame_len += 1u;
    return true;
}

static int32_t op_inspect_avi(const uint8_t *p, uint32_t len, uint8_t *out_buf, uint32_t out_cap,
                              uint64_t *rep_u64) {
    if (p == NULL || len < 12u || memcmp(p, "RIFF", 4u) != 0 || memcmp(p + 8u, "AVI ", 4u) != 0) {
        rep_u64[1] = ASPF_HR_AVIERR_UNSUPPORTED;
        return ASPF_MEDIA_OK;
    }
    uint64_t riff_end = 8u + (uint64_t)aspf_rd32_le(p + 4u);
    if (riff_end > len) {
        riff_end = len;
    }
    AspfAviTrack tracks[ASPF_MAX_TRACKS];
    memset(tracks, 0, sizeof(tracks));
    uint32_t nt = 0u;
    bool has_avih = false;
    bool has_movi = false;
    size_t movi_data_off = 0u;
    size_t movi_end = 0u;
    const uint8_t *idx1 = NULL;
    size_t idx1_len = 0u;
    uint32_t hr = ASPF_HR_S_OK;

    size_t pos = 12u;
    while (pos + 8u <= riff_end) {
        uint32_t csz = aspf_rd32_le(p + pos + 4u);
        size_t body = pos + 8u;
        if (csz > riff_end - body) {
            hr = ASPF_HR_AVIERR_BADFORMAT;
            break;
        }
        if (memcmp(p + pos, "LIST", 4u) == 0 && csz >= 4u) {
            if (memcmp(p + body, "hdrl", 4u) == 0) {
                size_t hp = body + 4u;
                size_t hend = body + csz;
                while (hp + 8u <= hend) {
                    uint32_t hsz = aspf_rd32_le(p + hp + 4u);
                    size_t hb = hp + 8u;
                    if (hsz > hend - hb) {
                        hr = ASPF_HR_AVIERR_BADFORMAT;
                        break;
                    }
                    if (memcmp(p + hp, "avih", 4u) == 0 && hsz >= 56u) {
                        has_avih = true;
                    } else if (memcmp(p + hp, "LIST", 4u) == 0 && hsz >= 4u &&
                               memcmp(p + hb, "strl", 4u) == 0 && nt < ASPF_MAX_TRACKS) {
                        size_t sp = hb + 4u;
                        size_t send = hb + hsz;
                        AspfAviTrack t;
                        memset(&t, 0, sizeof(t));
                        bool got_h = false;
                        while (sp + 8u <= send) {
                            uint32_t ssz = aspf_rd32_le(p + sp + 4u);
                            size_t sb = sp + 8u;
                            if (ssz > send - sb) {
                                hr = ASPF_HR_AVIERR_BADFORMAT;
                                break;
                            }
                            if (memcmp(p + sp, "strh", 4u) == 0 && ssz >= 48u) {
                                t.fcc_type = aspf_rd32_le(p + sb);
                                t.fcc_handler = aspf_rd32_le(p + sb + 4u);
                                t.scale = aspf_rd32_le(p + sb + 20u);
                                t.rate = aspf_rd32_le(p + sb + 24u);
                                t.start = aspf_rd32_le(p + sb + 28u);
                                t.length = aspf_rd32_le(p + sb + 32u);
                                t.sample_size = aspf_rd32_le(p + sb + 44u);
                                got_h = true;
                            } else if (memcmp(p + sp, "strf", 4u) == 0 && t.fmt == NULL) {
                                t.fmt = p + sb;
                                t.fmt_len = ssz;
                            }
                            sp = sb + ssz + (ssz & 1u);
                        }
                        if (got_h && t.fmt != NULL) {
                            tracks[nt++] = t;
                        }
                    }
                    hp = hb + hsz + (hsz & 1u);
                }
            } else if (memcmp(p + body, "movi", 4u) == 0 && !has_movi) {
                has_movi = true;
                movi_data_off = body + 4u;
                movi_end = body + csz;
            }
        } else if (memcmp(p + pos, "idx1", 4u) == 0 && idx1 == NULL) {
            idx1 = p + body;
            idx1_len = csz;
        }
        if (hr != ASPF_HR_S_OK) {
            break;
        }
        pos = body + csz + (csz & 1u);
    }

    if (hr == ASPF_HR_S_OK && (!has_avih || !has_movi || nt == 0u)) {
        hr = ASPF_HR_AVIERR_BADFORMAT;
    }
    if (hr == ASPF_HR_S_OK) {
        if (idx1 != NULL && idx1_len >= 16u) {
            size_t nent = idx1_len / 16u;
            bool rel_ok = true;
            for (size_t i = 0u; i < nent; i++) {
                const uint8_t *e = idx1 + i * 16u;
                int si = avi_chunk_stream(e);
                if (si < 0 || (uint32_t)si >= nt) {
                    continue;
                }
                uint32_t off = aspf_rd32_le(e + 8u);
                if ((size_t)off >= 4u && (size_t)movi_data_off - 4u + off + 8u <= len &&
                    memcmp(p + (movi_data_off - 4u) + off, e, 4u) == 0) {
                    rel_ok = true;
                    break;
                }
                if ((size_t)off + 8u <= len && memcmp(p + off, e, 4u) == 0) {
                    rel_ok = false;
                    break;
                }
            }
            for (size_t i = 0u; i < nent; i++) {
                const uint8_t *e = idx1 + i * 16u;
                int si = avi_chunk_stream(e);
                if (si < 0 || (uint32_t)si >= nt) {
                    continue;
                }
                uint32_t fl = aspf_rd32_le(e + 4u);
                uint32_t off = aspf_rd32_le(e + 8u);
                uint32_t fsz = aspf_rd32_le(e + 12u);
                uint64_t hdr_off = rel_ok ? ((uint64_t)(movi_data_off - 4u) + off) : (uint64_t)off;
                uint64_t data_off = hdr_off + 8u;
                if (data_off > len || fsz > len - data_off) {
                    hr = ASPF_HR_AVIERR_BADFORMAT;
                    break;
                }
                if (!avi_push_frame(&tracks[si], data_off, fsz, (fl & 0x10u) ? 1u : 0u)) {
                    hr = ASPF_HR_AVIERR_MEMORY;
                    break;
                }
            }
        } else {
            size_t mp = movi_data_off;
            while (mp + 8u <= movi_end) {
                uint32_t fsz = aspf_rd32_le(p + mp + 4u);
                size_t fb = mp + 8u;
                if (fsz > movi_end - fb) {
                    break;
                }
                if (memcmp(p + mp, "LIST", 4u) == 0 && fsz >= 4u &&
                    memcmp(p + fb, "rec ", 4u) == 0) {
                    size_t rp = fb + 4u;
                    while (rp + 8u <= fb + fsz) {
                        uint32_t rsz = aspf_rd32_le(p + rp + 4u);
                        size_t rb = rp + 8u;
                        if (rsz > fb + fsz - rb) {
                            break;
                        }
                        int si = avi_chunk_stream(p + rp);
                        if (si >= 0 && (uint32_t)si < nt) {
                            (void)avi_push_frame(&tracks[si], rb, rsz, 1u);
                        }
                        rp = rb + rsz + (rsz & 1u);
                    }
                } else {
                    int si = avi_chunk_stream(p + mp);
                    if (si >= 0 && (uint32_t)si < nt) {
                        (void)avi_push_frame(&tracks[si], fb, fsz, 1u);
                    }
                }
                mp = fb + fsz + (fsz & 1u);
            }
        }
    }

    int32_t rc = ASPF_MEDIA_OK;
    if (hr == ASPF_HR_S_OK) {
        AspfBuf out = {0};
        buf_push_u32_le(&out, nt);
        for (uint32_t i = 0u; i < nt; i++) {
            const AspfAviTrack *t = &tracks[i];
            buf_push_u32_le(&out, t->fcc_type);
            buf_push_u32_le(&out, t->fcc_handler);
            buf_push_u32_le(&out, t->rate);
            buf_push_u32_le(&out, t->scale);
            buf_push_u32_le(&out, t->start);
            buf_push_u32_le(&out, t->length);
            buf_push_u32_le(&out, t->sample_size);
            buf_push_u32_le(&out, t->fmt_len);
            buf_push(&out, t->fmt, t->fmt_len);
            buf_push_u32_le(&out, (uint32_t)t->frame_len);
            for (size_t k = 0u; k < t->frame_len; k++) {
                buf_push_u64_le(&out, t->frames[k].offset);
                buf_push_u64_le(&out, t->frames[k].length);
                buf_push_u8(&out, t->frames[k].key);
            }
        }
        rep_u64[0] = nt;
        rep_u64[1] = ASPF_HR_S_OK;
        rc = emit_or_spill(&out, out_buf, out_cap, rep_u64);
        buf_free(&out);
    } else {
        rep_u64[1] = hr;
    }
    for (uint32_t i = 0u; i < nt; i++) {
        free(tracks[i].frames);
    }
    return rc;
}

// ---------------------------------------------------------------------------
// WAV / MP3 stream inspector (subop 52)
// ---------------------------------------------------------------------------

static int32_t op_inspect_audio(bool is_mp3, const uint8_t *p, uint32_t len, uint8_t *out_buf,
                                uint32_t out_cap, uint64_t *rep_u64) {
    if (p == NULL || len < 4u) {
        rep_u64[1] = ASPF_HR_MF_E_UNSUPPORTED_BS;
        return ASPF_MEDIA_OK;
    }
    AspfBuf out = {0};
    if (!is_mp3) {
        if (len < 12u || memcmp(p, "RIFF", 4u) != 0 || memcmp(p + 8u, "WAVE", 4u) != 0) {
            rep_u64[1] = ASPF_HR_MF_E_UNSUPPORTED_BS;
            return ASPF_MEDIA_OK;
        }
        uint64_t end = 8u + (uint64_t)aspf_rd32_le(p + 4u);
        if (end > len) {
            rep_u64[1] = ASPF_HR_MF_E_INVALID_FORMAT;
            return ASPF_MEDIA_OK;
        }
        const uint8_t *fmt = NULL;
        uint32_t fmt_len = 0u;
        bool has_data = false;
        uint64_t data_start = 0u, data_size = 0u;
        size_t pos = 12u;
        while (pos + 8u <= end) {
            uint32_t csz = aspf_rd32_le(p + pos + 4u);
            size_t body = pos + 8u;
            if (csz > end - body) {
                rep_u64[1] = ASPF_HR_MF_E_INVALID_FORMAT;
                return ASPF_MEDIA_OK;
            }
            if (memcmp(p + pos, "fmt ", 4u) == 0 && fmt == NULL) {
                fmt = p + body;
                fmt_len = csz;
            } else if (memcmp(p + pos, "data", 4u) == 0 && !has_data) {
                has_data = true;
                data_start = body;
                data_size = csz;
            }
            if (fmt != NULL && has_data) {
                break;
            }
            pos = body + csz + (csz & 1u);
        }
        if (fmt == NULL || !has_data || fmt_len < 16u || fmt_len > 65553u) {
            rep_u64[1] = ASPF_HR_MF_E_INVALID_FORMAT;
            return ASPF_MEDIA_OK;
        }
        uint16_t tag = aspf_rd16_le(fmt);
        uint16_t ch = aspf_rd16_le(fmt + 2u);
        uint32_t sr = aspf_rd32_le(fmt + 4u);
        uint32_t bps = aspf_rd32_le(fmt + 8u);
        uint16_t ba = aspf_rd16_le(fmt + 12u);
        uint16_t bits = aspf_rd16_le(fmt + 14u);
        uint16_t cb = (fmt_len >= 18u) ? aspf_rd16_le(fmt + 16u) : 0u;
        if (fmt_len >= 18u && 18u + cb > fmt_len) {
            rep_u64[1] = ASPF_HR_MF_E_INVALID_FORMAT;
            return ASPF_MEDIA_OK;
        }
        bool is_pcm = (tag == 1u);
        bool is_flt = (tag == 3u);
        if (tag == 0xFFFEu) {
            if (cb < 22u || fmt_len < 40u || aspf_rd16_le(fmt + 18u) > bits) {
                rep_u64[1] = ASPF_HR_MF_E_INVALID_FORMAT;
                return ASPF_MEDIA_OK;
            }
            uint32_t sub0 = aspf_rd32_le(fmt + 24u);
            is_pcm = (sub0 == 1u);
            is_flt = (sub0 == 3u);
        }
        if (!((is_pcm && (bits == 8u || bits == 16u || bits == 24u || bits == 32u)) ||
              (is_flt && (bits == 32u || bits == 64u)))) {
            rep_u64[1] = ASPF_HR_MF_E_UNSUPPORTED_BS;
            return ASPF_MEDIA_OK;
        }
        if (sr == 0u || ch == 0u || ba != (uint16_t)(ch * (bits / 8u)) || bps != sr * ba ||
            data_size % ba != 0u) {
            rep_u64[1] = ASPF_HR_MF_E_INVALID_FORMAT;
            return ASPF_MEDIA_OK;
        }
        buf_push_u8(&out, 0u);
        buf_push_zeros(&out, 3u);
        buf_push_u32_le(&out, sr);
        buf_push_u32_le(&out, ba);
        buf_push_u64_le(&out, data_start);
        buf_push_u64_le(&out, data_size);
        uint32_t out_flen = (fmt_len == 16u) ? 18u : fmt_len;
        buf_push_u32_le(&out, out_flen);
        buf_push(&out, fmt, fmt_len);
        if (fmt_len == 16u) {
            buf_push_u16_le(&out, 0u);
        }
        buf_push_u32_le(&out, 0u);
        rep_u64[0] = 1u;
        rep_u64[1] = ASPF_HR_S_OK;
        int32_t rc = emit_or_spill(&out, out_buf, out_cap, rep_u64);
        buf_free(&out);
        return rc;
    }

    size_t pos = skip_id3v2(p, len);
    size_t end = len;
    if (end - pos >= 128u && memcmp(p + end - 128u, "TAG", 3u) == 0) {
        end -= 128u;
    }
    AspfMpegHdr first;
    bool got = false;
    size_t lim = pos + 4096u < end ? pos + 4096u : end;
    while (pos + 4u <= lim) {
        if (parse_mpeg_header(p + pos, end - pos, &first) && first.layer == 3u &&
            first.frame_bytes <= end - pos) {
            got = true;
            break;
        }
        pos += 1u;
    }
    if (!got) {
        rep_u64[1] = ASPF_HR_MF_E_UNSUPPORTED_BS;
        return ASPF_MEDIA_OK;
    }
    buf_push_u8(&out, 1u);
    buf_push_zeros(&out, 3u);
    buf_push_u32_le(&out, first.sample_rate);
    buf_push_u32_le(&out, 1u);
    buf_push_u64_le(&out, pos);
    buf_push_u64_le(&out, end - pos);
    // MPEGLAYER3WAVEFORMAT (30 bytes)
    buf_push_u32_le(&out, 30u);
    buf_push_u16_le(&out, 0x0055u);
    buf_push_u16_le(&out, first.channels);
    buf_push_u32_le(&out, first.sample_rate);
    buf_push_u32_le(&out, first.bitrate_bps / 8u);
    buf_push_u16_le(&out, 1u);
    buf_push_u16_le(&out, 0u);
    buf_push_u16_le(&out, 12u);
    buf_push_u16_le(&out, 1u); // MPEGLAYER3_ID_MPEG
    buf_push_u32_le(&out, 2u); // MPEGLAYER3_FLAG_PADDING_OFF
    buf_push_u16_le(&out, (uint16_t)first.frame_bytes);
    buf_push_u16_le(&out, 1u);
    buf_push_u16_le(&out, 1393u);
    size_t pcnt_off = out.len;
    buf_push_u32_le(&out, 0u);
    uint32_t pcnt = 0u;
    uint64_t total_samples = 0u;
    bool first_frame = true;
    while (pos + 4u <= end && pcnt < ASPF_MAX_SAMPLES) {
        AspfMpegHdr h;
        if (!parse_mpeg_header(p + pos, end - pos, &h) || h.layer != 3u ||
            h.frame_bytes > end - pos) {
            break;
        }
        bool skip_hdr = first_frame && is_xing_or_vbri_frame(p + pos, h.frame_bytes, &h);
        first_frame = false;
        if (!skip_hdr) {
            int64_t pts = (int64_t)(((__uint128_t)total_samples * 10000000u) / h.sample_rate);
            int64_t dur = (int64_t)(((__uint128_t)h.samples_per_frame * 10000000u) / h.sample_rate);
            uint8_t clean = (h.frame_bytes >= 6u && p[pos + 4u] == 0u &&
                             (h.mpeg1 ? (p[pos + 5u] & 0x80u) == 0u : true))
                                ? 1u
                                : 0u;
            buf_push_u64_le(&out, pos);
            buf_push_u32_le(&out, h.frame_bytes);
            buf_push_u8(&out, clean);
            buf_push_zeros(&out, 3u);
            buf_push_u64_le(&out, (uint64_t)pts);
            buf_push_u64_le(&out, (uint64_t)dur);
            total_samples += h.samples_per_frame;
            pcnt += 1u;
        }
        pos += h.frame_bytes;
    }
    if (pcnt == 0u) {
        buf_free(&out);
        rep_u64[1] = ASPF_HR_MF_E_INVALID_FORMAT;
        return ASPF_MEDIA_OK;
    }
    if (!out.oom) {
        out.data[pcnt_off] = (uint8_t)(pcnt & 0xFFu);
        out.data[pcnt_off + 1u] = (uint8_t)((pcnt >> 8u) & 0xFFu);
        out.data[pcnt_off + 2u] = (uint8_t)((pcnt >> 16u) & 0xFFu);
        out.data[pcnt_off + 3u] = (uint8_t)((pcnt >> 24u) & 0xFFu);
    }
    rep_u64[0] = pcnt;
    rep_u64[1] = ASPF_HR_S_OK;
    int32_t rc = emit_or_spill(&out, out_buf, out_cap, rep_u64);
    buf_free(&out);
    return rc;
}

// ---------------------------------------------------------------------------
// Generic demux_buffer (subop 58) & inspect_mp4 (subop 50)
// ---------------------------------------------------------------------------

static int32_t op_inspect_mp4(const uint8_t *in_buf, uint32_t in_len, uint8_t *out_buf,
                              uint32_t out_cap, uint64_t *rep_u64) {
    if (in_buf == NULL || in_len < 8u) {
        rep_u64[1] = ASPF_HR_MF_E_UNSUPPORTED_BS;
        return ASPF_MEDIA_OK;
    }
    AspfDemuxMovie mv;
    if (!parse_mp4_moov(in_buf, in_len, NULL, 0u, &mv)) {
        rep_u64[1] = ASPF_HR_MF_E_INVALID_FORMAT;
        return ASPF_MEDIA_OK;
    }
    const char *mime = mv.is_mov ? "video/quicktime" : "video/mp4";
    size_t mlen = strlen(mime);
    AspfBuf out = {0};
    buf_push_u32_le(&out, (uint32_t)mlen);
    buf_push(&out, mime, mlen);
    buf_push_u32_le(&out, mv.track_count);
    for (uint32_t i = 0u; i < mv.track_count; i++) {
        const AspfDemuxTrack *t = &mv.tracks[i];
        buf_push_u32_le(&out, t->id);
        buf_push_u8(&out, t->kind);
        buf_push_u8(&out, t->nalu_len_size);
        buf_push_u8(&out, t->is_be_pcm);
        buf_push_u8(&out, 0u);
        buf_push_u32_le(&out, t->width);
        buf_push_u32_le(&out, t->height);
        buf_push_u32_le(&out, t->timescale);
        buf_push_u32_le(&out, t->avg_bitrate);
        buf_push_u32_le(&out, t->fps_num);
        buf_push_u32_le(&out, t->fps_den);
        buf_push_u32_le(&out, t->sample_rate);
        buf_push_u16_le(&out, t->channels);
        buf_push_u16_le(&out, t->bits_per_sample);
        buf_push_u32_le(&out, (uint32_t)t->cfg_len);
        buf_push(&out, t->cfg, t->cfg_len);
        buf_push_u32_le(&out, (uint32_t)t->sample_count);
        for (size_t k = 0u; k < t->sample_count; k++) {
            const AspfDemuxSample *sm = &t->samples[k];
            buf_push_u64_le(&out, sm->offset);
            buf_push_u32_le(&out, sm->size);
            buf_push_u8(&out, sm->clean ? 1u : 0u);
            buf_push_zeros(&out, 3u);
            buf_push_u64_le(&out, (uint64_t)sm->pts_100ns);
            buf_push_u64_le(&out, (uint64_t)sm->dts_100ns);
            buf_push_u64_le(&out, (uint64_t)sm->dur_100ns);
        }
    }
    uint32_t tc = mv.track_count;
    demux_movie_free(&mv);
    rep_u64[0] = tc;
    rep_u64[1] = ASPF_HR_S_OK;
    int32_t rc = emit_or_spill(&out, out_buf, out_cap, rep_u64);
    buf_free(&out);
    return rc;
}

static int32_t op_demux_buffer(uint32_t container_kind, uint32_t buf_len, uint32_t moov_len,
                               uint64_t moov_offset, bool has_moov_offset, uint64_t skip_packets,
                               const uint8_t *in_buf, uint32_t in_len, uint8_t *out_buf,
                               uint32_t out_cap, uint64_t *rep_u64) {
    if (container_kind != 1u) {
        // 0 = WebM/Matroska (unsupported without FFmpeg) and all other containers.
        return ASPF_MEDIA_NOT_SUPPORTED;
    }
    if ((uint64_t)buf_len + (uint64_t)moov_len > in_len || in_buf == NULL) {
        return ASPF_MEDIA_INVALID_ARG;
    }
    const uint8_t *buf = in_buf;
    const uint8_t *moov_buf = moov_len > 0u ? (in_buf + buf_len) : NULL;
    AspfDemuxMovie mv;
    if (!parse_mp4_moov(buf, buf_len, moov_buf, moov_len, &mv)) {
        rep_u64[5] = ASPF_HR_MF_E_INVALID_FORMAT;
        return ASPF_MEDIA_INVALID_ARG;
    }
    size_t total_pkts = 0u;
    for (uint32_t i = 0u; i < mv.track_count; i++) {
        total_pkts += mv.tracks[i].sample_count;
    }
    AspfPktRef *refs = NULL;
    if (total_pkts > 0u) {
        refs = (AspfPktRef *)malloc(total_pkts * sizeof(*refs));
        if (refs == NULL) {
            demux_movie_free(&mv);
            return ASPF_MEDIA_INVALID_ARG;
        }
        size_t ri = 0u;
        for (uint32_t i = 0u; i < mv.track_count; i++) {
            for (size_t k = 0u; k < mv.tracks[i].sample_count; k++) {
                refs[ri].track_idx = i;
                refs[ri].sample_idx = (uint32_t)k;
                refs[ri].pts_100ns = mv.tracks[i].samples[k].pts_100ns;
                ri += 1u;
            }
        }
        qsort(refs, total_pkts, sizeof(*refs), pkt_ref_cmp);
    }
    AspfBuf out = {0};
    buf_push_u64_le(&out, aspf_f64_bits(mv.duration_secs));
    buf_push_u32_le(&out, mv.track_count);
    for (uint32_t i = 0u; i < mv.track_count; i++) {
        const AspfDemuxTrack *t = &mv.tracks[i];
        bool is_vid = (t->kind == 1u || t->kind == 2u);
        const char *cname = "unknown";
        switch (t->kind) {
            case 1u:
                cname = "avc1";
                break;
            case 2u:
                cname = "hev1";
                break;
            case 3u:
                cname = "aac";
                break;
            case 4u:
                cname = "mp3";
                break;
            case 5u:
                cname = "pcm";
                break;
            default:
                break;
        }
        uint32_t nlen = (uint32_t)strlen(cname);
        buf_push_u64_le(&out, (uint64_t)t->id);
        buf_push_u32_le(&out, is_vid ? 1u : 0u);
        buf_push_u64_le(&out, (uint64_t)t->width);
        buf_push_u64_le(&out, (uint64_t)t->height);
        buf_push_u32_le(&out, (uint32_t)t->bits_per_sample);
        buf_push_u32_le(&out, (uint32_t)t->channels);
        buf_push_u32_le(&out, aspf_f32_bits((float)t->sample_rate));
        buf_push_u32_le(&out, nlen);
        buf_push(&out, cname, nlen);
        buf_push_u32_le(&out, (uint32_t)t->cfg_len);
        buf_push(&out, t->cfg, t->cfg_len);
    }
    size_t pcnt_off = out.len;
    buf_push_u32_le(&out, 0u);
    uint32_t emitted = 0u;
    size_t start_i = skip_packets < total_pkts ? (size_t)skip_packets : total_pkts;
    for (size_t i = start_i; i < total_pkts; i++) {
        const AspfDemuxTrack *t = &mv.tracks[refs[i].track_idx];
        const AspfDemuxSample *sm = &t->samples[refs[i].sample_idx];
        const uint8_t *src = NULL;
        if (sm->offset <= buf_len && sm->size <= buf_len - sm->offset) {
            src = buf + sm->offset;
        } else if (has_moov_offset && moov_buf != NULL && sm->offset >= moov_offset &&
                   sm->offset - moov_offset <= moov_len &&
                   sm->size <= moov_len - (sm->offset - moov_offset)) {
            src = moov_buf + (sm->offset - moov_offset);
        }
        if (src == NULL) {
            continue;
        }
        float ts_ms = (float)((double)sm->pts_100ns / 10000.0);
        buf_push_u64_le(&out, (uint64_t)t->id);
        buf_push_u32_le(&out, aspf_f32_bits(ts_ms));
        buf_push_u8(&out, sm->clean ? 1u : 0u);
        buf_push_zeros(&out, 3u);
        buf_push_u32_le(&out, sm->size);
        buf_push(&out, src, sm->size);
        emitted += 1u;
    }
    if (!out.oom) {
        out.data[pcnt_off] = (uint8_t)(emitted & 0xFFu);
        out.data[pcnt_off + 1u] = (uint8_t)((emitted >> 8u) & 0xFFu);
        out.data[pcnt_off + 2u] = (uint8_t)((emitted >> 16u) & 0xFFu);
        out.data[pcnt_off + 3u] = (uint8_t)((emitted >> 24u) & 0xFFu);
    }
    uint32_t tc = mv.track_count;
    free(refs);
    demux_movie_free(&mv);
    rep_u64[0] = tc;
    rep_u64[1] = emitted;
    int32_t rc = emit_or_spill(&out, out_buf, out_cap, rep_u64);
    buf_free(&out);
    return rc;
}

// ---------------------------------------------------------------------------
// Public dispatch entry point
// ---------------------------------------------------------------------------

int32_t aspf_runner_media_dispatch(uint32_t subop, uint64_t a0, uint64_t a1, uint64_t a2,
                                   uint64_t a3, uint64_t a4, uint64_t a5, uint64_t a6, uint64_t a7,
                                   const uint8_t *in_buf, uint32_t in_len, uint8_t *out_buf,
                                   uint32_t out_cap, uint64_t *rep_u64) {
    (void)a7;
    if (rep_u64 == NULL) {
        return ASPF_MEDIA_INVALID_ARG;
    }
    for (int i = 0; i < 6; i++) {
        rep_u64[i] = 0u;
    }
    if ((in_len > 0u && in_buf == NULL) || (out_cap > 0u && out_buf == NULL)) {
        return ASPF_MEDIA_INVALID_ARG;
    }

    switch (subop) {
        case 38u:
            return op_take_spill(a0, a1, a2, out_buf, out_cap, rep_u64);
        case 39u:
            return op_drop_spill(a0);
        case 30u:
            return op_mp4_open((uint32_t)a0, (uint32_t)a1, (uint32_t)a2, in_buf, in_len, out_buf,
                               out_cap, rep_u64);
        case 31u: {
            uint16_t idx = (uint16_t)(a0 & 0xFFFFu);
            uint16_t gen = (uint16_t)((a0 >> 16u) & 0xFFFFu);
            pthread_mutex_lock(&g_mp4_mu);
            bool started = (gen != 0u && idx < ASPF_SLOTS_MAX && g_mp4[idx].live &&
                            g_mp4[idx].gen == gen && g_mp4[idx].sink->started);
            pthread_mutex_unlock(&g_mp4_mu);
            rep_u64[0] = started ? 1u : 0u;
            return ASPF_MEDIA_OK;
        }
        case 32u:
            return op_mp4_sample(a0, a1, a2, (int64_t)a3, (int64_t)a4, (int64_t)a5, in_buf, in_len,
                                 out_buf, out_cap, rep_u64);
        case 33u:
            return op_mp4_finalize(a0, out_buf, out_cap, rep_u64);
        case 34u: {
            uint16_t idx = (uint16_t)(a0 & 0xFFFFu);
            uint16_t gen = (uint16_t)((a0 >> 16u) & 0xFFFFu);
            AspfMp4Sink *s = NULL;
            pthread_mutex_lock(&g_mp4_mu);
            if (gen != 0u && idx < ASPF_SLOTS_MAX && g_mp4[idx].live && g_mp4[idx].gen == gen) {
                s = g_mp4[idx].sink;
                g_mp4[idx].sink = NULL;
                g_mp4[idx].live = false;
                g_mp4[idx].gen = aspf_next_gen(g_mp4[idx].gen);
            }
            pthread_mutex_unlock(&g_mp4_mu);
            mp4_sink_free(s);
            rep_u64[0] = s != NULL ? 1u : 0u;
            return ASPF_MEDIA_OK;
        }
        case 50u:
            return op_inspect_mp4(in_buf, in_len, out_buf, out_cap, rep_u64);
        case 51u:
            return op_inspect_avi(in_buf, in_len, out_buf, out_cap, rep_u64);
        case 52u:
            return op_inspect_audio(a0 != 0u, in_buf, in_len, out_buf, out_cap, rep_u64);
        case 57u:
            rep_u64[0] = 1u;
            return ASPF_MEDIA_OK;
        case 58u:
            return op_demux_buffer((uint32_t)a0, (uint32_t)a1, (uint32_t)a2, a3, a4 != 0u, a5,
                                   in_buf, in_len, out_buf, out_cap, rep_u64);
#if ASPF_HAVE_APPLE_MEDIA
        case 20u: { // H264_DEC_OPEN (a0==1 probe)
            if (a0 == 1u || a0 == 2u) {
                rep_u64[0] = 1u;
                return ASPF_MEDIA_OK;
            }
            if (a0 != 0u) {
                return ASPF_MEDIA_INVALID_ARG;
            }
            AspfVtDec *d = vt_dec_new(false);
            if (d == NULL) {
                rep_u64[5] = ASPF_HR_E_OUTOFMEMORY;
                return ASPF_MEDIA_OK;
            }
            uint32_t handle = 0u;
            pthread_mutex_lock(&g_h264_mu);
            for (uint16_t i = 0u; i < ASPF_SLOTS_MAX; i++) {
                if (!g_h264[i].live && !g_h264[i].busy) {
                    g_h264[i].gen = aspf_next_gen(g_h264[i].gen);
                    g_h264[i].live = true;
                    g_h264[i].dec = d;
                    handle = aspf_make_handle(g_h264[i].gen, i);
                    break;
                }
            }
            pthread_mutex_unlock(&g_h264_mu);
            if (handle == 0u) {
                vt_dec_free(d);
                rep_u64[5] = ASPF_HR_E_OUTOFMEMORY;
            }
            rep_u64[0] = handle;
            return ASPF_MEDIA_OK;
        }
        case 21u: { // H264_DEC_CONFIGURE (a1==a2==0 => in = lp(sps)||lp(pps); else raw sps||pps)
            uint16_t idx = 0u;
            AspfVtDec *d = h264_acquire(a0, &idx);
            if (d == NULL) {
                return ASPF_MEDIA_NOT_FOUND;
            }
            const uint8_t *sps_p = NULL;
            const uint8_t *pps_p = NULL;
            size_t sps_l = 0u;
            size_t pps_l = 0u;
            if (a1 == 0u && a2 == 0u) {
                if (in_len < 8u || in_buf == NULL) {
                    h264_release(idx);
                    rep_u64[0] = ASPF_HR_E_INVALIDARG;
                    rep_u64[5] = ASPF_HR_E_INVALIDARG;
                    return ASPF_MEDIA_OK;
                }
                sps_l = aspf_rd32_le(in_buf);
                if (sps_l == 0u || sps_l > in_len - 4u || in_len - 4u - sps_l < 4u) {
                    h264_release(idx);
                    rep_u64[0] = ASPF_HR_E_INVALIDARG;
                    rep_u64[5] = ASPF_HR_E_INVALIDARG;
                    return ASPF_MEDIA_OK;
                }
                sps_p = in_buf + 4u;
                pps_l = aspf_rd32_le(in_buf + 4u + sps_l);
                if (pps_l == 0u || pps_l > in_len - 8u - sps_l) {
                    h264_release(idx);
                    rep_u64[0] = ASPF_HR_E_INVALIDARG;
                    rep_u64[5] = ASPF_HR_E_INVALIDARG;
                    return ASPF_MEDIA_OK;
                }
                pps_p = in_buf + 8u + sps_l;
            } else {
                if (a1 == 0u || a2 == 0u || a1 > in_len || a2 > in_len - a1 || in_buf == NULL) {
                    h264_release(idx);
                    rep_u64[0] = ASPF_HR_E_INVALIDARG;
                    rep_u64[5] = ASPF_HR_E_INVALIDARG;
                    return ASPF_MEDIA_OK;
                }
                sps_p = in_buf;
                sps_l = (size_t)a1;
                pps_p = in_buf + a1;
                pps_l = (size_t)a2;
            }
            vt_dec_clear_pending(d);
            OSStatus st = vt_dec_configure_h264(d, sps_p, sps_l, pps_p, pps_l);
            h264_release(idx);
            uint32_t hr = (st == noErr) ? ASPF_HR_S_OK : ASPF_HR_E_FAIL;
            rep_u64[0] = hr;
            rep_u64[5] = (uint32_t)st;
            return ASPF_MEDIA_OK;
        }
        case 22u: { // H264_DEC_DECODE (a1==0 => raw NV12 for wgfx; a1&0x10 => packed frame list)
            uint16_t idx = 0u;
            AspfVtDec *d = h264_acquire(a0, &idx);
            if (d == NULL) {
                return ASPF_MEDIA_NOT_FOUND;
            }
            if ((a1 & 0x10u) == 0u) {
                // Raw single-frame NV12 contract (matches `W25-1C` `wgfx` `#1530`).
                if (d->pending_nv12 != NULL && d->pending_au_len == in_len) {
                    rep_u64[0] = d->pending_w;
                    rep_u64[1] = d->pending_h;
                    rep_u64[4] = (uint64_t)d->pending_nv12_len;
                    rep_u64[5] = ASPF_HR_S_OK;
                    if (d->pending_nv12_len <= (size_t)out_cap) {
                        if (d->pending_nv12_len > 0u && out_buf != NULL) {
                            memcpy(out_buf, d->pending_nv12, d->pending_nv12_len);
                        }
                        vt_dec_clear_pending(d);
                        h264_release(idx);
                        return ASPF_MEDIA_OK;
                    }
                    h264_release(idx);
                    return ASPF_MEDIA_BUFFER_TOO_SMALL;
                }
                vt_dec_clear_pending(d);
                AspfVideoFrameNode *frames = NULL;
                OSStatus st = vt_dec_decode_framed(d, in_buf, in_len, false, 0, false, 0, &frames);
                if (st != noErr) {
                    vframe_list_free(frames);
                    h264_release(idx);
                    rep_u64[5] = ASPF_HR_E_FAIL;
                    return ASPF_MEDIA_OK;
                }
                if (frames == NULL) {
                    h264_release(idx);
                    rep_u64[5] = UINT32_C(0x8000000A); // E_PENDING
                    return ASPF_MEDIA_OK;
                }
                size_t total = frames->y_len + frames->uv_len * 2u;
                uint32_t fw = frames->width;
                uint32_t fh = frames->height;
                if (total <= (size_t)out_cap && out_buf != NULL) {
                    memcpy(out_buf, frames->y, frames->y_len);
                    uint8_t *dst = out_buf + frames->y_len;
                    for (size_t i = 0u; i < frames->uv_len; i++) {
                        dst[i * 2u] = frames->u[i];
                        dst[i * 2u + 1u] = frames->v[i];
                    }
                    vframe_list_free(frames);
                    h264_release(idx);
                    rep_u64[0] = fw;
                    rep_u64[1] = fh;
                    rep_u64[4] = (uint64_t)total;
                    rep_u64[5] = ASPF_HR_S_OK;
                    return ASPF_MEDIA_OK;
                }
                uint8_t *stash = (total <= ASPF_SPILL_MAX_BYTES) ? (uint8_t *)malloc(total) : NULL;
                if (stash != NULL) {
                    memcpy(stash, frames->y, frames->y_len);
                    uint8_t *dst = stash + frames->y_len;
                    for (size_t i = 0u; i < frames->uv_len; i++) {
                        dst[i * 2u] = frames->u[i];
                        dst[i * 2u + 1u] = frames->v[i];
                    }
                    d->pending_nv12 = stash;
                    d->pending_nv12_len = total;
                    d->pending_w = fw;
                    d->pending_h = fh;
                    d->pending_au_len = in_len;
                }
                vframe_list_free(frames);
                h264_release(idx);
                rep_u64[0] = fw;
                rep_u64[1] = fh;
                rep_u64[4] = (uint64_t)total;
                rep_u64[5] = ASPF_HR_S_OK;
                return ASPF_MEDIA_BUFFER_TOO_SMALL;
            }
            bool want_nv12 = (a1 & 1u) != 0u;
            bool has_ts = (a1 & 2u) != 0u;
            bool has_dur = (a1 & 4u) != 0u;
            bool inline_ps = (a1 & 8u) != 0u;
            const uint8_t *au = in_buf;
            size_t au_len = in_len;
            OSStatus st = noErr;
            if (inline_ps) {
                if (in_len < 8u) {
                    h264_release(idx);
                    rep_u64[1] = ASPF_HR_E_INVALIDARG;
                    return ASPF_MEDIA_OK;
                }
                uint32_t sl = aspf_rd32_le(in_buf);
                uint32_t pl = aspf_rd32_le(in_buf + 4u);
                if (sl > in_len - 8u || pl > in_len - 8u - sl) {
                    h264_release(idx);
                    rep_u64[1] = ASPF_HR_E_INVALIDARG;
                    return ASPF_MEDIA_OK;
                }
                if (sl > 0u && pl > 0u) {
                    st = vt_dec_configure_h264(d, in_buf + 8u, sl, in_buf + 8u + sl, pl);
                }
                au = in_buf + 8u + sl + pl;
                au_len = in_len - 8u - sl - pl;
            }
            AspfVideoFrameNode *frames = NULL;
            if (st == noErr) {
                st = vt_dec_decode_framed(d, au, au_len, has_ts, (int64_t)a2, has_dur, (int64_t)a3,
                                          &frames);
            }
            h264_release(idx);
            if (st != noErr) {
                vframe_list_free(frames);
                rep_u64[1] = ASPF_HR_E_FAIL;
                rep_u64[5] = (uint32_t)st;
                return ASPF_MEDIA_OK;
            }
            AspfBuf out = {0};
            uint32_t cnt = pack_h264_frames(&out, frames, want_nv12);
            vframe_list_free(frames);
            rep_u64[0] = cnt;
            rep_u64[1] = ASPF_HR_S_OK;
            int32_t rc = emit_or_spill(&out, out_buf, out_cap, rep_u64);
            buf_free(&out);
            return rc;
        }
        case 23u: { // H264_DEC_DRAIN
            uint16_t idx = 0u;
            AspfVtDec *d = h264_acquire(a0, &idx);
            if (d == NULL) {
                return ASPF_MEDIA_NOT_FOUND;
            }
            AspfVideoFrameNode *frames = vt_dec_drain(d);
            h264_release(idx);
            AspfBuf out = {0};
            uint32_t cnt = pack_h264_frames(&out, frames, (a1 & 1u) != 0u);
            vframe_list_free(frames);
            rep_u64[0] = cnt;
            rep_u64[1] = ASPF_HR_S_OK;
            int32_t rc = emit_or_spill(&out, out_buf, out_cap, rep_u64);
            buf_free(&out);
            return rc;
        }
        case 24u: { // H264_DEC_FLUSH
            uint16_t idx = 0u;
            AspfVtDec *d = h264_acquire(a0, &idx);
            if (d == NULL) {
                return ASPF_MEDIA_NOT_FOUND;
            }
            vt_dec_clear_pending(d);
            vframe_list_free(vt_dec_drain(d));
            h264_release(idx);
            return ASPF_MEDIA_OK;
        }
        case 25u: { // H264_DEC_CLOSE
            uint16_t idx = (uint16_t)(a0 & 0xFFFFu);
            uint16_t gen = (uint16_t)((a0 >> 16u) & 0xFFFFu);
            AspfVtDec *d = NULL;
            if ((a0 >> 32u) == 0u && gen != 0u && idx < ASPF_SLOTS_MAX) {
                pthread_mutex_lock(&g_h264_mu);
                if (g_h264[idx].live && !g_h264[idx].busy && g_h264[idx].gen == gen) {
                    d = g_h264[idx].dec;
                    g_h264[idx].dec = NULL;
                    g_h264[idx].live = false;
                    g_h264[idx].gen = aspf_next_gen(g_h264[idx].gen);
                }
                pthread_mutex_unlock(&g_h264_mu);
            }
            vt_dec_free(d);
            rep_u64[0] = d != NULL ? 1u : 0u;
            return ASPF_MEDIA_OK;
        }
        case 37u: { // VID_ENC_OPEN
            uint32_t codec = (uint32_t)a0;
            uint32_t ifmt = (uint32_t)a1;
            uint32_t w = (uint32_t)a2;
            uint32_t h = (uint32_t)a3;
            uint32_t fps_n = (uint32_t)a4;
            uint32_t fps_d = (uint32_t)a5;
            uint32_t br = (uint32_t)a6;
            if (codec > 1u || ifmt > 3u || w < 2u || h < 2u || w > ASPF_MAX_VIDEO_DIM ||
                h > ASPF_MAX_VIDEO_DIM || fps_d == 0u) {
                rep_u64[1] = ASPF_HR_E_INVALIDARG;
                return ASPF_MEDIA_OK;
            }
            AspfVtEnc *e = (AspfVtEnc *)calloc(1u, sizeof(*e));
            if (e == NULL) {
                rep_u64[1] = ASPF_HR_E_OUTOFMEMORY;
                return ASPF_MEDIA_OK;
            }
            e->sink = (AspfVtEncSink *)calloc(1u, sizeof(*e->sink));
            if (e->sink == NULL) {
                free(e);
                rep_u64[1] = ASPF_HR_E_OUTOFMEMORY;
                return ASPF_MEDIA_OK;
            }
            pthread_mutex_init(&e->sink->mu, NULL);
            e->is_hevc = (codec == 1u);
            e->sink->is_hevc = e->is_hevc;
            e->input_fmt = ifmt;
            e->width = w;
            e->height = h;
            e->force_key = true;
            CFDictionaryRef spec = NULL;
#if TARGET_OS_OSX
            const void *skeys[1] = {
                kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder};
            const void *svals[1] = {kCFBooleanTrue};
            spec = CFDictionaryCreate(kCFAllocatorDefault, skeys, svals, 1,
                                      &kCFTypeDictionaryKeyCallBacks,
                                      &kCFTypeDictionaryValueCallBacks);
#endif
            CMVideoCodecType ct = e->is_hevc ? kCMVideoCodecType_HEVC : kCMVideoCodecType_H264;
            OSStatus st = VTCompressionSessionCreate(kCFAllocatorDefault, (int32_t)w, (int32_t)h,
                                                     ct, spec, NULL, NULL, vt_enc_output_cb,
                                                     e->sink, &e->sess);
            if (spec != NULL) {
                CFRelease(spec);
            }
            if (st != noErr || e->sess == NULL) {
                vt_enc_free(e);
                rep_u64[1] = ASPF_HR_MF_E_CODEC_NOT_FOUND;
                rep_u64[5] = (uint32_t)st;
                return ASPF_MEDIA_OK;
            }
            (void)VTSessionSetProperty(e->sess, kVTCompressionPropertyKey_RealTime,
                                       kCFBooleanFalse);
            (void)VTSessionSetProperty(e->sess, kVTCompressionPropertyKey_AllowFrameReordering,
                                       kCFBooleanFalse);
            (void)VTSessionSetProperty(
                e->sess, kVTCompressionPropertyKey_ProfileLevel,
                e->is_hevc ? kVTProfileLevel_HEVC_Main_AutoLevel
                           : kVTProfileLevel_H264_High_AutoLevel);
            if (br > 0u) {
                int32_t bri = (br > (uint32_t)INT32_MAX) ? INT32_MAX : (int32_t)br;
                CFNumberRef n = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &bri);
                if (n != NULL) {
                    (void)VTSessionSetProperty(e->sess, kVTCompressionPropertyKey_AverageBitRate,
                                               n);
                    CFRelease(n);
                }
            }
            if (fps_n > 0u) {
                double fps = (double)fps_n / (double)fps_d;
                CFNumberRef n = CFNumberCreate(kCFAllocatorDefault, kCFNumberFloat64Type, &fps);
                if (n != NULL) {
                    (void)VTSessionSetProperty(e->sess, kVTCompressionPropertyKey_ExpectedFrameRate,
                                               n);
                    CFRelease(n);
                }
            }
            (void)VTCompressionSessionPrepareToEncodeFrames(e->sess);
            uint32_t handle = 0u;
            pthread_mutex_lock(&g_venc_mu);
            for (uint16_t i = 0u; i < ASPF_SLOTS_MAX; i++) {
                if (!g_venc[i].live && !g_venc[i].busy) {
                    g_venc[i].gen = aspf_next_gen(g_venc[i].gen);
                    g_venc[i].live = true;
                    g_venc[i].enc = e;
                    handle = aspf_make_handle(g_venc[i].gen, i);
                    break;
                }
            }
            pthread_mutex_unlock(&g_venc_mu);
            if (handle == 0u) {
                vt_enc_free(e);
                rep_u64[1] = ASPF_HR_E_OUTOFMEMORY;
                return ASPF_MEDIA_OK;
            }
            rep_u64[0] = handle;
            rep_u64[1] = ASPF_HR_S_OK;
            return ASPF_MEDIA_OK;
        }
        case 26u: { // VID_ENC_ENCODE
            uint16_t idx = 0u;
            AspfVtEnc *e = venc_acquire(a0, &idx);
            if (e == NULL) {
                return ASPF_MEDIA_NOT_FOUND;
            }
            bool has_stride = (a1 != 0u);
            int32_t ss = (int32_t)(uint32_t)a2;
            OSType pf = kCVPixelFormatType_32BGRA;
            if (e->input_fmt == 1u) {
                pf = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
            } else if (e->input_fmt == 2u) {
                pf = kCVPixelFormatType_420YpCbCr8Planar;
            } else if (e->input_fmt == 3u) {
                pf = kCVPixelFormatType_422YpCbCr8_yuvs;
            }
            CVPixelBufferRef pb = NULL;
            CVReturn cvr =
                CVPixelBufferCreate(kCFAllocatorDefault, e->width, e->height, pf, NULL, &pb);
            if (cvr != kCVReturnSuccess || pb == NULL) {
                venc_release(idx);
                rep_u64[1] = ASPF_HR_E_OUTOFMEMORY;
                return ASPF_MEDIA_OK;
            }
            CVPixelBufferLockBaseAddress(pb, 0u);
            bool cp_ok = false;
            size_t used = 0u;
            if (e->input_fmt == 0u || e->input_fmt == 3u) {
                size_t bpp = e->input_fmt == 0u ? 4u : 2u;
                size_t rb = (size_t)e->width * bpp;
                int32_t st_in = has_stride ? ss : (int32_t)rb;
                cp_ok = copy_plane_stride((uint8_t *)CVPixelBufferGetBaseAddress(pb),
                                          CVPixelBufferGetBytesPerRow(pb), in_buf, in_len, rb,
                                          e->height, st_in, &used);
            } else if (e->input_fmt == 1u) {
                size_t cw = (e->width + 1u) / 2u;
                size_t ch = (e->height + 1u) / 2u;
                int32_t st_y = has_stride ? ss : (int32_t)e->width;
                size_t u0 = 0u, u1 = 0u;
                if (copy_plane_stride((uint8_t *)CVPixelBufferGetBaseAddressOfPlane(pb, 0u),
                                      CVPixelBufferGetBytesPerRowOfPlane(pb, 0u), in_buf, in_len,
                                      e->width, e->height, st_y, &u0)) {
                    int32_t st_uv = has_stride ? ss : (int32_t)(cw * 2u);
                    cp_ok = copy_plane_stride(
                        (uint8_t *)CVPixelBufferGetBaseAddressOfPlane(pb, 1u),
                        CVPixelBufferGetBytesPerRowOfPlane(pb, 1u), in_buf + u0, in_len - u0,
                        cw * 2u, ch, st_uv, &u1);
                }
            } else {
                size_t cw = (e->width + 1u) / 2u;
                size_t ch = (e->height + 1u) / 2u;
                int32_t st_y = has_stride ? ss : (int32_t)e->width;
                int32_t st_c = has_stride ? (ss / 2) : (int32_t)cw;
                size_t u0 = 0u, u1 = 0u, u2 = 0u;
                if (copy_plane_stride((uint8_t *)CVPixelBufferGetBaseAddressOfPlane(pb, 0u),
                                      CVPixelBufferGetBytesPerRowOfPlane(pb, 0u), in_buf, in_len,
                                      e->width, e->height, st_y, &u0) &&
                    copy_plane_stride((uint8_t *)CVPixelBufferGetBaseAddressOfPlane(pb, 1u),
                                      CVPixelBufferGetBytesPerRowOfPlane(pb, 1u), in_buf + u0,
                                      in_len - u0, cw, ch, st_c, &u1)) {
                    cp_ok = copy_plane_stride(
                        (uint8_t *)CVPixelBufferGetBaseAddressOfPlane(pb, 2u),
                        CVPixelBufferGetBytesPerRowOfPlane(pb, 2u), in_buf + u0 + u1,
                        in_len - u0 - u1, cw, ch, st_c, &u2);
                }
            }
            CVPixelBufferUnlockBaseAddress(pb, 0u);
            if (!cp_ok) {
                CVPixelBufferRelease(pb);
                venc_release(idx);
                rep_u64[1] = ASPF_HR_E_INVALIDARG;
                return ASPF_MEDIA_OK;
            }
            CFDictionaryRef fprops = NULL;
            if (e->force_key) {
                const void *k[1] = {kVTEncodeFrameOptionKey_ForceKeyFrame};
                const void *v[1] = {kCFBooleanTrue};
                fprops = CFDictionaryCreate(kCFAllocatorDefault, k, v, 1,
                                            &kCFTypeDictionaryKeyCallBacks,
                                            &kCFTypeDictionaryValueCallBacks);
                e->force_key = false;
            }
            CMTime pts = CMTimeMake((int64_t)a3, 10000000);
            CMTime dur = ((int64_t)a4 > 0) ? CMTimeMake((int64_t)a4, 10000000) : kCMTimeInvalid;
            VTEncodeInfoFlags ifl = 0u;
            OSStatus st =
                VTCompressionSessionEncodeFrame(e->sess, pb, pts, dur, fprops, NULL, &ifl);
            if (fprops != NULL) {
                CFRelease(fprops);
            }
            CVPixelBufferRelease(pb);
            pthread_mutex_lock(&e->sink->mu);
            OSStatus cb_err = e->sink->last_err;
            e->sink->last_err = noErr;
            AspfEncPktNode *pkts = e->sink->head;
            e->sink->head = NULL;
            e->sink->tail = NULL;
            pthread_mutex_unlock(&e->sink->mu);
            venc_release(idx);
            if (st != noErr || cb_err != noErr) {
                epkt_list_free(pkts);
                rep_u64[1] = ASPF_HR_E_FAIL;
                rep_u64[5] = (uint32_t)(st != noErr ? st : cb_err);
                return ASPF_MEDIA_OK;
            }
            AspfBuf out = {0};
            uint32_t cnt = pack_enc_packets(&out, pkts);
            epkt_list_free(pkts);
            rep_u64[0] = cnt;
            rep_u64[1] = ASPF_HR_S_OK;
            int32_t rc = emit_or_spill(&out, out_buf, out_cap, rep_u64);
            buf_free(&out);
            return rc;
        }
        case 27u: { // VID_ENC_FLUSH
            uint16_t idx = 0u;
            AspfVtEnc *e = venc_acquire(a0, &idx);
            if (e == NULL) {
                return ASPF_MEDIA_NOT_FOUND;
            }
            OSStatus st = VTCompressionSessionCompleteFrames(e->sess, kCMTimeInvalid);
            pthread_mutex_lock(&e->sink->mu);
            OSStatus cb_err = e->sink->last_err;
            e->sink->last_err = noErr;
            AspfEncPktNode *pkts = e->sink->head;
            e->sink->head = NULL;
            e->sink->tail = NULL;
            pthread_mutex_unlock(&e->sink->mu);
            venc_release(idx);
            if (st != noErr || cb_err != noErr) {
                epkt_list_free(pkts);
                rep_u64[1] = ASPF_HR_E_FAIL;
                rep_u64[5] = (uint32_t)(st != noErr ? st : cb_err);
                return ASPF_MEDIA_OK;
            }
            AspfBuf out = {0};
            uint32_t cnt = pack_enc_packets(&out, pkts);
            epkt_list_free(pkts);
            rep_u64[0] = cnt;
            rep_u64[1] = ASPF_HR_S_OK;
            int32_t rc = emit_or_spill(&out, out_buf, out_cap, rep_u64);
            buf_free(&out);
            return rc;
        }
        case 28u: { // VID_ENC_CODEC_CONFIG
            uint16_t idx = 0u;
            AspfVtEnc *e = venc_acquire(a0, &idx);
            if (e == NULL) {
                return ASPF_MEDIA_NOT_FOUND;
            }
            AspfBuf cfg = {0};
            bool has = false;
            pthread_mutex_lock(&e->sink->mu);
            if (e->sink->codec_cfg != NULL && e->sink->codec_cfg_len > 0u) {
                buf_push(&cfg, e->sink->codec_cfg, e->sink->codec_cfg_len);
                has = true;
            }
            pthread_mutex_unlock(&e->sink->mu);
            venc_release(idx);
            rep_u64[0] = has ? 1u : 0u;
            int32_t rc = has ? emit_or_spill(&cfg, out_buf, out_cap, rep_u64) : ASPF_MEDIA_OK;
            buf_free(&cfg);
            return rc;
        }
        case 29u: { // VID_ENC_CLOSE
            uint16_t idx = (uint16_t)(a0 & 0xFFFFu);
            uint16_t gen = (uint16_t)((a0 >> 16u) & 0xFFFFu);
            AspfVtEnc *e = NULL;
            if ((a0 >> 32u) == 0u && gen != 0u && idx < ASPF_SLOTS_MAX) {
                pthread_mutex_lock(&g_venc_mu);
                if (g_venc[idx].live && !g_venc[idx].busy && g_venc[idx].gen == gen) {
                    e = g_venc[idx].enc;
                    g_venc[idx].enc = NULL;
                    g_venc[idx].live = false;
                    g_venc[idx].gen = aspf_next_gen(g_venc[idx].gen);
                }
                pthread_mutex_unlock(&g_venc_mu);
            }
            vt_enc_free(e);
            rep_u64[0] = e != NULL ? 1u : 0u;
            return ASPF_MEDIA_OK;
        }
        case 36u: { // VID_ENC_DISCARD
            uint16_t idx = 0u;
            AspfVtEnc *e = venc_acquire(a0, &idx);
            if (e == NULL) {
                return ASPF_MEDIA_NOT_FOUND;
            }
            (void)VTCompressionSessionCompleteFrames(e->sess, kCMTimeInvalid);
            pthread_mutex_lock(&e->sink->mu);
            epkt_list_free(e->sink->head);
            e->sink->head = NULL;
            e->sink->tail = NULL;
            e->sink->last_err = noErr;
            pthread_mutex_unlock(&e->sink->mu);
            e->force_key = true;
            venc_release(idx);
            rep_u64[0] = ASPF_HR_S_OK;
            return ASPF_MEDIA_OK;
        }
        case 40u:
            return op_decode_mp3_packet(in_buf, in_len, (uint16_t)a0, (uint32_t)a1, (uint16_t)a2,
                                        (uint16_t)a3, out_buf, out_cap, rep_u64);
        case 41u: { // AAC_ENC_OPEN
            uint32_t sr = (uint32_t)a0;
            uint16_t ch = (uint16_t)a1;
            uint16_t bits = (uint16_t)a2;
            bool is_flt = (a3 != 0u);
            uint32_t br = (uint32_t)a4;
            if (sr == 0u || ch == 0u || ch > 6u ||
                !((is_flt && bits == 32u) || (!is_flt && (bits == 16u || bits == 24u || bits == 32u)))) {
                rep_u64[2] = ASPF_HR_E_INVALIDARG;
                return ASPF_MEDIA_OK;
            }
            AudioStreamBasicDescription src;
            memset(&src, 0, sizeof(src));
            src.mSampleRate = (Float64)sr;
            src.mFormatID = kAudioFormatLinearPCM;
            src.mFormatFlags = (is_flt ? kAudioFormatFlagIsFloat : kAudioFormatFlagIsSignedInteger) |
                               kAudioFormatFlagIsPacked;
            src.mBitsPerChannel = bits;
            src.mChannelsPerFrame = ch;
            src.mFramesPerPacket = 1u;
            src.mBytesPerFrame = (UInt32)(ch * (bits / 8u));
            src.mBytesPerPacket = src.mBytesPerFrame;
            AudioStreamBasicDescription dst;
            memset(&dst, 0, sizeof(dst));
            dst.mSampleRate = (Float64)sr;
            dst.mFormatID = kAudioFormatMPEG4AAC;
            dst.mFramesPerPacket = 1024u;
            dst.mChannelsPerFrame = ch;
            AudioConverterRef conv = NULL;
            OSStatus st = AudioConverterNew(&src, &dst, &conv);
            if (st != noErr || conv == NULL) {
                rep_u64[2] = ASPF_HR_MF_E_CODEC_NOT_FOUND;
                rep_u64[5] = (uint32_t)st;
                return ASPF_MEDIA_OK;
            }
            if (br > 0u) {
                UInt32 b32 = br;
                (void)AudioConverterSetProperty(conv, kAudioConverterEncodeBitRate, sizeof(b32),
                                                &b32);
            }
            UInt32 max_pkt = 0u;
            UInt32 msz = sizeof(max_pkt);
            if (AudioConverterGetProperty(conv, kAudioConverterPropertyMaximumOutputPacketSize,
                                          &msz, &max_pkt) != noErr ||
                max_pkt == 0u) {
                max_pkt = (UInt32)(ch * 1536u);
            }
            AudioConverterPrimeInfo pinfo;
            memset(&pinfo, 0, sizeof(pinfo));
            UInt32 psz = sizeof(pinfo);
            uint32_t prime = 0u;
            if (AudioConverterGetProperty(conv, kAudioConverterPrimeInfo, &psz, &pinfo) == noErr) {
                prime = pinfo.leadingFrames;
            }
            AspfBuf asc_buf = {0};
            UInt32 csz = 0u;
            if (AudioConverterGetPropertyInfo(conv, kAudioConverterCompressionMagicCookie, &csz,
                                              NULL) == noErr &&
                csz > 0u && csz <= 4096u) {
                uint8_t *ck = (uint8_t *)malloc(csz);
                if (ck != NULL &&
                    AudioConverterGetProperty(conv, kAudioConverterCompressionMagicCookie, &csz,
                                              ck) == noErr) {
                    uint8_t *ap = NULL;
                    size_t al = 0u;
                    if (extract_asc_from_esds(ck, csz, &ap, &al, NULL)) {
                        buf_push(&asc_buf, ap, al);
                        free(ap);
                    }
                }
                free(ck);
            }
            if (asc_buf.len == 0u) {
                uint8_t def[2];
                build_aac_lc_asc(sr, ch, def);
                buf_push(&asc_buf, def, 2u);
            }
            AspfAacEnc *e = (AspfAacEnc *)calloc(1u, sizeof(*e));
            if (e == NULL) {
                AudioConverterDispose(conv);
                buf_free(&asc_buf);
                rep_u64[2] = ASPF_HR_E_OUTOFMEMORY;
                return ASPF_MEDIA_OK;
            }
            e->conv = conv;
            e->sample_rate = sr;
            e->channels = ch;
            e->frame_bytes = src.mBytesPerFrame;
            e->max_out_pkt = max_pkt;
            e->leading_prime = prime;
            uint32_t handle = 0u;
            pthread_mutex_lock(&g_aenc_mu);
            for (uint16_t i = 0u; i < ASPF_SLOTS_MAX; i++) {
                if (!g_aenc[i].live && !g_aenc[i].busy) {
                    g_aenc[i].gen = aspf_next_gen(g_aenc[i].gen);
                    g_aenc[i].live = true;
                    g_aenc[i].enc = e;
                    handle = aspf_make_handle(g_aenc[i].gen, i);
                    break;
                }
            }
            pthread_mutex_unlock(&g_aenc_mu);
            if (handle == 0u) {
                aac_enc_free(e);
                buf_free(&asc_buf);
                rep_u64[2] = ASPF_HR_E_OUTOFMEMORY;
                return ASPF_MEDIA_OK;
            }
            rep_u64[0] = handle;
            rep_u64[1] = prime;
            rep_u64[2] = ASPF_HR_S_OK;
            int32_t rc = emit_or_spill(&asc_buf, out_buf, out_cap, rep_u64);
            buf_free(&asc_buf);
            return rc;
        }
        case 42u: { // AAC_ENC_ENCODE
            uint16_t idx = 0u;
            AspfAacEnc *e = aenc_acquire(a0, &idx);
            if (e == NULL) {
                return ASPF_MEDIA_NOT_FOUND;
            }
            bool eof = (a1 != 0u);
            if (in_len > 0u) {
                if (!e->has_seg) {
                    e->has_seg = true;
                    e->seg_pts = (int64_t)a2;
                    e->samples_emitted = 0u;
                }
                buf_push(&e->queue, in_buf, in_len);
            }
            AspfBuf out = {0};
            buf_push_u32_le(&out, 0u);
            uint32_t cnt = 0u;
            OSStatus err = noErr;
            if (e->has_seg) {
                size_t chunk = 1024u * e->frame_bytes;
                uint8_t *ob = (uint8_t *)malloc(e->max_out_pkt);
                if (ob == NULL) {
                    aenc_release(idx);
                    buf_free(&out);
                    rep_u64[1] = ASPF_HR_E_OUTOFMEMORY;
                    return ASPF_MEDIA_OK;
                }
                uint32_t spins = 0u;
                while (eof || e->queue.len >= chunk) {
                    AspfAacFeedCtx fc = {e, eof, 0u};
                    UInt32 np = 1u;
                    AudioStreamPacketDescription pd;
                    memset(&pd, 0, sizeof(pd));
                    AudioBufferList abl;
                    abl.mNumberBuffers = 1u;
                    abl.mBuffers[0].mNumberChannels = e->channels;
                    abl.mBuffers[0].mDataByteSize = e->max_out_pkt;
                    abl.mBuffers[0].mData = ob;
                    OSStatus st = AudioConverterFillComplexBuffer(e->conv, aac_enc_input_proc, &fc,
                                                                  &np, &abl, &pd);
                    if (st != noErr && st != ASPF_AUDIO_NO_MORE_DATA) {
                        err = st;
                        break;
                    }
                    if (np > 0u && pd.mDataByteSize > 0u) {
                        size_t off = pd.mStartOffset > 0 ? (size_t)pd.mStartOffset : 0u;
                        size_t plen = pd.mDataByteSize;
                        if (off <= e->max_out_pkt && plen <= e->max_out_pkt - off) {
                            int64_t pts = e->seg_pts + (int64_t)(((__int128)e->samples_emitted *
                                                                  10000000) /
                                                                 e->sample_rate);
                            int64_t dur = (int64_t)(((__int128)1024 * 10000000) / e->sample_rate);
                            e->samples_emitted += 1024u;
                            buf_push_u64_le(&out, (uint64_t)pts);
                            buf_push_u64_le(&out, (uint64_t)dur);
                            buf_push_u8(&out, 1u);
                            buf_push_u8(&out, 0u);
                            buf_push_u16_le(&out, 0u);
                            buf_push_u32_le(&out, (uint32_t)plen);
                            buf_push(&out, ob + off, plen);
                            cnt += 1u;
                        }
                    }
                    if (st == ASPF_AUDIO_NO_MORE_DATA) {
                        break;
                    }
                    if (np == 0u) {
                        if (!eof || fc.consumed == 0u || ++spins > 64u) {
                            break;
                        }
                    }
                }
                free(ob);
                if (eof) {
                    e->queue.len = 0u;
                    e->has_seg = false;
                }
            }
            aenc_release(idx);
            if (err != noErr) {
                buf_free(&out);
                rep_u64[1] = ASPF_HR_E_FAIL;
                rep_u64[5] = (uint32_t)err;
                return ASPF_MEDIA_OK;
            }
            if (!out.oom) {
                out.data[0] = (uint8_t)(cnt & 0xFFu);
                out.data[1] = (uint8_t)((cnt >> 8u) & 0xFFu);
                out.data[2] = (uint8_t)((cnt >> 16u) & 0xFFu);
                out.data[3] = (uint8_t)((cnt >> 24u) & 0xFFu);
            }
            rep_u64[0] = cnt;
            rep_u64[1] = ASPF_HR_S_OK;
            int32_t rc = emit_or_spill(&out, out_buf, out_cap, rep_u64);
            buf_free(&out);
            return rc;
        }
        case 43u: { // AAC_ENC_RESET
            uint16_t idx = 0u;
            AspfAacEnc *e = aenc_acquire(a0, &idx);
            if (e == NULL) {
                return ASPF_MEDIA_NOT_FOUND;
            }
            e->queue.len = 0u;
            e->has_seg = false;
            e->samples_emitted = 0u;
            OSStatus st = AudioConverterReset(e->conv);
            free(e->active_buf);
            e->active_buf = NULL;
            e->active_cap = 0u;
            aenc_release(idx);
            rep_u64[0] = (st == noErr) ? ASPF_HR_S_OK : ASPF_HR_E_FAIL;
            rep_u64[5] = (uint32_t)st;
            return ASPF_MEDIA_OK;
        }
        case 44u: { // AAC_ENC_CLOSE
            uint16_t idx = (uint16_t)(a0 & 0xFFFFu);
            uint16_t gen = (uint16_t)((a0 >> 16u) & 0xFFFFu);
            AspfAacEnc *e = NULL;
            if ((a0 >> 32u) == 0u && gen != 0u && idx < ASPF_SLOTS_MAX) {
                pthread_mutex_lock(&g_aenc_mu);
                if (g_aenc[idx].live && !g_aenc[idx].busy && g_aenc[idx].gen == gen) {
                    e = g_aenc[idx].enc;
                    g_aenc[idx].enc = NULL;
                    g_aenc[idx].live = false;
                    g_aenc[idx].gen = aspf_next_gen(g_aenc[idx].gen);
                }
                pthread_mutex_unlock(&g_aenc_mu);
            }
            aac_enc_free(e);
            rep_u64[0] = e != NULL ? 1u : 0u;
            return ASPF_MEDIA_OK;
        }
        case 53u: { // MEDIA_HAS_DECODER
            int32_t cid = (int32_t)(uint32_t)a0;
            bool ok = false;
            if (cid == ASPF_AV_CODEC_H264 || cid == ASPF_AV_CODEC_HEVC) {
                ok = true;
            } else if (cid == ASPF_AV_CODEC_MP3) {
                ok = audio_format_has_decoder(kAudioFormatMPEGLayer3);
            } else if (cid == ASPF_AV_CODEC_AAC) {
                ok = audio_format_has_decoder(kAudioFormatMPEG4AAC);
            } else if (cid == ASPF_AV_CODEC_MP2) {
                ok = audio_format_has_decoder(kAudioFormatMPEGLayer2);
            } else if (cid == ASPF_AV_CODEC_OPUS) {
                ok = audio_format_has_decoder(kAudioFormatOpus);
            }
            rep_u64[0] = ok ? 1u : 0u;
            return ASPF_MEDIA_OK;
        }
        case 54u: { // MEDIA_DECODER_OPEN
            int32_t cid = (int32_t)(uint32_t)a0;
            uint16_t hint_ch = (uint16_t)a2;
            uint32_t hint_sr = (uint32_t)a3;
            bool is_vid = (cid == ASPF_AV_CODEC_H264 || cid == ASPF_AV_CODEC_HEVC);
            bool is_aud = (cid == ASPF_AV_CODEC_MP3 || cid == ASPF_AV_CODEC_AAC ||
                           cid == ASPF_AV_CODEC_MP2 || cid == ASPF_AV_CODEC_OPUS);
            if (!is_vid && !is_aud) {
                return ASPF_MEDIA_NOT_SUPPORTED;
            }
            AspfMediaDec *m = (AspfMediaDec *)calloc(1u, sizeof(*m));
            if (m == NULL) {
                return ASPF_MEDIA_INVALID_ARG;
            }
            m->codec_id = cid;
            m->is_video = is_vid;
            m->a_ch = hint_ch;
            m->a_sr = hint_sr;
            if (in_len > 0u) {
                m->extradata = (uint8_t *)malloc(in_len);
                if (m->extradata == NULL) {
                    media_dec_free(m);
                    return ASPF_MEDIA_INVALID_ARG;
                }
                memcpy(m->extradata, in_buf, in_len);
                m->extradata_len = in_len;
            }
            if (is_vid) {
                m->vdec = vt_dec_new(cid == ASPF_AV_CODEC_HEVC);
                if (m->vdec == NULL) {
                    media_dec_free(m);
                    return ASPF_MEDIA_INVALID_ARG;
                }
                if (in_len > 0u && !is_annex_b(in_buf, in_len)) {
                    (void)(cid == ASPF_AV_CODEC_HEVC ? vt_dec_configure_hvcc(m->vdec, in_buf, in_len)
                                                     : vt_dec_configure_avcc(m->vdec, in_buf, in_len));
                }
            } else if (cid == ASPF_AV_CODEC_AAC) {
                if (in_len >= 2u && in_buf[0] != 0x03u) {
                    parse_aac_asc(in_buf, in_len, &m->a_sr, &m->a_ch);
                }
                if (m->a_sr > 0u && m->a_ch > 0u) {
                    OSStatus st = media_dec_init_audio(m, m->a_sr, m->a_ch, 1024u);
                    if (st != noErr) {
                        media_dec_free(m);
                        rep_u64[5] = (uint32_t)st;
                        return ASPF_MEDIA_NOT_SUPPORTED;
                    }
                }
            } else if (cid == ASPF_AV_CODEC_OPUS) {
                if (in_len >= 19u && memcmp(in_buf, "OpusHead", 8u) == 0) {
                    m->a_ch = in_buf[9];
                    m->a_sr = 48000u;
                }
                if (m->a_sr == 0u) {
                    m->a_sr = 48000u;
                }
                OSStatus st = media_dec_init_audio(m, m->a_sr, m->a_ch > 0u ? m->a_ch : 2u, 0u);
                if (st != noErr) {
                    media_dec_free(m);
                    rep_u64[5] = (uint32_t)st;
                    return ASPF_MEDIA_NOT_SUPPORTED;
                }
            } else if (m->a_sr > 0u && m->a_ch > 0u) {
                (void)media_dec_init_audio(m, m->a_sr, m->a_ch, 0u);
            }
            uint32_t handle = 0u;
            pthread_mutex_lock(&g_mdec_mu);
            for (uint16_t i = 0u; i < ASPF_SLOTS_MAX; i++) {
                if (!g_mdec[i].live && !g_mdec[i].busy) {
                    g_mdec[i].gen = aspf_next_gen(g_mdec[i].gen);
                    g_mdec[i].live = true;
                    g_mdec[i].dec = m;
                    handle = aspf_make_handle(g_mdec[i].gen, i);
                    break;
                }
            }
            pthread_mutex_unlock(&g_mdec_mu);
            if (handle == 0u) {
                media_dec_free(m);
                return ASPF_MEDIA_INVALID_ARG;
            }
            rep_u64[0] = handle;
            rep_u64[1] = is_vid ? 1u : 0u;
            return ASPF_MEDIA_OK;
        }
        case 55u: { // MEDIA_DECODE_PACKET
            uint16_t idx = 0u;
            AspfMediaDec *m = mdec_acquire(a0, &idx);
            if (m == NULL) {
                return ASPF_MEDIA_NOT_FOUND;
            }
            uint32_t ts_ms = (uint32_t)a1;
            bool is_drain = (a2 & 1u) != 0u;
            uint32_t dlen = (uint32_t)a3;
            if (dlen > in_len) {
                mdec_release(idx);
                return ASPF_MEDIA_INVALID_ARG;
            }
            AspfBuf out = {0};
            uint32_t cnt = 0u;
            OSStatus st = noErr;
            if (m->is_video) {
                AspfVideoFrameNode *frames = NULL;
                if (is_drain) {
                    frames = vt_dec_drain(m->vdec);
                } else if (dlen > 0u) {
                    int64_t pts = (int64_t)ts_ms * 10000;
                    if (is_annex_b(in_buf, dlen)) {
                        st = vt_dec_decode_annex_b(m->vdec, in_buf, dlen, true, pts, false, 0,
                                                   &frames);
                    } else {
                        st = vt_dec_decode_framed(m->vdec, in_buf, dlen, true, pts, false, 0,
                                                  &frames);
                    }
                }
                for (AspfVideoFrameNode *f = frames; f != NULL; f = f->next) {
                    cnt += 1u;
                }
                buf_push_u32_le(&out, cnt);
                for (AspfVideoFrameNode *f = frames; f != NULL; f = f->next) {
                    uint32_t fts = f->has_ts ? (uint32_t)(f->pts / 10000) : ts_ms;
                    buf_push_u8(&out, 0u);
                    buf_push_zeros(&out, 3u);
                    buf_push_u32_le(&out, fts);
                    buf_push_u32_le(&out, f->width);
                    buf_push_u32_le(&out, f->height);
                    buf_push_u32_le(&out, (uint32_t)f->y_len);
                    buf_push_u32_le(&out, (uint32_t)f->uv_len);
                    buf_push_u32_le(&out, (uint32_t)f->uv_len);
                    buf_push_u32_le(&out, 0u);
                    buf_push(&out, f->y, f->y_len);
                    buf_push(&out, f->u, f->uv_len);
                    buf_push(&out, f->v, f->uv_len);
                }
                vframe_list_free(frames);
            } else {
                buf_push_u32_le(&out, 0u);
                if (!is_drain && dlen > 0u) {
                    if (m->aconv == NULL) {
                        if (m->codec_id == ASPF_AV_CODEC_MP3 || m->codec_id == ASPF_AV_CODEC_MP2) {
                            AspfMpegHdr h;
                            if (parse_mpeg_header(in_buf, dlen, &h)) {
                                st = media_dec_init_audio(m, h.sample_rate, h.channels,
                                                          h.samples_per_frame);
                            } else {
                                st = ASPF_OS_PARAM_ERR;
                            }
                        } else {
                            st = media_dec_init_audio(m, m->a_sr, m->a_ch, 1024u);
                        }
                    }
                    if (st == noErr && m->aconv != NULL) {
                        uint16_t ch = m->a_ch;
                        AspfBuf inter = {0};
                        float tmp[4096];
                        AspfAudioPktFeed feed;
                        memset(&feed, 0, sizeof(feed));
                        feed.data = in_buf;
                        feed.len = dlen;
                        feed.channels = ch;
                        for (int iter = 0; iter < 64; iter++) {
                            UInt32 nf = (UInt32)(4096u / ch);
                            AudioBufferList abl;
                            abl.mNumberBuffers = 1u;
                            abl.mBuffers[0].mNumberChannels = ch;
                            abl.mBuffers[0].mDataByteSize = nf * ch * 4u;
                            abl.mBuffers[0].mData = tmp;
                            OSStatus fst = AudioConverterFillComplexBuffer(
                                m->aconv, audio_pkt_feed_proc, &feed, &nf, &abl, NULL);
                            if (nf > 0u) {
                                buf_push(&inter, tmp, (size_t)nf * ch * 4u);
                            }
                            if (fst == ASPF_AUDIO_NO_MORE_DATA || nf == 0u || fst != noErr) {
                                if (fst != noErr && fst != ASPF_AUDIO_NO_MORE_DATA) {
                                    st = fst;
                                }
                                break;
                            }
                        }
                        if (inter.len >= (size_t)ch * 4u) {
                            size_t spc = inter.len / ((size_t)ch * 4u);
                            buf_push_u8(&out, 1u);
                            buf_push_zeros(&out, 3u);
                            buf_push_u32_le(&out, ts_ms);
                            buf_push_u32_le(&out, (uint32_t)ch);
                            buf_push_u32_le(&out, (uint32_t)spc);
                            buf_push_u32_le(&out, (uint32_t)(spc * ch * 4u));
                            // Deinterleave to channel-major planar f32.
                            for (uint16_t c = 0u; c < ch; c++) {
                                for (size_t f = 0u; f < spc; f++) {
                                    buf_push(&out, inter.data + (f * ch + c) * 4u, 4u);
                                }
                            }
                            cnt = 1u;
                        }
                        buf_free(&inter);
                    }
                } else if (is_drain && m->aconv != NULL) {
                    (void)AudioConverterReset(m->aconv);
                }
                if (!out.oom) {
                    out.data[0] = (uint8_t)(cnt & 0xFFu);
                    out.data[1] = 0u;
                    out.data[2] = 0u;
                    out.data[3] = 0u;
                }
            }
            mdec_release(idx);
            if (st != noErr && cnt == 0u) {
                buf_free(&out);
                rep_u64[1] = 1u;
                rep_u64[5] = (uint32_t)st;
                return ASPF_MEDIA_OK;
            }
            rep_u64[0] = cnt;
            rep_u64[1] = 0u;
            int32_t rc = emit_or_spill(&out, out_buf, out_cap, rep_u64);
            buf_free(&out);
            return rc;
        }
        case 56u: { // MEDIA_DECODER_CLOSE
            uint16_t idx = (uint16_t)(a0 & 0xFFFFu);
            uint16_t gen = (uint16_t)((a0 >> 16u) & 0xFFFFu);
            AspfMediaDec *m = NULL;
            if ((a0 >> 32u) == 0u && gen != 0u && idx < ASPF_SLOTS_MAX) {
                pthread_mutex_lock(&g_mdec_mu);
                if (g_mdec[idx].live && !g_mdec[idx].busy && g_mdec[idx].gen == gen) {
                    m = g_mdec[idx].dec;
                    g_mdec[idx].dec = NULL;
                    g_mdec[idx].live = false;
                    g_mdec[idx].gen = aspf_next_gen(g_mdec[idx].gen);
                }
                pthread_mutex_unlock(&g_mdec_mu);
            }
            media_dec_free(m);
            rep_u64[0] = m != NULL ? 1u : 0u;
            return ASPF_MEDIA_OK;
        }
#endif // ASPF_HAVE_APPLE_MEDIA
        default:
            return ASPF_MEDIA_NOT_SUPPORTED;
    }
}
