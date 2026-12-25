// SPDX-License-Identifier: MIT OR Apache-2.0
// Synchronous host-callback dispatch, per-thread context slot, per-thread
// shard re-entrancy depth guard, and 1-load subpage-flag reader for staticlib
// Win32 wave shards. Zero external libraries, zero frameworks, staticlib-safe.
#include <stdatomic.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

typedef int32_t (*aspf_wave_host_fn)(uint64_t ctx, uint32_t op, uint64_t req_ptr, uint64_t rep_ptr);

static _Atomic(aspf_wave_host_fn) g_cb = NULL;
static _Atomic(aspf_wave_host_fn) g_proc_cb = NULL;
static _Atomic(uint64_t) g_proc_ctx = 0u;
static _Thread_local uint64_t g_tls_ctx = 0u;
static _Thread_local uint32_t g_shard_depth[64];
static _Atomic(uint64_t) g_subpage_flag_ptr = 0u;

void aspf_wave_host_set_cb(uint64_t fn_ptr) {
    aspf_wave_host_fn fn = (aspf_wave_host_fn)(uintptr_t)fn_ptr;
    atomic_store_explicit(&g_cb, fn, memory_order_release);
}

void aspf_wave_host_set_cb_cfn(aspf_wave_host_fn fn) {
    atomic_store_explicit(&g_cb, fn, memory_order_release);
}

uint64_t aspf_wave_host_cfn_to_u64(aspf_wave_host_fn fn) {
    return (uint64_t)(uintptr_t)fn;
}

uint64_t aspf_wave_host_swap_ctx(uint64_t ctx) {
    uint64_t prev = g_tls_ctx;
    g_tls_ctx = ctx;
    return prev;
}

int32_t aspf_wave_host_call(uint32_t op, uint64_t req_ptr, uint64_t rep_ptr) {
    aspf_wave_host_fn fn = atomic_load_explicit(&g_cb, memory_order_acquire);
    if (fn == NULL) {
        return -38;
    }
    return fn(g_tls_ctx, op, req_ptr, rep_ptr);
}

int32_t aspf_wave_host_call_structs(uint32_t op, const void *req_raw, void *rep_raw) {
    if (req_raw == NULL || rep_raw == NULL) {
        return -1;
    }
    return aspf_wave_host_call(op, (uint64_t)(uintptr_t)req_raw, (uint64_t)(uintptr_t)rep_raw);
}

int32_t aspf_wave_host_call_bufs(
    uint32_t op,
    void *req_raw,
    void *rep_raw,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint8_t *out_buf,
    uint32_t out_cap
) {
    if (req_raw == NULL || rep_raw == NULL) {
        return -1;
    }
    if ((in_len != 0u && in_buf == NULL) || (out_cap != 0u && out_buf == NULL)) {
        return -1;
    }
    // WaveHostReq layout: 0x08 in_len (u32), 0x0C out_cap (u32),
    // 0x10 in_ptr (u64), 0x18 out_ptr (u64).
    uint8_t *r = (uint8_t *)req_raw;
    uint64_t in_u64 = (in_len != 0u) ? (uint64_t)(uintptr_t)in_buf : 0u;
    uint64_t out_u64 = (out_cap != 0u) ? (uint64_t)(uintptr_t)out_buf : 0u;
    memcpy(r + 0x08u, &in_len, sizeof(in_len));
    memcpy(r + 0x0Cu, &out_cap, sizeof(out_cap));
    memcpy(r + 0x10u, &in_u64, sizeof(in_u64));
    memcpy(r + 0x18u, &out_u64, sizeof(out_u64));
    return aspf_wave_host_call(op, (uint64_t)(uintptr_t)req_raw, (uint64_t)(uintptr_t)rep_raw);
}

uint32_t aspf_wave_depth_enter(uint32_t slot) {
    if (slot >= 64u) {
        return 0u;
    }
    uint32_t prev = g_shard_depth[slot];
    g_shard_depth[slot] = prev + 1u;
    return (prev == 0u) ? 1u : 0u;
}

