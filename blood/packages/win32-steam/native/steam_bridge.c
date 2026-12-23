/* Clean-room MIT/Apache-2.0 native dynamic-loader shim for win32_steam. */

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

#define ASPF_STEAM_MAX_SLOTS 64u
#define ASPF_STEAM_MAX_PATH  4096u
#define ASPF_STEAM_MAX_SYM   256u
#define ASPF_STEAM_SLOT_MASK 0x00FFFFFFu

typedef struct aspf_native_cb_msg {
    int32_t h_steam_user;
    int32_t i_callback;
    uint8_t *pub_param;
    int32_t cub_param;
} aspf_native_cb_msg_t;

typedef void *(*fn_create_interface_t)(const char *, int *);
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

typedef struct aspf_steam_syms {
    fn_create_interface_t create_interface;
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
    uint32_t generation;
    uint32_t flags;
    bool live;
    bool retired;
    aspf_steam_syms_t syms;
} aspf_steam_slot_t;

static pthread_mutex_t g_steam_mu = PTHREAD_MUTEX_INITIALIZER;
static aspf_steam_slot_t g_steam_slots[ASPF_STEAM_MAX_SLOTS];

static void write_err(const char *msg, uint8_t *buf, uint64_t cap, uint64_t *out_len) {
    if (out_len != NULL) {
        *out_len = 0;
    }
    if (msg == NULL || buf == NULL || cap == 0) {
        return;
    }
    size_t n = strlen(msg);
    if ((uint64_t)n >= cap) {
        n = (size_t)(cap - 1u);
    }
    if (n > 0) {
        memcpy(buf, msg, n);
    }
    buf[n] = 0;
    if (out_len != NULL) {
        *out_len = (uint64_t)n;
    }
}

