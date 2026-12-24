/*
 * Clean-room MIT/Apache-2.0 thin C11 CoreAudio and Mach RT bridge for win32_audio.
 */

#include "ca_bridge.h"

#include <limits.h>
#include <math.h>
#include <string.h>

/* ------------------------------------------------------------------------- */
/* Pure-C lock-free SPSC interleaved float32 ring buffer                     */
/* ------------------------------------------------------------------------- */

uint32_t aspf_ca_ring_padding(const aspf_ca_ring_t *ring) {
    if (ring == NULL || ring->cap_frames == 0u) {
        return 0u;
    }
    /* Load read_pos before write_pos so a concurrent observer never wraps below 0. */
    uint64_t rd = atomic_load_explicit(&ring->read_pos, memory_order_acquire);
    uint64_t wr = atomic_load_explicit(&ring->write_pos, memory_order_acquire);
    if (wr <= rd) {
        return 0u;
    }
    uint64_t diff = wr - rd;
    return (diff > (uint64_t)ring->cap_frames) ? ring->cap_frames : (uint32_t)diff;
}

uint32_t aspf_ca_ring_available(const aspf_ca_ring_t *ring) {
    if (ring == NULL || ring->cap_frames == 0u) {
        return 0u;
    }
    uint32_t pad = aspf_ca_ring_padding(ring);
    return (pad <= ring->cap_frames) ? (ring->cap_frames - pad) : 0u;
}

uint32_t aspf_ca_ring_write(aspf_ca_ring_t *ring, const float *interleaved, uint32_t frames) {
    if (ring == NULL || ring->buf == NULL || interleaved == NULL || frames == 0u
        || ring->cap_frames == 0u || ring->channels == 0u) {
        return 0u;
    }
    uint64_t wr = atomic_load_explicit(&ring->write_pos, memory_order_relaxed);
    uint64_t rd = atomic_load_explicit(&ring->read_pos, memory_order_acquire);
    uint64_t used = wr - rd;
    if (used >= (uint64_t)ring->cap_frames) {
        return 0u;
    }
    uint32_t avail = (uint32_t)((uint64_t)ring->cap_frames - used);
    uint32_t n = (frames < avail) ? frames : avail;
    uint32_t start = (uint32_t)(wr & (uint64_t)ring->mask);
    uint32_t first = ring->cap_frames - start;
    if (first > n) {
        first = n;
    }
    uint32_t second = n - first;
    size_t ch = (size_t)ring->channels;
    memcpy(ring->buf + (size_t)start * ch, interleaved, (size_t)first * ch * sizeof(float));
    if (second > 0u) {
        memcpy(ring->buf, interleaved + (size_t)first * ch, (size_t)second * ch * sizeof(float));
    }
    atomic_store_explicit(&ring->write_pos, wr + (uint64_t)n, memory_order_release);
    return n;
}

uint32_t aspf_ca_ring_write_silence(aspf_ca_ring_t *ring, uint32_t frames) {
    if (ring == NULL || ring->buf == NULL || frames == 0u
        || ring->cap_frames == 0u || ring->channels == 0u) {
        return 0u;
    }
    uint64_t wr = atomic_load_explicit(&ring->write_pos, memory_order_relaxed);
    uint64_t rd = atomic_load_explicit(&ring->read_pos, memory_order_acquire);
    uint64_t used = wr - rd;
    if (used >= (uint64_t)ring->cap_frames) {
        return 0u;
    }
    uint32_t avail = (uint32_t)((uint64_t)ring->cap_frames - used);
    uint32_t n = (frames < avail) ? frames : avail;
    uint32_t start = (uint32_t)(wr & (uint64_t)ring->mask);
    uint32_t first = ring->cap_frames - start;
    if (first > n) {
        first = n;
    }
    uint32_t second = n - first;
    size_t ch = (size_t)ring->channels;
    /* IEEE 754 +0.0f is all-zero bits. */
    memset(ring->buf + (size_t)start * ch, 0, (size_t)first * ch * sizeof(float));
    if (second > 0u) {
        memset(ring->buf, 0, (size_t)second * ch * sizeof(float));
    }
    atomic_store_explicit(&ring->write_pos, wr + (uint64_t)n, memory_order_release);
    return n;
}

uint32_t aspf_ca_ring_read(aspf_ca_ring_t *ring, float *out_interleaved, uint32_t frames) {
    if (ring == NULL || ring->channels == 0u || frames == 0u) {
        return 0u;
    }
    size_t ch = (size_t)ring->channels;
    if (ring->buf == NULL || ring->cap_frames == 0u) {
        if (out_interleaved != NULL) {
            memset(out_interleaved, 0, (size_t)frames * ch * sizeof(float));
        }
        return 0u;
    }
    uint64_t rd = atomic_load_explicit(&ring->read_pos, memory_order_relaxed);
    uint64_t wr = atomic_load_explicit(&ring->write_pos, memory_order_acquire);
    uint64_t avail = wr - rd;
    uint32_t n = ((uint64_t)frames < avail) ? frames : (uint32_t)avail;
    if (n > 0u) {
        if (out_interleaved != NULL) {
            uint32_t start = (uint32_t)(rd & (uint64_t)ring->mask);
            uint32_t first = ring->cap_frames - start;
            if (first > n) {
                first = n;
            }
            uint32_t second = n - first;
            memcpy(out_interleaved, ring->buf + (size_t)start * ch, (size_t)first * ch * sizeof(float));
            if (second > 0u) {
                memcpy(out_interleaved + (size_t)first * ch, ring->buf, (size_t)second * ch * sizeof(float));
            }
        }
        atomic_store_explicit(&ring->read_pos, rd + (uint64_t)n, memory_order_release);
    }
    if (n < frames && out_interleaved != NULL) {
        memset(out_interleaved + (size_t)n * ch, 0, (size_t)(frames - n) * ch * sizeof(float));
    }
    return n;
}

static void aspf_ca_set_err(int32_t *out_err, int32_t code) {
    if (out_err != NULL) {
        *out_err = code;
    }
}

/* ------------------------------------------------------------------------- */
/* Lock-free bounded MPSC notification event ring (safe from RT/HAL threads) */
/* ------------------------------------------------------------------------- */

#define ASPF_CA_EVENT_RING_CAP  256u
#define ASPF_CA_EVENT_RING_MASK (ASPF_CA_EVENT_RING_CAP - 1u)

typedef struct aspf_ca_event_slot {
    _Atomic uint64_t seq;
    uint32_t kind;
    uint32_t device_id;
    uint64_t stream_handle;
} aspf_ca_event_slot_t;

static aspf_ca_event_slot_t g_ca_events[ASPF_CA_EVENT_RING_CAP];
static _Atomic uint64_t g_ca_ev_tail = 0u;
static _Atomic uint64_t g_ca_ev_head = 0u;
static _Atomic uint64_t g_ca_ev_dropped = 0u;

static _Atomic uint32_t g_ca_session_active = 0u;
static _Atomic uintptr_t g_ca_session_hook = 0u;

static void aspf_ca_push_event_rt(uint32_t kind, uint32_t device_id, uint64_t stream_handle) {
    uint64_t tail = atomic_load_explicit(&g_ca_ev_tail, memory_order_relaxed);
    for (;;) {
        uint64_t head = atomic_load_explicit(&g_ca_ev_head, memory_order_acquire);
        if (tail >= head + (uint64_t)ASPF_CA_EVENT_RING_CAP) {
            atomic_fetch_add_explicit(&g_ca_ev_dropped, 1u, memory_order_relaxed);
            return;
        }
        if (atomic_compare_exchange_weak_explicit(
                &g_ca_ev_tail, &tail, tail + 1u, memory_order_acq_rel, memory_order_relaxed)) {
            aspf_ca_event_slot_t *slot = &g_ca_events[tail & (uint64_t)ASPF_CA_EVENT_RING_MASK];
            slot->kind = kind;
            slot->device_id = device_id;
            slot->stream_handle = stream_handle;
            atomic_store_explicit(&slot->seq, tail + 1u, memory_order_release);
            return;
        }
    }
}

int32_t aspf_ca_poll_event(
    uint32_t *out_kind,
    uint32_t *out_device_id,
    uint64_t *out_stream_handle) {
    uint64_t head = atomic_load_explicit(&g_ca_ev_head, memory_order_acquire);
    for (;;) {
        aspf_ca_event_slot_t *slot = &g_ca_events[head & (uint64_t)ASPF_CA_EVENT_RING_MASK];
        uint64_t seq = atomic_load_explicit(&slot->seq, memory_order_acquire);
        if (seq != head + 1u) {
            return 0;
        }
        uint32_t kind = slot->kind;
        uint32_t dev_id = slot->device_id;
        uint64_t sh = slot->stream_handle;
        if (atomic_compare_exchange_weak_explicit(
                &g_ca_ev_head, &head, head + 1u, memory_order_acq_rel, memory_order_acquire)) {
            if (out_kind != NULL) { *out_kind = kind; }
            if (out_device_id != NULL) { *out_device_id = dev_id; }
            if (out_stream_handle != NULL) { *out_stream_handle = sh; }
            return 1;
        }
    }
}

