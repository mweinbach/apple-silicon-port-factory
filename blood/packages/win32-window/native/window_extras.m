/*
 * Clean-room MIT/Apache-2.0 shared math, bounded event ring, macOS clipboard
 * and multi-monitor queries, and non-macOS stubs for `win32_window`.
 *
 * ARC rule: compiled with `-fobjc-arc` (without `-fobjc-arc-exceptions`).
 * Every `__strong` Objective-C local in any function containing `@try` is
 * hoisted and initialized to `nil` above `@try`, and no `return` occurs inside
 * `@try` or `@catch`.
 */

#include "window_appkit_internal.h"

#include <limits.h>
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#if defined(__APPLE__)
#include <TargetConditionals.h>
#include <pthread.h>
#include <time.h>

#if !__has_feature(objc_arc)
#error "window_extras.m must be compiled with -fobjc-arc"
#endif

#if TARGET_OS_OSX
#include <AppKit/AppKit.h>
#include <CoreFoundation/CoreFoundation.h>
#include <CoreGraphics/CoreGraphics.h>
#include <Foundation/Foundation.h>
#include <dispatch/dispatch.h>
#endif

/* ------------------------------------------------------------------------- */
/* Shared clock, clamping, rational DPI, and bounded event ring              */
/* ------------------------------------------------------------------------- */

static pthread_mutex_t g_ev_mu = PTHREAD_MUTEX_INITIALIZER;
static AspfWinEvent    g_ev_ring[ASPF_WIN_EVENT_RING_CAP];
static uint32_t        g_ev_head = 0u;
static uint32_t        g_ev_count = 0u;
static uint64_t        g_ev_dropped = 0u;

ASPF_WIN_INTERNAL uint64_t aspf_win_priv_now_ns(void) {
    return clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
}

ASPF_WIN_INTERNAL void aspf_win_priv_ring_push(const AspfWinEvent *ev) {
    pthread_mutex_lock(&g_ev_mu);
    if (g_ev_count == ASPF_WIN_EVENT_RING_CAP) {
        g_ev_ring[g_ev_head] = *ev;
        g_ev_head = (g_ev_head + 1u) % ASPF_WIN_EVENT_RING_CAP;
        g_ev_dropped += 1u;
    } else {
        uint32_t tail = (g_ev_head + g_ev_count) % ASPF_WIN_EVENT_RING_CAP;
        g_ev_ring[tail] = *ev;
        g_ev_count += 1u;
    }
    pthread_mutex_unlock(&g_ev_mu);
}

ASPF_WIN_INTERNAL void aspf_win_priv_emit(uint64_t handle, uint32_t kind, uint32_t flags,
                                          int64_t a, int64_t b) {
    AspfWinEvent ev;
    ev.window_handle = handle;
    ev.kind = kind;
    ev.flags = flags;
    ev.a = a;
    ev.b = b;
    ev.timestamp_ns = aspf_win_priv_now_ns();
    aspf_win_priv_ring_push(&ev);
}

ASPF_WIN_INTERNAL int32_t aspf_win_priv_clamp_i32(double v) {
    if (!isfinite(v)) {
        return 0;
    }
    double r = round(v);
    if (r <= (double)INT32_MIN) {
        return INT32_MIN;
    }
    if (r >= (double)INT32_MAX) {
        return INT32_MAX;
    }
    return (int32_t)r;
}

ASPF_WIN_INTERNAL uint32_t aspf_win_priv_clamp_u32(double v, uint32_t hi) {
    if (!isfinite(v) || v <= 0.0) {
        return 0u;
    }
    double r = round(v);
    if (r >= (double)hi) {
        return hi;
    }
    return (uint32_t)r;
}

static uint32_t aspf_win_gcd_u32(uint32_t a, uint32_t b) {
    while (b != 0u) {
        uint32_t t = a % b;
        a = b;
        b = t;
    }
    return (a == 0u) ? 1u : a;
}

