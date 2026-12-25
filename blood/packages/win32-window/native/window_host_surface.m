/*
 * SPDX-License-Identifier: MIT OR Apache-2.0
 *
 * Clean-room external UIKit / host-surface and input bridge for `win32_window`.
 *
 * Compiled on both macOS and iOS (and stubbed safely on non-Apple targets) with
 * zero AppKit or UIKit header dependencies so host-surface lifecycle and input
 * routing can be unit-tested directly on macOS and linked cleanly into
 * `ios-arm64` static libraries.
 *
 * Threading:
 *   - Zero `dispatch_sync` calls anywhere.
 *   - All public and internal entrypoints are thread-safe.
 *   - `g_host_mu` is always released before calling `aspf_win_priv_emit` or
 *     `aspf_win_priv_gcmouse_set_focused_handle` to prevent lock-order inversion.
 */

#include "window_appkit_internal.h"

#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#if defined(__APPLE__)
#include <TargetConditionals.h>
#include <pthread.h>

#if !__has_feature(objc_arc)
#error "window_host_surface.m must be compiled with -fobjc-arc"
#endif

/* AppKit/UIKit modifier masks matching `win32_window/keymap.blood` (`NS_MOD_*`). */
#define ASPF_WIN_NS_MOD_CAPS    0x00010000ULL
#define ASPF_WIN_NS_MOD_SHIFT   0x00020000ULL
#define ASPF_WIN_NS_MOD_CONTROL 0x00040000ULL
#define ASPF_WIN_NS_MOD_OPTION  0x00080000ULL
#define ASPF_WIN_NS_MOD_COMMAND 0x00100000ULL

typedef struct AspfHostState {
    uint64_t metal_layer;
    uint32_t raw_width_px;
    uint32_t raw_height_px;
    uint32_t width_px;
    uint32_t height_px;
    uint32_t swapchain_w;
    uint32_t swapchain_h;
    uint32_t scale_num;
    uint32_t scale_den;
    uint32_t dpi;
    uint32_t attached;
    double   scale;
    uint8_t  last_touch_valid;
    float    last_touch_x;
    float    last_touch_y;
    uint32_t buttons_mask;
    uint32_t mod_flags;
    uint8_t  shift_bits; /* bit 0 = left (0x38), bit 1 = right (0x3C) */
    uint8_t  ctrl_bits;  /* bit 0 = left (0x3B), bit 1 = right (0x3E) */
    uint8_t  alt_bits;   /* bit 0 = left (0x3A), bit 1 = right (0x3D) */
    uint8_t  super_bits; /* bit 0 = left (0x37), bit 1 = right (0x36) */
    uint8_t  caps_down;
    uint32_t kbd_hardware;
    uint32_t kbd_software_visible;
    uint32_t kbd_software_height_px;
} AspfHostState;

static pthread_mutex_t g_host_mu = PTHREAD_MUTEX_INITIALIZER;
static AspfHostState   g_host = {
    .scale_num = 1u,
    .scale_den = 1u,
    .dpi = 96u,
    .scale = 1.0,
};

static inline uint32_t aspf_host_clamp_dim(uint32_t v) {
    if (v == 0u) {
        return 1u;
    }
    return (v > ASPF_WIN_MAX_DIM) ? ASPF_WIN_MAX_DIM : v;
}

static inline double aspf_host_sanitize_scale(double s) {
    return (isfinite(s) && s > 0.0) ? s : 1.0;
}

static inline int64_t aspf_host_pack_i32_pair(int32_t hi, int32_t lo) {
    uint64_t u = ((uint64_t)(uint32_t)hi << 32) | (uint64_t)(uint32_t)lo;
    return (int64_t)u;
}

static inline int64_t aspf_host_pack_u32_pair(uint32_t hi, uint32_t lo) {
    uint64_t u = ((uint64_t)hi << 32) | (uint64_t)lo;
    return (int64_t)u;
}

/*
 * Map a physical surface point `(x_px, y_px)` inside `(raw_w, raw_h)` through
 * `CALayerContentsGravity.resizeAspect` into `(dst_w, dst_h)` client space.
 */
static void aspf_host_map_point(float x_px, float y_px,
                                uint32_t raw_w, uint32_t raw_h,
                                uint32_t dst_w, uint32_t dst_h,
                                int32_t *out_x, int32_t *out_y) {
    if (!isfinite(x_px) || !isfinite(y_px)) {
        *out_x = 0;
        *out_y = 0;
        return;
    }
    if (raw_w == 0u || raw_h == 0u || dst_w == 0u || dst_h == 0u
        || (raw_w == dst_w && raw_h == dst_h)) {
        *out_x = aspf_win_priv_clamp_i32((double)x_px);
        *out_y = aspf_win_priv_clamp_i32((double)y_px);
        return;
    }
    double sx = (double)raw_w / (double)dst_w;
    double sy = (double)raw_h / (double)dst_h;
    double s = (sx < sy) ? sx : sy;
    double vp_w = (double)dst_w * s;
    double vp_h = (double)dst_h * s;
    double vp_x = ((double)raw_w - vp_w) * 0.5;
    double vp_y = ((double)raw_h - vp_h) * 0.5;
    double mx = ((double)x_px - vp_x) / s;
    double my = ((double)y_px - vp_y) / s;
    if (mx < 0.0) { mx = 0.0; }
    if (my < 0.0) { my = 0.0; }
    if (mx > (double)dst_w) { mx = (double)dst_w; }
    if (my > (double)dst_h) { my = (double)dst_h; }
    *out_x = aspf_win_priv_clamp_i32(mx);
    *out_y = aspf_win_priv_clamp_i32(my);
}

