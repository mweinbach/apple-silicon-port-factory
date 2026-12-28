/*
 * SPDX-License-Identifier: MIT OR Apache-2.0
 *
 * Clean-room AppKit modal dialog shim for `win32_window`:
 *   - `aspf_win_dialog_browse_folder` (`NSOpenPanel`)
 *   - `aspf_win_dialog_alert` (`NSAlert`)
 *   - `aspf_win_dialog_present_task` (`NSAlert` + accessory `NSStackView`)
 *   - `aspf_win_dialog_update_task` (live update via `CFRunLoopSource` in
 *     `kCFRunLoopCommonModes` + `NSModalPanelRunLoopMode`)
 *   - `aspf_win_dialog_confirm_shutdown` (macOS `NSAlert` -> `loginwindow`
 *     confirmation dialog; iOS fire-and-forget informative `UIAlertController`)
 *
 * Threading & headless safety:
 *   - NEVER calls `dispatch_sync(dispatch_get_main_queue(), ...)`.
 *   - Uses dual `CFRunLoopSource`s registered on `CFRunLoopGetMain()` in both
 *     `kCFRunLoopCommonModes` and `NSModalPanelRunLoopMode` (matching Rust
 *     `crates/win32-rt/src/macos/appkit.rs`) so `_dispatch_main_q` stays free
 *     while `runModal` executes and live updates fire immediately inside the
 *     active modal loop.
 *   - Fails closed immediately with `ASPF_WIN_ERR_NO_GUI` whenever
 *     `ASPF_WIN_DLG_FLAG_HEADLESS` is set, `PORT_HEADLESS` is truthy, there is
 *     no active GUI session, `NSApp == nil`, or a non-main caller invokes a
 *     dialog before `aspf_win_pump_events` has armed the main run loop.
 *   - Returns `ASPF_WIN_ERR_UNSUPPORTED` on iOS (`!TARGET_OS_OSX`) and
 *     non-Apple targets without referencing AppKit.
 */

#include "window_appkit_internal.h"

#include <stdlib.h>
#include <string.h>

#if defined(__APPLE__)
#include <TargetConditionals.h>
#endif

#if defined(__APPLE__) && (TARGET_OS_OSX || TARGET_OS_IPHONE)
#include <stdatomic.h>
#include <strings.h>

static _Atomic int32_t g_shutdown_prompt_active = 0;

static int32_t aspf_dlg_env_headless(void) {
    const char *v = getenv("PORT_HEADLESS");
    if (v == NULL || v[0] == '\0') {
        return 0;
    }
    if (strcmp(v, "0") == 0 || strcasecmp(v, "false") == 0 ||
        strcasecmp(v, "no") == 0 || strcasecmp(v, "off") == 0) {
        return 0;
    }
    return 1;
}
#endif

#if defined(__APPLE__) && TARGET_OS_OSX

#import <AppKit/AppKit.h>
#import <CoreFoundation/CoreFoundation.h>
#import <Foundation/Foundation.h>

#include <pthread.h>

enum {
    ASPF_DLG_MAX_BUTTONS = 16,
    ASPF_DLG_MAX_RADIOS = 16,
    ASPF_DLG_MAX_LINKS = 16,
    ASPF_DLG_MAX_TEXT = 65536,
    ASPF_DLG_MAX_PAYLOAD = 512 * 1024,
    ASPF_DLG_MAX_TASKS = 16,
    ASPF_DLG_TD_VERSION = 1u
};

static const NSModalResponse ASPF_DLG_MODAL_NAVIGATE = -2001;
static const NSModalResponse ASPF_DLG_MODAL_CANCEL = -2002;

/* ------------------------------------------------------------------------- */
/* Headless / availability guard                                             */
/* ------------------------------------------------------------------------- */

static _Atomic int32_t g_dlg_rl_ready = 0;
static CFRunLoopRef g_dlg_main_rl = NULL;
static CFRunLoopSourceRef g_dlg_present_src = NULL;
static CFRunLoopSourceRef g_dlg_update_src = NULL;

typedef void (*AspfDlgTaskFn)(void *ctx);

typedef struct AspfDlgTaskNode {
    AspfDlgTaskFn fn;
    void *ctx;
    struct AspfDlgTaskNode *next;
} AspfDlgTaskNode;

typedef struct {
    pthread_mutex_t mu;
    AspfDlgTaskNode *head;
    AspfDlgTaskNode *tail;
    CFRunLoopSourceRef source;
} AspfDlgQueue;

static AspfDlgQueue g_dlg_present_q = { PTHREAD_MUTEX_INITIALIZER, NULL, NULL, NULL };
static AspfDlgQueue g_dlg_update_q = { PTHREAD_MUTEX_INITIALIZER, NULL, NULL, NULL };

static int32_t aspf_dlg_can_present(uint32_t flags) {
    if ((flags & ASPF_WIN_DLG_FLAG_HEADLESS) != 0u) {
        return 0;
    }
    if (aspf_dlg_env_headless() != 0) {
        return 0;
    }
    if (!aspf_win_has_gui_session()) {
        return 0;
    }
    if (NSApp == nil) {
        return 0;
    }
    if (!pthread_main_np() && atomic_load_explicit(&g_dlg_rl_ready, memory_order_acquire) == 0) {
        return 0;
    }
    return 1;
}

static int aspf_dlg_queue_push(AspfDlgQueue *q, AspfDlgTaskFn fn, void *ctx) {
    AspfDlgTaskNode *node = (AspfDlgTaskNode *)calloc(1u, sizeof(AspfDlgTaskNode));
    if (node == NULL) {
        return 0;
    }
    node->fn = fn;
    node->ctx = ctx;
    pthread_mutex_lock(&q->mu);
    CFRunLoopSourceRef src = q->source;
    if (src == NULL || g_dlg_main_rl == NULL) {
        pthread_mutex_unlock(&q->mu);
        free(node);
        return 0;
    }
    if (q->tail != NULL) {
        q->tail->next = node;
        q->tail = node;
    } else {
        q->head = node;
        q->tail = node;
    }
    pthread_mutex_unlock(&q->mu);
    CFRunLoopSourceSignal(src);
    CFRunLoopWakeUp(g_dlg_main_rl);
    return 1;
}

static void aspf_dlg_perform_one(void *info) {
    AspfDlgQueue *q = (AspfDlgQueue *)info;
    if (q == NULL) {
        return;
    }
    pthread_mutex_lock(&q->mu);
    AspfDlgTaskNode *node = q->head;
    if (node != NULL) {
        q->head = node->next;
        if (q->head == NULL) {
            q->tail = NULL;
        }
    }
    int more = (q->head != NULL) ? 1 : 0;
    CFRunLoopSourceRef src = q->source;
    pthread_mutex_unlock(&q->mu);
    if (more != 0 && src != NULL) {
        CFRunLoopSourceSignal(src);
    }
    if (node != NULL) {
        @autoreleasepool {
            @try {
                if (node->fn != NULL) {
                    node->fn(node->ctx);
                }
            } @catch (NSException *ex) {
                (void)ex;
            }
        }
        free(node);
    }
}

