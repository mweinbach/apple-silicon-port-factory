/*
 * Clean-room MIT/Apache-2.0 macOS 'uchr' / UCKeyTranslate keyboard layout
 * cache and Apple GameController GCMouse raw-delta input bridge for
 * `win32_window`.
 *
 * Threading:
 *   - Zero `dispatch_sync` calls anywhere.
 *   - TIS (`TISCopyCurrentKeyboardInputSource` /
 *     `TISCopyCurrentKeyboardLayoutInputSource` /
 *     `TISCopyCurrentASCIICapableKeyboardLayoutInputSource`) is strictly called
 *     on the main thread with a live GUI session, copying the `'uchr'` byte
 *     table into a mutex-protected buffer so `UCKeyTranslate` runs safely from
 *     any thread with zero HIToolbox calls.
 *   - `GCMouse` is guarded with `@available(macOS 11.0, iOS 14.0, *)` and
 *     converts `+Y` up deltas into `+Y` down with fractional accumulation.
 *     While `GCMouse` is actively delivering (within 500 ms), `NSEvent` raw
 *     deltas are suppressed in `AUTO` mode to prevent double-counting.
 *
 * ARC rule: compiled with `-fobjc-arc` (without `-fobjc-arc-exceptions`).
 * Every `__strong` Objective-C local inside any function containing `@try` is
 * hoisted and initialized to `nil` above `@try`, with zero `return` inside
 * `@try` or `@catch`.
 */

#include "window_appkit_internal.h"

#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#if defined(__APPLE__)
#include <TargetConditionals.h>
#include <CoreFoundation/CoreFoundation.h>
#import <Foundation/Foundation.h>
#include <pthread.h>

#if !__has_feature(objc_arc)
#error "window_input_ext.m must be compiled with -fobjc-arc"
#endif

#if TARGET_OS_OSX
#include <Carbon/Carbon.h>
#endif

#if TARGET_OS_OSX || TARGET_OS_IOS
#import <GameController/GameController.h>
#endif

#endif /* __APPLE__ */

/* ------------------------------------------------------------------------- */
/* macOS 'uchr' / UCKeyTranslate keyboard layout engine                      */
/* ------------------------------------------------------------------------- */

#define ASPF_WIN_UCHR_MIN_BYTES   40u
#define ASPF_WIN_UCHR_MAX_BYTES   (4u * 1024u * 1024u)
#define ASPF_WIN_UCHR_STACK_BYTES 16384u

#if defined(__APPLE__) && TARGET_OS_OSX

static pthread_mutex_t g_kbd_mu = PTHREAD_MUTEX_INITIALIZER;
static uint8_t        *g_kbd_uchr = NULL;
static uint32_t        g_kbd_uchr_len = 0u;
static uint32_t        g_kbd_type = 40u;
static uint64_t        g_kbd_gen = 0ULL;
static uint32_t        g_kbd_event_dead_state = 0u;
static uint8_t         g_kbd_observer_registered = 0u;
static char            g_kbd_observer_token = 0;

static uint32_t aspf_win_kbd_mods_to_carbon(uint32_t mod_flags) {
    uint32_t cm = 0u;
    int shift = (mod_flags & ASPF_WIN_KBD_MOD_SHIFT) != 0u;
    int ctrl = (mod_flags & ASPF_WIN_KBD_MOD_CTRL) != 0u;
    int alt = (mod_flags & ASPF_WIN_KBD_MOD_ALT) != 0u;
    int caps = (mod_flags & ASPF_WIN_KBD_MOD_CAPS) != 0u;
    int altgr = (mod_flags & ASPF_WIN_KBD_MOD_ALTGR) != 0u;
    int option = (mod_flags & ASPF_WIN_KBD_MOD_OPTION) != 0u;

    /* Windows AltGr (Ctrl+Alt or VK_RMENU) and macOS Option map to optionKey.
     * Omit controlKey alongside AltGr so third-level glyphs resolve cleanly. */
    int use_option = alt || altgr || option;
    int use_ctrl = ctrl && !alt && !altgr;

    if (shift)      { cm |= ((uint32_t)shiftKey >> 8u) & 0xFFu; }
    if (caps)       { cm |= ((uint32_t)alphaLock >> 8u) & 0xFFu; }
    if (use_option) { cm |= ((uint32_t)optionKey >> 8u) & 0xFFu; }
    if (use_ctrl)   { cm |= ((uint32_t)controlKey >> 8u) & 0xFFu; }
    return cm;
}