ASPF_WIN_INTERNAL void aspf_win_priv_scale_rational(double scale, uint32_t *out_num,
                                                    uint32_t *out_den, uint32_t *out_dpi) {
    double s = (isfinite(scale) && scale > 0.0) ? scale : 1.0;
    double scaled = round(s * 1000.0);
    if (!isfinite(scaled) || scaled < 100.0) {
        scaled = 100.0;
    } else if (scaled > 16000.0) {
        scaled = 16000.0;
    }
    uint32_t num = (uint32_t)scaled;
    uint32_t den = 1000u;
    uint32_t g = aspf_win_gcd_u32(num, den);
    num /= g;
    den /= g;
    uint64_t dpi64 = (96ULL * (uint64_t)num + (uint64_t)(den / 2u)) / (uint64_t)den;
    if (dpi64 == 0ULL) {
        dpi64 = 1ULL;
    } else if (dpi64 > (uint64_t)UINT32_MAX) {
        dpi64 = (uint64_t)UINT32_MAX;
    }
    *out_num = num;
    *out_den = den;
    *out_dpi = (uint32_t)dpi64;
}

int32_t aspf_win_poll_events(AspfWinEvent *out_buf, uint32_t cap,
                             uint32_t *out_count, uint64_t *out_dropped) {
    if (out_count == NULL || (cap > 0u && out_buf == NULL)) {
        return ASPF_WIN_ERR_INVALID;
    }
    pthread_mutex_lock(&g_ev_mu);
    uint32_t take = (cap < g_ev_count) ? cap : g_ev_count;
    for (uint32_t i = 0u; i < take; ++i) {
        out_buf[i] = g_ev_ring[g_ev_head];
        g_ev_head = (g_ev_head + 1u) % ASPF_WIN_EVENT_RING_CAP;
    }
    g_ev_count -= take;
    uint64_t dropped = g_ev_dropped;
    pthread_mutex_unlock(&g_ev_mu);
    *out_count = take;
    if (out_dropped != NULL) {
        *out_dropped = dropped;
    }
    return ASPF_WIN_OK;
}

int32_t aspf_win_push_synthetic_event(const AspfWinEvent *ev) {
    if (ev == NULL) {
        return ASPF_WIN_ERR_INVALID;
    }
    aspf_win_priv_ring_push(ev);
    return ASPF_WIN_OK;
}

/* ------------------------------------------------------------------------- */
/* macOS clipboard and multi-monitor queries                                 */
/* ------------------------------------------------------------------------- */

#if TARGET_OS_OSX

uint32_t aspf_win_abi_version(void) {
    return ASPF_WIN_ABI_VERSION;
}

int32_t aspf_win_has_gui_session(void) {
    CFDictionaryRef dict = CGSessionCopyCurrentDictionary();
    if (dict == NULL) {
        return 0;
    }
    int32_t on_console = 0;
    const void *val = CFDictionaryGetValue(dict, kCGSessionOnConsoleKey);
    if (val != NULL && CFGetTypeID(val) == CFBooleanGetTypeID()) {
        on_console = (val == kCFBooleanTrue) ? 1 : 0;
    }
    CFRelease(dict);
    return on_console;
}

int32_t aspf_win_is_main_thread(void) {
    return pthread_main_np() != 0 ? 1 : 0;
}

ASPF_WIN_INTERNAL double aspf_win_priv_primary_screen_height(void) {
    NSArray<NSScreen *> *screens = [NSScreen screens];
    if (screens != nil && [screens count] > 0u) {
        double h = (double)[[screens objectAtIndex:0u] frame].size.height;
        if (isfinite(h) && h > 0.0) {
            return h;
        }
    }
    CGRect bounds = CGDisplayBounds(CGMainDisplayID());
    return isfinite((double)bounds.size.height) ? (double)bounds.size.height : 0.0;
}

