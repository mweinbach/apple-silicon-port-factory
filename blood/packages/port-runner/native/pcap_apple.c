// SPDX-License-Identifier: MIT OR Apache-2.0
// Native C11 bridge for:
//   1. Cross-platform (macOS + iOS) generic middleware observer callback registry.
//   2. macOS-only Apple `libpcap` (`/usr/lib/libpcap.A.tbd`, `<pcap/pcap.h>`)
//      BPF compiler and live capture bridge (returns `ASPF_PCAP_UNAVAILABLE` on iOS).
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE
#endif

#include "pcap_apple.h"

#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#if defined(__APPLE__)
#include <TargetConditionals.h>
#endif

// ---------------------------------------------------------------------------
// 1. Generic middleware observer callback registry (macOS + iOS)
// ---------------------------------------------------------------------------

enum {
    ASPF_MW_OBS_MAX = 16
};

typedef struct {
    uint64_t token;
    uint64_t scope;
    aspf_runner_mw_obs_fn fn;
    uint64_t ctx;
} AspfMwObsSlot;

static pthread_mutex_t g_mw_obs_mu = PTHREAD_MUTEX_INITIALIZER;
static AspfMwObsSlot g_mw_obs_slots[ASPF_MW_OBS_MAX];
static uint64_t g_mw_obs_next_token = 1u;
static _Atomic uint32_t g_mw_obs_active = 0u;

uint64_t aspf_runner_mw_obs_register(uint64_t scope, aspf_runner_mw_obs_fn fn, uint64_t ctx) {
    if (fn == NULL) {
        return 0u;
    }
    uint64_t tok = 0u;
    pthread_mutex_lock(&g_mw_obs_mu);
    for (int i = 0; i < ASPF_MW_OBS_MAX; ++i) {
        if (g_mw_obs_slots[i].fn == NULL) {
            tok = g_mw_obs_next_token++;
            if (tok == 0u) {
                tok = g_mw_obs_next_token++;
            }
            g_mw_obs_slots[i].token = tok;
            g_mw_obs_slots[i].scope = scope;
            g_mw_obs_slots[i].fn = fn;
            g_mw_obs_slots[i].ctx = ctx;
            uint32_t cur = atomic_load_explicit(&g_mw_obs_active, memory_order_relaxed);
            atomic_store_explicit(&g_mw_obs_active, cur + 1u, memory_order_release);
            break;
        }
    }
    pthread_mutex_unlock(&g_mw_obs_mu);
    return tok;
}

uint32_t aspf_runner_mw_obs_unregister(uint64_t token) {
    if (token == 0u) {
        return 0u;
    }
    uint32_t removed = 0u;
    pthread_mutex_lock(&g_mw_obs_mu);
    for (int i = 0; i < ASPF_MW_OBS_MAX; ++i) {
        if (g_mw_obs_slots[i].fn != NULL && g_mw_obs_slots[i].token == token) {
            memset(&g_mw_obs_slots[i], 0, sizeof(g_mw_obs_slots[i]));
            uint32_t cur = atomic_load_explicit(&g_mw_obs_active, memory_order_relaxed);
            if (cur > 0u) {
                atomic_store_explicit(&g_mw_obs_active, cur - 1u, memory_order_release);
            }
            removed = 1u;
            break;
        }
    }
    pthread_mutex_unlock(&g_mw_obs_mu);
    return removed;
}

void aspf_runner_mw_obs_clear_scope(uint64_t scope) {
    if (scope == 0u) {
        return;
    }
    if (atomic_load_explicit(&g_mw_obs_active, memory_order_acquire) == 0u) {
        return;
    }
    pthread_mutex_lock(&g_mw_obs_mu);
    uint32_t rem = 0u;
    for (int i = 0; i < ASPF_MW_OBS_MAX; ++i) {
        if (g_mw_obs_slots[i].fn != NULL && g_mw_obs_slots[i].scope == scope) {
            memset(&g_mw_obs_slots[i], 0, sizeof(g_mw_obs_slots[i]));
        } else if (g_mw_obs_slots[i].fn != NULL) {
            rem++;
        }
    }
    atomic_store_explicit(&g_mw_obs_active, rem, memory_order_release);
    pthread_mutex_unlock(&g_mw_obs_mu);
}