static int32_t aspf_win_kbd_translate_aligned(const UCKeyboardLayout *layout,
                                              uint32_t kbd_type,
                                              uint16_t mac_keycode,
                                              uint32_t mod_flags,
                                              uint32_t options,
                                              uint32_t *io_dead_state,
                                              uint16_t *out_units,
                                              uint32_t cap,
                                              uint32_t *out_len,
                                              uint32_t *out_status) {
    *out_len = 0u;
    *out_status = ASPF_WIN_KBD_RES_NONE;

    uint32_t carbon_mods = aspf_win_kbd_mods_to_carbon(mod_flags);
    uint32_t local_dead = (io_dead_state != NULL) ? *io_dead_state : 0u;
    UniChar tmp[ASPF_WIN_KBD_MAX_UNITS];
    UniCharCount actual_len = 0u;
    memset(tmp, 0, sizeof(tmp));

    OSStatus st = UCKeyTranslate(layout,
                                 mac_keycode,
                                 (UInt16)kUCKeyActionDown,
                                 carbon_mods,
                                 kbd_type,
                                 0u,
                                 &local_dead,
                                 (UniCharCount)ASPF_WIN_KBD_MAX_UNITS,
                                 &actual_len,
                                 tmp);
    if (st != noErr) {
        *out_status = ASPF_WIN_KBD_RES_UNAVAILABLE;
        return (st == kUCOutputBufferTooSmall) ? ASPF_WIN_ERR_TOO_SMALL : ASPF_WIN_ERR_INVALID;
    }

    int active_dead = (local_dead & 0xFFFFu) != 0u;
    if (io_dead_state != NULL && (options & ASPF_WIN_KBD_FLAG_PRESERVE_STATE) == 0u) {
        *io_dead_state = active_dead ? local_dead : 0u;
    }

    if (actual_len == 0u && active_dead) {
        UInt32 probe_dead = local_dead;
        UniChar dead_tmp[ASPF_WIN_KBD_MAX_UNITS];
        UniCharCount dead_len = 0u;
        memset(dead_tmp, 0, sizeof(dead_tmp));
        (void)UCKeyTranslate(layout,
                             (UInt16)kVK_Space,
                             (UInt16)kUCKeyActionDown,
                             0u,
                             kbd_type,
                             (OptionBits)kUCKeyTranslateNoDeadKeysMask,
                             &probe_dead,
                             (UniCharCount)ASPF_WIN_KBD_MAX_UNITS,
                             &dead_len,
                             dead_tmp);
        if (dead_len > (UniCharCount)ASPF_WIN_KBD_MAX_UNITS) {
            dead_len = (UniCharCount)ASPF_WIN_KBD_MAX_UNITS;
        }
        *out_status = ASPF_WIN_KBD_RES_DEAD_KEY;
        *out_len = (uint32_t)dead_len;
        if (dead_len > (UniCharCount)cap) {
            if (cap > 0u && out_units != NULL) {
                memcpy(out_units, dead_tmp, (size_t)cap * sizeof(uint16_t));
            }
            return ASPF_WIN_ERR_TOO_SMALL;
        }
        if (dead_len > 0u && out_units != NULL) {
            memcpy(out_units, dead_tmp, (size_t)dead_len * sizeof(uint16_t));
        }
        return ASPF_WIN_OK;
    }

    if (actual_len == 0u) {
        *out_status = ASPF_WIN_KBD_RES_NONE;
        return ASPF_WIN_OK;
    }

    if (actual_len > (UniCharCount)ASPF_WIN_KBD_MAX_UNITS) {
        actual_len = (UniCharCount)ASPF_WIN_KBD_MAX_UNITS;
    }
    *out_status = ASPF_WIN_KBD_RES_CHARS;
    *out_len = (uint32_t)actual_len;
    if (actual_len > (UniCharCount)cap) {
        if (cap > 0u && out_units != NULL) {
            memcpy(out_units, tmp, (size_t)cap * sizeof(uint16_t));
        }
        return ASPF_WIN_ERR_TOO_SMALL;
    }
    if (out_units != NULL) {
        memcpy(out_units, tmp, (size_t)actual_len * sizeof(uint16_t));
    }
    return ASPF_WIN_OK;
}

static void aspf_win_kbd_source_changed_cb(CFNotificationCenterRef center,
                                           void *observer,
                                           CFNotificationName name,
                                           const void *object,
                                           CFDictionaryRef user_info) {
    (void)center;
    (void)observer;
    (void)name;
    (void)object;
    (void)user_info;
    if (pthread_main_np() && aspf_win_has_gui_session()) {
        (void)aspf_win_kbd_refresh_layout();
    }
}