int32_t aspf_win_clipboard_get_utf8(uint8_t *out_buf, uint32_t cap, uint32_t *out_len) {
    if (out_len != NULL) {
        *out_len = 0u;
    }
    if (out_len == NULL || (cap > 0u && out_buf == NULL)) {
        return ASPF_WIN_ERR_INVALID;
    }
    if (!pthread_main_np()) {
        return ASPF_WIN_ERR_NOT_MAIN_THREAD;
    }
    if (!aspf_win_has_gui_session()) {
        return ASPF_WIN_ERR_NO_GUI;
    }
    int32_t rc = ASPF_WIN_OK;
    uint32_t written = 0u;
    @autoreleasepool {
        NSPasteboard *pb = nil;
        NSString *text = nil;
        NSData *data = nil;
        @try {
            pb = [NSPasteboard generalPasteboard];
            text = (pb != nil) ? [pb stringForType:NSPasteboardTypeString] : nil;
            if (text == nil) {
                rc = ASPF_WIN_ERR_NOT_FOUND;
            } else {
                data = [text dataUsingEncoding:NSUTF8StringEncoding];
                if (data == nil) {
                    rc = ASPF_WIN_ERR_OBJC;
                } else {
                    NSUInteger n = [data length];
                    if (n > (NSUInteger)ASPF_WIN_MAX_CLIPBOARD_LEN) {
                        rc = ASPF_WIN_ERR_OOM;
                    } else {
                        written = (uint32_t)n;
                        if (n > (NSUInteger)cap) {
                            rc = ASPF_WIN_ERR_TOO_SMALL;
                        } else if (n > 0u) {
                            memcpy(out_buf, [data bytes], (size_t)n);
                        }
                    }
                }
            }
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_WIN_ERR_OBJC;
            written = 0u;
        }
    }
    *out_len = written;
    return rc;
}

int32_t aspf_win_clipboard_set_utf8(const uint8_t *buf, uint32_t len) {
    if ((len > 0u && buf == NULL) || len > ASPF_WIN_MAX_CLIPBOARD_LEN) {
        return ASPF_WIN_ERR_INVALID;
    }
    if (!pthread_main_np()) {
        return ASPF_WIN_ERR_NOT_MAIN_THREAD;
    }
    if (!aspf_win_has_gui_session()) {
        return ASPF_WIN_ERR_NO_GUI;
    }
    int32_t rc = ASPF_WIN_OK;
    @autoreleasepool {
        NSString *text = nil;
        NSPasteboard *pb = nil;
        @try {
            if (len == 0u) {
                text = @"";
            } else {
                text = [[NSString alloc] initWithBytes:buf
                                                length:(NSUInteger)len
                                              encoding:NSUTF8StringEncoding];
                if (text == nil) {
                    rc = ASPF_WIN_ERR_INVALID;
                }
            }
            if (rc == ASPF_WIN_OK) {
                pb = [NSPasteboard generalPasteboard];
                if (pb == nil) {
                    rc = ASPF_WIN_ERR_OBJC;
                } else {
                    (void)[pb clearContents];
                    if (![pb setString:text forType:NSPasteboardTypeString]) {
                        rc = ASPF_WIN_ERR_OBJC;
                    }
                }
            }
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_WIN_ERR_OBJC;
        }
    }
    return rc;
}

int32_t aspf_win_clipboard_clear(void) {
    if (!pthread_main_np()) {
        return ASPF_WIN_ERR_NOT_MAIN_THREAD;
    }
    if (!aspf_win_has_gui_session()) {
        return ASPF_WIN_ERR_NO_GUI;
    }
    int32_t rc = ASPF_WIN_OK;
    @autoreleasepool {
        NSPasteboard *pb = nil;
        @try {
            pb = [NSPasteboard generalPasteboard];
            if (pb == nil) {
                rc = ASPF_WIN_ERR_OBJC;
            } else {
                (void)[pb clearContents];
            }
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_WIN_ERR_OBJC;
        }
    }
    return rc;
}

int32_t aspf_win_clipboard_has_text(void) {
    if (!pthread_main_np() || !aspf_win_has_gui_session()) {
        return 0;
    }
    int32_t has = 0;
    @autoreleasepool {
        NSPasteboard *pb = nil;
        NSString *avail = nil;
        @try {
            pb = [NSPasteboard generalPasteboard];
            if (pb != nil) {
                avail = [pb availableTypeFromArray:@[NSPasteboardTypeString]];
                has = (avail != nil) ? 1 : 0;
            }
        } @catch (NSException *ex) {
            (void)ex;
            has = 0;
        }
    }
    return has;
}