uint32_t aspf_runner_mw_obs_count(uint64_t scope) {
    if (atomic_load_explicit(&g_mw_obs_active, memory_order_acquire) == 0u) {
        return 0u;
    }
    uint32_t count = 0u;
    pthread_mutex_lock(&g_mw_obs_mu);
    for (int i = 0; i < ASPF_MW_OBS_MAX; ++i) {
        if (g_mw_obs_slots[i].fn != NULL &&
            (g_mw_obs_slots[i].scope == 0u || (scope != 0u && g_mw_obs_slots[i].scope == scope))) {
            count++;
        }
    }
    pthread_mutex_unlock(&g_mw_obs_mu);
    return count;
}

int32_t aspf_runner_mw_obs_dispatch(
    uint64_t scope,
    uint32_t event_kind,
    uint64_t a0,
    uint64_t a1,
    const uint8_t *name,
    uint32_t name_len,
    uint32_t flags
) {
    if (atomic_load_explicit(&g_mw_obs_active, memory_order_acquire) == 0u) {
        return 0;
    }
    AspfMwObsSlot snap[ASPF_MW_OBS_MAX];
    int n = 0;
    pthread_mutex_lock(&g_mw_obs_mu);
    for (int i = 0; i < ASPF_MW_OBS_MAX; ++i) {
        if (g_mw_obs_slots[i].fn != NULL &&
            (g_mw_obs_slots[i].scope == 0u || (scope != 0u && g_mw_obs_slots[i].scope == scope))) {
            snap[n++] = g_mw_obs_slots[i];
        }
    }
    pthread_mutex_unlock(&g_mw_obs_mu);
    if (n == 0) {
        return 0;
    }
    uint64_t name_ptr = (name_len > 0u && name != NULL) ? (uint64_t)(uintptr_t)name : 0u;
    int32_t handled = 0;
    for (int i = 0; i < n; ++i) {
        int32_t rc = snap[i].fn(snap[i].ctx, event_kind, a0, a1, name_ptr, name_len, flags);
        if (rc != 0) {
            handled = 1;
            if (event_kind == 0u) {
                break;
            }
        }
    }
    return handled;
}

// ---------------------------------------------------------------------------
// 2. macOS-only Apple `libpcap` bridge
// ---------------------------------------------------------------------------

#if defined(__APPLE__) && !(defined(TARGET_OS_IPHONE) && TARGET_OS_IPHONE)

#include <pcap/pcap.h>

enum {
    ASPF_PCAP_MAX_HANDLES = 64,
    ASPF_PCAP_MAX_EXPR_LEN = 65536,
    ASPF_PCAP_MAX_IFACE_LEN = 255,
    ASPF_PCAP_MAX_INSNS = 65536,
    ASPF_PCAP_MAX_PKT_LEN = 4 * 1024 * 1024,
    ASPF_PCAP_MAX_ERR_OUT = 512
};

typedef struct {
    pcap_t *pcap;
    uint64_t gen;
    uint32_t refs;
    bool active;
    bool closing;
    bool has_pending;
    uint32_t pend_sec;
    uint32_t pend_usec;
    uint32_t pend_caplen;
    uint32_t pend_origlen;
    uint8_t *pend_data;
} AspfPcapSlot;

static pthread_mutex_t g_pcap_mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_mutex_t g_pcap_compile_mu = PTHREAD_MUTEX_INITIALIZER;
static AspfPcapSlot g_pcap_slots[ASPF_PCAP_MAX_HANDLES];
static uint64_t g_pcap_next_gen = 1u;

static void pcap_wr_u16_le(uint8_t *dst, uint16_t v) {
    dst[0] = (uint8_t)(v & 0xFFu);
    dst[1] = (uint8_t)((v >> 8u) & 0xFFu);
}

static void pcap_wr_u32_le(uint8_t *dst, uint32_t v) {
    dst[0] = (uint8_t)(v & 0xFFu);
    dst[1] = (uint8_t)((v >> 8u) & 0xFFu);
    dst[2] = (uint8_t)((v >> 16u) & 0xFFu);
    dst[3] = (uint8_t)((v >> 24u) & 0xFFu);
}

static uint16_t pcap_rd_u16_le(const uint8_t *src) {
    return (uint16_t)((uint16_t)src[0] | ((uint16_t)src[1] << 8u));
}

