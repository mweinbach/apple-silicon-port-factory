// SPDX-License-Identifier: MIT OR Apache-2.0
// Native macOS-only opt-in `dlopen` bridge for `WAVE_OP_STEAM_EOS_OP`
// (`0x1604`) subops `110..=112` (hostfxr and Unity Mono vprintf).
// Strictly opt-in: never probes system, Homebrew, home, or framework paths.
// Zero private Apple SPI; zero direct dylib links (`dlopen`/`dlsym` live in
// `libSystem.B.dylib`). On iOS (`TARGET_OS_IPHONE`) and non-Apple targets,
// compiles without `<dlfcn.h>` and returns `ASPF_DOTNET_UNAVAILABLE` (`-38`).
#if defined(__APPLE__)
#define _DARWIN_C_SOURCE
#endif

#include "dotnet_opt_bridge.h"

#include <stddef.h>

#if defined(__APPLE__)
#include <TargetConditionals.h>
#endif

#if defined(__APPLE__) && !(defined(TARGET_OS_IPHONE) && TARGET_OS_IPHONE)

#include <dlfcn.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>

typedef int (*aspf_hostfxr_main_fn)(int argc, const char **argv);
typedef int (*aspf_hostfxr_main_startupinfo_fn)(
    int argc,
    const char **argv,
    const char *host_path,
    const char *dotnet_root,
    const char *app_path
);
typedef int (*aspf_mono_vprintf_fn)(const char *fmt, va_list ap);
typedef void (*aspf_mono_set_vprintf_fn)(aspf_mono_vprintf_fn fn);

typedef struct {
    char *canonical_path;
    void *handle;
    uint32_t refs;
    aspf_hostfxr_main_fn main_fn;
    aspf_hostfxr_main_startupinfo_fn main_startupinfo_fn;
} AspfHostfxrEntry;

typedef struct {
    char *canonical_path;
    void *handle;
    uint32_t refs;
    aspf_mono_set_vprintf_fn set_vprintf_fn;
} AspfMonoEntry;

static pthread_mutex_t g_dotnet_mu = PTHREAD_MUTEX_INITIALIZER;
static AspfHostfxrEntry *g_hostfxr = NULL;
static AspfMonoEntry *g_mono = NULL;

// Safe AAPCS64 trampoline installed into native ARM64 Mono whenever a guest
// registers a non-zero `mono_unity_set_vprintf_func` callback VA. Never reads
// guest memory or jumps to x86-64 code on Mono/GC threads.
static int aspf_mono_vprintf_trampoline(const char *fmt, va_list ap) {
    if (fmt == NULL) {
        return 0;
    }
    char buf[4096];
    int n = vsnprintf(buf, sizeof(buf), fmt, ap);
    if (n <= 0) {
        return n;
    }
    size_t write_len = (size_t)n;
    if (write_len >= sizeof(buf)) {
        write_len = sizeof(buf) - 1u;
    }
    if (write_len > 0u) {
        (void)fwrite(buf, 1u, write_len, stderr);
    }
    return (int)write_len;
}

static const char *aspf_read_env_opt(const char *primary, const char *fallback) {
    const char *v = getenv(primary);
    if (v != NULL && v[0] != '\0') {
        return v;
    }
    v = getenv(fallback);
    if (v != NULL && v[0] != '\0') {
        return v;
    }
    return NULL;
}

// Validate an explicit absolute path (rejects NULL, empty, relative, embedded
// NUL, unresolved symlinks, and non-regular files after `realpath`).
// Caller takes ownership of the returned heap string.
static char *aspf_validate_dylib_path(const char *raw, size_t raw_len) {
    if (raw == NULL || raw_len == 0u || raw[0] != '/') {
        return NULL;
    }
    if (memchr(raw, '\0', raw_len) != NULL) {
        return NULL;
    }
    char *canon = realpath(raw, NULL);
    if (canon == NULL || canon[0] != '/') {
        free(canon);
        return NULL;
    }
    struct stat st;
    if (stat(canon, &st) != 0 || !S_ISREG(st.st_mode)) {
        free(canon);
        return NULL;
    }
    return canon;
}

#define ASPF_LOAD_SYM(dst, handle, sym_name)   \
    do {                                       \
        void *_sym = dlsym((handle), (sym_name)); \
        (dst) = NULL;                          \
        if (_sym != NULL) {                    \
            memcpy(&(dst), &_sym, sizeof(dst)); \
        }                                      \
    } while (0)

