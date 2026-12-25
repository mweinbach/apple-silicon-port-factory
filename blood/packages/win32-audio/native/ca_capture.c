/*
 * Clean-room MIT/Apache-2.0 live RT-safe CoreAudio capture support for win32_audio
 * (`kAudioUnitSubType_HALOutput` on macOS, `kAudioUnitSubType_RemoteIO` on iOS).
 *
 * Real-time safety contract:
 *   `aspf_ca_input_cb` performs zero mutex/lock acquisition, zero heap
 *   allocation/free, zero Objective-C messaging, and zero Blood re-entry.
 *   It pulls interleaved float32 frames via `AudioUnitRender` into a scratch
 *   buffer preallocated when the stream is opened and publishes them into the
 *   stream's cache-line-separated lock-free SPSC ring buffer (`_Atomic uint64_t`
 *   write/read indices, acquire/release), optionally signaling `event_slot_va`
 *   via a wait-free CAS matching `win32_rt_base.Event`.
 *
 *   Only `aspf_ca_stream_open_capture[_device]` with `headless == 0` creates an
 *   input AudioUnit (and only `aspf_ca_stream_start` starts it), so device
 *   enumeration and headless tests never trigger TCC microphone prompts.
 */

#include "ca_internal.h"

#ifdef __APPLE__

#include <stdlib.h>
#include <string.h>

/*
 * Wait-free capture push shared by the CoreAudio input callback and headless
 * capture injection. Zero locks, zero allocations, zero ObjC, zero Blood calls.
 * Preserves strict SPSC ownership: only the producer writes `ring.write_pos`;
 * frames arriving while the ring is full are dropped and counted in `capture_overruns`.
 */
static uint32_t aspf_ca_capture_push_rt(
    aspf_ca_stream_t *s,
    const float *interleaved,
    uint32_t frames,
    int is_silent) {
    if (s == NULL || frames == 0u || (is_silent == 0 && interleaved == NULL)) {
        return 0u;
    }
    if (atomic_load_explicit(&s->active, memory_order_acquire) == 0u) {
        return 0u;
    }
    uint32_t written = (is_silent != 0)
        ? aspf_ca_ring_write_silence(&s->ring, frames)
        : aspf_ca_ring_write(&s->ring, interleaved, frames);
    if (written < frames) {
        atomic_fetch_add_explicit(
            &s->capture_overruns, (uint64_t)(frames - written), memory_order_release);
    }
    if (written > 0u) {
        atomic_fetch_add_explicit(
            &s->frames_captured, (uint64_t)written, memory_order_release);
        uint64_t ev_va = atomic_load_explicit(&s->event_slot_va, memory_order_acquire);
        if (ev_va != 0u && (ev_va & 3u) == 0u) {
            _Atomic uint32_t *slot = (_Atomic uint32_t *)(uintptr_t)ev_va;
            aspf_ca_signal_event_slot(slot);
        }
    }
    return written;
}

static OSStatus aspf_ca_input_cb(
    void *inRefCon,
    AudioUnitRenderActionFlags *ioActionFlags,
    const AudioTimeStamp *inTimeStamp,
    UInt32 inBusNumber,
    UInt32 inNumberFrames,
    AudioBufferList *ioData) {
    (void)ioData;
    aspf_ca_stream_t *s = (aspf_ca_stream_t *)inRefCon;
    if (s == NULL || inNumberFrames == 0u) {
        return noErr;
    }
    if (atomic_load_explicit(&s->active, memory_order_acquire) == 0u) {
        return noErr;
    }
    AudioComponentInstance au = s->au_rt;
    if (au == NULL || s->capture_buf == NULL || inNumberFrames > s->capture_buf_frames) {
        atomic_fetch_add_explicit(
            &s->capture_overruns, (uint64_t)inNumberFrames, memory_order_release);
        return noErr;
    }
    AudioUnitRenderActionFlags local_flags = 0u;
    AudioUnitRenderActionFlags *flags_ptr = (ioActionFlags != NULL) ? ioActionFlags : &local_flags;
    AudioBufferList abl;
    abl.mNumberBuffers = 1u;
    abl.mBuffers[0].mNumberChannels = s->channels;
    abl.mBuffers[0].mDataByteSize = inNumberFrames * s->channels * (UInt32)sizeof(float);
    abl.mBuffers[0].mData = s->capture_buf;
    UInt32 bus = (inBusNumber != 0u) ? inBusNumber : 1u;
    OSStatus st = AudioUnitRender(au, flags_ptr, inTimeStamp, bus, inNumberFrames, &abl);
    if (st != noErr) {
        atomic_fetch_add_explicit(
            &s->capture_overruns, (uint64_t)inNumberFrames, memory_order_release);
        return noErr;
    }
    if ((*flags_ptr & kAudioUnitRenderAction_OutputIsSilence) != 0u) {
        (void)aspf_ca_capture_push_rt(s, NULL, (uint32_t)inNumberFrames, 1);
        return noErr;
    }
    uint32_t bpf = s->channels * (uint32_t)sizeof(float);
    uint32_t rendered = (bpf > 0u) ? (uint32_t)(abl.mBuffers[0].mDataByteSize / bpf) : 0u;
    if (rendered > (uint32_t)inNumberFrames) {
        rendered = (uint32_t)inNumberFrames;
    }
    const float *src = (const float *)abl.mBuffers[0].mData;
    if (src == NULL || rendered == 0u) {
        return noErr;
    }
    (void)aspf_ca_capture_push_rt(s, src, rendered, 0);
    return noErr;
}

