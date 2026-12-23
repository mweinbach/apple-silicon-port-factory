#include "vt_hevc.h"

#include <limits.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>

#if defined(__APPLE__)
#include <TargetConditionals.h>
#if TARGET_OS_OSX || TARGET_OS_IOS
#define ASPF_VT_AVAILABLE 1
#endif
#endif

static void aspf_vt_set_err(int32_t *out_err, int32_t *out_osstatus, int32_t err, int32_t osstatus) {
    if (out_err != NULL) {
        *out_err = err;
    }
    if (out_osstatus != NULL) {
        *out_osstatus = osstatus;
    }
}

#if defined(ASPF_VT_AVAILABLE)

#include <CoreFoundation/CoreFoundation.h>
#include <CoreMedia/CoreMedia.h>
#include <CoreVideo/CoreVideo.h>
#include <VideoToolbox/VideoToolbox.h>
#include <pthread.h>

enum {
    ASPF_VT_STATE_ACTIVE    = 1u,
    ASPF_VT_STATE_FINISHING = 2u,
    ASPF_VT_STATE_FINISHED  = 3u,
    ASPF_VT_STATE_FAILED    = 4u
};

#define ASPF_VT_FREE_END UINT32_MAX

typedef struct {
    uint64_t offset;
    uint64_t len;
    uint8_t is_keyframe;
} aspf_vt_frame_meta_t;

typedef struct {
    pthread_mutex_t api_mu;
    uint32_t refs;
    uint32_t state;
    uint8_t destroyed;
    uint32_t src_w;
    uint32_t src_h;
    uint64_t y_bytes;
    uint64_t uv_bytes;
    uint64_t expected_frame_bytes;
    OSType pixel_format;
    int32_t timescale;
    int64_t step;
    int64_t frame_idx;
    CMTime duration;
    VTCompressionSessionRef session;

    pthread_mutex_t mu;
    int32_t cb_err;
    int32_t cb_osstatus;
    uint8_t *vps;
    uint32_t vps_len;
    uint8_t *sps;
    uint32_t sps_len;
    uint8_t *pps;
    uint32_t pps_len;
    uint8_t *payload;
    size_t payload_len;
    size_t payload_cap;
    aspf_vt_frame_meta_t *frames;
    size_t frame_count;
    size_t frame_cap;
} aspf_vt_encoder_t;

typedef struct {
    aspf_vt_encoder_t *ptr;
    uint32_t gen;
    uint32_t next_free;
} aspf_vt_slot_t;

/*
 * Generational handle table mapping non-zero `(gen << 32) | idx` (`gen != 0`,
 * `idx < UINT32_MAX`) to heap-allocated `aspf_vt_encoder_t *`. Forged, stale,
 * misaligned, or freed handles are rejected without dereferencing raw integers.
 *
 * Lock discipline: `g_vt_table_mu` protects only the slot table and `s->refs`
 * and is never held alongside `s->api_mu`, `s->mu`, or any VideoToolbox call.
 * `aspf_vt_output_callback` takes only `s->mu`, and session teardown in
 * finish/destroy runs with zero locks held so callbacks cannot deadlock.
 */
static pthread_mutex_t g_vt_table_mu = PTHREAD_MUTEX_INITIALIZER;
static aspf_vt_slot_t *g_vt_slots = NULL;
static size_t g_vt_cap = 0u;
static uint32_t g_vt_free_head = ASPF_VT_FREE_END;

static void aspf_vt_free_encoder(aspf_vt_encoder_t *s) {
    if (s == NULL) {
        return;
    }
    if (s->session != NULL) {
        VTCompressionSessionRef session = s->session;
        s->session = NULL;
        (void)VTCompressionSessionCompleteFrames(session, kCMTimeInvalid);
        VTCompressionSessionInvalidate(session);
        CFRelease(session);
    }
    (void)pthread_mutex_destroy(&s->mu);
    (void)pthread_mutex_destroy(&s->api_mu);
    free(s->vps);
    free(s->sps);
    free(s->pps);
    free(s->payload);
    free(s->frames);
    free(s);
}

static uint64_t aspf_vt_table_insert(aspf_vt_encoder_t *s) {
    pthread_mutex_lock(&g_vt_table_mu);
    if (g_vt_free_head == ASPF_VT_FREE_END) {
        if (g_vt_cap >= (size_t)UINT32_MAX) {
            pthread_mutex_unlock(&g_vt_table_mu);
            return 0u;
        }
        size_t new_cap = (g_vt_cap == 0u)
            ? 16u
            : ((g_vt_cap > (size_t)UINT32_MAX / 2u) ? (size_t)UINT32_MAX : g_vt_cap * 2u);
        if (new_cap > SIZE_MAX / sizeof(aspf_vt_slot_t)) {
            pthread_mutex_unlock(&g_vt_table_mu);
            return 0u;
        }
        aspf_vt_slot_t *grown = (aspf_vt_slot_t *)realloc(g_vt_slots, new_cap * sizeof(aspf_vt_slot_t));
        if (grown == NULL) {
            pthread_mutex_unlock(&g_vt_table_mu);
            return 0u;
        }
        for (size_t i = g_vt_cap; i < new_cap; ++i) {
            grown[i].ptr = NULL;
            grown[i].gen = 1u;
            grown[i].next_free = (i + 1u < new_cap) ? (uint32_t)(i + 1u) : ASPF_VT_FREE_END;
        }
        g_vt_slots = grown;
        g_vt_free_head = (uint32_t)g_vt_cap;
        g_vt_cap = new_cap;
    }
    uint32_t idx = g_vt_free_head;
    g_vt_free_head = g_vt_slots[idx].next_free;
    g_vt_slots[idx].next_free = ASPF_VT_FREE_END;
    g_vt_slots[idx].ptr = s;
    uint32_t gen = g_vt_slots[idx].gen;
    if (gen == 0u) {
        gen = 1u;
        g_vt_slots[idx].gen = gen;
    }
    pthread_mutex_unlock(&g_vt_table_mu);
    return ((uint64_t)gen << 32) | (uint64_t)idx;
}

