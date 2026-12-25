/* Clean-room MIT/Apache-2.0 native dynamic-loader and interface shim for win32_steam. */

#define _POSIX_C_SOURCE 200809L

#include "steam_bridge.h"

#include <dlfcn.h>
#include <pthread.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>

#define ASPF_STEAM_MAX_SLOTS        64u
#define ASPF_STEAM_MAX_IFACES       256u
#define ASPF_STEAM_MAX_PATH         4096u
#define ASPF_STEAM_MAX_SYM          256u
#define ASPF_STEAM_MAX_STR_ARG      4096u
#define ASPF_STEAM_MAX_VTBL_SLOTS   80u
#define ASPF_STEAM_IDENTITY_BYTES   136u
#define ASPF_STEAM_SLOT_MASK        0x00FFFFFFu

typedef struct aspf_native_cb_msg {
    int32_t h_steam_user;
    int32_t i_callback;
    uint8_t *pub_param;
    int32_t cub_param;
} aspf_native_cb_msg_t;

typedef void *(*fn_create_interface_t)(const char *, int *);
typedef void *(*fn_internal_create_iface_t)(const char *);
typedef void *(*fn_internal_find_user_iface_t)(int32_t, const char *);
typedef void *(*fn_api_steam_client_t)(void);
typedef const char *(*fn_api_get_install_path_t)(void);
typedef int32_t (*fn_create_pipe_t)(void);
typedef uint8_t (*fn_release_pipe_t)(int32_t);
typedef int32_t (*fn_connect_global_user_t)(int32_t);
typedef void (*fn_release_user_t)(int32_t, int32_t);
typedef uint8_t (*fn_b_get_callback_t)(int32_t, aspf_native_cb_msg_t *);
typedef void (*fn_free_last_callback_t)(int32_t);
typedef uint8_t (*fn_get_api_call_result_t)(int32_t, uint64_t, void *, int, int, uint8_t *);
typedef uint8_t (*fn_b_logged_on_t)(int32_t, int32_t);
typedef void (*fn_release_thread_mem_t)(int);
typedef uint8_t (*fn_api_bool_void_t)(void);
typedef void (*fn_api_void_void_t)(void);
typedef int32_t (*fn_api_i32_void_t)(void);
typedef void (*fn_api_void_i32_t)(int32_t);
typedef void (*fn_warning_hook_t)(int, const char *);

typedef void *(*fn_client_child3_t)(void *, int32_t, int32_t, const char *);
typedef void *(*fn_client_child2_t)(void *, int32_t, const char *);
typedef int32_t (*fn_client_create_local_t)(void *, int32_t *, uint32_t);
typedef void (*fn_set_warning_hook_t)(void *, fn_warning_hook_t);

typedef uint64_t (*fn_u64_0_t)(void *);
typedef uint64_t (*fn_u64_1_t)(void *, uint64_t);
typedef uint64_t (*fn_u64_2_t)(void *, uint64_t, uint64_t);
typedef uint64_t (*fn_u64_3_t)(void *, uint64_t, uint64_t, uint64_t);
typedef uint64_t (*fn_u64_4_t)(void *, uint64_t, uint64_t, uint64_t, uint64_t);
typedef uint64_t (*fn_u64_5_t)(void *, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t);
typedef uint64_t (*fn_u64_6_t)(void *, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t);
typedef uint64_t (*fn_u64_7_t)(void *, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t);

typedef const char *(*fn_cstr_0_t)(void *);
typedef const char *(*fn_cstr_1_t)(void *, uint64_t);
typedef const char *(*fn_cstr_2_t)(void *, uint64_t, uint64_t);

typedef uint32_t (*fn_auth_ticket_v21_t)(void *, void *, int, uint32_t *);
typedef uint32_t (*fn_auth_ticket_v23_t)(void *, void *, int, uint32_t *, const void *);
typedef uint32_t (*fn_auth_ticket_web_t)(void *, const char *);

typedef struct aspf_steam_syms {
    fn_create_interface_t create_interface;
    fn_internal_create_iface_t internal_create_interface;
    fn_internal_find_user_iface_t internal_find_user_interface;
    fn_api_steam_client_t api_steam_client;
    fn_api_get_install_path_t api_get_install_path;
    fn_create_pipe_t create_pipe;
    fn_release_pipe_t release_pipe;
    fn_connect_global_user_t connect_global_user;
    fn_release_user_t release_user;
    fn_b_get_callback_t b_get_callback;
    fn_free_last_callback_t free_last_callback;
    fn_get_api_call_result_t get_api_call_result;
    fn_b_logged_on_t b_logged_on;
    fn_release_thread_mem_t release_thread_mem;
    fn_api_bool_void_t api_init;
    fn_api_void_void_t api_shutdown;
    fn_api_bool_void_t api_is_running;
    fn_api_void_void_t api_run_callbacks;
    fn_api_i32_void_t api_get_hsteam_user;
    fn_api_i32_void_t api_get_hsteam_pipe;
    fn_api_void_void_t manual_init;
    fn_api_void_i32_t manual_run_frame;
    fn_b_get_callback_t manual_get_next;
    fn_free_last_callback_t manual_free_last;
    fn_get_api_call_result_t manual_get_result;
} aspf_steam_syms_t;

typedef struct aspf_steam_slot {
    void *dl_handle;
    void *native_client;
    uint32_t generation;
    uint32_t session_epoch;
    uint32_t flags;
    bool live;
    bool retired;
    bool session_active;
    aspf_steam_syms_t syms;
} aspf_steam_slot_t;

typedef struct aspf_steam_iface_slot {
    void *native_ptr;
    uint32_t generation;
    uint32_t lib_slot_id;
    uint32_t lib_generation;
    uint32_t session_epoch;
    uint8_t kind;
    bool live;
    bool retired;
} aspf_steam_iface_slot_t;

static pthread_mutex_t g_steam_mu = PTHREAD_MUTEX_INITIALIZER;
static aspf_steam_slot_t g_steam_slots[ASPF_STEAM_MAX_SLOTS];
static aspf_steam_iface_slot_t g_iface_slots[ASPF_STEAM_MAX_IFACES];

static void aspf_native_warning_hook_trampoline(int severity, const char *text) {
    (void)severity;
    (void)text;
}

static void write_err(const char *msg, uint8_t *buf, uint64_t cap, uint64_t *out_len) {
    if (out_len != NULL) {
        *out_len = 0u;
    }
    if (msg == NULL || buf == NULL || cap == 0u) {
        return;
    }
    size_t n = strlen(msg);
    if ((uint64_t)n >= cap) {
        n = (size_t)(cap - 1u);
    }
    if (n > 0u) {
        memcpy(buf, msg, n);
    }
    buf[n] = 0u;
    if (out_len != NULL) {
        *out_len = (uint64_t)n;
    }
}