static void aspf_dlg_perform_all(void *info) {
    AspfDlgQueue *q = (AspfDlgQueue *)info;
    if (q == NULL) {
        return;
    }
    for (;;) {
        pthread_mutex_lock(&q->mu);
        AspfDlgTaskNode *node = q->head;
        if (node != NULL) {
            q->head = node->next;
            if (q->head == NULL) {
                q->tail = NULL;
            }
        }
        pthread_mutex_unlock(&q->mu);
        if (node == NULL) {
            break;
        }
        @autoreleasepool {
            @try {
                if (node->fn != NULL) {
                    node->fn(node->ctx);
                }
            } @catch (NSException *ex) {
                (void)ex;
            }
        }
        free(node);
    }
}

ASPF_WIN_INTERNAL void aspf_win_priv_dialogs_init_main(void) {
    if (!pthread_main_np()) {
        return;
    }
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        CFRunLoopRef rl = CFRunLoopGetMain();
        if (rl == NULL) {
            return;
        }
        CFRunLoopSourceContext pctx;
        memset(&pctx, 0, sizeof(pctx));
        pctx.info = &g_dlg_present_q;
        pctx.perform = aspf_dlg_perform_one;
        CFRunLoopSourceRef psrc = CFRunLoopSourceCreate(kCFAllocatorDefault, 0, &pctx);

        CFRunLoopSourceContext uctx;
        memset(&uctx, 0, sizeof(uctx));
        uctx.info = &g_dlg_update_q;
        uctx.perform = aspf_dlg_perform_all;
        CFRunLoopSourceRef usrc = CFRunLoopSourceCreate(kCFAllocatorDefault, 0, &uctx);

        if (psrc == NULL || usrc == NULL) {
            if (psrc != NULL) { CFRelease(psrc); }
            if (usrc != NULL) { CFRelease(usrc); }
            return;
        }
        CFRetain(rl);
        g_dlg_main_rl = rl;
        g_dlg_present_src = psrc;
        g_dlg_update_src = usrc;
        g_dlg_present_q.source = psrc;
        g_dlg_update_q.source = usrc;

        CFRunLoopAddSource(rl, psrc, kCFRunLoopCommonModes);
        CFRunLoopAddSource(rl, usrc, kCFRunLoopCommonModes);
        CFRunLoopAddSource(rl, psrc, (__bridge CFStringRef)NSModalPanelRunLoopMode);
        CFRunLoopAddSource(rl, usrc, (__bridge CFStringRef)NSModalPanelRunLoopMode);
        atomic_store_explicit(&g_dlg_rl_ready, 1, memory_order_release);
    });
}

typedef struct {
    AspfDlgTaskFn inner;
    void *inner_ctx;
    pthread_mutex_t mu;
    pthread_cond_t cv;
    int done;
} AspfDlgSyncCall;

static void aspf_dlg_sync_trampoline(void *raw) {
    AspfDlgSyncCall *sc = (AspfDlgSyncCall *)raw;
    if (sc->inner != NULL) {
        sc->inner(sc->inner_ctx);
    }
    pthread_mutex_lock(&sc->mu);
    sc->done = 1;
    pthread_cond_signal(&sc->cv);
    pthread_mutex_unlock(&sc->mu);
}

static int aspf_dlg_run_on_main_present(AspfDlgTaskFn fn, void *ctx) {
    if (pthread_main_np()) {
        aspf_win_priv_dialogs_init_main();
        @autoreleasepool {
            fn(ctx);
        }
        return 1;
    }
    AspfDlgSyncCall sc;
    sc.inner = fn;
    sc.inner_ctx = ctx;
    pthread_mutex_init(&sc.mu, NULL);
    pthread_cond_init(&sc.cv, NULL);
    sc.done = 0;
    if (aspf_dlg_queue_push(&g_dlg_present_q, aspf_dlg_sync_trampoline, &sc) == 0) {
        pthread_cond_destroy(&sc.cv);
        pthread_mutex_destroy(&sc.mu);
        return 0;
    }
    pthread_mutex_lock(&sc.mu);
    while (sc.done == 0) {
        pthread_cond_wait(&sc.cv, &sc.mu);
    }
    pthread_mutex_unlock(&sc.mu);
    pthread_cond_destroy(&sc.cv);
    pthread_mutex_destroy(&sc.mu);
    return 1;
}

/* ------------------------------------------------------------------------- */
/* Bounded binary reader & UTF-8 helper                                      */
/* ------------------------------------------------------------------------- */

typedef struct {
    const uint8_t *buf;
    size_t len;
    size_t pos;
    int err;
} AspfDlgReader;

static uint8_t dlg_rd_u8(AspfDlgReader *r) {
    if (r->err != 0 || r->pos >= r->len) {
        r->err = 1;
        return 0u;
    }
    return r->buf[r->pos++];
}

static uint32_t dlg_rd_u32(AspfDlgReader *r) {
    if (r->err != 0 || r->len - r->pos < 4u) {
        r->err = 1;
        return 0u;
    }
    const uint8_t *p = r->buf + r->pos;
    r->pos += 4u;
    return (uint32_t)p[0] |
           ((uint32_t)p[1] << 8u) |
           ((uint32_t)p[2] << 16u) |
           ((uint32_t)p[3] << 24u);
}

static NSString *dlg_nsstring_utf8(const uint8_t *bytes, size_t len) {
    if (bytes == NULL || len == 0u) {
        return @"";
    }
    if (len > ASPF_DLG_MAX_TEXT) {
        len = ASPF_DLG_MAX_TEXT;
    }
    NSString *s = [[NSString alloc] initWithBytes:bytes length:len encoding:NSUTF8StringEncoding];
    return (s != nil) ? s : @"";
}

static NSString *dlg_rd_lp32_str(AspfDlgReader *r) {
    uint32_t n = dlg_rd_u32(r);
    if (r->err != 0 || n > ASPF_DLG_MAX_TEXT || r->len - r->pos < (size_t)n) {
        r->err = 1;
        return @"";
    }
    NSString *s = dlg_nsstring_utf8(r->buf + r->pos, (size_t)n);
    r->pos += (size_t)n;
    return s;
}

static void dlg_activate_app(void) {
    NSApplication *app = NSApp;
    if (app == nil) {
        return;
    }
    if ([app activationPolicy] == NSApplicationActivationPolicyProhibited) {
        (void)[app setActivationPolicy:NSApplicationActivationPolicyRegular];
    }
    [app activate];
}

/* ------------------------------------------------------------------------- */
/* 1. Folder browser (`NSOpenPanel`)                                         */
/* ------------------------------------------------------------------------- */

typedef struct {
    uint32_t flags;
    const uint8_t *title;
    uint32_t title_len;
    uint8_t *out_buf;
    uint32_t out_cap;
    uint32_t out_len;
    int32_t rc;
} AspfBrowseCtx;

