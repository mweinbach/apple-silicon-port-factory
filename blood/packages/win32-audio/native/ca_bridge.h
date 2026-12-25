/*
 * Clean-room MIT/Apache-2.0 thin C11 CoreAudio and Mach RT bridge for win32_audio.
 *
 * Real-time safety contract:
 *   The CoreAudio AURenderCallback performs zero Blood re-entry, zero mutex or
 *   lock acquisition, zero heap allocation/free, zero Objective-C messaging, and
 *   zero syscalls. Audio frames cross from producer to callback through a
 *   power-of-two single-producer/single-consumer (SPSC) float32 ring buffer with
 *   cache-line-separated C11 _Atomic uint64_t read/write indices
 *   (acquire/release), and optional event-driven wakeup atomically sets
 *   `EVENT_SIGNALED_BIT` (clearing `EVENT_AUTO_PULSE_BIT`, preserving upper
 *   `WAITERS` and `PULSE_GEN` bits) in a caller-owned, 4-byte-aligned
 *   `_Atomic uint32_t` slot matching `win32_rt_base.Event`.
 *
 *   Stream handles are opaque 64-bit generational IDs `(gen << 32) | idx`
 *   (`gen != 0`) backed by a mutex-protected, refcounted slot table. Raw integer
 *   pointers are never cast to or from stream handles, and retired slots whose
 *   32-bit generation reaches UINT32_MAX are never recycled.
 */

#ifndef ASPF_CA_BRIDGE_H
#define ASPF_CA_BRIDGE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#if defined(__cplusplus)
#include <atomic>
#define ASPF_CA_ATOMIC(T) std::atomic<T>
#define ASPF_CA_ALIGNAS(N) alignas(N)
extern "C" {
#else
#include <stdatomic.h>
#define ASPF_CA_ATOMIC(T) _Atomic T
#define ASPF_CA_ALIGNAS(N) _Alignas(N)
#endif

/* Status / error codes returned by aspf_ca_* functions (0 = success). */
#define ASPF_CA_OK                  0
#define ASPF_CA_ERR_UNSUPPORTED    (-1)
#define ASPF_CA_ERR_INVALID_ARG    (-2)
#define ASPF_CA_ERR_INVALID_HANDLE (-3)
#define ASPF_CA_ERR_INVALID_STATE  (-4)
#define ASPF_CA_ERR_NOT_STOPPED    (-5)
#define ASPF_CA_ERR_NOT_STARTED    (-6)
#define ASPF_CA_ERR_OVERFLOW       (-7)
#define ASPF_CA_ERR_OOM            (-8)
#define ASPF_CA_ERR_NOT_HEADLESS   (-9)
#define ASPF_CA_ERR_TABLE_FULL     (-10)
#define ASPF_CA_ERR_MUTEX_INIT     (-11)
#define ASPF_CA_ERR_AUDIO_UNIT     (-12)
#define ASPF_CA_ERR_NOT_FOUND      (-13)
#define ASPF_CA_ERR_OUT_OF_RANGE   (-14)

/* Hotplug / device lifecycle event kinds returned by aspf_ca_poll_event. */
#define ASPF_CA_EVENT_NONE                   0u
#define ASPF_CA_EVENT_DEVICES_CHANGED        1u
#define ASPF_CA_EVENT_DEFAULT_OUTPUT_CHANGED 2u
#define ASPF_CA_EVENT_DEFAULT_INPUT_CHANGED  3u
#define ASPF_CA_EVENT_DEVICE_DIED            4u
#define ASPF_CA_EVENT_OVERLOAD               5u

#define ASPF_CA_MAX_DEVICES        128u

/* Validated stream bounds. */
#define ASPF_CA_MIN_SAMPLE_RATE    1000u
#define ASPF_CA_MAX_SAMPLE_RATE    768000u
#define ASPF_CA_MIN_CHANNELS       1u
#define ASPF_CA_MAX_CHANNELS       32u
#define ASPF_CA_MAX_RING_FRAMES    (1u << 24)
#define ASPF_CA_MAX_RING_BYTES     (256u * 1024u * 1024u)

/*
 * Lock-free SPSC interleaved float32 ring buffer (power-of-two frame capacity).
 * Monotonic write_pos and read_pos live on separate 128-byte cache lines to
 * eliminate false sharing between the producer thread and the RT audio thread.
 */
typedef struct aspf_ca_ring {
    float *buf;
    uint32_t cap_frames;
    uint32_t mask;
    uint32_t channels;
    ASPF_CA_ALIGNAS(128) ASPF_CA_ATOMIC(uint64_t) write_pos;
    ASPF_CA_ALIGNAS(128) ASPF_CA_ATOMIC(uint64_t) read_pos;
} aspf_ca_ring_t;

/* Pure-C lock-free SPSC ring helpers (safe to invoke without locks in SPSC mode). */
uint32_t aspf_ca_ring_padding(const aspf_ca_ring_t *ring);
uint32_t aspf_ca_ring_available(const aspf_ca_ring_t *ring);
uint32_t aspf_ca_ring_write(aspf_ca_ring_t *ring, const float *interleaved, uint32_t frames);
uint32_t aspf_ca_ring_write_silence(aspf_ca_ring_t *ring, uint32_t frames);
uint32_t aspf_ca_ring_read(aspf_ca_ring_t *ring, float *out_interleaved, uint32_t frames);

/* Query default output device metadata (falls back to 48000 Hz, 2 ch, "Default Output"). */
int32_t aspf_ca_default_device_info(
    uint32_t *out_sample_rate,
    uint32_t *out_channels,
    uint8_t *name_buf,
    uint32_t name_cap);

/* Read-only multi-device enumeration (never opens capture hardware / zero TCC mic prompt). */
uint32_t aspf_ca_device_count(void);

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
    uint32_t *out_channels);