static int aspf_win_kbd_copy_uchr_from_source(TISInputSourceRef src,
                                              uint8_t **out_bytes,
                                              uint32_t *out_len) {
    if (src == NULL) {
        return 0;
    }
    CFTypeRef prop = TISGetInputSourceProperty(src, kTISPropertyUnicodeKeyLayoutData);
    if (prop == NULL || CFGetTypeID(prop) != CFDataGetTypeID()) {
        return 0;
    }
    CFDataRef data = (CFDataRef)prop;
    CFIndex len = CFDataGetLength(data);
    const UInt8 *ptr = CFDataGetBytePtr(data);
    if (ptr == NULL || len < (CFIndex)ASPF_WIN_UCHR_MIN_BYTES || len > (CFIndex)ASPF_WIN_UCHR_MAX_BYTES) {
        return 0;
    }
    uint8_t *copy = (uint8_t *)malloc((size_t)len);
    if (copy == NULL) {
        return -1;
    }
    memcpy(copy, ptr, (size_t)len);
    *out_bytes = copy;
    *out_len = (uint32_t)len;
    return 1;
}

int32_t aspf_win_kbd_refresh_layout(void) {
    if (!pthread_main_np()) {
        return ASPF_WIN_ERR_NOT_MAIN_THREAD;
    }
    if (!aspf_win_has_gui_session()) {
        return ASPF_WIN_ERR_NO_GUI;
    }
    uint8_t *bytes = NULL;
    uint32_t len = 0u;
    int found = 0;

    TISInputSourceRef src = TISCopyCurrentKeyboardInputSource();
    if (src != NULL) {
        found = aspf_win_kbd_copy_uchr_from_source(src, &bytes, &len);
        CFRelease(src);
    }
    if (found == 0) {
        src = TISCopyCurrentKeyboardLayoutInputSource();
        if (src != NULL) {
            found = aspf_win_kbd_copy_uchr_from_source(src, &bytes, &len);
            CFRelease(src);
        }
    }
    if (found == 0) {
        src = TISCopyCurrentASCIICapableKeyboardLayoutInputSource();
        if (src != NULL) {
            found = aspf_win_kbd_copy_uchr_from_source(src, &bytes, &len);
            CFRelease(src);
        }
    }
    if (found < 0) {
        return ASPF_WIN_ERR_OOM;
    }
    if (found == 0 || bytes == NULL) {
        return ASPF_WIN_ERR_NOT_FOUND;
    }

    uint32_t ktype = (uint32_t)LMGetKbdType();
    uint8_t *old = NULL;
    pthread_mutex_lock(&g_kbd_mu);
    int same = (g_kbd_gen != 0ULL && g_kbd_uchr != NULL
                && g_kbd_uchr_len == len && g_kbd_type == ktype
                && memcmp(g_kbd_uchr, bytes, (size_t)len) == 0);
    if (same) {
        old = bytes;
    } else {
        old = g_kbd_uchr;
        g_kbd_uchr = bytes;
        g_kbd_uchr_len = len;
        g_kbd_type = ktype;
        g_kbd_gen += 1ULL;
        g_kbd_event_dead_state = 0u;
    }
    pthread_mutex_unlock(&g_kbd_mu);
    if (old != NULL) {
        free(old);
    }
    return ASPF_WIN_OK;
}

uint64_t aspf_win_kbd_layout_generation(void) {
    pthread_mutex_lock(&g_kbd_mu);
    uint64_t gen = g_kbd_gen;
    pthread_mutex_unlock(&g_kbd_mu);
    return gen;
}

ASPF_WIN_INTERNAL void aspf_win_priv_kbd_init_main(void) {
    if (!pthread_main_np() || !aspf_win_has_gui_session()) {
        return;
    }
    int need_obs = 0;
    int need_load = 0;
    pthread_mutex_lock(&g_kbd_mu);
    if (g_kbd_observer_registered == 0u) {
        g_kbd_observer_registered = 1u;
        need_obs = 1;
    }
    if (g_kbd_gen == 0ULL) {
        need_load = 1;
    }
    pthread_mutex_unlock(&g_kbd_mu);

    if (need_obs) {
        CFNotificationCenterRef center = CFNotificationCenterGetDistributedCenter();
        if (center != NULL) {
            CFNotificationCenterAddObserver(center,
                                            &g_kbd_observer_token,
                                            aspf_win_kbd_source_changed_cb,
                                            kTISNotifySelectedKeyboardInputSourceChanged,
                                            NULL,
                                            CFNotificationSuspensionBehaviorDeliverImmediately);
        }
    }
    if (need_load) {
        (void)aspf_win_kbd_refresh_layout();
    }
}

ASPF_WIN_INTERNAL void aspf_win_priv_kbd_reset_event_dead_state(void) {
    pthread_mutex_lock(&g_kbd_mu);
    g_kbd_event_dead_state = 0u;
    pthread_mutex_unlock(&g_kbd_mu);
}