static void aspf_dlg_browse_main(void *raw) {
    AspfBrowseCtx *c = (AspfBrowseCtx *)raw;
    c->out_len = 0u;
    c->rc = ASPF_WIN_ERR_NOT_FOUND;
    @try {
        dlg_activate_app();
        NSOpenPanel *panel = [NSOpenPanel openPanel];
        if (panel == nil) {
            c->rc = ASPF_WIN_ERR_OBJC;
            return;
        }
        if (c->title != NULL && c->title_len > 0u) {
            NSString *t = dlg_nsstring_utf8(c->title, c->title_len);
            [panel setTitle:t];
            [panel setMessage:t];
        }
        [panel setCanChooseDirectories:YES];
        [panel setCanChooseFiles:((c->flags & ASPF_WIN_DLG_FLAG_INCLUDE_FILES) != 0u) ? YES : NO];
        [panel setAllowsMultipleSelection:NO];
        [panel setCanCreateDirectories:((c->flags & ASPF_WIN_DLG_FLAG_CAN_CREATE_DIRS) != 0u) ? YES : NO];
        [panel setResolvesAliases:YES];

        NSModalResponse resp = [panel runModal];
        if (resp != NSModalResponseOK) {
            c->rc = ASPF_WIN_ERR_NOT_FOUND;
            return;
        }
        NSURL *url = [panel URL];
        if (url == nil || ![url isFileURL]) {
            c->rc = ASPF_WIN_ERR_NOT_FOUND;
            return;
        }
        NSString *pstr = [url path];
        if (pstr == nil || [pstr length] == 0u) {
            c->rc = ASPF_WIN_ERR_NOT_FOUND;
            return;
        }
        NSData *utf8 = [pstr dataUsingEncoding:NSUTF8StringEncoding];
        if (utf8 == nil) {
            c->rc = ASPF_WIN_ERR_OBJC;
            return;
        }
        NSUInteger n = [utf8 length];
        if (n > (NSUInteger)ASPF_DLG_MAX_TEXT) {
            c->rc = ASPF_WIN_ERR_TOO_SMALL;
            return;
        }
        c->out_len = (uint32_t)n;
        if (n > (NSUInteger)c->out_cap || (n > 0u && c->out_buf == NULL)) {
            c->rc = ASPF_WIN_ERR_TOO_SMALL;
            return;
        }
        if (n > 0u) {
            memcpy(c->out_buf, [utf8 bytes], n);
        }
        c->rc = ASPF_WIN_OK;
    } @catch (NSException *ex) {
        (void)ex;
        c->rc = ASPF_WIN_ERR_OBJC;
    }
}

int32_t aspf_win_dialog_browse_folder(
    uint32_t flags,
    const uint8_t *title_utf8,
    uint32_t title_len,
    uint8_t *out_path_utf8,
    uint32_t out_cap,
    uint32_t *out_len
) {
    if (out_len != NULL) {
        *out_len = 0u;
    }
    if (out_len == NULL || (title_len > 0u && title_utf8 == NULL) ||
        (out_cap > 0u && out_path_utf8 == NULL)) {
        return ASPF_WIN_ERR_INVALID;
    }
    if (!aspf_dlg_can_present(flags)) {
        return ASPF_WIN_ERR_NO_GUI;
    }
    AspfBrowseCtx ctx;
    memset(&ctx, 0, sizeof(ctx));
    ctx.flags = flags;
    ctx.title = title_utf8;
    ctx.title_len = title_len;
    ctx.out_buf = out_path_utf8;
    ctx.out_cap = out_cap;
    if (aspf_dlg_run_on_main_present(aspf_dlg_browse_main, &ctx) == 0) {
        return ASPF_WIN_ERR_OOM;
    }
    *out_len = ctx.out_len;
    return ctx.rc;
}

/* ------------------------------------------------------------------------- */
/* 2. Platform alert (`NSAlert`)                                             */
/* ------------------------------------------------------------------------- */

typedef struct {
    uint32_t flags;
    const uint8_t *caption;
    uint32_t caption_len;
    const uint8_t *text;
    uint32_t text_len;
    const uint8_t *buttons;
    uint32_t buttons_len;
    uint32_t out_idx;
    int32_t rc;
} AspfAlertCtx;

static void aspf_dlg_alert_main(void *raw) {
    AspfAlertCtx *c = (AspfAlertCtx *)raw;
    c->out_idx = 0u;
    c->rc = ASPF_WIN_ERR_OBJC;
    @try {
        dlg_activate_app();
        NSAlert *alert = [[NSAlert alloc] init];
        [alert setMessageText:dlg_nsstring_utf8(c->caption, c->caption_len)];
        [alert setInformativeText:dlg_nsstring_utf8(c->text, c->text_len)];
        [alert setAlertStyle:((c->flags & ASPF_WIN_DLG_FLAG_CRITICAL) != 0u)
                                 ? NSAlertStyleCritical
                                 : NSAlertStyleInformational];

        uint32_t added = 0u;
        if (c->buttons != NULL && c->buttons_len >= 4u) {
            AspfDlgReader r = { c->buttons, c->buttons_len, 0u, 0 };
            uint32_t count = dlg_rd_u32(&r);
            if (r.err == 0 && count <= ASPF_DLG_MAX_BUTTONS) {
                for (uint32_t i = 0u; i < count; ++i) {
                    NSString *lbl = dlg_rd_lp32_str(&r);
                    if (r.err != 0) {
                        break;
                    }
                    if ([lbl length] == 0u) {
                        lbl = @"OK";
                    }
                    (void)[alert addButtonWithTitle:lbl];
                    added++;
                }
            }
        }
        if (added == 0u) {
            (void)[alert addButtonWithTitle:@"OK"];
            added = 1u;
        }
        NSModalResponse resp = [alert runModal];
        if (resp >= NSAlertFirstButtonReturn) {
            NSUInteger idx = (NSUInteger)(resp - NSAlertFirstButtonReturn);
            c->out_idx = (idx < added) ? (uint32_t)idx : (added - 1u);
        } else {
            c->out_idx = 0u;
        }
        c->rc = ASPF_WIN_OK;
    } @catch (NSException *ex) {
        (void)ex;
        c->rc = ASPF_WIN_ERR_OBJC;
    }
}

int32_t aspf_win_dialog_alert(
    uint32_t flags,
    const uint8_t *caption_utf8,
    uint32_t caption_len,
    const uint8_t *text_utf8,
    uint32_t text_len,
    const uint8_t *buttons_lp32,
    uint32_t buttons_len,
    uint32_t *out_button_index
) {
    if (out_button_index != NULL) {
        *out_button_index = 0u;
    }
    if (out_button_index == NULL ||
        (caption_len > 0u && caption_utf8 == NULL) ||
        (text_len > 0u && text_utf8 == NULL) ||
        (buttons_len > 0u && buttons_lp32 == NULL) ||
        buttons_len > ASPF_DLG_MAX_PAYLOAD) {
        return ASPF_WIN_ERR_INVALID;
    }
    if (!aspf_dlg_can_present(flags)) {
        return ASPF_WIN_ERR_NO_GUI;
    }
    AspfAlertCtx ctx;
    memset(&ctx, 0, sizeof(ctx));
    ctx.flags = flags;
    ctx.caption = caption_utf8;
    ctx.caption_len = caption_len;
    ctx.text = text_utf8;
    ctx.text_len = text_len;
    ctx.buttons = buttons_lp32;
    ctx.buttons_len = buttons_len;
    if (aspf_dlg_run_on_main_present(aspf_dlg_alert_main, &ctx) == 0) {
        return ASPF_WIN_ERR_OOM;
    }
    *out_button_index = ctx.out_idx;
    return ctx.rc;
}