static int32_t copy_out_cstr(const char *src, uint8_t *out_buf, uint64_t out_cap, uint64_t *out_len) {
    if (out_len != NULL) {
        *out_len = 0u;
    }
    if (src == NULL) {
        if (out_buf != NULL && out_cap > 0u) {
            out_buf[0] = 0u;
        }
        return 0;
    }
    if (out_buf == NULL || out_cap == 0u) {
        return 1;
    }
    size_t max_copy = (size_t)(out_cap - 1u);
    size_t n = strnlen(src, max_copy);
    if (n > 0u) {
        memcpy(out_buf, src, n);
    }
    out_buf[n] = 0u;
    if (out_len != NULL) {
        *out_len = (uint64_t)n;
    }
    return 1;
}

static bool copy_cstr_no_nul(const uint8_t *src, uint64_t len, char *dst, size_t dst_cap) {
    if (src == NULL || len == 0u || len >= (uint64_t)dst_cap) {
        return false;
    }
    if (memchr(src, 0, (size_t)len) != NULL) {
        return false;
    }
    memcpy(dst, src, (size_t)len);
    dst[len] = '\0';
    return true;
}

static bool copy_cstr_allow_empty(const uint8_t *src, uint64_t len, char *dst, size_t dst_cap) {
    if (dst == NULL || dst_cap == 0u || len >= (uint64_t)dst_cap) {
        return false;
    }
    if (len == 0u) {
        dst[0] = '\0';
        return true;
    }
    if (src == NULL || memchr(src, 0, (size_t)len) != NULL) {
        return false;
    }
    memcpy(dst, src, (size_t)len);
    dst[len] = '\0';
    return true;
}

static uint32_t probe_sym(void *h, const char *name, void *out_fn_ptr, size_t fn_size, uint32_t bit) {
    void *p = dlsym(h, name);
    if (p == NULL) {
        return 0u;
    }
    memcpy(out_fn_ptr, &p, fn_size);
    return bit;
}

static void bump_epoch_locked(aspf_steam_slot_t *slot) {
    slot->session_epoch += 1u;
    if (slot->session_epoch == 0u) {
        slot->session_epoch = 1u;
    }
}

static void invalidate_lib_ifaces_locked(uint32_t lib_slot_id) {
    for (uint32_t i = 0u; i < ASPF_STEAM_MAX_IFACES; i++) {
        aspf_steam_iface_slot_t *is = &g_iface_slots[i];
        if (is->live && is->lib_slot_id == lib_slot_id) {
            is->native_ptr = NULL;
            is->lib_slot_id = 0u;
            is->lib_generation = 0u;
            is->session_epoch = 0u;
            is->kind = 0u;
            is->live = false;
            if (is->generation == UINT32_MAX) {
                is->retired = true;
            } else {
                is->generation += 1u;
            }
        }
    }
}

static bool decode_handle(uint64_t raw_handle, uint32_t max_slots, uint32_t *out_slot_id, uint32_t *out_gen) {
    if (raw_handle == 0u || (raw_handle >> 56) != 0u) {
        return false;
    }
    uint32_t slot_id = (uint32_t)(raw_handle & ASPF_STEAM_SLOT_MASK);
    uint32_t gen = (uint32_t)((raw_handle >> 24) & 0xFFFFFFFFu);
    if (slot_id == 0u || slot_id > max_slots || gen == 0u) {
        return false;
    }
    *out_slot_id = slot_id;
    *out_gen = gen;
    return true;
}

static aspf_steam_slot_t *find_lib_slot_locked(uint64_t raw_handle, uint32_t *out_slot_id) {
    uint32_t slot_id = 0u;
    uint32_t gen = 0u;
    if (!decode_handle(raw_handle, ASPF_STEAM_MAX_SLOTS, &slot_id, &gen)) {
        return NULL;
    }
    aspf_steam_slot_t *s = &g_steam_slots[slot_id - 1u];
    if (!s->live || s->retired || s->generation != gen) {
        return NULL;
    }
    if (out_slot_id != NULL) {
        *out_slot_id = slot_id;
    }
    return s;
}

static bool snapshot_slot(uint64_t raw_handle, uint32_t *out_flags, aspf_steam_syms_t *out_syms) {
    pthread_mutex_lock(&g_steam_mu);
    const aspf_steam_slot_t *s = find_lib_slot_locked(raw_handle, NULL);
    bool ok = (s != NULL);
    if (ok) {
        if (out_flags != NULL) {
            *out_flags = s->flags;
        }
        if (out_syms != NULL) {
            *out_syms = s->syms;
        }
    }
    pthread_mutex_unlock(&g_steam_mu);
    return ok;
}

static uint64_t intern_iface_locked(
    uint32_t lib_slot_id,
    uint32_t lib_gen,
    uint32_t session_epoch,
    void *native_ptr,
    uint8_t kind) {
    if (native_ptr == NULL) {
        return 0u;
    }
    for (uint32_t i = 0u; i < ASPF_STEAM_MAX_IFACES; i++) {
        const aspf_steam_iface_slot_t *is = &g_iface_slots[i];
        if (is->live
            && !is->retired
            && is->lib_slot_id == lib_slot_id
            && is->lib_generation == lib_gen
            && is->session_epoch == session_epoch
            && is->native_ptr == native_ptr
            && is->kind == kind) {
            return ((uint64_t)is->generation << 24) | (uint64_t)(i + 1u);
        }
    }
    uint32_t chosen = ASPF_STEAM_MAX_IFACES;
    for (uint32_t i = 0u; i < ASPF_STEAM_MAX_IFACES; i++) {
        if (!g_iface_slots[i].live && !g_iface_slots[i].retired) {
            chosen = i;
            break;
        }
    }
    if (chosen == ASPF_STEAM_MAX_IFACES) {
        return 0u;
    }
    aspf_steam_iface_slot_t *slot = &g_iface_slots[chosen];
    if (slot->generation == 0u) {
        slot->generation = 1u;
    }
    slot->native_ptr = native_ptr;
    slot->lib_slot_id = lib_slot_id;
    slot->lib_generation = lib_gen;
    slot->session_epoch = session_epoch;
    slot->kind = kind;
    slot->live = true;
    return ((uint64_t)slot->generation << 24) | (uint64_t)(chosen + 1u);
}

static bool resolve_iface(
    uint64_t raw_handle,
    uint64_t iface_handle,
    void **out_native,
    uint32_t *out_lib_slot_id,
    uint32_t *out_lib_gen,
    uint32_t *out_epoch) {
    uint32_t lib_slot_id = 0u;
    uint32_t iface_slot_id = 0u;
    uint32_t iface_gen = 0u;
    if (!decode_handle(iface_handle, ASPF_STEAM_MAX_IFACES, &iface_slot_id, &iface_gen)) {
        return false;
    }
    pthread_mutex_lock(&g_steam_mu);
    const aspf_steam_slot_t *lib = find_lib_slot_locked(raw_handle, &lib_slot_id);
    if (lib == NULL || !lib->session_active) {
        pthread_mutex_unlock(&g_steam_mu);
        return false;
    }
    const aspf_steam_iface_slot_t *is = &g_iface_slots[iface_slot_id - 1u];
    bool ok = is->live
        && !is->retired
        && is->generation == iface_gen
        && is->lib_slot_id == lib_slot_id
        && is->lib_generation == lib->generation
        && is->session_epoch == lib->session_epoch
        && is->native_ptr != NULL;
    if (ok) {
        if (out_native != NULL) {
            *out_native = is->native_ptr;
        }
        if (out_lib_slot_id != NULL) {
            *out_lib_slot_id = lib_slot_id;
        }
        if (out_lib_gen != NULL) {
            *out_lib_gen = lib->generation;
        }
        if (out_epoch != NULL) {
            *out_epoch = lib->session_epoch;
        }
    }
    pthread_mutex_unlock(&g_steam_mu);
    return ok;
}