int32_t aspf_win_clipboard_change_count(int64_t *out_count) {
    if (out_count != NULL) {
        *out_count = 0;
    }
    if (out_count == NULL) {
        return ASPF_WIN_ERR_INVALID;
    }
    if (!pthread_main_np()) {
        return ASPF_WIN_ERR_NOT_MAIN_THREAD;
    }
    if (!aspf_win_has_gui_session()) {
        return ASPF_WIN_ERR_NO_GUI;
    }
    int32_t rc = ASPF_WIN_OK;
    int64_t count = 0;
    @autoreleasepool {
        NSPasteboard *pb = nil;
        @try {
            pb = [NSPasteboard generalPasteboard];
            if (pb == nil) {
                rc = ASPF_WIN_ERR_OBJC;
            } else {
                count = (int64_t)[pb changeCount];
            }
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_WIN_ERR_OBJC;
            count = 0;
        }
    }
    *out_count = count;
    return rc;
}

int32_t aspf_win_beep(void) {
    if (!aspf_win_has_gui_session()) {
        return ASPF_WIN_ERR_NO_GUI;
    }
    if (pthread_main_np()) {
        NSBeep();
    } else {
        dispatch_async(dispatch_get_main_queue(), ^{
            NSBeep();
        });
    }
    return ASPF_WIN_OK;
}

int32_t aspf_win_titlebar_height_pt(double *out_pt) {
    if (out_pt != NULL) {
        *out_pt = 28.0;
    }
    if (out_pt == NULL) {
        return ASPF_WIN_ERR_INVALID;
    }
    if (!pthread_main_np()) {
        return ASPF_WIN_ERR_NOT_MAIN_THREAD;
    }
    if (!aspf_win_has_gui_session()) {
        return ASPF_WIN_ERR_NO_GUI;
    }
    int32_t rc = ASPF_WIN_OK;
    double height = 28.0;
    @autoreleasepool {
        @try {
            NSRect content = NSMakeRect(0.0, 0.0, 200.0, 200.0);
            NSRect frame = [NSWindow frameRectForContentRect:content
                                                   styleMask:NSWindowStyleMaskTitled];
            double delta = (double)(frame.size.height - content.size.height);
            if (isfinite(delta) && delta > 0.0 && delta < 200.0) {
                height = delta;
            }
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_WIN_ERR_OBJC;
            height = 28.0;
        }
    }
    *out_pt = height;
    return rc;
}

uint32_t aspf_win_monitor_count(void) {
    if (!pthread_main_np() || !aspf_win_has_gui_session()) {
        return 0u;
    }
    uint32_t count = 0u;
    @autoreleasepool {
        NSArray<NSScreen *> *screens = nil;
        @try {
            screens = [NSScreen screens];
            if (screens != nil) {
                NSUInteger n = [screens count];
                count = (n > (NSUInteger)UINT32_MAX) ? UINT32_MAX : (uint32_t)n;
            }
        } @catch (NSException *ex) {
            (void)ex;
            count = 0u;
        }
    }
    return count;
}