static uint32_t pcap_rd_u32_le(const uint8_t *src) {
    return (uint32_t)src[0] |
           ((uint32_t)src[1] << 8u) |
           ((uint32_t)src[2] << 16u) |
           ((uint32_t)src[3] << 24u);
}

static uint32_t pcap_copy_err(uint8_t *out_buf, uint32_t out_cap, const char *msg, const char *fallback) {
    const char *s = (msg != NULL && msg[0] != '\0') ? msg : fallback;
    size_t n = strlen(s);
    if (n > ASPF_PCAP_MAX_ERR_OUT) {
        n = ASPF_PCAP_MAX_ERR_OUT;
    }
    if (out_buf == NULL || out_cap == 0u) {
        return 0u;
    }
    if (n > (size_t)out_cap) {
        n = (size_t)out_cap;
    }
    if (n > 0u) {
        memcpy(out_buf, s, n);
    }
    return (uint32_t)n;
}

static void pcap_slot_clear_pending_locked(AspfPcapSlot *s) {
    if (s->pend_data != NULL) {
        free(s->pend_data);
        s->pend_data = NULL;
    }
    s->has_pending = false;
    s->pend_sec = 0u;
    s->pend_usec = 0u;
    s->pend_caplen = 0u;
    s->pend_origlen = 0u;
}

static int pcap_acquire_slot(uint64_t host_id, bool allow_closing, pcap_t **out_pcap) {
    *out_pcap = NULL;
    if (host_id == 0u) {
        return -1;
    }
    uint64_t idx = host_id & 0xFFFFu;
    uint64_t gen = host_id >> 16u;
    if (idx >= ASPF_PCAP_MAX_HANDLES || gen == 0u) {
        return -1;
    }
    int found = -1;
    pthread_mutex_lock(&g_pcap_mu);
    AspfPcapSlot *s = &g_pcap_slots[idx];
    if (s->active && s->gen == gen && s->pcap != NULL && (allow_closing || !s->closing)) {
        if (s->refs < UINT32_MAX - 1u) {
            s->refs++;
            *out_pcap = s->pcap;
            found = (int)idx;
        }
    }
    pthread_mutex_unlock(&g_pcap_mu);
    return found;
}

static void pcap_release_slot(int idx, bool drop_owner) {
    if (idx < 0 || idx >= ASPF_PCAP_MAX_HANDLES) {
        return;
    }
    pcap_t *to_close = NULL;
    pthread_mutex_lock(&g_pcap_mu);
    AspfPcapSlot *s = &g_pcap_slots[idx];
    if (s->refs > 0u) {
        s->refs--;
    }
    if (drop_owner && s->refs > 0u) {
        s->refs--;
    }
    if (s->closing && s->refs == 0u) {
        to_close = s->pcap;
        pcap_slot_clear_pending_locked(s);
        memset(s, 0, sizeof(*s));
    }
    pthread_mutex_unlock(&g_pcap_mu);
    if (to_close != NULL) {
        pcap_close(to_close);
    }
}