uint64_t aspf_ca_event_dropped_count(void) {
    return atomic_load_explicit(&g_ca_ev_dropped, memory_order_relaxed);
}

void aspf_ca_inject_event_for_test(uint32_t kind, uint32_t device_id, uint64_t stream_handle) {
    aspf_ca_push_event_rt(kind, device_id, stream_handle);
}

void aspf_ca_set_session_hook(aspf_ca_session_hook_fn hook) {
    atomic_store_explicit(&g_ca_session_hook, (uintptr_t)hook, memory_order_release);
}

int32_t aspf_ca_set_session_active(bool active) {
    uintptr_t raw = atomic_load_explicit(&g_ca_session_hook, memory_order_acquire);
    if (raw != 0u) {
        aspf_ca_session_hook_fn fn = (aspf_ca_session_hook_fn)raw;
        int32_t rc = fn(active);
        if (rc != ASPF_CA_OK) {
            return rc;
        }
    }
    atomic_store_explicit(&g_ca_session_active, active ? 1u : 0u, memory_order_release);
    return ASPF_CA_OK;
}

bool aspf_ca_is_session_active(void) {
    return atomic_load_explicit(&g_ca_session_active, memory_order_acquire) != 0u;
}

static void aspf_ca_copy_cstr(uint8_t *dst, uint32_t cap, const char *src) {
    if (dst == NULL || cap == 0u) {
        return;
    }
    if (src == NULL) {
        dst[0] = 0u;
        return;
    }
    size_t len = strlen(src);
    size_t max_copy = (size_t)cap - 1u;
    if (len > max_copy) {
        len = max_copy;
    }
    if (len > 0u) {
        memcpy(dst, src, len);
    }
    dst[len] = 0u;
}

/* Exposed for C callers; Blood callers interact strictly through stream handles. */

#ifdef __APPLE__

#include <TargetConditionals.h>
#include <AudioToolbox/AudioToolbox.h>
#if TARGET_OS_OSX
#include <CoreAudio/CoreAudio.h>
#endif
#include <CoreFoundation/CoreFoundation.h>
#include <mach/mach_time.h>
#include <mach/thread_act.h>
#include <mach/thread_policy.h>
#include <pthread.h>
#include <stdlib.h>

#define ASPF_CA_FREE_END UINT32_MAX

/* Bit layout of win32-rt-base/sync.blood's 4-byte `Event` state word:
 * bit 0 = EVENT_SIGNALED_BIT (0x0000_0001), bit 1 = EVENT_AUTO_PULSE_BIT (0x0000_0002),
 * bits 2..15 = EVENT_WAITERS_MASK, bits 16..31 = EVENT_PULSE_GEN_MASK. */
#define ASPF_CA_EVENT_BIT_SIGNALED   0x00000001u
#define ASPF_CA_EVENT_BIT_AUTO_PULSE 0x00000002u

/* Lock-free `Event.set()` matching win32-rt-base/sync.blood: sets
 * `EVENT_SIGNALED_BIT` and clears any pending `EVENT_AUTO_PULSE_BIT` without
 * clobbering `EVENT_WAITERS_MASK` or `EVENT_PULSE_GEN_MASK`. */
static void aspf_ca_signal_event_slot(_Atomic uint32_t *slot) {
    uint32_t cur = atomic_load_explicit(slot, memory_order_acquire);
    for (;;) {
        uint32_t next = (cur & ~ASPF_CA_EVENT_BIT_AUTO_PULSE) | ASPF_CA_EVENT_BIT_SIGNALED;
        if (atomic_compare_exchange_weak_explicit(
                slot, &cur, next, memory_order_acq_rel, memory_order_acquire)) {
            return;
        }
    }
}

typedef struct aspf_ca_stream {
    aspf_ca_ring_t ring;
    uint32_t sample_rate;
    uint32_t channels;
    uint32_t headless;

    /* Atomics read/updated inside the RT AURenderCallback (no locks ever). */
    _Atomic uint64_t frames_played;
    _Atomic uint64_t underruns;
    _Atomic uint64_t event_slot_va;
    _Atomic uint32_t volume_bits;
    _Atomic uint32_t muted;
    _Atomic uint32_t active;
    _Atomic uint32_t ch_vol_active;
    _Atomic uint32_t ch_vol_bits[ASPF_CA_MAX_CHANNELS];

    /* Control-plane fields protected strictly by api_mu (refs by g_ca_table_mu). */
    pthread_mutex_t api_mu;
    uint32_t refs;
    uint8_t started;
    uint8_t destroyed;
    uint8_t listeners_installed;
    uint32_t device_id;
    uint32_t au_device_id;
    uint64_t self_handle;
    AudioComponentInstance au;
} aspf_ca_stream_t;

typedef struct aspf_ca_slot {
    aspf_ca_stream_t *ptr;
    uint32_t gen;
    uint32_t next_free;
} aspf_ca_slot_t;

static pthread_mutex_t g_ca_table_mu = PTHREAD_MUTEX_INITIALIZER;
static aspf_ca_slot_t *g_ca_slots = NULL;
static size_t g_ca_cap = 0u;
static uint32_t g_ca_free_head = ASPF_CA_FREE_END;

static uint32_t aspf_ca_float_to_bits(float v) {
    uint32_t bits = 0u;
    memcpy(&bits, &v, sizeof(bits));
    return bits;
}

static float aspf_ca_bits_to_float(uint32_t bits) {
    float v = 0.0f;
    memcpy(&v, &bits, sizeof(v));
    return v;
}

static uint32_t aspf_ca_next_pow2(uint32_t v) {
    if (v == 0u || v > ASPF_CA_MAX_RING_FRAMES) {
        return 0u;
    }
    v -= 1u;
    v |= v >> 1;
    v |= v >> 2;
    v |= v >> 4;
    v |= v >> 8;
    v |= v >> 16;
    return v + 1u;
}

/*
 * Wait-free render pull shared by the CoreAudio AURenderCallback and headless
 * pulls. Zero locks, zero allocations, zero ObjC, zero syscalls, zero Blood calls.
 */
static uint32_t aspf_ca_render_pull_rt(
    aspf_ca_stream_t *s,
    float *out_interleaved,
    uint32_t frames,
    int *out_all_silent) {
    size_t ch = (size_t)s->channels;
    if (frames == 0u || ch == 0u) {
        *out_all_silent = 1;
        return 0u;
    }
    if (atomic_load_explicit(&s->active, memory_order_acquire) == 0u) {
        if (out_interleaved != NULL) {
            memset(out_interleaved, 0, (size_t)frames * ch * sizeof(float));
        }
        *out_all_silent = 1;
        return 0u;
    }

    uint32_t got = aspf_ca_ring_read(&s->ring, out_interleaved, frames);
    uint32_t is_muted = atomic_load_explicit(&s->muted, memory_order_relaxed);
    float vol = aspf_ca_bits_to_float(atomic_load_explicit(&s->volume_bits, memory_order_relaxed));

    int silent = 0;
    if (got == 0u || is_muted != 0u || vol <= 0.0f) {
        if (got > 0u && out_interleaved != NULL) {
            memset(out_interleaved, 0, (size_t)got * ch * sizeof(float));
        }
        silent = 1;
    } else if (out_interleaved != NULL) {
        uint32_t per_ch = atomic_load_explicit(&s->ch_vol_active, memory_order_relaxed);
        if (per_ch != 0u) {
            float gains[ASPF_CA_MAX_CHANNELS];
            for (size_t c = 0u; c < ch; ++c) {
                gains[c] = vol * aspf_ca_bits_to_float(
                    atomic_load_explicit(&s->ch_vol_bits[c], memory_order_relaxed));
            }
            for (uint32_t f = 0u; f < got; ++f) {
                float *frame = out_interleaved + (size_t)f * ch;
                for (size_t c = 0u; c < ch; ++c) {
                    frame[c] *= gains[c];
                }
            }
        } else if (vol < 1.0f) {
            size_t samples = (size_t)got * ch;
            for (size_t i = 0u; i < samples; ++i) {
                out_interleaved[i] *= vol;
            }
        }
    }

    if (got < frames) {
        atomic_fetch_add_explicit(&s->underruns, (uint64_t)(frames - got), memory_order_relaxed);
    }
    atomic_fetch_add_explicit(&s->frames_played, (uint64_t)frames, memory_order_release);

    uint64_t ev_va = atomic_load_explicit(&s->event_slot_va, memory_order_acquire);
    if (ev_va != 0u && (ev_va & 3u) == 0u) {
        _Atomic uint32_t *slot = (_Atomic uint32_t *)(uintptr_t)ev_va;
        aspf_ca_signal_event_slot(slot);
    }

    *out_all_silent = silent;
    return got;
}