int32_t aspf_win_monitor_info(uint32_t idx, AspfWinMonitorInfo *out_info) {
    if (out_info != NULL) {
        memset(out_info, 0, sizeof(*out_info));
    }
    if (out_info == NULL) {
        return ASPF_WIN_ERR_INVALID;
    }
    if (!pthread_main_np()) {
        return ASPF_WIN_ERR_NOT_MAIN_THREAD;
    }
    if (!aspf_win_has_gui_session()) {
        return ASPF_WIN_ERR_NO_GUI;
    }
    int32_t rc = ASPF_WIN_OK;
    @autoreleasepool {
        NSArray<NSScreen *> *screens = nil;
        NSScreen *sc = nil;
        NSString *name = nil;
        @try {
            screens = [NSScreen screens];
            if (screens == nil || (NSUInteger)idx >= [screens count]) {
                rc = ASPF_WIN_ERR_NOT_FOUND;
            } else {
                double primary_h = (double)[[screens objectAtIndex:0u] frame].size.height;
                if (!isfinite(primary_h)) {
                    primary_h = 0.0;
                }
                sc = [screens objectAtIndex:(NSUInteger)idx];
                NSRect fr = [sc frame];
                NSRect vf = [sc visibleFrame];
                out_info->frame_x = aspf_win_priv_clamp_i32((double)fr.origin.x);
                out_info->frame_y = aspf_win_priv_clamp_i32(primary_h - ((double)fr.origin.y + (double)fr.size.height));
                out_info->frame_w = aspf_win_priv_clamp_i32((double)fr.size.width);
                out_info->frame_h = aspf_win_priv_clamp_i32((double)fr.size.height);
                out_info->work_x = aspf_win_priv_clamp_i32((double)vf.origin.x);
                out_info->work_y = aspf_win_priv_clamp_i32(primary_h - ((double)vf.origin.y + (double)vf.size.height));
                out_info->work_w = aspf_win_priv_clamp_i32((double)vf.size.width);
                out_info->work_h = aspf_win_priv_clamp_i32((double)vf.size.height);
                aspf_win_priv_scale_rational((double)[sc backingScaleFactor],
                                             &out_info->scale_num,
                                             &out_info->scale_den,
                                             &out_info->dpi);
                out_info->is_primary = (idx == 0u) ? 1u : 0u;
                if (@available(macOS 10.15, *)) {
                    name = [sc localizedName];
                }
                if (name == nil) {
                    name = @"";
                }
                NSUInteger used = 0u;
                (void)[name getBytes:out_info->name_utf8
                           maxLength:(NSUInteger)(ASPF_WIN_MONITOR_NAME_CAP - 1u)
                          usedLength:&used
                            encoding:NSUTF8StringEncoding
                             options:0
                               range:NSMakeRange(0u, [name length])
                      remainingRange:NULL];
                out_info->name_utf8[used] = 0u;
                out_info->name_len = (uint32_t)used;
            }
        } @catch (NSException *ex) {
            (void)ex;
            memset(out_info, 0, sizeof(*out_info));
            rc = ASPF_WIN_ERR_OBJC;
        }
    }
    return rc;
}

#else /* __APPLE__ && !TARGET_OS_OSX */

uint32_t aspf_win_abi_version(void) { return ASPF_WIN_ABI_VERSION; }
int32_t  aspf_win_has_gui_session(void) { return aspf_win_priv_host_is_attached(); }
int32_t  aspf_win_is_main_thread(void) { return pthread_main_np() != 0 ? 1 : 0; }

