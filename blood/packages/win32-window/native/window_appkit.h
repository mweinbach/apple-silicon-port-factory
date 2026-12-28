#ifndef ASPF_WIN32_WINDOW_APPKIT_H
#define ASPF_WIN32_WINDOW_APPKIT_H

/*
 * Clean-room MIT/Apache-2.0 AppKit/QuartzCore windowing & input ring bridge.
 *
 * Strictly decoupled from Metal: `aspf_win_metal_layer` exposes the backing
 * `CAMetalLayer *` only as an opaque, unretained `uint64_t` pointer valid while
 * the owning window handle remains alive.
 *
 * Threading:
 *   - No entrypoint ever calls `dispatch_sync(dispatch_get_main_queue(), ...)`.
 *   - AppKit creation, mutation, destruction, and event-pumping entrypoints
 *     require the main thread (`pthread_main_np() != 0`) and return
 *     `ASPF_WIN_ERR_NOT_MAIN_THREAD` otherwise (null/invalid handles are
 *     rejected without touching AppKit).
 *   - `aspf_win_has_gui_session` probes the macOS console session without
 *     initializing `NSApplication`, returning 0 cleanly over headless SSH.
 *   - `aspf_win_poll_events`, `aspf_win_push_synthetic_event`,
 *     `aspf_win_get_metrics`, and `aspf_win_metal_layer` are thread-safe.
 */

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define ASPF_WIN_ABI_VERSION          1u

#define ASPF_WIN_OK                   0
#define ASPF_WIN_ERR_INVALID         -1
#define ASPF_WIN_ERR_NOT_FOUND       -2
#define ASPF_WIN_ERR_NOT_MAIN_THREAD -3
#define ASPF_WIN_ERR_NO_GUI          -4
#define ASPF_WIN_ERR_UNSUPPORTED     -5
#define ASPF_WIN_ERR_OOM             -6
#define ASPF_WIN_ERR_FULL            -7
#define ASPF_WIN_ERR_OBJC            -8
#define ASPF_WIN_ERR_TOO_SMALL       -9

/* Window creation flags (`AspfWinDesc.flags`). */
#define ASPF_WIN_FLAG_RESIZABLE       (1u << 0)
#define ASPF_WIN_FLAG_BORDERLESS      (1u << 1)
#define ASPF_WIN_FLAG_FULLSCREEN      (1u << 2)
#define ASPF_WIN_FLAG_HIDDEN          (1u << 3)
#define ASPF_WIN_FLAG_HIGH_DPI        (1u << 4)
#define ASPF_WIN_FLAG_HAS_POS         (1u << 5)
#define ASPF_WIN_FLAG_ALL_MASK        0x3Fu

/* Event kinds (`AspfWinEvent.kind`). */
#define ASPF_WIN_EV_NONE               0u
#define ASPF_WIN_EV_CLOSE              1u
#define ASPF_WIN_EV_RESIZE             2u  /* a = client_w, b = client_h */
#define ASPF_WIN_EV_MOVE               3u  /* a = x, b = y */
#define ASPF_WIN_EV_FOCUS_GAINED       4u
#define ASPF_WIN_EV_FOCUS_LOST         5u
#define ASPF_WIN_EV_DPI_CHANGED        6u  /* a = dpi, b = (scale_num << 32) | scale_den */
#define ASPF_WIN_EV_KEY_DOWN           7u  /* a = mac_keycode, b = ns_modifiers */
#define ASPF_WIN_EV_KEY_UP             8u  /* a = mac_keycode, b = ns_modifiers */
#define ASPF_WIN_EV_CHAR               9u  /* a = utf16_unit, b = ns_modifiers */
#define ASPF_WIN_EV_MOUSE_MOVE        10u  /* a = client_x, b = client_y (top-left origin) */
#define ASPF_WIN_EV_MOUSE_RAW_DELTA   11u  /* a = dx, b = dy (+X right, +Y down) */
#define ASPF_WIN_EV_MOUSE_BUTTON      12u  /* a = button (0..4), b = (x << 32) | (y & 0xFFFFFFFF) */
#define ASPF_WIN_EV_MOUSE_WHEEL       13u  /* a = delta_y (120/notch), b = delta_x (120/notch) */
#define ASPF_WIN_EV_MINIMIZE          14u
#define ASPF_WIN_EV_RESTORE           15u
#define ASPF_WIN_EV_DISPLAY_CHANGED   16u  /* a = (display_id << 32) | dpi, b = (width << 32) | height */