static void *read_vtbl_entry(void *native_ptr, uint32_t slot) {
    if (native_ptr == NULL || slot >= ASPF_STEAM_MAX_VTBL_SLOTS) {
        return NULL;
    }
    void *const *nvtbl = NULL;
    memcpy(&nvtbl, native_ptr, sizeof(nvtbl));
    if (nvtbl == NULL) {
        return NULL;
    }
    void *entry = NULL;
    memcpy(&entry, &nvtbl[slot], sizeof(entry));
    return entry;
}

static void apply_app_id_env(uint32_t app_id) {
    if (app_id == 0u) {
        return;
    }
    char buf[16];
    (void)snprintf(buf, sizeof(buf), "%u", app_id);
    const char *cur_app = getenv("SteamAppId");
    if (cur_app == NULL || strcmp(cur_app, buf) != 0) {
        (void)setenv("SteamAppId", buf, 1);
    }
    const char *cur_game = getenv("SteamGameId");
    if (cur_game == NULL || strcmp(cur_game, buf) != 0) {
        (void)setenv("SteamGameId", buf, 1);
    }
}

uint64_t aspf_steam_dlopen(
    const uint8_t *path,
    uint64_t path_len,
    uint32_t *out_flags,
    uint8_t *err_buf,
    uint64_t err_cap,
    uint64_t *out_err_len) {
    if (out_flags != NULL) {
        *out_flags = 0u;
    }
    if (out_err_len != NULL) {
        *out_err_len = 0u;
    }
    char cpath[ASPF_STEAM_MAX_PATH];
    if (!copy_cstr_no_nul(path, path_len, cpath, sizeof(cpath))) {
        write_err("invalid library path", err_buf, err_cap, out_err_len);
        return 0u;
    }
    struct stat st;
    if (stat(cpath, &st) != 0 || !S_ISREG(st.st_mode)) {
        write_err("library file does not exist", err_buf, err_cap, out_err_len);
        return 0u;
    }

    /* Serialize dlopen/dlerror with slot allocation so dlerror cannot be clobbered. */
    pthread_mutex_lock(&g_steam_mu);
    (void)dlerror();
    void *h = dlopen(cpath, RTLD_LAZY | RTLD_LOCAL);
    if (h == NULL) {
        const char *e = dlerror();
        write_err(e != NULL ? e : "dlopen failed", err_buf, err_cap, out_err_len);
        pthread_mutex_unlock(&g_steam_mu);
        return 0u;
    }

    aspf_steam_syms_t syms;
    memset(&syms, 0, sizeof(syms));
    uint32_t flags = 0u;
    flags |= probe_sym(h, "CreateInterface", &syms.create_interface, sizeof(syms.create_interface), ASPF_STEAM_SYM_CREATE_INTERFACE);
    flags |= probe_sym(h, "SteamInternal_CreateInterface", &syms.internal_create_interface, sizeof(syms.internal_create_interface), ASPF_STEAM_SYM_INTERNAL_CREATE_IFACE);
    flags |= probe_sym(h, "SteamInternal_FindOrCreateUserInterface", &syms.internal_find_user_interface, sizeof(syms.internal_find_user_interface), ASPF_STEAM_SYM_INTERNAL_FIND_USER_IFACE);
    flags |= probe_sym(h, "SteamClient", &syms.api_steam_client, sizeof(syms.api_steam_client), ASPF_STEAM_SYM_API_STEAM_CLIENT);
    flags |= probe_sym(h, "SteamAPI_GetSteamInstallPath", &syms.api_get_install_path, sizeof(syms.api_get_install_path), ASPF_STEAM_SYM_API_GET_INSTALL_PATH);
    flags |= probe_sym(h, "Steam_CreateSteamPipe", &syms.create_pipe, sizeof(syms.create_pipe), ASPF_STEAM_SYM_CREATE_PIPE);
    flags |= probe_sym(h, "Steam_BReleaseSteamPipe", &syms.release_pipe, sizeof(syms.release_pipe), ASPF_STEAM_SYM_RELEASE_PIPE);
    flags |= probe_sym(h, "Steam_ConnectToGlobalUser", &syms.connect_global_user, sizeof(syms.connect_global_user), ASPF_STEAM_SYM_CONNECT_GLOBAL_USER);
    flags |= probe_sym(h, "Steam_ReleaseUser", &syms.release_user, sizeof(syms.release_user), ASPF_STEAM_SYM_RELEASE_USER);
    flags |= probe_sym(h, "Steam_BGetCallback", &syms.b_get_callback, sizeof(syms.b_get_callback), ASPF_STEAM_SYM_B_GET_CALLBACK);
    flags |= probe_sym(h, "Steam_FreeLastCallback", &syms.free_last_callback, sizeof(syms.free_last_callback), ASPF_STEAM_SYM_FREE_LAST_CALLBACK);
    flags |= probe_sym(h, "Steam_GetAPICallResult", &syms.get_api_call_result, sizeof(syms.get_api_call_result), ASPF_STEAM_SYM_GET_API_CALL_RESULT);
    flags |= probe_sym(h, "Steam_BLoggedOn", &syms.b_logged_on, sizeof(syms.b_logged_on), ASPF_STEAM_SYM_B_LOGGED_ON);
    flags |= probe_sym(h, "Steam_ReleaseThreadLocalMemory", &syms.release_thread_mem, sizeof(syms.release_thread_mem), ASPF_STEAM_SYM_RELEASE_THREAD_MEM);
    flags |= probe_sym(h, "SteamAPI_Init", &syms.api_init, sizeof(syms.api_init), ASPF_STEAM_SYM_API_INIT);
    flags |= probe_sym(h, "SteamAPI_Shutdown", &syms.api_shutdown, sizeof(syms.api_shutdown), ASPF_STEAM_SYM_API_SHUTDOWN);
    flags |= probe_sym(h, "SteamAPI_IsSteamRunning", &syms.api_is_running, sizeof(syms.api_is_running), ASPF_STEAM_SYM_API_IS_RUNNING);
    flags |= probe_sym(h, "SteamAPI_RunCallbacks", &syms.api_run_callbacks, sizeof(syms.api_run_callbacks), ASPF_STEAM_SYM_API_RUN_CALLBACKS);
    flags |= probe_sym(h, "SteamAPI_GetHSteamUser", &syms.api_get_hsteam_user, sizeof(syms.api_get_hsteam_user), ASPF_STEAM_SYM_API_GET_HSTEAM_USER);
    flags |= probe_sym(h, "SteamAPI_GetHSteamPipe", &syms.api_get_hsteam_pipe, sizeof(syms.api_get_hsteam_pipe), ASPF_STEAM_SYM_API_GET_HSTEAM_PIPE);
    flags |= probe_sym(h, "SteamAPI_ManualDispatch_Init", &syms.manual_init, sizeof(syms.manual_init), ASPF_STEAM_SYM_MANUAL_INIT);
    flags |= probe_sym(h, "SteamAPI_ManualDispatch_RunFrame", &syms.manual_run_frame, sizeof(syms.manual_run_frame), ASPF_STEAM_SYM_MANUAL_RUN_FRAME);
    flags |= probe_sym(h, "SteamAPI_ManualDispatch_GetNextCallback", &syms.manual_get_next, sizeof(syms.manual_get_next), ASPF_STEAM_SYM_MANUAL_GET_NEXT);
    flags |= probe_sym(h, "SteamAPI_ManualDispatch_FreeLastCallback", &syms.manual_free_last, sizeof(syms.manual_free_last), ASPF_STEAM_SYM_MANUAL_FREE_LAST);
    flags |= probe_sym(h, "SteamAPI_ManualDispatch_GetAPICallResult", &syms.manual_get_result, sizeof(syms.manual_get_result), ASPF_STEAM_SYM_MANUAL_GET_RESULT);

    uint32_t required_client = ASPF_STEAM_SYM_CREATE_INTERFACE
        | ASPF_STEAM_SYM_CREATE_PIPE
        | ASPF_STEAM_SYM_RELEASE_PIPE
        | ASPF_STEAM_SYM_CONNECT_GLOBAL_USER
        | ASPF_STEAM_SYM_RELEASE_USER;
    bool has_client = (flags & required_client) == required_client;
    bool has_api = (flags & ASPF_STEAM_SYM_API_INIT) != 0u;
    if (!has_client && !has_api) {
        (void)dlclose(h);
        write_err("library lacks Steamworks entry symbols", err_buf, err_cap, out_err_len);
        pthread_mutex_unlock(&g_steam_mu);
        return 0u;
    }

    uint32_t chosen = ASPF_STEAM_MAX_SLOTS;
    for (uint32_t i = 0u; i < ASPF_STEAM_MAX_SLOTS; i++) {
        if (!g_steam_slots[i].live && !g_steam_slots[i].retired) {
            chosen = i;
            break;
        }
    }
    if (chosen == ASPF_STEAM_MAX_SLOTS) {
        (void)dlclose(h);
        write_err("steam bridge handle table full", err_buf, err_cap, out_err_len);
        pthread_mutex_unlock(&g_steam_mu);
        return 0u;
    }

    aspf_steam_slot_t *slot = &g_steam_slots[chosen];
    if (slot->generation == 0u) {
        slot->generation = 1u;
    }
    slot->dl_handle = h;
    slot->native_client = NULL;
    slot->session_epoch = 1u;
    slot->flags = flags;
    slot->syms = syms;
    slot->session_active = false;
    slot->live = true;
    uint64_t handle = ((uint64_t)slot->generation << 24) | (uint64_t)(chosen + 1u);
    pthread_mutex_unlock(&g_steam_mu);

    if (out_flags != NULL) {
        *out_flags = flags;
    }
    return handle;
}