static int32_t pcap_op_compile(
    int32_t linktype,
    int32_t snaplen,
    int32_t optimize,
    uint32_t netmask,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep_u64
) {
    if (in_len > ASPF_PCAP_MAX_EXPR_LEN || (in_len > 0u && in_buf == NULL)) {
        return ASPF_PCAP_INVALID_ARG;
    }
    if (in_len > 0u && memchr(in_buf, 0, in_len) != NULL) {
        return ASPF_PCAP_INVALID_ARG;
    }
    char *expr = (char *)malloc((size_t)in_len + 1u);
    if (expr == NULL) {
        return ASPF_PCAP_UNAVAILABLE;
    }
    if (in_len > 0u) {
        memcpy(expr, in_buf, in_len);
    }
    expr[in_len] = '\0';

    int eff_snap = (snaplen > 64) ? (int)snaplen : 64;
    if (eff_snap > ASPF_PCAP_MAX_PKT_LEN) {
        eff_snap = ASPF_PCAP_MAX_PKT_LEN;
    }
    pcap_t *dead = pcap_open_dead((int)linktype, eff_snap);
    if (dead == NULL) {
        free(expr);
        rep_u64[0] = 1u;
        rep_u64[4] = pcap_copy_err(out_buf, out_cap, NULL, "pcap_open_dead failed");
        return ASPF_PCAP_OK;
    }

    struct bpf_program prog;
    memset(&prog, 0, sizeof(prog));
    pthread_mutex_lock(&g_pcap_compile_mu);
    int rc = pcap_compile(dead, &prog, expr, optimize != 0 ? 1 : 0, (bpf_u_int32)netmask);
    pthread_mutex_unlock(&g_pcap_compile_mu);
    free(expr);

    if (rc != 0) {
        const char *err = pcap_geterr(dead);
        rep_u64[0] = 1u;
        rep_u64[4] = pcap_copy_err(out_buf, out_cap, err, "syntax error in filter expression");
        pcap_close(dead);
        return ASPF_PCAP_OK;
    }
    if (prog.bf_len > ASPF_PCAP_MAX_INSNS || (prog.bf_len > 0u && prog.bf_insns == NULL)) {
        pcap_freecode(&prog);
        pcap_close(dead);
        rep_u64[0] = 1u;
        rep_u64[4] = pcap_copy_err(out_buf, out_cap, NULL, "compiled BPF program exceeds limit");
        return ASPF_PCAP_OK;
    }
    uint32_t need = (uint32_t)prog.bf_len * 8u;
    if (need > out_cap || (need > 0u && out_buf == NULL)) {
        pcap_freecode(&prog);
        pcap_close(dead);
        rep_u64[4] = need;
        return ASPF_PCAP_BUFFER_TOO_SMALL;
    }
    for (unsigned int i = 0u; i < prog.bf_len; ++i) {
        const struct bpf_insn *ins = &prog.bf_insns[i];
        uint8_t *dst = out_buf + (size_t)i * 8u;
        pcap_wr_u16_le(dst, ins->code);
        dst[2] = ins->jt;
        dst[3] = ins->jf;
        pcap_wr_u32_le(dst + 4u, ins->k);
    }
    uint32_t count = (uint32_t)prog.bf_len;
    pcap_freecode(&prog);
    pcap_close(dead);
    rep_u64[0] = 0u;
    rep_u64[1] = count;
    rep_u64[4] = need;
    return ASPF_PCAP_OK;
}

static int32_t pcap_op_open(
    int32_t snaplen,
    int32_t promisc,
    int32_t to_ms,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep_u64
) {
    if (in_len == 0u || in_len > ASPF_PCAP_MAX_IFACE_LEN || in_buf == NULL) {
        return ASPF_PCAP_INVALID_ARG;
    }
    if (memchr(in_buf, 0, in_len) != NULL) {
        return ASPF_PCAP_INVALID_ARG;
    }
    char iface[ASPF_PCAP_MAX_IFACE_LEN + 1];
    memcpy(iface, in_buf, in_len);
    iface[in_len] = '\0';

    int eff_snap = (snaplen > 0) ? (int)snaplen : 65535;
    if (eff_snap > ASPF_PCAP_MAX_PKT_LEN) {
        eff_snap = ASPF_PCAP_MAX_PKT_LEN;
    }
    char errbuf[PCAP_ERRBUF_SIZE];
    memset(errbuf, 0, sizeof(errbuf));
    pcap_t *p = pcap_open_live(iface, eff_snap, promisc != 0 ? 1 : 0, (int)to_ms, errbuf);
    if (p == NULL) {
        rep_u64[0] = 1u;
        rep_u64[4] = pcap_copy_err(out_buf, out_cap, errbuf, "Permission denied opening capture device");
        return ASPF_PCAP_OK;
    }

    int dlt = pcap_datalink(p);
    int snap = pcap_snapshot(p);
    uint64_t host_id = 0u;
    pthread_mutex_lock(&g_pcap_mu);
    for (int i = 0; i < ASPF_PCAP_MAX_HANDLES; ++i) {
        if (!g_pcap_slots[i].active) {
            uint64_t gen = g_pcap_next_gen++;
            if ((gen & 0x0000FFFFFFFFFFFFULL) == 0u) {
                g_pcap_next_gen = 1u;
                gen = g_pcap_next_gen++;
            }
            memset(&g_pcap_slots[i], 0, sizeof(g_pcap_slots[i]));
            g_pcap_slots[i].pcap = p;
            g_pcap_slots[i].gen = gen;
            g_pcap_slots[i].refs = 1u;
            g_pcap_slots[i].active = true;
            g_pcap_slots[i].closing = false;
            host_id = (gen << 16u) | (uint64_t)(uint32_t)i;
            break;
        }
    }
    pthread_mutex_unlock(&g_pcap_mu);
    if (host_id == 0u) {
        pcap_close(p);
        rep_u64[0] = 1u;
        rep_u64[4] = pcap_copy_err(out_buf, out_cap, NULL, "Too many open live capture handles");
        return ASPF_PCAP_OK;
    }
    rep_u64[0] = 0u;
    rep_u64[1] = host_id;
    rep_u64[2] = (uint64_t)(uint32_t)dlt;
    rep_u64[3] = (uint64_t)(uint32_t)snap;
    return ASPF_PCAP_OK;
}

