/*
 * Clean-room MIT/Apache-2.0 Apple GameController, CoreHaptics, and macOS
 * IOHIDManager bridge for `win32_input`.
 *
 * ARC rule: compiled with `-fobjc-arc` (without `-fobjc-arc-exceptions`).
 * Every `__strong` Objective-C local inside any function containing `@try` is
 * hoisted and initialized to `nil` above `@try`, with zero `return` statements
 * inside `@try` or `@catch`. Zero `dispatch_sync` calls anywhere.
 */

#include "input_macos_internal.h"

#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#if defined(__APPLE__)
#include <TargetConditionals.h>
#endif

#if defined(__APPLE__)

#if !__has_feature(objc_arc)
#error "input_macos.m must be compiled with -fobjc-arc"
#endif

#include <CoreFoundation/CoreFoundation.h>
#import <CoreHaptics/CoreHaptics.h>
#import <Foundation/Foundation.h>
#import <GameController/GameController.h>
#include <pthread.h>

#if TARGET_OS_OSX
#include <IOKit/IOKitLib.h>
#include <IOKit/hid/IOHIDDevice.h>
#include <IOKit/hid/IOHIDKeys.h>
#include <IOKit/hid/IOHIDManager.h>
#endif

#define ASPF_IN_SONY_VID          0x054Cu
#define ASPF_IN_MAX_REPORT_SLOTS  16u

/* ------------------------------------------------------------------------- */
/* UTF-8 & axis conversion helpers                                           */
/* ------------------------------------------------------------------------- */

static uint32_t aspf_in_copy_nsstring(NSString *str, uint8_t *dst, uint32_t cap) {
    if (dst == NULL || cap == 0u) {
        return 0u;
    }
    dst[0] = 0u;
    if (str == nil || [str length] == 0u) {
        return 0u;
    }
    NSUInteger used = 0u;
    (void)[str getBytes:dst
              maxLength:(NSUInteger)(cap - 1u)
             usedLength:&used
               encoding:NSUTF8StringEncoding
                options:0
                  range:NSMakeRange(0u, [str length])
         remainingRange:NULL];
    dst[used] = 0u;
    return (uint32_t)used;
}

#if TARGET_OS_OSX
static uint32_t aspf_in_copy_cstr(const char *src, uint8_t *dst, uint32_t cap) {
    if (dst == NULL || cap == 0u) {
        return 0u;
    }
    if (src == NULL) {
        dst[0] = 0u;
        return 0u;
    }
    size_t n = strlen(src);
    if (n >= (size_t)cap) {
        n = (size_t)(cap - 1u);
    }
    if (n > 0u) {
        memcpy(dst, src, n);
    }
    dst[n] = 0u;
    return (uint32_t)n;
}
#endif

static uint8_t aspf_in_float_to_u8(float v) {
    if (!isfinite(v) || v <= 0.0f) {
        return 0u;
    }
    if (v >= 1.0f) {
        return 255u;
    }
    float scaled = roundf(v * 255.0f);
    if (scaled >= 255.0f) {
        return 255u;
    }
    return (uint8_t)scaled;
}

static int16_t aspf_in_float_to_i16(float v) {
    if (!isfinite(v)) {
        return 0;
    }
    if (v <= -1.0f) {
        return -32768;
    }
    if (v >= 1.0f) {
        return 32767;
    }
    float scaled = roundf(v * 32767.0f);
    if (scaled < -32768.0f) {
        return -32768;
    }
    if (scaled > 32767.0f) {
        return 32767;
    }
    return (int16_t)scaled;
}

/* ------------------------------------------------------------------------- */
/* GameController & CoreHaptics state                                        */
/* ------------------------------------------------------------------------- */

typedef struct AspfInHapticChannel {
    void    *engine_cf;
    void    *player_cf;
    uint16_t last_level;
    uint8_t  playing;
} AspfInHapticChannel;

typedef struct AspfInPadSlot {
    void               *controller_cf; /* CFBridgingRetain(GCController *) */
    AspfInHapticChannel left;
    AspfInHapticChannel right;
} AspfInPadSlot;

static pthread_mutex_t g_in_mu = PTHREAD_MUTEX_INITIALIZER;
static uint32_t        g_in_started = 0u;
static AspfInPadSlot   g_pad_slots[ASPF_IN_MAX_GAMEPADS];
static void           *g_obs_connect_cf = NULL;
static void           *g_obs_disconnect_cf = NULL;

static void aspf_in_detach_haptic_channel(AspfInHapticChannel *ch, void **out_engine, void **out_player) {
    *out_engine = ch->engine_cf;
    *out_player = ch->player_cf;
    ch->engine_cf = NULL;
    ch->player_cf = NULL;
    ch->last_level = 0u;
    ch->playing = 0u;
}

static void aspf_in_release_haptic_refs(void *engine_cf, void *player_cf) {
    if (engine_cf == NULL && player_cf == NULL) {
        return;
    }
    @autoreleasepool {
        id engineObj = nil;
        id playerObj = nil;
        NSError *err = nil;
        if (player_cf != NULL) {
            playerObj = CFBridgingRelease(player_cf);
        }
        if (engine_cf != NULL) {
            engineObj = CFBridgingRelease(engine_cf);
        }
        @try {
            if (@available(macOS 11.0, iOS 14.0, *)) {
                if (playerObj != nil && [playerObj conformsToProtocol:@protocol(CHHapticPatternPlayer)]) {
                    [(id<CHHapticPatternPlayer>)playerObj stopAtTime:CHHapticTimeImmediate error:&err];
                }
                if (engineObj != nil && [engineObj isKindOfClass:[CHHapticEngine class]]) {
                    [(CHHapticEngine *)engineObj stopWithCompletionHandler:nil];
                }
            }
        } @catch (NSException *ex) {
            (void)ex;
        }
    }
}

static void aspf_in_assign_controller_locked(GCController *ctrl) {
    if (ctrl == nil) {
        return;
    }
    void *raw = (__bridge void *)ctrl;
    int32_t free_idx = -1;
    for (uint32_t i = 0u; i < ASPF_IN_MAX_GAMEPADS; ++i) {
        if (g_pad_slots[i].controller_cf == raw) {
            return;
        }
        if (g_pad_slots[i].controller_cf == NULL && free_idx < 0) {
            free_idx = (int32_t)i;
        }
    }
    if (free_idx >= 0) {
        g_pad_slots[free_idx].controller_cf = (void *)CFBridgingRetain(ctrl);
    }
}

static void aspf_in_remove_controller(GCController *ctrl) {
    if (ctrl == nil) {
        return;
    }
    void *raw = (__bridge void *)ctrl;
    void *drop_ctrl = NULL;
    void *le = NULL;
    void *lp = NULL;
    void *re = NULL;
    void *rp = NULL;

    pthread_mutex_lock(&g_in_mu);
    for (uint32_t i = 0u; i < ASPF_IN_MAX_GAMEPADS; ++i) {
        if (g_pad_slots[i].controller_cf == raw) {
            drop_ctrl = g_pad_slots[i].controller_cf;
            g_pad_slots[i].controller_cf = NULL;
            aspf_in_detach_haptic_channel(&g_pad_slots[i].left, &le, &lp);
            aspf_in_detach_haptic_channel(&g_pad_slots[i].right, &re, &rp);
            break;
        }
    }
    pthread_mutex_unlock(&g_in_mu);

    aspf_in_release_haptic_refs(le, lp);
    aspf_in_release_haptic_refs(re, rp);
    if (drop_ctrl != NULL) {
        CFRelease(drop_ctrl);
    }
}

