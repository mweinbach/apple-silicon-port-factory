/*
 * Clean-room MIT/Apache-2.0 AppKit/QuartzCore windowing & input ring bridge.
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
static uint32_t        g_win_open_count = 0u;

/* Main-thread-only cursor lock refcount and balanced NSCursor visibility state. */
static uint32_t g_cursor_lock_count = 0u;
static uint8_t  g_cursor_user_hidden = 0u;
static uint8_t  g_cursor_is_hidden = 0u;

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

static inline uint64_t aspf_win_now_ns(void) {
    return aspf_win_priv_now_ns();
}

static inline void aspf_win_emit(uint64_t handle, uint32_t kind, uint32_t flags, int64_t a, int64_t b) {
    aspf_win_priv_emit(handle, kind, flags, a, b);
}

static inline int64_t aspf_win_pack_i32_pair(int32_t hi, int32_t lo) {
    uint64_t u = ((uint64_t)(uint32_t)hi << 32) | (uint64_t)(uint32_t)lo;
    return (int64_t)u;
}

static inline int64_t aspf_win_pack_u32_pair(uint32_t hi, uint32_t lo) {
    uint64_t u = ((uint64_t)hi << 32) | (uint64_t)lo;
    return (int64_t)u;
}

static inline int32_t aspf_win_clamp_i32(double v) {
    return aspf_win_priv_clamp_i32(v);
}

static inline uint32_t aspf_win_clamp_u32(double v, uint32_t hi) {
    return aspf_win_priv_clamp_u32(v, hi);
}

static inline void aspf_win_scale_rational(double scale, uint32_t *out_num, uint32_t *out_den, uint32_t *out_dpi) {
    aspf_win_priv_scale_rational(scale, out_num, out_den, out_dpi);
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
        aspf_win_priv_gcmouse_set_focused_handle(h, 1);
        aspf_win_priv_kbd_reset_event_dead_state();
        aspf_win_sync_metrics_for_handle(h, 0);
        aspf_win_emit(h, ASPF_WIN_EV_FOCUS_GAINED, 0u, 0, 0);
    }
}