int32_t aspf_steam_dlclose(uint64_t raw_handle) {
    uint32_t slot_id = 0u;
    void *h = NULL;
    pthread_mutex_lock(&g_steam_mu);
    aspf_steam_slot_t *slot = find_lib_slot_locked(raw_handle, &slot_id);
    if (slot == NULL) {
        pthread_mutex_unlock(&g_steam_mu);
        return 0;
    }
    invalidate_lib_ifaces_locked(slot_id);
    h = slot->dl_handle;
    slot->dl_handle = NULL;
    slot->native_client = NULL;
    slot->session_active = false;
    slot->flags = 0u;
    memset(&slot->syms, 0, sizeof(slot->syms));
    slot->live = false;
    if (slot->generation == UINT32_MAX) {
        slot->retired = true;
    } else {
        slot->generation += 1u;
    }
    pthread_mutex_unlock(&g_steam_mu);

    if (h != NULL) {
        (void)dlclose(h);
    }
    return 1;
}

int32_t aspf_steam_has_symbol(uint64_t raw_handle, const uint8_t *name, uint64_t name_len) {
    char cname[ASPF_STEAM_MAX_SYM];
    if (!copy_cstr_no_nul(name, name_len, cname, sizeof(cname))) {
        return 0;
    }
    pthread_mutex_lock(&g_steam_mu);
    const aspf_steam_slot_t *slot = find_lib_slot_locked(raw_handle, NULL);
    int32_t found = 0;
    if (slot != NULL && slot->dl_handle != NULL) {
        found = dlsym(slot->dl_handle, cname) != NULL ? 1 : 0;
    }
    pthread_mutex_unlock(&g_steam_mu);
    return found;
}

uint32_t aspf_steam_symbol_flags(uint64_t raw_handle) {
    uint32_t flags = 0u;
    if (!snapshot_slot(raw_handle, &flags, NULL)) {
        return 0u;
    }
    return flags;
}

static void *probe_steam_client(const aspf_steam_syms_t *syms) {
    static const char *const k_client_versions[] = {
        "SteamClient021",
        "SteamClient020",
        "SteamClient019",
        "SteamClient017",
    };
    if (syms->create_interface != NULL) {
        for (size_t i = 0u; i < sizeof(k_client_versions) / sizeof(k_client_versions[0]); i++) {
            int rc = 0;
            void *client = syms->create_interface(k_client_versions[i], &rc);
            if (client != NULL) {
                return client;
            }
        }
    }
    if (syms->api_steam_client != NULL) {
        void *client = syms->api_steam_client();
        if (client != NULL) {
            return client;
        }
    }
    if (syms->internal_create_interface != NULL) {
        for (size_t i = 0u; i < sizeof(k_client_versions) / sizeof(k_client_versions[0]); i++) {
            void *client = syms->internal_create_interface(k_client_versions[i]);
            if (client != NULL) {
                return client;
            }
        }
    }
    return NULL;
}