static void aspf_in_refresh_controllers(void) {
    void *drop_c[ASPF_IN_MAX_GAMEPADS];
    void *drop_h[ASPF_IN_MAX_GAMEPADS * 4u];
    memset(drop_c, 0, sizeof(drop_c));
    memset(drop_h, 0, sizeof(drop_h));
    @autoreleasepool {
        NSArray<GCController *> *list = nil;
        GCController *ctrl = nil;
        @try {
            list = [GCController controllers];
            pthread_mutex_lock(&g_in_mu);
            if (g_in_started != 0u) {
                NSUInteger n = (list != nil) ? [list count] : 0u;
                for (uint32_t s = 0u; s < ASPF_IN_MAX_GAMEPADS; ++s) {
                    void *cur = g_pad_slots[s].controller_cf;
                    if (cur == NULL) { continue; }
                    int alive = 0;
                    for (NSUInteger i = 0u; i < n; ++i) {
                        if ((__bridge void *)[list objectAtIndex:i] == cur) { alive = 1; break; }
                    }
                    if (!alive) {
                        drop_c[s] = cur;
                        g_pad_slots[s].controller_cf = NULL;
                        aspf_in_detach_haptic_channel(&g_pad_slots[s].left, &drop_h[s * 4u], &drop_h[s * 4u + 1u]);
                        aspf_in_detach_haptic_channel(&g_pad_slots[s].right, &drop_h[s * 4u + 2u], &drop_h[s * 4u + 3u]);
                    }
                }
                for (NSUInteger i = 0u; i < n; ++i) {
                    ctrl = [list objectAtIndex:i];
                    if (ctrl != nil) { aspf_in_assign_controller_locked(ctrl); }
                    ctrl = nil;
                }
            }
            pthread_mutex_unlock(&g_in_mu);
        } @catch (NSException *ex) { (void)ex; }
    }
    for (uint32_t s = 0u; s < ASPF_IN_MAX_GAMEPADS; ++s) {
        aspf_in_release_haptic_refs(drop_h[s * 4u], drop_h[s * 4u + 1u]);
        aspf_in_release_haptic_refs(drop_h[s * 4u + 2u], drop_h[s * 4u + 3u]);
        if (drop_c[s] != NULL) { CFRelease(drop_c[s]); }
    }
}

ASPF_IN_INTERNAL void aspf_in_priv_tick_controllers(void) {
    pthread_mutex_lock(&g_in_mu);
    uint32_t started = g_in_started;
    pthread_mutex_unlock(&g_in_mu);
    if (started != 0u) { aspf_in_refresh_controllers(); }
}

static int32_t aspf_in_drive_haptic_locality(uint32_t slot, int is_right, uint16_t level_u16) {
    if (@available(macOS 11.0, iOS 14.0, *)) {
        int32_t rc = ASPF_IN_OK;
        void *ctrl_ref = NULL;
        void *eng_ref = NULL;
        void *ply_ref = NULL;
        uint8_t was_playing = 0u;
        uint16_t prev_level = 0u;

        pthread_mutex_lock(&g_in_mu);
        if (g_in_started == 0u) {
            pthread_mutex_unlock(&g_in_mu);
            return ASPF_IN_ERR_NOT_STARTED;
        }
        if (g_pad_slots[slot].controller_cf == NULL) {
            pthread_mutex_unlock(&g_in_mu);
            return ASPF_IN_ERR_NOT_FOUND;
        }
        AspfInHapticChannel *ch = is_right ? &g_pad_slots[slot].right : &g_pad_slots[slot].left;
        prev_level = ch->last_level;
        was_playing = ch->playing;
        if (prev_level == level_u16 && ((level_u16 == 0u) == (was_playing == 0u))) {
            pthread_mutex_unlock(&g_in_mu);
            return ASPF_IN_OK;
        }
        ctrl_ref = (void *)CFRetain(g_pad_slots[slot].controller_cf);
        if (ch->engine_cf != NULL) {
            eng_ref = (void *)CFRetain(ch->engine_cf);
        }
        if (ch->player_cf != NULL) {
            ply_ref = (void *)CFRetain(ch->player_cf);
        }
        pthread_mutex_unlock(&g_in_mu);

        @autoreleasepool {
            GCController *ctrl = (GCController *)CFBridgingRelease(ctrl_ref);
            CHHapticEngine *engine = (eng_ref != NULL) ? (CHHapticEngine *)CFBridgingRelease(eng_ref) : nil;
            id<CHHapticAdvancedPatternPlayer> player =
                (ply_ref != NULL) ? (id<CHHapticAdvancedPatternPlayer>)CFBridgingRelease(ply_ref) : nil;
            CHHapticEventParameter *pInt = nil;
            CHHapticEventParameter *pSharp = nil;
            CHHapticEvent *ev = nil;
            CHHapticPattern *pat = nil;
            CHHapticDynamicParameter *dp = nil;
            NSError *err = nil;
            int created_new = 0;
            uint8_t now_playing = was_playing;
            GCHapticsLocality locality = is_right ? GCHapticsLocalityRightHandle : GCHapticsLocalityLeftHandle;
            float intensity = (float)level_u16 / 65535.0f;
            float sharpness = is_right ? 0.75f : 0.25f;

            @try {
                if (ctrl.haptics == nil) {
                    rc = (level_u16 == 0u) ? ASPF_IN_OK : ASPF_IN_ERR_UNSUPPORTED;
                } else if (level_u16 == 0u) {
                    if (player != nil && was_playing != 0u) {
                        (void)[player stopAtTime:CHHapticTimeImmediate error:&err];
                    }
                    now_playing = 0u;
                } else {
                    if (engine == nil) {
                        engine = [ctrl.haptics createEngineWithLocality:locality];
                        if (engine == nil) {
                            engine = [ctrl.haptics createEngineWithLocality:GCHapticsLocalityDefault];
                        }
                        if (engine != nil) {
                            if (![engine startAndReturnError:&err]) {
                                engine = nil;
                                rc = ASPF_IN_ERR_IO;
                            } else {
                                created_new = 1;
                            }
                        } else {
                            rc = ASPF_IN_ERR_UNSUPPORTED;
                        }
                    }
                    if (engine != nil && player == nil) {
                        pInt = [[CHHapticEventParameter alloc]
                            initWithParameterID:CHHapticEventParameterIDHapticIntensity
                                          value:intensity];
                        pSharp = [[CHHapticEventParameter alloc]
                            initWithParameterID:CHHapticEventParameterIDHapticSharpness
                                          value:sharpness];
                        ev = [[CHHapticEvent alloc]
                            initWithEventType:CHHapticEventTypeHapticContinuous
                                   parameters:@[pInt, pSharp]
                                 relativeTime:0.0
                                     duration:60.0];
                        pat = [[CHHapticPattern alloc] initWithEvents:@[ev] parameters:@[] error:&err];
                        if (pat != nil) {
                            player = [engine createAdvancedPlayerWithPattern:pat error:&err];
                            if (player != nil) {
                                player.loopEnabled = YES;
                                created_new = 1;
                            } else {
                                rc = ASPF_IN_ERR_IO;
                            }
                        } else {
                            rc = ASPF_IN_ERR_IO;
                        }
                    }
                    if (engine != nil && player != nil) {
                        if (was_playing == 0u) {
                            err = nil;
                            if (![player startAtTime:CHHapticTimeImmediate error:&err]) {
                                err = nil;
                                if ([engine startAndReturnError:&err]
                                    && [player startAtTime:CHHapticTimeImmediate error:&err]) {
                                    now_playing = 1u;
                                } else {
                                    rc = ASPF_IN_ERR_IO;
                                }
                            } else {
                                now_playing = 1u;
                            }
                        }
                        if (rc == ASPF_IN_OK) {
                            dp = [[CHHapticDynamicParameter alloc]
                                initWithParameterID:CHHapticDynamicParameterIDHapticIntensityControl
                                              value:intensity
                                       relativeTime:0.0];
                            err = nil;
                            (void)[player sendParameters:@[dp] atTime:CHHapticTimeImmediate error:&err];
                        }
                    }
                }
            } @catch (NSException *ex) {
                (void)ex;
                rc = ASPF_IN_ERR_OBJC;
            }

            void *old_eng = NULL;
            void *old_ply = NULL;
            pthread_mutex_lock(&g_in_mu);
            if (g_in_started != 0u && g_pad_slots[slot].controller_cf == (__bridge void *)ctrl) {
                AspfInHapticChannel *dst = is_right ? &g_pad_slots[slot].right : &g_pad_slots[slot].left;
                if (created_new != 0) {
                    if (dst->engine_cf != (__bridge void *)engine) {
                        old_eng = dst->engine_cf;
                        dst->engine_cf = (engine != nil) ? (void *)CFBridgingRetain(engine) : NULL;
                    }
                    if (dst->player_cf != (__bridge void *)player) {
                        old_ply = dst->player_cf;
                        dst->player_cf = (player != nil) ? (void *)CFBridgingRetain(player) : NULL;
                    }
                }
                if (rc == ASPF_IN_OK) {
                    dst->last_level = level_u16;
                    dst->playing = now_playing;
                }
            }
            pthread_mutex_unlock(&g_in_mu);
            aspf_in_release_haptic_refs(old_eng, old_ply);
        }
        return rc;
    } else {
        (void)slot;
        (void)is_right;
        return (level_u16 == 0u) ? ASPF_IN_OK : ASPF_IN_ERR_UNSUPPORTED;
    }
}