int32_t aspf_win_key_to_unicode_with_uchr(const uint8_t *uchr, uint32_t uchr_len,
                                          uint32_t kbd_type, uint16_t mac_keycode,
                                          uint32_t mod_flags, uint32_t options,
                                          uint32_t *io_dead_state,
                                          uint16_t *out_units, uint32_t cap,
                                          uint32_t *out_len, uint32_t *out_status) {
    if (out_len != NULL)    { *out_len = 0u; }
    if (out_status != NULL) { *out_status = ASPF_WIN_KBD_RES_UNAVAILABLE; }
    if (out_len == NULL || out_status == NULL || (cap > 0u && out_units == NULL)) {
        return ASPF_WIN_ERR_INVALID;
    }
    if (uchr == NULL || uchr_len < ASPF_WIN_UCHR_MIN_BYTES || uchr_len > ASPF_WIN_UCHR_MAX_BYTES) {
        return ASPF_WIN_ERR_INVALID;
    }
    if (mac_keycode >= 128u) {
        *out_status = ASPF_WIN_KBD_RES_NONE;
        return ASPF_WIN_OK;
    }
    /* Copy into an aligned buffer when the caller passed unaligned guest/slice bytes. */
    if (((uintptr_t)uchr & 3u) == 0u) {
        return aspf_win_kbd_translate_aligned((const UCKeyboardLayout *)(const void *)uchr,
                                              kbd_type, mac_keycode, mod_flags, options,
                                              io_dead_state, out_units, cap, out_len, out_status);
    }
    _Alignas(8) uint8_t stack_buf[ASPF_WIN_UCHR_STACK_BYTES];
    uint8_t *heap_buf = NULL;
    uint8_t *aligned = stack_buf;
    if (uchr_len > ASPF_WIN_UCHR_STACK_BYTES) {
        heap_buf = (uint8_t *)malloc((size_t)uchr_len);
        if (heap_buf == NULL) {
            return ASPF_WIN_ERR_OOM;
        }
        aligned = heap_buf;
    }
    memcpy(aligned, uchr, (size_t)uchr_len);
    int32_t rc = aspf_win_kbd_translate_aligned((const UCKeyboardLayout *)(const void *)aligned,
                                                kbd_type, mac_keycode, mod_flags, options,
                                                io_dead_state, out_units, cap, out_len, out_status);
    if (heap_buf != NULL) {
        free(heap_buf);
    }
    return rc;
}

int32_t aspf_win_key_to_unicode(uint16_t mac_keycode, uint32_t mod_flags,
                                uint32_t options, uint32_t *io_dead_state,
                                uint16_t *out_units, uint32_t cap,
                                uint32_t *out_len, uint32_t *out_status) {
    if (out_len != NULL)    { *out_len = 0u; }
    if (out_status != NULL) { *out_status = ASPF_WIN_KBD_RES_UNAVAILABLE; }
    if (out_len == NULL || out_status == NULL || (cap > 0u && out_units == NULL)) {
        return ASPF_WIN_ERR_INVALID;
    }
    if (aspf_win_kbd_layout_generation() == 0ULL && pthread_main_np() && aspf_win_has_gui_session()) {
        aspf_win_priv_kbd_init_main();
    }
    pthread_mutex_lock(&g_kbd_mu);
    int32_t rc = ASPF_WIN_OK;
    if (g_kbd_uchr == NULL || g_kbd_uchr_len < ASPF_WIN_UCHR_MIN_BYTES) {
        *out_status = ASPF_WIN_KBD_RES_UNAVAILABLE;
    } else if (mac_keycode >= 128u) {
        *out_status = ASPF_WIN_KBD_RES_NONE;
    } else {
        rc = aspf_win_kbd_translate_aligned((const UCKeyboardLayout *)(const void *)g_kbd_uchr,
                                            g_kbd_type, mac_keycode, mod_flags, options,
                                            io_dead_state, out_units, cap, out_len, out_status);
    }
    pthread_mutex_unlock(&g_kbd_mu);
    return rc;
}

ASPF_WIN_INTERNAL int32_t aspf_win_priv_kbd_translate_event(uint16_t mac_keycode, uint32_t mod_flags,
                                                            uint16_t *out_units, uint32_t cap,
                                                            uint32_t *out_len, uint32_t *out_status) {
    *out_len = 0u;
    *out_status = ASPF_WIN_KBD_RES_UNAVAILABLE;
    if (aspf_win_kbd_layout_generation() == 0ULL) {
        aspf_win_priv_kbd_init_main();
    }
    pthread_mutex_lock(&g_kbd_mu);
    int32_t rc = ASPF_WIN_OK;
    if (g_kbd_uchr == NULL || g_kbd_uchr_len < ASPF_WIN_UCHR_MIN_BYTES) {
        *out_status = ASPF_WIN_KBD_RES_UNAVAILABLE;
    } else if (mac_keycode >= 128u) {
        *out_status = ASPF_WIN_KBD_RES_NONE;
    } else {
        rc = aspf_win_kbd_translate_aligned((const UCKeyboardLayout *)(const void *)g_kbd_uchr,
                                            g_kbd_type, mac_keycode, mod_flags, 0u,
                                            &g_kbd_event_dead_state, out_units, cap, out_len, out_status);
    }
    pthread_mutex_unlock(&g_kbd_mu);
    return rc;
}

