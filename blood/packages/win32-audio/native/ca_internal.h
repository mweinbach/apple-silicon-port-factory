/*
 * Clean-room MIT/Apache-2.0 internal declarations shared across the
 * win32_audio native CoreAudio bridge translation units.
 */

#ifndef ASPF_CA_INTERNAL_H
#define ASPF_CA_INTERNAL_H

#include "ca_bridge.h"

#include <limits.h>
#include <stddef.h>

#if defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L && !defined(__cplusplus)
_Static_assert(
    offsetof(aspf_ca_ring_t, read_pos) - offsetof(aspf_ca_ring_t, write_pos) >= 128u,
    "aspf_ca_ring_t write_pos and read_pos must occupy distinct 128-byte cache lines");
#endif

void aspf_ca_set_err(int32_t *out_err, int32_t code);
void aspf_ca_push_event_rt(uint32_t kind, uint32_t device_id, uint64_t stream_handle);
void aspf_ca_copy_cstr(uint8_t *dst, uint32_t cap, const char *src);

#ifdef __APPLE__

#include <TargetConditionals.h>
#include <AudioToolbox/AudioToolbox.h>
#if TARGET_OS_OSX
#include <CoreAudio/CoreAudio.h>
#endif
#include <CoreFoundation/CoreFoundation.h>
#include <pthread.h>

#define ASPF_CA_FREE_END UINT32_MAX

/* Bit layout of win32-rt-base/sync.blood's 4-byte `Event` state word:
 * bit 0 = EVENT_SIGNALED_BIT (0x0000_0001), bit 1 = EVENT_AUTO_PULSE_BIT (0x0000_0002),
 * bits 2..15 = EVENT_WAITERS_MASK, bits 16..31 = EVENT_PULSE_GEN_MASK. */
#define ASPF_CA_EVENT_BIT_SIGNALED   0x00000001u
#define ASPF_CA_EVENT_BIT_AUTO_PULSE 0x00000002u

/* Preallocated capture AudioUnitRender scratch buffer bounds (frames). */
#define ASPF_CA_CAPTURE_DEFAULT_SLICE_FRAMES 4096u
#define ASPF_CA_CAPTURE_MAX_SLICE_FRAMES     65536u

typedef struct aspf_ca_stream {
    aspf_ca_ring_t ring;
    uint32_t sample_rate;
    uint32_t channels;
    uint32_t headless;
    uint32_t is_capture;

    /* Atomics read/updated inside RT callbacks (no locks ever). */
    _Atomic uint64_t frames_played;
    _Atomic uint64_t underruns;
    _Atomic uint64_t frames_captured;
    _Atomic uint64_t capture_overruns;
    _Atomic uint64_t event_slot_va;
    _Atomic uint32_t volume_bits;
    _Atomic uint32_t muted;
    _Atomic uint32_t active;
    _Atomic uint32_t ch_vol_active;
    _Atomic uint32_t ch_vol_bits[ASPF_CA_MAX_CHANNELS];

    /* Immutable-while-running capture callback state (zero alloc/lock in RT). */
    AudioComponentInstance au_rt;
    float *capture_buf;
    uint32_t capture_buf_frames;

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

#if defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L && !defined(__cplusplus)
_Static_assert(
    _Alignof(aspf_ca_stream_t) >= 128u,
    "aspf_ca_stream_t must preserve 128-byte cache-line alignment for ring indices");
#endif

void aspf_ca_signal_event_slot(_Atomic uint32_t *slot);
uint32_t aspf_ca_float_to_bits(float v);
float aspf_ca_bits_to_float(uint32_t bits);
uint32_t aspf_ca_next_pow2(uint32_t v);

aspf_ca_stream_t *aspf_ca_alloc_stream(
    uint32_t device_id,
    uint32_t sample_rate,
    uint32_t channels,
    uint32_t capacity_frames,
    uint32_t headless,
    uint32_t is_capture,
    int32_t *out_err);
void aspf_ca_free_stream(aspf_ca_stream_t *s);
void aspf_ca_unref(aspf_ca_stream_t *s);
uint64_t aspf_ca_table_insert(aspf_ca_stream_t *s);
aspf_ca_stream_t *aspf_ca_acquire(uint64_t handle);
void aspf_ca_release(aspf_ca_stream_t *s);
aspf_ca_stream_t *aspf_ca_detach(uint64_t handle);

#if TARGET_OS_OSX
AudioObjectID aspf_ca_hal_default_device(AudioObjectPropertySelector sel);
void aspf_ca_install_stream_listeners(
    aspf_ca_stream_t *s,
    AudioObjectID dev_id,
    uint64_t handle,
    uint32_t is_capture);
void aspf_ca_remove_stream_listeners(
    AudioObjectID dev_id,
    uint64_t handle,
    uint32_t is_capture);
#endif

int32_t aspf_ca_ios_route_enable(uint32_t enable);

#endif /* __APPLE__ */

#endif /* ASPF_CA_INTERNAL_H */