/* ------------------------------------------------------------------------- */
/* 3 & 4. Task dialog (`NSAlert` + `NSStackView`) and live update            */
/* ------------------------------------------------------------------------- */

@interface AspfTaskDialogTarget : NSObject
@property (nonatomic, assign) BOOL hasRadio;
@property (nonatomic, assign) uint32_t selectedRadio;
@property (nonatomic, strong) NSMutableArray<NSButton *> *radios;
- (void)radioClicked:(id)sender;
@end

@implementation AspfTaskDialogTarget
- (void)radioClicked:(id)sender {
    NSButton *btn = (NSButton *)sender;
    NSInteger tag = [btn tag];
    if (tag >= 0) {
        self.hasRadio = YES;
        self.selectedRadio = (uint32_t)tag;
        for (NSButton *other in self.radios) {
            [other setState:(other == btn) ? NSControlStateValueOn : NSControlStateValueOff];
        }
    }
}
@end

@interface AspfActiveTaskDialog : NSObject
@property (nonatomic, assign) uint64_t sessionId;
@property (nonatomic, strong) NSAlert *alert;
@property (nonatomic, strong) NSProgressIndicator *progress;
@property (nonatomic, strong) AspfTaskDialogTarget *target;
@property (nonatomic, assign) BOOL hasVerification;
@property (nonatomic, assign) BOOL verificationEnabled;
@property (nonatomic, assign) uint32_t buttonCount;
@end

@implementation AspfActiveTaskDialog
@end

static pthread_mutex_t g_td_mu = PTHREAD_MUTEX_INITIALIZER;
static NSMutableArray<AspfActiveTaskDialog *> *g_td_active = nil;

static void td_register_active(AspfActiveTaskDialog *entry) {
    pthread_mutex_lock(&g_td_mu);
    if (g_td_active == nil) {
        g_td_active = [[NSMutableArray alloc] init];
    }
    if ([g_td_active count] < ASPF_DLG_MAX_TASKS) {
        [g_td_active addObject:entry];
    }
    pthread_mutex_unlock(&g_td_mu);
}

static void td_unregister_active(AspfActiveTaskDialog *entry) {
    pthread_mutex_lock(&g_td_mu);
    if (g_td_active != nil) {
        [g_td_active removeObjectIdenticalTo:entry];
    }
    pthread_mutex_unlock(&g_td_mu);
}

static AspfActiveTaskDialog *td_find_active(uint64_t session_id) {
    AspfActiveTaskDialog *found = nil;
    pthread_mutex_lock(&g_td_mu);
    for (AspfActiveTaskDialog *e in g_td_active) {
        if (e.sessionId == session_id) {
            found = e;
            break;
        }
    }
    pthread_mutex_unlock(&g_td_mu);
    return found;
}

typedef struct {
    uint64_t session_id;
    const uint8_t *payload;
    uint32_t payload_len;
    uint32_t out_kind;
    uint32_t out_btn;
    uint32_t out_radio;
    uint32_t out_flags;
    int32_t rc;
} AspfTaskPresentCtx;

static void td_apply_progress(NSProgressIndicator *bar, int marquee, int running,
                              uint32_t pmin, uint32_t pmax, int32_t ppos) {
    if (bar == nil) {
        return;
    }
    double lo = (double)pmin;
    double hi = (pmax > pmin) ? (double)pmax : (lo + 1.0);
    [bar setMinValue:lo];
    [bar setMaxValue:hi];
    if (marquee != 0) {
        [bar setIndeterminate:YES];
        if (running != 0) {
            [bar startAnimation:nil];
        } else {
            [bar stopAnimation:nil];
        }
    } else {
        [bar stopAnimation:nil];
        [bar setIndeterminate:NO];
        double v = (double)ppos;
        if (v < lo) { v = lo; }
        if (v > hi) { v = hi; }
        [bar setDoubleValue:v];
    }
}