/* ------------------------------------------------------------------------- */
/* macOS IOHIDManager (dedicated CFRunLoop pthread)                          */
/* ------------------------------------------------------------------------- */

#if TARGET_OS_OSX

typedef struct AspfInHidReport {
    uint8_t  valid;
    uint8_t  report_id;
    uint16_t len;
    uint8_t  data[ASPF_IN_MAX_REPORT_BYTES];
} AspfInHidReport;

typedef struct AspfInHidSlot {
    uint8_t             active;
    IOHIDDeviceRef      dev; /* retained while active */
    AspfInHidDeviceInfo info;
    AspfInHidReport     reports[ASPF_IN_MAX_REPORT_SLOTS];
    uint32_t            report_count;
    int32_t             last_report_idx;
    uint8_t             cb_buf[ASPF_IN_MAX_REPORT_BYTES];
} AspfInHidSlot;

static pthread_mutex_t g_hid_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t  g_hid_cv = PTHREAD_COND_INITIALIZER;
static pthread_t       g_hid_thread;
static uint8_t         g_hid_thread_running = 0u;
static uint8_t         g_hid_thread_ready = 0u;
static uint8_t         g_hid_stop_req = 0u;
static CFRunLoopRef    g_hid_runloop = NULL;
static uint64_t        g_hid_next_id = 1ULL;
static AspfInHidSlot   g_hid_slots[ASPF_IN_MAX_HID_DEVICES];

static uint32_t aspf_hid_get_u32_prop(IOHIDDeviceRef dev, CFStringRef key) {
    CFTypeRef val = IOHIDDeviceGetProperty(dev, key);
    if (val == NULL || CFGetTypeID(val) != CFNumberGetTypeID()) {
        return 0u;
    }
    int64_t out = 0;
    if (!CFNumberGetValue((CFNumberRef)val, kCFNumberSInt64Type, &out) || out < 0) {
        return 0u;
    }
    return (out > (int64_t)UINT32_MAX) ? UINT32_MAX : (uint32_t)out;
}

static uint32_t aspf_hid_get_str_prop(IOHIDDeviceRef dev, CFStringRef key, uint8_t *dst, uint32_t cap) {
    if (dst == NULL || cap == 0u) {
        return 0u;
    }
    dst[0] = 0u;
    CFTypeRef val = IOHIDDeviceGetProperty(dev, key);
    if (val == NULL || CFGetTypeID(val) != CFStringGetTypeID()) {
        return 0u;
    }
    CFStringRef s = (CFStringRef)val;
    CFIndex len = CFStringGetLength(s);
    if (len <= 0) {
        return 0u;
    }
    CFIndex used = 0;
    (void)CFStringGetBytes(s, CFRangeMake(0, len), kCFStringEncodingUTF8, 0, false,
                           dst, (CFIndex)(cap - 1u), &used);
    dst[used] = 0u;
    return (uint32_t)used;
}