int32_t aspf_steam_connect_pipe(
    uint64_t raw_handle,
    uint32_t app_id,
    int32_t *out_pipe,
    int32_t *out_user) {
    if (out_pipe != NULL) {
        *out_pipe = 0;
    }
    if (out_user != NULL) {
        *out_user = 0;
    }
    aspf_steam_syms_t syms;
    if (!snapshot_slot(raw_handle, NULL, &syms)) {
        return 0;
    }
    if (syms.create_interface == NULL || syms.create_pipe == NULL || syms.release_pipe == NULL
        || syms.connect_global_user == NULL || syms.release_user == NULL) {
        return 0;
    }
    apply_app_id_env(app_id);

    int32_t pipe = syms.create_pipe();
    if (pipe <= 0) {
        return 0;
    }
    int32_t user = syms.connect_global_user(pipe);
    if (user <= 0) {
        (void)syms.release_pipe(pipe);
        return 0;
    }
    void *client = probe_steam_client(&syms);
    if (client == NULL) {
        syms.release_user(pipe, user);
        (void)syms.release_pipe(pipe);
        return 0;
    }

    uint32_t slot_id = 0u;
    pthread_mutex_lock(&g_steam_mu);
    aspf_steam_slot_t *slot = find_lib_slot_locked(raw_handle, &slot_id);
    if (slot == NULL) {
        pthread_mutex_unlock(&g_steam_mu);
        syms.release_user(pipe, user);
        (void)syms.release_pipe(pipe);
        return 0;
    }
    invalidate_lib_ifaces_locked(slot_id);
    bump_epoch_locked(slot);
    slot->native_client = client;
    slot->session_active = true;
    pthread_mutex_unlock(&g_steam_mu);

    if (out_pipe != NULL) {
        *out_pipe = pipe;
    }
    if (out_user != NULL) {
        *out_user = user;
    }
    return 1;
}

void aspf_steam_disconnect_pipe(uint64_t raw_handle, int32_t pipe, int32_t user) {
    aspf_steam_syms_t syms;
    uint32_t slot_id = 0u;
    pthread_mutex_lock(&g_steam_mu);
    aspf_steam_slot_t *slot = find_lib_slot_locked(raw_handle, &slot_id);
    if (slot == NULL) {
        pthread_mutex_unlock(&g_steam_mu);
        return;
    }
    syms = slot->syms;
    invalidate_lib_ifaces_locked(slot_id);
    bump_epoch_locked(slot);
    slot->native_client = NULL;
    slot->session_active = false;
    pthread_mutex_unlock(&g_steam_mu);

    if (user > 0 && pipe > 0 && syms.release_user != NULL) {
        syms.release_user(pipe, user);
    }
    if (pipe > 0 && syms.release_pipe != NULL) {
        (void)syms.release_pipe(pipe);
    }
}

void aspf_steam_release_session_interfaces(uint64_t raw_handle) {
    uint32_t slot_id = 0u;
    pthread_mutex_lock(&g_steam_mu);
    aspf_steam_slot_t *slot = find_lib_slot_locked(raw_handle, &slot_id);
    if (slot != NULL) {
        invalidate_lib_ifaces_locked(slot_id);
        bump_epoch_locked(slot);
        slot->native_client = NULL;
        slot->session_active = false;
    }
    pthread_mutex_unlock(&g_steam_mu);
}

int32_t aspf_steam_b_logged_on(uint64_t raw_handle, int32_t pipe, int32_t user) {
    aspf_steam_syms_t syms;
    if (!snapshot_slot(raw_handle, NULL, &syms) || syms.b_logged_on == NULL) {
        return 0;
    }
    return syms.b_logged_on(pipe, user) != 0u ? 1 : 0;
}

void aspf_steam_release_thread_memory(uint64_t raw_handle) {
    aspf_steam_syms_t syms;
    if (snapshot_slot(raw_handle, NULL, &syms) && syms.release_thread_mem != NULL) {
        syms.release_thread_mem(0);
    }
}

int32_t aspf_steam_api_init(uint64_t raw_handle, uint32_t app_id) {
    aspf_steam_syms_t syms;
    if (!snapshot_slot(raw_handle, NULL, &syms) || syms.api_init == NULL) {
        return 0;
    }
    apply_app_id_env(app_id);
    if (syms.api_init() == 0u) {
        return 0;
    }
    void *client = probe_steam_client(&syms);
    uint32_t slot_id = 0u;
    pthread_mutex_lock(&g_steam_mu);
    aspf_steam_slot_t *slot = find_lib_slot_locked(raw_handle, &slot_id);
    if (slot == NULL) {
        pthread_mutex_unlock(&g_steam_mu);
        if (syms.api_shutdown != NULL) {
            syms.api_shutdown();
        }
        return 0;
    }
    invalidate_lib_ifaces_locked(slot_id);
    bump_epoch_locked(slot);
    slot->native_client = client;
    slot->session_active = true;
    pthread_mutex_unlock(&g_steam_mu);
    return 1;
}

void aspf_steam_api_shutdown(uint64_t raw_handle) {
    aspf_steam_syms_t syms;
    uint32_t slot_id = 0u;
    pthread_mutex_lock(&g_steam_mu);
    aspf_steam_slot_t *slot = find_lib_slot_locked(raw_handle, &slot_id);
    if (slot == NULL) {
        pthread_mutex_unlock(&g_steam_mu);
        return;
    }
    syms = slot->syms;
    invalidate_lib_ifaces_locked(slot_id);
    bump_epoch_locked(slot);
    slot->native_client = NULL;
    slot->session_active = false;
    pthread_mutex_unlock(&g_steam_mu);

    if (syms.api_shutdown != NULL) {
        syms.api_shutdown();
    }
}

int32_t aspf_steam_api_is_running(uint64_t raw_handle) {
    aspf_steam_syms_t syms;
    if (!snapshot_slot(raw_handle, NULL, &syms) || syms.api_is_running == NULL) {
        return 0;
    }
    return syms.api_is_running() != 0u ? 1 : 0;
}

void aspf_steam_api_run_callbacks(uint64_t raw_handle) {
    aspf_steam_syms_t syms;
    if (snapshot_slot(raw_handle, NULL, &syms) && syms.api_run_callbacks != NULL) {
        syms.api_run_callbacks();
    }
}

int32_t aspf_steam_api_get_hsteam_user(uint64_t raw_handle) {
    aspf_steam_syms_t syms;
    if (!snapshot_slot(raw_handle, NULL, &syms) || syms.api_get_hsteam_user == NULL) {
        return 0;
    }
    return syms.api_get_hsteam_user();
}

int32_t aspf_steam_api_get_hsteam_pipe(uint64_t raw_handle) {
    aspf_steam_syms_t syms;
    if (!snapshot_slot(raw_handle, NULL, &syms) || syms.api_get_hsteam_pipe == NULL) {
        return 0;
    }
    return syms.api_get_hsteam_pipe();
}

int32_t aspf_steam_api_get_install_path(
    uint64_t raw_handle,
    uint8_t *out_buf,
    uint64_t out_cap,
    uint64_t *out_len) {
    aspf_steam_syms_t syms;
    if (!snapshot_slot(raw_handle, NULL, &syms) || syms.api_get_install_path == NULL) {
        return copy_out_cstr(NULL, out_buf, out_cap, out_len);
    }
    return copy_out_cstr(syms.api_get_install_path(), out_buf, out_cap, out_len);
}

void aspf_steam_manual_init(uint64_t raw_handle) {
    aspf_steam_syms_t syms;
    if (snapshot_slot(raw_handle, NULL, &syms) && syms.manual_init != NULL) {
        syms.manual_init();
    }
}

void aspf_steam_manual_run_frame(uint64_t raw_handle, int32_t pipe) {
    aspf_steam_syms_t syms;
    if (snapshot_slot(raw_handle, NULL, &syms) && syms.manual_run_frame != NULL && pipe > 0) {
        syms.manual_run_frame(pipe);
    }
}

