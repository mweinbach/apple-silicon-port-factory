/*
 * Clean-room MIT/Apache-2.0 AppKit/QuartzCore windowing & input ring bridge.
 *
 * ARC rule: compiled with `-fobjc-arc` (without `-fobjc-arc-exceptions`).
 * Every `__strong` Objective-C local in any function containing `@try` is
 * hoisted and initialized to `nil` above `@try`, and no `return` occurs inside
 * `@try` or `@catch`.
 */

#include "window_appkit.h"

#include <limits.h>
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#if defined(__APPLE__)
#include <TargetConditionals.h>
#endif

#if defined(__APPLE__) && TARGET_OS_OSX

#if !__has_feature(objc_arc)
#error "window_appkit.m must be compiled with -fobjc-arc"
#endif

#include <AppKit/AppKit.h>
#include <CoreFoundation/CoreFoundation.h>
#include <CoreGraphics/CoreGraphics.h>
#include <Foundation/Foundation.h>
#include <QuartzCore/CAMetalLayer.h>
#include <QuartzCore/CATransaction.h>
#include <dispatch/dispatch.h>
#include <pthread.h>
#include <time.h>

/* ------------------------------------------------------------------------- */
/* Generational handle table: [tag:8 ('W') | gen:32 | index:24]              */
/* Neither 0 nor UINT64_MAX can ever be produced; exhausted slots retire.    */
/* ------------------------------------------------------------------------- */

#define ASPF_WIN_TAG_MASK    0xFF00000000000000ULL
#define ASPF_WIN_TAG_WINDOW  0x5700000000000000ULL
#define ASPF_WIN_GEN_SHIFT   24u
#define ASPF_WIN_GEN_MASK    0xFFFFFFFFu
#define ASPF_WIN_GEN_MAX     0xFFFFFFFEu
#define ASPF_WIN_GEN_RETIRED 0xFFFFFFFFu
#define ASPF_WIN_IDX_MASK    0x00FFFFFFu
#define ASPF_WIN_MAX_SLOTS   1024u
#define ASPF_WIN_FREE_END    UINT32_MAX

typedef struct AspfWinEntry {
    void          *holder_cf;        /* CFBridgingRetain(AspfWindowHolder *) */
    uint64_t       handle;
    uint64_t       cached_layer_ptr; /* unretained CAMetalLayer * while alive */
    AspfWinMetrics cached_metrics;
    uint8_t        high_dpi;
    uint8_t        cursor_locked;
    uint8_t        is_fullscreen;
    uint8_t        has_saved_windowed;
} AspfWinEntry;

typedef struct AspfWinSlot {
    AspfWinEntry *entry;
    uint32_t      gen;
    uint32_t      next_free;
} AspfWinSlot;

static pthread_mutex_t g_win_mu = PTHREAD_MUTEX_INITIALIZER;
static AspfWinSlot     g_win_slots[ASPF_WIN_MAX_SLOTS];
static uint32_t        g_win_initialized = 0u;
static uint32_t        g_win_free_head = ASPF_WIN_FREE_END;

/* Main-thread-only cursor lock refcount and balanced NSCursor visibility state. */
static uint32_t g_cursor_lock_count = 0u;
static uint8_t  g_cursor_user_hidden = 0u;
static uint8_t  g_cursor_is_hidden = 0u;

/* Bounded mutex-protected input & lifecycle event ring (drop-oldest). */
static pthread_mutex_t g_ev_mu = PTHREAD_MUTEX_INITIALIZER;
static AspfWinEvent    g_ev_ring[ASPF_WIN_EVENT_RING_CAP];
static uint32_t        g_ev_head = 0u;
static uint32_t        g_ev_count = 0u;
static uint64_t        g_ev_dropped = 0u;

static void aspf_win_table_ensure_locked(void) {
    if (g_win_initialized != 0u) {
        return;
    }
    for (uint32_t i = 0u; i < ASPF_WIN_MAX_SLOTS; ++i) {
        g_win_slots[i].entry = NULL;
        g_win_slots[i].gen = 1u;
        g_win_slots[i].next_free = (i + 1u < ASPF_WIN_MAX_SLOTS) ? (i + 1u) : ASPF_WIN_FREE_END;
    }
    g_win_free_head = 0u;
    g_win_initialized = 1u;
}

static uint64_t aspf_win_make_handle(uint32_t idx, uint32_t gen) {
    return ASPF_WIN_TAG_WINDOW
         | ((uint64_t)gen << ASPF_WIN_GEN_SHIFT)
         | ((uint64_t)idx & (uint64_t)ASPF_WIN_IDX_MASK);
}

static AspfWinSlot *aspf_win_find_locked(uint64_t handle, uint32_t *out_idx) {
    if ((handle & ASPF_WIN_TAG_MASK) != ASPF_WIN_TAG_WINDOW) {
        return NULL;
    }
    uint32_t gen = (uint32_t)((handle >> ASPF_WIN_GEN_SHIFT) & (uint64_t)ASPF_WIN_GEN_MASK);
    uint32_t idx = (uint32_t)(handle & (uint64_t)ASPF_WIN_IDX_MASK);
    if (gen == 0u || gen > ASPF_WIN_GEN_MAX || idx >= ASPF_WIN_MAX_SLOTS) {
        return NULL;
    }
    if (g_win_initialized == 0u) {
        return NULL;
    }
    AspfWinSlot *slot = &g_win_slots[idx];
    if (slot->gen != gen || slot->entry == NULL) {
        return NULL;
    }
    if (out_idx != NULL) {
        *out_idx = idx;
    }
    return slot;
}

static uint64_t aspf_win_now_ns(void) {
    return clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
}