static void aspf_hid_sanitize_id(const uint8_t *src, uint32_t len, char *dst, size_t cap) {
    size_t w = 0u;
    for (uint32_t i = 0u; i < len && w + 1u < cap; ++i) {
        uint8_t c = src[i];
        if ((c >= '0' && c <= '9') || (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z') || c == '-' || c == '_') {
            dst[w++] = (char)((c >= 'A' && c <= 'Z') ? (c + 32u) : c);
        } else {
            dst[w++] = '_';
        }
    }
    dst[w] = '\0';
}

static uint64_t aspf_hid_fnv1a(uint64_t seed, const void *data, size_t len) {
    const uint8_t *p = (const uint8_t *)data;
    uint64_t h = seed;
    for (size_t i = 0u; i < len; ++i) {
        h ^= (uint64_t)p[i];
        h *= 1099511628211ULL;
    }
    return h;
}

static void aspf_hid_input_cb(void *context, IOReturn result, void *sender,
                              IOHIDReportType type, uint32_t report_id,
                              uint8_t *report, CFIndex report_len) {
    (void)sender;
    if (result != kIOReturnSuccess || type != kIOHIDReportTypeInput || context == NULL) {
        return;
    }
    if (report_len < 0 || (report_len > 0 && report == NULL)) {
        return;
    }
    AspfInHidSlot *slot = (AspfInHidSlot *)context;
    uint8_t rid = (uint8_t)(report_id & 0xFFu);

    uint8_t framed[ASPF_IN_MAX_REPORT_BYTES];
    uint32_t out_n = 0u;
    int need_prefix = (rid == 0u) || (report_len == 0) || (report[0] != rid);
    if (need_prefix) {
        framed[0] = rid;
        size_t copy_n = (size_t)report_len;
        if (copy_n > (size_t)(ASPF_IN_MAX_REPORT_BYTES - 1u)) {
            copy_n = (size_t)(ASPF_IN_MAX_REPORT_BYTES - 1u);
        }
        if (copy_n > 0u) {
            memcpy(&framed[1], report, copy_n);
        }
        out_n = (uint32_t)(copy_n + 1u);
    } else {
        size_t copy_n = (size_t)report_len;
        if (copy_n > (size_t)ASPF_IN_MAX_REPORT_BYTES) {
            copy_n = (size_t)ASPF_IN_MAX_REPORT_BYTES;
        }
        memcpy(framed, report, copy_n);
        out_n = (uint32_t)copy_n;
    }

    pthread_mutex_lock(&g_hid_mu);
    if (slot->active != 0u) {
        int32_t found = -1;
        for (uint32_t i = 0u; i < slot->report_count; ++i) {
            if (slot->reports[i].valid != 0u && slot->reports[i].report_id == rid) {
                found = (int32_t)i;
                break;
            }
        }
        if (found < 0) {
            if (slot->report_count < ASPF_IN_MAX_REPORT_SLOTS) {
                found = (int32_t)slot->report_count;
                slot->report_count += 1u;
            } else {
                found = 0;
            }
        }
        slot->reports[found].valid = 1u;
        slot->reports[found].report_id = rid;
        slot->reports[found].len = (uint16_t)out_n;
        memcpy(slot->reports[found].data, framed, (size_t)out_n);
        slot->last_report_idx = found;
    }
    pthread_mutex_unlock(&g_hid_mu);
}

static void aspf_hid_match_cb(void *context, IOReturn result, void *sender, IOHIDDeviceRef dev) {
    (void)context;
    (void)sender;
    if (result != kIOReturnSuccess || dev == NULL) {
        return;
    }

    AspfInHidDeviceInfo info;
    memset(&info, 0, sizeof(info));
    info.vendor_id = (uint16_t)(aspf_hid_get_u32_prop(dev, CFSTR(kIOHIDVendorIDKey)) & 0xFFFFu);
    info.product_id = (uint16_t)(aspf_hid_get_u32_prop(dev, CFSTR(kIOHIDProductIDKey)) & 0xFFFFu);
    info.version_number = (uint16_t)(aspf_hid_get_u32_prop(dev, CFSTR(kIOHIDVersionNumberKey)) & 0xFFFFu);
    info.usage_page = (uint16_t)(aspf_hid_get_u32_prop(dev, CFSTR(kIOHIDPrimaryUsagePageKey)) & 0xFFFFu);
    info.usage = (uint16_t)(aspf_hid_get_u32_prop(dev, CFSTR(kIOHIDPrimaryUsageKey)) & 0xFFFFu);
    uint32_t in_len = aspf_hid_get_u32_prop(dev, CFSTR(kIOHIDMaxInputReportSizeKey));
    uint32_t out_len = aspf_hid_get_u32_prop(dev, CFSTR(kIOHIDMaxOutputReportSizeKey));
    uint32_t feat_len = aspf_hid_get_u32_prop(dev, CFSTR(kIOHIDMaxFeatureReportSizeKey));
    info.input_report_len = (in_len > 0xFFFFu) ? 0xFFFFu : (uint16_t)in_len;
    info.output_report_len = (out_len > 0xFFFFu) ? 0xFFFFu : (uint16_t)out_len;
    info.feature_report_len = (feat_len > 0xFFFFu) ? 0xFFFFu : (uint16_t)feat_len;
    info.serial_len = aspf_hid_get_str_prop(dev, CFSTR(kIOHIDSerialNumberKey),
                                            info.serial_utf8, ASPF_IN_STR_CAP);
    info.product_len = aspf_hid_get_str_prop(dev, CFSTR(kIOHIDProductKey),
                                             info.product_utf8, ASPF_IN_STR_CAP);
    info.manufacturer_len = aspf_hid_get_str_prop(dev, CFSTR(kIOHIDManufacturerKey),
                                                  info.manufacturer_utf8, ASPF_IN_STR_CAP);

    uint32_t loc_id = aspf_hid_get_u32_prop(dev, CFSTR(kIOHIDLocationIDKey));
    uint64_t reg_id = 0ULL;
    io_service_t svc = IOHIDDeviceGetService(dev);
    if (svc != IO_OBJECT_NULL) {
        (void)IORegistryEntryGetRegistryEntryID(svc, &reg_id);
    }

    char inst[96];
    if (info.serial_len > 0u) {
        aspf_hid_sanitize_id(info.serial_utf8, info.serial_len, inst, sizeof(inst));
    } else if (loc_id != 0u) {
        (void)snprintf(inst, sizeof(inst), "loc_%08x", loc_id);
    } else {
        (void)snprintf(inst, sizeof(inst), "reg_%016llx", (unsigned long long)reg_id);
    }
    if (inst[0] == '\0') {
        (void)snprintf(inst, sizeof(inst), "0");
    }

    char path_buf[ASPF_IN_PATH_CAP];
    (void)snprintf(path_buf, sizeof(path_buf),
                   "\\\\?\\hid#vid_%04x&pid_%04x#%s#{4d1e55b2-f16f-11cf-88cb-001111000030}",
                   (unsigned)info.vendor_id, (unsigned)info.product_id, inst);
    info.path_len = aspf_in_copy_cstr(path_buf, info.path_utf8, ASPF_IN_PATH_CAP);

    uint64_t h1 = aspf_hid_fnv1a(14695981039346656037ULL, &info.vendor_id, sizeof(info.vendor_id));
    h1 = aspf_hid_fnv1a(h1, &info.product_id, sizeof(info.product_id));
    h1 = aspf_hid_fnv1a(h1, inst, strlen(inst));
    uint64_t h2 = aspf_hid_fnv1a(0x9E3779B97F4A7C15ULL, &loc_id, sizeof(loc_id));
    h2 = aspf_hid_fnv1a(h2, &reg_id, sizeof(reg_id));
    h2 = aspf_hid_fnv1a(h2, inst, strlen(inst));
    char cid_buf[ASPF_IN_CONTAINER_CAP];
    (void)snprintf(cid_buf, sizeof(cid_buf),
                   "{%08X-%04X-%04X-%04X-%012llX}",
                   (unsigned)((h1 >> 32) & 0xFFFFFFFFu),
                   (unsigned)((h1 >> 16) & 0xFFFFu),
                   (unsigned)(((h1 & 0x0FFFu) | 0x4000u)),
                   (unsigned)(((h2 >> 48) & 0x3FFFu) | 0x8000u),
                   (unsigned long long)(h2 & 0x0000FFFFFFFFFFFFULL));
    info.container_id_len = aspf_in_copy_cstr(cid_buf, info.container_id_utf8, ASPF_IN_CONTAINER_CAP);

    AspfInHidSlot *chosen = NULL;
    pthread_mutex_lock(&g_hid_mu);
    for (uint32_t i = 0u; i < ASPF_IN_MAX_HID_DEVICES; ++i) {
        if (g_hid_slots[i].active != 0u && g_hid_slots[i].dev == dev) {
            pthread_mutex_unlock(&g_hid_mu);
            return;
        }
    }
    for (uint32_t i = 0u; i < ASPF_IN_MAX_HID_DEVICES; ++i) {
        if (g_hid_slots[i].active == 0u) {
            memset(&g_hid_slots[i], 0, sizeof(g_hid_slots[i]));
            info.device_id = g_hid_next_id++;
            g_hid_slots[i].active = 1u;
            g_hid_slots[i].dev = (IOHIDDeviceRef)CFRetain(dev);
            g_hid_slots[i].info = info;
            g_hid_slots[i].last_report_idx = -1;
            chosen = &g_hid_slots[i];
            break;
        }
    }
    pthread_mutex_unlock(&g_hid_mu);

    if (chosen != NULL) {
        IOHIDDeviceRegisterInputReportCallback(dev, chosen->cb_buf,
                                               (CFIndex)sizeof(chosen->cb_buf),
                                               aspf_hid_input_cb, chosen);
    }
}

static void aspf_hid_remove_cb(void *context, IOReturn result, void *sender, IOHIDDeviceRef dev) {
    (void)context;
    (void)result;
    (void)sender;
    if (dev == NULL) {
        return;
    }
    uint8_t dummy = 0u;
    IOHIDDeviceRegisterInputReportCallback(dev, &dummy, 0, NULL, NULL);
    IOHIDDeviceRef drop_dev = NULL;
    pthread_mutex_lock(&g_hid_mu);
    for (uint32_t i = 0u; i < ASPF_IN_MAX_HID_DEVICES; ++i) {
        if (g_hid_slots[i].active != 0u && g_hid_slots[i].dev == dev) {
            drop_dev = g_hid_slots[i].dev;
            memset(&g_hid_slots[i], 0, sizeof(g_hid_slots[i]));
            g_hid_slots[i].last_report_idx = -1;
            break;
        }
    }
    pthread_mutex_unlock(&g_hid_mu);
    if (drop_dev != NULL) {
        CFRelease(drop_dev);
    }
}

static CFDictionaryRef aspf_hid_make_usage_match(uint32_t page, uint32_t usage) {
    CFStringRef keys[2] = { CFSTR(kIOHIDDeviceUsagePageKey), CFSTR(kIOHIDDeviceUsageKey) };
    int32_t p = (int32_t)page;
    int32_t u = (int32_t)usage;
    CFNumberRef vals[2] = {
        CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &p),
        CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &u),
    };
    CFDictionaryRef dict = NULL;
    if (vals[0] != NULL && vals[1] != NULL) {
        dict = CFDictionaryCreate(kCFAllocatorDefault,
                                  (const void **)keys, (const void **)vals, 2,
                                  &kCFTypeDictionaryKeyCallBacks,
                                  &kCFTypeDictionaryValueCallBacks);
    }
    if (vals[0] != NULL) { CFRelease(vals[0]); }
    if (vals[1] != NULL) { CFRelease(vals[1]); }
    return dict;
}

static CFDictionaryRef aspf_hid_make_vid_match(uint32_t vid) {
    CFStringRef key = CFSTR(kIOHIDVendorIDKey);
    int32_t v = (int32_t)vid;
    CFNumberRef val = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &v);
    CFDictionaryRef dict = NULL;
    if (val != NULL) {
        dict = CFDictionaryCreate(kCFAllocatorDefault,
                                  (const void **)&key, (const void **)&val, 1,
                                  &kCFTypeDictionaryKeyCallBacks,
                                  &kCFTypeDictionaryValueCallBacks);
        CFRelease(val);
    }
    return dict;
}