static void aspf_vt_unref(aspf_vt_encoder_t *s) {
    pthread_mutex_lock(&g_vt_table_mu);
    uint32_t rem = --s->refs;
    pthread_mutex_unlock(&g_vt_table_mu);
    if (rem == 0u) {
        aspf_vt_free_encoder(s);
    }
}

static aspf_vt_encoder_t *aspf_vt_acquire(uint64_t handle) {
    uint32_t gen = (uint32_t)(handle >> 32);
    uint32_t idx = (uint32_t)(handle & 0xFFFFFFFFu);
    if (gen == 0u) {
        return NULL;
    }
    pthread_mutex_lock(&g_vt_table_mu);
    aspf_vt_encoder_t *s = NULL;
    if ((size_t)idx < g_vt_cap
        && g_vt_slots[idx].gen == gen
        && g_vt_slots[idx].ptr != NULL
        && g_vt_slots[idx].ptr->refs < UINT32_MAX) {
        s = g_vt_slots[idx].ptr;
        s->refs += 1u;
    }
    pthread_mutex_unlock(&g_vt_table_mu);
    if (s == NULL) {
        return NULL;
    }
    pthread_mutex_lock(&s->api_mu);
    if (s->destroyed != 0u) {
        pthread_mutex_unlock(&s->api_mu);
        aspf_vt_unref(s);
        return NULL;
    }
    return s;
}

static void aspf_vt_release(aspf_vt_encoder_t *s) {
    pthread_mutex_unlock(&s->api_mu);
    aspf_vt_unref(s);
}

static aspf_vt_encoder_t *aspf_vt_detach(uint64_t handle) {
    uint32_t gen = (uint32_t)(handle >> 32);
    uint32_t idx = (uint32_t)(handle & 0xFFFFFFFFu);
    if (gen == 0u) {
        return NULL;
    }
    pthread_mutex_lock(&g_vt_table_mu);
    aspf_vt_encoder_t *s = NULL;
    if ((size_t)idx < g_vt_cap
        && g_vt_slots[idx].gen == gen
        && g_vt_slots[idx].ptr != NULL) {
        s = g_vt_slots[idx].ptr;
        g_vt_slots[idx].ptr = NULL;
        uint32_t next_gen = g_vt_slots[idx].gen + 1u;
        if (next_gen == 0u) {
            next_gen = 1u;
        }
        g_vt_slots[idx].gen = next_gen;
        g_vt_slots[idx].next_free = g_vt_free_head;
        g_vt_free_head = idx;
    }
    pthread_mutex_unlock(&g_vt_table_mu);
    return s;
}

static int aspf_vt_grow_payload(aspf_vt_encoder_t *s, size_t extra, int32_t *out_err) {
    if (extra > SIZE_MAX - s->payload_len) {
        *out_err = ASPF_VT_ERR_OVERFLOW;
        return 0;
    }
    size_t needed = s->payload_len + extra;
    if (needed <= s->payload_cap) {
        return 1;
    }
    size_t new_cap = (s->payload_cap == 0u) ? 4096u : s->payload_cap;
    while (new_cap < needed) {
        if (new_cap > SIZE_MAX / 2u) {
            new_cap = needed;
            break;
        }
        new_cap *= 2u;
    }
    uint8_t *next = (uint8_t *)realloc(s->payload, new_cap);
    if (next == NULL) {
        *out_err = ASPF_VT_ERR_OOM;
        return 0;
    }
    s->payload = next;
    s->payload_cap = new_cap;
    return 1;
}

static int aspf_vt_grow_frames(aspf_vt_encoder_t *s, int32_t *out_err) {
    if (s->frame_count == SIZE_MAX) {
        *out_err = ASPF_VT_ERR_OVERFLOW;
        return 0;
    }
    size_t needed = s->frame_count + 1u;
    if (needed <= s->frame_cap) {
        return 1;
    }
    size_t new_cap = (s->frame_cap == 0u) ? 16u : s->frame_cap;
    while (new_cap < needed) {
        if (new_cap > SIZE_MAX / 2u) {
            new_cap = needed;
            break;
        }
        new_cap *= 2u;
    }
    if (new_cap > SIZE_MAX / sizeof(aspf_vt_frame_meta_t)) {
        *out_err = ASPF_VT_ERR_OVERFLOW;
        return 0;
    }
    aspf_vt_frame_meta_t *next =
        (aspf_vt_frame_meta_t *)realloc(s->frames, new_cap * sizeof(aspf_vt_frame_meta_t));
    if (next == NULL) {
        *out_err = ASPF_VT_ERR_OOM;
        return 0;
    }
    s->frames = next;
    s->frame_cap = new_cap;
    return 1;
}

static int aspf_vt_store_param_set(
    uint8_t **dst,
    uint32_t *dst_len,
    const uint8_t *src,
    size_t size,
    int32_t *out_err
) {
    if (*dst != NULL) {
        return 1;
    }
    if (size > (size_t)UINT32_MAX) {
        *out_err = ASPF_VT_ERR_OVERFLOW;
        return 0;
    }
    uint8_t *copy = (uint8_t *)malloc(size);
    if (copy == NULL) {
        *out_err = ASPF_VT_ERR_OOM;
        return 0;
    }
    memcpy(copy, src, size);
    *dst = copy;
    *dst_len = (uint32_t)size;
    return 1;
}