static int32_t pcap_op_close(uint64_t host_id) {
    if (host_id == 0u) {
        return ASPF_PCAP_OK;
    }
    uint64_t idx = host_id & 0xFFFFu;
    uint64_t gen = host_id >> 16u;
    if (idx >= ASPF_PCAP_MAX_HANDLES || gen == 0u) {
        return ASPF_PCAP_OK;
    }
    pcap_t *p = NULL;
    bool matched = false;
    pthread_mutex_lock(&g_pcap_mu);
    AspfPcapSlot *s = &g_pcap_slots[idx];
    if (s->active && s->gen == gen && !s->closing && s->pcap != NULL) {
        s->closing = true;
        s->refs++;
        p = s->pcap;
        matched = true;
    }
    pthread_mutex_unlock(&g_pcap_mu);
    if (!matched) {
        return ASPF_PCAP_OK;
    }
    pcap_breakloop(p);
    pcap_release_slot((int)idx, true);
    return ASPF_PCAP_OK;
}

static int32_t pcap_op_breakloop(uint64_t host_id) {
    pcap_t *p = NULL;
    int idx = pcap_acquire_slot(host_id, true, &p);
    if (idx < 0) {
        return ASPF_PCAP_OK;
    }
    pcap_breakloop(p);
    pcap_release_slot(idx, false);
    return ASPF_PCAP_OK;
}

static int32_t pcap_op_setfilter(
    uint64_t host_id,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint64_t *rep_u64
) {
    if ((in_len % 8u) != 0u || (in_len > 0u && in_buf == NULL)) {
        return ASPF_PCAP_INVALID_ARG;
    }
    uint32_t n = in_len / 8u;
    if (n > ASPF_PCAP_MAX_INSNS) {
        return ASPF_PCAP_INVALID_ARG;
    }
    pcap_t *p = NULL;
    int idx = pcap_acquire_slot(host_id, false, &p);
    if (idx < 0) {
        rep_u64[0] = (uint64_t)(int64_t)-1;
        return ASPF_PCAP_OK;
    }
    struct bpf_insn *insns = NULL;
    if (n > 0u) {
        insns = (struct bpf_insn *)malloc((size_t)n * sizeof(struct bpf_insn));
        if (insns == NULL) {
            pcap_release_slot(idx, false);
            rep_u64[0] = (uint64_t)(int64_t)-1;
            return ASPF_PCAP_OK;
        }
        for (uint32_t i = 0u; i < n; ++i) {
            const uint8_t *src = in_buf + (size_t)i * 8u;
            insns[i].code = pcap_rd_u16_le(src);
            insns[i].jt = src[2];
            insns[i].jf = src[3];
            insns[i].k = pcap_rd_u32_le(src + 4u);
        }
    }
    struct bpf_program prog;
    prog.bf_len = (unsigned int)n;
    prog.bf_insns = insns;
    int rc = pcap_setfilter(p, &prog);
    free(insns);
    pcap_release_slot(idx, false);
    rep_u64[0] = (uint64_t)(int64_t)rc;
    return ASPF_PCAP_OK;
}