static void aspf_win_ring_push(const AspfWinEvent *ev) {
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

static void aspf_win_emit(uint64_t handle, uint32_t kind, uint32_t flags, int64_t a, int64_t b) {
    AspfWinEvent ev;
    ev.window_handle = handle;
    ev.kind = kind;
    ev.flags = flags;
    ev.a = a;
    ev.b = b;
    ev.timestamp_ns = aspf_win_now_ns();
    aspf_win_ring_push(&ev);
}

static inline int64_t aspf_win_pack_i32_pair(int32_t hi, int32_t lo) {
    uint64_t u = ((uint64_t)(uint32_t)hi << 32) | (uint64_t)(uint32_t)lo;
    return (int64_t)u;
}

static inline int64_t aspf_win_pack_u32_pair(uint32_t hi, uint32_t lo) {
    uint64_t u = ((uint64_t)hi << 32) | (uint64_t)lo;
    return (int64_t)u;
}

static int32_t aspf_win_clamp_i32(double v) {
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

static uint32_t aspf_win_clamp_u32(double v, uint32_t hi) {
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

static void aspf_win_scale_rational(double scale, uint32_t *out_num, uint32_t *out_den, uint32_t *out_dpi) {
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

static void aspf_win_compute_backing(double logical_w, double logical_h, double scale,
                                     uint32_t *out_bw, uint32_t *out_bh) {
    double s = (isfinite(scale) && scale > 0.0) ? scale : 1.0;
    double lw = (isfinite(logical_w) && logical_w > 0.0) ? logical_w : 0.0;
    double lh = (isfinite(logical_h) && logical_h > 0.0) ? logical_h : 0.0;
    double bw = lw * s;
    double bh = lh * s;
    *out_bw = aspf_win_clamp_u32(bw, ASPF_WIN_MAX_DIM);
    *out_bh = aspf_win_clamp_u32(bh, ASPF_WIN_MAX_DIM);
}

static uint32_t aspf_win_mods_to_flags(NSEventModifierFlags mods, NSUInteger pressed_buttons) {
    uint32_t f = 0u;
    if ((mods & NSEventModifierFlagShift) != 0u)    { f |= ASPF_WIN_EV_MOD_SHIFT; }
    if ((mods & NSEventModifierFlagControl) != 0u)  { f |= ASPF_WIN_EV_MOD_CTRL; }
    if ((mods & NSEventModifierFlagOption) != 0u)   { f |= ASPF_WIN_EV_MOD_ALT; }
    if ((mods & NSEventModifierFlagCommand) != 0u)  { f |= ASPF_WIN_EV_MOD_SUPER; }
    if ((mods & NSEventModifierFlagCapsLock) != 0u) { f |= ASPF_WIN_EV_MOD_CAPS; }
    if ((pressed_buttons & (1u << 0)) != 0u)        { f |= ASPF_WIN_EV_BTN_LEFT; }
    if ((pressed_buttons & (1u << 1)) != 0u)        { f |= ASPF_WIN_EV_BTN_RIGHT; }
    if ((pressed_buttons & (1u << 2)) != 0u)        { f |= ASPF_WIN_EV_BTN_MIDDLE; }
    if ((pressed_buttons & (1u << 3)) != 0u)        { f |= ASPF_WIN_EV_BTN_X1; }
    if ((pressed_buttons & (1u << 4)) != 0u)        { f |= ASPF_WIN_EV_BTN_X2; }
    return f;
}

static void aspf_win_sync_metrics_for_handle(uint64_t handle, int emit_dpi_if_changed);

/* ------------------------------------------------------------------------- */
/* Objective-C subclasses                                                    */
/* ------------------------------------------------------------------------- */

@interface AspfWindow : NSWindow
@property (nonatomic, assign) BOOL allowUnconstrainedFrame;
@end

@implementation AspfWindow

- (BOOL)canBecomeKeyWindow {
    return YES;
}

- (BOOL)canBecomeMainWindow {
    return YES;
}

- (NSRect)constrainFrameRect:(NSRect)frameRect toScreen:(NSScreen *)screen {
    if (self.allowUnconstrainedFrame) {
        (void)screen;
        return frameRect;
    }
    return [super constrainFrameRect:frameRect toScreen:screen];
}

@end

@interface AspfMetalView : NSView
@property (nonatomic, assign) uint64_t windowHandle;
@property (nonatomic, assign) BOOL highDpi;
@property (nonatomic, assign) BOOL cursorLocked;
- (void)aspfSyncDrawableWithSize:(NSSize)logicalSize;
@end

@implementation AspfMetalView

- (CALayer *)makeBackingLayer {
    return [CAMetalLayer layer];
}

- (BOOL)wantsUpdateLayer {
    return YES;
}

- (BOOL)acceptsFirstResponder {
    return YES;
}

- (void)aspfSyncDrawableWithSize:(NSSize)logicalSize {
    CALayer *rawLayer = self.layer;
    if (rawLayer == nil || ![rawLayer isKindOfClass:[CAMetalLayer class]]) {
        return;
    }
    CAMetalLayer *metalLayer = (CAMetalLayer *)rawLayer;
    double scale = 1.0;
    if (self.highDpi && self.window != nil) {
        double bs = (double)[self.window backingScaleFactor];
        if (isfinite(bs) && bs > 0.0) {
            scale = bs;
        }
    }
    uint32_t bw = 0u;
    uint32_t bh = 0u;
    aspf_win_compute_backing((double)logicalSize.width, (double)logicalSize.height, scale, &bw, &bh);
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    metalLayer.contentsScale = (CGFloat)scale;
    metalLayer.drawableSize = CGSizeMake((CGFloat)bw, (CGFloat)bh);
    [CATransaction commit];
}

- (void)setFrameSize:(NSSize)newSize {
    [super setFrameSize:newSize];
    [self aspfSyncDrawableWithSize:newSize];
    if (self.windowHandle != 0ULL) {
        aspf_win_sync_metrics_for_handle(self.windowHandle, 0);
    }
}

- (void)viewDidChangeBackingProperties {
    [super viewDidChangeBackingProperties];
    [self aspfSyncDrawableWithSize:self.bounds.size];
    if (self.windowHandle != 0ULL) {
        aspf_win_sync_metrics_for_handle(self.windowHandle, 1);
    }
}

@end

@interface AspfWindowDelegate : NSObject <NSWindowDelegate>
@property (nonatomic, assign) uint64_t windowHandle;
@end

@implementation AspfWindowDelegate

- (BOOL)windowShouldClose:(NSWindow *)sender {
    (void)sender;
    uint64_t h = self.windowHandle;
    if (h != 0ULL) {
        aspf_win_emit(h, ASPF_WIN_EV_CLOSE, 0u, 0, 0);
    }
    return NO;
}

- (void)windowDidResize:(NSNotification *)notification {
    uint64_t h = self.windowHandle;
    if (h == 0ULL) {
        return;
    }
    NSWindow *win = (NSWindow *)notification.object;
    if (win != nil) {
        NSRect cr = [win contentRectForFrameRect:win.frame];
        if ([win.contentView isKindOfClass:[AspfMetalView class]]) {
            [(AspfMetalView *)win.contentView aspfSyncDrawableWithSize:cr.size];
        }
        aspf_win_sync_metrics_for_handle(h, 0);
        uint32_t cw = aspf_win_clamp_u32((double)cr.size.width, ASPF_WIN_MAX_DIM);
        uint32_t ch = aspf_win_clamp_u32((double)cr.size.height, ASPF_WIN_MAX_DIM);
        aspf_win_emit(h, ASPF_WIN_EV_RESIZE, 0u, (int64_t)cw, (int64_t)ch);
    }
}

- (void)windowDidMove:(NSNotification *)notification {
    uint64_t h = self.windowHandle;
    if (h == 0ULL) {
        return;
    }
    NSWindow *win = (NSWindow *)notification.object;
    if (win != nil) {
        NSRect fr = win.frame;
        int32_t x = aspf_win_clamp_i32((double)fr.origin.x);
        int32_t y = aspf_win_clamp_i32((double)fr.origin.y);
        aspf_win_emit(h, ASPF_WIN_EV_MOVE, 0u, (int64_t)x, (int64_t)y);
    }
}

- (void)windowDidBecomeKey:(NSNotification *)notification {
    (void)notification;
    uint64_t h = self.windowHandle;
    if (h != 0ULL) {
        aspf_win_sync_metrics_for_handle(h, 0);
        aspf_win_emit(h, ASPF_WIN_EV_FOCUS_GAINED, 0u, 0, 0);
    }
}

- (void)windowDidResignKey:(NSNotification *)notification {
    (void)notification;
    uint64_t h = self.windowHandle;
    if (h != 0ULL) {
        aspf_win_sync_metrics_for_handle(h, 0);
        aspf_win_emit(h, ASPF_WIN_EV_FOCUS_LOST, 0u, 0, 0);
    }
}

- (void)windowDidMiniaturize:(NSNotification *)notification {
    (void)notification;
    uint64_t h = self.windowHandle;
    if (h != 0ULL) {
        aspf_win_sync_metrics_for_handle(h, 0);
        aspf_win_emit(h, ASPF_WIN_EV_MINIMIZE, 0u, 0, 0);
    }
}

- (void)windowDidDeminiaturize:(NSNotification *)notification {
    (void)notification;
    uint64_t h = self.windowHandle;
    if (h != 0ULL) {
        aspf_win_sync_metrics_for_handle(h, 0);
        aspf_win_emit(h, ASPF_WIN_EV_RESTORE, 0u, 0, 0);
    }
}

- (void)windowDidChangeBackingProperties:(NSNotification *)notification {
    (void)notification;
    uint64_t h = self.windowHandle;
    if (h != 0ULL) {
        aspf_win_sync_metrics_for_handle(h, 1);
    }
}

@end

@interface AspfWindowHolder : NSObject
@property (nonatomic, strong) AspfWindow *window;
@property (nonatomic, strong) AspfMetalView *view;
@property (nonatomic, strong) AspfWindowDelegate *delegate;
@property (nonatomic, strong) NSString *savedTitle;
@property (nonatomic, assign) NSRect savedFrame;
@property (nonatomic, assign) NSWindowStyleMask savedStyleMask;
@property (nonatomic, assign) NSWindowLevel savedLevel;
@property (nonatomic, assign) NSWindowCollectionBehavior savedCollectionBehavior;
@end

@implementation AspfWindowHolder
@end

/* ------------------------------------------------------------------------- */
/* Internal helpers (main thread only unless noted)                          */
/* ------------------------------------------------------------------------- */

static NSApplication *aspf_win_ensure_app(void) {
    static dispatch_once_t once;
    static int32_t ok = 0;
    dispatch_once(&once, ^{
        NSApplication *app = nil;
        @try {
            app = [NSApplication sharedApplication];
            if (app != nil) {
                if ([app activationPolicy] == NSApplicationActivationPolicyProhibited) {
                    (void)[app setActivationPolicy:NSApplicationActivationPolicyRegular];
                }
                if (![app isRunning]) {
                    [app finishLaunching];
                }
                ok = 1;
            }
        } @catch (NSException *ex) {
            (void)ex;
            ok = 0;
        }
    });
    return (ok != 0) ? [NSApplication sharedApplication] : nil;
}

static void aspf_win_read_metrics_from_window(NSWindow *win, uint8_t high_dpi, uint8_t is_fullscreen,
                                              AspfWinMetrics *out) {
    memset(out, 0, sizeof(*out));
    if (win == nil) {
        out->scale_num = 1u;
        out->scale_den = 1u;
        out->dpi = 96u;
        return;
    }
    NSRect cr = [win contentRectForFrameRect:win.frame];
    double scale = 1.0;
    if (high_dpi != 0u) {
        double bs = (double)[win backingScaleFactor];
        if (isfinite(bs) && bs > 0.0) {
            scale = bs;
        }
    }
    uint32_t cw = aspf_win_clamp_u32((double)cr.size.width, ASPF_WIN_MAX_DIM);
    uint32_t ch = aspf_win_clamp_u32((double)cr.size.height, ASPF_WIN_MAX_DIM);
    uint32_t bw = 0u;
    uint32_t bh = 0u;
    aspf_win_compute_backing((double)cr.size.width, (double)cr.size.height, scale, &bw, &bh);
    uint32_t s_num = 1u;
    uint32_t s_den = 1u;
    uint32_t dpi = 96u;
    aspf_win_scale_rational(scale, &s_num, &s_den, &dpi);

    out->client_w = cw;
    out->client_h = ch;
    out->backing_w = bw;
    out->backing_h = bh;
    out->scale_num = s_num;
    out->scale_den = s_den;
    out->dpi = dpi;
    out->is_focused = [win isKeyWindow] ? 1u : 0u;
    out->is_minimized = [win isMiniaturized] ? 1u : 0u;
    out->is_fullscreen = (is_fullscreen != 0u) ? 1u : 0u;
    out->is_visible = [win isVisible] ? 1u : 0u;
    out->reserved = 0u;
}

static void aspf_win_sync_metrics_for_handle(uint64_t handle, int emit_dpi_if_changed) {
    if (!pthread_main_np()) {
        return;
    }
    pthread_mutex_lock(&g_win_mu);
    AspfWinSlot *slot = aspf_win_find_locked(handle, NULL);
    AspfWinEntry *entry = (slot != NULL) ? slot->entry : NULL;
    void *holder_cf = (entry != NULL) ? entry->holder_cf : NULL;
    uint8_t high_dpi = (entry != NULL) ? entry->high_dpi : 0u;
    uint8_t is_fs = (entry != NULL) ? entry->is_fullscreen : 0u;
    pthread_mutex_unlock(&g_win_mu);
    if (entry == NULL || holder_cf == NULL) {
        return;
    }

    AspfWindowHolder *holder = nil;
    NSWindow *win = nil;
    AspfWinMetrics next;
    memset(&next, 0, sizeof(next));
    int ok = 0;
    @try {
        holder = (__bridge AspfWindowHolder *)holder_cf;
        win = holder.window;
        if (win != nil) {
            aspf_win_read_metrics_from_window(win, high_dpi, is_fs, &next);
            ok = 1;
        }
    } @catch (NSException *ex) {
        (void)ex;
        ok = 0;
    }
    if (!ok) {
        return;
    }

    int dpi_changed = 0;
    pthread_mutex_lock(&g_win_mu);
    slot = aspf_win_find_locked(handle, NULL);
    if (slot != NULL && slot->entry == entry) {
        if (emit_dpi_if_changed != 0
            && (entry->cached_metrics.dpi != next.dpi
                || entry->cached_metrics.scale_num != next.scale_num
                || entry->cached_metrics.scale_den != next.scale_den)) {
            dpi_changed = 1;
        }
        entry->cached_metrics = next;
    }
    pthread_mutex_unlock(&g_win_mu);

    if (dpi_changed != 0) {
        aspf_win_emit(handle, ASPF_WIN_EV_DPI_CHANGED, 0u, (int64_t)next.dpi,
                      aspf_win_pack_u32_pair(next.scale_num, next.scale_den));
    }
}

static void aspf_win_sync_cursor_visibility(void) {
    uint8_t want_hidden = (g_cursor_lock_count > 0u || g_cursor_user_hidden != 0u) ? 1u : 0u;
    if (want_hidden != g_cursor_is_hidden) {
        if (want_hidden != 0u) {
            [NSCursor hide];
        } else {
            [NSCursor unhide];
        }
        g_cursor_is_hidden = want_hidden;
    }
}

static void aspf_win_cursor_lock_release_one(void) {
    if (g_cursor_lock_count > 0u) {
        g_cursor_lock_count -= 1u;
        if (g_cursor_lock_count == 0u) {
            (void)CGAssociateMouseAndMouseCursorPosition(true);
        }
        aspf_win_sync_cursor_visibility();
    }
}

static int32_t aspf_win_cursor_lock_acquire_one(void) {
    if (g_cursor_lock_count == UINT32_MAX) {
        return ASPF_WIN_ERR_FULL;
    }
    if (g_cursor_lock_count == 0u) {
        (void)CGAssociateMouseAndMouseCursorPosition(false);
    }
    g_cursor_lock_count += 1u;
    aspf_win_sync_cursor_visibility();
    return ASPF_WIN_OK;
}

static double aspf_win_primary_screen_height(void) {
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

static int32_t aspf_win_apply_fullscreen_locked_main(AspfWinEntry *entry, AspfWindowHolder *holder, int32_t fullscreen) {
    AspfWindow *win = holder.window;
    AspfMetalView *view = holder.view;
    if (win == nil || view == nil) {
        return ASPF_WIN_ERR_NOT_FOUND;
    }
    if (fullscreen != 0) {
        if (entry->is_fullscreen == 0u) {
            holder.savedFrame = win.frame;
            holder.savedStyleMask = win.styleMask;
            holder.savedLevel = win.level;
            holder.savedCollectionBehavior = win.collectionBehavior;
            entry->has_saved_windowed = 1u;
        }
        NSScreen *screen = win.screen;
        if (screen == nil) {
            screen = [NSScreen mainScreen];
        }
        NSRect target = (screen != nil) ? screen.frame : win.frame;
        win.allowUnconstrainedFrame = YES;
        win.collectionBehavior = NSWindowCollectionBehaviorFullScreenNone;
        win.styleMask = NSWindowStyleMaskBorderless;
        win.level = NSNormalWindowLevel;
        [win setFrame:target display:YES];
        (void)[win makeFirstResponder:view];
        entry->is_fullscreen = 1u;
    } else if (entry->is_fullscreen != 0u) {
        win.allowUnconstrainedFrame = NO;
        if (entry->has_saved_windowed != 0u) {
            win.styleMask = holder.savedStyleMask;
            win.level = holder.savedLevel;
            win.collectionBehavior = holder.savedCollectionBehavior;
            [win setFrame:holder.savedFrame display:YES];
        }
        if (holder.savedTitle != nil) {
            [win setTitle:holder.savedTitle];
        }
        (void)[win makeFirstResponder:view];
        entry->is_fullscreen = 0u;
    }
    NSRect cr = [win contentRectForFrameRect:win.frame];
    [view aspfSyncDrawableWithSize:cr.size];
    return ASPF_WIN_OK;
}

static uint32_t aspf_win_modifier_device_mask(uint16_t keycode) {
    switch (keycode) {
        case 0x3Bu: return 0x0001u; /* left control */
        case 0x38u: return 0x0002u; /* left shift */
        case 0x3Cu: return 0x0004u; /* right shift */
        case 0x37u: return 0x0008u; /* left command */
        case 0x36u: return 0x0010u; /* right command */
        case 0x3Au: return 0x0020u; /* left option */
        case 0x3Du: return 0x0040u; /* right option */
        case 0x3Eu: return 0x2000u; /* right control */
        default:    return 0u;
    }
}

static BOOL aspf_win_translate_nsevent(NSEvent *ev) {
    NSEventType ty = [ev type];
    NSWindow *win = [ev window];
    uint64_t handle = 0ULL;
    BOOL cursor_locked = NO;
    AspfMetalView *view = nil;
    if (win != nil && [win.contentView isKindOfClass:[AspfMetalView class]]) {
        view = (AspfMetalView *)win.contentView;
        handle = view.windowHandle;
        cursor_locked = view.cursorLocked;
    }
    NSEventModifierFlags mods = [ev modifierFlags];
    NSUInteger pressed = [NSEvent pressedMouseButtons];
    uint32_t base_flags = aspf_win_mods_to_flags(mods, pressed);

    switch (ty) {
        case NSEventTypeKeyDown: {
            if ((mods & NSEventModifierFlagCommand) != 0u) {
                return YES; /* Forward Command shortcuts to AppKit. */
            }
            uint32_t kf = base_flags | ([ev isARepeat] ? ASPF_WIN_EV_FLAG_REPEAT : 0u);
            aspf_win_emit(handle, ASPF_WIN_EV_KEY_DOWN, kf, (int64_t)[ev keyCode], (int64_t)(uint64_t)mods);
            NSString *chars = [ev characters];
            if (chars != nil) {
                NSUInteger len = [chars length];
                for (NSUInteger i = 0u; i < len; ++i) {
                    unichar ch = [chars characterAtIndex:i];
                    if (ch == 0u || (ch >= 0xF700u && ch <= 0xF8FFu)) {
                        continue;
                    }
                    if (ch == 0x007Fu) {
                        ch = 0x0008u; /* Backspace */
                    } else if (ch == 0x0003u) {
                        ch = 0x000Du; /* Keypad Enter -> CR */
                    }
                    aspf_win_emit(handle, ASPF_WIN_EV_CHAR, kf, (int64_t)ch, (int64_t)(uint64_t)mods);
                }
            }
            return NO;
        }
        case NSEventTypeKeyUp: {
            if ((mods & NSEventModifierFlagCommand) != 0u) {
                return YES;
            }
            aspf_win_emit(handle, ASPF_WIN_EV_KEY_UP, base_flags, (int64_t)[ev keyCode], (int64_t)(uint64_t)mods);
            return NO;
        }
        case NSEventTypeFlagsChanged: {
            uint16_t kc = [ev keyCode];
            if (kc == 0x39u) {
                uint32_t kind = ((mods & NSEventModifierFlagCapsLock) != 0u)
                    ? ASPF_WIN_EV_KEY_DOWN
                    : ASPF_WIN_EV_KEY_UP;
                aspf_win_emit(handle, kind, base_flags, (int64_t)kc, (int64_t)(uint64_t)mods);
            } else {
                uint32_t mask = aspf_win_modifier_device_mask(kc);
                if (mask != 0u) {
                    uint32_t kind = (((uint64_t)mods & (uint64_t)mask) != 0ULL)
                        ? ASPF_WIN_EV_KEY_DOWN
                        : ASPF_WIN_EV_KEY_UP;
                    aspf_win_emit(handle, kind, base_flags, (int64_t)kc, (int64_t)(uint64_t)mods);
                }
            }
            return YES;
        }
        case NSEventTypeMouseMoved:
        case NSEventTypeLeftMouseDragged:
        case NSEventTypeRightMouseDragged:
        case NSEventTypeOtherMouseDragged: {
            int32_t dx = aspf_win_clamp_i32((double)[ev deltaX]);
            int32_t dy = aspf_win_clamp_i32((double)[ev deltaY]);
            if (dx != 0 || dy != 0) {
                aspf_win_emit(handle, ASPF_WIN_EV_MOUSE_RAW_DELTA, base_flags, (int64_t)dx, (int64_t)dy);
            }
            if (!cursor_locked && view != nil) {
                NSPoint pt = [view convertPoint:[ev locationInWindow] fromView:nil];
                double cy = [view isFlipped] ? (double)pt.y : ((double)view.bounds.size.height - (double)pt.y);
                int32_t mx = aspf_win_clamp_i32((double)pt.x);
                int32_t my = aspf_win_clamp_i32(cy);
                aspf_win_emit(handle, ASPF_WIN_EV_MOUSE_MOVE, base_flags, (int64_t)mx, (int64_t)my);
            }
            if (cursor_locked && ty != NSEventTypeMouseMoved) {
                return NO;
            }
            return YES;
        }
        case NSEventTypeLeftMouseDown:
        case NSEventTypeLeftMouseUp:
        case NSEventTypeRightMouseDown:
        case NSEventTypeRightMouseUp:
        case NSEventTypeOtherMouseDown:
        case NSEventTypeOtherMouseUp: {
            BOOL down = (ty == NSEventTypeLeftMouseDown
                      || ty == NSEventTypeRightMouseDown
                      || ty == NSEventTypeOtherMouseDown);
            uint32_t btn = ASPF_WIN_BTN_LEFT;
            if (ty == NSEventTypeRightMouseDown || ty == NSEventTypeRightMouseUp) {
                btn = ASPF_WIN_BTN_RIGHT;
            } else if (ty == NSEventTypeOtherMouseDown || ty == NSEventTypeOtherMouseUp) {
                NSInteger bn = [ev buttonNumber];
                if (bn < 0 || bn > 4) {
                    return YES;
                }
                btn = (uint32_t)bn;
            }
            int32_t mx = 0;
            int32_t my = 0;
            if (view != nil) {
                NSPoint pt = [view convertPoint:[ev locationInWindow] fromView:nil];
                double cy = [view isFlipped] ? (double)pt.y : ((double)view.bounds.size.height - (double)pt.y);
                mx = aspf_win_clamp_i32((double)pt.x);
                my = aspf_win_clamp_i32(cy);
            }
            uint32_t bf = base_flags | (down ? ASPF_WIN_EV_FLAG_DOWN : 0u);
            if (down && [ev clickCount] >= 2 && ([ev clickCount] % 2) == 0) {
                bf |= ASPF_WIN_EV_FLAG_DOUBLE_CLICK;
            }
            aspf_win_emit(handle, ASPF_WIN_EV_MOUSE_BUTTON, bf, (int64_t)btn,
                          aspf_win_pack_i32_pair(mx, my));
            return cursor_locked ? NO : YES;
        }
        case NSEventTypeScrollWheel: {
            BOOL precise = [ev hasPreciseScrollingDeltas];
            double inv = [ev isDirectionInvertedFromDevice] ? -1.0 : 1.0;
            double scale = precise ? (120.0 / 30.0) : 120.0;
            int32_t dy = aspf_win_clamp_i32((double)[ev scrollingDeltaY] * inv * scale);
            int32_t dx = aspf_win_clamp_i32(-(double)[ev scrollingDeltaX] * inv * scale);
            if (dy != 0 || dx != 0) {
                uint32_t wf = base_flags | (precise ? ASPF_WIN_EV_FLAG_PRECISE : 0u);
                aspf_win_emit(handle, ASPF_WIN_EV_MOUSE_WHEEL, wf, (int64_t)dy, (int64_t)dx);
            }
            return YES;
        }
        default:
            return YES;
    }
}

static int32_t aspf_win_lookup_main_entry(uint64_t handle, AspfWinEntry **out_entry) {
    *out_entry = NULL;
    if (handle == 0ULL) {
        return ASPF_WIN_ERR_INVALID;
    }
    pthread_mutex_lock(&g_win_mu);
    AspfWinSlot *slot = aspf_win_find_locked(handle, NULL);
    AspfWinEntry *entry = (slot != NULL) ? slot->entry : NULL;
    pthread_mutex_unlock(&g_win_mu);
    if (entry == NULL) {
        return ASPF_WIN_ERR_NOT_FOUND;
    }
    if (!pthread_main_np()) {
        return ASPF_WIN_ERR_NOT_MAIN_THREAD;
    }
    *out_entry = entry;
    return ASPF_WIN_OK;
}

/* ------------------------------------------------------------------------- */
/* Public C ABI                                                              */
/* ------------------------------------------------------------------------- */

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

int32_t aspf_win_create(const AspfWinDesc *desc, uint64_t *out_handle) {
    if (out_handle != NULL) {
        *out_handle = 0ULL;
    }
    if (desc == NULL || out_handle == NULL) {
        return ASPF_WIN_ERR_INVALID;
    }
    if (desc->width == 0u || desc->height == 0u
        || desc->width > ASPF_WIN_MAX_DIM || desc->height > ASPF_WIN_MAX_DIM) {
        return ASPF_WIN_ERR_INVALID;
    }
    if (desc->reserved != 0u || (desc->flags & ~ASPF_WIN_FLAG_ALL_MASK) != 0u) {
        return ASPF_WIN_ERR_INVALID;
    }
    if (desc->title_len > (uint64_t)ASPF_WIN_MAX_TITLE_LEN
        || (desc->title_len > 0ULL && desc->title_utf8 == NULL)) {
        return ASPF_WIN_ERR_INVALID;
    }
    if (!pthread_main_np()) {
        return ASPF_WIN_ERR_NOT_MAIN_THREAD;
    }
    if (!aspf_win_has_gui_session()) {
        return ASPF_WIN_ERR_NO_GUI;
    }

    int32_t rc = ASPF_WIN_ERR_OBJC;
    uint64_t created_handle = 0ULL;

    @autoreleasepool {
        NSApplication *app = nil;
        NSString *title = nil;
        AspfWindow *win = nil;
        AspfMetalView *view = nil;
        AspfWindowDelegate *delegate = nil;
        AspfWindowHolder *holder = nil;
        CALayer *rawLayer = nil;
        CAMetalLayer *metalLayer = nil;
        AspfWinEntry *entry = NULL;

        @try {
            if (desc->title_len == 0ULL) {
                title = @"";
            } else {
                title = [[NSString alloc] initWithBytes:desc->title_utf8
                                                 length:(NSUInteger)desc->title_len
                                               encoding:NSUTF8StringEncoding];
                if (title == nil) {
                    rc = ASPF_WIN_ERR_INVALID;
                }
            }

            if (title != nil) {
                app = aspf_win_ensure_app();
                if (app == nil) {
                    rc = ASPF_WIN_ERR_NO_GUI;
                }
            }

            if (title != nil && app != nil) {
                pthread_mutex_lock(&g_win_mu);
                aspf_win_table_ensure_locked();
                uint32_t has_slot = (g_win_free_head != ASPF_WIN_FREE_END) ? 1u : 0u;
                pthread_mutex_unlock(&g_win_mu);

                if (has_slot == 0u) {
                    rc = ASPF_WIN_ERR_FULL;
                } else {
                    entry = (AspfWinEntry *)calloc(1u, sizeof(AspfWinEntry));
                    if (entry == NULL) {
                        rc = ASPF_WIN_ERR_OOM;
                    }
                }
            }

            if (entry != NULL) {
                NSWindowStyleMask style = 0u;
                if ((desc->flags & ASPF_WIN_FLAG_BORDERLESS) != 0u) {
                    style = NSWindowStyleMaskBorderless;
                } else {
                    style = NSWindowStyleMaskTitled
                          | NSWindowStyleMaskClosable
                          | NSWindowStyleMaskMiniaturizable;
                    if ((desc->flags & ASPF_WIN_FLAG_RESIZABLE) != 0u) {
                        style |= NSWindowStyleMaskResizable;
                    }
                }

                NSRect rect = NSMakeRect(
                    ((desc->flags & ASPF_WIN_FLAG_HAS_POS) != 0u) ? (CGFloat)desc->x : 0.0,
                    ((desc->flags & ASPF_WIN_FLAG_HAS_POS) != 0u) ? (CGFloat)desc->y : 0.0,
                    (CGFloat)desc->width,
                    (CGFloat)desc->height
                );

                win = [[AspfWindow alloc] initWithContentRect:rect
                                                    styleMask:style
                                                      backing:NSBackingStoreBuffered
                                                        defer:NO];
                if (win != nil) {
                    win.releasedWhenClosed = NO;
                }
                view = [[AspfMetalView alloc] initWithFrame:NSMakeRect(0.0, 0.0, (CGFloat)desc->width, (CGFloat)desc->height)];
                delegate = [AspfWindowDelegate new];
                holder = [AspfWindowHolder new];

                if (win == nil || view == nil || delegate == nil || holder == nil) {
                    rc = ASPF_WIN_ERR_OOM;
                } else {
                    BOOL high_dpi = ((desc->flags & ASPF_WIN_FLAG_HIGH_DPI) != 0u);
                    entry->high_dpi = high_dpi ? 1u : 0u;
                    view.highDpi = high_dpi;
                    view.wantsLayer = YES;
                    rawLayer = view.layer;
                    if (rawLayer != nil && [rawLayer isKindOfClass:[CAMetalLayer class]]) {
                        metalLayer = (CAMetalLayer *)rawLayer;
                    }
                    if (metalLayer == nil) {
                        rc = ASPF_WIN_ERR_OBJC;
                    } else {
                        win.collectionBehavior = NSWindowCollectionBehaviorFullScreenNone;
                        win.acceptsMouseMovedEvents = YES;
                        win.title = title;
                        win.contentView = view;
                        win.delegate = delegate;
                        if ((desc->flags & ASPF_WIN_FLAG_HAS_POS) == 0u) {
                            [win center];
                        }
                        [view aspfSyncDrawableWithSize:rect.size];

                        holder.window = win;
                        holder.view = view;
                        holder.delegate = delegate;
                        holder.savedTitle = title;

                        if ((desc->flags & ASPF_WIN_FLAG_FULLSCREEN) != 0u) {
                            (void)aspf_win_apply_fullscreen_locked_main(entry, holder, 1);
                        }
                        if ((desc->flags & ASPF_WIN_FLAG_HIDDEN) == 0u) {
                            [win makeKeyAndOrderFront:nil];
                        }

                        entry->cached_layer_ptr = (uint64_t)(uintptr_t)(__bridge void *)metalLayer;
                        aspf_win_read_metrics_from_window(win, entry->high_dpi, entry->is_fullscreen,
                                                          &entry->cached_metrics);

                        pthread_mutex_lock(&g_win_mu);
                        aspf_win_table_ensure_locked();
                        if (g_win_free_head == ASPF_WIN_FREE_END) {
                            pthread_mutex_unlock(&g_win_mu);
                            rc = ASPF_WIN_ERR_FULL;
                        } else {
                            uint32_t idx = g_win_free_head;
                            g_win_free_head = g_win_slots[idx].next_free;
                            g_win_slots[idx].next_free = ASPF_WIN_FREE_END;
                            uint32_t gen = g_win_slots[idx].gen;
                            created_handle = aspf_win_make_handle(idx, gen);
                            entry->handle = created_handle;
                            entry->holder_cf = (void *)CFBridgingRetain(holder);
                            g_win_slots[idx].entry = entry;
                            pthread_mutex_unlock(&g_win_mu);

                            view.windowHandle = created_handle;
                            delegate.windowHandle = created_handle;
                            entry = NULL;
                            rc = ASPF_WIN_OK;
                        }
                    }
                }
            }
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_WIN_ERR_OBJC;
        }

        if (rc != ASPF_WIN_OK) {
            if (delegate != nil) {
                delegate.windowHandle = 0ULL;
            }
            if (view != nil) {
                view.windowHandle = 0ULL;
            }
            if (win != nil) {
                win.delegate = nil;
                [win orderOut:nil];
                [win close];
            }
            if (holder != nil) {
                holder.delegate = nil;
                holder.view = nil;
                holder.window = nil;
            }
            if (entry != NULL) {
                free(entry);
                entry = NULL;
            }
            created_handle = 0ULL;
        }
    }

    *out_handle = created_handle;
    return rc;
}

int32_t aspf_win_destroy(uint64_t handle) {
    if (handle == 0ULL) {
        return ASPF_WIN_ERR_INVALID;
    }
    pthread_mutex_lock(&g_win_mu);
    uint32_t idx = 0u;
    AspfWinSlot *slot = aspf_win_find_locked(handle, &idx);
    if (slot == NULL) {
        pthread_mutex_unlock(&g_win_mu);
        return ASPF_WIN_ERR_NOT_FOUND;
    }
    if (!pthread_main_np()) {
        pthread_mutex_unlock(&g_win_mu);
        return ASPF_WIN_ERR_NOT_MAIN_THREAD;
    }
    AspfWinEntry *entry = slot->entry;
    slot->entry = NULL;
    if (slot->gen < ASPF_WIN_GEN_MAX) {
        slot->gen += 1u;
        slot->next_free = g_win_free_head;
        g_win_free_head = idx;
    } else {
        /* Permanently retire slot on generation exhaustion. */
        slot->gen = ASPF_WIN_GEN_RETIRED;
        slot->next_free = ASPF_WIN_FREE_END;
    }
    pthread_mutex_unlock(&g_win_mu);

    int32_t rc = ASPF_WIN_OK;
    @autoreleasepool {
        AspfWindowHolder *holder = nil;
        AspfWindow *win = nil;
        AspfMetalView *view = nil;
        AspfWindowDelegate *delegate = nil;
        if (entry->holder_cf != NULL) {
            holder = (AspfWindowHolder *)CFBridgingRelease(entry->holder_cf);
            entry->holder_cf = NULL;
        }
        @try {
            if (entry->cursor_locked != 0u) {
                entry->cursor_locked = 0u;
                aspf_win_cursor_lock_release_one();
            }
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_WIN_ERR_OBJC;
        }
        @try {
            if (holder != nil) {
                delegate = holder.delegate;
                view = holder.view;
                win = holder.window;
                if (delegate != nil) {
                    delegate.windowHandle = 0ULL;
                }
                if (view != nil) {
                    view.windowHandle = 0ULL;
                    view.cursorLocked = NO;
                }
                if (win != nil) {
                    win.delegate = nil;
                    [win orderOut:nil];
                    [win close];
                }
                holder.delegate = nil;
                holder.view = nil;
                holder.window = nil;
            }
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_WIN_ERR_OBJC;
        }
        free(entry);
    }
    return rc;
}

int32_t aspf_win_set_title(uint64_t handle, const uint8_t *title_utf8, uint32_t title_len) {
    if ((title_len > 0u && title_utf8 == NULL) || title_len > ASPF_WIN_MAX_TITLE_LEN) {
        return ASPF_WIN_ERR_INVALID;
    }
    AspfWinEntry *entry = NULL;
    int32_t rc = aspf_win_lookup_main_entry(handle, &entry);
    if (rc != ASPF_WIN_OK) {
        return rc;
    }
    @autoreleasepool {
        NSString *title = nil;
        AspfWindowHolder *holder = nil;
        @try {
            if (title_len == 0u) {
                title = @"";
            } else {
                title = [[NSString alloc] initWithBytes:title_utf8
                                                 length:(NSUInteger)title_len
                                               encoding:NSUTF8StringEncoding];
                if (title == nil) {
                    rc = ASPF_WIN_ERR_INVALID;
                }
            }
            if (rc == ASPF_WIN_OK) {
                holder = (__bridge AspfWindowHolder *)entry->holder_cf;
                if (holder != nil && holder.window != nil) {
                    holder.savedTitle = title;
                    [holder.window setTitle:title];
                }
            }
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_WIN_ERR_OBJC;
        }
    }
    return rc;
}

int32_t aspf_win_set_visible(uint64_t handle, int32_t visible) {
    AspfWinEntry *entry = NULL;
    int32_t rc = aspf_win_lookup_main_entry(handle, &entry);
    if (rc != ASPF_WIN_OK) {
        return rc;
    }
    @autoreleasepool {
        AspfWindowHolder *holder = nil;
        @try {
            holder = (__bridge AspfWindowHolder *)entry->holder_cf;
            if (holder != nil && holder.window != nil) {
                if (visible != 0) {
                    [holder.window makeKeyAndOrderFront:nil];
                } else {
                    [holder.window orderOut:nil];
                }
            }
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_WIN_ERR_OBJC;
        }
    }
    if (rc == ASPF_WIN_OK) {
        aspf_win_sync_metrics_for_handle(handle, 0);
    }
    return rc;
}

int32_t aspf_win_set_size(uint64_t handle, uint32_t width, uint32_t height) {
    if (width == 0u || height == 0u || width > ASPF_WIN_MAX_DIM || height > ASPF_WIN_MAX_DIM) {
        return ASPF_WIN_ERR_INVALID;
    }
    AspfWinEntry *entry = NULL;
    int32_t rc = aspf_win_lookup_main_entry(handle, &entry);
    if (rc != ASPF_WIN_OK) {
        return rc;
    }
    @autoreleasepool {
        AspfWindowHolder *holder = nil;
        @try {
            holder = (__bridge AspfWindowHolder *)entry->holder_cf;
            if (holder != nil && holder.window != nil) {
                NSSize sz = NSMakeSize((CGFloat)width, (CGFloat)height);
                [holder.window setContentSize:sz];
                if (holder.view != nil) {
                    [holder.view aspfSyncDrawableWithSize:sz];
                }
            }
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_WIN_ERR_OBJC;
        }
    }
    if (rc == ASPF_WIN_OK) {
        aspf_win_sync_metrics_for_handle(handle, 0);
    }
    return rc;
}

int32_t aspf_win_set_fullscreen(uint64_t handle, int32_t fullscreen) {
    AspfWinEntry *entry = NULL;
    int32_t rc = aspf_win_lookup_main_entry(handle, &entry);
    if (rc != ASPF_WIN_OK) {
        return rc;
    }
    @autoreleasepool {
        AspfWindowHolder *holder = nil;
        @try {
            holder = (__bridge AspfWindowHolder *)entry->holder_cf;
            if (holder != nil) {
                rc = aspf_win_apply_fullscreen_locked_main(entry, holder, fullscreen);
            }
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_WIN_ERR_OBJC;
        }
    }
    if (rc == ASPF_WIN_OK) {
        aspf_win_sync_metrics_for_handle(handle, 0);
    }
    return rc;
}

int32_t aspf_win_set_cursor_lock(uint64_t handle, int32_t locked) {
    AspfWinEntry *entry = NULL;
    int32_t rc = aspf_win_lookup_main_entry(handle, &entry);
    if (rc != ASPF_WIN_OK) {
        return rc;
    }
    uint8_t want = (locked != 0) ? 1u : 0u;
    if (entry->cursor_locked == want) {
        return ASPF_WIN_OK;
    }
    @autoreleasepool {
        AspfWindowHolder *holder = nil;
        @try {
            holder = (__bridge AspfWindowHolder *)entry->holder_cf;
            if (want != 0u) {
                rc = aspf_win_cursor_lock_acquire_one();
                if (rc == ASPF_WIN_OK) {
                    entry->cursor_locked = 1u;
                    if (holder != nil && holder.view != nil) {
                        holder.view.cursorLocked = YES;
                    }
                }
            } else {
                aspf_win_cursor_lock_release_one();
                entry->cursor_locked = 0u;
                if (holder != nil && holder.view != nil) {
                    holder.view.cursorLocked = NO;
                }
            }
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_WIN_ERR_OBJC;
        }
    }
    return rc;
}

int32_t aspf_win_set_cursor_visible(int32_t visible) {
    if (!pthread_main_np()) {
        return ASPF_WIN_ERR_NOT_MAIN_THREAD;
    }
    if (!aspf_win_has_gui_session()) {
        return ASPF_WIN_ERR_NO_GUI;
    }
    int32_t rc = ASPF_WIN_OK;
    @autoreleasepool {
        @try {
            g_cursor_user_hidden = (visible == 0) ? 1u : 0u;
            aspf_win_sync_cursor_visibility();
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_WIN_ERR_OBJC;
        }
    }
    return rc;
}

int32_t aspf_win_warp_cursor(uint64_t handle, int32_t x, int32_t y) {
    AspfWinEntry *entry = NULL;
    if (handle != 0ULL) {
        int32_t rc = aspf_win_lookup_main_entry(handle, &entry);
        if (rc != ASPF_WIN_OK) {
            return rc;
        }
    } else if (!pthread_main_np()) {
        return ASPF_WIN_ERR_NOT_MAIN_THREAD;
    }
    if (!aspf_win_has_gui_session()) {
        return ASPF_WIN_ERR_NO_GUI;
    }
    int32_t rc = ASPF_WIN_OK;
    @autoreleasepool {
        AspfWindowHolder *holder = nil;
        AspfWindow *win = nil;
        AspfMetalView *view = nil;
        @try {
            CGFloat cg_x = (CGFloat)x;
            CGFloat cg_y = (CGFloat)y;
            if (entry != NULL && entry->holder_cf != NULL) {
                holder = (__bridge AspfWindowHolder *)entry->holder_cf;
                win = (holder != nil) ? holder.window : nil;
                view = (holder != nil) ? holder.view : nil;
                if (win == nil || view == nil) {
                    rc = ASPF_WIN_ERR_NOT_FOUND;
                } else {
                    double vy = [view isFlipped]
                        ? (double)y
                        : ((double)view.bounds.size.height - (double)y);
                    NSPoint win_pt = [view convertPoint:NSMakePoint((CGFloat)x, (CGFloat)vy) toView:nil];
                    NSRect scr = [win convertRectToScreen:NSMakeRect(win_pt.x, win_pt.y, 0.0, 0.0)];
                    double primary_h = aspf_win_primary_screen_height();
                    cg_x = scr.origin.x;
                    cg_y = (CGFloat)(primary_h - (double)scr.origin.y);
                }
            }
            if (rc == ASPF_WIN_OK) {
                CGError err = CGWarpMouseCursorPosition(CGPointMake(cg_x, cg_y));
                if (g_cursor_lock_count == 0u) {
                    (void)CGAssociateMouseAndMouseCursorPosition(true);
                }
                if (err != kCGErrorSuccess) {
                    rc = ASPF_WIN_ERR_OBJC;
                }
            }
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_WIN_ERR_OBJC;
        }
    }
    return rc;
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
                out_info->frame_x = aspf_win_clamp_i32((double)fr.origin.x);
                out_info->frame_y = aspf_win_clamp_i32(primary_h - ((double)fr.origin.y + (double)fr.size.height));
                out_info->frame_w = aspf_win_clamp_i32((double)fr.size.width);
                out_info->frame_h = aspf_win_clamp_i32((double)fr.size.height);
                out_info->work_x = aspf_win_clamp_i32((double)vf.origin.x);
                out_info->work_y = aspf_win_clamp_i32(primary_h - ((double)vf.origin.y + (double)vf.size.height));
                out_info->work_w = aspf_win_clamp_i32((double)vf.size.width);
                out_info->work_h = aspf_win_clamp_i32((double)vf.size.height);
                aspf_win_scale_rational((double)[sc backingScaleFactor],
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

int32_t aspf_win_get_metrics(uint64_t handle, AspfWinMetrics *out_metrics) {
    if (out_metrics == NULL || handle == 0ULL) {
        return ASPF_WIN_ERR_INVALID;
    }
    if (pthread_main_np()) {
        aspf_win_sync_metrics_for_handle(handle, 0);
    }
    pthread_mutex_lock(&g_win_mu);
    AspfWinSlot *slot = aspf_win_find_locked(handle, NULL);
    if (slot == NULL || slot->entry == NULL) {
        pthread_mutex_unlock(&g_win_mu);
        return ASPF_WIN_ERR_NOT_FOUND;
    }
    *out_metrics = slot->entry->cached_metrics;
    pthread_mutex_unlock(&g_win_mu);
    return ASPF_WIN_OK;
}

int32_t aspf_win_metal_layer(uint64_t handle, uint64_t *out_layer_ptr) {
    if (out_layer_ptr != NULL) {
        *out_layer_ptr = 0ULL;
    }
    if (out_layer_ptr == NULL || handle == 0ULL) {
        return ASPF_WIN_ERR_INVALID;
    }
    pthread_mutex_lock(&g_win_mu);
    AspfWinSlot *slot = aspf_win_find_locked(handle, NULL);
    if (slot == NULL || slot->entry == NULL) {
        pthread_mutex_unlock(&g_win_mu);
        return ASPF_WIN_ERR_NOT_FOUND;
    }
    *out_layer_ptr = slot->entry->cached_layer_ptr;
    pthread_mutex_unlock(&g_win_mu);
    return ASPF_WIN_OK;
}

int32_t aspf_win_pump_events(uint32_t max_events) {
    if (!pthread_main_np()) {
        return ASPF_WIN_ERR_NOT_MAIN_THREAD;
    }
    if (!aspf_win_has_gui_session()) {
        return ASPF_WIN_ERR_NO_GUI;
    }
    if (max_events == 0u || NSApp == nil) {
        return ASPF_WIN_OK;
    }
    int32_t rc = ASPF_WIN_OK;
    @autoreleasepool {
        NSApplication *app = nil;
        NSDate *distantPast = nil;
        NSEvent *ev = nil;
        @try {
            app = NSApp;
            distantPast = [NSDate distantPast];
            for (uint32_t i = 0u; i < max_events; ++i) {
                ev = [app nextEventMatchingMask:NSEventMaskAny
                                      untilDate:distantPast
                                         inMode:NSDefaultRunLoopMode
                                        dequeue:YES];
                if (ev == nil) {
                    break;
                }
                if (aspf_win_translate_nsevent(ev)) {
                    [app sendEvent:ev];
                }
                ev = nil;
            }
        } @catch (NSException *ex) {
            (void)ex;
            rc = ASPF_WIN_ERR_OBJC;
        }
    }
    return rc;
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
    aspf_win_ring_push(ev);
    return ASPF_WIN_OK;
}

#else /* !TARGET_OS_OSX */

uint32_t aspf_win_abi_version(void) {
    return ASPF_WIN_ABI_VERSION;
}

int32_t aspf_win_has_gui_session(void) {
    return 0;
}

int32_t aspf_win_is_main_thread(void) {
    return 0;
}

int32_t aspf_win_create(const AspfWinDesc *desc, uint64_t *out_handle) {
    (void)desc;
    if (out_handle != NULL) {
        *out_handle = 0ULL;
    }
    return ASPF_WIN_ERR_UNSUPPORTED;
}

int32_t aspf_win_destroy(uint64_t handle) {
    (void)handle;
    return ASPF_WIN_ERR_UNSUPPORTED;
}

int32_t aspf_win_set_title(uint64_t handle, const uint8_t *title_utf8, uint32_t title_len) {
    (void)handle;
    (void)title_utf8;
    (void)title_len;
    return ASPF_WIN_ERR_UNSUPPORTED;
}

int32_t aspf_win_set_visible(uint64_t handle, int32_t visible) {
    (void)handle;
    (void)visible;
    return ASPF_WIN_ERR_UNSUPPORTED;
}

int32_t aspf_win_set_size(uint64_t handle, uint32_t width, uint32_t height) {
    (void)handle;
    (void)width;
    (void)height;
    return ASPF_WIN_ERR_UNSUPPORTED;
}

int32_t aspf_win_set_fullscreen(uint64_t handle, int32_t fullscreen) {
    (void)handle;
    (void)fullscreen;
    return ASPF_WIN_ERR_UNSUPPORTED;
}

int32_t aspf_win_set_cursor_lock(uint64_t handle, int32_t locked) {
    (void)handle;
    (void)locked;
    return ASPF_WIN_ERR_UNSUPPORTED;
}

int32_t aspf_win_set_cursor_visible(int32_t visible) {
    (void)visible;
    return ASPF_WIN_ERR_UNSUPPORTED;
}

int32_t aspf_win_warp_cursor(uint64_t handle, int32_t x, int32_t y) {
    (void)handle;
    (void)x;
    (void)y;
    return ASPF_WIN_ERR_UNSUPPORTED;
}

int32_t aspf_win_clipboard_get_utf8(uint8_t *out_buf, uint32_t cap, uint32_t *out_len) {
    (void)out_buf;
    (void)cap;
    if (out_len != NULL) {
        *out_len = 0u;
    }
    return ASPF_WIN_ERR_UNSUPPORTED;
}

int32_t aspf_win_clipboard_set_utf8(const uint8_t *buf, uint32_t len) {
    (void)buf;
    (void)len;
    return ASPF_WIN_ERR_UNSUPPORTED;
}

int32_t aspf_win_clipboard_clear(void) {
    return ASPF_WIN_ERR_UNSUPPORTED;
}

int32_t aspf_win_clipboard_has_text(void) {
    return 0;
}

uint32_t aspf_win_monitor_count(void) {
    return 0u;
}

int32_t aspf_win_monitor_info(uint32_t idx, AspfWinMonitorInfo *out_info) {
    (void)idx;
    if (out_info != NULL) {
        memset(out_info, 0, sizeof(*out_info));
    }
    return ASPF_WIN_ERR_UNSUPPORTED;
}

int32_t aspf_win_get_metrics(uint64_t handle, AspfWinMetrics *out_metrics) {
    (void)handle;
    if (out_metrics != NULL) {
        memset(out_metrics, 0, sizeof(*out_metrics));
    }
    return ASPF_WIN_ERR_UNSUPPORTED;
}

int32_t aspf_win_metal_layer(uint64_t handle, uint64_t *out_layer_ptr) {
    (void)handle;
    if (out_layer_ptr != NULL) {
        *out_layer_ptr = 0ULL;
    }
    return ASPF_WIN_ERR_UNSUPPORTED;
}

int32_t aspf_win_pump_events(uint32_t max_events) {
    (void)max_events;
    return ASPF_WIN_ERR_UNSUPPORTED;
}

int32_t aspf_win_poll_events(AspfWinEvent *out_buf, uint32_t cap,
                             uint32_t *out_count, uint64_t *out_dropped) {
    (void)out_buf;
    (void)cap;
    if (out_count != NULL) {
        *out_count = 0u;
    }
    if (out_dropped != NULL) {
        *out_dropped = 0ULL;
    }
    return ASPF_WIN_ERR_UNSUPPORTED;
}

int32_t aspf_win_push_synthetic_event(const AspfWinEvent *ev) {
    (void)ev;
    return ASPF_WIN_ERR_UNSUPPORTED;
}

#endif /* TARGET_OS_OSX */