#else /* !TARGET_OS_OSX */

ASPF_WIN_INTERNAL void aspf_win_priv_kbd_init_main(void) {}
ASPF_WIN_INTERNAL void aspf_win_priv_kbd_reset_event_dead_state(void) {}
ASPF_WIN_INTERNAL int32_t aspf_win_priv_kbd_translate_event(uint16_t kc, uint32_t mods,
                                                            uint16_t *out_u, uint32_t cap,
                                                            uint32_t *out_len, uint32_t *out_status) {
    (void)kc; (void)mods; (void)out_u; (void)cap;
    if (out_len != NULL)    { *out_len = 0u; }
    if (out_status != NULL) { *out_status = ASPF_WIN_KBD_RES_UNAVAILABLE; }
    return ASPF_WIN_ERR_UNSUPPORTED;
}

int32_t  aspf_win_kbd_refresh_layout(void) { return ASPF_WIN_ERR_UNSUPPORTED; }
uint64_t aspf_win_kbd_layout_generation(void) { return 0ULL; }
int32_t  aspf_win_key_to_unicode(uint16_t kc, uint32_t mods, uint32_t opts, uint32_t *dead,
                                 uint16_t *out_u, uint32_t cap, uint32_t *out_len, uint32_t *out_status) {
    (void)kc; (void)mods; (void)opts; (void)dead; (void)out_u; (void)cap;
    if (out_len != NULL)    { *out_len = 0u; }
    if (out_status != NULL) { *out_status = ASPF_WIN_KBD_RES_UNAVAILABLE; }
    return ASPF_WIN_ERR_UNSUPPORTED;
}
int32_t  aspf_win_key_to_unicode_with_uchr(const uint8_t *u, uint32_t ul, uint32_t kt,
                                           uint16_t kc, uint32_t mods, uint32_t opts, uint32_t *dead,
                                           uint16_t *out_u, uint32_t cap, uint32_t *out_len, uint32_t *out_status) {
    (void)u; (void)ul; (void)kt; (void)kc; (void)mods; (void)opts; (void)dead; (void)out_u; (void)cap;
    if (out_len != NULL)    { *out_len = 0u; }
    if (out_status != NULL) { *out_status = ASPF_WIN_KBD_RES_UNAVAILABLE; }
    return ASPF_WIN_ERR_UNSUPPORTED;
}

#endif /* TARGET_OS_OSX */

/* ------------------------------------------------------------------------- */
/* GCMouse raw delta input (macOS 11.0+ / iOS 14.0+)                         */
/* ------------------------------------------------------------------------- */

#define ASPF_WIN_MAX_GCMICE 16u

#if defined(__APPLE__) && (TARGET_OS_OSX || TARGET_OS_IOS)

static pthread_mutex_t g_gc_mu = PTHREAD_MUTEX_INITIALIZER;
static uint32_t        g_gc_mode = ASPF_WIN_RAW_MOUSE_AUTO;
static uint8_t         g_gc_started = 0u;
static uint8_t         g_gc_explicit = 0u;
static uint32_t        g_gc_attached_count = 0u;
static void           *g_gc_mice_cf[ASPF_WIN_MAX_GCMICE];
static void           *g_gc_obs_conn_cf = NULL;
static void           *g_gc_obs_disc_cf = NULL;
static double          g_gc_acc_x = 0.0;
static double          g_gc_acc_y = 0.0;
static uint64_t        g_gc_last_delta_ns = 0ULL;
static uint64_t        g_gc_focused_handle = 0ULL;
static uint64_t        g_gc_locked_handle = 0ULL;

static void aspf_win_gc_handle_delta(float delta_x, float delta_y) {
    if (!isfinite(delta_x) || !isfinite(delta_y)) {
        return;
    }
    uint64_t now = aspf_win_priv_now_ns();
    int emit = 0;
    int32_t ix = 0;
    int32_t iy = 0;
    uint64_t target = 0ULL;

    pthread_mutex_lock(&g_gc_mu);
    if (g_gc_started != 0u && g_gc_mode != ASPF_WIN_RAW_MOUSE_NSEVENT) {
        if (delta_x != 0.0f || delta_y != 0.0f) {
            g_gc_last_delta_ns = (now != 0ULL) ? now : 1ULL;
        }
        /* GameController reports +Y up; Win32 raw mouse input is +Y down. */
        g_gc_acc_x += (double)delta_x;
        g_gc_acc_y += -(double)delta_y;
        double tx = trunc(g_gc_acc_x);
        double ty = trunc(g_gc_acc_y);
        g_gc_acc_x -= tx;
        g_gc_acc_y -= ty;
        ix = aspf_win_priv_clamp_i32(tx);
        iy = aspf_win_priv_clamp_i32(ty);
        if (ix != 0 || iy != 0) {
            target = (g_gc_locked_handle != 0ULL) ? g_gc_locked_handle : g_gc_focused_handle;
            emit = 1;
        }
    }
    pthread_mutex_unlock(&g_gc_mu);

    if (emit) {
        aspf_win_priv_emit(target, ASPF_WIN_EV_MOUSE_RAW_DELTA, ASPF_WIN_EV_FLAG_RAW_GCMOUSE,
                           (int64_t)ix, (int64_t)iy);
    }
}