static uint64_t aspf_host_ns_mods_locked(void) {
    uint64_t m = 0ULL;
    if (g_host.caps_down != 0u)  { m |= ASPF_WIN_NS_MOD_CAPS; }
    if (g_host.shift_bits != 0u) { m |= ASPF_WIN_NS_MOD_SHIFT; }
    if (g_host.ctrl_bits != 0u)  { m |= ASPF_WIN_NS_MOD_CONTROL; }
    if (g_host.alt_bits != 0u)   { m |= ASPF_WIN_NS_MOD_OPTION; }
    if (g_host.super_bits != 0u) { m |= ASPF_WIN_NS_MOD_COMMAND; }
    return m;
}

static void aspf_host_update_mods_locked(uint16_t kc, int32_t down) {
    int is_down = (down != 0);
    switch (kc) {
        case 0x38u: g_host.shift_bits = is_down ? (g_host.shift_bits | 1u) : (g_host.shift_bits & (uint8_t)~1u); break;
        case 0x3Cu: g_host.shift_bits = is_down ? (g_host.shift_bits | 2u) : (g_host.shift_bits & (uint8_t)~2u); break;
        case 0x3Bu: g_host.ctrl_bits  = is_down ? (g_host.ctrl_bits | 1u)  : (g_host.ctrl_bits & (uint8_t)~1u);  break;
        case 0x3Eu: g_host.ctrl_bits  = is_down ? (g_host.ctrl_bits | 2u)  : (g_host.ctrl_bits & (uint8_t)~2u);  break;
        case 0x3Au: g_host.alt_bits   = is_down ? (g_host.alt_bits | 1u)   : (g_host.alt_bits & (uint8_t)~1u);   break;
        case 0x3Du: g_host.alt_bits   = is_down ? (g_host.alt_bits | 2u)   : (g_host.alt_bits & (uint8_t)~2u);   break;
        case 0x37u: g_host.super_bits = is_down ? (g_host.super_bits | 1u) : (g_host.super_bits & (uint8_t)~1u); break;
        case 0x36u: g_host.super_bits = is_down ? (g_host.super_bits | 2u) : (g_host.super_bits & (uint8_t)~2u); break;
        case 0x39u: g_host.caps_down  = is_down ? 1u : 0u; break;
        default: return;
    }
    uint32_t f = 0u;
    if (g_host.shift_bits != 0u) { f |= ASPF_WIN_EV_MOD_SHIFT; }
    if (g_host.ctrl_bits != 0u)  { f |= ASPF_WIN_EV_MOD_CTRL; }
    if (g_host.alt_bits != 0u)   { f |= ASPF_WIN_EV_MOD_ALT; }
    if (g_host.super_bits != 0u) { f |= ASPF_WIN_EV_MOD_SUPER; }
    if (g_host.caps_down != 0u)  { f |= ASPF_WIN_EV_MOD_CAPS; }
    g_host.mod_flags = f;
}

static void aspf_host_emit_char(uint64_t handle, uint32_t kf, uint64_t ns_mods,
                                uint16_t kc, int is_pure_ctrl, uint16_t ch) {
    if (ch == 0u || (ch >= 0xF700u && ch <= 0xF8FFu)) {
        return;
    }
    if (ch == 0x007Fu) {
        ch = 0x0008u;
    } else if (ch == 0x0003u && (kc == 0x4Cu || !is_pure_ctrl)) {
        ch = 0x000Du;
    }
    aspf_win_priv_emit(handle, ASPF_WIN_EV_CHAR, kf, (int64_t)ch, (int64_t)ns_mods);
}