static uint32_t aspf_ca_clamp_slice_frames(uint32_t v) {
    if (v < ASPF_CA_CAPTURE_DEFAULT_SLICE_FRAMES) {
        return ASPF_CA_CAPTURE_DEFAULT_SLICE_FRAMES;
    }
    if (v > ASPF_CA_CAPTURE_MAX_SLICE_FRAMES) {
        return ASPF_CA_CAPTURE_MAX_SLICE_FRAMES;
    }
    return v;
}

static AudioComponentInstance aspf_ca_open_capture_audio_unit(
    aspf_ca_stream_t *s,
    uint32_t device_id,
    uint32_t *out_resolved_dev,
    int32_t *out_err) {
    aspf_ca_set_err(out_err, ASPF_CA_ERR_AUDIO_UNIT);
    if (out_resolved_dev != NULL) {
        *out_resolved_dev = 0u;
    }

    AudioComponentDescription desc;
    memset(&desc, 0, sizeof(desc));
    desc.componentType = kAudioUnitType_Output;
#if TARGET_OS_OSX
    desc.componentSubType = kAudioUnitSubType_HALOutput;
#else
    (void)device_id;
    desc.componentSubType = kAudioUnitSubType_RemoteIO;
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

    /* Enable input on bus 1 and disable output on bus 0 before binding CurrentDevice. */
    UInt32 enable_io = 1u;
    UInt32 disable_io = 0u;
    if (AudioUnitSetProperty(
            au, kAudioOutputUnitProperty_EnableIO, kAudioUnitScope_Input, 1u,
            &enable_io, (UInt32)sizeof(enable_io)) != noErr
        || AudioUnitSetProperty(
            au, kAudioOutputUnitProperty_EnableIO, kAudioUnitScope_Output, 0u,
            &disable_io, (UInt32)sizeof(disable_io)) != noErr) {
        (void)AudioComponentInstanceDispose(au);
        return NULL;
    }

#if TARGET_OS_OSX
    AudioDeviceID dev = (device_id != 0u)
        ? (AudioDeviceID)device_id
        : (AudioDeviceID)aspf_ca_hal_default_device(kAudioHardwarePropertyDefaultInputDevice);
    if (dev == kAudioObjectUnknown) {
        (void)AudioComponentInstanceDispose(au);
        aspf_ca_set_err(out_err, ASPF_CA_ERR_NOT_FOUND);
        return NULL;
    }
    if (AudioUnitSetProperty(
            au, kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global, 0u,
            &dev, (UInt32)sizeof(dev)) != noErr) {
        (void)AudioComponentInstanceDispose(au);
        return NULL;
    }
    if (out_resolved_dev != NULL) {
        *out_resolved_dev = (uint32_t)dev;
    }
#endif

    /* Request packed interleaved float32 on bus 1's output (client-facing) scope. */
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
            kAudioUnitScope_Output,
            1u,
            &asbd,
            (UInt32)sizeof(asbd)) != noErr) {
        (void)AudioComponentInstanceDispose(au);
        return NULL;
    }

    UInt32 should_alloc = 0u;
    (void)AudioUnitSetProperty(
        au,
        kAudioUnitProperty_ShouldAllocateBuffer,
        kAudioUnitScope_Output,
        1u,
        &should_alloc,
        (UInt32)sizeof(should_alloc));

    uint32_t slice_frames = ASPF_CA_CAPTURE_DEFAULT_SLICE_FRAMES;
    UInt32 queried = 0u;
    UInt32 qsz = (UInt32)sizeof(queried);
    if (AudioUnitGetProperty(
            au, kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitScope_Global, 0u,
            &queried, &qsz) == noErr
        && queried > slice_frames) {
        slice_frames = (uint32_t)queried;
    }