static void *aspf_hid_thread_main(void *arg) {
    (void)arg;
    CFRunLoopRef rl = CFRunLoopGetCurrent();
    IOHIDManagerRef mgr = IOHIDManagerCreate(kCFAllocatorDefault, kIOHIDOptionsTypeNone);
    int opened = 0;

    if (mgr != NULL) {
        CFDictionaryRef matches[4] = {
            aspf_hid_make_usage_match(0x01u, 0x04u), /* Joystick */
            aspf_hid_make_usage_match(0x01u, 0x05u), /* Gamepad */
            aspf_hid_make_usage_match(0x01u, 0x08u), /* Multi-axis */
            aspf_hid_make_vid_match(ASPF_IN_SONY_VID), /* Sony DS4/DualSense */
        };
        CFMutableArrayRef arr = CFArrayCreateMutable(kCFAllocatorDefault, 4, &kCFTypeArrayCallBacks);
        if (arr != NULL) {
            for (int i = 0; i < 4; ++i) {
                if (matches[i] != NULL) {
                    CFArrayAppendValue(arr, matches[i]);
                }
            }
            IOHIDManagerSetDeviceMatchingMultiple(mgr, arr);
            CFRelease(arr);
        }
        for (int i = 0; i < 4; ++i) {
            if (matches[i] != NULL) { CFRelease(matches[i]); }
        }
        IOHIDManagerRegisterDeviceMatchingCallback(mgr, aspf_hid_match_cb, NULL);
        IOHIDManagerRegisterDeviceRemovalCallback(mgr, aspf_hid_remove_cb, NULL);
        IOHIDManagerScheduleWithRunLoop(mgr, rl, kCFRunLoopDefaultMode);
        if (IOHIDManagerOpen(mgr, kIOHIDOptionsTypeNone) == kIOReturnSuccess) {
            opened = 1;
        }
    }

    pthread_mutex_lock(&g_hid_mu);
    g_hid_runloop = (CFRunLoopRef)CFRetain(rl);
    g_hid_thread_ready = 1u;
    uint8_t stop_now = g_hid_stop_req;
    pthread_cond_broadcast(&g_hid_cv);
    pthread_mutex_unlock(&g_hid_mu);

    while (stop_now == 0u) {
        (void)CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.25, true);
        pthread_mutex_lock(&g_hid_mu);
        stop_now = g_hid_stop_req;
        pthread_mutex_unlock(&g_hid_mu);
    }

    if (mgr != NULL) {
        IOHIDManagerRegisterDeviceMatchingCallback(mgr, NULL, NULL);
        IOHIDManagerRegisterDeviceRemovalCallback(mgr, NULL, NULL);
        IOHIDManagerUnscheduleFromRunLoop(mgr, rl, kCFRunLoopDefaultMode);
        if (opened != 0) {
            (void)IOHIDManagerClose(mgr, kIOHIDOptionsTypeNone);
        }
        CFRelease(mgr);
    }

    pthread_mutex_lock(&g_hid_mu);
    for (uint32_t i = 0u; i < ASPF_IN_MAX_HID_DEVICES; ++i) {
        if (g_hid_slots[i].active != 0u && g_hid_slots[i].dev != NULL) {
            IOHIDDeviceRef d = g_hid_slots[i].dev;
            g_hid_slots[i].dev = NULL;
            g_hid_slots[i].active = 0u;
            g_hid_slots[i].last_report_idx = -1;
            pthread_mutex_unlock(&g_hid_mu);
            uint8_t dummy = 0u;
            IOHIDDeviceRegisterInputReportCallback(d, &dummy, 0, NULL, NULL);
            CFRelease(d);
            pthread_mutex_lock(&g_hid_mu);
        }
    }
    if (g_hid_runloop != NULL) {
        CFRelease(g_hid_runloop);
        g_hid_runloop = NULL;
    }
    g_hid_thread_ready = 0u;
    pthread_mutex_unlock(&g_hid_mu);
    return NULL;
}

static int32_t aspf_hid_find_active_locked(uint32_t idx) {
    uint32_t seen = 0u;
    for (uint32_t i = 0u; i < ASPF_IN_MAX_HID_DEVICES; ++i) {
        if (g_hid_slots[i].active != 0u) {
            if (seen == idx) {
                return (int32_t)i;
            }
            seen += 1u;
        }
    }
    return -1;
}

static void aspf_hid_start(void) {
    pthread_mutex_lock(&g_hid_mu);
    if (g_hid_thread_running != 0u) {
        pthread_mutex_unlock(&g_hid_mu);
        return;
    }
    g_hid_stop_req = 0u;
    g_hid_thread_ready = 0u;
    if (pthread_create(&g_hid_thread, NULL, aspf_hid_thread_main, NULL) == 0) {
        g_hid_thread_running = 1u;
        while (g_hid_thread_ready == 0u) {
            pthread_cond_wait(&g_hid_cv, &g_hid_mu);
        }
    }
    pthread_mutex_unlock(&g_hid_mu);
}

static void aspf_hid_stop(void) {
    pthread_t thr;
    int need_join = 0;
    CFRunLoopRef rl = NULL;

    pthread_mutex_lock(&g_hid_mu);
    if (g_hid_thread_running != 0u) {
        g_hid_stop_req = 1u;
        if (g_hid_runloop != NULL) {
            rl = (CFRunLoopRef)CFRetain(g_hid_runloop);
        }
        thr = g_hid_thread;
        g_hid_thread_running = 0u;
        need_join = 1;
    }
    pthread_mutex_unlock(&g_hid_mu);

    if (rl != NULL) {
        CFRunLoopStop(rl);
        CFRelease(rl);
    }
    if (need_join != 0) {
        (void)pthread_join(thr, NULL);
    }
}

#endif /* TARGET_OS_OSX */

/* ------------------------------------------------------------------------- */
/* Public C ABI                                                              */
/* ------------------------------------------------------------------------- */

uint32_t aspf_in_abi_version(void) {
    return ASPF_IN_ABI_VERSION;
}

int32_t aspf_in_start(void) {
    pthread_mutex_lock(&g_in_mu);
    if (g_in_started != 0u) {
        pthread_mutex_unlock(&g_in_mu);
        return ASPF_IN_OK;
    }
    g_in_started = 1u;
    pthread_mutex_unlock(&g_in_mu);

    int32_t rc = ASPF_IN_OK;
    @autoreleasepool {
        NSNotificationCenter *nc = nil;
        id<NSObject> obsConn = nil;
        id<NSObject> obsDisc = nil;
        @try {
#if TARGET_OS_OSX || TARGET_OS_IOS
            if (@available(macOS 11.3, iOS 14.5, *)) {
                GCController.shouldMonitorBackgroundEvents = YES;
            }
#endif
            nc = [NSNotificationCenter defaultCenter];
            obsConn = [nc addObserverForName:GCControllerDidConnectNotification
                                      object:nil
                                       queue:nil
                                  usingBlock:^(NSNotification *note) {
                GCController *c = [note.object isKindOfClass:[GCController class]]
                    ? (GCController *)note.object : nil;
                if (c != nil) {
                    pthread_mutex_lock(&g_in_mu);
                    if (g_in_started != 0u) {
                        aspf_in_assign_controller_locked(c);
                    }
                    pthread_mutex_unlock(&g_in_mu);
                }
            }];
            obsDisc = [nc addObserverForName:GCControllerDidDisconnectNotification
                                      object:nil
                                       queue:nil
                                  usingBlock:^(NSNotification *note) {
                GCController *c = [note.object isKindOfClass:[GCController class]]
                    ? (GCController *)note.object : nil;
                if (c != nil) {
                    aspf_in_remove_controller(c);
                }
            }];
            pthread_mutex_lock(&g_in_mu);
            if (g_in_started != 0u) {
                g_obs_connect_cf = (obsConn != nil) ? (void *)CFBridgingRetain(obsConn) : NULL;
                g_obs_disconnect_cf = (obsDisc != nil) ? (void *)CFBridgingRetain(obsDisc) : NULL;
            } else {
                if (obsConn != nil) { [nc removeObserver:obsConn]; }
                if (obsDisc != nil) { [nc removeObserver:obsDisc]; }
            }
            pthread_mutex_unlock(&g_in_mu);
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_IN_ERR_OBJC;
        }
    }

    if (rc == ASPF_IN_OK) {
        aspf_in_refresh_controllers();
#if TARGET_OS_OSX
        aspf_hid_start();
#endif
    }
    return rc;
}