static void aspf_vt_record_cb_error(aspf_vt_encoder_t *s, int32_t err, int32_t osstatus) {
    if (s->cb_err == ASPF_VT_OK) {
        s->cb_err = err;
        s->cb_osstatus = osstatus;
    }
}

static void aspf_vt_output_callback(
    void *output_callback_ref_con,
    void *source_frame_ref_con,
    OSStatus status,
    VTEncodeInfoFlags info_flags,
    CMSampleBufferRef sample_buffer
) {
    (void)source_frame_ref_con;
    aspf_vt_encoder_t *s = (aspf_vt_encoder_t *)output_callback_ref_con;
    if (s == NULL) {
        return;
    }

    pthread_mutex_lock(&s->mu);
    if (s->cb_err != ASPF_VT_OK) {
        pthread_mutex_unlock(&s->mu);
        return;
    }
    if (status != noErr) {
        aspf_vt_record_cb_error(s, ASPF_VT_ERR_ENCODE_CALLBACK, (int32_t)status);
        pthread_mutex_unlock(&s->mu);
        return;
    }
    if ((info_flags & kVTEncodeInfo_FrameDropped) != 0u || sample_buffer == NULL) {
        aspf_vt_record_cb_error(s, ASPF_VT_ERR_FRAME_DROPPED, 0);
        pthread_mutex_unlock(&s->mu);
        return;
    }

    if (s->vps == NULL || s->sps == NULL || s->pps == NULL) {
        CMFormatDescriptionRef fmt = CMSampleBufferGetFormatDescription(sample_buffer);
        if (fmt == NULL) {
            aspf_vt_record_cb_error(s, ASPF_VT_ERR_MISSING_FORMAT_DESC, 0);
            pthread_mutex_unlock(&s->mu);
            return;
        }
        size_t ps_count = 0u;
        int nal_hdr_len = 0;
        OSStatus rc = CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
            fmt, 0u, NULL, NULL, &ps_count, &nal_hdr_len
        );
        if (rc != noErr) {
            aspf_vt_record_cb_error(s, ASPF_VT_ERR_PARAM_SET_QUERY, (int32_t)rc);
            pthread_mutex_unlock(&s->mu);
            return;
        }
        if (nal_hdr_len != 4) {
            aspf_vt_record_cb_error(s, ASPF_VT_ERR_INVALID_NAL_LENGTH, (int32_t)nal_hdr_len);
            pthread_mutex_unlock(&s->mu);
            return;
        }
        for (size_t idx = 0u; idx < ps_count; ++idx) {
            const uint8_t *ptr = NULL;
            size_t size = 0u;
            OSStatus prc = CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                fmt, idx, &ptr, &size, NULL, NULL
            );
            if (prc != noErr || ptr == NULL || size == 0u) {
                aspf_vt_record_cb_error(s, ASPF_VT_ERR_PARAM_SET_QUERY, (int32_t)prc);
                pthread_mutex_unlock(&s->mu);
                return;
            }
            uint8_t nal_type = (uint8_t)((ptr[0] >> 1) & 0x3Fu);
            int32_t store_err = ASPF_VT_OK;
            int ok = 1;
            if (nal_type == 32u) {
                ok = aspf_vt_store_param_set(&s->vps, &s->vps_len, ptr, size, &store_err);
            } else if (nal_type == 33u) {
                ok = aspf_vt_store_param_set(&s->sps, &s->sps_len, ptr, size, &store_err);
            } else if (nal_type == 34u) {
                ok = aspf_vt_store_param_set(&s->pps, &s->pps_len, ptr, size, &store_err);
            }
            if (!ok) {
                aspf_vt_record_cb_error(s, store_err, 0);
                pthread_mutex_unlock(&s->mu);
                return;
            }
        }
    }

    uint8_t is_keyframe = 1u;
    CFArrayRef attachments = CMSampleBufferGetSampleAttachmentsArray(sample_buffer, false);
    if (attachments != NULL && CFArrayGetCount(attachments) > 0) {
        const void *raw_dict = CFArrayGetValueAtIndex(attachments, 0);
        if (raw_dict != NULL) {
            const void *not_sync = NULL;
            if (CFDictionaryGetValueIfPresent(
                    (CFDictionaryRef)raw_dict,
                    kCMSampleAttachmentKey_NotSync,
                    &not_sync
                )
                && not_sync != NULL) {
                is_keyframe = (CFBooleanGetValue((CFBooleanRef)not_sync) == false) ? 1u : 0u;
            }
        }
    }

    CMBlockBufferRef bb = CMSampleBufferGetDataBuffer(sample_buffer);
    if (bb == NULL) {
        aspf_vt_record_cb_error(s, ASPF_VT_ERR_NULL_DATA_BUFFER, 0);
        pthread_mutex_unlock(&s->mu);
        return;
    }

    size_t len = CMBlockBufferGetDataLength(bb);
    int32_t grow_err = ASPF_VT_OK;
    if (!aspf_vt_grow_frames(s, &grow_err)) {
        aspf_vt_record_cb_error(s, grow_err, 0);
        pthread_mutex_unlock(&s->mu);
        return;
    }
    size_t offset = s->payload_len;
    if (len > 0u) {
        if (!aspf_vt_grow_payload(s, len, &grow_err)) {
            aspf_vt_record_cb_error(s, grow_err, 0);
            pthread_mutex_unlock(&s->mu);
            return;
        }
        OSStatus crc = CMBlockBufferCopyDataBytes(bb, 0u, len, s->payload + offset);
        if (crc != noErr) {
            aspf_vt_record_cb_error(s, ASPF_VT_ERR_DATA_COPY_FAILED, (int32_t)crc);
            pthread_mutex_unlock(&s->mu);
            return;
        }
    }

    s->frames[s->frame_count].offset = (uint64_t)offset;
    s->frames[s->frame_count].len = (uint64_t)len;
    s->frames[s->frame_count].is_keyframe = is_keyframe;
    s->frame_count += 1u;
    s->payload_len = offset + len;
    pthread_mutex_unlock(&s->mu);
}

