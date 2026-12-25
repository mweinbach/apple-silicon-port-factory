/*
 * Clean-room MIT/Apache-2.0 read-only CoreAudio device enumeration and hotplug
 * property listeners for win32_audio.
 *
 * Privacy contract:
 *   All enumeration helpers issue strictly read-only `AudioObjectGetPropertyData*`
 *   queries on macOS (and return static metadata without touching `AVAudioSession`
 *   on iOS). No input AudioUnit is ever created, initialized, or started during
 *   enumeration, preserving zero TCC microphone permission prompts.
 */

#include "ca_internal.h"

#ifdef __APPLE__

#include <stdlib.h>
#include <string.h>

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

static uint32_t aspf_ca_hal_nominal_rate(AudioObjectID dev_id, AudioObjectPropertyScope scope) {
    uint32_t sr = 48000u;
    Float64 nominal_sr = 0.0;
    UInt32 prop_size = (UInt32)sizeof(nominal_sr);
    AudioObjectPropertyAddress sr_addr = {
        kAudioDevicePropertyNominalSampleRate,
        scope,
        kAudioObjectPropertyElementMain
    };
    if (AudioObjectGetPropertyData(dev_id, &sr_addr, 0u, NULL, &prop_size, &nominal_sr) == noErr
        && nominal_sr >= (Float64)ASPF_CA_MIN_SAMPLE_RATE
        && nominal_sr <= (Float64)ASPF_CA_MAX_SAMPLE_RATE) {
        sr = (uint32_t)nominal_sr;
    }
    return sr;
}

AudioObjectID aspf_ca_hal_default_device(AudioObjectPropertySelector sel) {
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

    AudioObjectPropertyScope primary_scope = (is_out != 0u)
        ? kAudioObjectPropertyScopeOutput
        : kAudioObjectPropertyScopeInput;
    uint32_t sr = aspf_ca_hal_nominal_rate(dev_id, primary_scope);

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

int32_t aspf_ca_device_input_info(
    uint32_t device_id,
    uint32_t *out_sample_rate,
    uint32_t *out_channels) {
    AudioObjectID dev_id = (device_id != 0u)
        ? (AudioObjectID)device_id
        : aspf_ca_hal_default_device(kAudioHardwarePropertyDefaultInputDevice);
    if (dev_id == kAudioObjectUnknown) {
        return ASPF_CA_ERR_NOT_FOUND;
    }
    uint32_t in_ch = aspf_ca_hal_channel_count(dev_id, kAudioObjectPropertyScopeInput);
    if (in_ch == 0u) {
        return ASPF_CA_ERR_NOT_FOUND;
    }
    uint32_t sr = aspf_ca_hal_nominal_rate(dev_id, kAudioObjectPropertyScopeInput);
    if (out_sample_rate != NULL) { *out_sample_rate = sr; }
    if (out_channels != NULL) { *out_channels = in_ch; }
    return ASPF_CA_OK;
}

void aspf_ca_install_stream_listeners(
    aspf_ca_stream_t *s,
    AudioObjectID dev_id,
    uint64_t handle,
    uint32_t is_capture) {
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
        (is_capture != 0u) ? kAudioObjectPropertyScopeInput : kAudioObjectPropertyScopeOutput,
        kAudioObjectPropertyElementMain
    };
    void *ctx = (void *)(uintptr_t)handle;
    (void)AudioObjectAddPropertyListener(dev_id, &alive_addr, aspf_ca_stream_prop_listener, ctx);
    (void)AudioObjectAddPropertyListener(dev_id, &ov_addr, aspf_ca_stream_prop_listener, ctx);
    s->au_device_id = (uint32_t)dev_id;
    s->listeners_installed = 1u;
}

void aspf_ca_remove_stream_listeners(
    AudioObjectID dev_id,
    uint64_t handle,
    uint32_t is_capture) {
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
        (is_capture != 0u) ? kAudioObjectPropertyScopeInput : kAudioObjectPropertyScopeOutput,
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
        sr = aspf_ca_hal_nominal_rate(dev_id, kAudioObjectPropertyScopeOutput);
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
    return aspf_ca_ios_route_enable(enable);
}

uint32_t aspf_ca_device_count(void) {
    return 2u;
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
    if (index == 0u) {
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
    if (index == 1u) {
        if (out_id != NULL) { *out_id = 2u; }
        aspf_ca_copy_cstr(uid_buf, uid_cap, "ios-default-input");
        aspf_ca_copy_cstr(name_buf, name_cap, "Default Input");
        if (out_is_output != NULL) { *out_is_output = 0u; }
        if (out_is_input != NULL) { *out_is_input = 1u; }
        if (out_is_default != NULL) { *out_is_default = 1u; }
        if (out_sample_rate != NULL) { *out_sample_rate = 48000u; }
        if (out_channels != NULL) { *out_channels = 1u; }
        return ASPF_CA_OK;
    }
    return ASPF_CA_ERR_OUT_OF_RANGE;
}

int32_t aspf_ca_device_input_info(
    uint32_t device_id,
    uint32_t *out_sample_rate,
    uint32_t *out_channels) {
    if (device_id != 0u && device_id != 2u) {
        return ASPF_CA_ERR_NOT_FOUND;
    }
    if (out_sample_rate != NULL) { *out_sample_rate = 48000u; }
    if (out_channels != NULL) { *out_channels = 1u; }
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

#else /* !__APPLE__ */

int32_t aspf_ca_default_device_info(
    uint32_t *out_sample_rate,
    uint32_t *out_channels,
    uint8_t *name_buf,
    uint32_t name_cap) {
    (void)out_sample_rate;
    (void)out_channels;
    aspf_ca_copy_cstr(name_buf, name_cap, "");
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

int32_t aspf_ca_device_input_info(
    uint32_t device_id,
    uint32_t *out_sample_rate,
    uint32_t *out_channels) {
    (void)device_id; (void)out_sample_rate; (void)out_channels;
    return ASPF_CA_ERR_UNSUPPORTED;
}

int32_t aspf_ca_hotplug_enable(uint32_t enable) {
    (void)enable;
    return ASPF_CA_ERR_UNSUPPORTED;
}

#endif /* __APPLE__ */