static int32_t pcap_op_read(
    uint64_t host_id,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep_u64
) {
    pcap_t *p = NULL;
    int idx = pcap_acquire_slot(host_id, false, &p);
    if (idx < 0) {
        rep_u64[0] = 2u; // Break / closed
        return ASPF_PCAP_OK;
    }

    // Drain any oversized packet stashed on a previous `BUFFER_TOO_SMALL` retry.
    pthread_mutex_lock(&g_pcap_mu);
    AspfPcapSlot *s = &g_pcap_slots[idx];
    if (s->has_pending) {
        uint32_t caplen = s->pend_caplen;
        if (caplen > out_cap || (caplen > 0u && out_buf == NULL)) {
            rep_u64[4] = caplen;
            pthread_mutex_unlock(&g_pcap_mu);
            pcap_release_slot(idx, false);
            return ASPF_PCAP_BUFFER_TOO_SMALL;
        }
        if (caplen > 0u && s->pend_data != NULL) {
            memcpy(out_buf, s->pend_data, caplen);
        }
        rep_u64[0] = 0u;
        rep_u64[1] = (uint64_t)s->pend_sec | ((uint64_t)s->pend_usec << 32u);
        rep_u64[2] = caplen;
        rep_u64[3] = s->pend_origlen;
        rep_u64[4] = caplen;
        pcap_slot_clear_pending_locked(s);
        pthread_mutex_unlock(&g_pcap_mu);
        pcap_release_slot(idx, false);
        return ASPF_PCAP_OK;
    }
    pthread_mutex_unlock(&g_pcap_mu);

    struct pcap_pkthdr *hdr = NULL;
    const u_char *data = NULL;
    int rc = pcap_next_ex(p, &hdr, &data);
    int32_t status = ASPF_PCAP_OK;
    if (rc == 1 && hdr != NULL) {
        uint32_t caplen = (uint32_t)hdr->caplen;
        uint32_t origlen = (uint32_t)hdr->len;
        uint32_t sec = (uint32_t)hdr->ts.tv_sec;
        uint32_t usec = (uint32_t)hdr->ts.tv_usec;
        if (caplen > ASPF_PCAP_MAX_PKT_LEN) {
            rep_u64[0] = 3u;
            rep_u64[4] = pcap_copy_err(out_buf, out_cap, NULL, "Captured packet exceeds limit");
        } else if (caplen > out_cap || (caplen > 0u && out_buf == NULL)) {
            uint8_t *copy = NULL;
            if (caplen > 0u && data != NULL) {
                copy = (uint8_t *)malloc(caplen);
                if (copy != NULL) {
                    memcpy(copy, data, caplen);
                }
            }
            if (caplen > 0u && copy == NULL) {
                rep_u64[0] = 3u;
                rep_u64[4] = pcap_copy_err(out_buf, out_cap, NULL, "Out of memory buffering packet");
            } else {
                pthread_mutex_lock(&g_pcap_mu);
                pcap_slot_clear_pending_locked(&g_pcap_slots[idx]);
                g_pcap_slots[idx].has_pending = true;
                g_pcap_slots[idx].pend_sec = sec;
                g_pcap_slots[idx].pend_usec = usec;
                g_pcap_slots[idx].pend_caplen = caplen;
                g_pcap_slots[idx].pend_origlen = origlen;
                g_pcap_slots[idx].pend_data = copy;
                pthread_mutex_unlock(&g_pcap_mu);
                rep_u64[4] = caplen;
                status = ASPF_PCAP_BUFFER_TOO_SMALL;
            }
        } else {
            if (caplen > 0u && data != NULL) {
                memcpy(out_buf, data, caplen);
            }
            rep_u64[0] = 0u;
            rep_u64[1] = (uint64_t)sec | ((uint64_t)usec << 32u);
            rep_u64[2] = caplen;
            rep_u64[3] = origlen;
            rep_u64[4] = caplen;
        }
    } else if (rc == 0) {
        rep_u64[0] = 1u; // Timeout
    } else if (rc == PCAP_ERROR_BREAK) {
        rep_u64[0] = 2u; // Break
    } else {
        rep_u64[0] = 3u; // Error
        rep_u64[4] = pcap_copy_err(out_buf, out_cap, pcap_geterr(p), "pcap_next_ex failed");
    }
    pcap_release_slot(idx, false);
    return status;
}