/* Query input-scope (sample_rate, channels) for a specific device_id (0 = default input).
 * Strictly read-only HAL query on macOS; never opens capture hardware (zero TCC mic prompt). */
int32_t aspf_ca_device_input_info(
    uint32_t device_id,
    uint32_t *out_sample_rate,
    uint32_t *out_channels);

/* Enable or disable global CoreAudio hotplug property listeners (idempotent). */
int32_t aspf_ca_hotplug_enable(uint32_t enable);

/* Poll next event from the lock-free notification ring (1 = popped, 0 = empty). */
int32_t aspf_ca_poll_event(
    uint32_t *out_kind,
    uint32_t *out_device_id,
    uint64_t *out_stream_handle);

/* Total events dropped due to lock-free ring overflow. */
uint64_t aspf_ca_event_dropped_count(void);

/* Deterministic test helper pushing a synthetic event into the lock-free ring. */
void aspf_ca_inject_event_for_test(
    uint32_t kind,
    uint32_t device_id,
    uint64_t stream_handle);

/* iOS AVAudioSession activation stub / host callback hook. */
typedef int32_t (*aspf_ca_session_hook_fn)(bool active);
void aspf_ca_set_session_hook(aspf_ca_session_hook_fn hook);
int32_t aspf_ca_set_session_active(bool active);
bool aspf_ca_is_session_active(void);

/* Stream lifecycle and control (returns 0 handle on failure and writes *out_err). */
uint64_t aspf_ca_stream_create(
    uint32_t sample_rate,
    uint32_t channels,
    uint32_t capacity_frames,
    uint32_t headless,
    int32_t *out_err);

/* Alias for aspf_ca_stream_create (default output device). */
uint64_t aspf_ca_stream_open(
    uint32_t sample_rate,
    uint32_t channels,
    uint32_t capacity_frames,
    uint32_t headless,
    int32_t *out_err);

/* Open a stream bound to a specific CoreAudio device_id (0 = default output). */
uint64_t aspf_ca_stream_open_device(
    uint32_t device_id,
    uint32_t sample_rate,
    uint32_t channels,
    uint32_t capacity_frames,
    uint32_t headless,
    int32_t *out_err);