/* Map US-layout ASCII byte (0x00..0x7F) to macOS `kVK_*` keycode, or -1 if none. */
static int32_t aspf_host_ascii_to_mac(uint32_t cp) {
    static const int8_t k_lower[26] = {
        0x00, 0x0B, 0x08, 0x02, 0x0E, 0x03, 0x05, 0x04, 0x22,
        0x26, 0x28, 0x25, 0x2E, 0x2D, 0x1F, 0x23, 0x0C, 0x0F,
        0x01, 0x11, 0x20, 0x09, 0x0D, 0x07, 0x10, 0x06,
    };
    if (cp >= 'a' && cp <= 'z') { return (int32_t)k_lower[cp - 'a']; }
    if (cp >= 'A' && cp <= 'Z') { return (int32_t)k_lower[cp - 'A']; }
    switch (cp) {
        case '1': case '!': return 0x12;
        case '2': case '@': return 0x13;
        case '3': case '#': return 0x14;
        case '4': case '$': return 0x15;
        case '5': case '%': return 0x17;
        case '6': case '^': return 0x16;
        case '7': case '&': return 0x1A;
        case '8': case '*': return 0x1C;
        case '9': case '(': return 0x19;
        case '0': case ')': return 0x1D;
        case '\r':          return 0x24;
        case '\t':          return 0x30;
        case ' ':           return 0x31;
        case '\b':          return 0x33;
        case 0x1Bu:         return 0x35;
        case '-': case '_': return 0x1B;
        case '=': case '+': return 0x18;
        case '[': case '{': return 0x21;
        case ']': case '}': return 0x1E;
        case '\\': case '|': return 0x2A;
        case ';': case ':': return 0x29;
        case '\'': case '"': return 0x27;
        case '`': case '~': return 0x32;
        case ',': case '<': return 0x2B;
        case '.': case '>': return 0x2F;
        case '/': case '?': return 0x2C;
        default:            return -1;
    }
}

/* Decode one UTF-8 scalar value starting at `utf8[*pos]`. Returns 0 on invalid sequence. */
static int aspf_host_next_utf8(const uint8_t *utf8, uint32_t len, uint32_t *pos, uint32_t *out_cp) {
    uint32_t i = *pos;
    if (i >= len) {
        return 0;
    }
    uint8_t b0 = utf8[i];
    if (b0 < 0x80u) {
        *pos = i + 1u;
        *out_cp = (uint32_t)b0;
        return 1;
    }
    if ((b0 & 0xE0u) == 0xC0u) {
        if (i + 1u >= len) { return 0; }
        uint8_t b1 = utf8[i + 1u];
        if ((b1 & 0xC0u) != 0x80u) { return 0; }
        uint32_t cp = ((uint32_t)(b0 & 0x1Fu) << 6) | (uint32_t)(b1 & 0x3Fu);
        if (cp < 0x80u) { return 0; }
        *pos = i + 2u;
        *out_cp = cp;
        return 1;
    }
    if ((b0 & 0xF0u) == 0xE0u) {
        if (i + 2u >= len) { return 0; }
        uint8_t b1 = utf8[i + 1u];
        uint8_t b2 = utf8[i + 2u];
        if ((b1 & 0xC0u) != 0x80u || (b2 & 0xC0u) != 0x80u) { return 0; }
        uint32_t cp = ((uint32_t)(b0 & 0x0Fu) << 12)
                    | ((uint32_t)(b1 & 0x3Fu) << 6)
                    | (uint32_t)(b2 & 0x3Fu);
        if (cp < 0x800u || (cp >= 0xD800u && cp <= 0xDFFFu)) { return 0; }
        *pos = i + 3u;
        *out_cp = cp;
        return 1;
    }
    if ((b0 & 0xF8u) == 0xF0u) {
        if (i + 3u >= len) { return 0; }
        uint8_t b1 = utf8[i + 1u];
        uint8_t b2 = utf8[i + 2u];
        uint8_t b3 = utf8[i + 3u];
        if ((b1 & 0xC0u) != 0x80u || (b2 & 0xC0u) != 0x80u || (b3 & 0xC0u) != 0x80u) {
            return 0;
        }
        uint32_t cp = ((uint32_t)(b0 & 0x07u) << 18)
                    | ((uint32_t)(b1 & 0x3Fu) << 12)
                    | ((uint32_t)(b2 & 0x3Fu) << 6)
                    | (uint32_t)(b3 & 0x3Fu);
        if (cp < 0x10000u || cp > 0x10FFFFu) { return 0; }
        *pos = i + 4u;
        *out_cp = cp;
        return 1;
    }
    return 0;
}

/* ------------------------------------------------------------------------- */
/* Internal queries used by iOS entrypoints in window_extras.m               */
/* ------------------------------------------------------------------------- */

ASPF_WIN_INTERNAL int32_t aspf_win_priv_host_is_attached(void) {
    pthread_mutex_lock(&g_host_mu);
    int32_t ok = (g_host.attached != 0u) ? 1 : 0;
    pthread_mutex_unlock(&g_host_mu);
    return ok;
}

ASPF_WIN_INTERNAL int32_t aspf_win_priv_host_get_metrics(AspfWinMetrics *out_metrics) {
    if (out_metrics == NULL) {
        return ASPF_WIN_ERR_INVALID;
    }
    memset(out_metrics, 0, sizeof(*out_metrics));
    pthread_mutex_lock(&g_host_mu);
    if (g_host.attached == 0u) {
        pthread_mutex_unlock(&g_host_mu);
        return ASPF_WIN_ERR_NOT_FOUND;
    }
    out_metrics->client_w = g_host.width_px;
    out_metrics->client_h = g_host.height_px;
    out_metrics->backing_w = g_host.raw_width_px;
    out_metrics->backing_h = g_host.raw_height_px;
    out_metrics->scale_num = g_host.scale_num;
    out_metrics->scale_den = g_host.scale_den;
    out_metrics->dpi = g_host.dpi;
    out_metrics->is_focused = 1u;
    out_metrics->is_minimized = 0u;
    out_metrics->is_fullscreen = 1u;
    out_metrics->is_visible = 1u;
    out_metrics->reserved = 0u;
    pthread_mutex_unlock(&g_host_mu);
    return ASPF_WIN_OK;
}