static int32_t pcap_op_send(
    uint64_t host_id,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint64_t *rep_u64
) {
    if (in_len > ASPF_PCAP_MAX_PKT_LEN || (in_len > 0u && in_buf == NULL)) {
        return ASPF_PCAP_INVALID_ARG;
    }
    pcap_t *p = NULL;
    int idx = pcap_acquire_slot(host_id, false, &p);
    if (idx < 0) {
        rep_u64[0] = (uint64_t)(int64_t)-1;
        return ASPF_PCAP_OK;
    }
    static const uint8_t empty_byte = 0u;
    const u_char *ptr = (in_len > 0u) ? (const u_char *)in_buf : (const u_char *)&empty_byte;
    int rc = pcap_sendpacket(p, ptr, (int)in_len);
    pcap_release_slot(idx, false);
    rep_u64[0] = (uint64_t)(int64_t)rc;
    return ASPF_PCAP_OK;
}

static int32_t pcap_op_setnonblock(uint64_t host_id, int32_t nonblock, uint64_t *rep_u64) {
    pcap_t *p = NULL;
    int idx = pcap_acquire_slot(host_id, false, &p);
    if (idx < 0) {
        rep_u64[0] = (uint64_t)(int64_t)-1;
        return ASPF_PCAP_OK;
    }
    char errbuf[PCAP_ERRBUF_SIZE];
    memset(errbuf, 0, sizeof(errbuf));
    int rc = pcap_setnonblock(p, nonblock != 0 ? 1 : 0, errbuf);
    pcap_release_slot(idx, false);
    rep_u64[0] = (uint64_t)(int64_t)rc;
    return ASPF_PCAP_OK;
}

static int32_t pcap_op_getnonblock(uint64_t host_id, uint64_t *rep_u64) {
    pcap_t *p = NULL;
    int idx = pcap_acquire_slot(host_id, false, &p);
    if (idx < 0) {
        rep_u64[0] = (uint64_t)(int64_t)-1;
        return ASPF_PCAP_OK;
    }
    char errbuf[PCAP_ERRBUF_SIZE];
    memset(errbuf, 0, sizeof(errbuf));
    int rc = pcap_getnonblock(p, errbuf);
    pcap_release_slot(idx, false);
    rep_u64[0] = (uint64_t)(int64_t)rc;
    return ASPF_PCAP_OK;
}

int32_t aspf_runner_pcap_dispatch(
    uint32_t subop,
    uint64_t a0,
    uint64_t a1,
    uint64_t a2,
    uint64_t a3,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep_u64
) {
    if (rep_u64 == NULL) {
        return ASPF_PCAP_INVALID_ARG;
    }
    memset(rep_u64, 0, 6u * sizeof(uint64_t));
    switch (subop) {
        case 0u:
            return pcap_op_compile(
                (int32_t)(uint32_t)a0,
                (int32_t)(uint32_t)a1,
                (int32_t)(uint32_t)a2,
                (uint32_t)a3,
                in_buf,
                in_len,
                out_buf,
                out_cap,
                rep_u64
            );
        case 1u:
            return pcap_op_open(
                (int32_t)(uint32_t)a0,
                (int32_t)(uint32_t)a1,
                (int32_t)(uint32_t)a2,
                in_buf,
                in_len,
                out_buf,
                out_cap,
                rep_u64
            );
        case 2u:
            return pcap_op_close(a0);
        case 3u:
            return pcap_op_breakloop(a0);
        case 4u:
            return pcap_op_setfilter(a0, in_buf, in_len, rep_u64);
        case 5u:
            return pcap_op_read(a0, out_buf, out_cap, rep_u64);
        case 6u:
            return pcap_op_send(a0, in_buf, in_len, rep_u64);
        case 7u:
            return pcap_op_setnonblock(a0, (int32_t)(uint32_t)a1, rep_u64);
        case 8u:
            return pcap_op_getnonblock(a0, rep_u64);
        default:
            return ASPF_PCAP_INVALID_ARG;
    }
}

#else

int32_t aspf_runner_pcap_dispatch(
    uint32_t subop,
    uint64_t a0,
    uint64_t a1,
    uint64_t a2,
    uint64_t a3,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint8_t *out_buf,
    uint32_t out_cap,
    uint64_t *rep_u64
) {
    (void)subop;
    (void)a0;
    (void)a1;
    (void)a2;
    (void)a3;
    (void)in_buf;
    (void)in_len;
    (void)out_buf;
    (void)out_cap;
    if (rep_u64 != NULL) {
        memset(rep_u64, 0, 6u * sizeof(uint64_t));
    }
    return ASPF_PCAP_UNAVAILABLE;
}

#endif