int32_t aspf_in_stop(void) {
    void *obs_conn = NULL;
    void *obs_disc = NULL;
    void *ctrls[ASPF_IN_MAX_GAMEPADS];
    void *h_eng[ASPF_IN_MAX_GAMEPADS * 2u];
    void *h_ply[ASPF_IN_MAX_GAMEPADS * 2u];
    memset(ctrls, 0, sizeof(ctrls));
    memset(h_eng, 0, sizeof(h_eng));
    memset(h_ply, 0, sizeof(h_ply));

    pthread_mutex_lock(&g_in_mu);
    if (g_in_started == 0u) {
        pthread_mutex_unlock(&g_in_mu);
        return ASPF_IN_OK;
    }
    g_in_started = 0u;
    obs_conn = g_obs_connect_cf;
    obs_disc = g_obs_disconnect_cf;
    g_obs_connect_cf = NULL;
    g_obs_disconnect_cf = NULL;
    for (uint32_t i = 0u; i < ASPF_IN_MAX_GAMEPADS; ++i) {
        ctrls[i] = g_pad_slots[i].controller_cf;
        g_pad_slots[i].controller_cf = NULL;
        aspf_in_detach_haptic_channel(&g_pad_slots[i].left, &h_eng[i * 2u], &h_ply[i * 2u]);
        aspf_in_detach_haptic_channel(&g_pad_slots[i].right, &h_eng[i * 2u + 1u], &h_ply[i * 2u + 1u]);
    }
    pthread_mutex_unlock(&g_in_mu);

#if TARGET_OS_OSX
    aspf_hid_stop();
#endif

    @autoreleasepool {
        NSNotificationCenter *nc = nil;
        id c1 = (obs_conn != NULL) ? CFBridgingRelease(obs_conn) : nil;
        id c2 = (obs_disc != NULL) ? CFBridgingRelease(obs_disc) : nil;
        @try {
            nc = [NSNotificationCenter defaultCenter];
            if (c1 != nil) { [nc removeObserver:c1]; }
            if (c2 != nil) { [nc removeObserver:c2]; }
        } @catch (NSException *ex) {
            (void)ex;
        }
    }

    for (uint32_t i = 0u; i < ASPF_IN_MAX_GAMEPADS * 2u; ++i) {
        aspf_in_release_haptic_refs(h_eng[i], h_ply[i]);
    }
    for (uint32_t i = 0u; i < ASPF_IN_MAX_GAMEPADS; ++i) {
        if (ctrls[i] != NULL) {
            CFRelease(ctrls[i]);
        }
    }
    return ASPF_IN_OK;
}

int32_t aspf_in_gamepad_snapshot(uint32_t slot, AspfInGamepadSnapshot *out) {
    if (out != NULL) {
        memset(out, 0, sizeof(*out));
    }
    if (out == NULL || slot >= ASPF_IN_MAX_GAMEPADS) {
        return ASPF_IN_ERR_INVALID;
    }

    void *ctrl_ref = NULL;
    pthread_mutex_lock(&g_in_mu);
    if (g_in_started == 0u) {
        pthread_mutex_unlock(&g_in_mu);
        if (slot == 0u && aspf_in_priv_apply_virtual_snapshot(out, 0) != 0) {
            return ASPF_IN_OK;
        }
        return ASPF_IN_ERR_NOT_STARTED;
    }
    if (g_pad_slots[slot].controller_cf != NULL) {
        ctrl_ref = (void *)CFRetain(g_pad_slots[slot].controller_cf);
    }
    pthread_mutex_unlock(&g_in_mu);

    if (ctrl_ref == NULL) {
        if (slot == 0u) {
            (void)aspf_in_priv_apply_virtual_snapshot(out, 0);
        }
        return ASPF_IN_OK;
    }

    int32_t rc = ASPF_IN_OK;
    @autoreleasepool {
        GCController *ctrl = (GCController *)CFBridgingRelease(ctrl_ref);
        GCExtendedGamepad *gp = nil;
        NSString *vname = nil;
        @try {
            out->connected = 1u;
            out->is_wireless = 1u;
            out->battery_type = ASPF_IN_BAT_UNKNOWN;
            out->battery_level = ASPF_IN_BAT_LVL_FULL;

            if (@available(macOS 10.15, iOS 13.0, *)) {
                out->is_wireless = ctrl.isAttachedToDevice ? 0u : 1u;
            }
            if (@available(macOS 11.0, iOS 14.0, *)) {
                GCDeviceBattery *bat = ctrl.battery;
                if (bat != nil) {
                    if (bat.batteryState == GCDeviceBatteryStateCharging) {
                        out->battery_type = ASPF_IN_BAT_WIRED;
                    } else if (bat.batteryState == GCDeviceBatteryStateDischarging
                               || bat.batteryState == GCDeviceBatteryStateFull) {
                        out->battery_type = ASPF_IN_BAT_NIMH;
                    }
                    float lvl = bat.batteryLevel;
                    if (lvl < 0.0f) {
                        out->battery_level = ASPF_IN_BAT_LVL_FULL;
                    } else if (lvl <= 0.10f) {
                        out->battery_level = ASPF_IN_BAT_LVL_EMPTY;
                    } else if (lvl <= 0.35f) {
                        out->battery_level = ASPF_IN_BAT_LVL_LOW;
                    } else if (lvl <= 0.70f) {
                        out->battery_level = ASPF_IN_BAT_LVL_MEDIUM;
                    } else {
                        out->battery_level = ASPF_IN_BAT_LVL_FULL;
                    }
                }
            }

            gp = ctrl.extendedGamepad;
            if (gp != nil) {
                uint16_t btns = 0u;
                if (gp.dpad.up.isPressed)    { btns |= ASPF_IN_BTN_DPAD_UP; }
                if (gp.dpad.down.isPressed)  { btns |= ASPF_IN_BTN_DPAD_DOWN; }
                if (gp.dpad.left.isPressed)  { btns |= ASPF_IN_BTN_DPAD_LEFT; }
                if (gp.dpad.right.isPressed) { btns |= ASPF_IN_BTN_DPAD_RIGHT; }
                if (@available(macOS 10.15, iOS 13.0, *)) {
                    if (gp.buttonMenu.isPressed) { btns |= ASPF_IN_BTN_START; }
                    if (gp.buttonOptions != nil && gp.buttonOptions.isPressed) { btns |= ASPF_IN_BTN_BACK; }
                }
                if (gp.leftThumbstickButton != nil && gp.leftThumbstickButton.isPressed) {
                    btns |= ASPF_IN_BTN_LEFT_THUMB;
                }
                if (gp.rightThumbstickButton != nil && gp.rightThumbstickButton.isPressed) {
                    btns |= ASPF_IN_BTN_RIGHT_THUMB;
                }
                if (gp.leftShoulder.isPressed)  { btns |= ASPF_IN_BTN_LEFT_SHOULDER; }
                if (gp.rightShoulder.isPressed) { btns |= ASPF_IN_BTN_RIGHT_SHOULDER; }
                if (@available(macOS 11.0, iOS 14.0, *)) {
                    if (gp.buttonHome != nil && gp.buttonHome.isPressed) { btns |= ASPF_IN_BTN_GUIDE; }
                }
                if (gp.buttonA.isPressed) { btns |= ASPF_IN_BTN_A; }
                if (gp.buttonB.isPressed) { btns |= ASPF_IN_BTN_B; }
                if (gp.buttonX.isPressed) { btns |= ASPF_IN_BTN_X; }
                if (gp.buttonY.isPressed) { btns |= ASPF_IN_BTN_Y; }

                out->buttons = btns;
                out->left_trigger = aspf_in_float_to_u8(gp.leftTrigger.value);
                out->right_trigger = aspf_in_float_to_u8(gp.rightTrigger.value);
                out->thumb_lx = aspf_in_float_to_i16(gp.leftThumbstick.xAxis.value);
                out->thumb_ly = aspf_in_float_to_i16(gp.leftThumbstick.yAxis.value);
                out->thumb_rx = aspf_in_float_to_i16(gp.rightThumbstick.xAxis.value);
                out->thumb_ry = aspf_in_float_to_i16(gp.rightThumbstick.yAxis.value);

                if (@available(macOS 11.3, iOS 14.5, *)) {
                    if ([gp isKindOfClass:[GCDualSenseGamepad class]]) {
                        out->is_sony_hid = 1u;
                        out->vendor_id = ASPF_IN_SONY_VID;
                        out->product_id = 0x0CE6u;
                    }
                }
                if (out->is_sony_hid == 0u) {
                    if (@available(macOS 10.15, iOS 13.0, *)) {
                        if ([gp isKindOfClass:[GCDualShockGamepad class]]) {
                            out->is_sony_hid = 1u;
                            out->vendor_id = ASPF_IN_SONY_VID;
                            out->product_id = 0x09CCu;
                        }
                    }
                }
                if (out->vendor_id == 0u) {
                    if (@available(macOS 10.15, iOS 13.0, *)) {
                        if ([gp isKindOfClass:[GCXboxGamepad class]]) {
                            out->vendor_id = 0x045Eu;
                            out->product_id = 0x02EAu;
                        }
                    }
                }
            }

            vname = ctrl.vendorName;
            out->name_len = aspf_in_copy_nsstring(vname, out->name_utf8, ASPF_IN_STR_CAP);
        } @catch (NSException *ex) {
            (void)ex;
            memset(out, 0, sizeof(*out));
            rc = ASPF_IN_ERR_OBJC;
        }
    }
    if (rc == ASPF_IN_OK && slot == 0u) {
        (void)aspf_in_priv_apply_virtual_snapshot(out, out->connected != 0u ? 1 : 0);
    }
    return rc;
}