uint32_t aspf_wave_depth_leave(uint32_t slot) {
    if (slot >= 64u) {
        return 0u;
    }
    uint32_t cur = g_shard_depth[slot];
    if (cur == 0u) {
        return 0u;
    }
    cur -= 1u;
    g_shard_depth[slot] = cur;
    return (cur == 0u) ? 1u : 0u;
}

void aspf_wave_host_set_subpage_flag_ptr(uint64_t ptr) {
    if (ptr != 0u && (ptr & 3u) != 0u) {
        return;
    }
    atomic_store_explicit(&g_subpage_flag_ptr, ptr, memory_order_release);
}

uint32_t aspf_wave_host_has_subpage_flag(void) {
    uint64_t ptr = atomic_load_explicit(&g_subpage_flag_ptr, memory_order_acquire);
    if (ptr == 0u) {
        return 0u;
    }
    const _Atomic uint32_t *flag = (const _Atomic uint32_t *)(uintptr_t)ptr;
    return (atomic_load_explicit(flag, memory_order_acquire) != 0u) ? 1u : 0u;
}

void aspf_wave_proc_set_cb(uint64_t fn_ptr, uint64_t ctx) {
    if (fn_ptr == 0u) {
        atomic_store_explicit(&g_proc_cb, NULL, memory_order_release);
        atomic_store_explicit(&g_proc_ctx, 0u, memory_order_release);
        return;
    }
    atomic_store_explicit(&g_proc_ctx, ctx, memory_order_release);
    atomic_store_explicit(&g_proc_cb, (aspf_wave_host_fn)(uintptr_t)fn_ptr, memory_order_release);
}

void aspf_wave_proc_set_cb_cfn(aspf_wave_host_fn fn, uint64_t ctx) {
    if (fn == NULL) {
        atomic_store_explicit(&g_proc_cb, NULL, memory_order_release);
        atomic_store_explicit(&g_proc_ctx, 0u, memory_order_release);
        return;
    }
    atomic_store_explicit(&g_proc_ctx, ctx, memory_order_release);
    atomic_store_explicit(&g_proc_cb, fn, memory_order_release);
}

uint32_t aspf_wave_proc_has_cb(void) {
    return (atomic_load_explicit(&g_proc_cb, memory_order_acquire) != NULL) ? 1u : 0u;
}

int32_t aspf_wave_proc_call_structs(uint32_t op, const void *req_raw, void *rep_raw) {
    if (req_raw == NULL || rep_raw == NULL) {
        return -1;
    }
    aspf_wave_host_fn fn = atomic_load_explicit(&g_proc_cb, memory_order_acquire);
    if (fn == NULL) {
        return -6;
    }
    uint64_t ctx = atomic_load_explicit(&g_proc_ctx, memory_order_acquire);
    return fn(ctx, op, (uint64_t)(uintptr_t)req_raw, (uint64_t)(uintptr_t)rep_raw);
}

int32_t aspf_wave_proc_call_bufs(
    uint32_t op,
    void *req_raw,
    void *rep_raw,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint8_t *out_buf,
    uint32_t out_cap
) {
    if (req_raw == NULL || rep_raw == NULL) {
        return -1;
    }
    if ((in_len != 0u && in_buf == NULL) || (out_cap != 0u && out_buf == NULL)) {
        return -1;
    }
    aspf_wave_host_fn fn = atomic_load_explicit(&g_proc_cb, memory_order_acquire);
    if (fn == NULL) {
        return -6;
    }
    uint64_t ctx = atomic_load_explicit(&g_proc_ctx, memory_order_acquire);
    uint8_t *r = (uint8_t *)req_raw;
    uint64_t in_u64 = (in_len != 0u) ? (uint64_t)(uintptr_t)in_buf : 0u;
    uint64_t out_u64 = (out_cap != 0u) ? (uint64_t)(uintptr_t)out_buf : 0u;
    memcpy(r + 0x08u, &in_len, sizeof(in_len));
    memcpy(r + 0x0Cu, &out_cap, sizeof(out_cap));
    memcpy(r + 0x10u, &in_u64, sizeof(in_u64));
    memcpy(r + 0x18u, &out_u64, sizeof(out_u64));
    return fn(ctx, op, (uint64_t)(uintptr_t)req_raw, (uint64_t)(uintptr_t)rep_raw);
}