static OSStatus aspf_ca_render_cb(
    void *inRefCon,
    AudioUnitRenderActionFlags *ioActionFlags,
    const AudioTimeStamp *inTimeStamp,
    UInt32 inBusNumber,
    UInt32 inNumberFrames,
    AudioBufferList *ioData) {
    (void)inTimeStamp;
    (void)inBusNumber;
    aspf_ca_stream_t *s = (aspf_ca_stream_t *)inRefCon;
    if (s == NULL || ioData == NULL || ioData->mNumberBuffers == 0u) {
        return noErr;
    }
    AudioBuffer *ab = &ioData->mBuffers[0];
    float *out_buf = (float *)ab->mData;
    uint32_t bytes_per_frame = s->channels * (uint32_t)sizeof(float);
    uint32_t cap_frames = (out_buf != NULL && bytes_per_frame > 0u)
        ? (ab->mDataByteSize / bytes_per_frame)
        : 0u;
    uint32_t frames = (inNumberFrames < cap_frames) ? (uint32_t)inNumberFrames : cap_frames;
    int all_silent = 1;
    (void)aspf_ca_render_pull_rt(s, out_buf, frames, &all_silent);
    for (UInt32 b = 1u; b < ioData->mNumberBuffers; ++b) {
        if (ioData->mBuffers[b].mData != NULL && ioData->mBuffers[b].mDataByteSize > 0u) {
            memset(ioData->mBuffers[b].mData, 0, ioData->mBuffers[b].mDataByteSize);
        }
    }
    if (all_silent != 0 && ioActionFlags != NULL) {
        *ioActionFlags |= kAudioUnitRenderAction_OutputIsSilence;
    }
    return noErr;
}

static void aspf_ca_free_stream(aspf_ca_stream_t *s) {
    if (s == NULL) {
        return;
    }
    (void)pthread_mutex_destroy(&s->api_mu);
    free(s->ring.buf);
    free(s);
}

static void aspf_ca_unref(aspf_ca_stream_t *s) {
    pthread_mutex_lock(&g_ca_table_mu);
    uint32_t rem = --s->refs;
    pthread_mutex_unlock(&g_ca_table_mu);
    if (rem == 0u) {
        aspf_ca_free_stream(s);
    }
}

static uint64_t aspf_ca_table_insert(aspf_ca_stream_t *s) {
    pthread_mutex_lock(&g_ca_table_mu);
    if (g_ca_free_head == ASPF_CA_FREE_END) {
        if (g_ca_cap >= (size_t)UINT32_MAX) {
            pthread_mutex_unlock(&g_ca_table_mu);
            return 0u;
        }
        size_t new_cap = (g_ca_cap == 0u)
            ? 16u
            : ((g_ca_cap > (size_t)UINT32_MAX / 2u) ? (size_t)UINT32_MAX : g_ca_cap * 2u);
        if (new_cap > SIZE_MAX / sizeof(aspf_ca_slot_t)) {
            pthread_mutex_unlock(&g_ca_table_mu);
            return 0u;
        }
        aspf_ca_slot_t *grown =
            (aspf_ca_slot_t *)realloc(g_ca_slots, new_cap * sizeof(aspf_ca_slot_t));
        if (grown == NULL) {
            pthread_mutex_unlock(&g_ca_table_mu);
            return 0u;
        }
        for (size_t i = g_ca_cap; i < new_cap; ++i) {
            grown[i].ptr = NULL;
            grown[i].gen = 1u;
            grown[i].next_free = (i + 1u < new_cap) ? (uint32_t)(i + 1u) : ASPF_CA_FREE_END;
        }
        g_ca_slots = grown;
        g_ca_free_head = (uint32_t)g_ca_cap;
        g_ca_cap = new_cap;
    }
    uint32_t idx = g_ca_free_head;
    g_ca_free_head = g_ca_slots[idx].next_free;
    g_ca_slots[idx].next_free = ASPF_CA_FREE_END;
    g_ca_slots[idx].ptr = s;
    uint32_t gen = g_ca_slots[idx].gen;
    pthread_mutex_unlock(&g_ca_table_mu);
    return ((uint64_t)gen << 32) | (uint64_t)idx;
}

static aspf_ca_stream_t *aspf_ca_acquire(uint64_t handle) {
    uint32_t gen = (uint32_t)(handle >> 32);
    uint32_t idx = (uint32_t)(handle & 0xFFFFFFFFu);
    if (gen == 0u) {
        return NULL;
    }
    pthread_mutex_lock(&g_ca_table_mu);
    aspf_ca_stream_t *s = NULL;
    if ((size_t)idx < g_ca_cap
        && g_ca_slots[idx].gen == gen
        && g_ca_slots[idx].ptr != NULL
        && g_ca_slots[idx].ptr->refs < UINT32_MAX) {
        s = g_ca_slots[idx].ptr;
        s->refs += 1u;
    }
    pthread_mutex_unlock(&g_ca_table_mu);
    if (s == NULL) {
        return NULL;
    }
    pthread_mutex_lock(&s->api_mu);
    if (s->destroyed != 0u) {
        pthread_mutex_unlock(&s->api_mu);
        aspf_ca_unref(s);
        return NULL;
    }
    return s;
}

static void aspf_ca_release(aspf_ca_stream_t *s) {
    pthread_mutex_unlock(&s->api_mu);
    aspf_ca_unref(s);
}

static aspf_ca_stream_t *aspf_ca_detach(uint64_t handle) {
    uint32_t gen = (uint32_t)(handle >> 32);
    uint32_t idx = (uint32_t)(handle & 0xFFFFFFFFu);
    if (gen == 0u) {
        return NULL;
    }
    pthread_mutex_lock(&g_ca_table_mu);
    aspf_ca_stream_t *s = NULL;
    if ((size_t)idx < g_ca_cap
        && g_ca_slots[idx].gen == gen
        && g_ca_slots[idx].ptr != NULL) {
        s = g_ca_slots[idx].ptr;
        g_ca_slots[idx].ptr = NULL;
        if (g_ca_slots[idx].gen < UINT32_MAX) {
            g_ca_slots[idx].gen += 1u;
            g_ca_slots[idx].next_free = g_ca_free_head;
            g_ca_free_head = idx;
        } else {
            /* Permanently retire the slot so a closed handle can never alias. */
            g_ca_slots[idx].next_free = ASPF_CA_FREE_END;
        }
    }
    pthread_mutex_unlock(&g_ca_table_mu);
    return s;
}

#if TARGET_OS_OSX

static uint32_t aspf_ca_hal_channel_count(AudioObjectID dev_id, AudioObjectPropertyScope scope) {
    AudioObjectPropertyAddress addr = {
        kAudioDevicePropertyStreamConfiguration,
        scope,
        kAudioObjectPropertyElementMain
    };
    UInt32 cfg_size = 0u;
    if (AudioObjectGetPropertyDataSize(dev_id, &addr, 0u, NULL, &cfg_size) != noErr
        || cfg_size < (UInt32)sizeof(UInt32)
        || cfg_size > (1024u * 1024u)) {
        return 0u;
    }
    AudioBufferList *abl = (AudioBufferList *)malloc((size_t)cfg_size);
    if (abl == NULL) {
        return 0u;
    }
    uint64_t total_ch = 0u;
    if (AudioObjectGetPropertyData(dev_id, &addr, 0u, NULL, &cfg_size, abl) == noErr) {
        size_t hdr = offsetof(AudioBufferList, mBuffers);
        size_t max_bufs = ((size_t)cfg_size >= hdr)
            ? (((size_t)cfg_size - hdr) / sizeof(AudioBuffer))
            : 0u;
        UInt32 count = ((size_t)abl->mNumberBuffers <= max_bufs)
            ? abl->mNumberBuffers
            : (UInt32)max_bufs;
        for (UInt32 i = 0u; i < count; ++i) {
            total_ch += (uint64_t)abl->mBuffers[i].mNumberChannels;
        }
    }
    free(abl);
    if (total_ch > (uint64_t)ASPF_CA_MAX_CHANNELS) {
        return ASPF_CA_MAX_CHANNELS;
    }
    return (uint32_t)total_ch;
}

static void aspf_ca_hal_copy_cfstring(
    AudioObjectID obj_id,
    AudioObjectPropertySelector sel,
    char *dst,
    size_t dst_cap,
    const char *fallback) {
    if (dst == NULL || dst_cap == 0u) {
        return;
    }
    aspf_ca_copy_cstr((uint8_t *)dst, (uint32_t)dst_cap, fallback);
    AudioObjectPropertyAddress addr = {
        sel,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain
    };
    CFStringRef cf = NULL;
    UInt32 prop_size = (UInt32)sizeof(cf);
    if (AudioObjectGetPropertyData(obj_id, &addr, 0u, NULL, &prop_size, &cf) == noErr && cf != NULL) {
        char tmp[256];
        if (CFStringGetCString(cf, tmp, (CFIndex)sizeof(tmp), kCFStringEncodingUTF8) && tmp[0] != '\0') {
            aspf_ca_copy_cstr((uint8_t *)dst, (uint32_t)dst_cap, tmp);
        }
        CFRelease(cf);
    }
}