static void aspf_dlg_task_present_main(void *raw) {
    AspfTaskPresentCtx *c = (AspfTaskPresentCtx *)raw;
    c->out_kind = 3u;
    c->out_btn = 0u;
    c->out_radio = 0u;
    c->out_flags = 0u;
    c->rc = ASPF_WIN_ERR_INVALID;

    AspfDlgReader r = { c->payload, c->payload_len, 0u, 0 };
    uint32_t ver = dlg_rd_u32(&r);
    uint32_t tdf = dlg_rd_u32(&r);
    uint32_t pmin = dlg_rd_u32(&r);
    uint32_t pmax = dlg_rd_u32(&r);
    int32_t ppos = (int32_t)dlg_rd_u32(&r);
    (void)dlg_rd_u32(&r); /* prog_state */
    uint32_t def_btn = dlg_rd_u32(&r);
    uint32_t cancel_btn = dlg_rd_u32(&r);
    uint32_t sel_radio = dlg_rd_u32(&r);
    NSString *caption = dlg_rd_lp32_str(&r);
    NSString *body = dlg_rd_lp32_str(&r);
    NSString *ver_text = dlg_rd_lp32_str(&r);

    if (r.err != 0 || ver != ASPF_DLG_TD_VERSION) {
        return;
    }
    uint32_t n_buttons = dlg_rd_u32(&r);
    if (r.err != 0 || n_buttons > ASPF_DLG_MAX_BUTTONS) {
        return;
    }
    NSMutableArray<NSString *> *btn_labels = [NSMutableArray arrayWithCapacity:n_buttons];
    uint8_t btn_en[ASPF_DLG_MAX_BUTTONS];
    for (uint32_t i = 0u; i < n_buttons; ++i) {
        NSString *lbl = dlg_rd_lp32_str(&r);
        uint8_t en = dlg_rd_u8(&r);
        if (r.err != 0) { return; }
        [btn_labels addObject:([lbl length] > 0u) ? lbl : @"OK"];
        btn_en[i] = en;
    }
    uint32_t n_radios = dlg_rd_u32(&r);
    if (r.err != 0 || n_radios > ASPF_DLG_MAX_RADIOS) {
        return;
    }
    NSMutableArray<NSString *> *rad_labels = [NSMutableArray arrayWithCapacity:n_radios];
    uint8_t rad_en[ASPF_DLG_MAX_RADIOS];
    for (uint32_t i = 0u; i < n_radios; ++i) {
        NSString *lbl = dlg_rd_lp32_str(&r);
        uint8_t en = dlg_rd_u8(&r);
        if (r.err != 0) { return; }
        [rad_labels addObject:lbl];
        rad_en[i] = en;
    }
    uint32_t n_links = dlg_rd_u32(&r);
    if (r.err != 0 || n_links > ASPF_DLG_MAX_LINKS) {
        return;
    }
    for (uint32_t i = 0u; i < n_links; ++i) {
        (void)dlg_rd_lp32_str(&r);
        (void)dlg_rd_lp32_str(&r);
        if (r.err != 0) { return; }
    }

    const int has_prog = (tdf & (1u << 0)) != 0u;
    const int has_def = (tdf & (1u << 1)) != 0u;
    const int has_cancel = (tdf & (1u << 2)) != 0u;
    const int allow_cancel = (tdf & (1u << 3)) != 0u;
    const int has_sel_radio = (tdf & (1u << 4)) != 0u;
    const int has_ver = (tdf & (1u << 5)) != 0u;
    const int verified = (tdf & (1u << 6)) != 0u;
    const int ver_en = (tdf & (1u << 7)) != 0u;
    const int critical = (tdf & (1u << 8)) != 0u;
    const int marquee = (tdf & (1u << 9)) != 0u;
    const int marquee_run = (tdf & (1u << 10)) != 0u;

    @try {
        dlg_activate_app();
        NSAlert *alert = [[NSAlert alloc] init];
        [alert setMessageText:caption];
        [alert setInformativeText:body];
        [alert setAlertStyle:critical ? NSAlertStyleCritical : NSAlertStyleInformational];

        if (n_buttons == 0u) {
            (void)[alert addButtonWithTitle:@"OK"];
            n_buttons = 1u;
        } else {
            for (uint32_t i = 0u; i < n_buttons; ++i) {
                NSButton *b = [alert addButtonWithTitle:[btn_labels objectAtIndex:i]];
                [b setEnabled:(btn_en[i] != 0u) ? YES : NO];
                if (has_def && i == def_btn) {
                    [b setKeyEquivalent:@"\r"];
                } else {
                    [b setKeyEquivalent:@""];
                }
                if (has_cancel && i == cancel_btn) {
                    [b setKeyEquivalent:@"\033"];
                }
            }
        }

        AspfTaskDialogTarget *target = [[AspfTaskDialogTarget alloc] init];
        target.radios = [[NSMutableArray alloc] init];
        target.hasRadio = (has_sel_radio && sel_radio < n_radios) ? YES : NO;
        target.selectedRadio = target.hasRadio ? sel_radio : 0u;

        NSProgressIndicator *bar = nil;
        if (has_prog || n_radios > 0u) {
            NSStackView *stack = [[NSStackView alloc] initWithFrame:NSMakeRect(0.0, 0.0, 360.0, 20.0)];
            [stack setOrientation:NSUserInterfaceLayoutOrientationVertical];
            [stack setAlignment:NSLayoutAttributeLeading];
            [stack setSpacing:6.0];
            if (has_prog) {
                bar = [[NSProgressIndicator alloc] initWithFrame:NSMakeRect(0.0, 0.0, 360.0, 16.0)];
                [bar setStyle:NSProgressIndicatorStyleBar];
                td_apply_progress(bar, marquee, marquee_run, pmin, pmax, ppos);
                [stack addArrangedSubview:bar];
            }
            for (uint32_t i = 0u; i < n_radios; ++i) {
                NSButton *rb = [NSButton radioButtonWithTitle:[rad_labels objectAtIndex:i]
                                                       target:target
                                                       action:@selector(radioClicked:)];
                [rb setTag:(NSInteger)i];
                [rb setEnabled:(rad_en[i] != 0u) ? YES : NO];
                [rb setState:(target.hasRadio && i == target.selectedRadio)
                                 ? NSControlStateValueOn
                                 : NSControlStateValueOff];
                [target.radios addObject:rb];
                [stack addArrangedSubview:rb];
            }
            NSSize fit = [stack fittingSize];
            [stack setFrameSize:NSMakeSize(360.0, fit.height > 20.0 ? fit.height : 20.0)];
            [alert setAccessoryView:stack];
        }

        if (has_ver) {
            [alert setShowsSuppressionButton:YES];
            NSButton *sb = [alert suppressionButton];
            if (sb != nil) {
                [sb setTitle:ver_text];
                [sb setState:verified ? NSControlStateValueOn : NSControlStateValueOff];
                [sb setEnabled:ver_en ? YES : NO];
            }
        }

        AspfActiveTaskDialog *entry = [[AspfActiveTaskDialog alloc] init];
        entry.sessionId = c->session_id;
        entry.alert = alert;
        entry.progress = bar;
        entry.target = target;
        entry.hasVerification = has_ver ? YES : NO;
        entry.verificationEnabled = ver_en ? YES : NO;
        entry.buttonCount = n_buttons;

        td_register_active(entry);
        NSModalResponse resp = [alert runModal];
        td_unregister_active(entry);

        uint32_t oflags = 0u;
        if (target.hasRadio) {
            oflags |= 1u;
            c->out_radio = target.selectedRadio;
        }
        int out_ver = verified;
        if (has_ver && ver_en && [alert suppressionButton] != nil) {
            out_ver = ([[alert suppressionButton] state] == NSControlStateValueOn) ? 1 : 0;
        }
        if (out_ver != 0) {
            oflags |= 2u;
        }
        c->out_flags = oflags;

        if (resp == ASPF_DLG_MODAL_NAVIGATE) {
            c->out_kind = 2u;
        } else if (resp == NSModalResponseAbort) {
            c->out_kind = 3u;
        } else if (resp == ASPF_DLG_MODAL_CANCEL || (resp == NSModalResponseCancel && allow_cancel)) {
            c->out_kind = 1u;
        } else if (resp >= NSAlertFirstButtonReturn) {
            NSUInteger idx = (NSUInteger)(resp - NSAlertFirstButtonReturn);
            c->out_btn = (idx < n_buttons) ? (uint32_t)idx : (n_buttons - 1u);
            c->out_kind = 0u;
        } else {
            c->out_kind = allow_cancel ? 1u : 3u;
        }
        c->rc = ASPF_WIN_OK;
    } @catch (NSException *ex) {
        (void)ex;
        c->rc = ASPF_WIN_ERR_OBJC;
    }
}

int32_t aspf_win_dialog_present_task(
    uint32_t flags,
    uint64_t session_id,
    const uint8_t *payload,
    uint32_t payload_len,
    uint32_t *out_kind,
    uint32_t *out_button_index,
    uint32_t *out_radio_index,
    uint32_t *out_flags
) {
    if (out_kind != NULL) { *out_kind = 3u; }
    if (out_button_index != NULL) { *out_button_index = 0u; }
    if (out_radio_index != NULL) { *out_radio_index = 0u; }
    if (out_flags != NULL) { *out_flags = 0u; }
    if (session_id == 0u || payload == NULL || payload_len == 0u ||
        payload_len > ASPF_DLG_MAX_PAYLOAD ||
        out_kind == NULL || out_button_index == NULL ||
        out_radio_index == NULL || out_flags == NULL) {
        return ASPF_WIN_ERR_INVALID;
    }
    if (!aspf_dlg_can_present(flags)) {
        return ASPF_WIN_ERR_NO_GUI;
    }
    AspfTaskPresentCtx ctx;
    memset(&ctx, 0, sizeof(ctx));
    ctx.session_id = session_id;
    ctx.payload = payload;
    ctx.payload_len = payload_len;
    if (aspf_dlg_run_on_main_present(aspf_dlg_task_present_main, &ctx) == 0) {
        return ASPF_WIN_ERR_OOM;
    }
    *out_kind = ctx.out_kind;
    *out_button_index = ctx.out_btn;
    *out_radio_index = ctx.out_radio;
    *out_flags = ctx.out_flags;
    return ctx.rc;
}

