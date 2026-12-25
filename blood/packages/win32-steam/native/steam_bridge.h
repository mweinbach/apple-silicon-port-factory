/* Clean-room MIT/Apache-2.0 native dynamic-loader and interface shim for win32_steam.
 *
 * Uses POSIX dlopen/dlsym/dlclose (from libSystem on Darwin) to optionally load
 * an existing native ARM64 steamclient.dylib or libsteam_api.dylib at runtime.
 * Raw host library and C++ interface pointers never cross the FFI boundary:
 * every open library and bridged native interface is addressed via a 56-bit
 * generation-checked slot handle (with top byte 0x73 applied to library handles
 * on the Blood side).
 */

#ifndef ASPF_WIN32_STEAM_BRIDGE_H
#define ASPF_WIN32_STEAM_BRIDGE_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Bitmask returned by aspf_steam_dlopen / aspf_steam_symbol_flags. */
#define ASPF_STEAM_SYM_CREATE_INTERFACE         (1u << 0)
#define ASPF_STEAM_SYM_CREATE_PIPE              (1u << 1)
#define ASPF_STEAM_SYM_RELEASE_PIPE             (1u << 2)
#define ASPF_STEAM_SYM_CONNECT_GLOBAL_USER      (1u << 3)
#define ASPF_STEAM_SYM_RELEASE_USER             (1u << 4)
#define ASPF_STEAM_SYM_B_GET_CALLBACK           (1u << 5)
#define ASPF_STEAM_SYM_FREE_LAST_CALLBACK       (1u << 6)
#define ASPF_STEAM_SYM_GET_API_CALL_RESULT      (1u << 7)
#define ASPF_STEAM_SYM_B_LOGGED_ON              (1u << 8)
#define ASPF_STEAM_SYM_RELEASE_THREAD_MEM       (1u << 9)
#define ASPF_STEAM_SYM_API_INIT                 (1u << 10)
#define ASPF_STEAM_SYM_API_SHUTDOWN             (1u << 11)
#define ASPF_STEAM_SYM_API_IS_RUNNING           (1u << 12)
#define ASPF_STEAM_SYM_API_RUN_CALLBACKS        (1u << 13)
#define ASPF_STEAM_SYM_API_GET_HSTEAM_USER      (1u << 14)
#define ASPF_STEAM_SYM_API_GET_HSTEAM_PIPE      (1u << 15)
#define ASPF_STEAM_SYM_MANUAL_INIT              (1u << 16)
#define ASPF_STEAM_SYM_MANUAL_RUN_FRAME         (1u << 17)
#define ASPF_STEAM_SYM_MANUAL_GET_NEXT          (1u << 18)
#define ASPF_STEAM_SYM_MANUAL_FREE_LAST         (1u << 19)
#define ASPF_STEAM_SYM_MANUAL_GET_RESULT        (1u << 20)
#define ASPF_STEAM_SYM_API_STEAM_CLIENT         (1u << 21)
#define ASPF_STEAM_SYM_INTERNAL_CREATE_IFACE    (1u << 22)
#define ASPF_STEAM_SYM_INTERNAL_FIND_USER_IFACE (1u << 23)
#define ASPF_STEAM_SYM_API_GET_INSTALL_PATH     (1u << 24)

/* Special client_slot selectors for aspf_steam_query_interface. */
#define ASPF_STEAM_QUERY_CREATE_INTERFACE       0xFFFFFFFFu
#define ASPF_STEAM_QUERY_FIND_USER_INTERFACE    0xFFFFFFFEu

/* Attempt to dlopen a regular file at path[0..path_len).
 * Requires either the full low-level steamclient pipe symbol set or
 * SteamAPI_Init to be exported; otherwise closes the library and returns 0.
 * Writes a diagnostic message into err_buf on failure. Returns a non-zero
 * 56-bit generation-checked handle on success.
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

/* Disconnect a steamclient.dylib user and pipe, invalidating session interfaces. */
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

/* Copy SteamAPI_GetSteamInstallPath() if exported and non-NULL (returns 1 or 0). */
int32_t aspf_steam_api_get_install_path(
    uint64_t raw_handle,
    uint8_t *out_buf,
    uint64_t out_cap,
    uint64_t *out_len);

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

/* Low-level steamclient.dylib pipe callback helpers (strictly paired with
 * Steam_BGetCallback / Steam_FreeLastCallback / Steam_GetAPICallResult).
 */
int32_t aspf_steam_pipe_get_next_callback(
    uint64_t raw_handle,
    int32_t pipe,
    int32_t *out_user,
    int32_t *out_callback_id,
    uint8_t *out_param,
    int32_t param_cap,
    int32_t *out_param_len,
    int32_t *out_total_len);