static int aspf_vt_set_prop(
    VTCompressionSessionRef session,
    CFStringRef key,
    CFTypeRef val,
    int32_t *out_err,
    int32_t *out_osstatus
) {
    OSStatus rc = VTSessionSetProperty(session, key, val);
    if (rc != noErr) {
        aspf_vt_set_err(out_err, out_osstatus, ASPF_VT_ERR_SET_PROPERTY, (int32_t)rc);
        return 0;
    }
    return 1;
}

static int aspf_vt_set_i32(
    VTCompressionSessionRef session,
    CFStringRef key,
    int32_t val,
    int32_t *out_err,
    int32_t *out_osstatus
) {
    CFNumberRef num = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &val);
    if (num == NULL) {
        aspf_vt_set_err(out_err, out_osstatus, ASPF_VT_ERR_OOM, 0);
        return 0;
    }
    int ok = aspf_vt_set_prop(session, key, num, out_err, out_osstatus);
    CFRelease(num);
    return ok;
}

static int aspf_vt_set_f64(
    VTCompressionSessionRef session,
    CFStringRef key,
    double val,
    int32_t *out_err,
    int32_t *out_osstatus
) {
    CFNumberRef num = CFNumberCreate(kCFAllocatorDefault, kCFNumberFloat64Type, &val);
    if (num == NULL) {
        aspf_vt_set_err(out_err, out_osstatus, ASPF_VT_ERR_OOM, 0);
        return 0;
    }
    int ok = aspf_vt_set_prop(session, key, num, out_err, out_osstatus);
    CFRelease(num);
    return ok;
}

static int aspf_vt_copy_plane(
    CVPixelBufferRef pb,
    size_t plane,
    const uint8_t *src,
    size_t row_w,
    size_t rows
) {
    uint8_t *dst = (uint8_t *)CVPixelBufferGetBaseAddressOfPlane(pb, plane);
    size_t stride = CVPixelBufferGetBytesPerRowOfPlane(pb, plane);
    if (dst == NULL || stride < row_w) {
        return 0;
    }
    for (size_t r = 0u; r < rows; ++r) {
        memcpy(dst + r * stride, src + r * row_w, row_w);
    }
    return 1;
}

int32_t aspf_vt_is_available(void) {
    return 1;
}