ASPF_WIN_INTERNAL int32_t aspf_win_priv_host_get_metal_layer(uint64_t *out_layer_ptr) {
    if (out_layer_ptr == NULL) {
        return ASPF_WIN_ERR_INVALID;
    }
    *out_layer_ptr = 0ULL;
    pthread_mutex_lock(&g_host_mu);
    if (g_host.attached == 0u) {
        pthread_mutex_unlock(&g_host_mu);
        return ASPF_WIN_ERR_NOT_FOUND;
    }
    *out_layer_ptr = g_host.metal_layer;
    pthread_mutex_unlock(&g_host_mu);
    return ASPF_WIN_OK;
}

ASPF_WIN_INTERNAL int32_t aspf_win_priv_host_get_monitor_info(AspfWinMonitorInfo *out_info) {
    if (out_info == NULL) {
        return ASPF_WIN_ERR_INVALID;
    }
    memset(out_info, 0, sizeof(*out_info));
    pthread_mutex_lock(&g_host_mu);
    if (g_host.attached == 0u) {
        pthread_mutex_unlock(&g_host_mu);
        return ASPF_WIN_ERR_NOT_FOUND;
    }
    out_info->frame_w = (int32_t)g_host.width_px;
    out_info->frame_h = (int32_t)g_host.height_px;
    out_info->work_w = (int32_t)g_host.width_px;
    out_info->work_h = (int32_t)g_host.height_px;
    out_info->scale_num = g_host.scale_num;
    out_info->scale_den = g_host.scale_den;
    out_info->dpi = g_host.dpi;
    out_info->is_primary = 1u;
    pthread_mutex_unlock(&g_host_mu);
    static const char k_name[] = "Host Display";
    size_t n = sizeof(k_name) - 1u;
    memcpy(out_info->name_utf8, k_name, n);
    out_info->name_utf8[n] = 0u;
    out_info->name_len = (uint32_t)n;
    return ASPF_WIN_OK;
}

/* ------------------------------------------------------------------------- */
/* Public C ABI                                                              */
/* ------------------------------------------------------------------------- */

void aspf_win_host_attach_surface(uint64_t metal_layer, uint32_t width_px,
                                  uint32_t height_px, double scale) {
    if (metal_layer == 0ULL) {
        aspf_win_host_detach_surface();
        return;
    }
    uint32_t w = aspf_host_clamp_dim(width_px);
    uint32_t h = aspf_host_clamp_dim(height_px);
    double s = aspf_host_sanitize_scale(scale);
    uint32_t s_num = 1u;
    uint32_t s_den = 1u;
    uint32_t dpi = 96u;
    aspf_win_priv_scale_rational(s, &s_num, &s_den, &dpi);

    pthread_mutex_lock(&g_host_mu);
    g_host.metal_layer = metal_layer;
    g_host.raw_width_px = w;
    g_host.raw_height_px = h;
    g_host.width_px = w;
    g_host.height_px = h;
    g_host.scale = s;
    g_host.scale_num = s_num;
    g_host.scale_den = s_den;
    g_host.dpi = dpi;
    g_host.attached = 1u;
    g_host.last_touch_valid = 0u;
    g_host.buttons_mask = 0u;
    pthread_mutex_unlock(&g_host_mu);

    aspf_win_priv_gcmouse_set_focused_handle(ASPF_WIN_HOST_SURFACE_HANDLE, 1);
    aspf_win_priv_emit(ASPF_WIN_HOST_SURFACE_HANDLE, ASPF_WIN_EV_RESIZE, 0u,
                       (int64_t)w, (int64_t)h);
    aspf_win_priv_emit(ASPF_WIN_HOST_SURFACE_HANDLE, ASPF_WIN_EV_FOCUS_GAINED, 0u, 0, 0);
}