static void aspf_hostfxr_destroy(AspfHostfxrEntry *e) {
    if (e == NULL) {
        return;
    }
    if (e->handle != NULL) {
        (void)dlclose(e->handle);
    }
    free(e->canonical_path);
    free(e);
}

static void aspf_mono_destroy(AspfMonoEntry *e) {
    if (e == NULL) {
        return;
    }
    if (e->handle != NULL) {
        if (e->set_vprintf_fn != NULL) {
            e->set_vprintf_fn(NULL);
        }
        (void)dlclose(e->handle);
    }
    free(e->canonical_path);
    free(e);
}

static AspfHostfxrEntry *aspf_hostfxr_acquire(void) {
    const char *raw = aspf_read_env_opt("PORT_HOSTFXR_PATH", "AW2_HOSTFXR_PATH");
    if (raw == NULL) {
        return NULL;
    }
    char *canon = aspf_validate_dylib_path(raw, strlen(raw));
    if (canon == NULL) {
        return NULL;
    }

    AspfHostfxrEntry *result = NULL;
    AspfHostfxrEntry *to_close = NULL;

    pthread_mutex_lock(&g_dotnet_mu);
    if (g_hostfxr != NULL && strcmp(g_hostfxr->canonical_path, canon) == 0) {
        if (g_hostfxr->refs < UINT32_MAX) {
            g_hostfxr->refs++;
            result = g_hostfxr;
        }
        pthread_mutex_unlock(&g_dotnet_mu);
        free(canon);
        return result;
    }

    void *handle = dlopen(canon, RTLD_LAZY | RTLD_LOCAL);
    if (handle != NULL) {
        AspfHostfxrEntry *fresh = (AspfHostfxrEntry *)calloc(1u, sizeof(*fresh));
        if (fresh != NULL) {
            fresh->canonical_path = canon;
            canon = NULL;
            fresh->handle = handle;
            fresh->refs = 2u; // 1 for global cache + 1 for caller.
            ASPF_LOAD_SYM(fresh->main_fn, handle, "hostfxr_main");
            ASPF_LOAD_SYM(fresh->main_startupinfo_fn, handle, "hostfxr_main_startupinfo");
            AspfHostfxrEntry *old = g_hostfxr;
            g_hostfxr = fresh;
            if (old != NULL && old->refs > 0u) {
                old->refs--;
                if (old->refs == 0u) {
                    to_close = old;
                }
            }
            result = fresh;
        } else {
            (void)dlclose(handle);
        }
    }
    pthread_mutex_unlock(&g_dotnet_mu);

    free(canon);
    aspf_hostfxr_destroy(to_close);
    return result;
}

static void aspf_hostfxr_release(AspfHostfxrEntry *e) {
    if (e == NULL) {
        return;
    }
    AspfHostfxrEntry *to_close = NULL;
    pthread_mutex_lock(&g_dotnet_mu);
    if (e->refs > 0u) {
        e->refs--;
        if (e->refs == 0u) {
            to_close = e;
        }
    }
    pthread_mutex_unlock(&g_dotnet_mu);
    aspf_hostfxr_destroy(to_close);
}

static AspfMonoEntry *aspf_mono_acquire(int allow_load) {
    if (!allow_load) {
        AspfMonoEntry *existing = NULL;
        pthread_mutex_lock(&g_dotnet_mu);
        if (g_mono != NULL && g_mono->handle != NULL && g_mono->refs < UINT32_MAX) {
            g_mono->refs++;
            existing = g_mono;
        }
        pthread_mutex_unlock(&g_dotnet_mu);
        return existing;
    }

    const char *raw = aspf_read_env_opt("PORT_MONO_PATH", "AW2_MONO_PATH");
    if (raw == NULL) {
        return NULL;
    }
    char *canon = aspf_validate_dylib_path(raw, strlen(raw));
    if (canon == NULL) {
        return NULL;
    }

    AspfMonoEntry *result = NULL;
    AspfMonoEntry *to_close = NULL;

    pthread_mutex_lock(&g_dotnet_mu);
    if (g_mono != NULL && strcmp(g_mono->canonical_path, canon) == 0) {
        if (g_mono->refs < UINT32_MAX) {
            g_mono->refs++;
            result = g_mono;
        }
        pthread_mutex_unlock(&g_dotnet_mu);
        free(canon);
        return result;
    }

    void *handle = dlopen(canon, RTLD_LAZY | RTLD_LOCAL);
    if (handle != NULL) {
        AspfMonoEntry *fresh = (AspfMonoEntry *)calloc(1u, sizeof(*fresh));
        if (fresh != NULL) {
            fresh->canonical_path = canon;
            canon = NULL;
            fresh->handle = handle;
            fresh->refs = 2u; // 1 for global cache + 1 for caller.
            ASPF_LOAD_SYM(fresh->set_vprintf_fn, handle, "mono_unity_set_vprintf_func");
            AspfMonoEntry *old = g_mono;
            g_mono = fresh;
            if (old != NULL && old->refs > 0u) {
                old->refs--;
                if (old->refs == 0u) {
                    to_close = old;
                }
            }
            result = fresh;
        } else {
            (void)dlclose(handle);
        }
    }
    pthread_mutex_unlock(&g_dotnet_mu);

    free(canon);
    aspf_mono_destroy(to_close);
    return result;
}