static void aspf_win_gc_attach_mouse(id mouse_obj) {
    if (@available(macOS 11.0, iOS 14.0, *)) {
        if (mouse_obj == nil || ![mouse_obj isKindOfClass:[GCMouse class]]) {
            return;
        }
        GCMouse *mouse = (GCMouse *)mouse_obj;
        void *raw = (__bridge void *)mouse;
        int inserted = 0;

        pthread_mutex_lock(&g_gc_mu);
        if (g_gc_started != 0u) {
            int32_t free_idx = -1;
            int exists = 0;
            for (uint32_t i = 0u; i < ASPF_WIN_MAX_GCMICE; ++i) {
                if (g_gc_mice_cf[i] == raw) {
                    exists = 1;
                    break;
                }
                if (g_gc_mice_cf[i] == NULL && free_idx < 0) {
                    free_idx = (int32_t)i;
                }
            }
            if (!exists && free_idx >= 0) {
                g_gc_mice_cf[free_idx] = (void *)CFBridgingRetain(mouse);
                g_gc_attached_count += 1u;
                inserted = 1;
            }
        }
        pthread_mutex_unlock(&g_gc_mu);

        if (inserted) {
            GCMouseInput *input = nil;
            @try {
                input = mouse.mouseInput;
                if (input != nil) {
                    input.mouseMovedHandler = ^(GCMouseInput *mi, float dx, float dy) {
                        (void)mi;
                        aspf_win_gc_handle_delta(dx, dy);
                    };
                }
            } @catch (NSException *ex) {
                (void)ex;
            }
        }
    } else {
        (void)mouse_obj;
    }
}

static void aspf_win_gc_detach_ref(void *mouse_cf) {
    if (mouse_cf == NULL) {
        return;
    }
    @autoreleasepool {
        id obj = CFBridgingRelease(mouse_cf);
        @try {
            if (@available(macOS 11.0, iOS 14.0, *)) {
                if (obj != nil && [obj isKindOfClass:[GCMouse class]] && [(GCMouse *)obj mouseInput] != nil) {
                    [[(GCMouse *)obj mouseInput] setMouseMovedHandler:nil];
                }
            }
        } @catch (NSException *ex) {
            (void)ex;
        }
    }
}

static void aspf_win_gc_remove_mouse(id mouse_obj) {
    if (mouse_obj == nil) {
        return;
    }
    void *raw = (__bridge void *)mouse_obj;
    void *drop = NULL;

    pthread_mutex_lock(&g_gc_mu);
    for (uint32_t i = 0u; i < ASPF_WIN_MAX_GCMICE; ++i) {
        if (g_gc_mice_cf[i] == raw) {
            drop = g_gc_mice_cf[i];
            g_gc_mice_cf[i] = NULL;
            if (g_gc_attached_count > 0u) {
                g_gc_attached_count -= 1u;
            }
            if (g_gc_attached_count == 0u) {
                g_gc_last_delta_ns = 0ULL;
                g_gc_acc_x = 0.0;
                g_gc_acc_y = 0.0;
            }
            break;
        }
    }
    pthread_mutex_unlock(&g_gc_mu);

    aspf_win_gc_detach_ref(drop);
}