typedef struct {
    uint64_t session_id;
    uint32_t len;
    uint8_t *bytes;
} AspfTaskUpdateJob;

static void aspf_dlg_task_update_main(void *raw) {
    AspfTaskUpdateJob *job = (AspfTaskUpdateJob *)raw;
    if (job == NULL) {
        return;
    }
    AspfActiveTaskDialog *entry = td_find_active(job->session_id);
    if (entry != nil && job->bytes != NULL && job->len > 0u) {
        AspfDlgReader r = { job->bytes, job->len, 0u, 0 };
        uint32_t ver = dlg_rd_u32(&r);
        uint32_t uf = dlg_rd_u32(&r);
        uint32_t pmin = dlg_rd_u32(&r);
        uint32_t pmax = dlg_rd_u32(&r);
        int32_t ppos = (int32_t)dlg_rd_u32(&r);
        (void)dlg_rd_u32(&r); /* prog_state */
        uint32_t sel_radio = dlg_rd_u32(&r);
        uint32_t click_btn = dlg_rd_u32(&r);
        NSString *caption = dlg_rd_lp32_str(&r);
        NSString *text = dlg_rd_lp32_str(&r);
        uint32_t n_btn = dlg_rd_u32(&r);
        uint8_t btn_en[ASPF_DLG_MAX_BUTTONS];
        if (r.err == 0 && ver == ASPF_DLG_TD_VERSION && n_btn <= ASPF_DLG_MAX_BUTTONS) {
            for (uint32_t i = 0u; i < n_btn; ++i) { btn_en[i] = dlg_rd_u8(&r); }
            uint32_t n_rad = dlg_rd_u32(&r);
            uint8_t rad_en[ASPF_DLG_MAX_RADIOS];
            if (r.err == 0 && n_rad <= ASPF_DLG_MAX_RADIOS) {
                for (uint32_t i = 0u; i < n_rad; ++i) { rad_en[i] = dlg_rd_u8(&r); }
                if (r.err == 0) {
                    @try {
                        [entry.alert setMessageText:caption];
                        [entry.alert setInformativeText:text];
                        if ((uf & (1u << 0)) != 0u && entry.progress != nil) {
                            td_apply_progress(
                                entry.progress,
                                (uf & (1u << 6)) != 0u,
                                (uf & (1u << 7)) != 0u,
                                pmin, pmax, ppos
                            );
                        }
                        NSArray<NSButton *> *btns = [entry.alert buttons];
                        for (uint32_t i = 0u; i < n_btn && i < [btns count]; ++i) {
                            [[btns objectAtIndex:i] setEnabled:(btn_en[i] != 0u) ? YES : NO];
                        }
                        for (uint32_t i = 0u; i < n_rad && i < [entry.target.radios count]; ++i) {
                            [[entry.target.radios objectAtIndex:i] setEnabled:(rad_en[i] != 0u) ? YES : NO];
                        }
                        if ((uf & (1u << 1)) != 0u && sel_radio < [entry.target.radios count]) {
                            entry.target.hasRadio = YES;
                            entry.target.selectedRadio = sel_radio;
                            for (NSUInteger i = 0u; i < [entry.target.radios count]; ++i) {
                                [[entry.target.radios objectAtIndex:i]
                                    setState:(i == sel_radio) ? NSControlStateValueOn : NSControlStateValueOff];
                            }
                        }
                        if ((uf & (1u << 2)) != 0u && entry.hasVerification && [entry.alert suppressionButton] != nil) {
                            [[entry.alert suppressionButton]
                                setState:((uf & (1u << 3)) != 0u) ? NSControlStateValueOn : NSControlStateValueOff];
                        }
                        if ((uf & (1u << 5)) != 0u) {
                            [NSApp stopModalWithCode:ASPF_DLG_MODAL_NAVIGATE];
                        } else if ((uf & (1u << 4)) != 0u && click_btn < entry.buttonCount) {
                            [NSApp stopModalWithCode:NSAlertFirstButtonReturn + (NSModalResponse)click_btn];
                        }
                    } @catch (NSException *ex) {
                        (void)ex;
                    }
                }
            }
        }
    }
    free(job->bytes);
    free(job);
}

int32_t aspf_win_dialog_update_task(
    uint32_t flags,
    uint64_t session_id,
    const uint8_t *payload,
    uint32_t payload_len
) {
    if (session_id == 0u || payload == NULL || payload_len == 0u ||
        payload_len > ASPF_DLG_MAX_PAYLOAD) {
        return ASPF_WIN_ERR_INVALID;
    }
    if (!aspf_dlg_can_present(flags)) {
        return ASPF_WIN_ERR_NO_GUI;
    }
    AspfTaskUpdateJob *job = (AspfTaskUpdateJob *)calloc(1u, sizeof(AspfTaskUpdateJob));
    if (job == NULL) {
        return ASPF_WIN_ERR_OOM;
    }
    job->bytes = (uint8_t *)malloc(payload_len);
    if (job->bytes == NULL) {
        free(job);
        return ASPF_WIN_ERR_OOM;
    }
    memcpy(job->bytes, payload, payload_len);
    job->len = payload_len;
    job->session_id = session_id;
    if (pthread_main_np()) {
        @autoreleasepool {
            aspf_dlg_task_update_main(job);
        }
    } else {
        if (aspf_dlg_queue_push(&g_dlg_update_q, aspf_dlg_task_update_main, job) == 0) {
            free(job->bytes);
            free(job);
            return ASPF_WIN_ERR_OOM;
        }
    }
    return ASPF_WIN_OK;
}

int32_t aspf_win_dialog_is_available(uint32_t flags) {
    return aspf_dlg_can_present(flags);
}

/* ------------------------------------------------------------------------- */
/* 5. Shutdown / restart confirmation prompt (`NSAlert` -> `loginwindow`)    */
/* ------------------------------------------------------------------------- */

typedef struct {
    uint32_t reboot;
    uint32_t force;
    uint32_t reason;
    int32_t confirmed;
    int32_t rc;
} AspfShutdownPromptCtx;