static int32_t get_next_callback_with(
    fn_b_get_callback_t getter,
    int32_t pipe,
    int32_t *out_user,
    int32_t *out_callback_id,
    uint8_t *out_param,
    int32_t param_cap,
    int32_t *out_param_len,
    int32_t *out_total_len) {
    if (out_user != NULL) {
        *out_user = 0;
    }
    if (out_callback_id != NULL) {
        *out_callback_id = 0;
    }
    if (out_param_len != NULL) {
        *out_param_len = 0;
    }
    if (out_total_len != NULL) {
        *out_total_len = 0;
    }
    if (getter == NULL || pipe <= 0) {
        return 0;
    }
    aspf_native_cb_msg_t msg;
    memset(&msg, 0, sizeof(msg));
    if (getter(pipe, &msg) == 0u) {
        return 0;
    }
    if (out_user != NULL) {
        *out_user = msg.h_steam_user;
    }
    if (out_callback_id != NULL) {
        *out_callback_id = msg.i_callback;
    }
    if (out_total_len != NULL) {
        *out_total_len = msg.cub_param > 0 ? msg.cub_param : 0;
    }
    if (msg.pub_param != NULL && msg.cub_param > 0 && out_param != NULL && param_cap > 0) {
        int32_t take = msg.cub_param < param_cap ? msg.cub_param : param_cap;
        memcpy(out_param, msg.pub_param, (size_t)take);
        if (out_param_len != NULL) {
            *out_param_len = take;
        }
    }
    return 1;
}

int32_t aspf_steam_manual_get_next_callback(
    uint64_t raw_handle,
    int32_t pipe,
    int32_t *out_user,
    int32_t *out_callback_id,
    uint8_t *out_param,
    int32_t param_cap,
    int32_t *out_param_len) {
    aspf_steam_syms_t syms;
    if (!snapshot_slot(raw_handle, NULL, &syms)) {
        return get_next_callback_with(NULL, 0, out_user, out_callback_id, out_param, param_cap, out_param_len, NULL);
    }
    /* Match manual-dispatch pair ownership strictly. */
    fn_b_get_callback_t getter = (syms.manual_get_next != NULL && syms.manual_free_last != NULL)
        ? syms.manual_get_next
        : syms.b_get_callback;
    return get_next_callback_with(getter, pipe, out_user, out_callback_id, out_param, param_cap, out_param_len, NULL);
}

void aspf_steam_manual_free_last_callback(uint64_t raw_handle, int32_t pipe) {
    aspf_steam_syms_t syms;
    if (!snapshot_slot(raw_handle, NULL, &syms) || pipe <= 0) {
        return;
    }
    fn_free_last_callback_t freer = (syms.manual_get_next != NULL && syms.manual_free_last != NULL)
        ? syms.manual_free_last
        : syms.free_last_callback;
    if (freer != NULL) {
        freer(pipe);
    }
}

static int32_t get_api_call_result_with(
    fn_get_api_call_result_t getter,
    int32_t pipe,
    uint64_t api_call,
    uint8_t *out_buf,
    int32_t buf_len,
    int32_t expected_cb,
    uint8_t *out_failed) {
    if (out_failed != NULL) {
        *out_failed = 1u;
    }
    if (getter == NULL || pipe <= 0 || out_buf == NULL || buf_len < 0) {
        return 0;
    }
    uint8_t failed = 0u;
    uint8_t ok = getter(pipe, api_call, out_buf, buf_len, expected_cb, &failed);
    if (out_failed != NULL) {
        *out_failed = failed;
    }
    return ok != 0u ? 1 : 0;
}

int32_t aspf_steam_manual_get_api_call_result(
    uint64_t raw_handle,
    int32_t pipe,
    uint64_t api_call,
    uint8_t *out_buf,
    int32_t buf_len,
    int32_t expected_cb,
    uint8_t *out_failed) {
    aspf_steam_syms_t syms;
    if (!snapshot_slot(raw_handle, NULL, &syms)) {
        return get_api_call_result_with(NULL, 0, api_call, out_buf, buf_len, expected_cb, out_failed);
    }
    fn_get_api_call_result_t getter = syms.manual_get_result != NULL
        ? syms.manual_get_result
        : syms.get_api_call_result;
    return get_api_call_result_with(getter, pipe, api_call, out_buf, buf_len, expected_cb, out_failed);
}

int32_t aspf_steam_pipe_get_next_callback(
    uint64_t raw_handle,
    int32_t pipe,
    int32_t *out_user,
    int32_t *out_callback_id,
    uint8_t *out_param,
    int32_t param_cap,
    int32_t *out_param_len,
    int32_t *out_total_len) {
    aspf_steam_syms_t syms;
    if (!snapshot_slot(raw_handle, NULL, &syms)) {
        return get_next_callback_with(NULL, 0, out_user, out_callback_id, out_param, param_cap, out_param_len, out_total_len);
    }
    fn_b_get_callback_t getter = (syms.b_get_callback != NULL && syms.free_last_callback != NULL)
        ? syms.b_get_callback
        : NULL;
    return get_next_callback_with(getter, pipe, out_user, out_callback_id, out_param, param_cap, out_param_len, out_total_len);
}

void aspf_steam_pipe_free_last_callback(uint64_t raw_handle, int32_t pipe) {
    aspf_steam_syms_t syms;
    if (!snapshot_slot(raw_handle, NULL, &syms) || pipe <= 0) {
        return;
    }
    if (syms.b_get_callback != NULL && syms.free_last_callback != NULL) {
        syms.free_last_callback(pipe);
    }
}

int32_t aspf_steam_pipe_get_api_call_result(
    uint64_t raw_handle,
    int32_t pipe,
    uint64_t api_call,
    uint8_t *out_buf,
    int32_t buf_len,
    int32_t expected_cb,
    uint8_t *out_failed) {
    aspf_steam_syms_t syms;
    if (!snapshot_slot(raw_handle, NULL, &syms)) {
        return get_api_call_result_with(NULL, 0, api_call, out_buf, buf_len, expected_cb, out_failed);
    }
    return get_api_call_result_with(syms.get_api_call_result, pipe, api_call, out_buf, buf_len, expected_cb, out_failed);
}

uint64_t aspf_steam_get_client_interface(uint64_t raw_handle, uint8_t kind) {
    uint32_t slot_id = 0u;
    pthread_mutex_lock(&g_steam_mu);
    const aspf_steam_slot_t *slot = find_lib_slot_locked(raw_handle, &slot_id);
    uint64_t h = 0u;
    if (slot != NULL && slot->session_active && slot->native_client != NULL) {
        h = intern_iface_locked(slot_id, slot->generation, slot->session_epoch, slot->native_client, kind);
    }
    pthread_mutex_unlock(&g_steam_mu);
    return h;
}