uint64_t aspf_vt_hevc_create(
    uint32_t src_w,
    uint32_t src_h,
    uint32_t dst_w,
    uint32_t dst_h,
    uint32_t fps_num,
    uint32_t fps_den,
    uint32_t color_range,
    uint32_t bitrate_kbps,
    uint32_t gop_size,
    int32_t *out_err,
    int32_t *out_osstatus
) {
    aspf_vt_set_err(out_err, out_osstatus, ASPF_VT_OK, 0);

    if (src_w == 0u || src_h == 0u || dst_w == 0u || dst_h == 0u
        || (src_w & 1u) != 0u || (src_h & 1u) != 0u
        || src_w > (uint32_t)INT32_MAX || src_h > (uint32_t)INT32_MAX
        || dst_w > (uint32_t)INT32_MAX || dst_h > (uint32_t)INT32_MAX) {
        aspf_vt_set_err(out_err, out_osstatus, ASPF_VT_ERR_INVALID_DIMENSIONS, 0);
        return 0u;
    }

    OSType pixel_format = 0;
    if (color_range == ASPF_VT_COLOR_RANGE_VIDEO) {
        pixel_format = kCVPixelFormatType_420YpCbCr8Planar;
    } else if (color_range == ASPF_VT_COLOR_RANGE_FULL) {
        pixel_format = kCVPixelFormatType_420YpCbCr8PlanarFullRange;
    } else {
        aspf_vt_set_err(out_err, out_osstatus, ASPF_VT_ERR_UNSUPPORTED_COLORSPACE, 0);
        return 0u;
    }

    uint64_t sw = (uint64_t)src_w;
    uint64_t sh = (uint64_t)src_h;
    if (sh > UINT64_MAX / sw) {
        aspf_vt_set_err(out_err, out_osstatus, ASPF_VT_ERR_OVERFLOW, 0);
        return 0u;
    }
    uint64_t y_bytes = sw * sh;
    uint64_t cw = sw / 2u;
    uint64_t ch = sh / 2u;
    uint64_t uv_bytes = cw * ch;
    if (uv_bytes > (UINT64_MAX - y_bytes) / 2u) {
        aspf_vt_set_err(out_err, out_osstatus, ASPF_VT_ERR_OVERFLOW, 0);
        return 0u;
    }
    uint64_t expected_frame_bytes = y_bytes + 2u * uv_bytes;
    if (sw > (uint64_t)SIZE_MAX || sh > (uint64_t)SIZE_MAX
        || expected_frame_bytes > (uint64_t)SIZE_MAX) {
        aspf_vt_set_err(out_err, out_osstatus, ASPF_VT_ERR_OVERFLOW, 0);
        return 0u;
    }

    aspf_vt_encoder_t *s = (aspf_vt_encoder_t *)calloc(1u, sizeof(aspf_vt_encoder_t));
    if (s == NULL) {
        aspf_vt_set_err(out_err, out_osstatus, ASPF_VT_ERR_OOM, 0);
        return 0u;
    }
    int mrc = pthread_mutex_init(&s->mu, NULL);
    if (mrc != 0) {
        free(s);
        aspf_vt_set_err(out_err, out_osstatus, ASPF_VT_ERR_MUTEX_INIT, (int32_t)mrc);
        return 0u;
    }
    int amrc = pthread_mutex_init(&s->api_mu, NULL);
    if (amrc != 0) {
        (void)pthread_mutex_destroy(&s->mu);
        free(s);
        aspf_vt_set_err(out_err, out_osstatus, ASPF_VT_ERR_MUTEX_INIT, (int32_t)amrc);
        return 0u;
    }

    uint32_t safe_fps_num = (fps_num < 1u) ? 1u : fps_num;
    uint32_t safe_fps_den = (fps_den < 1u) ? 1u : fps_den;
    int32_t timescale = (safe_fps_num > (uint32_t)INT32_MAX) ? INT32_MAX : (int32_t)safe_fps_num;
    int64_t step = (int64_t)safe_fps_den;

    s->refs = 1u;
    s->state = ASPF_VT_STATE_ACTIVE;
    s->src_w = src_w;
    s->src_h = src_h;
    s->y_bytes = y_bytes;
    s->uv_bytes = uv_bytes;
    s->expected_frame_bytes = expected_frame_bytes;
    s->pixel_format = pixel_format;
    s->timescale = timescale;
    s->step = step;
    s->duration = CMTimeMake(step, timescale);

    CFDictionaryRef encoder_spec = NULL;
#if TARGET_OS_OSX
    {
        const void *spec_keys[1] = {
            kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder
        };
        const void *spec_vals[1] = { kCFBooleanTrue };
        encoder_spec = CFDictionaryCreate(
            kCFAllocatorDefault,
            spec_keys,
            spec_vals,
            1,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks
        );
        if (encoder_spec == NULL) {
            aspf_vt_free_encoder(s);
            aspf_vt_set_err(out_err, out_osstatus, ASPF_VT_ERR_OOM, 0);
            return 0u;
        }
    }
#endif

    VTCompressionSessionRef raw_session = NULL;
    OSStatus rc = VTCompressionSessionCreate(
        kCFAllocatorDefault,
        (int32_t)dst_w,
        (int32_t)dst_h,
        kCMVideoCodecType_HEVC,
        encoder_spec,
        NULL,
        NULL,
        aspf_vt_output_callback,
        s,
        &raw_session
    );
    if (encoder_spec != NULL) {
        CFRelease(encoder_spec);
        encoder_spec = NULL;
    }
    if (rc != noErr || raw_session == NULL) {
        if (raw_session != NULL) {
            VTCompressionSessionInvalidate(raw_session);
            CFRelease(raw_session);
        }
        aspf_vt_free_encoder(s);
        aspf_vt_set_err(out_err, out_osstatus, ASPF_VT_ERR_SESSION_CREATE, (int32_t)rc);
        return 0u;
    }
    s->session = raw_session;

    uint32_t gop = (gop_size < 1u) ? 1u : gop_size;
    if (gop > (uint32_t)INT32_MAX) {
        gop = (uint32_t)INT32_MAX;
    }
    uint64_t bps64 = (uint64_t)bitrate_kbps * 1000u;
    if (bps64 > (uint64_t)INT32_MAX) {
        bps64 = (uint64_t)INT32_MAX;
    }
    double fps = (double)safe_fps_num / (double)safe_fps_den;

    if (!aspf_vt_set_prop(s->session, kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse, out_err, out_osstatus)
        || !aspf_vt_set_prop(s->session, kVTCompressionPropertyKey_RealTime, kCFBooleanFalse, out_err, out_osstatus)
        || !aspf_vt_set_prop(s->session, kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_HEVC_Main_AutoLevel, out_err, out_osstatus)
        || !aspf_vt_set_i32(s->session, kVTCompressionPropertyKey_MaxKeyFrameInterval, (int32_t)gop, out_err, out_osstatus)
        || !aspf_vt_set_i32(s->session, kVTCompressionPropertyKey_AverageBitRate, (int32_t)bps64, out_err, out_osstatus)
        || !aspf_vt_set_f64(s->session, kVTCompressionPropertyKey_ExpectedFrameRate, fps, out_err, out_osstatus)) {
        aspf_vt_free_encoder(s);
        return 0u;
    }

    if (dst_w != src_w || dst_h != src_h) {
        const void *keys[1] = { kVTPixelTransferPropertyKey_ScalingMode };
        const void *vals[1] = { kVTScalingMode_Normal };
        CFDictionaryRef dict = CFDictionaryCreate(
            kCFAllocatorDefault,
            keys,
            vals,
            1,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks
        );
        if (dict == NULL) {
            aspf_vt_free_encoder(s);
            aspf_vt_set_err(out_err, out_osstatus, ASPF_VT_ERR_OOM, 0);
            return 0u;
        }
        int ok = aspf_vt_set_prop(
            s->session, kVTCompressionPropertyKey_PixelTransferProperties, dict, out_err, out_osstatus
        );
        CFRelease(dict);
        if (!ok) {
            aspf_vt_free_encoder(s);
            return 0u;
        }
    }

    OSStatus prep = VTCompressionSessionPrepareToEncodeFrames(s->session);
    if (prep != noErr) {
        aspf_vt_free_encoder(s);
        aspf_vt_set_err(out_err, out_osstatus, ASPF_VT_ERR_PREPARE_FAILED, (int32_t)prep);
        return 0u;
    }

    uint64_t handle = aspf_vt_table_insert(s);
    if (handle == 0u) {
        aspf_vt_free_encoder(s);
        aspf_vt_set_err(out_err, out_osstatus, ASPF_VT_ERR_OOM, 0);
        return 0u;
    }
    return handle;
}