static void aspf_dlg_shutdown_main(void *raw) {
    AspfShutdownPromptCtx *c = (AspfShutdownPromptCtx *)raw;
    c->confirmed = 0;
    c->rc = ASPF_WIN_ERR_OBJC;
    NSAlert *alert = nil;
    NSString *msg = nil;
    NSMutableString *info = nil;
    NSButton *cancel_btn = nil;
    NSButton *action_btn = nil;
    NSString *action_title = nil;
    @try {
        dlg_activate_app();
        alert = [[NSAlert alloc] init];
        const int is_reboot = (c->reboot != 0u);
        const int is_force = (c->force != 0u);
        msg = is_reboot ? @"Restart This Mac?" : @"Shut Down This Mac?";
        info = [NSMutableString stringWithString:
            is_reboot
                ? @"A Windows application requested to restart this Mac."
                : @"A Windows application requested to shut down this Mac."];
        if (is_force) {
            [info appendString:@" It requested that open applications be forced to close."];
        }
        if (c->reason != 0u) {
            [info appendFormat:@" (Reason: 0x%08X)", c->reason];
        }
        [alert setMessageText:msg];
        [alert setInformativeText:info];
        [alert setAlertStyle:is_force ? NSAlertStyleCritical : NSAlertStyleWarning];
        /* Button 0 is the Return-key default so pressing Return safely cancels. */
        cancel_btn = [alert addButtonWithTitle:@"Cancel"];
        [cancel_btn setKeyEquivalent:@"\r"];
        action_title = is_reboot ? @"Restart\u2026" : @"Shut Down\u2026";
        action_btn = [alert addButtonWithTitle:action_title];
        [action_btn setKeyEquivalent:@""];
        if (@available(macOS 11.0, *)) {
            [action_btn setHasDestructiveAction:YES];
        }
        NSModalResponse resp = [alert runModal];
        if (resp == NSAlertSecondButtonReturn) {
            c->confirmed = 1;
        }
        c->rc = ASPF_WIN_OK;
    } @catch (NSException *ex) {
        (void)ex;
        c->confirmed = 0;
        c->rc = ASPF_WIN_ERR_OBJC;
    }
}

static int32_t aspf_dlg_map_ae_status(int32_t code) {
    if (code == 0) {
        return ASPF_WIN_SHUTDOWN_SENT;
    }
    if (code == -1743) { /* errAEEventNotPermitted */
        return ASPF_WIN_SHUTDOWN_DENIED_TCC;
    }
    if (code == -128) { /* userCanceledErr */
        return ASPF_WIN_SHUTDOWN_CANCELLED;
    }
    return ASPF_WIN_SHUTDOWN_UNSUPPORTED;
}

int32_t aspf_win_dialog_confirm_shutdown(
    uint32_t flags,
    uint32_t reboot,
    uint32_t force,
    uint32_t reason,
    int32_t *out_outcome,
    int32_t *out_osstatus
) {
    if (out_outcome != NULL) { *out_outcome = ASPF_WIN_SHUTDOWN_NO_GUI; }
    if (out_osstatus != NULL) { *out_osstatus = 0; }
    if (out_outcome == NULL || out_osstatus == NULL) {
        return ASPF_WIN_ERR_INVALID;
    }
    if (!aspf_dlg_can_present(flags)) {
        *out_outcome = ASPF_WIN_SHUTDOWN_NO_GUI;
        return ASPF_WIN_ERR_NO_GUI;
    }
    int32_t expected = 0;
    if (!atomic_compare_exchange_strong_explicit(
            &g_shutdown_prompt_active, &expected, 1,
            memory_order_acq_rel, memory_order_acquire)) {
        *out_outcome = ASPF_WIN_SHUTDOWN_BUSY;
        return ASPF_WIN_OK;
    }
    AspfShutdownPromptCtx ctx;
    memset(&ctx, 0, sizeof(ctx));
    ctx.reboot = reboot;
    ctx.force = force;
    ctx.reason = reason;
    if (aspf_dlg_run_on_main_present(aspf_dlg_shutdown_main, &ctx) == 0) {
        atomic_store_explicit(&g_shutdown_prompt_active, 0, memory_order_release);
        *out_outcome = ASPF_WIN_SHUTDOWN_UNSUPPORTED;
        return ASPF_WIN_ERR_OOM;
    }
    if (ctx.rc != ASPF_WIN_OK) {
        atomic_store_explicit(&g_shutdown_prompt_active, 0, memory_order_release);
        *out_outcome = ASPF_WIN_SHUTDOWN_UNSUPPORTED;
        return ctx.rc;
    }
    if (ctx.confirmed == 0) {
        atomic_store_explicit(&g_shutdown_prompt_active, 0, memory_order_release);
        *out_outcome = ASPF_WIN_SHUTDOWN_CANCELLED;
        return ASPF_WIN_OK;
    }

    /* Request only loginwindow's interactive confirmation sheet ('rrst'/'rsdn'). */
    const AEEventClass ev_class = (AEEventClass)'aevt';
    const AEEventID ev_id = (reboot != 0u) ? (AEEventID)'rrst' : (AEEventID)'rsdn';
    const int on_main = pthread_main_np() != 0;
    const NSAppleEventSendOptions send_opts = on_main
        ? (NSAppleEventSendNoReply | NSAppleEventSendCanInteract)
        : (NSAppleEventSendWaitForReply | NSAppleEventSendCanInteract);
    const NSTimeInterval send_timeout = on_main ? 2.0 : 5.0;

    int32_t outcome = ASPF_WIN_SHUTDOWN_UNSUPPORTED;
    int32_t osstatus = 0;
    @autoreleasepool {
        NSAppleEventDescriptor *target = nil;
        NSAppleEventDescriptor *event = nil;
        NSAppleEventDescriptor *reply = nil;
        NSAppleEventDescriptor *err_desc = nil;
        NSError *send_err = nil;
        @try {
            target = [NSAppleEventDescriptor descriptorWithBundleIdentifier:@"com.apple.loginwindow"];
            if (target != nil) {
                event = [NSAppleEventDescriptor appleEventWithEventClass:ev_class
                                                                 eventID:ev_id
                                                        targetDescriptor:target
                                                                returnID:(AEReturnID)kAutoGenerateReturnID
                                                           transactionID:(AETransactionID)kAnyTransactionID];
            }
            if (event != nil) {
                reply = [event sendEventWithOptions:send_opts timeout:send_timeout error:&send_err];
                if (send_err == nil) {
                    int32_t reply_err = 0;
                    if (!on_main && reply != nil) {
                        err_desc = [reply paramDescriptorForKeyword:(AEKeyword)'errn'];
                        if (err_desc != nil) {
                            reply_err = [err_desc int32Value];
                        }
                    }
                    osstatus = reply_err;
                    outcome = aspf_dlg_map_ae_status(reply_err);
                } else {
                    NSInteger code = [send_err code];
                    if (code < (NSInteger)INT32_MIN) {
                        osstatus = INT32_MIN;
                    } else if (code > (NSInteger)INT32_MAX) {
                        osstatus = INT32_MAX;
                    } else {
                        osstatus = (int32_t)code;
                    }
                    outcome = aspf_dlg_map_ae_status(osstatus);
                }
            }
        } @catch (NSException *ex) {
            (void)ex;
            outcome = ASPF_WIN_SHUTDOWN_UNSUPPORTED;
        }
    }
    atomic_store_explicit(&g_shutdown_prompt_active, 0, memory_order_release);
    *out_outcome = outcome;
    *out_osstatus = osstatus;
    return ASPF_WIN_OK;
}

#else /* !(__APPLE__ && TARGET_OS_OSX) */

ASPF_WIN_INTERNAL void aspf_win_priv_dialogs_init_main(void) {}

int32_t aspf_win_dialog_browse_folder(
    uint32_t flags,
    const uint8_t *title_utf8,
    uint32_t title_len,
    uint8_t *out_path_utf8,
    uint32_t out_cap,
    uint32_t *out_len
) {
    (void)flags; (void)title_utf8; (void)title_len; (void)out_path_utf8; (void)out_cap;
    if (out_len != NULL) { *out_len = 0u; }
    return ASPF_WIN_ERR_UNSUPPORTED;
}