/* Event flags (`AspfWinEvent.flags`). */
#define ASPF_WIN_EV_FLAG_REPEAT       (1u << 0) /* KEY_DOWN, CHAR */
#define ASPF_WIN_EV_FLAG_DOWN         (1u << 0) /* MOUSE_BUTTON */
#define ASPF_WIN_EV_FLAG_PRECISE      (1u << 0) /* MOUSE_WHEEL */
#define ASPF_WIN_EV_FLAG_DOUBLE_CLICK (1u << 1) /* MOUSE_BUTTON */
#define ASPF_WIN_EV_FLAG_RAW_GCMOUSE  (1u << 2) /* MOUSE_RAW_DELTA (delivered by GCMouse) */

#define ASPF_WIN_EV_MOD_SHIFT         (1u << 8)
#define ASPF_WIN_EV_MOD_CTRL          (1u << 9)
#define ASPF_WIN_EV_MOD_ALT           (1u << 10)
#define ASPF_WIN_EV_MOD_SUPER         (1u << 11)
#define ASPF_WIN_EV_MOD_CAPS          (1u << 12)

#define ASPF_WIN_EV_BTN_LEFT          (1u << 16)
#define ASPF_WIN_EV_BTN_RIGHT         (1u << 17)
#define ASPF_WIN_EV_BTN_MIDDLE        (1u << 18)
#define ASPF_WIN_EV_BTN_X1            (1u << 19)
#define ASPF_WIN_EV_BTN_X2            (1u << 20)

/* Mouse button indices (`MOUSE_BUTTON` payload `a`). */
#define ASPF_WIN_BTN_LEFT             0u
#define ASPF_WIN_BTN_RIGHT            1u
#define ASPF_WIN_BTN_MIDDLE           2u
#define ASPF_WIN_BTN_X1               3u
#define ASPF_WIN_BTN_X2               4u

/* Touch phases (`aspf_win_host_touch_event`, matching `PORT_IOS_TOUCH_*`). */
#define ASPF_WIN_TOUCH_BEGAN          0u
#define ASPF_WIN_TOUCH_MOVED          1u
#define ASPF_WIN_TOUCH_ENDED          2u
#define ASPF_WIN_TOUCH_CANCELLED      3u

/*
 * Reserved opaque handle for an externally attached UIKit/host `CAMetalLayer`.
 * Uses retired generation `0xFFFFFFFF` and slot index `0xFFFFFF` (>= 1024) so it
 * can never collide with any AppKit `NSWindow` handle, `0`, or `UINT64_MAX`.
 */
#define ASPF_WIN_HOST_SURFACE_HANDLE  0x57FFFFFFFFFFFFFFULL

/* Bounds enforced by the native bridge. */
#define ASPF_WIN_MAX_DIM              65535u
#define ASPF_WIN_MAX_TITLE_LEN        4096u
#define ASPF_WIN_MAX_TEXT_INPUT_LEN   4096u
#define ASPF_WIN_MAX_CLIPBOARD_LEN    (16u * 1024u * 1024u)
#define ASPF_WIN_MONITOR_NAME_CAP     128u
#define ASPF_WIN_EVENT_RING_CAP       1024u
#define ASPF_WIN_KBD_MAX_UNITS        16u

/* Keyboard translation modifier bits (`aspf_win_key_to_unicode*`). */
#define ASPF_WIN_KBD_MOD_SHIFT        (1u << 0)
#define ASPF_WIN_KBD_MOD_CTRL         (1u << 1)
#define ASPF_WIN_KBD_MOD_ALT          (1u << 2)
#define ASPF_WIN_KBD_MOD_CAPS         (1u << 3)
#define ASPF_WIN_KBD_MOD_ALTGR        (1u << 4)
#define ASPF_WIN_KBD_MOD_OPTION       (1u << 5)

/* Keyboard translation option flags. */
#define ASPF_WIN_KBD_FLAG_PRESERVE_STATE (1u << 0)