static int32_t aspf_win_gc_start_impl(int is_explicit) {
    if (@available(macOS 11.0, iOS 14.0, *)) {
        pthread_mutex_lock(&g_gc_mu);
        if (is_explicit) {
            g_gc_explicit = 1u;
        }
        if (g_gc_started != 0u) {
            pthread_mutex_unlock(&g_gc_mu);
            return ASPF_WIN_OK;
        }
        if (!is_explicit && g_gc_mode == ASPF_WIN_RAW_MOUSE_NSEVENT) {
            pthread_mutex_unlock(&g_gc_mu);
            return ASPF_WIN_OK;
        }
        g_gc_started = 1u;
        pthread_mutex_unlock(&g_gc_mu);

        int32_t rc = ASPF_WIN_OK;
        @autoreleasepool {
            NSNotificationCenter *nc = nil;
            id<NSObject> obsConn = nil;
            id<NSObject> obsDisc = nil;
            NSArray<GCMouse *> *mice = nil;
            GCMouse *m = nil;
            @try {
                nc = [NSNotificationCenter defaultCenter];
                obsConn = [nc addObserverForName:GCMouseDidConnectNotification
                                          object:nil
                                           queue:nil
                                      usingBlock:^(NSNotification *note) {
                    aspf_win_gc_attach_mouse(note.object);
                }];
                obsDisc = [nc addObserverForName:GCMouseDidDisconnectNotification
                                          object:nil
                                           queue:nil
                                      usingBlock:^(NSNotification *note) {
                    aspf_win_gc_remove_mouse(note.object);
                }];
                pthread_mutex_lock(&g_gc_mu);
                if (g_gc_started != 0u) {
                    g_gc_obs_conn_cf = (obsConn != nil) ? (void *)CFBridgingRetain(obsConn) : NULL;
                    g_gc_obs_disc_cf = (obsDisc != nil) ? (void *)CFBridgingRetain(obsDisc) : NULL;
                } else {
                    if (obsConn != nil) { [nc removeObserver:obsConn]; }
                    if (obsDisc != nil) { [nc removeObserver:obsDisc]; }
                }
                pthread_mutex_unlock(&g_gc_mu);

                mice = [GCMouse mice];
                if (mice != nil) {
                    NSUInteger n = [mice count];
                    for (NSUInteger i = 0u; i < n; ++i) {
                        m = [mice objectAtIndex:i];
                        aspf_win_gc_attach_mouse(m);
                        m = nil;
                    }
                }
            } @catch (NSException *ex) {
                (void)ex;
                rc = ASPF_WIN_ERR_OBJC;
            }
        }
        return rc;
    } else {
        (void)is_explicit;
        return ASPF_WIN_ERR_UNSUPPORTED;
    }
}

int32_t aspf_win_gcmouse_start(void) {
    return aspf_win_gc_start_impl(1);
}

int32_t aspf_win_gcmouse_stop(void) {
    void *obs_conn = NULL;
    void *obs_disc = NULL;
    void *mice[ASPF_WIN_MAX_GCMICE];
    memset(mice, 0, sizeof(mice));

    pthread_mutex_lock(&g_gc_mu);
    g_gc_explicit = 0u;
    if (g_gc_started == 0u) {
        g_gc_last_delta_ns = 0ULL;
        g_gc_acc_x = 0.0;
        g_gc_acc_y = 0.0;
        pthread_mutex_unlock(&g_gc_mu);
        return ASPF_WIN_OK;
    }
    g_gc_started = 0u;
    g_gc_attached_count = 0u;
    g_gc_last_delta_ns = 0ULL;
    g_gc_acc_x = 0.0;
    g_gc_acc_y = 0.0;
    obs_conn = g_gc_obs_conn_cf;
    obs_disc = g_gc_obs_disc_cf;
    g_gc_obs_conn_cf = NULL;
    g_gc_obs_disc_cf = NULL;
    for (uint32_t i = 0u; i < ASPF_WIN_MAX_GCMICE; ++i) {
        mice[i] = g_gc_mice_cf[i];
        g_gc_mice_cf[i] = NULL;
    }
    pthread_mutex_unlock(&g_gc_mu);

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
    for (uint32_t i = 0u; i < ASPF_WIN_MAX_GCMICE; ++i) {
        aspf_win_gc_detach_ref(mice[i]);
    }
    return ASPF_WIN_OK;
}

int32_t aspf_win_set_raw_mouse_mode(uint32_t mode) {
    if (mode > ASPF_WIN_RAW_MOUSE_NSEVENT) {
        return ASPF_WIN_ERR_INVALID;
    }
    int stop_implicit = 0;
    pthread_mutex_lock(&g_gc_mu);
    g_gc_mode = mode;
    if (mode == ASPF_WIN_RAW_MOUSE_NSEVENT) {
        g_gc_last_delta_ns = 0ULL;
        g_gc_acc_x = 0.0;
        g_gc_acc_y = 0.0;
        if (g_gc_started != 0u && g_gc_explicit == 0u) {
            stop_implicit = 1;
        }
    }
    pthread_mutex_unlock(&g_gc_mu);
    if (stop_implicit) {
        (void)aspf_win_gcmouse_stop();
    }
    return ASPF_WIN_OK;
}

uint32_t aspf_win_raw_mouse_mode(void) {
    pthread_mutex_lock(&g_gc_mu);
    uint32_t mode = g_gc_mode;
    pthread_mutex_unlock(&g_gc_mu);
    return mode;
}

uint32_t aspf_win_gcmouse_count(void) {
    pthread_mutex_lock(&g_gc_mu);
    uint32_t count = g_gc_attached_count;
    pthread_mutex_unlock(&g_gc_mu);
    return count;
}