int32_t aspf_win_dialog_alert(
    uint32_t flags,
    const uint8_t *caption_utf8,
    uint32_t caption_len,
    const uint8_t *text_utf8,
    uint32_t text_len,
    const uint8_t *buttons_lp32,
    uint32_t buttons_len,
    uint32_t *out_button_index
) {
    (void)flags; (void)caption_utf8; (void)caption_len; (void)text_utf8; (void)text_len;
    (void)buttons_lp32; (void)buttons_len;
    if (out_button_index != NULL) { *out_button_index = 0u; }
    return ASPF_WIN_ERR_UNSUPPORTED;
}

int32_t aspf_win_dialog_present_task(
    uint32_t flags,
    uint64_t session_id,
    const uint8_t *payload,
    uint32_t payload_len,
    uint32_t *out_kind,
    uint32_t *out_button_index,
    uint32_t *out_radio_index,
    uint32_t *out_flags
) {
    (void)flags; (void)session_id; (void)payload; (void)payload_len;
    if (out_kind != NULL) { *out_kind = 3u; }
    if (out_button_index != NULL) { *out_button_index = 0u; }
    if (out_radio_index != NULL) { *out_radio_index = 0u; }
    if (out_flags != NULL) { *out_flags = 0u; }
    return ASPF_WIN_ERR_UNSUPPORTED;
}

int32_t aspf_win_dialog_update_task(
    uint32_t flags,
    uint64_t session_id,
    const uint8_t *payload,
    uint32_t payload_len
) {
    (void)flags; (void)session_id; (void)payload; (void)payload_len;
    return ASPF_WIN_ERR_UNSUPPORTED;
}

int32_t aspf_win_dialog_is_available(uint32_t flags) {
    (void)flags;
    return 0;
}

#if defined(__APPLE__) && TARGET_OS_IPHONE

#import <Foundation/Foundation.h>
#import <UIKit/UIKit.h>

int32_t aspf_win_dialog_confirm_shutdown(
    uint32_t flags,
    uint32_t reboot,
    uint32_t force,
    uint32_t reason,
    int32_t *out_outcome,
    int32_t *out_osstatus
) {
    (void)force;
    (void)reason;
    if (out_outcome != NULL) { *out_outcome = ASPF_WIN_SHUTDOWN_NO_GUI; }
    if (out_osstatus != NULL) { *out_osstatus = 0; }
    if (out_outcome == NULL || out_osstatus == NULL) {
        return ASPF_WIN_ERR_INVALID;
    }
    if ((flags & ASPF_WIN_DLG_FLAG_HEADLESS) != 0u ||
        aspf_dlg_env_headless() != 0 ||
        aspf_win_priv_host_is_attached() == 0) {
        *out_outcome = ASPF_WIN_SHUTDOWN_NO_GUI;
        return ASPF_WIN_ERR_NO_GUI;
    }
    *out_outcome = ASPF_WIN_SHUTDOWN_UNSUPPORTED;
    int32_t expected = 0;
    if (atomic_compare_exchange_strong_explicit(
            &g_shutdown_prompt_active, &expected, 1,
            memory_order_acq_rel, memory_order_acquire)) {
        const int is_reboot = (reboot != 0u);
        dispatch_async(dispatch_get_main_queue(), ^{
            NSArray<UIScene *> *scene_arr = nil;
            UIScene *scene = nil;
            UIWindowScene *active_scene = nil;
            NSArray<UIWindow *> *win_arr = nil;
            UIWindow *win = nil;
            UIWindow *key_win = nil;
            UIViewController *top_vc = nil;
            NSString *title = nil;
            UIAlertController *alert = nil;
            UIAlertAction *ok_action = nil;
            int presented = 0;
            @try {
                scene_arr = [[[UIApplication sharedApplication] connectedScenes] allObjects];
                for (NSUInteger i = 0u; i < [scene_arr count]; ++i) {
                    scene = [scene_arr objectAtIndex:i];
                    if ([scene isKindOfClass:[UIWindowScene class]] &&
                        [scene activationState] == UISceneActivationStateForegroundActive) {
                        active_scene = (UIWindowScene *)scene;
                        break;
                    }
                }
                if (active_scene != nil) {
                    if (@available(iOS 15.0, *)) {
                        key_win = [active_scene keyWindow];
                    }
                    if (key_win == nil) {
                        win_arr = [active_scene windows];
                        for (NSUInteger i = 0u; i < [win_arr count]; ++i) {
                            win = [win_arr objectAtIndex:i];
                            if ([win isKeyWindow]) {
                                key_win = win;
                                break;
                            }
                        }
                        if (key_win == nil) {
                            key_win = [win_arr firstObject];
                        }
                    }
                }
                top_vc = [key_win rootViewController];
                while (top_vc != nil && [top_vc presentedViewController] != nil) {
                    top_vc = [top_vc presentedViewController];
                }
                if (top_vc != nil &&
                    ![top_vc isKindOfClass:[UIAlertController class]] &&
                    ![top_vc isBeingDismissed] &&
                    ![top_vc isBeingPresented]) {
                    title = is_reboot ? @"Restart Requested" : @"Shut Down Requested";
                    alert = [UIAlertController
                        alertControllerWithTitle:title
                                         message:@"Apps cannot restart or shut down this device on iOS or iPadOS."
                                  preferredStyle:UIAlertControllerStyleAlert];
                    ok_action = [UIAlertAction actionWithTitle:@"OK"
                                                         style:UIAlertActionStyleDefault
                                                       handler:^(UIAlertAction *action) {
                        (void)action;
                        atomic_store_explicit(&g_shutdown_prompt_active, 0, memory_order_release);
                    }];
                    [alert addAction:ok_action];
                    [top_vc presentViewController:alert animated:YES completion:nil];
                    presented = 1;
                }
            } @catch (NSException *ex) {
                (void)ex;
                presented = 0;
            }
            if (presented == 0) {
                atomic_store_explicit(&g_shutdown_prompt_active, 0, memory_order_release);
            }
        });
    }
    return ASPF_WIN_ERR_UNSUPPORTED;
}

#else

int32_t aspf_win_dialog_confirm_shutdown(
    uint32_t flags,
    uint32_t reboot,
    uint32_t force,
    uint32_t reason,
    int32_t *out_outcome,
    int32_t *out_osstatus
) {
    (void)reboot; (void)force; (void)reason;
    if (out_outcome != NULL) { *out_outcome = ASPF_WIN_SHUTDOWN_UNSUPPORTED; }
    if (out_osstatus != NULL) { *out_osstatus = 0; }
    if (out_outcome == NULL || out_osstatus == NULL) {
        return ASPF_WIN_ERR_INVALID;
    }
    if ((flags & ASPF_WIN_DLG_FLAG_HEADLESS) != 0u) {
        *out_outcome = ASPF_WIN_SHUTDOWN_NO_GUI;
        return ASPF_WIN_ERR_NO_GUI;
    }
    return ASPF_WIN_ERR_UNSUPPORTED;
}

#endif

#endif