#if TARGET_OS_OSX
    UInt32 dev_buf = 0u;
    UInt32 dsz = (UInt32)sizeof(dev_buf);
    if (AudioUnitGetProperty(
            au, kAudioDevicePropertyBufferFrameSize, kAudioUnitScope_Global, 0u,
            &dev_buf, &dsz) == noErr
        && dev_buf > slice_frames) {
        slice_frames = (uint32_t)dev_buf;
    }
#endif
    slice_frames = aspf_ca_clamp_slice_frames(slice_frames);
    UInt32 req_max = (UInt32)slice_frames;
    (void)AudioUnitSetProperty(
        au, kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitScope_Global, 0u,
        &req_max, (UInt32)sizeof(req_max));

    uint64_t scratch_samples = (uint64_t)slice_frames * (uint64_t)s->channels;
    uint64_t scratch_bytes = scratch_samples * (uint64_t)sizeof(float);
    if (scratch_bytes > (uint64_t)ASPF_CA_MAX_RING_BYTES || scratch_bytes > (uint64_t)SIZE_MAX) {
        (void)AudioComponentInstanceDispose(au);
        aspf_ca_set_err(out_err, ASPF_CA_ERR_OVERFLOW);
        return NULL;
    }
    s->capture_buf = (float *)calloc((size_t)scratch_samples, sizeof(float));
    if (s->capture_buf == NULL) {
        (void)AudioComponentInstanceDispose(au);
        aspf_ca_set_err(out_err, ASPF_CA_ERR_OOM);
        return NULL;
    }
    s->capture_buf_frames = slice_frames;
    s->au_rt = au;

    AURenderCallbackStruct cb;
    cb.inputProc = aspf_ca_input_cb;
    cb.inputProcRefCon = s;
    if (AudioUnitSetProperty(
            au,
            kAudioOutputUnitProperty_SetInputCallback,
            kAudioUnitScope_Global,
            0u,
            &cb,
            (UInt32)sizeof(cb)) != noErr) {
        s->au_rt = NULL;
        (void)AudioComponentInstanceDispose(au);
        return NULL;
    }
    if (AudioUnitInitialize(au) != noErr) {
        s->au_rt = NULL;
        (void)AudioComponentInstanceDispose(au);
        return NULL;
    }
    aspf_ca_set_err(out_err, ASPF_CA_OK);
    return au;
}

uint64_t aspf_ca_stream_open_capture_device(
    uint32_t device_id,
    uint32_t sample_rate,
    uint32_t channels,
    uint32_t capacity_frames,
    uint32_t headless,
    int32_t *out_err) {
    aspf_ca_stream_t *s = aspf_ca_alloc_stream(
        device_id, sample_rate, channels, capacity_frames, headless, 1u, out_err);
    if (s == NULL) {
        return 0u;
    }

    uint32_t resolved_dev = 0u;
    if (s->headless == 0u) {
        int32_t au_err = ASPF_CA_ERR_AUDIO_UNIT;
        s->au = aspf_ca_open_capture_audio_unit(s, device_id, &resolved_dev, &au_err);
        if (s->au == NULL) {
            aspf_ca_free_stream(s);
            aspf_ca_set_err(out_err, au_err);
            return 0u;
        }
    }

    uint64_t handle = aspf_ca_table_insert(s);
    if (handle == 0u) {
        if (s->au != NULL) {
            (void)AudioUnitUninitialize(s->au);
            (void)AudioComponentInstanceDispose(s->au);
            s->au = NULL;
            s->au_rt = NULL;
        }
        aspf_ca_free_stream(s);
        aspf_ca_set_err(out_err, ASPF_CA_ERR_TABLE_FULL);
        return 0u;
    }
#if TARGET_OS_OSX
    if (s->headless == 0u && resolved_dev != 0u) {
        pthread_mutex_lock(&s->api_mu);
        s->self_handle = handle;
        pthread_mutex_unlock(&s->api_mu);
        aspf_ca_install_stream_listeners(s, (AudioObjectID)resolved_dev, handle, 1u);
    }
#else
    (void)resolved_dev;
#endif
    aspf_ca_set_err(out_err, ASPF_CA_OK);
    return handle;
}