void aspf_win_host_resize_surface(uint32_t width_px, uint32_t height_px, double scale) {
    uint32_t w = aspf_host_clamp_dim(width_px);
    uint32_t h = aspf_host_clamp_dim(height_px);
    double s = aspf_host_sanitize_scale(scale);
    uint32_t s_num = 1u;
    uint32_t s_den = 1u;
    uint32_t dpi = 96u;
    aspf_win_priv_scale_rational(s, &s_num, &s_den, &dpi);

    int size_changed = 0;
    int dpi_changed = 0;
    int is_attached = 0;

    pthread_mutex_lock(&g_host_mu);
    size_changed = (g_host.width_px != w || g_host.height_px != h);
    dpi_changed = (g_host.dpi != dpi || g_host.scale_num != s_num || g_host.scale_den != s_den);
    int any_changed = size_changed || dpi_changed || fabs(g_host.scale - s) > 1e-4;
    if (any_changed) {
        g_host.raw_width_px = w;
        g_host.raw_height_px = h;
        g_host.width_px = w;
        g_host.height_px = h;
        g_host.scale = s;
        g_host.scale_num = s_num;
        g_host.scale_den = s_den;
        g_host.dpi = dpi;
    }
    is_attached = (g_host.attached != 0u);
    pthread_mutex_unlock(&g_host_mu);

    if (!is_attached || !any_changed) {
        return;
    }
    if (size_changed) {
        aspf_win_priv_emit(ASPF_WIN_HOST_SURFACE_HANDLE, ASPF_WIN_EV_RESIZE, 0u,
                           (int64_t)w, (int64_t)h);
    }
    if (dpi_changed) {
        aspf_win_priv_emit(ASPF_WIN_HOST_SURFACE_HANDLE, ASPF_WIN_EV_DPI_CHANGED, 0u,
                           (int64_t)dpi, aspf_host_pack_u32_pair(s_num, s_den));
    }
}

void aspf_win_host_detach_surface(void) {
    int was_attached = 0;
    pthread_mutex_lock(&g_host_mu);
    was_attached = (g_host.attached != 0u);
    g_host.metal_layer = 0ULL;
    g_host.attached = 0u;
    g_host.swapchain_w = 0u;
    g_host.swapchain_h = 0u;
    g_host.last_touch_valid = 0u;
    g_host.buttons_mask = 0u;
    pthread_mutex_unlock(&g_host_mu);

    if (was_attached) {
        aspf_win_priv_gcmouse_set_focused_handle(ASPF_WIN_HOST_SURFACE_HANDLE, 0);
        aspf_win_priv_emit(ASPF_WIN_HOST_SURFACE_HANDLE, ASPF_WIN_EV_FOCUS_LOST, 0u, 0, 0);
    }
}

void aspf_win_host_set_swapchain_size(uint32_t width_px, uint32_t height_px) {
    pthread_mutex_lock(&g_host_mu);
    if (width_px == 0u || height_px == 0u) {
        g_host.swapchain_w = 0u;
        g_host.swapchain_h = 0u;
    } else {
        g_host.swapchain_w = (width_px > ASPF_WIN_MAX_DIM) ? ASPF_WIN_MAX_DIM : width_px;
        g_host.swapchain_h = (height_px > ASPF_WIN_MAX_DIM) ? ASPF_WIN_MAX_DIM : height_px;
    }
    pthread_mutex_unlock(&g_host_mu);
}

int32_t aspf_win_host_surface_state(AspfWinHostSurface *out_state) {
    if (out_state == NULL) {
        return ASPF_WIN_ERR_INVALID;
    }
    pthread_mutex_lock(&g_host_mu);
    out_state->handle = (g_host.attached != 0u) ? ASPF_WIN_HOST_SURFACE_HANDLE : 0ULL;
    out_state->metal_layer = g_host.metal_layer;
    out_state->raw_width_px = g_host.raw_width_px;
    out_state->raw_height_px = g_host.raw_height_px;
    out_state->width_px = g_host.width_px;
    out_state->height_px = g_host.height_px;
    out_state->swapchain_w = g_host.swapchain_w;
    out_state->swapchain_h = g_host.swapchain_h;
    out_state->scale_num = g_host.scale_num;
    out_state->scale_den = g_host.scale_den;
    out_state->dpi = g_host.dpi;
    out_state->attached = g_host.attached;
    out_state->scale = g_host.scale;
    pthread_mutex_unlock(&g_host_mu);
    return ASPF_WIN_OK;
}