/* Keyboard translation status results (`*out_status`). */
#define ASPF_WIN_KBD_RES_NONE         0u
#define ASPF_WIN_KBD_RES_CHARS        1u
#define ASPF_WIN_KBD_RES_DEAD_KEY     2u
#define ASPF_WIN_KBD_RES_UNAVAILABLE  3u

/* Raw mouse input source selection (`aspf_win_set_raw_mouse_mode`). */
#define ASPF_WIN_RAW_MOUSE_AUTO       0u /* GCMouse while active (<= 500 ms), else NSEvent */
#define ASPF_WIN_RAW_MOUSE_GCMOUSE    1u /* GCMouse only (suppress NSEvent raw deltas) */
#define ASPF_WIN_RAW_MOUSE_NSEVENT    2u /* NSEvent only (disable GCMouse raw deltas) */
#define ASPF_WIN_GCMOUSE_ACTIVE_WINDOW_NS 500000000ULL

/* Window creation descriptor (40 bytes, align 8, zero implicit padding on LP64). */
typedef struct AspfWinDesc {
    uint32_t       width;
    uint32_t       height;
    int32_t        x;
    int32_t        y;
    uint32_t       flags;
    uint32_t       reserved;
    const uint8_t *title_utf8;
    uint64_t       title_len;
} AspfWinDesc;

/* Window geometry and state snapshot (48 bytes, align 4, zero implicit padding). */
typedef struct AspfWinMetrics {
    uint32_t client_w;
    uint32_t client_h;
    uint32_t backing_w;
    uint32_t backing_h;
    uint32_t scale_num;
    uint32_t scale_den;
    uint32_t dpi;
    uint32_t is_focused;
    uint32_t is_minimized;
    uint32_t is_fullscreen;
    uint32_t is_visible;
    uint32_t reserved;
} AspfWinMetrics;

/* Fixed-size event record (40 bytes, align 8, zero implicit padding). */
typedef struct AspfWinEvent {
    uint64_t window_handle;
    uint32_t kind;
    uint32_t flags;
    int64_t  a;
    int64_t  b;
    uint64_t timestamp_ns;
} AspfWinEvent;

/* Display monitor geometry in top-left-origin Win32 coordinates (180 bytes, align 4). */
typedef struct AspfWinMonitorInfo {
    int32_t  frame_x;
    int32_t  frame_y;
    int32_t  frame_w;
    int32_t  frame_h;
    int32_t  work_x;
    int32_t  work_y;
    int32_t  work_w;
    int32_t  work_h;
    uint32_t scale_num;
    uint32_t scale_den;
    uint32_t dpi;
    uint32_t is_primary;
    uint32_t name_len;
    uint8_t  name_utf8[ASPF_WIN_MONITOR_NAME_CAP];
} AspfWinMonitorInfo;

/* External host surface snapshot (64 bytes, align 8, zero implicit padding). */
typedef struct AspfWinHostSurface {
    uint64_t handle;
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
} AspfWinHostSurface;

/* Native host hardware/software keyboard presence (16 bytes, align 4, zero padding). */
typedef struct AspfWinKeyboardState {
    uint32_t hardware_connected;
    uint32_t software_visible;
    uint32_t software_height_px;
    uint32_t reserved;
} AspfWinKeyboardState;

#if defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112L
_Static_assert(sizeof(AspfWinDesc) == 40u, "AspfWinDesc must be 40 bytes");
_Static_assert(offsetof(AspfWinDesc, width) == 0u, "AspfWinDesc.width offset");
_Static_assert(offsetof(AspfWinDesc, height) == 4u, "AspfWinDesc.height offset");
_Static_assert(offsetof(AspfWinDesc, x) == 8u, "AspfWinDesc.x offset");
_Static_assert(offsetof(AspfWinDesc, y) == 12u, "AspfWinDesc.y offset");
_Static_assert(offsetof(AspfWinDesc, flags) == 16u, "AspfWinDesc.flags offset");
_Static_assert(offsetof(AspfWinDesc, reserved) == 20u, "AspfWinDesc.reserved offset");
_Static_assert(offsetof(AspfWinDesc, title_utf8) == 24u, "AspfWinDesc.title_utf8 offset");
_Static_assert(offsetof(AspfWinDesc, title_len) == 32u, "AspfWinDesc.title_len offset");