static int32_t aspf_win_gc_is_delivering_locked(uint64_t now_ns) {
    if (g_gc_started == 0u || g_gc_attached_count == 0u || g_gc_last_delta_ns == 0ULL) {
        return 0;
    }
    if (now_ns < g_gc_last_delta_ns) {
        return 1;
    }
    return ((now_ns - g_gc_last_delta_ns) <= ASPF_WIN_GCMOUSE_ACTIVE_WINDOW_NS) ? 1 : 0;
}

int32_t aspf_win_gcmouse_is_active(void) {
    uint64_t now = aspf_win_priv_now_ns();
    pthread_mutex_lock(&g_gc_mu);
    int32_t active = (g_gc_mode != ASPF_WIN_RAW_MOUSE_NSEVENT)
        ? aspf_win_gc_is_delivering_locked(now)
        : 0;
    pthread_mutex_unlock(&g_gc_mu);
    return active;
}

ASPF_WIN_INTERNAL int32_t aspf_win_priv_gcmouse_suppresses_nsevent(uint64_t now_ns) {
    pthread_mutex_lock(&g_gc_mu);
    int32_t suppress = 0;
    if (g_gc_mode == ASPF_WIN_RAW_MOUSE_GCMOUSE) {
        suppress = 1;
    } else if (g_gc_mode == ASPF_WIN_RAW_MOUSE_AUTO) {
        suppress = aspf_win_gc_is_delivering_locked(now_ns);
    }
    pthread_mutex_unlock(&g_gc_mu);
    return suppress;
}

ASPF_WIN_INTERNAL void aspf_win_priv_gcmouse_ensure_auto_started(void) {
    (void)aspf_win_gc_start_impl(0);
}

ASPF_WIN_INTERNAL void aspf_win_priv_gcmouse_auto_stop_if_implicit(void) {
    int should_stop = 0;
    pthread_mutex_lock(&g_gc_mu);
    if (g_gc_started != 0u && g_gc_explicit == 0u) {
        should_stop = 1;
    }
    pthread_mutex_unlock(&g_gc_mu);
    if (should_stop) {
        (void)aspf_win_gcmouse_stop();
    }
}

ASPF_WIN_INTERNAL void aspf_win_priv_gcmouse_set_focused_handle(uint64_t handle, int is_focused) {
    pthread_mutex_lock(&g_gc_mu);
    if (is_focused) {
        g_gc_focused_handle = handle;
    } else if (g_gc_focused_handle == handle) {
        g_gc_focused_handle = 0ULL;
    }
    pthread_mutex_unlock(&g_gc_mu);
}

ASPF_WIN_INTERNAL void aspf_win_priv_gcmouse_set_locked_handle(uint64_t handle, int is_locked) {
    pthread_mutex_lock(&g_gc_mu);
    if (is_locked) {
        g_gc_locked_handle = handle;
    } else if (g_gc_locked_handle == handle) {
        g_gc_locked_handle = 0ULL;
    }
    pthread_mutex_unlock(&g_gc_mu);
}

#else /* !(TARGET_OS_OSX || TARGET_OS_IOS) */

static uint32_t g_gc_fallback_mode = ASPF_WIN_RAW_MOUSE_AUTO;

int32_t  aspf_win_set_raw_mouse_mode(uint32_t mode) {
    if (mode > ASPF_WIN_RAW_MOUSE_NSEVENT) { return ASPF_WIN_ERR_INVALID; }
    g_gc_fallback_mode = mode;
    return ASPF_WIN_OK;
}
uint32_t aspf_win_raw_mouse_mode(void) { return g_gc_fallback_mode; }
int32_t  aspf_win_gcmouse_start(void) { return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t  aspf_win_gcmouse_stop(void) { return ASPF_WIN_OK; }
uint32_t aspf_win_gcmouse_count(void) { return 0u; }
int32_t  aspf_win_gcmouse_is_active(void) { return 0; }

ASPF_WIN_INTERNAL void    aspf_win_priv_gcmouse_ensure_auto_started(void) {}
ASPF_WIN_INTERNAL void    aspf_win_priv_gcmouse_auto_stop_if_implicit(void) {}
ASPF_WIN_INTERNAL void    aspf_win_priv_gcmouse_set_focused_handle(uint64_t h, int f) { (void)h; (void)f; }
ASPF_WIN_INTERNAL void    aspf_win_priv_gcmouse_set_locked_handle(uint64_t h, int l) { (void)h; (void)l; }
ASPF_WIN_INTERNAL int32_t aspf_win_priv_gcmouse_suppresses_nsevent(uint64_t n) { (void)n; return 0; }

#endif /* TARGET_OS_OSX || TARGET_OS_IOS */
