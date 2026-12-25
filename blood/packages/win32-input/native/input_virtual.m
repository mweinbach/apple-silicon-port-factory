/*
 * SPDX-License-Identifier: MIT OR Apache-2.0
 *
 * Thread-safe virtual slot-0 touch-overlay gamepad state, host rumble callback
 * routing (e.g. iPhone CoreHaptics Taptic Engine), and rate-limited periodic
 * GameController poll tick for `win32_input`.
 *
 * Matches `ios/PortHost/PhoneHaptics.swift` and `crates/win32-rt/src/misc/xinput1_4.rs`.
 * Zero `dispatch_sync` calls; zero `port-guest-mem` TLS/global slots.
 */

#include "input_macos_internal.h"

#include <stdatomic.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#if defined(__APPLE__)
#include <TargetConditionals.h>
#include <pthread.h>
#include <time.h>

#if !__has_feature(objc_arc)
#error "input_virtual.m must be compiled with -fobjc-arc"
#endif

#define ASPF_IN_TICK_INTERVAL_NS 50000000ULL /* 20 Hz */

static pthread_mutex_t      g_virt_mu = PTHREAD_MUTEX_INITIALIZER;
static AspfInVirtualGamepad g_virt;
static uint16_t             g_virt_vib_l = 0u;
static uint16_t             g_virt_vib_r = 0u;
static _Atomic uintptr_t    g_rumble_cb = 0u;
static _Atomic uint64_t     g_last_tick_ns = 0ULL;

static void aspf_in_invoke_rumble_raw(uintptr_t raw, uint16_t left_u16, uint16_t right_u16) {
    if (raw == 0u) {
        return;
    }
    AspfInRumbleCallback fn = NULL;
    memcpy(&fn, &raw, sizeof(fn));
    if (fn != NULL) {
        fn(left_u16, right_u16);
    }
}

void aspf_in_set_virtual_gamepad(int32_t connected, uint16_t buttons,
                                 uint8_t left_trigger, uint8_t right_trigger,
                                 int16_t thumb_lx, int16_t thumb_ly,
                                 int16_t thumb_rx, int16_t thumb_ry) {
    uint32_t conn = (connected != 0) ? 1u : 0u;
    int stop_phone = 0;

    pthread_mutex_lock(&g_virt_mu);
    int conn_changed = (g_virt.connected != conn);
    int pad_changed = 0;
    if (conn != 0u) {
        pad_changed = (g_virt.buttons != buttons)
                   || (g_virt.left_trigger != left_trigger)
                   || (g_virt.right_trigger != right_trigger)
                   || (g_virt.thumb_lx != thumb_lx)
                   || (g_virt.thumb_ly != thumb_ly)
                   || (g_virt.thumb_rx != thumb_rx)
                   || (g_virt.thumb_ry != thumb_ry);
        g_virt.buttons = buttons;
        g_virt.left_trigger = left_trigger;
        g_virt.right_trigger = right_trigger;
        g_virt.thumb_lx = thumb_lx;
        g_virt.thumb_ly = thumb_ly;
        g_virt.thumb_rx = thumb_rx;
        g_virt.thumb_ry = thumb_ry;
    } else {
        g_virt.buttons = 0u;
        g_virt.left_trigger = 0u;
        g_virt.right_trigger = 0u;
        g_virt.thumb_lx = 0;
        g_virt.thumb_ly = 0;
        g_virt.thumb_rx = 0;
        g_virt.thumb_ry = 0;
        if (g_virt_vib_l != 0u || g_virt_vib_r != 0u) {
            g_virt_vib_l = 0u;
            g_virt_vib_r = 0u;
            stop_phone = 1;
        }
    }
    g_virt.connected = conn;
    if (conn_changed || (conn != 0u && pad_changed)) {
        g_virt.packet = g_virt.packet + 1u;
    }
    pthread_mutex_unlock(&g_virt_mu);

    if (stop_phone) {
        uintptr_t cb = atomic_load_explicit(&g_rumble_cb, memory_order_acquire);
        aspf_in_invoke_rumble_raw(cb, 0u, 0u);
    }
}