static AudioObjectID aspf_ca_hal_default_device(AudioObjectPropertySelector sel) {
    AudioObjectID dev_id = kAudioObjectUnknown;
    UInt32 prop_size = (UInt32)sizeof(dev_id);
    AudioObjectPropertyAddress addr = {
        sel,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain
    };
    if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &addr, 0u, NULL, &prop_size, &dev_id) != noErr) {
        return kAudioObjectUnknown;
    }
    return dev_id;
}

static OSStatus aspf_ca_system_prop_listener(
    AudioObjectID inObjectID,
    UInt32 inNumberAddresses,
    const AudioObjectPropertyAddress *inAddresses,
    void *inClientData) {
    (void)inObjectID;
    (void)inClientData;
    if (inAddresses == NULL) {
        return noErr;
    }
    for (UInt32 i = 0u; i < inNumberAddresses; ++i) {
        AudioObjectPropertySelector sel = inAddresses[i].mSelector;
        if (sel == kAudioHardwarePropertyDevices) {
            aspf_ca_push_event_rt(ASPF_CA_EVENT_DEVICES_CHANGED, 0u, 0u);
        } else if (sel == kAudioHardwarePropertyDefaultOutputDevice) {
            aspf_ca_push_event_rt(ASPF_CA_EVENT_DEFAULT_OUTPUT_CHANGED, 0u, 0u);
        } else if (sel == kAudioHardwarePropertyDefaultInputDevice) {
            aspf_ca_push_event_rt(ASPF_CA_EVENT_DEFAULT_INPUT_CHANGED, 0u, 0u);
        }
    }
    return noErr;
}

static OSStatus aspf_ca_stream_prop_listener(
    AudioObjectID inObjectID,
    UInt32 inNumberAddresses,
    const AudioObjectPropertyAddress *inAddresses,
    void *inClientData) {
    uint64_t handle = (uint64_t)(uintptr_t)inClientData;
    if (inAddresses == NULL) {
        return noErr;
    }
    for (UInt32 i = 0u; i < inNumberAddresses; ++i) {
        AudioObjectPropertySelector sel = inAddresses[i].mSelector;
        if (sel == kAudioDevicePropertyDeviceIsAlive) {
            UInt32 alive = 1u;
            UInt32 sz = (UInt32)sizeof(alive);
            AudioObjectPropertyAddress addr = {
                kAudioDevicePropertyDeviceIsAlive,
                kAudioObjectPropertyScopeGlobal,
                kAudioObjectPropertyElementMain
            };
            if (AudioObjectGetPropertyData(inObjectID, &addr, 0u, NULL, &sz, &alive) != noErr || alive == 0u) {
                aspf_ca_push_event_rt(ASPF_CA_EVENT_DEVICE_DIED, (uint32_t)inObjectID, handle);
            }
        } else if (sel == kAudioDeviceProcessorOverload) {
            aspf_ca_push_event_rt(ASPF_CA_EVENT_OVERLOAD, (uint32_t)inObjectID, handle);
        }
    }
    return noErr;
}

static pthread_mutex_t g_ca_hotplug_mu = PTHREAD_MUTEX_INITIALIZER;
static uint8_t g_ca_hotplug_enabled = 0u;

int32_t aspf_ca_hotplug_enable(uint32_t enable) {
    static const AudioObjectPropertyAddress k_addrs[3] = {
        { kAudioHardwarePropertyDevices, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain },
        { kAudioHardwarePropertyDefaultOutputDevice, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain },
        { kAudioHardwarePropertyDefaultInputDevice, kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyElementMain }
    };
    pthread_mutex_lock(&g_ca_hotplug_mu);
    uint8_t want = (enable != 0u) ? 1u : 0u;
    if (want == g_ca_hotplug_enabled) {
        pthread_mutex_unlock(&g_ca_hotplug_mu);
        return ASPF_CA_OK;
    }
    g_ca_hotplug_enabled = want;
    pthread_mutex_unlock(&g_ca_hotplug_mu);

    for (size_t i = 0u; i < 3u; ++i) {
        if (want != 0u) {
            (void)AudioObjectAddPropertyListener(
                kAudioObjectSystemObject, &k_addrs[i], aspf_ca_system_prop_listener, NULL);
        } else {
            (void)AudioObjectRemovePropertyListener(
                kAudioObjectSystemObject, &k_addrs[i], aspf_ca_system_prop_listener, NULL);
        }
    }
    return ASPF_CA_OK;
}

static uint32_t aspf_ca_hal_snapshot_devices(AudioObjectID *out_ids, uint32_t max_ids) {
    AudioObjectPropertyAddress addr = {
        kAudioHardwarePropertyDevices,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain
    };
    UInt32 prop_size = 0u;
    if (AudioObjectGetPropertyDataSize(kAudioObjectSystemObject, &addr, 0u, NULL, &prop_size) != noErr
        || prop_size < (UInt32)sizeof(AudioObjectID)
        || prop_size > (65536u * (UInt32)sizeof(AudioObjectID))) {
        return 0u;
    }
    AudioObjectID *all = (AudioObjectID *)malloc((size_t)prop_size);
    if (all == NULL) {
        return 0u;
    }
    uint32_t kept = 0u;
    if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &addr, 0u, NULL, &prop_size, all) == noErr) {
        uint32_t total = (uint32_t)((size_t)prop_size / sizeof(AudioObjectID));
        for (uint32_t i = 0u; i < total && kept < max_ids; ++i) {
            uint32_t out_ch = aspf_ca_hal_channel_count(all[i], kAudioObjectPropertyScopeOutput);
            uint32_t in_ch = aspf_ca_hal_channel_count(all[i], kAudioObjectPropertyScopeInput);
            if (out_ch > 0u || in_ch > 0u) {
                if (out_ids != NULL) {
                    out_ids[kept] = all[i];
                }
                kept += 1u;
            }
        }
    }
    free(all);
    return kept;
}

uint32_t aspf_ca_device_count(void) {
    return aspf_ca_hal_snapshot_devices(NULL, ASPF_CA_MAX_DEVICES);
}

int32_t aspf_ca_device_info(
    uint32_t index,
    uint32_t *out_id,
    uint8_t *uid_buf,
    uint32_t uid_cap,
    uint8_t *name_buf,
    uint32_t name_cap,
    uint32_t *out_is_output,
    uint32_t *out_is_input,
    uint32_t *out_is_default,
    uint32_t *out_sample_rate,
    uint32_t *out_channels) {
    AudioObjectID ids[ASPF_CA_MAX_DEVICES];
    uint32_t count = aspf_ca_hal_snapshot_devices(ids, ASPF_CA_MAX_DEVICES);
    if (index >= count) {
        return ASPF_CA_ERR_OUT_OF_RANGE;
    }
    AudioObjectID dev_id = ids[index];
    AudioObjectID def_out = aspf_ca_hal_default_device(kAudioHardwarePropertyDefaultOutputDevice);
    AudioObjectID def_in = aspf_ca_hal_default_device(kAudioHardwarePropertyDefaultInputDevice);

    uint32_t out_ch = aspf_ca_hal_channel_count(dev_id, kAudioObjectPropertyScopeOutput);
    uint32_t in_ch = aspf_ca_hal_channel_count(dev_id, kAudioObjectPropertyScopeInput);
    uint32_t is_out = (out_ch > 0u) ? 1u : 0u;
    uint32_t is_in = (in_ch > 0u) ? 1u : 0u;
    uint32_t is_def = 0u;
    if (is_out != 0u && dev_id == def_out) {
        is_def |= 1u;
    }
    if (is_in != 0u && dev_id == def_in) {
        is_def |= (is_out == 0u) ? 1u : 2u;
    }

    uint32_t sr = 48000u;
    Float64 nominal_sr = 0.0;
    UInt32 prop_size = (UInt32)sizeof(nominal_sr);
    AudioObjectPropertyAddress sr_addr = {
        kAudioDevicePropertyNominalSampleRate,
        (is_out != 0u) ? kAudioObjectPropertyScopeOutput : kAudioObjectPropertyScopeInput,
        kAudioObjectPropertyElementMain
    };
    if (AudioObjectGetPropertyData(dev_id, &sr_addr, 0u, NULL, &prop_size, &nominal_sr) == noErr
        && nominal_sr >= (Float64)ASPF_CA_MIN_SAMPLE_RATE
        && nominal_sr <= (Float64)ASPF_CA_MAX_SAMPLE_RATE) {
        sr = (uint32_t)nominal_sr;
    }

    char uid[256];
    char name[256];
    aspf_ca_hal_copy_cfstring(dev_id, kAudioDevicePropertyDeviceUID, uid, sizeof(uid), "");
    aspf_ca_hal_copy_cfstring(
        dev_id,
        kAudioObjectPropertyName,
        name,
        sizeof(name),
        (is_out != 0u) ? "Audio Output" : "Audio Input");

    if (out_id != NULL) { *out_id = (uint32_t)dev_id; }
    aspf_ca_copy_cstr(uid_buf, uid_cap, uid);
    aspf_ca_copy_cstr(name_buf, name_cap, name);
    if (out_is_output != NULL) { *out_is_output = is_out; }
    if (out_is_input != NULL) { *out_is_input = is_in; }
    if (out_is_default != NULL) { *out_is_default = is_def; }
    if (out_sample_rate != NULL) { *out_sample_rate = sr; }
    if (out_channels != NULL) { *out_channels = (is_out != 0u) ? out_ch : in_ch; }
    return ASPF_CA_OK;
}