- (void)windowDidResignKey:(NSNotification *)notification {
    (void)notification;
    uint64_t h = self.windowHandle;
    if (h != 0ULL) {
        aspf_win_priv_gcmouse_set_focused_handle(h, 0);
        aspf_win_priv_kbd_reset_event_dead_state();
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

- (void)windowDidChangeScreen:(NSNotification *)notification {
    uint64_t h = self.windowHandle;
    if (h == 0ULL) {
        return;
    }
    NSWindow *win = [notification.object isKindOfClass:[NSWindow class]]
        ? (NSWindow *)notification.object : nil;
    if (win != nil && [win.contentView isKindOfClass:[AspfMetalView class]]) {
        NSRect cr = [win contentRectForFrameRect:win.frame];
        [(AspfMetalView *)win.contentView aspfSyncDrawableWithSize:cr.size];
    }
    aspf_win_sync_metrics_for_handle(h, 1);
    uint32_t display_id = 0u;
    uint32_t dpi = 96u;
    uint32_t screen_w = 0u;
    uint32_t screen_h = 0u;
    if (win != nil) {
        NSScreen *sc = win.screen;
        if (sc != nil) {
            id num = [[sc deviceDescription] objectForKey:@"NSScreenNumber"];
            if ([num isKindOfClass:[NSNumber class]]) {
                display_id = [(NSNumber *)num unsignedIntValue];
            }
            uint32_t s_num = 1u;
            uint32_t s_den = 1u;
            aspf_win_scale_rational((double)[sc backingScaleFactor], &s_num, &s_den, &dpi);
            NSRect fr = [sc frame];
            screen_w = aspf_win_clamp_u32((double)fr.size.width, ASPF_WIN_MAX_DIM);
            screen_h = aspf_win_clamp_u32((double)fr.size.height, ASPF_WIN_MAX_DIM);
        }
    }
    aspf_win_emit(h, ASPF_WIN_EV_DISPLAY_CHANGED, 0u,
                  aspf_win_pack_u32_pair(display_id, dpi),
                  aspf_win_pack_u32_pair(screen_w, screen_h));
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

static inline double aspf_win_primary_screen_height(void) {
    return aspf_win_priv_primary_screen_height();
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

static void aspf_win_emit_normalized_char(uint64_t handle, uint32_t kf, uint64_t mods,
                                          uint16_t kc, int is_pure_ctrl, uint16_t ch) {
    if (ch == 0u || (ch >= 0xF700u && ch <= 0xF8FFu)) {
        return;
    }
    if (ch == 0x007Fu) {
        ch = 0x0008u; /* Backspace */
    } else if (ch == 0x0003u && (kc == 0x4Cu || !is_pure_ctrl)) {
        ch = 0x000Du; /* Keypad Enter -> CR (preserve Ctrl+C) */
    }
    aspf_win_emit(handle, ASPF_WIN_EV_CHAR, kf, (int64_t)ch, (int64_t)mods);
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
            uint16_t kc = [ev keyCode];
            aspf_win_emit(handle, ASPF_WIN_EV_KEY_DOWN, kf, (int64_t)kc, (int64_t)(uint64_t)mods);
            uint32_t kmods = 0u;
            if ((mods & NSEventModifierFlagShift) != 0u)    { kmods |= ASPF_WIN_KBD_MOD_SHIFT; }
            if ((mods & NSEventModifierFlagControl) != 0u)  { kmods |= ASPF_WIN_KBD_MOD_CTRL; }
            if ((mods & NSEventModifierFlagOption) != 0u)   { kmods |= ASPF_WIN_KBD_MOD_ALT; }
            if ((mods & NSEventModifierFlagCapsLock) != 0u) { kmods |= ASPF_WIN_KBD_MOD_CAPS; }
            if (((uint64_t)mods & 0x0040ULL) != 0ULL)       { kmods |= ASPF_WIN_KBD_MOD_ALTGR; }
            uint16_t units[ASPF_WIN_KBD_MAX_UNITS];
            uint32_t ulen = 0u;
            uint32_t ustatus = ASPF_WIN_KBD_RES_UNAVAILABLE;
            int32_t krc = aspf_win_priv_kbd_translate_event(kc, kmods, units, ASPF_WIN_KBD_MAX_UNITS, &ulen, &ustatus);
            int is_pure_ctrl = ((kmods & ASPF_WIN_KBD_MOD_CTRL) != 0u)
                && ((kmods & (ASPF_WIN_KBD_MOD_ALT | ASPF_WIN_KBD_MOD_ALTGR)) == 0u);
            if (krc == ASPF_WIN_OK && ustatus != ASPF_WIN_KBD_RES_UNAVAILABLE) {
                if (ustatus == ASPF_WIN_KBD_RES_CHARS) {
                    for (uint32_t i = 0u; i < ulen && i < ASPF_WIN_KBD_MAX_UNITS; ++i) {
                        aspf_win_emit_normalized_char(handle, kf, (uint64_t)mods, kc, is_pure_ctrl, units[i]);
                    }
                }
            } else {
                NSString *chars = [ev characters];
                if (chars != nil) {
                    NSUInteger len = [chars length];
                    for (NSUInteger i = 0u; i < len; ++i) {
                        aspf_win_emit_normalized_char(handle, kf, (uint64_t)mods, kc, is_pure_ctrl,
                                                      (uint16_t)[chars characterAtIndex:i]);
                    }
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
            if ((dx != 0 || dy != 0) && !aspf_win_priv_gcmouse_suppresses_nsevent(aspf_win_now_ns())) {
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
                            g_win_open_count += 1u;
                            pthread_mutex_unlock(&g_win_mu);

                            view.windowHandle = created_handle;
                            delegate.windowHandle = created_handle;
                            aspf_win_priv_kbd_init_main();
                            if ([win isKeyWindow]) {
                                aspf_win_priv_gcmouse_set_focused_handle(created_handle, 1);
                            }
                            if ((desc->flags & ASPF_WIN_FLAG_HIDDEN) == 0u) {
                                aspf_win_priv_gcmouse_ensure_auto_started();
                            }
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
    if (g_win_open_count > 0u) {
        g_win_open_count -= 1u;
    }
    uint32_t remaining_windows = g_win_open_count;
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
    aspf_win_priv_gcmouse_set_focused_handle(handle, 0);
    aspf_win_priv_gcmouse_set_locked_handle(handle, 0);
    if (remaining_windows == 0u) {
        aspf_win_priv_gcmouse_auto_stop_if_implicit();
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
                    if ([holder.window isMiniaturized]) {
                        [holder.window deminiaturize:nil];
                    }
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

int32_t aspf_win_restore(uint64_t handle) {
    return aspf_win_set_visible(handle, 1);
}

int32_t aspf_win_minimize(uint64_t handle) {
    AspfWinEntry *entry = NULL;
    int32_t rc = aspf_win_lookup_main_entry(handle, &entry);
    if (rc != ASPF_WIN_OK) {
        return rc;
    }
    @autoreleasepool {
        AspfWindowHolder *holder = nil;
        @try {
            holder = (__bridge AspfWindowHolder *)entry->holder_cf;
            if (holder != nil && holder.window != nil && ![holder.window isMiniaturized]) {
                [holder.window miniaturize:nil];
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
                    aspf_win_priv_gcmouse_set_locked_handle(handle, 1);
                    aspf_win_priv_gcmouse_ensure_auto_started();
                }
            } else {
                aspf_win_cursor_lock_release_one();
                entry->cursor_locked = 0u;
                if (holder != nil && holder.view != nil) {
                    holder.view.cursorLocked = NO;
                }
                aspf_win_priv_gcmouse_set_locked_handle(handle, 0);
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
    aspf_win_priv_dialogs_init_main();
    pthread_mutex_lock(&g_win_mu);
    uint32_t open_now = g_win_open_count;
    pthread_mutex_unlock(&g_win_mu);
    if (open_now > 0u) {
        aspf_win_priv_kbd_init_main();
        aspf_win_priv_gcmouse_ensure_auto_started();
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

#else /* !TARGET_OS_OSX */

/* Non-macOS stubs live in window_extras.m and window_input_ext.m. */
typedef int aspf_win_appkit_non_osx_tu_t;

#endif /* TARGET_OS_OSX */