uint64_t aspf_ca_stream_open_capture(
    uint32_t sample_rate,
    uint32_t channels,
    uint32_t capacity_frames,
    uint32_t headless,
    int32_t *out_err) {
    return aspf_ca_stream_open_capture_device(
        0u, sample_rate, channels, capacity_frames, headless, out_err);
}

int32_t aspf_ca_stream_read_f32(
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
    if (s->is_capture == 0u) {
        aspf_ca_release(s);
        return ASPF_CA_ERR_INVALID_STATE;
    }
    uint32_t got = (frames > 0u) ? aspf_ca_ring_read(&s->ring, out_interleaved, frames) : 0u;
    if (out_read != NULL) {
        *out_read = got;
    }
    aspf_ca_release(s);
    return ASPF_CA_OK;
}

int32_t aspf_ca_stream_push_capture_headless_f32(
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
    if (s->is_capture == 0u) {
        aspf_ca_release(s);
        return ASPF_CA_ERR_INVALID_STATE;
    }
    if (s->headless == 0u) {
        aspf_ca_release(s);
        return ASPF_CA_ERR_NOT_HEADLESS;
    }
    if (s->started == 0u) {
        aspf_ca_release(s);
        return ASPF_CA_ERR_NOT_STARTED;
    }
    uint32_t written = (frames > 0u) ? aspf_ca_capture_push_rt(s, interleaved, frames, 0) : 0u;
    if (out_written != NULL) {
        *out_written = written;
    }
    aspf_ca_release(s);
    return ASPF_CA_OK;
}

int32_t aspf_ca_stream_get_capture_stats(
    uint64_t handle,
    uint64_t *out_frames_captured,
    uint64_t *out_frames_dropped) {
    if (out_frames_captured == NULL && out_frames_dropped == NULL) {
        return ASPF_CA_ERR_INVALID_ARG;
    }
    aspf_ca_stream_t *s = aspf_ca_acquire(handle);
    if (s == NULL) {
        return ASPF_CA_ERR_INVALID_HANDLE;
    }
    if (s->is_capture == 0u) {
        aspf_ca_release(s);
        return ASPF_CA_ERR_INVALID_STATE;
    }
    if (out_frames_captured != NULL) {
        *out_frames_captured = atomic_load_explicit(&s->frames_captured, memory_order_acquire);
    }
    if (out_frames_dropped != NULL) {
        *out_frames_dropped = atomic_load_explicit(&s->capture_overruns, memory_order_acquire);
    }
    aspf_ca_release(s);
    return ASPF_CA_OK;
}

#else /* !__APPLE__ */

uint64_t aspf_ca_stream_open_capture_device(
    uint32_t device_id,
    uint32_t sample_rate,
    uint32_t channels,
    uint32_t capacity_frames,
    uint32_t headless,
    int32_t *out_err) {
    (void)device_id; (void)sample_rate; (void)channels;
    (void)capacity_frames; (void)headless;
    aspf_ca_set_err(out_err, ASPF_CA_ERR_UNSUPPORTED);
    return 0u;
}

uint64_t aspf_ca_stream_open_capture(
    uint32_t sample_rate,
    uint32_t channels,
    uint32_t capacity_frames,
    uint32_t headless,
    int32_t *out_err) {
    return aspf_ca_stream_open_capture_device(
        0u, sample_rate, channels, capacity_frames, headless, out_err);
}

int32_t aspf_ca_stream_read_f32(
    uint64_t handle,
    float *out_interleaved,
    uint32_t frames,
    uint32_t *out_read) {
    (void)handle; (void)out_interleaved; (void)frames; (void)out_read;
    return ASPF_CA_ERR_UNSUPPORTED;
}

int32_t aspf_ca_stream_push_capture_headless_f32(
    uint64_t handle,
    const float *interleaved,
    uint32_t frames,
    uint32_t *out_written) {
    (void)handle; (void)interleaved; (void)frames; (void)out_written;
    return ASPF_CA_ERR_UNSUPPORTED;
}

int32_t aspf_ca_stream_get_capture_stats(
    uint64_t handle,
    uint64_t *out_frames_captured,
    uint64_t *out_frames_dropped) {
    (void)handle; (void)out_frames_captured; (void)out_frames_dropped;
    return ASPF_CA_ERR_UNSUPPORTED;
}

#endif /* __APPLE__ */