static int32_t aspf_vt_encode_planes_locked(
    aspf_vt_encoder_t *s,
    const uint8_t *y_plane,
    uint64_t y_len,
    const uint8_t *cb_plane,
    uint64_t cb_len,
    const uint8_t *cr_plane,
    uint64_t cr_len,
    int32_t *out_osstatus
) {
    if (s->state != ASPF_VT_STATE_ACTIVE || s->session == NULL) {
        return ASPF_VT_ERR_INVALID_STATE;
    }
    if (y_len != s->y_bytes) {
        if (out_osstatus != NULL) { *out_osstatus = 0; }
        return ASPF_VT_ERR_INVALID_PLANE_SIZE;
    }
    if (cb_len != s->uv_bytes) {
        if (out_osstatus != NULL) { *out_osstatus = 1; }
        return ASPF_VT_ERR_INVALID_PLANE_SIZE;
    }
    if (cr_len != s->uv_bytes) {
        if (out_osstatus != NULL) { *out_osstatus = 2; }
        return ASPF_VT_ERR_INVALID_PLANE_SIZE;
    }
    if (y_plane == NULL || cb_plane == NULL || cr_plane == NULL) {
        return ASPF_VT_ERR_INVALID_ARG;
    }

    size_t sw = (size_t)s->src_w;
    size_t sh = (size_t)s->src_h;
    size_t cw = sw / 2u;
    size_t ch = sh / 2u;

    CVPixelBufferRef pb = NULL;
    CVReturn crc = CVPixelBufferCreate(
        kCFAllocatorDefault, sw, sh, s->pixel_format, NULL, &pb
    );
    if (crc != kCVReturnSuccess || pb == NULL) {
        if (pb != NULL) {
            CFRelease(pb);
        }
        if (out_osstatus != NULL) {
            *out_osstatus = (int32_t)crc;
        }
        return ASPF_VT_ERR_PIXEL_BUFFER_CREATE;
    }

    CVReturn lock_rc = CVPixelBufferLockBaseAddress(pb, 0);
    if (lock_rc != kCVReturnSuccess) {
        CFRelease(pb);
        if (out_osstatus != NULL) {
            *out_osstatus = (int32_t)lock_rc;
        }
        return ASPF_VT_ERR_PIXEL_BUFFER_LOCK;
    }

    int copied = aspf_vt_copy_plane(pb, 0u, y_plane, sw, sh)
        && aspf_vt_copy_plane(pb, 1u, cb_plane, cw, ch)
        && aspf_vt_copy_plane(pb, 2u, cr_plane, cw, ch);
    (void)CVPixelBufferUnlockBaseAddress(pb, 0);
    if (!copied) {
        CFRelease(pb);
        return ASPF_VT_ERR_PIXEL_BUFFER_LAYOUT;
    }

    int64_t pts_val = 0;
    if (s->step > 0 && s->frame_idx > INT64_MAX / s->step) {
        pts_val = INT64_MAX;
    } else {
        pts_val = s->frame_idx * s->step;
    }
    CMTime pts = CMTimeMake(pts_val, s->timescale);

    OSStatus enc_rc = VTCompressionSessionEncodeFrame(
        s->session, pb, pts, s->duration, NULL, NULL, NULL
    );
    CFRelease(pb);
    if (enc_rc != noErr) {
        if (out_osstatus != NULL) {
            *out_osstatus = (int32_t)enc_rc;
        }
        return ASPF_VT_ERR_ENCODE_FRAME;
    }

    if (s->frame_idx < INT64_MAX) {
        s->frame_idx += 1;
    }
    return ASPF_VT_OK;
}

int32_t aspf_vt_hevc_encode_planes(
    uint64_t handle,
    const uint8_t *y_plane,
    uint64_t y_len,
    const uint8_t *cb_plane,
    uint64_t cb_len,
    const uint8_t *cr_plane,
    uint64_t cr_len,
    int32_t *out_osstatus
) {
    if (out_osstatus != NULL) {
        *out_osstatus = 0;
    }
    aspf_vt_encoder_t *s = aspf_vt_acquire(handle);
    if (s == NULL) {
        return ASPF_VT_ERR_INVALID_HANDLE;
    }
    int32_t rc = aspf_vt_encode_planes_locked(
        s, y_plane, y_len, cb_plane, cb_len, cr_plane, cr_len, out_osstatus
    );
    aspf_vt_release(s);
    return rc;
}

int32_t aspf_vt_hevc_encode_frame(
    uint64_t handle,
    const uint8_t *yuv420p,
    uint64_t yuv_len,
    int32_t *out_osstatus
) {
    if (out_osstatus != NULL) {
        *out_osstatus = 0;
    }
    aspf_vt_encoder_t *s = aspf_vt_acquire(handle);
    if (s == NULL) {
        return ASPF_VT_ERR_INVALID_HANDLE;
    }
    int32_t rc = ASPF_VT_OK;
    if (s->state != ASPF_VT_STATE_ACTIVE || s->session == NULL) {
        rc = ASPF_VT_ERR_INVALID_STATE;
    } else if (yuv_len != s->expected_frame_bytes) {
        rc = ASPF_VT_ERR_INVALID_FRAME_SIZE;
    } else if (yuv420p == NULL) {
        rc = ASPF_VT_ERR_INVALID_ARG;
    } else {
        const uint8_t *y_ptr = yuv420p;
        const uint8_t *cb_ptr = yuv420p + (size_t)s->y_bytes;
        const uint8_t *cr_ptr = cb_ptr + (size_t)s->uv_bytes;
        rc = aspf_vt_encode_planes_locked(
            s, y_ptr, s->y_bytes, cb_ptr, s->uv_bytes, cr_ptr, s->uv_bytes, out_osstatus
        );
    }
    aspf_vt_release(s);
    return rc;
}