int32_t aspf_in_get_virtual_gamepad(AspfInVirtualGamepad *out) {
    if (out == NULL) {
        return ASPF_IN_ERR_INVALID;
    }
    pthread_mutex_lock(&g_virt_mu);
    *out = g_virt;
    pthread_mutex_unlock(&g_virt_mu);
    return ASPF_IN_OK;
}

void aspf_in_set_rumble_callback(uint64_t cb_raw) {
    uintptr_t next = (uintptr_t)cb_raw;
    uintptr_t prev = atomic_exchange_explicit(&g_rumble_cb, next, memory_order_acq_rel);
    pthread_mutex_lock(&g_virt_mu);
    g_virt_vib_l = 0u;
    g_virt_vib_r = 0u;
    pthread_mutex_unlock(&g_virt_mu);
    if (prev != 0u && next == 0u) {
        /* Stop any ongoing Taptic Engine vibration before forgetting the callback. */
        aspf_in_invoke_rumble_raw(prev, 0u, 0u);
    }
}

void aspf_in_set_rumble_callback_fn(AspfInRumbleCallback cb) {
    uintptr_t raw = 0u;
    memcpy(&raw, &cb, sizeof(cb));
    aspf_in_set_rumble_callback((uint64_t)raw);
}

int32_t aspf_in_has_rumble_callback(void) {
    return atomic_load_explicit(&g_rumble_cb, memory_order_acquire) != 0u ? 1 : 0;
}

int32_t aspf_in_dispatch_host_rumble(uint16_t left_u16, uint16_t right_u16) {
    uintptr_t cb = atomic_load_explicit(&g_rumble_cb, memory_order_acquire);
    pthread_mutex_lock(&g_virt_mu);
    g_virt_vib_l = left_u16;
    g_virt_vib_r = right_u16;
    pthread_mutex_unlock(&g_virt_mu);
    if (cb == 0u) {
        return 0;
    }
    aspf_in_invoke_rumble_raw(cb, left_u16, right_u16);
    return 1;
}

ASPF_IN_INTERNAL int32_t aspf_in_priv_apply_virtual_snapshot(AspfInGamepadSnapshot *out,
                                                             int phys_connected) {
    if (out == NULL) {
        return 0;
    }
    AspfInVirtualGamepad v;
    pthread_mutex_lock(&g_virt_mu);
    v = g_virt;
    pthread_mutex_unlock(&g_virt_mu);
    if (v.connected == 0u) {
        return 0;
    }
    if (phys_connected != 0) {
        out->buttons = (uint16_t)(out->buttons | v.buttons);
        if (v.left_trigger > out->left_trigger)   { out->left_trigger = v.left_trigger; }
        if (v.right_trigger > out->right_trigger) { out->right_trigger = v.right_trigger; }
        if (v.thumb_lx != 0) { out->thumb_lx = v.thumb_lx; }
        if (v.thumb_ly != 0) { out->thumb_ly = v.thumb_ly; }
        if (v.thumb_rx != 0) { out->thumb_rx = v.thumb_rx; }
        if (v.thumb_ry != 0) { out->thumb_ry = v.thumb_ry; }
    } else {
        memset(out, 0, sizeof(*out));
        out->connected = 1u;
        out->buttons = v.buttons;
        out->left_trigger = v.left_trigger;
        out->right_trigger = v.right_trigger;
        out->thumb_lx = v.thumb_lx;
        out->thumb_ly = v.thumb_ly;
        out->thumb_rx = v.thumb_rx;
        out->thumb_ry = v.thumb_ry;
        out->battery_type = ASPF_IN_BAT_WIRED;
        out->battery_level = ASPF_IN_BAT_LVL_FULL;
        out->vendor_id = 0x045Eu;
        out->product_id = 0x028Eu;
        static const char k_name[] = "Virtual Touch Gamepad";
        size_t n = sizeof(k_name) - 1u;
        memcpy(out->name_utf8, k_name, n);
        out->name_utf8[n] = 0u;
        out->name_len = (uint32_t)n;
    }
    return 1;
}