_Static_assert(sizeof(AspfWinMetrics) == 48u, "AspfWinMetrics must be 48 bytes");
_Static_assert(offsetof(AspfWinMetrics, client_w) == 0u, "AspfWinMetrics.client_w offset");
_Static_assert(offsetof(AspfWinMetrics, client_h) == 4u, "AspfWinMetrics.client_h offset");
_Static_assert(offsetof(AspfWinMetrics, backing_w) == 8u, "AspfWinMetrics.backing_w offset");
_Static_assert(offsetof(AspfWinMetrics, backing_h) == 12u, "AspfWinMetrics.backing_h offset");
_Static_assert(offsetof(AspfWinMetrics, scale_num) == 16u, "AspfWinMetrics.scale_num offset");
_Static_assert(offsetof(AspfWinMetrics, scale_den) == 20u, "AspfWinMetrics.scale_den offset");
_Static_assert(offsetof(AspfWinMetrics, dpi) == 24u, "AspfWinMetrics.dpi offset");
_Static_assert(offsetof(AspfWinMetrics, is_focused) == 28u, "AspfWinMetrics.is_focused offset");
_Static_assert(offsetof(AspfWinMetrics, is_minimized) == 32u, "AspfWinMetrics.is_minimized offset");
_Static_assert(offsetof(AspfWinMetrics, is_fullscreen) == 36u, "AspfWinMetrics.is_fullscreen offset");
_Static_assert(offsetof(AspfWinMetrics, is_visible) == 40u, "AspfWinMetrics.is_visible offset");
_Static_assert(offsetof(AspfWinMetrics, reserved) == 44u, "AspfWinMetrics.reserved offset");

_Static_assert(sizeof(AspfWinEvent) == 40u, "AspfWinEvent must be 40 bytes");
_Static_assert(offsetof(AspfWinEvent, window_handle) == 0u, "AspfWinEvent.window_handle offset");
_Static_assert(offsetof(AspfWinEvent, kind) == 8u, "AspfWinEvent.kind offset");
_Static_assert(offsetof(AspfWinEvent, flags) == 12u, "AspfWinEvent.flags offset");
_Static_assert(offsetof(AspfWinEvent, a) == 16u, "AspfWinEvent.a offset");
_Static_assert(offsetof(AspfWinEvent, b) == 24u, "AspfWinEvent.b offset");
_Static_assert(offsetof(AspfWinEvent, timestamp_ns) == 32u, "AspfWinEvent.timestamp_ns offset");

_Static_assert(sizeof(AspfWinMonitorInfo) == 180u, "AspfWinMonitorInfo must be 180 bytes");
_Static_assert(offsetof(AspfWinMonitorInfo, frame_x) == 0u, "AspfWinMonitorInfo.frame_x offset");
_Static_assert(offsetof(AspfWinMonitorInfo, work_x) == 16u, "AspfWinMonitorInfo.work_x offset");
_Static_assert(offsetof(AspfWinMonitorInfo, scale_num) == 32u, "AspfWinMonitorInfo.scale_num offset");
_Static_assert(offsetof(AspfWinMonitorInfo, is_primary) == 44u, "AspfWinMonitorInfo.is_primary offset");
_Static_assert(offsetof(AspfWinMonitorInfo, name_len) == 48u, "AspfWinMonitorInfo.name_len offset");
_Static_assert(offsetof(AspfWinMonitorInfo, name_utf8) == 52u, "AspfWinMonitorInfo.name_utf8 offset");

_Static_assert(sizeof(AspfWinHostSurface) == 64u, "AspfWinHostSurface must be 64 bytes");
_Static_assert(offsetof(AspfWinHostSurface, metal_layer) == 8u, "AspfWinHostSurface.metal_layer offset");
_Static_assert(offsetof(AspfWinHostSurface, raw_width_px) == 16u, "AspfWinHostSurface.raw_width_px offset");
_Static_assert(offsetof(AspfWinHostSurface, attached) == 52u, "AspfWinHostSurface.attached offset");
_Static_assert(offsetof(AspfWinHostSurface, scale) == 56u, "AspfWinHostSurface.scale offset");

_Static_assert(sizeof(AspfWinKeyboardState) == 16u, "AspfWinKeyboardState must be 16 bytes");
_Static_assert(offsetof(AspfWinKeyboardState, software_visible) == 4u, "software_visible offset");
_Static_assert(offsetof(AspfWinKeyboardState, software_height_px) == 8u, "software_height_px offset");
#endif