int32_t aspf_vt_hevc_finish(
    uint64_t handle,
    uint32_t *out_frame_count,
    uint32_t *out_vps_len,
    uint32_t *out_sps_len,
    uint32_t *out_pps_len,
    int32_t *out_osstatus
) {
    if (out_frame_count != NULL) { *out_frame_count = 0u; }
    if (out_vps_len != NULL) { *out_vps_len = 0u; }
    if (out_sps_len != NULL) { *out_sps_len = 0u; }
    if (out_pps_len != NULL) { *out_pps_len = 0u; }
    if (out_osstatus != NULL) { *out_osstatus = 0; }

    aspf_vt_encoder_t *s = aspf_vt_acquire(handle);
    if (s == NULL) {
        return ASPF_VT_ERR_INVALID_HANDLE;
    }
    if (s->state != ASPF_VT_STATE_ACTIVE || s->session == NULL) {
        aspf_vt_release(s);
        return ASPF_VT_ERR_INVALID_STATE;
    }

    VTCompressionSessionRef session = s->session;
    s->session = NULL;
    s->state = ASPF_VT_STATE_FINISHING;
    pthread_mutex_unlock(&s->api_mu);

    OSStatus complete_rc = VTCompressionSessionCompleteFrames(session, kCMTimeInvalid);
    VTCompressionSessionInvalidate(session);
    CFRelease(session);

    pthread_mutex_lock(&s->api_mu);
    pthread_mutex_lock(&s->mu);
    int32_t cb_err = s->cb_err;
    int32_t cb_osstatus = s->cb_osstatus;
    size_t frame_count = s->frame_count;
    uint32_t vps_len = s->vps_len;
    uint32_t sps_len = s->sps_len;
    uint32_t pps_len = s->pps_len;
    pthread_mutex_unlock(&s->mu);

    int32_t status = ASPF_VT_OK;
    if (complete_rc != noErr) {
        s->state = ASPF_VT_STATE_FAILED;
        if (out_osstatus != NULL) {
            *out_osstatus = (int32_t)complete_rc;
        }
        status = ASPF_VT_ERR_COMPLETE_FAILED;
    } else if (cb_err != ASPF_VT_OK) {
        s->state = ASPF_VT_STATE_FAILED;
        if (out_osstatus != NULL) {
            *out_osstatus = cb_osstatus;
        }
        status = cb_err;
    } else if (frame_count == 0u) {
        s->state = ASPF_VT_STATE_FAILED;
        status = ASPF_VT_ERR_EMPTY_STREAM;
    } else if (frame_count > (size_t)UINT32_MAX) {
        s->state = ASPF_VT_STATE_FAILED;
        status = ASPF_VT_ERR_OVERFLOW;
    } else if (vps_len == 0u || sps_len == 0u || pps_len == 0u) {
        s->state = ASPF_VT_STATE_FAILED;
        status = ASPF_VT_ERR_MISSING_PARAM_SETS;
    } else {
        s->state = ASPF_VT_STATE_FINISHED;
        if (out_frame_count != NULL) { *out_frame_count = (uint32_t)frame_count; }
        if (out_vps_len != NULL) { *out_vps_len = vps_len; }
        if (out_sps_len != NULL) { *out_sps_len = sps_len; }
        if (out_pps_len != NULL) { *out_pps_len = pps_len; }
    }
    aspf_vt_release(s);
    return status;
}

int32_t aspf_vt_hevc_copy_param_sets(
    uint64_t handle,
    uint8_t *vps_dst,
    uint32_t vps_len,
    uint8_t *sps_dst,
    uint32_t sps_len,
    uint8_t *pps_dst,
    uint32_t pps_len
) {
    aspf_vt_encoder_t *s = aspf_vt_acquire(handle);
    if (s == NULL) {
        return ASPF_VT_ERR_INVALID_HANDLE;
    }
    int32_t rc = ASPF_VT_OK;
    if (s->state != ASPF_VT_STATE_FINISHED) {
        rc = ASPF_VT_ERR_INVALID_STATE;
    } else if (vps_len != s->vps_len || sps_len != s->sps_len || pps_len != s->pps_len) {
        rc = ASPF_VT_ERR_BUFFER_SIZE_MISMATCH;
    } else if (vps_dst == NULL || sps_dst == NULL || pps_dst == NULL) {
        rc = ASPF_VT_ERR_INVALID_ARG;
    } else {
        memcpy(vps_dst, s->vps, (size_t)s->vps_len);
        memcpy(sps_dst, s->sps, (size_t)s->sps_len);
        memcpy(pps_dst, s->pps, (size_t)s->pps_len);
    }
    aspf_vt_release(s);
    return rc;
}

int32_t aspf_vt_hevc_get_frame_info(
    uint64_t handle,
    uint32_t index,
    uint64_t *out_len,
    uint32_t *out_is_keyframe
) {
    if (out_len != NULL) { *out_len = 0u; }
    if (out_is_keyframe != NULL) { *out_is_keyframe = 0u; }
    aspf_vt_encoder_t *s = aspf_vt_acquire(handle);
    if (s == NULL) {
        return ASPF_VT_ERR_INVALID_HANDLE;
    }
    int32_t rc = ASPF_VT_OK;
    if (s->state != ASPF_VT_STATE_FINISHED) {
        rc = ASPF_VT_ERR_INVALID_STATE;
    } else if ((size_t)index >= s->frame_count) {
        rc = ASPF_VT_ERR_INDEX_OUT_OF_RANGE;
    } else {
        if (out_len != NULL) {
            *out_len = s->frames[index].len;
        }
        if (out_is_keyframe != NULL) {
            *out_is_keyframe = (uint32_t)s->frames[index].is_keyframe;
        }
    }
    aspf_vt_release(s);
    return rc;
}