int32_t aspf_in_gamepad_rumble(uint32_t slot, uint16_t left_u16, uint16_t right_u16) {
    if (slot >= ASPF_IN_MAX_GAMEPADS) {
        return ASPF_IN_ERR_INVALID;
    }
    int32_t rc_l = aspf_in_drive_haptic_locality(slot, 0, left_u16);
    int32_t rc_r = aspf_in_drive_haptic_locality(slot, 1, right_u16);
    if (rc_l != ASPF_IN_OK && rc_r != ASPF_IN_OK) {
        if (slot == 0u && aspf_in_priv_forward_slot0_rumble(left_u16, right_u16) != 0) {
            return ASPF_IN_OK;
        }
        return rc_l;
    }
    if (slot == 0u) {
        aspf_in_priv_on_physical_slot0_rumble();
    }
    return ASPF_IN_OK;
}

#if TARGET_OS_OSX

uint32_t aspf_in_hid_device_count(void) {
    uint32_t count = 0u;
    pthread_mutex_lock(&g_hid_mu);
    for (uint32_t i = 0u; i < ASPF_IN_MAX_HID_DEVICES; ++i) {
        if (g_hid_slots[i].active != 0u) {
            count += 1u;
        }
    }
    pthread_mutex_unlock(&g_hid_mu);
    return count;
}

int32_t aspf_in_hid_device_info(uint32_t idx, AspfInHidDeviceInfo *out_info) {
    if (out_info != NULL) {
        memset(out_info, 0, sizeof(*out_info));
    }
    if (out_info == NULL) {
        return ASPF_IN_ERR_INVALID;
    }
    pthread_mutex_lock(&g_hid_mu);
    int32_t si = aspf_hid_find_active_locked(idx);
    if (si < 0) {
        pthread_mutex_unlock(&g_hid_mu);
        return ASPF_IN_ERR_NOT_FOUND;
    }
    *out_info = g_hid_slots[si].info;
    pthread_mutex_unlock(&g_hid_mu);
    return ASPF_IN_OK;
}

int32_t aspf_in_hid_report_descriptor(uint32_t idx, uint8_t *out_buf,
                                      uint32_t cap, uint32_t *out_len) {
    if (out_len != NULL) {
        *out_len = 0u;
    }
    if (out_len == NULL || (cap > 0u && out_buf == NULL)) {
        return ASPF_IN_ERR_INVALID;
    }
    IOHIDDeviceRef dev = NULL;
    pthread_mutex_lock(&g_hid_mu);
    int32_t si = aspf_hid_find_active_locked(idx);
    if (si >= 0 && g_hid_slots[si].dev != NULL) {
        dev = (IOHIDDeviceRef)CFRetain(g_hid_slots[si].dev);
    }
    pthread_mutex_unlock(&g_hid_mu);
    if (dev == NULL) {
        return ASPF_IN_ERR_NOT_FOUND;
    }
    int32_t rc = ASPF_IN_ERR_NOT_FOUND;
    CFTypeRef prop = IOHIDDeviceGetProperty(dev, CFSTR(kIOHIDReportDescriptorKey));
    if (prop != NULL && CFGetTypeID(prop) == CFDataGetTypeID()) {
        CFDataRef data = (CFDataRef)prop;
        CFIndex n = CFDataGetLength(data);
        if (n > 0 && n <= 16384) {
            *out_len = (uint32_t)n;
            if ((uint32_t)n > cap) {
                rc = ASPF_IN_ERR_TOO_SMALL;
            } else {
                const UInt8 *ptr = CFDataGetBytePtr(data);
                if (ptr != NULL) {
                    memcpy(out_buf, ptr, (size_t)n);
                    rc = ASPF_IN_OK;
                }
            }
        }
    }
    CFRelease(dev);
    return rc;
}

int32_t aspf_in_hid_read_input_report(uint32_t idx, uint8_t report_id,
                                      uint8_t *out_buf, uint32_t cap,
                                      uint32_t *out_len) {
    if (out_len != NULL) {
        *out_len = 0u;
    }
    if (out_len == NULL || (cap > 0u && out_buf == NULL)) {
        return ASPF_IN_ERR_INVALID;
    }
    pthread_mutex_lock(&g_hid_mu);
    int32_t si = aspf_hid_find_active_locked(idx);
    if (si < 0) {
        pthread_mutex_unlock(&g_hid_mu);
        return ASPF_IN_ERR_NOT_FOUND;
    }
    AspfInHidSlot *slot = &g_hid_slots[si];
    int32_t ri = -1;
    if (report_id == 0u) {
        if (slot->last_report_idx >= 0 && slot->reports[slot->last_report_idx].valid != 0u) {
            ri = slot->last_report_idx;
        }
    } else {
        for (uint32_t i = 0u; i < slot->report_count; ++i) {
            if (slot->reports[i].valid != 0u && slot->reports[i].report_id == report_id) {
                ri = (int32_t)i;
                break;
            }
        }
    }
    if (ri < 0) {
        pthread_mutex_unlock(&g_hid_mu);
        return ASPF_IN_ERR_NOT_FOUND;
    }
    uint32_t n = (uint32_t)slot->reports[ri].len;
    *out_len = n;
    if (n > cap) {
        pthread_mutex_unlock(&g_hid_mu);
        return ASPF_IN_ERR_TOO_SMALL;
    }
    if (n > 0u) {
        memcpy(out_buf, slot->reports[ri].data, (size_t)n);
    }
    pthread_mutex_unlock(&g_hid_mu);
    return ASPF_IN_OK;
}