static void aspf_ca_install_stream_listeners(aspf_ca_stream_t *s, AudioObjectID dev_id, uint64_t handle) {
    if (dev_id == kAudioObjectUnknown) {
        return;
    }
    AudioObjectPropertyAddress alive_addr = {
        kAudioDevicePropertyDeviceIsAlive,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain
    };
    AudioObjectPropertyAddress ov_addr = {
        kAudioDeviceProcessorOverload,
        kAudioObjectPropertyScopeOutput,
        kAudioObjectPropertyElementMain
    };
    void *ctx = (void *)(uintptr_t)handle;
    (void)AudioObjectAddPropertyListener(dev_id, &alive_addr, aspf_ca_stream_prop_listener, ctx);
    (void)AudioObjectAddPropertyListener(dev_id, &ov_addr, aspf_ca_stream_prop_listener, ctx);
    s->au_device_id = (uint32_t)dev_id;
    s->listeners_installed = 1u;
}

static void aspf_ca_remove_stream_listeners(AudioObjectID dev_id, uint64_t handle) {
    if (dev_id == kAudioObjectUnknown) {
        return;
    }
    AudioObjectPropertyAddress alive_addr = {
        kAudioDevicePropertyDeviceIsAlive,
        kAudioObjectPropertyScopeGlobal,
        kAudioObjectPropertyElementMain
    };
    AudioObjectPropertyAddress ov_addr = {
        kAudioDeviceProcessorOverload,
        kAudioObjectPropertyScopeOutput,
        kAudioObjectPropertyElementMain
    };
    void *ctx = (void *)(uintptr_t)handle;
    (void)AudioObjectRemovePropertyListener(dev_id, &alive_addr, aspf_ca_stream_prop_listener, ctx);
    (void)AudioObjectRemovePropertyListener(dev_id, &ov_addr, aspf_ca_stream_prop_listener, ctx);
}

int32_t aspf_ca_default_device_info(
    uint32_t *out_sample_rate,
    uint32_t *out_channels,
    uint8_t *name_buf,
    uint32_t name_cap) {
    uint32_t sr = 48000u;
    uint32_t ch = 2u;
    char name[256];
    memcpy(name, "Default Output", 15u);

    AudioObjectID dev_id = aspf_ca_hal_default_device(kAudioHardwarePropertyDefaultOutputDevice);
    if (dev_id != kAudioObjectUnknown) {
        Float64 nominal_sr = 0.0;
        UInt32 prop_size = (UInt32)sizeof(nominal_sr);
        AudioObjectPropertyAddress addr = {
            kAudioDevicePropertyNominalSampleRate,
            kAudioObjectPropertyScopeOutput,
            kAudioObjectPropertyElementMain
        };
        if (AudioObjectGetPropertyData(dev_id, &addr, 0u, NULL, &prop_size, &nominal_sr) == noErr
            && nominal_sr >= (Float64)ASPF_CA_MIN_SAMPLE_RATE
            && nominal_sr <= (Float64)ASPF_CA_MAX_SAMPLE_RATE) {
            sr = (uint32_t)nominal_sr;
        }
        uint32_t total_ch = aspf_ca_hal_channel_count(dev_id, kAudioObjectPropertyScopeOutput);
        if (total_ch >= ASPF_CA_MIN_CHANNELS) {
            ch = total_ch;
        }
        aspf_ca_hal_copy_cfstring(dev_id, kAudioObjectPropertyName, name, sizeof(name), "Default Output");
    }

    if (out_sample_rate != NULL) { *out_sample_rate = sr; }
    if (out_channels != NULL) { *out_channels = ch; }
    aspf_ca_copy_cstr(name_buf, name_cap, name);
    return ASPF_CA_OK;
}

#else /* !TARGET_OS_OSX (iOS / embedded Apple) */

int32_t aspf_ca_hotplug_enable(uint32_t enable) {
    (void)enable;
    return ASPF_CA_OK;
}

uint32_t aspf_ca_device_count(void) {
    return 1u;
}

int32_t aspf_ca_device_info(
    uint32_t index,
    uint32_t *out_id,
    uint8_t *uid_buf,
    uint32_t uid_cap,
    uint8_t *name_buf,
    uint32_t name_cap,
    uint32_t *out_is_output,
    uint32_t *out_is_input,
    uint32_t *out_is_default,
    uint32_t *out_sample_rate,
    uint32_t *out_channels) {
    if (index != 0u) {
        return ASPF_CA_ERR_OUT_OF_RANGE;
    }
    if (out_id != NULL) { *out_id = 1u; }
    aspf_ca_copy_cstr(uid_buf, uid_cap, "ios-default-output");
    aspf_ca_copy_cstr(name_buf, name_cap, "Default Output");
    if (out_is_output != NULL) { *out_is_output = 1u; }
    if (out_is_input != NULL) { *out_is_input = 0u; }
    if (out_is_default != NULL) { *out_is_default = 1u; }
    if (out_sample_rate != NULL) { *out_sample_rate = 48000u; }
    if (out_channels != NULL) { *out_channels = 2u; }
    return ASPF_CA_OK;
}

int32_t aspf_ca_default_device_info(
    uint32_t *out_sample_rate,
    uint32_t *out_channels,
    uint8_t *name_buf,
    uint32_t name_cap) {
    if (out_sample_rate != NULL) { *out_sample_rate = 48000u; }
    if (out_channels != NULL) { *out_channels = 2u; }
    aspf_ca_copy_cstr(name_buf, name_cap, "Default Output");
    return ASPF_CA_OK;
}

#endif /* TARGET_OS_OSX */

static AudioComponentInstance aspf_ca_open_audio_unit(
    aspf_ca_stream_t *s,
    uint32_t device_id,
    uint32_t headless) {
    AudioComponentDescription desc;
    memset(&desc, 0, sizeof(desc));
    desc.componentType = kAudioUnitType_Output;
#if TARGET_OS_OSX
    if (headless != 0u) {
        desc.componentSubType = kAudioUnitSubType_GenericOutput;
    } else if (device_id != 0u) {
        desc.componentSubType = kAudioUnitSubType_HALOutput;
    } else {
        desc.componentSubType = kAudioUnitSubType_DefaultOutput;
    }
#else
    (void)device_id;
    desc.componentSubType = (headless != 0u)
        ? kAudioUnitSubType_GenericOutput
        : kAudioUnitSubType_RemoteIO;
#endif
    desc.componentManufacturer = kAudioUnitManufacturer_Apple;

    AudioComponent comp = AudioComponentFindNext(NULL, &desc);
    if (comp == NULL) {
        return NULL;
    }
    AudioComponentInstance au = NULL;
    if (AudioComponentInstanceNew(comp, &au) != noErr || au == NULL) {
        return NULL;
    }

#if TARGET_OS_OSX
    if (headless == 0u && device_id != 0u) {
        UInt32 disable_io = 0u;
        UInt32 enable_io = 1u;
        AudioDeviceID dev = (AudioDeviceID)device_id;
        if (AudioUnitSetProperty(
                au, kAudioOutputUnitProperty_EnableIO, kAudioUnitScope_Input, 1u,
                &disable_io, (UInt32)sizeof(disable_io)) != noErr
            || AudioUnitSetProperty(
                au, kAudioOutputUnitProperty_EnableIO, kAudioUnitScope_Output, 0u,
                &enable_io, (UInt32)sizeof(enable_io)) != noErr
            || AudioUnitSetProperty(
                au, kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global, 0u,
                &dev, (UInt32)sizeof(dev)) != noErr) {
            (void)AudioComponentInstanceDispose(au);
            return NULL;
        }
    }
#endif

    AudioStreamBasicDescription asbd;
    memset(&asbd, 0, sizeof(asbd));
    asbd.mSampleRate = (Float64)s->sample_rate;
    asbd.mFormatID = kAudioFormatLinearPCM;
    asbd.mFormatFlags = kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked;
    asbd.mFramesPerPacket = 1u;
    asbd.mChannelsPerFrame = s->channels;
    asbd.mBitsPerChannel = 32u;
    asbd.mBytesPerFrame = s->channels * (uint32_t)sizeof(float);
    asbd.mBytesPerPacket = asbd.mBytesPerFrame;

    if (AudioUnitSetProperty(
            au,
            kAudioUnitProperty_StreamFormat,
            kAudioUnitScope_Input,
            0u,
            &asbd,
            (UInt32)sizeof(asbd)) != noErr) {
        (void)AudioComponentInstanceDispose(au);
        return NULL;
    }
    if (headless != 0u) {
        (void)AudioUnitSetProperty(
            au,
            kAudioUnitProperty_StreamFormat,
            kAudioUnitScope_Output,
            0u,
            &asbd,
            (UInt32)sizeof(asbd));
    }

    AURenderCallbackStruct cb;
    cb.inputProc = aspf_ca_render_cb;
    cb.inputProcRefCon = s;
    if (AudioUnitSetProperty(
            au,
            kAudioUnitProperty_SetRenderCallback,
            kAudioUnitScope_Input,
            0u,
            &cb,
            (UInt32)sizeof(cb)) != noErr) {
        (void)AudioComponentInstanceDispose(au);
        return NULL;
    }
    if (AudioUnitInitialize(au) != noErr) {
        (void)AudioComponentInstanceDispose(au);
        return NULL;
    }
    return au;
}