uint32_t aspf_win_abi_version(void);
int32_t  aspf_win_has_gui_session(void);
int32_t  aspf_win_is_main_thread(void);

int32_t  aspf_win_create(const AspfWinDesc *desc, uint64_t *out_handle);
int32_t  aspf_win_destroy(uint64_t handle);

int32_t  aspf_win_set_title(uint64_t handle, const uint8_t *title_utf8, uint32_t title_len);
int32_t  aspf_win_set_visible(uint64_t handle, int32_t visible);
int32_t  aspf_win_restore(uint64_t handle);
int32_t  aspf_win_minimize(uint64_t handle);
int32_t  aspf_win_set_size(uint64_t handle, uint32_t width, uint32_t height);
int32_t  aspf_win_set_fullscreen(uint64_t handle, int32_t fullscreen);
int32_t  aspf_win_set_cursor_lock(uint64_t handle, int32_t locked);
int32_t  aspf_win_set_cursor_visible(int32_t visible);
/* Warp cursor to client-relative (x, y) when handle != 0, or global top-left screen (x, y) when handle == 0. */
int32_t  aspf_win_warp_cursor(uint64_t handle, int32_t x, int32_t y);
int32_t  aspf_win_get_metrics(uint64_t handle, AspfWinMetrics *out_metrics);
int32_t  aspf_win_metal_layer(uint64_t handle, uint64_t *out_layer_ptr);

/* Host clipboard UTF-8 helpers (main thread only, requires GUI session). */
int32_t  aspf_win_clipboard_get_utf8(uint8_t *out_buf, uint32_t cap, uint32_t *out_len);
int32_t  aspf_win_clipboard_set_utf8(const uint8_t *buf, uint32_t len);
int32_t  aspf_win_clipboard_clear(void);
int32_t  aspf_win_clipboard_has_text(void);
int32_t  aspf_win_clipboard_change_count(int64_t *out_count);

/* System alert sound and standard titled-window titlebar height (points). */
int32_t  aspf_win_beep(void);
int32_t  aspf_win_titlebar_height_pt(double *out_pt);

/* Multi-monitor queries via NSScreen.screens (main thread only, requires GUI session). */
uint32_t aspf_win_monitor_count(void);
int32_t  aspf_win_monitor_info(uint32_t idx, AspfWinMonitorInfo *out_info);

int32_t  aspf_win_pump_events(uint32_t max_events);
int32_t  aspf_win_poll_events(AspfWinEvent *out_buf, uint32_t cap,
                              uint32_t *out_count, uint64_t *out_dropped);
int32_t  aspf_win_push_synthetic_event(const AspfWinEvent *ev);

/* macOS 'uchr' / UCKeyTranslate keyboard layout helpers. */
int32_t  aspf_win_kbd_refresh_layout(void);
uint64_t aspf_win_kbd_layout_generation(void);
int32_t  aspf_win_key_to_unicode(uint16_t mac_keycode, uint32_t mod_flags,
                                 uint32_t options, uint32_t *io_dead_state,
                                 uint16_t *out_units, uint32_t cap,
                                 uint32_t *out_len, uint32_t *out_status);
int32_t  aspf_win_key_to_unicode_with_uchr(const uint8_t *uchr, uint32_t uchr_len,
                                           uint32_t kbd_type, uint16_t mac_keycode,
                                           uint32_t mod_flags, uint32_t options,
                                           uint32_t *io_dead_state,
                                           uint16_t *out_units, uint32_t cap,
                                           uint32_t *out_len, uint32_t *out_status);

/* GCMouse raw delta input coordination (guarded @available(macOS 11.0, iOS 14.0, *)). */
int32_t  aspf_win_set_raw_mouse_mode(uint32_t mode);
uint32_t aspf_win_raw_mouse_mode(void);
int32_t  aspf_win_gcmouse_start(void);
int32_t  aspf_win_gcmouse_stop(void);
uint32_t aspf_win_gcmouse_count(void);
int32_t  aspf_win_gcmouse_is_active(void);

/* External UIKit / host surface and input hooks (thread-safe on iOS and macOS). */
void     aspf_win_host_attach_surface(uint64_t metal_layer, uint32_t width_px,
                                      uint32_t height_px, double scale);
