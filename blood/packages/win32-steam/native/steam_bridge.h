/* Clean-room MIT/Apache-2.0 native dynamic-loader shim for win32_steam.
 *
 * Uses POSIX dlopen/dlsym/dlclose (from libSystem on Darwin) to optionally load
 * an existing native ARM64 steamclient.dylib or libsteam_api.dylib at runtime.
 * Raw host library pointers never cross the FFI boundary: every open library is
 * addressed via a 56-bit generation-checked slot handle (tagged by Blood).
 */

#ifndef ASPF_WIN32_STEAM_BRIDGE_H
#define ASPF_WIN32_STEAM_BRIDGE_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Bitmask returned by aspf_steam_dlopen / aspf_steam_symbol_flags. */
#define ASPF_STEAM_SYM_CREATE_INTERFACE     (1u << 0)
#define ASPF_STEAM_SYM_CREATE_PIPE          (1u << 1)
#define ASPF_STEAM_SYM_RELEASE_PIPE         (1u << 2)
#define ASPF_STEAM_SYM_CONNECT_GLOBAL_USER  (1u << 3)
#define ASPF_STEAM_SYM_RELEASE_USER         (1u << 4)
#define ASPF_STEAM_SYM_B_GET_CALLBACK       (1u << 5)
#define ASPF_STEAM_SYM_FREE_LAST_CALLBACK   (1u << 6)
#define ASPF_STEAM_SYM_GET_API_CALL_RESULT  (1u << 7)
#define ASPF_STEAM_SYM_B_LOGGED_ON          (1u << 8)
#define ASPF_STEAM_SYM_RELEASE_THREAD_MEM   (1u << 9)
#define ASPF_STEAM_SYM_API_INIT             (1u << 10)
#define ASPF_STEAM_SYM_API_SHUTDOWN         (1u << 11)
#define ASPF_STEAM_SYM_API_IS_RUNNING       (1u << 12)
#define ASPF_STEAM_SYM_API_RUN_CALLBACKS    (1u << 13)
#define ASPF_STEAM_SYM_API_GET_HSTEAM_USER  (1u << 14)
#define ASPF_STEAM_SYM_API_GET_HSTEAM_PIPE  (1u << 15)
#define ASPF_STEAM_SYM_MANUAL_INIT          (1u << 16)
#define ASPF_STEAM_SYM_MANUAL_RUN_FRAME     (1u << 17)
#define ASPF_STEAM_SYM_MANUAL_GET_NEXT      (1u << 18)
#define ASPF_STEAM_SYM_MANUAL_FREE_LAST     (1u << 19)
#define ASPF_STEAM_SYM_MANUAL_GET_RESULT    (1u << 20)

/* Attempt to dlopen a regular file at path[0..path_len).
 * Requires at least CreateInterface or SteamAPI_Init to be exported; otherwise
 * closes the library and returns 0. Writes a diagnostic message into err_buf
 * on failure. Returns a non-zero 56-bit generation-checked handle on success.
 */
uint64_t aspf_steam_dlopen(
    const uint8_t *path,
    uint64_t path_len,
    uint32_t *out_flags,
    uint8_t *err_buf,
    uint64_t err_cap,
    uint64_t *out_err_len);

/* Close a handle returned by aspf_steam_dlopen (returns 1 if closed, 0 if invalid). */
int32_t aspf_steam_dlclose(uint64_t raw_handle);

/* Probe whether name[0..name_len) resolves via dlsym on raw_handle (1 or 0). */
int32_t aspf_steam_has_symbol(uint64_t raw_handle, const uint8_t *name, uint64_t name_len);

/* Return cached ASPF_STEAM_SYM_* bitmask for raw_handle (0 if invalid). */
uint32_t aspf_steam_symbol_flags(uint64_t raw_handle);

/* Connect a steamclient.dylib pipe + global user and confirm ISteamClient.
 * Returns 1 on success, 0 on failure (never leaves a leaked pipe/user).
 */
int32_t aspf_steam_connect_pipe(
    uint64_t raw_handle,
    uint32_t app_id,
    int32_t *out_pipe,
    int32_t *out_user);

/* Disconnect a steamclient.dylib user and pipe. */
void aspf_steam_disconnect_pipe(uint64_t raw_handle, int32_t pipe, int32_t user);

/* Query Steam_BLoggedOn(pipe, user) (returns 1 if logged on, 0 otherwise). */
int32_t aspf_steam_b_logged_on(uint64_t raw_handle, int32_t pipe, int32_t user);

/* Call Steam_ReleaseThreadLocalMemory(0) if exported. */
void aspf_steam_release_thread_memory(uint64_t raw_handle);

/* High-level libsteam_api.dylib entry points (safe no-ops / 0 if absent). */
int32_t aspf_steam_api_init(uint64_t raw_handle, uint32_t app_id);
void aspf_steam_api_shutdown(uint64_t raw_handle);
int32_t aspf_steam_api_is_running(uint64_t raw_handle);
void aspf_steam_api_run_callbacks(uint64_t raw_handle);
int32_t aspf_steam_api_get_hsteam_user(uint64_t raw_handle);
int32_t aspf_steam_api_get_hsteam_pipe(uint64_t raw_handle);

/* ManualDispatch helpers (operate on staging buffers, never raw guest pointers). */
void aspf_steam_manual_init(uint64_t raw_handle);
void aspf_steam_manual_run_frame(uint64_t raw_handle, int32_t pipe);
int32_t aspf_steam_manual_get_next_callback(
    uint64_t raw_handle,
    int32_t pipe,
    int32_t *out_user,
    int32_t *out_callback_id,
    uint8_t *out_param,
    int32_t param_cap,
    int32_t *out_param_len);
void aspf_steam_manual_free_last_callback(uint64_t raw_handle, int32_t pipe);
int32_t aspf_steam_manual_get_api_call_result(
    uint64_t raw_handle,
    int32_t pipe,
    uint64_t api_call,
    uint8_t *out_buf,
    int32_t buf_len,
    int32_t expected_cb,
    uint8_t *out_failed);

#ifdef __cplusplus
}
#endif

#endif /* ASPF_WIN32_STEAM_BRIDGE_H */