void aspf_win_host_touch_event(uint32_t phase, float x_px, float y_px) {
    if (phase > ASPF_WIN_TOUCH_CANCELLED || !isfinite(x_px) || !isfinite(y_px)) {
        return;
    }
    int is_attached = 0;
    int32_t mx = 0;
    int32_t my = 0;
    int32_t dx = 0;
    int32_t dy = 0;
    uint32_t flags_before = 0u;
    uint32_t flags_after = 0u;

    pthread_mutex_lock(&g_host_mu);
    if (g_host.attached != 0u) {
        is_attached = 1;
        uint32_t dst_w = (g_host.swapchain_w != 0u) ? g_host.swapchain_w : g_host.width_px;
        uint32_t dst_h = (g_host.swapchain_h != 0u) ? g_host.swapchain_h : g_host.height_px;
        aspf_host_map_point(x_px, y_px, g_host.raw_width_px, g_host.raw_height_px,
                            dst_w, dst_h, &mx, &my);
        double s = (g_host.scale >= 1.0) ? g_host.scale : 1.0;
        if (phase == ASPF_WIN_TOUCH_MOVED && g_host.last_touch_valid != 0u) {
            dx = aspf_win_priv_clamp_i32((double)(x_px - g_host.last_touch_x) / s);
            dy = aspf_win_priv_clamp_i32((double)(y_px - g_host.last_touch_y) / s);
        }
        if (phase == ASPF_WIN_TOUCH_BEGAN || phase == ASPF_WIN_TOUCH_MOVED) {
            g_host.last_touch_valid = 1u;
            g_host.last_touch_x = x_px;
            g_host.last_touch_y = y_px;
        } else {
            g_host.last_touch_valid = 0u;
        }
        flags_before = g_host.buttons_mask | g_host.mod_flags;
        if (phase == ASPF_WIN_TOUCH_BEGAN) {
            g_host.buttons_mask |= ASPF_WIN_EV_BTN_LEFT;
        } else if (phase == ASPF_WIN_TOUCH_ENDED || phase == ASPF_WIN_TOUCH_CANCELLED) {
            g_host.buttons_mask &= ~ASPF_WIN_EV_BTN_LEFT;
        }
        flags_after = g_host.buttons_mask | g_host.mod_flags;
    }
    pthread_mutex_unlock(&g_host_mu);

    if (!is_attached) {
        return;
    }
    if (phase == ASPF_WIN_TOUCH_BEGAN) {
        aspf_win_priv_emit(ASPF_WIN_HOST_SURFACE_HANDLE, ASPF_WIN_EV_MOUSE_MOVE,
                           flags_before, (int64_t)mx, (int64_t)my);
        aspf_win_priv_emit(ASPF_WIN_HOST_SURFACE_HANDLE, ASPF_WIN_EV_MOUSE_BUTTON,
                           flags_after | ASPF_WIN_EV_FLAG_DOWN,
                           (int64_t)ASPF_WIN_BTN_LEFT, aspf_host_pack_i32_pair(mx, my));
    } else if (phase == ASPF_WIN_TOUCH_MOVED) {
        if (dx != 0 || dy != 0) {
            aspf_win_priv_emit(ASPF_WIN_HOST_SURFACE_HANDLE, ASPF_WIN_EV_MOUSE_RAW_DELTA,
                               flags_after, (int64_t)dx, (int64_t)dy);
        }
        aspf_win_priv_emit(ASPF_WIN_HOST_SURFACE_HANDLE, ASPF_WIN_EV_MOUSE_MOVE,
                           flags_after, (int64_t)mx, (int64_t)my);
    } else {
        aspf_win_priv_emit(ASPF_WIN_HOST_SURFACE_HANDLE, ASPF_WIN_EV_MOUSE_MOVE,
                           flags_before, (int64_t)mx, (int64_t)my);
        aspf_win_priv_emit(ASPF_WIN_HOST_SURFACE_HANDLE, ASPF_WIN_EV_MOUSE_BUTTON,
                           flags_after,
                           (int64_t)ASPF_WIN_BTN_LEFT, aspf_host_pack_i32_pair(mx, my));
    }
}

void aspf_win_host_mouse_button(uint32_t button, int32_t down, float x_px, float y_px) {
    if (!isfinite(x_px) || !isfinite(y_px)) {
        return;
    }
    uint32_t btn = ASPF_WIN_BTN_LEFT;
    uint32_t bit = ASPF_WIN_EV_BTN_LEFT;
    if (button == ASPF_WIN_BTN_RIGHT) {
        btn = ASPF_WIN_BTN_RIGHT;
        bit = ASPF_WIN_EV_BTN_RIGHT;
    } else if (button == ASPF_WIN_BTN_MIDDLE) {
        btn = ASPF_WIN_BTN_MIDDLE;
        bit = ASPF_WIN_EV_BTN_MIDDLE;
    }

    int is_attached = 0;
    int32_t mx = 0;
    int32_t my = 0;
    uint32_t flags_before = 0u;
    uint32_t flags_after = 0u;

    pthread_mutex_lock(&g_host_mu);
    if (g_host.attached != 0u) {
        is_attached = 1;
        uint32_t dst_w = (g_host.swapchain_w != 0u) ? g_host.swapchain_w : g_host.width_px;
        uint32_t dst_h = (g_host.swapchain_h != 0u) ? g_host.swapchain_h : g_host.height_px;
        aspf_host_map_point(x_px, y_px, g_host.raw_width_px, g_host.raw_height_px,
                            dst_w, dst_h, &mx, &my);
        flags_before = g_host.buttons_mask | g_host.mod_flags;
        if (down != 0) {
            g_host.buttons_mask |= bit;
        } else {
            g_host.buttons_mask &= ~bit;
        }
        flags_after = g_host.buttons_mask | g_host.mod_flags;
    }
    pthread_mutex_unlock(&g_host_mu);

    if (!is_attached) {
        return;
    }
    aspf_win_priv_emit(ASPF_WIN_HOST_SURFACE_HANDLE, ASPF_WIN_EV_MOUSE_MOVE,
                       flags_before, (int64_t)mx, (int64_t)my);
    uint32_t bf = flags_after | ((down != 0) ? ASPF_WIN_EV_FLAG_DOWN : 0u);
    aspf_win_priv_emit(ASPF_WIN_HOST_SURFACE_HANDLE, ASPF_WIN_EV_MOUSE_BUTTON,
                       bf, (int64_t)btn, aspf_host_pack_i32_pair(mx, my));
}