ASPF_IN_INTERNAL void aspf_in_priv_on_physical_slot0_rumble(void) {
    int stop_phone = 0;
    pthread_mutex_lock(&g_virt_mu);
    if (g_virt_vib_l != 0u || g_virt_vib_r != 0u) {
        g_virt_vib_l = 0u;
        g_virt_vib_r = 0u;
        stop_phone = 1;
    }
    pthread_mutex_unlock(&g_virt_mu);
    if (stop_phone) {
        uintptr_t cb = atomic_load_explicit(&g_rumble_cb, memory_order_acquire);
        aspf_in_invoke_rumble_raw(cb, 0u, 0u);
    }
}

ASPF_IN_INTERNAL int32_t aspf_in_priv_forward_slot0_rumble(uint16_t left_u16, uint16_t right_u16) {
    uintptr_t cb = atomic_load_explicit(&g_rumble_cb, memory_order_acquire);
    if (cb == 0u) {
        return 0;
    }
    int changed = 0;
    pthread_mutex_lock(&g_virt_mu);
    if (g_virt_vib_l != left_u16 || g_virt_vib_r != right_u16) {
        g_virt_vib_l = left_u16;
        g_virt_vib_r = right_u16;
        changed = 1;
    }
    pthread_mutex_unlock(&g_virt_mu);
    if (changed) {
        aspf_in_invoke_rumble_raw(cb, left_u16, right_u16);
    }
    return 1;
}

void aspf_in_tick(void) {
    uint64_t now = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    uint64_t last = atomic_load_explicit(&g_last_tick_ns, memory_order_relaxed);
    if (last != 0ULL && now >= last && (now - last) < ASPF_IN_TICK_INTERVAL_NS) {
        return;
    }
    uint64_t next = (now != 0ULL) ? now : 1ULL;
    if (!atomic_compare_exchange_strong_explicit(
            &g_last_tick_ns, &last, next, memory_order_acq_rel, memory_order_relaxed)) {
        return;
    }
    aspf_in_priv_tick_controllers();
}

void aspf_in_start_for_host_surface(void) {
#if !TARGET_OS_OSX && TARGET_OS_IPHONE
    (void)aspf_in_start();
#endif
}

#else /* !__APPLE__ */

void aspf_in_set_virtual_gamepad(int32_t connected, uint16_t buttons,
                                 uint8_t left_trigger, uint8_t right_trigger,
                                 int16_t thumb_lx, int16_t thumb_ly,
                                 int16_t thumb_rx, int16_t thumb_ry) {
    (void)connected; (void)buttons; (void)left_trigger; (void)right_trigger;
    (void)thumb_lx; (void)thumb_ly; (void)thumb_rx; (void)thumb_ry;
}
int32_t aspf_in_get_virtual_gamepad(AspfInVirtualGamepad *out) {
    if (out != NULL) { memset(out, 0, sizeof(*out)); }
    return ASPF_IN_ERR_UNSUPPORTED;
}
void aspf_in_set_rumble_callback(uint64_t cb_raw) { (void)cb_raw; }
void aspf_in_set_rumble_callback_fn(AspfInRumbleCallback cb) { (void)cb; }
int32_t aspf_in_has_rumble_callback(void) { return 0; }
int32_t aspf_in_dispatch_host_rumble(uint16_t left_u16, uint16_t right_u16) {
    (void)left_u16; (void)right_u16;
    return 0;
}
void aspf_in_tick(void) {}
void aspf_in_start_for_host_surface(void) {}
ASPF_IN_INTERNAL int32_t aspf_in_priv_apply_virtual_snapshot(AspfInGamepadSnapshot *out,
                                                             int phys_connected) {
    (void)out; (void)phys_connected;
    return 0;
}
ASPF_IN_INTERNAL void aspf_in_priv_on_physical_slot0_rumble(void) {}
ASPF_IN_INTERNAL int32_t aspf_in_priv_forward_slot0_rumble(uint16_t left_u16, uint16_t right_u16) {
    (void)left_u16; (void)right_u16;
    return 0;
}

#endif /* __APPLE__ */