uint64_t aspf_ca_stream_open_device(
    uint32_t device_id,
    uint32_t sample_rate,
    uint32_t channels,
    uint32_t capacity_frames,
    uint32_t headless,
    int32_t *out_err) {
    if (sample_rate < ASPF_CA_MIN_SAMPLE_RATE || sample_rate > ASPF_CA_MAX_SAMPLE_RATE
        || channels < ASPF_CA_MIN_CHANNELS || channels > ASPF_CA_MAX_CHANNELS
        || capacity_frames == 0u) {
        aspf_ca_set_err(out_err, ASPF_CA_ERR_INVALID_ARG);
        return 0u;
    }
    uint32_t cap = aspf_ca_next_pow2(capacity_frames);
    if (cap == 0u) {
        aspf_ca_set_err(out_err, ASPF_CA_ERR_OVERFLOW);
        return 0u;
    }
    uint64_t samples = (uint64_t)cap * (uint64_t)channels;
    uint64_t ring_bytes = samples * (uint64_t)sizeof(float);
    if (ring_bytes > (uint64_t)ASPF_CA_MAX_RING_BYTES || ring_bytes > (uint64_t)SIZE_MAX) {
        aspf_ca_set_err(out_err, ASPF_CA_ERR_OVERFLOW);
        return 0u;
    }

    void *raw = NULL;
    if (posix_memalign(&raw, 128u, sizeof(aspf_ca_stream_t)) != 0 || raw == NULL) {
        aspf_ca_set_err(out_err, ASPF_CA_ERR_OOM);
        return 0u;
    }
    memset(raw, 0, sizeof(aspf_ca_stream_t));
    aspf_ca_stream_t *s = (aspf_ca_stream_t *)raw;

    s->ring.buf = (float *)calloc((size_t)samples, sizeof(float));
    if (s->ring.buf == NULL) {
        free(s);
        aspf_ca_set_err(out_err, ASPF_CA_ERR_OOM);
        return 0u;
    }
    s->ring.cap_frames = cap;
    s->ring.mask = cap - 1u;
    s->ring.channels = channels;
    atomic_init(&s->ring.write_pos, 0u);
    atomic_init(&s->ring.read_pos, 0u);

    s->sample_rate = sample_rate;
    s->channels = channels;
    s->headless = (headless != 0u) ? 1u : 0u;
    s->refs = 1u;
    atomic_init(&s->frames_played, 0u);
    atomic_init(&s->underruns, 0u);
    atomic_init(&s->event_slot_va, 0u);
    atomic_init(&s->volume_bits, aspf_ca_float_to_bits(1.0f));
    atomic_init(&s->muted, 0u);
    atomic_init(&s->active, 0u);
    atomic_init(&s->ch_vol_active, 0u);
    uint32_t one_bits = aspf_ca_float_to_bits(1.0f);
    for (uint32_t c = 0u; c < ASPF_CA_MAX_CHANNELS; ++c) {
        atomic_init(&s->ch_vol_bits[c], one_bits);
    }
    s->device_id = device_id;

    if (pthread_mutex_init(&s->api_mu, NULL) != 0) {
        free(s->ring.buf);
        free(s);
        aspf_ca_set_err(out_err, ASPF_CA_ERR_MUTEX_INIT);
        return 0u;
    }

    s->au = aspf_ca_open_audio_unit(s, device_id, s->headless);
    if (s->au == NULL && s->headless == 0u) {
        aspf_ca_free_stream(s);
        aspf_ca_set_err(out_err, ASPF_CA_ERR_AUDIO_UNIT);
        return 0u;
    }

    uint64_t handle = aspf_ca_table_insert(s);
    if (handle == 0u) {
        if (s->au != NULL) {
            (void)AudioUnitUninitialize(s->au);
            (void)AudioComponentInstanceDispose(s->au);
        }
        aspf_ca_free_stream(s);
        aspf_ca_set_err(out_err, ASPF_CA_ERR_TABLE_FULL);
        return 0u;
    }
#if TARGET_OS_OSX
    if (s->headless == 0u && device_id != 0u) {
        pthread_mutex_lock(&s->api_mu);
        s->self_handle = handle;
        pthread_mutex_unlock(&s->api_mu);
        aspf_ca_install_stream_listeners(s, (AudioObjectID)device_id, handle);
    }
#endif
    aspf_ca_set_err(out_err, ASPF_CA_OK);
    return handle;
}

uint64_t aspf_ca_stream_create(
    uint32_t sample_rate,
    uint32_t channels,
    uint32_t capacity_frames,
    uint32_t headless,
    int32_t *out_err) {
    return aspf_ca_stream_open_device(0u, sample_rate, channels, capacity_frames, headless, out_err);
}

uint64_t aspf_ca_stream_open(
    uint32_t sample_rate,
    uint32_t channels,
    uint32_t capacity_frames,
    uint32_t headless,
    int32_t *out_err) {
    return aspf_ca_stream_open_device(0u, sample_rate, channels, capacity_frames, headless, out_err);
}

int32_t aspf_ca_stream_set_event_slot(uint64_t handle, uint64_t slot_va) {
    if (slot_va != 0u && (slot_va & 3u) != 0u) {
        return ASPF_CA_ERR_INVALID_ARG;
    }
    aspf_ca_stream_t *s = aspf_ca_acquire(handle);
    if (s == NULL) {
        return ASPF_CA_ERR_INVALID_HANDLE;
    }
    atomic_store_explicit(&s->event_slot_va, slot_va, memory_order_release);
    aspf_ca_release(s);
    return ASPF_CA_OK;
}

int32_t aspf_ca_stream_start(uint64_t handle) {
    aspf_ca_stream_t *s = aspf_ca_acquire(handle);
    if (s == NULL) {
        return ASPF_CA_ERR_INVALID_HANDLE;
    }
    if (s->started != 0u) {
        aspf_ca_release(s);
        return ASPF_CA_ERR_NOT_STOPPED;
    }
    atomic_store_explicit(&s->active, 1u, memory_order_release);
    if (s->headless == 0u && s->au != NULL) {
        if (AudioOutputUnitStart(s->au) != noErr) {
            atomic_store_explicit(&s->active, 0u, memory_order_release);
            aspf_ca_release(s);
            return ASPF_CA_ERR_AUDIO_UNIT;
        }
    }
    s->started = 1u;
    aspf_ca_release(s);
    return ASPF_CA_OK;
}

int32_t aspf_ca_stream_stop(uint64_t handle) {
    aspf_ca_stream_t *s = aspf_ca_acquire(handle);
    if (s == NULL) {
        return ASPF_CA_ERR_INVALID_HANDLE;
    }
    if (s->started == 0u) {
        aspf_ca_release(s);
        return ASPF_CA_OK;
    }
    atomic_store_explicit(&s->active, 0u, memory_order_release);
    if (s->headless == 0u && s->au != NULL) {
        (void)AudioOutputUnitStop(s->au);
    }
    s->started = 0u;
    aspf_ca_release(s);
    return ASPF_CA_OK;
}

int32_t aspf_ca_stream_reset(uint64_t handle) {
    aspf_ca_stream_t *s = aspf_ca_acquire(handle);
    if (s == NULL) {
        return ASPF_CA_ERR_INVALID_HANDLE;
    }
    if (s->started != 0u) {
        aspf_ca_release(s);
        return ASPF_CA_ERR_NOT_STOPPED;
    }
    atomic_store_explicit(&s->ring.write_pos, 0u, memory_order_release);
    atomic_store_explicit(&s->ring.read_pos, 0u, memory_order_release);
    atomic_store_explicit(&s->frames_played, 0u, memory_order_release);
    atomic_store_explicit(&s->underruns, 0u, memory_order_release);
    aspf_ca_release(s);
    return ASPF_CA_OK;
}