void aspf_win_host_scroll_wheel(float x_px, float y_px, int32_t delta_y, int32_t delta_x) {
    if ((delta_y == 0 && delta_x == 0) || !isfinite(x_px) || !isfinite(y_px)) {
        return;
    }
    int is_attached = 0;
    int32_t mx = 0;
    int32_t my = 0;
    uint32_t flags = 0u;

    pthread_mutex_lock(&g_host_mu);
    if (g_host.attached != 0u) {
        is_attached = 1;
        uint32_t dst_w = (g_host.swapchain_w != 0u) ? g_host.swapchain_w : g_host.width_px;
        uint32_t dst_h = (g_host.swapchain_h != 0u) ? g_host.swapchain_h : g_host.height_px;
        aspf_host_map_point(x_px, y_px, g_host.raw_width_px, g_host.raw_height_px,
                            dst_w, dst_h, &mx, &my);
        flags = g_host.buttons_mask | g_host.mod_flags;
    }
    pthread_mutex_unlock(&g_host_mu);

    if (!is_attached) {
        return;
    }
    aspf_win_priv_emit(ASPF_WIN_HOST_SURFACE_HANDLE, ASPF_WIN_EV_MOUSE_MOVE,
                       flags, (int64_t)mx, (int64_t)my);
    /* Emit vertical and horizontal wheel events separately so `event_to_win32` keeps both. */
    if (delta_y != 0) {
        aspf_win_priv_emit(ASPF_WIN_HOST_SURFACE_HANDLE, ASPF_WIN_EV_MOUSE_WHEEL,
                           flags, (int64_t)delta_y, 0);
    }
    if (delta_x != 0) {
        aspf_win_priv_emit(ASPF_WIN_HOST_SURFACE_HANDLE, ASPF_WIN_EV_MOUSE_WHEEL,
                           flags, 0, (int64_t)delta_x);
    }
}

void aspf_win_host_key_event(uint16_t mac_keycode, int32_t down, int32_t repeat,
                             uint16_t utf16_char) {
    uint64_t handle = 0ULL;
    uint32_t flags = 0u;
    uint64_t ns_mods = 0ULL;
    int is_pure_ctrl = 0;

    pthread_mutex_lock(&g_host_mu);
    aspf_host_update_mods_locked(mac_keycode, down);
    handle = (g_host.attached != 0u) ? ASPF_WIN_HOST_SURFACE_HANDLE : 0ULL;
    flags = g_host.buttons_mask | g_host.mod_flags;
    ns_mods = aspf_host_ns_mods_locked();
    is_pure_ctrl = (g_host.ctrl_bits != 0u && g_host.alt_bits == 0u);
    pthread_mutex_unlock(&g_host_mu);

    if (down != 0) {
        uint32_t kf = flags | ((repeat != 0) ? ASPF_WIN_EV_FLAG_REPEAT : 0u);
        aspf_win_priv_emit(handle, ASPF_WIN_EV_KEY_DOWN, kf, (int64_t)mac_keycode, (int64_t)ns_mods);
        if (utf16_char != 0u) {
            aspf_host_emit_char(handle, kf, ns_mods, mac_keycode, is_pure_ctrl, utf16_char);
        }
    } else {
        aspf_win_priv_emit(handle, ASPF_WIN_EV_KEY_UP, flags, (int64_t)mac_keycode, (int64_t)ns_mods);
    }
}

void aspf_win_host_text_input(const uint8_t *utf8, uint32_t len) {
    if (utf8 == NULL || len == 0u) {
        return;
    }
    if (len > ASPF_WIN_MAX_TEXT_INPUT_LEN) {
        len = ASPF_WIN_MAX_TEXT_INPUT_LEN;
    }

    uint64_t handle = 0ULL;
    uint32_t flags = 0u;
    uint64_t ns_mods = 0ULL;
    pthread_mutex_lock(&g_host_mu);
    handle = (g_host.attached != 0u) ? ASPF_WIN_HOST_SURFACE_HANDLE : 0ULL;
    flags = g_host.buttons_mask | g_host.mod_flags;
    ns_mods = aspf_host_ns_mods_locked();
    pthread_mutex_unlock(&g_host_mu);

    uint32_t pos = 0u;
    while (pos < len) {
        uint32_t cp = 0u;
        if (!aspf_host_next_utf8(utf8, len, &pos, &cp)) {
            break;
        }
        if (cp == 0u) {
            continue;
        }
        if (cp == '\n') {
            cp = '\r';
        }
        int32_t mac = (cp < 0x80u) ? aspf_host_ascii_to_mac(cp) : -1;
        if (mac >= 0) {
            uint16_t kc = (uint16_t)mac;
            aspf_win_priv_emit(handle, ASPF_WIN_EV_KEY_DOWN, flags, (int64_t)kc, (int64_t)ns_mods);
            aspf_host_emit_char(handle, flags, ns_mods, kc, 0, (uint16_t)cp);
            aspf_win_priv_emit(handle, ASPF_WIN_EV_KEY_UP, flags, (int64_t)kc, (int64_t)ns_mods);
        } else if (cp <= 0xFFFFu) {
            aspf_host_emit_char(handle, flags, ns_mods, 0u, 0, (uint16_t)cp);
        } else {
            uint32_t v = cp - 0x10000u;
            uint16_t hi = (uint16_t)(0xD800u | (v >> 10));
            uint16_t lo = (uint16_t)(0xDC00u | (v & 0x3FFu));
            aspf_win_priv_emit(handle, ASPF_WIN_EV_CHAR, flags, (int64_t)hi, (int64_t)ns_mods);
            aspf_win_priv_emit(handle, ASPF_WIN_EV_CHAR, flags, (int64_t)lo, (int64_t)ns_mods);
        }
    }
}