static uint64_t commit_queried_iface(
    uint64_t raw_handle,
    uint32_t expected_epoch,
    void *native_ptr,
    uint8_t kind) {
    if (native_ptr == NULL) {
        return 0u;
    }
    uint32_t slot_id = 0u;
    pthread_mutex_lock(&g_steam_mu);
    const aspf_steam_slot_t *slot = find_lib_slot_locked(raw_handle, &slot_id);
    uint64_t h = 0u;
    if (slot != NULL && slot->session_active && slot->session_epoch == expected_epoch) {
        h = intern_iface_locked(slot_id, slot->generation, slot->session_epoch, native_ptr, kind);
    }
    pthread_mutex_unlock(&g_steam_mu);
    return h;
}

static void *invoke_client_child_raw(
    void *client_ptr,
    uint32_t slot,
    int32_t h_user,
    int32_t h_pipe,
    const char *cver) {
    void *entry = read_vtbl_entry(client_ptr, slot);
    if (entry == NULL) {
        return NULL;
    }
    if (slot == 9u) {
        fn_client_child2_t f = NULL;
        memcpy(&f, &entry, sizeof(f));
        return f(client_ptr, h_pipe, cver);
    }
    fn_client_child3_t f = NULL;
    memcpy(&f, &entry, sizeof(f));
    return f(client_ptr, h_user, h_pipe, cver);
}

uint64_t aspf_steam_query_interface(
    uint64_t raw_handle,
    uint32_t client_slot,
    int32_t h_user,
    int32_t h_pipe,
    const uint8_t *ver,
    uint64_t ver_len,
    uint8_t kind) {
    char cver[ASPF_STEAM_MAX_SYM];
    if (!copy_cstr_no_nul(ver, ver_len, cver, sizeof(cver))) {
        return 0u;
    }
    aspf_steam_syms_t syms;
    void *client_ptr = NULL;
    uint32_t epoch = 0u;
    pthread_mutex_lock(&g_steam_mu);
    const aspf_steam_slot_t *slot = find_lib_slot_locked(raw_handle, NULL);
    if (slot == NULL || !slot->session_active) {
        pthread_mutex_unlock(&g_steam_mu);
        return 0u;
    }
    syms = slot->syms;
    client_ptr = slot->native_client;
    epoch = slot->session_epoch;
    pthread_mutex_unlock(&g_steam_mu);

    void *raw = NULL;
    if (client_slot == ASPF_STEAM_QUERY_CREATE_INTERFACE) {
        if (syms.create_interface != NULL) {
            int rc = 0;
            raw = syms.create_interface(cver, &rc);
        } else if (syms.internal_create_interface != NULL) {
            raw = syms.internal_create_interface(cver);
        }
    } else if (client_slot == ASPF_STEAM_QUERY_FIND_USER_INTERFACE) {
        if (syms.internal_find_user_interface != NULL) {
            raw = syms.internal_find_user_interface(h_user, cver);
        }
    } else if (client_ptr != NULL) {
        raw = invoke_client_child_raw(client_ptr, client_slot, h_user, h_pipe, cver);
    }
    return commit_queried_iface(raw_handle, epoch, raw, kind);
}

uint64_t aspf_steam_client_get_child(
    uint64_t raw_handle,
    uint64_t client_iface_handle,
    uint32_t slot,
    int32_t h_user,
    int32_t h_pipe,
    const uint8_t *ver,
    uint64_t ver_len,
    uint8_t child_kind) {
    char cver[ASPF_STEAM_MAX_SYM];
    if (!copy_cstr_no_nul(ver, ver_len, cver, sizeof(cver))) {
        return 0u;
    }
    void *client_ptr = NULL;
    uint32_t epoch = 0u;
    if (!resolve_iface(raw_handle, client_iface_handle, &client_ptr, NULL, NULL, &epoch)) {
        return 0u;
    }
    void *raw = invoke_client_child_raw(client_ptr, slot, h_user, h_pipe, cver);
    return commit_queried_iface(raw_handle, epoch, raw, child_kind);
}

uint64_t aspf_steam_iface_call(
    uint64_t raw_handle,
    uint64_t iface_handle,
    uint32_t slot,
    uint32_t argc,
    uint64_t a1,
    uint64_t a2,
    uint64_t a3,
    uint64_t a4,
    uint64_t a5,
    uint64_t a6,
    uint64_t a7) {
    void *native_ptr = NULL;
    if (!resolve_iface(raw_handle, iface_handle, &native_ptr, NULL, NULL, NULL)) {
        return 0u;
    }
    void *entry = read_vtbl_entry(native_ptr, slot);
    if (entry == NULL) {
        return 0u;
    }
    switch (argc) {
        case 0u: {
            fn_u64_0_t f = NULL;
            memcpy(&f, &entry, sizeof(f));
            return f(native_ptr);
        }
        case 1u: {
            fn_u64_1_t f = NULL;
            memcpy(&f, &entry, sizeof(f));
            return f(native_ptr, a1);
        }
        case 2u: {
            fn_u64_2_t f = NULL;
            memcpy(&f, &entry, sizeof(f));
            return f(native_ptr, a1, a2);
        }
        case 3u: {
            fn_u64_3_t f = NULL;
            memcpy(&f, &entry, sizeof(f));
            return f(native_ptr, a1, a2, a3);
        }
        case 4u: {
            fn_u64_4_t f = NULL;
            memcpy(&f, &entry, sizeof(f));
            return f(native_ptr, a1, a2, a3, a4);
        }
        case 5u: {
            fn_u64_5_t f = NULL;
            memcpy(&f, &entry, sizeof(f));
            return f(native_ptr, a1, a2, a3, a4, a5);
        }
        case 6u: {
            fn_u64_6_t f = NULL;
            memcpy(&f, &entry, sizeof(f));
            return f(native_ptr, a1, a2, a3, a4, a5, a6);
        }
        case 7u: {
            fn_u64_7_t f = NULL;
            memcpy(&f, &entry, sizeof(f));
            return f(native_ptr, a1, a2, a3, a4, a5, a6, a7);
        }
        default:
            return 0u;
    }
}

int32_t aspf_steam_iface_call_csteamid(
    uint64_t raw_handle,
    uint64_t iface_handle,
    uint32_t slot,
    uint32_t argc,
    uint64_t a1,
    uint64_t a2,
    uint64_t *out_steam_id) {
    if (out_steam_id != NULL) {
        *out_steam_id = 0u;
    }
    if (argc > 2u) {
        return 0;
    }
    void *native_ptr = NULL;
    if (!resolve_iface(raw_handle, iface_handle, &native_ptr, NULL, NULL, NULL)) {
        return 0;
    }
    void *entry = read_vtbl_entry(native_ptr, slot);
    if (entry == NULL) {
        return 0;
    }
    uint64_t id = 0u;
    if (argc == 0u) {
        fn_u64_0_t f = NULL;
        memcpy(&f, &entry, sizeof(f));
        id = f(native_ptr);
    } else if (argc == 1u) {
        fn_u64_1_t f = NULL;
        memcpy(&f, &entry, sizeof(f));
        id = f(native_ptr, a1);
    } else {
        fn_u64_2_t f = NULL;
        memcpy(&f, &entry, sizeof(f));
        id = f(native_ptr, a1, a2);
    }
    if (out_steam_id != NULL) {
        *out_steam_id = id;
    }
    return 1;
}

