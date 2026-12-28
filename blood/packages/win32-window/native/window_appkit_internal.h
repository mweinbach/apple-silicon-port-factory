#ifndef ASPF_WIN32_WINDOW_APPKIT_INTERNAL_H
#define ASPF_WIN32_WINDOW_APPKIT_INTERNAL_H

/*
 * Private cross-translation-unit helpers for `win32_window` native shims.
 * Clean-room MIT/Apache-2.0.
 */

#include "window_appkit.h"

#if defined(__GNUC__) || defined(__clang__)
#define ASPF_WIN_INTERNAL __attribute__((visibility("hidden")))
#else
#define ASPF_WIN_INTERNAL
#endif

/* Shared clock, math, and bounded event-ring helpers (defined in window_extras.m). */
ASPF_WIN_INTERNAL uint64_t aspf_win_priv_now_ns(void);
ASPF_WIN_INTERNAL void     aspf_win_priv_ring_push(const AspfWinEvent *ev);
ASPF_WIN_INTERNAL void     aspf_win_priv_emit(uint64_t handle, uint32_t kind, uint32_t flags,
                                              int64_t a, int64_t b);
ASPF_WIN_INTERNAL int32_t  aspf_win_priv_clamp_i32(double v);
ASPF_WIN_INTERNAL uint32_t aspf_win_priv_clamp_u32(double v, uint32_t hi);
ASPF_WIN_INTERNAL void     aspf_win_priv_scale_rational(double scale, uint32_t *out_num,
                                                        uint32_t *out_den, uint32_t *out_dpi);
ASPF_WIN_INTERNAL double   aspf_win_priv_primary_screen_height(void);

/* Keyboard 'uchr' / UCKeyTranslate hooks (defined in window_input_ext.m). */
ASPF_WIN_INTERNAL void     aspf_win_priv_kbd_init_main(void);
ASPF_WIN_INTERNAL void     aspf_win_priv_kbd_reset_event_dead_state(void);
ASPF_WIN_INTERNAL int32_t  aspf_win_priv_kbd_translate_event(uint16_t mac_keycode, uint32_t mod_flags,
                                                             uint16_t *out_units, uint32_t cap,
                                                             uint32_t *out_len, uint32_t *out_status);

/* GCMouse raw-delta lifecycle and deduplication hooks (defined in window_input_ext.m). */
ASPF_WIN_INTERNAL void     aspf_win_priv_gcmouse_ensure_auto_started(void);
ASPF_WIN_INTERNAL void     aspf_win_priv_gcmouse_auto_stop_if_implicit(void);
ASPF_WIN_INTERNAL void     aspf_win_priv_gcmouse_set_focused_handle(uint64_t handle, int is_focused);
ASPF_WIN_INTERNAL void     aspf_win_priv_gcmouse_set_locked_handle(uint64_t handle, int is_locked);
ASPF_WIN_INTERNAL int32_t  aspf_win_priv_gcmouse_suppresses_nsevent(uint64_t now_ns);

/* External host-surface query helpers (defined in window_host_surface.m). */
ASPF_WIN_INTERNAL int32_t  aspf_win_priv_host_is_attached(void);
ASPF_WIN_INTERNAL int32_t  aspf_win_priv_host_get_metrics(AspfWinMetrics *out_metrics);
ASPF_WIN_INTERNAL int32_t  aspf_win_priv_host_get_metal_layer(uint64_t *out_layer_ptr);
ASPF_WIN_INTERNAL int32_t  aspf_win_priv_host_get_monitor_info(AspfWinMonitorInfo *out_info);

/* Main-runloop `CFRunLoopSource` setup for modal dialogs (defined in window_dialogs.m). */
ASPF_WIN_INTERNAL void     aspf_win_priv_dialogs_init_main(void);

#endif /* ASPF_WIN32_WINDOW_APPKIT_INTERNAL_H */