void aspf_win_host_set_keyboard_state(int32_t hardware_connected, int32_t software_visible,
                                      uint32_t software_height_px) {
    uint32_t hw = (hardware_connected != 0) ? 1u : 0u;
    uint32_t sw = (software_visible != 0) ? 1u : 0u;
    uint32_t hp = (sw != 0u) ? software_height_px : 0u;
    pthread_mutex_lock(&g_host_mu);
    g_host.kbd_hardware = hw;
    g_host.kbd_software_visible = sw;
    g_host.kbd_software_height_px = hp;
    pthread_mutex_unlock(&g_host_mu);
}

int32_t aspf_win_host_get_keyboard_state(AspfWinKeyboardState *out_state) {
    if (out_state == NULL) {
        return ASPF_WIN_ERR_INVALID;
    }
    pthread_mutex_lock(&g_host_mu);
    out_state->hardware_connected = g_host.kbd_hardware;
    out_state->software_visible = g_host.kbd_software_visible;
    out_state->software_height_px = g_host.kbd_software_height_px;
    out_state->reserved = 0u;
    pthread_mutex_unlock(&g_host_mu);
    return ASPF_WIN_OK;
}

#else /* !__APPLE__ */

ASPF_WIN_INTERNAL int32_t aspf_win_priv_host_is_attached(void) { return 0; }
ASPF_WIN_INTERNAL int32_t aspf_win_priv_host_get_metrics(AspfWinMetrics *out_metrics) {
    if (out_metrics != NULL) { memset(out_metrics, 0, sizeof(*out_metrics)); }
    return ASPF_WIN_ERR_UNSUPPORTED;
}
ASPF_WIN_INTERNAL int32_t aspf_win_priv_host_get_metal_layer(uint64_t *out_layer_ptr) {
    if (out_layer_ptr != NULL) { *out_layer_ptr = 0ULL; }
    return ASPF_WIN_ERR_UNSUPPORTED;
}
ASPF_WIN_INTERNAL int32_t aspf_win_priv_host_get_monitor_info(AspfWinMonitorInfo *out_info) {
    if (out_info != NULL) { memset(out_info, 0, sizeof(*out_info)); }
    return ASPF_WIN_ERR_UNSUPPORTED;
}

void aspf_win_host_attach_surface(uint64_t metal_layer, uint32_t width_px,
                                  uint32_t height_px, double scale) {
    (void)metal_layer; (void)width_px; (void)height_px; (void)scale;
}
void aspf_win_host_resize_surface(uint32_t width_px, uint32_t height_px, double scale) {
    (void)width_px; (void)height_px; (void)scale;
}
void aspf_win_host_detach_surface(void) {}
void aspf_win_host_set_swapchain_size(uint32_t width_px, uint32_t height_px) {
    (void)width_px; (void)height_px;
}
int32_t aspf_win_host_surface_state(AspfWinHostSurface *out_state) {
    if (out_state != NULL) { memset(out_state, 0, sizeof(*out_state)); }
    return ASPF_WIN_ERR_UNSUPPORTED;
}
void aspf_win_host_touch_event(uint32_t phase, float x_px, float y_px) {
    (void)phase; (void)x_px; (void)y_px;
}
void aspf_win_host_mouse_button(uint32_t button, int32_t down, float x_px, float y_px) {
    (void)button; (void)down; (void)x_px; (void)y_px;
}
void aspf_win_host_scroll_wheel(float x_px, float y_px, int32_t delta_y, int32_t delta_x) {
    (void)x_px; (void)y_px; (void)delta_y; (void)delta_x;
}
void aspf_win_host_key_event(uint16_t mac_keycode, int32_t down, int32_t repeat,
                             uint16_t utf16_char) {
    (void)mac_keycode; (void)down; (void)repeat; (void)utf16_char;
}
void aspf_win_host_text_input(const uint8_t *utf8, uint32_t len) {
    (void)utf8; (void)len;
}
void aspf_win_host_set_keyboard_state(int32_t hardware_connected, int32_t software_visible,
                                      uint32_t software_height_px) {
    (void)hardware_connected; (void)software_visible; (void)software_height_px;
}
int32_t aspf_win_host_get_keyboard_state(AspfWinKeyboardState *out_state) {
    if (out_state != NULL) { memset(out_state, 0, sizeof(*out_state)); }
    return ASPF_WIN_ERR_UNSUPPORTED;
}

#endif /* __APPLE__ */