int32_t aspf_ca_stream_get_capacity(uint64_t handle, uint32_t *out_capacity) {
    if (out_capacity == NULL) {
        return ASPF_CA_ERR_INVALID_ARG;
    }
    aspf_ca_stream_t *s = aspf_ca_acquire(handle);
    if (s == NULL) {
        return ASPF_CA_ERR_INVALID_HANDLE;
    }
    *out_capacity = s->ring.cap_frames;
    aspf_ca_release(s);
    return ASPF_CA_OK;
}

int32_t aspf_ca_stream_get_padding(uint64_t handle, uint32_t *out_padding) {
    if (out_padding == NULL) {
        return ASPF_CA_ERR_INVALID_ARG;
    }
    aspf_ca_stream_t *s = aspf_ca_acquire(handle);
    if (s == NULL) {
        return ASPF_CA_ERR_INVALID_HANDLE;
    }
    *out_padding = aspf_ca_ring_padding(&s->ring);
    aspf_ca_release(s);
    return ASPF_CA_OK;
}

int32_t aspf_ca_stream_get_position(
    uint64_t handle,
    uint64_t *out_frames_played,
    uint64_t *out_underruns) {
    if (out_frames_played == NULL && out_underruns == NULL) {
        return ASPF_CA_ERR_INVALID_ARG;
    }
    aspf_ca_stream_t *s = aspf_ca_acquire(handle);
    if (s == NULL) {
        return ASPF_CA_ERR_INVALID_HANDLE;
    }
    if (out_frames_played != NULL) {
        *out_frames_played = atomic_load_explicit(&s->frames_played, memory_order_acquire);
    }
    if (out_underruns != NULL) {
        *out_underruns = atomic_load_explicit(&s->underruns, memory_order_relaxed);
    }
    aspf_ca_release(s);
    return ASPF_CA_OK;
}

int32_t aspf_ca_stream_write_f32(
    uint64_t handle,
    const float *interleaved,
    uint32_t frames,
    uint32_t *out_written) {
    if (frames > 0u && interleaved == NULL) {
        return ASPF_CA_ERR_INVALID_ARG;
    }
    aspf_ca_stream_t *s = aspf_ca_acquire(handle);
    if (s == NULL) {
        return ASPF_CA_ERR_INVALID_HANDLE;
    }
    uint32_t written = (frames > 0u) ? aspf_ca_ring_write(&s->ring, interleaved, frames) : 0u;
    if (out_written != NULL) {
        *out_written = written;
    }
    aspf_ca_release(s);
    return ASPF_CA_OK;
}

int32_t aspf_ca_stream_write_silence(uint64_t handle, uint32_t frames) {
    aspf_ca_stream_t *s = aspf_ca_acquire(handle);
    if (s == NULL) {
        return ASPF_CA_ERR_INVALID_HANDLE;
    }
    if (frames > 0u) {
        (void)aspf_ca_ring_write_silence(&s->ring, frames);
    }
    aspf_ca_release(s);
    return ASPF_CA_OK;
}

int32_t aspf_ca_stream_pull_headless_f32(
    uint64_t handle,
    float *out_interleaved,
    uint32_t frames,
    uint32_t *out_read) {
    if (frames > 0u && out_interleaved == NULL) {
        return ASPF_CA_ERR_INVALID_ARG;
    }
    aspf_ca_stream_t *s = aspf_ca_acquire(handle);
    if (s == NULL) {
        return ASPF_CA_ERR_INVALID_HANDLE;
    }
    if (s->headless == 0u) {
        aspf_ca_release(s);
        return ASPF_CA_ERR_NOT_HEADLESS;
    }
    if (s->started == 0u) {
        aspf_ca_release(s);
        return ASPF_CA_ERR_NOT_STARTED;
    }
    int all_silent = 1;
    uint32_t got = aspf_ca_render_pull_rt(s, out_interleaved, frames, &all_silent);
    if (out_read != NULL) {
        *out_read = got;
    }
    aspf_ca_release(s);
    return ASPF_CA_OK;
}

int32_t aspf_ca_stream_set_volume(uint64_t handle, float vol, uint32_t muted) {
    if (isnan(vol)) {
        return ASPF_CA_ERR_INVALID_ARG;
    }
    float clamped = vol;
    if (clamped < 0.0f) {
        clamped = 0.0f;
    } else if (clamped > 1.0f) {
        clamped = 1.0f;
    } else if (clamped == 0.0f) {
        clamped = 0.0f;
    }
    aspf_ca_stream_t *s = aspf_ca_acquire(handle);
    if (s == NULL) {
        return ASPF_CA_ERR_INVALID_HANDLE;
    }
    atomic_store_explicit(&s->volume_bits, aspf_ca_float_to_bits(clamped), memory_order_relaxed);
    atomic_store_explicit(&s->muted, (muted != 0u) ? 1u : 0u, memory_order_relaxed);
    aspf_ca_release(s);
    return ASPF_CA_OK;
}

int32_t aspf_ca_stream_get_volume(uint64_t handle, float *out_vol, uint32_t *out_muted) {
    if (out_vol == NULL && out_muted == NULL) {
        return ASPF_CA_ERR_INVALID_ARG;
    }
    aspf_ca_stream_t *s = aspf_ca_acquire(handle);
    if (s == NULL) {
        return ASPF_CA_ERR_INVALID_HANDLE;
    }
    if (out_vol != NULL) {
        *out_vol = aspf_ca_bits_to_float(atomic_load_explicit(&s->volume_bits, memory_order_relaxed));
    }
    if (out_muted != NULL) {
        *out_muted = atomic_load_explicit(&s->muted, memory_order_relaxed);
    }
    aspf_ca_release(s);
    return ASPF_CA_OK;
}

int32_t aspf_ca_stream_set_channel_volume(uint64_t handle, uint32_t channel, float vol) {
    if (isnan(vol)) {
        return ASPF_CA_ERR_INVALID_ARG;
    }
    float clamped = vol;
    if (clamped < 0.0f) {
        clamped = 0.0f;
    } else if (clamped > 1.0f) {
        clamped = 1.0f;
    }
    aspf_ca_stream_t *s = aspf_ca_acquire(handle);
    if (s == NULL) {
        return ASPF_CA_ERR_INVALID_HANDLE;
    }
    if (channel >= s->channels) {
        aspf_ca_release(s);
        return ASPF_CA_ERR_OUT_OF_RANGE;
    }
    atomic_store_explicit(&s->ch_vol_bits[channel], aspf_ca_float_to_bits(clamped), memory_order_relaxed);
    uint32_t any_non_unity = 0u;
    for (uint32_t c = 0u; c < s->channels; ++c) {
        if (aspf_ca_bits_to_float(atomic_load_explicit(&s->ch_vol_bits[c], memory_order_relaxed)) < 1.0f) {
            any_non_unity = 1u;
            break;
        }
    }
    atomic_store_explicit(&s->ch_vol_active, any_non_unity, memory_order_relaxed);
    aspf_ca_release(s);
    return ASPF_CA_OK;
}

int32_t aspf_ca_stream_get_channel_volume(uint64_t handle, uint32_t channel, float *out_vol) {
    if (out_vol == NULL) {
        return ASPF_CA_ERR_INVALID_ARG;
    }
    aspf_ca_stream_t *s = aspf_ca_acquire(handle);
    if (s == NULL) {
        return ASPF_CA_ERR_INVALID_HANDLE;
    }
    if (channel >= s->channels) {
        aspf_ca_release(s);
        return ASPF_CA_ERR_OUT_OF_RANGE;
    }
    *out_vol = aspf_ca_bits_to_float(
        atomic_load_explicit(&s->ch_vol_bits[channel], memory_order_relaxed));
    aspf_ca_release(s);
    return ASPF_CA_OK;
}

void aspf_ca_stream_destroy(uint64_t handle) {
    aspf_ca_stream_t *s = aspf_ca_detach(handle);
    if (s == NULL) {
        return;
    }
    pthread_mutex_lock(&s->api_mu);
    s->destroyed = 1u;
    atomic_store_explicit(&s->active, 0u, memory_order_release);
    atomic_store_explicit(&s->event_slot_va, 0u, memory_order_release);
    uint8_t was_started = s->started;
    uint32_t was_headless = s->headless;
    uint8_t had_listeners = s->listeners_installed;
    uint32_t au_dev_id = s->au_device_id;
    uint64_t self_h = s->self_handle;
    s->started = 0u;
    s->listeners_installed = 0u;
    AudioComponentInstance au = s->au;
    s->au = NULL;
    pthread_mutex_unlock(&s->api_mu);

#if TARGET_OS_OSX
    if (had_listeners != 0u && au_dev_id != 0u) {
        aspf_ca_remove_stream_listeners((AudioObjectID)au_dev_id, self_h);
    }
#else
    (void)had_listeners;
    (void)au_dev_id;
    (void)self_h;
#endif

    /* Dispose AudioUnit strictly outside g_ca_table_mu and s->api_mu. */
    if (au != NULL) {
        if (was_started != 0u && was_headless == 0u) {
            (void)AudioOutputUnitStop(au);
        }
        (void)AudioUnitUninitialize(au);
        (void)AudioComponentInstanceDispose(au);
    }
    aspf_ca_unref(s);
}