static void aspf_mono_release(AspfMonoEntry *e) {
    if (e == NULL) {
        return;
    }
    AspfMonoEntry *to_close = NULL;
    pthread_mutex_lock(&g_dotnet_mu);
    if (e->refs > 0u) {
        e->refs--;
        if (e->refs == 0u) {
            to_close = e;
        }
    }
    pthread_mutex_unlock(&g_dotnet_mu);
    aspf_mono_destroy(to_close);
}

static int aspf_rd_u32_le(const uint8_t *buf, size_t len, size_t *pos, uint32_t *out) {
    if (*pos > len || len - *pos < 4u) {
        return 0;
    }
    uint32_t v = (uint32_t)buf[*pos]
        | ((uint32_t)buf[*pos + 1u] << 8u)
        | ((uint32_t)buf[*pos + 2u] << 16u)
        | ((uint32_t)buf[*pos + 3u] << 24u);
    *pos += 4u;
    *out = v;
    return 1;
}

static int aspf_rd_cstr_into(
    const uint8_t *buf,
    size_t len,
    size_t *pos,
    char *arena,
    size_t arena_cap,
    size_t *arena_pos,
    int allow_none,
    const char **out_ptr
) {
    uint32_t slen = 0u;
    if (!aspf_rd_u32_le(buf, len, pos, &slen)) {
        return 0;
    }
    if (allow_none && slen == ASPF_DOTNET_OPT_NONE_LEN) {
        *out_ptr = NULL;
        return 1;
    }
    size_t n = (size_t)slen;
    if (n > len - *pos) {
        return 0;
    }
    if (n > 0u && memchr(buf + *pos, '\0', n) != NULL) {
        return 0;
    }
    if (n >= arena_cap || *arena_pos > arena_cap - (n + 1u)) {
        return 0;
    }
    char *dst = arena + *arena_pos;
    if (n > 0u) {
        memcpy(dst, buf + *pos, n);
    }
    dst[n] = '\0';
    *pos += n;
    *arena_pos += n + 1u;
    *out_ptr = dst;
    return 1;
}

static int32_t aspf_dispatch_hostfxr(
    int with_startupinfo,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint64_t *rep_u64
) {
    if (in_len > ASPF_DOTNET_MAX_PAYLOAD || in_len < 4u || in_buf == NULL) {
        return ASPF_DOTNET_INVALID_ARG;
    }
    size_t len = (size_t)in_len;
    size_t pos = 0u;
    uint32_t argc = 0u;
    if (!aspf_rd_u32_le(in_buf, len, &pos, &argc) || argc > ASPF_DOTNET_MAX_ARGC) {
        return ASPF_DOTNET_INVALID_ARG;
    }

    // Each `lp32` string consumes `4 + slen` input bytes and emits `slen + 1`
    // arena bytes, so `len + 1` is always sufficient.
    size_t arena_cap = len + 1u;
    char *arena = (char *)malloc(arena_cap);
    const char **argv = (const char **)calloc((size_t)argc + 1u, sizeof(*argv));
    if (arena == NULL || argv == NULL) {
        free(arena);
        free(argv);
        return ASPF_DOTNET_UNAVAILABLE;
    }

    size_t arena_pos = 0u;
    const char *host_path = NULL;
    const char *dotnet_root = NULL;
    const char *app_path = NULL;
    int parse_ok = 1;

    for (uint32_t i = 0u; i < argc; i++) {
        if (!aspf_rd_cstr_into(in_buf, len, &pos, arena, arena_cap, &arena_pos, 0, &argv[i])) {
            parse_ok = 0;
            break;
        }
    }
    argv[argc] = NULL;

    if (parse_ok && with_startupinfo) {
        if (!aspf_rd_cstr_into(in_buf, len, &pos, arena, arena_cap, &arena_pos, 1, &host_path) ||
            !aspf_rd_cstr_into(in_buf, len, &pos, arena, arena_cap, &arena_pos, 1, &dotnet_root) ||
            !aspf_rd_cstr_into(in_buf, len, &pos, arena, arena_cap, &arena_pos, 1, &app_path)) {
            parse_ok = 0;
        }
    }
    if (!parse_ok || pos != len) {
        free(arena);
        free(argv);
        return ASPF_DOTNET_INVALID_ARG;
    }

    AspfHostfxrEntry *entry = aspf_hostfxr_acquire();
    int32_t status = ASPF_DOTNET_UNAVAILABLE;
    if (entry != NULL) {
        if (!with_startupinfo && entry->main_fn != NULL) {
            int rc = entry->main_fn((int)argc, argv);
            rep_u64[0] = (uint64_t)(uint32_t)(int32_t)rc;
            status = ASPF_DOTNET_OK;
        } else if (with_startupinfo && entry->main_startupinfo_fn != NULL) {
            int rc = entry->main_startupinfo_fn((int)argc, argv, host_path, dotnet_root, app_path);
            rep_u64[0] = (uint64_t)(uint32_t)(int32_t)rc;
            status = ASPF_DOTNET_OK;
        }
        aspf_hostfxr_release(entry);
    }

    free(arena);
    free(argv);
    return status;
}