int32_t aspf_win_create(const AspfWinDesc *desc, uint64_t *out_handle) {
    if (out_handle != NULL) { *out_handle = 0ULL; }
    if (desc == NULL || out_handle == NULL) { return ASPF_WIN_ERR_INVALID; }
    if (aspf_win_priv_host_is_attached() != 0) {
        *out_handle = ASPF_WIN_HOST_SURFACE_HANDLE;
        return ASPF_WIN_OK;
    }
    return ASPF_WIN_ERR_UNSUPPORTED;
}
int32_t aspf_win_destroy(uint64_t handle) {
    if (handle == 0ULL) { return ASPF_WIN_ERR_INVALID; }
    if (handle == ASPF_WIN_HOST_SURFACE_HANDLE && aspf_win_priv_host_is_attached() != 0) {
        /* UIKit owns the backing CAMetalLayer lifetime; detach comes from host view teardown. */
        return ASPF_WIN_OK;
    }
    return ASPF_WIN_ERR_NOT_FOUND;
}
static int32_t aspf_win_ios_check_handle(uint64_t handle) {
    if (handle == 0ULL) { return ASPF_WIN_ERR_INVALID; }
    if (aspf_win_priv_host_is_attached() == 0) { return ASPF_WIN_ERR_UNSUPPORTED; }
    return (handle == ASPF_WIN_HOST_SURFACE_HANDLE) ? ASPF_WIN_OK : ASPF_WIN_ERR_NOT_FOUND;
}
int32_t aspf_win_set_title(uint64_t handle, const uint8_t *title_utf8, uint32_t title_len) {
    if ((title_len > 0u && title_utf8 == NULL) || title_len > ASPF_WIN_MAX_TITLE_LEN) {
        return ASPF_WIN_ERR_INVALID;
    }
    return aspf_win_ios_check_handle(handle);
}
int32_t aspf_win_set_visible(uint64_t handle, int32_t visible) {
    (void)visible;
    return aspf_win_ios_check_handle(handle);
}
int32_t aspf_win_restore(uint64_t handle) { return aspf_win_ios_check_handle(handle); }
int32_t aspf_win_minimize(uint64_t handle) { (void)handle; return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t aspf_win_set_size(uint64_t handle, uint32_t width, uint32_t height) {
    if (width == 0u || height == 0u || width > ASPF_WIN_MAX_DIM || height > ASPF_WIN_MAX_DIM) {
        return ASPF_WIN_ERR_INVALID;
    }
    return aspf_win_ios_check_handle(handle);
}
int32_t aspf_win_set_fullscreen(uint64_t handle, int32_t fullscreen) {
    (void)fullscreen;
    return aspf_win_ios_check_handle(handle);
}
int32_t aspf_win_set_cursor_lock(uint64_t handle, int32_t locked) {
    (void)handle; (void)locked; return ASPF_WIN_ERR_UNSUPPORTED;
}
int32_t aspf_win_set_cursor_visible(int32_t visible) { (void)visible; return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t aspf_win_warp_cursor(uint64_t handle, int32_t x, int32_t y) {
    (void)handle; (void)x; (void)y; return ASPF_WIN_ERR_UNSUPPORTED;
}
int32_t aspf_win_clipboard_get_utf8(uint8_t *out_buf, uint32_t cap, uint32_t *out_len) {
    (void)out_buf; (void)cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_WIN_ERR_UNSUPPORTED;
}
int32_t aspf_win_clipboard_set_utf8(const uint8_t *buf, uint32_t len) {
    (void)buf; (void)len; return ASPF_WIN_ERR_UNSUPPORTED;
}
int32_t aspf_win_clipboard_clear(void) { return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t aspf_win_clipboard_has_text(void) { return 0; }
int32_t aspf_win_clipboard_change_count(int64_t *out_count) {
    if (out_count != NULL) { *out_count = 0; }
    return (out_count == NULL) ? ASPF_WIN_ERR_INVALID : ASPF_WIN_ERR_UNSUPPORTED;
}
int32_t aspf_win_beep(void) { return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t aspf_win_titlebar_height_pt(double *out_pt) {
    if (out_pt != NULL) { *out_pt = 28.0; }
    return (out_pt == NULL) ? ASPF_WIN_ERR_INVALID : ASPF_WIN_ERR_UNSUPPORTED;
}
uint32_t aspf_win_monitor_count(void) {
    return (aspf_win_priv_host_is_attached() != 0) ? 1u : 0u;
}
int32_t aspf_win_monitor_info(uint32_t idx, AspfWinMonitorInfo *out_info) {
    if (out_info != NULL) { memset(out_info, 0, sizeof(*out_info)); }
    if (out_info == NULL) { return ASPF_WIN_ERR_INVALID; }
    if (aspf_win_priv_host_is_attached() == 0) { return ASPF_WIN_ERR_UNSUPPORTED; }
    if (idx != 0u) { return ASPF_WIN_ERR_NOT_FOUND; }
    return aspf_win_priv_host_get_monitor_info(out_info);
}
int32_t aspf_win_get_metrics(uint64_t handle, AspfWinMetrics *out_metrics) {
    if (out_metrics != NULL) { memset(out_metrics, 0, sizeof(*out_metrics)); }
    if (out_metrics == NULL || handle == 0ULL) { return ASPF_WIN_ERR_INVALID; }
    int32_t rc = aspf_win_ios_check_handle(handle);
    if (rc != ASPF_WIN_OK) { return rc; }
    return aspf_win_priv_host_get_metrics(out_metrics);
}
int32_t aspf_win_metal_layer(uint64_t handle, uint64_t *out_layer_ptr) {
    if (out_layer_ptr != NULL) { *out_layer_ptr = 0ULL; }
    if (out_layer_ptr == NULL || handle == 0ULL) { return ASPF_WIN_ERR_INVALID; }
    int32_t rc = aspf_win_ios_check_handle(handle);
    if (rc != ASPF_WIN_OK) { return rc; }
    return aspf_win_priv_host_get_metal_layer(out_layer_ptr);
}
int32_t aspf_win_pump_events(uint32_t max_events) {
    (void)max_events;
    return (aspf_win_priv_host_is_attached() != 0) ? ASPF_WIN_OK : ASPF_WIN_ERR_UNSUPPORTED;
}

#endif /* TARGET_OS_OSX */

#else /* !__APPLE__ */

ASPF_WIN_INTERNAL uint64_t aspf_win_priv_now_ns(void) { return 0ULL; }
ASPF_WIN_INTERNAL void     aspf_win_priv_ring_push(const AspfWinEvent *ev) { (void)ev; }
ASPF_WIN_INTERNAL void     aspf_win_priv_emit(uint64_t h, uint32_t k, uint32_t f, int64_t a, int64_t b) {
    (void)h; (void)k; (void)f; (void)a; (void)b;
}
ASPF_WIN_INTERNAL int32_t  aspf_win_priv_clamp_i32(double v) { (void)v; return 0; }
ASPF_WIN_INTERNAL uint32_t aspf_win_priv_clamp_u32(double v, uint32_t hi) { (void)v; (void)hi; return 0u; }
ASPF_WIN_INTERNAL void     aspf_win_priv_scale_rational(double s, uint32_t *n, uint32_t *d, uint32_t *dpi) {
    (void)s; *n = 1u; *d = 1u; *dpi = 96u;
}

uint32_t aspf_win_abi_version(void) { return ASPF_WIN_ABI_VERSION; }
int32_t  aspf_win_has_gui_session(void) { return 0; }
int32_t  aspf_win_is_main_thread(void) { return 0; }
int32_t  aspf_win_create(const AspfWinDesc *d, uint64_t *h) { (void)d; if (h) { *h = 0ULL; } return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t  aspf_win_destroy(uint64_t h) { (void)h; return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t  aspf_win_set_title(uint64_t h, const uint8_t *t, uint32_t n) { (void)h; (void)t; (void)n; return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t  aspf_win_set_visible(uint64_t h, int32_t v) { (void)h; (void)v; return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t  aspf_win_restore(uint64_t h) { (void)h; return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t  aspf_win_minimize(uint64_t h) { (void)h; return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t  aspf_win_set_size(uint64_t h, uint32_t w, uint32_t ht) { (void)h; (void)w; (void)ht; return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t  aspf_win_set_fullscreen(uint64_t h, int32_t fs) { (void)h; (void)fs; return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t  aspf_win_set_cursor_lock(uint64_t h, int32_t l) { (void)h; (void)l; return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t  aspf_win_set_cursor_visible(int32_t v) { (void)v; return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t  aspf_win_warp_cursor(uint64_t h, int32_t x, int32_t y) { (void)h; (void)x; (void)y; return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t  aspf_win_clipboard_get_utf8(uint8_t *b, uint32_t c, uint32_t *n) { (void)b; (void)c; if (n) { *n = 0u; } return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t  aspf_win_clipboard_set_utf8(const uint8_t *b, uint32_t n) { (void)b; (void)n; return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t  aspf_win_clipboard_clear(void) { return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t  aspf_win_clipboard_has_text(void) { return 0; }
int32_t  aspf_win_clipboard_change_count(int64_t *c) { if (c) { *c = 0; } return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t  aspf_win_beep(void) { return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t  aspf_win_titlebar_height_pt(double *p) { if (p) { *p = 28.0; } return ASPF_WIN_ERR_UNSUPPORTED; }
uint32_t aspf_win_monitor_count(void) { return 0u; }
int32_t  aspf_win_monitor_info(uint32_t i, AspfWinMonitorInfo *o) { (void)i; if (o) { memset(o, 0, sizeof(*o)); } return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t  aspf_win_get_metrics(uint64_t h, AspfWinMetrics *m) { (void)h; if (m) { memset(m, 0, sizeof(*m)); } return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t  aspf_win_metal_layer(uint64_t h, uint64_t *p) { (void)h; if (p) { *p = 0ULL; } return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t  aspf_win_pump_events(uint32_t m) { (void)m; return ASPF_WIN_ERR_UNSUPPORTED; }
int32_t  aspf_win_poll_events(AspfWinEvent *b, uint32_t c, uint32_t *n, uint64_t *d) {
    (void)b; (void)c;
    if (n) { *n = 0u; }
    if (d) { *d = 0ULL; }
    return ASPF_WIN_ERR_UNSUPPORTED;
}
int32_t  aspf_win_push_synthetic_event(const AspfWinEvent *e) { (void)e; return ASPF_WIN_ERR_UNSUPPORTED; }

#endif /* __APPLE__ */