__extension__ typedef unsigned __int128 aspf_ca_u128_t;

static uint32_t aspf_ca_ns_to_mach(uint64_t ns, mach_timebase_info_data_t tb) {
    if (tb.numer == 0u) {
        return 0u;
    }
    aspf_ca_u128_t ticks = ((aspf_ca_u128_t)ns * (aspf_ca_u128_t)tb.denom) / (aspf_ca_u128_t)tb.numer;
    if (ticks == 0u && ns > 0u) {
        return 1u;
    }
    return (ticks > (aspf_ca_u128_t)UINT32_MAX) ? UINT32_MAX : (uint32_t)ticks;
}

int32_t aspf_ca_set_thread_realtime(
    uint64_t period_ns,
    uint64_t computation_ns,
    uint64_t constraint_ns) {
    if (period_ns == 0u || computation_ns == 0u || constraint_ns < computation_ns) {
        return ASPF_CA_ERR_INVALID_ARG;
    }
    mach_timebase_info_data_t tb = { 0u, 0u };
    kern_return_t kr = mach_timebase_info(&tb);
    if (kr != KERN_SUCCESS || tb.numer == 0u) {
        return (kr > 0) ? -(int32_t)kr : ASPF_CA_ERR_UNSUPPORTED;
    }
    thread_time_constraint_policy_data_t policy;
    policy.period = aspf_ca_ns_to_mach(period_ns, tb);
    policy.computation = aspf_ca_ns_to_mach(computation_ns, tb);
    policy.constraint = aspf_ca_ns_to_mach(constraint_ns, tb);
    if (policy.constraint < policy.computation) {
        policy.constraint = policy.computation;
    }
    policy.preemptible = 1;
    kr = thread_policy_set(
        pthread_mach_thread_np(pthread_self()),
        THREAD_TIME_CONSTRAINT_POLICY,
        (thread_policy_t)&policy,
        THREAD_TIME_CONSTRAINT_POLICY_COUNT);
    if (kr == KERN_SUCCESS) {
        return 0;
    }
    return (kr > 0) ? -(int32_t)kr : (int32_t)kr;
}

int32_t aspf_ca_revert_thread_standard(void) {
    thread_standard_policy_data_t policy;
    policy.no_data = 0u;
    kern_return_t kr = thread_policy_set(
        pthread_mach_thread_np(pthread_self()),
        THREAD_STANDARD_POLICY,
        (thread_policy_t)&policy,
        THREAD_STANDARD_POLICY_COUNT);
    if (kr == KERN_SUCCESS) {
        return 0;
    }
    return (kr > 0) ? -(int32_t)kr : (int32_t)kr;
}

#else /* !__APPLE__ */

int32_t aspf_ca_default_device_info(
    uint32_t *out_sample_rate,
    uint32_t *out_channels,
    uint8_t *name_buf,
    uint32_t name_cap) {
    (void)out_sample_rate;
    (void)out_channels;
    if (name_buf != NULL && name_cap > 0u) {
        name_buf[0] = 0u;
    }
    return ASPF_CA_ERR_UNSUPPORTED;
}

uint64_t aspf_ca_stream_create(
    uint32_t sample_rate,
    uint32_t channels,
    uint32_t capacity_frames,
    uint32_t headless,
    int32_t *out_err) {
    (void)sample_rate;
    (void)channels;
    (void)capacity_frames;
    (void)headless;
    aspf_ca_set_err(out_err, ASPF_CA_ERR_UNSUPPORTED);
    return 0u;
}

int32_t aspf_ca_stream_set_event_slot(uint64_t handle, uint64_t slot_va) {
    (void)handle;
    (void)slot_va;
    return ASPF_CA_ERR_UNSUPPORTED;
}

int32_t aspf_ca_stream_start(uint64_t handle) {
    (void)handle;
    return ASPF_CA_ERR_UNSUPPORTED;
}

int32_t aspf_ca_stream_stop(uint64_t handle) {
    (void)handle;
    return ASPF_CA_ERR_UNSUPPORTED;
}

int32_t aspf_ca_stream_reset(uint64_t handle) {
    (void)handle;
    return ASPF_CA_ERR_UNSUPPORTED;
}

int32_t aspf_ca_stream_get_capacity(uint64_t handle, uint32_t *out_capacity) {
    (void)handle;
    (void)out_capacity;
    return ASPF_CA_ERR_UNSUPPORTED;
}

int32_t aspf_ca_stream_get_padding(uint64_t handle, uint32_t *out_padding) {
    (void)handle;
    (void)out_padding;
    return ASPF_CA_ERR_UNSUPPORTED;
}

int32_t aspf_ca_stream_get_position(
    uint64_t handle,
    uint64_t *out_frames_played,
    uint64_t *out_underruns) {
    (void)handle;
    (void)out_frames_played;
    (void)out_underruns;
    return ASPF_CA_ERR_UNSUPPORTED;
}

int32_t aspf_ca_stream_write_f32(
    uint64_t handle,
    const float *interleaved,
    uint32_t frames,
    uint32_t *out_written) {
    (void)handle;
    (void)interleaved;
    (void)frames;
    (void)out_written;
    return ASPF_CA_ERR_UNSUPPORTED;
}

int32_t aspf_ca_stream_write_silence(uint64_t handle, uint32_t frames) {
    (void)handle;
    (void)frames;
    return ASPF_CA_ERR_UNSUPPORTED;
}

int32_t aspf_ca_stream_pull_headless_f32(
    uint64_t handle,
    float *out_interleaved,
    uint32_t frames,
    uint32_t *out_read) {
    (void)handle;
    (void)out_interleaved;
    (void)frames;
    (void)out_read;
    return ASPF_CA_ERR_UNSUPPORTED;
}

int32_t aspf_ca_stream_set_volume(uint64_t handle, float vol, uint32_t muted) {
    (void)handle;
    (void)vol;
    (void)muted;
    return ASPF_CA_ERR_UNSUPPORTED;
}

int32_t aspf_ca_stream_get_volume(uint64_t handle, float *out_vol, uint32_t *out_muted) {
    (void)handle;
    (void)out_vol;
    (void)out_muted;
    return ASPF_CA_ERR_UNSUPPORTED;
}

void aspf_ca_stream_destroy(uint64_t handle) {
    (void)handle;
}

int32_t aspf_ca_set_thread_realtime(
    uint64_t period_ns,
    uint64_t computation_ns,
    uint64_t constraint_ns) {
    (void)period_ns;
    (void)computation_ns;
    (void)constraint_ns;
    return ASPF_CA_ERR_UNSUPPORTED;
}

uint32_t aspf_ca_device_count(void) {
    return 0u;
}

int32_t aspf_ca_device_info(
    uint32_t index,
    uint32_t *out_id,
    uint8_t *uid_buf,
    uint32_t uid_cap,
    uint8_t *name_buf,
    uint32_t name_cap,
    uint32_t *out_is_output,
    uint32_t *out_is_input,
    uint32_t *out_is_default,
    uint32_t *out_sample_rate,
    uint32_t *out_channels) {
    (void)index; (void)out_id; (void)out_is_output; (void)out_is_input;
    (void)out_is_default; (void)out_sample_rate; (void)out_channels;
    aspf_ca_copy_cstr(uid_buf, uid_cap, "");
    aspf_ca_copy_cstr(name_buf, name_cap, "");
    return ASPF_CA_ERR_UNSUPPORTED;
}

int32_t aspf_ca_hotplug_enable(uint32_t enable) {
    (void)enable;
    return ASPF_CA_ERR_UNSUPPORTED;
}

uint64_t aspf_ca_stream_open(
    uint32_t sample_rate,
    uint32_t channels,
    uint32_t capacity_frames,
    uint32_t headless,
    int32_t *out_err) {
    return aspf_ca_stream_create(sample_rate, channels, capacity_frames, headless, out_err);
}

uint64_t aspf_ca_stream_open_device(
    uint32_t device_id,
    uint32_t sample_rate,
    uint32_t channels,
    uint32_t capacity_frames,
    uint32_t headless,
    int32_t *out_err) {
    (void)device_id;
    return aspf_ca_stream_create(sample_rate, channels, capacity_frames, headless, out_err);
}

int32_t aspf_ca_stream_set_channel_volume(uint64_t handle, uint32_t channel, float vol) {
    (void)handle; (void)channel; (void)vol;
    return ASPF_CA_ERR_UNSUPPORTED;
}

int32_t aspf_ca_stream_get_channel_volume(uint64_t handle, uint32_t channel, float *out_vol) {
    (void)handle; (void)channel; (void)out_vol;
    return ASPF_CA_ERR_UNSUPPORTED;
}

int32_t aspf_ca_revert_thread_standard(void) {
    return ASPF_CA_ERR_UNSUPPORTED;
}

#endif /* __APPLE__ */