int32_t aspf_steam_iface_call_cstr(
    uint64_t raw_handle,
    uint64_t iface_handle,
    uint32_t slot,
    uint32_t argc,
    uint64_t a1,
    uint64_t a2,
    const uint8_t *str_arg,
    uint64_t str_arg_len,
    int32_t has_str_arg,
    uint32_t str_arg_pos,
    uint8_t *out_buf,
    uint64_t out_cap,
    uint64_t *out_len) {
    if (argc > 2u || str_arg_pos > argc) {
        return copy_out_cstr(NULL, out_buf, out_cap, out_len);
    }
    char cbuf[ASPF_STEAM_MAX_STR_ARG];
    if (str_arg_pos != 0u) {
        uint64_t ptr_val = 0u;
        if (has_str_arg != 0) {
            if (!copy_cstr_allow_empty(str_arg, str_arg_len, cbuf, sizeof(cbuf))) {
                return copy_out_cstr(NULL, out_buf, out_cap, out_len);
            }
            ptr_val = (uint64_t)(uintptr_t)cbuf;
        }
        if (str_arg_pos == 1u) {
            a1 = ptr_val;
        } else {
            a2 = ptr_val;
        }
    }
    void *native_ptr = NULL;
    if (!resolve_iface(raw_handle, iface_handle, &native_ptr, NULL, NULL, NULL)) {
        return copy_out_cstr(NULL, out_buf, out_cap, out_len);
    }
    void *entry = read_vtbl_entry(native_ptr, slot);
    if (entry == NULL) {
        return copy_out_cstr(NULL, out_buf, out_cap, out_len);
    }
    const char *res = NULL;
    if (argc == 0u) {
        fn_cstr_0_t f = NULL;
        memcpy(&f, &entry, sizeof(f));
        res = f(native_ptr);
    } else if (argc == 1u) {
        fn_cstr_1_t f = NULL;
        memcpy(&f, &entry, sizeof(f));
        res = f(native_ptr, a1);
    } else {
        fn_cstr_2_t f = NULL;
        memcpy(&f, &entry, sizeof(f));
        res = f(native_ptr, a1, a2);
    }
    return copy_out_cstr(res, out_buf, out_cap, out_len);
}

uint32_t aspf_steam_iface_get_auth_session_ticket(
    uint64_t raw_handle,
    uint64_t iface_handle,
    uint8_t *out_ticket,
    int32_t max_ticket,
    int32_t has_ticket_buf,
    uint32_t *out_cb_ticket,
    const uint8_t *identity_136,
    int32_t has_identity,
    int32_t is_v023) {
    if (out_cb_ticket != NULL) {
        *out_cb_ticket = 0u;
    }
    if (max_ticket < 0) {
        return 0u;
    }
    void *native_ptr = NULL;
    if (!resolve_iface(raw_handle, iface_handle, &native_ptr, NULL, NULL, NULL)) {
        return 0u;
    }
    void *entry = read_vtbl_entry(native_ptr, 13u);
    if (entry == NULL) {
        return 0u;
    }
    void *ticket_ptr = (has_ticket_buf != 0 && max_ticket > 0) ? (void *)out_ticket : NULL;
    int ticket_cap = (ticket_ptr != NULL) ? (int)max_ticket : 0;
    uint32_t cb_written = 0u;
    uint32_t ticket_handle = 0u;
    if (is_v023 != 0) {
        _Alignas(8) uint8_t id_buf[ASPF_STEAM_IDENTITY_BYTES];
        const void *id_ptr = NULL;
        if (has_identity != 0 && identity_136 != NULL) {
            memcpy(id_buf, identity_136, sizeof(id_buf));
            id_ptr = id_buf;
        }
        fn_auth_ticket_v23_t f = NULL;
        memcpy(&f, &entry, sizeof(f));
        ticket_handle = f(native_ptr, ticket_ptr, ticket_cap, &cb_written, id_ptr);
    } else {
        fn_auth_ticket_v21_t f = NULL;
        memcpy(&f, &entry, sizeof(f));
        ticket_handle = f(native_ptr, ticket_ptr, ticket_cap, &cb_written);
    }
    if (ticket_handle == 0u) {
        return 0u;
    }
    if (out_cb_ticket != NULL) {
        uint32_t limit = (uint32_t)ticket_cap;
        *out_cb_ticket = cb_written <= limit ? cb_written : limit;
    }
    return ticket_handle;
}

uint32_t aspf_steam_iface_get_auth_ticket_web_api(
    uint64_t raw_handle,
    uint64_t iface_handle,
    const uint8_t *identity,
    uint64_t identity_len,
    int32_t has_identity) {
    char cid[ASPF_STEAM_MAX_STR_ARG];
    const char *id_ptr = NULL;
    if (has_identity != 0) {
        if (!copy_cstr_allow_empty(identity, identity_len, cid, sizeof(cid))) {
            return 0u;
        }
        id_ptr = cid;
    }
    void *native_ptr = NULL;
    if (!resolve_iface(raw_handle, iface_handle, &native_ptr, NULL, NULL, NULL)) {
        return 0u;
    }
    void *entry = read_vtbl_entry(native_ptr, 14u);
    if (entry == NULL) {
        return 0u;
    }
    fn_auth_ticket_web_t f = NULL;
    memcpy(&f, &entry, sizeof(f));
    return f(native_ptr, id_ptr);
}

int32_t aspf_steam_iface_set_warning_hook(
    uint64_t raw_handle,
    uint64_t iface_handle,
    uint32_t slot,
    int32_t enable) {
    void *native_ptr = NULL;
    if (!resolve_iface(raw_handle, iface_handle, &native_ptr, NULL, NULL, NULL)) {
        return 0;
    }
    void *entry = read_vtbl_entry(native_ptr, slot);
    if (entry == NULL) {
        return 0;
    }
    fn_set_warning_hook_t f = NULL;
    memcpy(&f, &entry, sizeof(f));
    f(native_ptr, enable != 0 ? aspf_native_warning_hook_trampoline : NULL);
    return 1;
}

int32_t aspf_steam_client_create_local_user(
    uint64_t raw_handle,
    uint64_t iface_handle,
    int32_t *out_pipe,
    int32_t has_pipe,
    uint32_t account_type) {
    if (out_pipe != NULL) {
        *out_pipe = 0;
    }
    void *native_ptr = NULL;
    if (!resolve_iface(raw_handle, iface_handle, &native_ptr, NULL, NULL, NULL)) {
        return 0;
    }
    void *entry = read_vtbl_entry(native_ptr, 3u);
    if (entry == NULL) {
        return 0;
    }
    int32_t pipe = 0;
    fn_client_create_local_t f = NULL;
    memcpy(&f, &entry, sizeof(f));
    int32_t user = f(native_ptr, has_pipe != 0 ? &pipe : NULL, account_type);
    if (has_pipe != 0 && out_pipe != NULL) {
        *out_pipe = pipe;
    }
    return user;
}