void aspf_steam_pipe_free_last_callback(uint64_t raw_handle, int32_t pipe);
int32_t aspf_steam_pipe_get_api_call_result(
    uint64_t raw_handle,
    int32_t pipe,
    uint64_t api_call,
    uint8_t *out_buf,
    int32_t buf_len,
    int32_t expected_cb,
    uint8_t *out_failed);

/* Invalidate all native interface handles owned by raw_handle's current session. */
void aspf_steam_release_session_interfaces(uint64_t raw_handle);

/* Return a 56-bit generation-checked handle to the active session's ISteamClient
 * tagged with `kind`, or 0 if inactive/unavailable.
 */
uint64_t aspf_steam_get_client_interface(uint64_t raw_handle, uint8_t kind);

/* Query a native interface via the active ISteamClient vtable slot (or
 * ASPF_STEAM_QUERY_CREATE_INTERFACE / ASPF_STEAM_QUERY_FIND_USER_INTERFACE)
 * and intern it under `kind`. Returns 0 if unavailable or NULL.
 */
uint64_t aspf_steam_query_interface(
    uint64_t raw_handle,
    uint32_t client_slot,
    int32_t h_user,
    int32_t h_pipe,
    const uint8_t *ver,
    uint64_t ver_len,
    uint8_t kind);

/* Invoke a child-interface getter slot on a specific bridged ISteamClient handle
 * (slot 9 takes (h_pipe, ver); all other child slots take (h_user, h_pipe, ver))
 * and intern the result under `child_kind`. Returns 0 if NULL or invalid.
 */
uint64_t aspf_steam_client_get_child(
    uint64_t raw_handle,
    uint64_t client_iface_handle,
    uint32_t slot,
    int32_t h_user,
    int32_t h_pipe,
    const uint8_t *ver,
    uint64_t ver_len,
    uint8_t child_kind);

/* Invoke a bridged native interface vtable slot (< 80) using AAPCS64 integer/
 * pointer calling convention with `argc` arguments (0..=7).
 */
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
    uint64_t a7);

/* Invoke a bridged native interface vtable slot returning `CSteamID` in AAPCS64
 * X0 (`argc` in 0..=2). Returns 1 and writes *out_steam_id on success, else 0.
 */
int32_t aspf_steam_iface_call_csteamid(
    uint64_t raw_handle,
    uint64_t iface_handle,
    uint32_t slot,
    uint32_t argc,
    uint64_t a1,
    uint64_t a2,
    uint64_t *out_steam_id);

/* Invoke a bridged native interface vtable slot returning `const char *`
 * (`argc` in 0..=2). If str_arg_pos is 1 or 2, that argument is replaced by a
 * NUL-terminated copy of str_arg[0..str_arg_len) (or NULL if has_str_arg == 0).
 * Returns 1 if native returned non-NULL (copying into out_buf with NUL and
 * writing byte count excluding NUL to *out_len), or 0 if NULL / invalid.
 */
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
    uint64_t *out_len);

/* Invoke ISteamUser::GetAuthSessionTicket (slot 13) with aligned staging. */
uint32_t aspf_steam_iface_get_auth_session_ticket(
    uint64_t raw_handle,
    uint64_t iface_handle,
    uint8_t *out_ticket,
    int32_t max_ticket,
    int32_t has_ticket_buf,
    uint32_t *out_cb_ticket,
    const uint8_t *identity_136,
    int32_t has_identity,
    int32_t is_v023);

/* Invoke ISteamUser023::GetAuthTicketForWebApi (slot 14) with staged string. */
uint32_t aspf_steam_iface_get_auth_ticket_web_api(
    uint64_t raw_handle,
    uint64_t iface_handle,
    const uint8_t *identity,
    uint64_t identity_len,
    int32_t has_identity);

/* Invoke SetWarningMessageHook (ISteamClient slot 22 or ISteamUtils slot 16),
 * substituting a native ARM64 no-op trampoline when enable != 0 so native code
 * never jumps into x86-64 guest memory.
 */
int32_t aspf_steam_iface_set_warning_hook(
    uint64_t raw_handle,
    uint64_t iface_handle,
    uint32_t slot,
    int32_t enable);

/* Invoke ISteamClient::CreateLocalUser (slot 3) with aligned out_pipe staging. */
int32_t aspf_steam_client_create_local_user(
    uint64_t raw_handle,
    uint64_t iface_handle,
    int32_t *out_pipe,
    int32_t has_pipe,
    uint32_t account_type);

#ifdef __cplusplus
}
#endif

#endif /* ASPF_WIN32_STEAM_BRIDGE_H */