static bool copy_cstr_no_nul(const uint8_t *src, uint64_t len, char *dst, size_t dst_cap) {
    if (src == NULL || len == 0 || len >= (uint64_t)dst_cap) {
        return false;
    }
    if (memchr(src, 0, (size_t)len) != NULL) {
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

static bool snapshot_slot_locked(
    uint64_t raw_handle,
    uint32_t *out_flags,
    aspf_steam_syms_t *out_syms) {
    if (raw_handle == 0 || (raw_handle >> 56) != 0) {
        return false;
    }
    uint32_t slot_id = (uint32_t)(raw_handle & ASPF_STEAM_SLOT_MASK);
    uint32_t gen = (uint32_t)((raw_handle >> 24) & 0xFFFFFFFFu);
    if (slot_id == 0 || slot_id > ASPF_STEAM_MAX_SLOTS) {
        return false;
    }
    const aspf_steam_slot_t *s = &g_steam_slots[slot_id - 1u];
    if (!s->live || s->retired || s->generation != gen) {
        return false;
    }
    if (out_flags != NULL) {
        *out_flags = s->flags;
    }
    if (out_syms != NULL) {
        *out_syms = s->syms;
    }
    return true;
}

static bool snapshot_slot(uint64_t raw_handle, uint32_t *out_flags, aspf_steam_syms_t *out_syms) {
    pthread_mutex_lock(&g_steam_mu);
    bool ok = snapshot_slot_locked(raw_handle, out_flags, out_syms);
    pthread_mutex_unlock(&g_steam_mu);
    return ok;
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
    slot->flags = flags;
    slot->syms = syms;
    slot->live = true;
    uint64_t handle = ((uint64_t)slot->generation << 24) | (uint64_t)(chosen + 1u);
    pthread_mutex_unlock(&g_steam_mu);

    if (out_flags != NULL) {
        *out_flags = flags;
    }
    return handle;
}

int32_t aspf_steam_dlclose(uint64_t raw_handle) {
    if (raw_handle == 0u || (raw_handle >> 56) != 0u) {
        return 0;
    }
    uint32_t slot_id = (uint32_t)(raw_handle & ASPF_STEAM_SLOT_MASK);
    uint32_t gen = (uint32_t)((raw_handle >> 24) & 0xFFFFFFFFu);
    if (slot_id == 0u || slot_id > ASPF_STEAM_MAX_SLOTS) {
        return 0;
    }
    void *h = NULL;
    pthread_mutex_lock(&g_steam_mu);
    aspf_steam_slot_t *slot = &g_steam_slots[slot_id - 1u];
    if (!slot->live || slot->retired || slot->generation != gen) {
        pthread_mutex_unlock(&g_steam_mu);
        return 0;
    }
    h = slot->dl_handle;
    slot->dl_handle = NULL;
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
    if (raw_handle == 0u || (raw_handle >> 56) != 0u) {
        return 0;
    }
    uint32_t slot_id = (uint32_t)(raw_handle & ASPF_STEAM_SLOT_MASK);
    uint32_t gen = (uint32_t)((raw_handle >> 24) & 0xFFFFFFFFu);
    if (slot_id == 0u || slot_id > ASPF_STEAM_MAX_SLOTS) {
        return 0;
    }
    pthread_mutex_lock(&g_steam_mu);
    const aspf_steam_slot_t *slot = &g_steam_slots[slot_id - 1u];
    int32_t found = 0;
    if (slot->live && !slot->retired && slot->generation == gen && slot->dl_handle != NULL) {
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
    static const char *const k_client_versions[] = {
        "SteamClient021",
        "SteamClient020",
        "SteamClient019",
        "SteamClient017",
    };
    void *client = NULL;
    for (size_t i = 0u; i < sizeof(k_client_versions) / sizeof(k_client_versions[0]); i++) {
        int rc = 0;
        client = syms.create_interface(k_client_versions[i], &rc);
        if (client != NULL) {
            break;
        }
    }
    if (client == NULL) {
        syms.release_user(pipe, user);
        (void)syms.release_pipe(pipe);
        return 0;
    }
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
    if (!snapshot_slot(raw_handle, NULL, &syms)) {
        return;
    }
    if (user > 0 && pipe > 0 && syms.release_user != NULL) {
        syms.release_user(pipe, user);
    }
    if (pipe > 0 && syms.release_pipe != NULL) {
        (void)syms.release_pipe(pipe);
    }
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
    return syms.api_init() != 0u ? 1 : 0;
}

void aspf_steam_api_shutdown(uint64_t raw_handle) {
    aspf_steam_syms_t syms;
    if (snapshot_slot(raw_handle, NULL, &syms) && syms.api_shutdown != NULL) {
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

int32_t aspf_steam_manual_get_next_callback(
    uint64_t raw_handle,
    int32_t pipe,
    int32_t *out_user,
    int32_t *out_callback_id,
    uint8_t *out_param,
    int32_t param_cap,
    int32_t *out_param_len) {
    if (out_user != NULL) {
        *out_user = 0;
    }
    if (out_callback_id != NULL) {
        *out_callback_id = 0;
    }
    if (out_param_len != NULL) {
        *out_param_len = 0;
    }
    aspf_steam_syms_t syms;
    if (!snapshot_slot(raw_handle, NULL, &syms) || pipe <= 0) {
        return 0;
    }
    /* Match manual-dispatch pair ownership strictly. */
    fn_b_get_callback_t getter = (syms.manual_get_next != NULL && syms.manual_free_last != NULL)
        ? syms.manual_get_next
        : syms.b_get_callback;
    if (getter == NULL) {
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
    if (msg.pub_param != NULL && msg.cub_param > 0 && out_param != NULL && param_cap > 0) {
        int32_t take = msg.cub_param < param_cap ? msg.cub_param : param_cap;
        memcpy(out_param, msg.pub_param, (size_t)take);
        if (out_param_len != NULL) {
            *out_param_len = take;
        }
    }
    return 1;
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

int32_t aspf_steam_manual_get_api_call_result(
    uint64_t raw_handle,
    int32_t pipe,
    uint64_t api_call,
    uint8_t *out_buf,
    int32_t buf_len,
    int32_t expected_cb,
    uint8_t *out_failed) {
    if (out_failed != NULL) {
        *out_failed = 1u;
    }
    aspf_steam_syms_t syms;
    if (!snapshot_slot(raw_handle, NULL, &syms) || pipe <= 0 || out_buf == NULL || buf_len < 0) {
        return 0;
    }
    fn_get_api_call_result_t getter = syms.manual_get_result != NULL
        ? syms.manual_get_result
        : syms.get_api_call_result;
    if (getter == NULL) {
        return 0;
    }
    uint8_t failed = 0u;
    uint8_t ok = getter(pipe, api_call, out_buf, buf_len, expected_cb, &failed);
    if (out_failed != NULL) {
        *out_failed = failed;
    }
    return ok != 0u ? 1 : 0;
}