void     aspf_win_host_resize_surface(uint32_t width_px, uint32_t height_px, double scale);
void     aspf_win_host_detach_surface(void);
void     aspf_win_host_set_swapchain_size(uint32_t width_px, uint32_t height_px);
int32_t  aspf_win_host_surface_state(AspfWinHostSurface *out_state);
void     aspf_win_host_touch_event(uint32_t phase, float x_px, float y_px);
void     aspf_win_host_mouse_button(uint32_t button, int32_t down, float x_px, float y_px);
void     aspf_win_host_scroll_wheel(float x_px, float y_px, int32_t delta_y, int32_t delta_x);
void     aspf_win_host_key_event(uint16_t mac_keycode, int32_t down, int32_t repeat,
                                 uint16_t utf16_char);
void     aspf_win_host_text_input(const uint8_t *utf8, uint32_t len);
void     aspf_win_host_set_keyboard_state(int32_t hardware_connected, int32_t software_visible,
                                          uint32_t software_height_px);
int32_t  aspf_win_host_get_keyboard_state(AspfWinKeyboardState *out_state);

/* Modal dialog flags (`aspf_win_dialog_*`). */
#define ASPF_WIN_DLG_FLAG_HEADLESS         (1u << 0)
#define ASPF_WIN_DLG_FLAG_CAN_CREATE_DIRS  (1u << 1)
#define ASPF_WIN_DLG_FLAG_INCLUDE_FILES    (1u << 2)
#define ASPF_WIN_DLG_FLAG_CRITICAL         (1u << 3)

/* macOS AppKit modal dialogs (fail closed in headless mode / no GUI / NSApp == nil;
 * `ASPF_WIN_ERR_UNSUPPORTED` on iOS and non-Apple hosts). */
int32_t  aspf_win_dialog_is_available(uint32_t flags);
int32_t  aspf_win_dialog_browse_folder(uint32_t flags, const uint8_t *title_utf8,
                                       uint32_t title_len, uint8_t *out_path_utf8,
                                       uint32_t out_cap, uint32_t *out_len);
int32_t  aspf_win_dialog_alert(uint32_t flags, const uint8_t *caption_utf8,
                               uint32_t caption_len, const uint8_t *text_utf8,
                               uint32_t text_len, const uint8_t *buttons_lp32,
                               uint32_t buttons_len, uint32_t *out_button_index);
int32_t  aspf_win_dialog_present_task(uint32_t flags, uint64_t session_id,
                                      const uint8_t *payload, uint32_t payload_len,
                                      uint32_t *out_kind, uint32_t *out_button_index,
                                      uint32_t *out_radio_index, uint32_t *out_flags);
int32_t  aspf_win_dialog_update_task(uint32_t flags, uint64_t session_id,
                                     const uint8_t *payload, uint32_t payload_len);

/* Shutdown confirmation outcomes (`*out_outcome`). */
#define ASPF_WIN_SHUTDOWN_SENT             0
#define ASPF_WIN_SHUTDOWN_CANCELLED        1
#define ASPF_WIN_SHUTDOWN_BUSY             2
#define ASPF_WIN_SHUTDOWN_DENIED_TCC       3
#define ASPF_WIN_SHUTDOWN_NO_GUI           4
#define ASPF_WIN_SHUTDOWN_UNSUPPORTED      5

/* Prompt the user before asking `com.apple.loginwindow` to show its restart or
 * shutdown confirmation dialog (never issues an unprompted restart/shutdown).
 * On iOS, dispatches a non-blocking informative `UIAlertController` when a host
 * surface is attached and immediately returns `ASPF_WIN_ERR_UNSUPPORTED`
 * (`*out_outcome = ASPF_WIN_SHUTDOWN_UNSUPPORTED`). Fails closed immediately
 * with `ASPF_WIN_ERR_NO_GUI` in headless mode or when no GUI is available. */
int32_t  aspf_win_dialog_confirm_shutdown(uint32_t flags, uint32_t reboot,
                                          uint32_t force, uint32_t reason,
                                          int32_t *out_outcome,
                                          int32_t *out_osstatus);

#ifdef __cplusplus
}
#endif

#endif /* ASPF_WIN32_WINDOW_APPKIT_H */