int32_t aspf_vt_hevc_copy_frame(
    uint64_t handle,
    uint32_t index,
    uint8_t *dst,
    uint64_t dst_len
) {
    aspf_vt_encoder_t *s = aspf_vt_acquire(handle);
    if (s == NULL) {
        return ASPF_VT_ERR_INVALID_HANDLE;
    }
    int32_t rc = ASPF_VT_OK;
    if (s->state != ASPF_VT_STATE_FINISHED) {
        rc = ASPF_VT_ERR_INVALID_STATE;
    } else if ((size_t)index >= s->frame_count) {
        rc = ASPF_VT_ERR_INDEX_OUT_OF_RANGE;
    } else {
        aspf_vt_frame_meta_t meta = s->frames[index];
        if (dst_len != meta.len) {
            rc = ASPF_VT_ERR_BUFFER_SIZE_MISMATCH;
        } else if (meta.len > 0u) {
            if (dst == NULL) {
                rc = ASPF_VT_ERR_INVALID_ARG;
            } else {
                memcpy(dst, s->payload + (size_t)meta.offset, (size_t)meta.len);
            }
        }
    }
    aspf_vt_release(s);
    return rc;
}

void aspf_vt_hevc_destroy(uint64_t handle) {
    aspf_vt_encoder_t *s = aspf_vt_detach(handle);
    if (s == NULL) {
        return;
    }
    pthread_mutex_lock(&s->api_mu);
    VTCompressionSessionRef session = s->session;
    s->session = NULL;
    s->state = ASPF_VT_STATE_FAILED;
    s->destroyed = 1u;
    pthread_mutex_unlock(&s->api_mu);

    if (session != NULL) {
        (void)VTCompressionSessionCompleteFrames(session, kCMTimeInvalid);
        VTCompressionSessionInvalidate(session);
        CFRelease(session);
    }
    aspf_vt_unref(s);
}

#else /* !ASPF_VT_AVAILABLE */

int32_t aspf_vt_is_available(void) {
    return 0;
}

uint64_t aspf_vt_hevc_create(
    uint32_t src_w,
    uint32_t src_h,
    uint32_t dst_w,
    uint32_t dst_h,
    uint32_t fps_num,
    uint32_t fps_den,
    uint32_t color_range,
    uint32_t bitrate_kbps,
    uint32_t gop_size,
    int32_t *out_err,
    int32_t *out_osstatus
) {
    (void)src_w; (void)src_h; (void)dst_w; (void)dst_h;
    (void)fps_num; (void)fps_den; (void)color_range;
    (void)bitrate_kbps; (void)gop_size;
    aspf_vt_set_err(out_err, out_osstatus, ASPF_VT_ERR_UNSUPPORTED_PLATFORM, 0);
    return 0u;
}

int32_t aspf_vt_hevc_encode_frame(
    uint64_t handle,
    const uint8_t *yuv420p,
    uint64_t yuv_len,
    int32_t *out_osstatus
) {
    (void)handle; (void)yuv420p; (void)yuv_len;
    if (out_osstatus != NULL) { *out_osstatus = 0; }
    return ASPF_VT_ERR_UNSUPPORTED_PLATFORM;
}

int32_t aspf_vt_hevc_encode_planes(
    uint64_t handle,
    const uint8_t *y_plane,
    uint64_t y_len,
    const uint8_t *cb_plane,
    uint64_t cb_len,
    const uint8_t *cr_plane,
    uint64_t cr_len,
    int32_t *out_osstatus
) {
    (void)handle; (void)y_plane; (void)y_len;
    (void)cb_plane; (void)cb_len; (void)cr_plane; (void)cr_len;
    if (out_osstatus != NULL) { *out_osstatus = 0; }
    return ASPF_VT_ERR_UNSUPPORTED_PLATFORM;
}

int32_t aspf_vt_hevc_finish(
    uint64_t handle,
    uint32_t *out_frame_count,
    uint32_t *out_vps_len,
    uint32_t *out_sps_len,
    uint32_t *out_pps_len,
    int32_t *out_osstatus
) {
    (void)handle;
    if (out_frame_count != NULL) { *out_frame_count = 0u; }
    if (out_vps_len != NULL) { *out_vps_len = 0u; }
    if (out_sps_len != NULL) { *out_sps_len = 0u; }
    if (out_pps_len != NULL) { *out_pps_len = 0u; }
    if (out_osstatus != NULL) { *out_osstatus = 0; }
    return ASPF_VT_ERR_UNSUPPORTED_PLATFORM;
}

int32_t aspf_vt_hevc_copy_param_sets(
    uint64_t handle,
    uint8_t *vps_dst,
    uint32_t vps_len,
    uint8_t *sps_dst,
    uint32_t sps_len,
    uint8_t *pps_dst,
    uint32_t pps_len
) {
    (void)handle; (void)vps_dst; (void)vps_len;
    (void)sps_dst; (void)sps_len; (void)pps_dst; (void)pps_len;
    return ASPF_VT_ERR_UNSUPPORTED_PLATFORM;
}

int32_t aspf_vt_hevc_get_frame_info(
    uint64_t handle,
    uint32_t index,
    uint64_t *out_len,
    uint32_t *out_is_keyframe
) {
    (void)handle; (void)index;
    if (out_len != NULL) { *out_len = 0u; }
    if (out_is_keyframe != NULL) { *out_is_keyframe = 0u; }
    return ASPF_VT_ERR_UNSUPPORTED_PLATFORM;
}

int32_t aspf_vt_hevc_copy_frame(
    uint64_t handle,
    uint32_t index,
    uint8_t *dst,
    uint64_t dst_len
) {
    (void)handle; (void)index; (void)dst; (void)dst_len;
    return ASPF_VT_ERR_UNSUPPORTED_PLATFORM;
}

void aspf_vt_hevc_destroy(uint64_t handle) {
    (void)handle;
}

#endif /* ASPF_VT_AVAILABLE */