/* Open a capture stream on the default input device (AUHAL on macOS, RemoteIO on iOS).
 * When headless != 0, allocates only the lock-free SPSC ring (zero TCC mic prompt). */
uint64_t aspf_ca_stream_open_capture(
    uint32_t sample_rate,
    uint32_t channels,
    uint32_t capacity_frames,
    uint32_t headless,
    int32_t *out_err);

/* Open a capture stream bound to a specific CoreAudio device_id (0 = default input).
 * When headless != 0, allocates only the lock-free SPSC ring (zero TCC mic prompt). */
uint64_t aspf_ca_stream_open_capture_device(
    uint32_t device_id,
    uint32_t sample_rate,
    uint32_t channels,
    uint32_t capacity_frames,
    uint32_t headless,
    int32_t *out_err);

/* Drain up to `frames` interleaved float32 frames from a capture stream's lock-free SPSC ring.
 * Writes the actual frame count read to *out_read and zero-fills any trailing underflow frames. */
int32_t aspf_ca_stream_read_f32(
    uint64_t handle,
    float *out_interleaved,
    uint32_t frames,
    uint32_t *out_read);

/* Deterministic push for started headless capture streams (exercises the RT push/overflow/event path). */
int32_t aspf_ca_stream_push_capture_headless_f32(
    uint64_t handle,
    const float *interleaved,
    uint32_t frames,
    uint32_t *out_written);

/* Snapshot cumulative captured and ring-overflow-dropped frame counts for a capture stream. */
int32_t aspf_ca_stream_get_capture_stats(
    uint64_t handle,
    uint64_t *out_frames_captured,
    uint64_t *out_frames_dropped);

int32_t aspf_ca_stream_set_event_slot(uint64_t handle, uint64_t slot_va);
int32_t aspf_ca_stream_start(uint64_t handle);
int32_t aspf_ca_stream_stop(uint64_t handle);
int32_t aspf_ca_stream_reset(uint64_t handle);

int32_t aspf_ca_stream_get_capacity(uint64_t handle, uint32_t *out_capacity);
int32_t aspf_ca_stream_get_padding(uint64_t handle, uint32_t *out_padding);
int32_t aspf_ca_stream_get_position(
    uint64_t handle,
    uint64_t *out_frames_played,
    uint64_t *out_underruns);

int32_t aspf_ca_stream_write_f32(
    uint64_t handle,
    const float *interleaved,
    uint32_t frames,
    uint32_t *out_written);

int32_t aspf_ca_stream_write_silence(uint64_t handle, uint32_t frames);

/* Deterministic pull for headless streams (applies volume/mute/underrun + signals event). */
int32_t aspf_ca_stream_pull_headless_f32(
    uint64_t handle,
    float *out_interleaved,
    uint32_t frames,
    uint32_t *out_read);

/* Volume clamped to [0.0, 1.0]; NaN rejected with ASPF_CA_ERR_INVALID_ARG. */
int32_t aspf_ca_stream_set_volume(uint64_t handle, float vol, uint32_t muted);
int32_t aspf_ca_stream_get_volume(uint64_t handle, float *out_vol, uint32_t *out_muted);
int32_t aspf_ca_stream_set_channel_volume(uint64_t handle, uint32_t channel, float vol);
int32_t aspf_ca_stream_get_channel_volume(uint64_t handle, uint32_t channel, float *out_vol);

void aspf_ca_stream_destroy(uint64_t handle);

/* Best-effort Mach THREAD_TIME_CONSTRAINT_POLICY helpers for avrt.dll. */
int32_t aspf_ca_set_thread_realtime(
    uint64_t period_ns,
    uint64_t computation_ns,
    uint64_t constraint_ns);
int32_t aspf_ca_revert_thread_standard(void);

#if defined(__cplusplus)
}
#endif

#endif /* ASPF_CA_BRIDGE_H */