static int32_t aspf_dispatch_mono_set_vprintf(uint64_t a0, uint32_t in_len, uint64_t *rep_u64) {
    if (in_len != 0u) {
        return ASPF_DOTNET_INVALID_ARG;
    }
    int enable = (a0 != 0u) ? 1 : 0;
    if (!enable) {
        // Clearing when Mono is not already loaded must not trigger `dlopen`.
        AspfMonoEntry *existing = aspf_mono_acquire(0);
        if (existing != NULL) {
            if (existing->set_vprintf_fn != NULL) {
                existing->set_vprintf_fn(NULL);
                rep_u64[0] = 1u;
            }
            aspf_mono_release(existing);
        }
        return ASPF_DOTNET_OK;
    }

    AspfMonoEntry *entry = aspf_mono_acquire(1);
    if (entry == NULL) {
        return ASPF_DOTNET_UNAVAILABLE;
    }
    int32_t status = ASPF_DOTNET_UNAVAILABLE;
    if (entry->set_vprintf_fn != NULL) {
        // Never pass a raw Win64 guest function pointer; install the safe
        // AAPCS64 trampoline instead.
        entry->set_vprintf_fn(aspf_mono_vprintf_trampoline);
        rep_u64[0] = 1u;
        status = ASPF_DOTNET_OK;
    }
    aspf_mono_release(entry);
    return status;
}

#endif // __APPLE__ && !TARGET_OS_IPHONE

int32_t aspf_runner_dotnet_dispatch(
    uint32_t subop,
    uint64_t a0,
    const uint8_t *in_buf,
    uint32_t in_len,
    uint64_t *rep_u64
) {
    if (rep_u64 == NULL) {
        return ASPF_DOTNET_INVALID_ARG;
    }
    for (int i = 0; i < 6; i++) {
        rep_u64[i] = 0u;
    }
    if (in_len > 0u && in_buf == NULL) {
        return ASPF_DOTNET_INVALID_ARG;
    }
    if (subop < ASPF_DOTNET_SUBOP_HOSTFXR_MAIN ||
        subop > ASPF_DOTNET_SUBOP_MONO_SET_VPRINTF) {
        return ASPF_DOTNET_INVALID_ARG;
    }
#if defined(__APPLE__) && !(defined(TARGET_OS_IPHONE) && TARGET_OS_IPHONE)
    if (subop == ASPF_DOTNET_SUBOP_HOSTFXR_MAIN) {
        return aspf_dispatch_hostfxr(0, in_buf, in_len, rep_u64);
    }
    if (subop == ASPF_DOTNET_SUBOP_HOSTFXR_MAIN_STARTUPINFO) {
        return aspf_dispatch_hostfxr(1, in_buf, in_len, rep_u64);
    }
    return aspf_dispatch_mono_set_vprintf(a0, in_len, rep_u64);
#else
    (void)a0;
    (void)in_buf;
    (void)in_len;
    return ASPF_DOTNET_UNAVAILABLE;
#endif
}