static IOHIDDeviceRef aspf_hid_retain_dev(uint32_t idx) {
    IOHIDDeviceRef dev = NULL;
    pthread_mutex_lock(&g_hid_mu);
    int32_t si = aspf_hid_find_active_locked(idx);
    if (si >= 0 && g_hid_slots[si].dev != NULL) {
        dev = (IOHIDDeviceRef)CFRetain(g_hid_slots[si].dev);
    }
    pthread_mutex_unlock(&g_hid_mu);
    return dev;
}

static int32_t aspf_hid_send_report(uint32_t idx, IOHIDReportType rtype,
                                    const uint8_t *buf, uint32_t len) {
    if (buf == NULL || len == 0u || len > ASPF_IN_MAX_REPORT_BYTES) {
        return ASPF_IN_ERR_INVALID;
    }
    IOHIDDeviceRef dev = aspf_hid_retain_dev(idx);
    if (dev == NULL) {
        return ASPF_IN_ERR_NOT_FOUND;
    }
    uint8_t rid = buf[0];
    const uint8_t *payload = (rid == 0u && len > 1u) ? (buf + 1) : buf;
    CFIndex payload_len = (rid == 0u && len > 1u) ? (CFIndex)(len - 1u) : (CFIndex)len;
    IOReturn ir = IOHIDDeviceSetReport(dev, rtype, (CFIndex)rid, payload, payload_len);
    CFRelease(dev);
    return (ir == kIOReturnSuccess) ? ASPF_IN_OK : ASPF_IN_ERR_IO;
}

int32_t aspf_in_hid_write_output_report(uint32_t idx, const uint8_t *buf, uint32_t len) {
    return aspf_hid_send_report(idx, kIOHIDReportTypeOutput, buf, len);
}

int32_t aspf_in_hid_get_feature_report(uint32_t idx, uint8_t report_id,
                                       uint8_t *out_buf, uint32_t cap,
                                       uint32_t *out_len) {
    if (out_len != NULL) {
        *out_len = 0u;
    }
    if (out_len == NULL || (cap > 0u && out_buf == NULL)) {
        return ASPF_IN_ERR_INVALID;
    }
    IOHIDDeviceRef dev = aspf_hid_retain_dev(idx);
    if (dev == NULL) {
        return ASPF_IN_ERR_NOT_FOUND;
    }
    uint8_t tmp[ASPF_IN_MAX_REPORT_BYTES];
    memset(tmp, 0, sizeof(tmp));
    CFIndex rlen = (CFIndex)sizeof(tmp);
    IOReturn ir = IOHIDDeviceGetReport(dev, kIOHIDReportTypeFeature,
                                       (CFIndex)report_id, tmp, &rlen);
    CFRelease(dev);
    if (ir != kIOReturnSuccess || rlen < 0) {
        return ASPF_IN_ERR_IO;
    }
    int need_prefix = (report_id == 0u) || (rlen == 0) || (tmp[0] != report_id);
    uint32_t total = need_prefix ? (uint32_t)rlen + 1u : (uint32_t)rlen;
    if (total > ASPF_IN_MAX_REPORT_BYTES) {
        total = ASPF_IN_MAX_REPORT_BYTES;
    }
    *out_len = total;
    if (total > cap) {
        return ASPF_IN_ERR_TOO_SMALL;
    }
    if (need_prefix) {
        out_buf[0] = report_id;
        if (total > 1u) {
            memcpy(out_buf + 1, tmp, (size_t)(total - 1u));
        }
    } else if (total > 0u) {
        memcpy(out_buf, tmp, (size_t)total);
    }
    return ASPF_IN_OK;
}

int32_t aspf_in_hid_set_feature_report(uint32_t idx, const uint8_t *buf, uint32_t len) {
    return aspf_hid_send_report(idx, kIOHIDReportTypeFeature, buf, len);
}

#else /* !TARGET_OS_OSX */

uint32_t aspf_in_hid_device_count(void) {
    return 0u;
}

int32_t aspf_in_hid_device_info(uint32_t idx, AspfInHidDeviceInfo *out_info) {
    (void)idx;
    if (out_info != NULL) {
        memset(out_info, 0, sizeof(*out_info));
    }
    return ASPF_IN_ERR_UNSUPPORTED;
}

int32_t aspf_in_hid_report_descriptor(uint32_t idx, uint8_t *out_buf,
                                      uint32_t cap, uint32_t *out_len) {
    (void)idx; (void)out_buf; (void)cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_IN_ERR_UNSUPPORTED;
}

int32_t aspf_in_hid_read_input_report(uint32_t idx, uint8_t report_id,
                                      uint8_t *out_buf, uint32_t cap,
                                      uint32_t *out_len) {
    (void)idx; (void)report_id; (void)out_buf; (void)cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_IN_ERR_UNSUPPORTED;
}

int32_t aspf_in_hid_write_output_report(uint32_t idx, const uint8_t *buf, uint32_t len) {
    (void)idx; (void)buf; (void)len;
    return ASPF_IN_ERR_UNSUPPORTED;
}

int32_t aspf_in_hid_get_feature_report(uint32_t idx, uint8_t report_id,
                                       uint8_t *out_buf, uint32_t cap,
                                       uint32_t *out_len) {
    (void)idx; (void)report_id; (void)out_buf; (void)cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_IN_ERR_UNSUPPORTED;
}

int32_t aspf_in_hid_set_feature_report(uint32_t idx, const uint8_t *buf, uint32_t len) {
    (void)idx; (void)buf; (void)len;
    return ASPF_IN_ERR_UNSUPPORTED;
}

#endif /* TARGET_OS_OSX */

#else /* !__APPLE__ */

ASPF_IN_INTERNAL void aspf_in_priv_tick_controllers(void) {}

uint32_t aspf_in_abi_version(void) { return ASPF_IN_ABI_VERSION; }
int32_t  aspf_in_start(void) { return ASPF_IN_ERR_UNSUPPORTED; }
int32_t  aspf_in_stop(void) { return ASPF_IN_OK; }
int32_t  aspf_in_gamepad_snapshot(uint32_t slot, AspfInGamepadSnapshot *out) {
    (void)slot;
    if (out != NULL) { memset(out, 0, sizeof(*out)); }
    return ASPF_IN_ERR_UNSUPPORTED;
}
int32_t  aspf_in_gamepad_rumble(uint32_t slot, uint16_t left_u16, uint16_t right_u16) {
    (void)slot; (void)left_u16; (void)right_u16;
    return ASPF_IN_ERR_UNSUPPORTED;
}
uint32_t aspf_in_hid_device_count(void) { return 0u; }
int32_t  aspf_in_hid_device_info(uint32_t idx, AspfInHidDeviceInfo *out_info) {
    (void)idx;
    if (out_info != NULL) { memset(out_info, 0, sizeof(*out_info)); }
    return ASPF_IN_ERR_UNSUPPORTED;
}
int32_t  aspf_in_hid_report_descriptor(uint32_t idx, uint8_t *out_buf,
                                       uint32_t cap, uint32_t *out_len) {
    (void)idx; (void)out_buf; (void)cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_IN_ERR_UNSUPPORTED;
}
int32_t  aspf_in_hid_read_input_report(uint32_t idx, uint8_t report_id,
                                       uint8_t *out_buf, uint32_t cap, uint32_t *out_len) {
    (void)idx; (void)report_id; (void)out_buf; (void)cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_IN_ERR_UNSUPPORTED;
}
int32_t  aspf_in_hid_write_output_report(uint32_t idx, const uint8_t *buf, uint32_t len) {
    (void)idx; (void)buf; (void)len;
    return ASPF_IN_ERR_UNSUPPORTED;
}
int32_t  aspf_in_hid_get_feature_report(uint32_t idx, uint8_t report_id,
                                        uint8_t *out_buf, uint32_t cap, uint32_t *out_len) {
    (void)idx; (void)report_id; (void)out_buf; (void)cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_IN_ERR_UNSUPPORTED;
}
int32_t  aspf_in_hid_set_feature_report(uint32_t idx, const uint8_t *buf, uint32_t len) {
    (void)idx; (void)buf; (void)len;
    return ASPF_IN_ERR_UNSUPPORTED;
}

#endif /* __APPLE__ */
