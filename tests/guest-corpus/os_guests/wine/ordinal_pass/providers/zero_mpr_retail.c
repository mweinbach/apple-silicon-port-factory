#undef _WIN32_WINNT
#include "check.h"
#include <winnetwk.h>

typedef DWORD (WINAPI *get_home_dir_w_fn)(LPCWSTR, LPWSTR, LPDWORD);
typedef DWORD (WINAPI *multinet_err_a_fn)(LPSTR, LPDWORD, LPSTR, LPDWORD);
typedef DWORD (WINAPI *multinet_err_w_fn)(LPWSTR, LPDWORD, LPWSTR, LPDWORD);
typedef DWORD (WINAPI *add_conn2_w_fn)(LPNETRESOURCEW, LPCWSTR, LPCWSTR, DWORD);
typedef DWORD (WINAPI *cancel_conn2_a_fn)(LPCSTR, DWORD, BOOL);
typedef VOID  (WINAPI *set_last_err_w_fn)(DWORD, LPWSTR, LPWSTR);
typedef struct SavedEnv {
    LPCWSTR name;
    BOOL present;
    WCHAR value[260];
} SavedEnv;

static void save_env(SavedEnv *s, LPCWSTR name) {
    s->name = name;
    DWORD n = GetEnvironmentVariableW(name, s->value, 260);
    if (n == 0 && GetLastError() == ERROR_ENVVAR_NOT_FOUND) {
        s->present = FALSE;
        s->value[0] = 0;
    } else {
        s->present = TRUE;
    }
}

static void restore_env(const SavedEnv *s) {
    SetEnvironmentVariableW(s->name, s->present ? s->value : NULL);
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE mpr = LoadLibraryW(L"mpr.dll");
    CHECK(k32 && mpr && is_port_builtin(mpr));
    // 1. Verify named retail exports and exact ordinal #13..#18 bindings.
    get_home_dir_w_fn p_get_home_w =
        (get_home_dir_w_fn)(void *)GetProcAddress(mpr, "WNetGetHomeDirectoryW");
    set_last_err_w_fn p_set_last_err_w =
        (set_last_err_w_fn)(void *)GetProcAddress(mpr, "WNetSetLastErrorW");
    CHECK(p_get_home_w && p_set_last_err_w);
    DWORD probe = 0;
    CHECK(p_get_home_w(NULL, NULL, &probe) == ERROR_MORE_DATA && probe > 0);
    static const struct {
        WORD ord;
        const char *name;
    } kRetailOrds[] = {
        { 13, "MultinetGetErrorTextA" },
        { 14, "MultinetGetErrorTextW" },
        { 15, "WNetAddConnection2A" },
        { 16, "WNetAddConnection2W" },
        { 17, "WNetAddConnection3A" },
        { 18, "WNetAddConnection3W" },
    };
    for (size_t i = 0; i < sizeof(kRetailOrds) / sizeof(kRetailOrds[0]); ++i) {
        FARPROC by_name = GetProcAddress(mpr, kRetailOrds[i].name);
        FARPROC by_ord = GetProcAddress(mpr, MAKEINTRESOURCEA(kRetailOrds[i].ord));
        CHECK(by_name != NULL && by_ord == by_name);
    }
    for (WORD ord = 22; ord <= 25; ++ord) {
        CHECK(GetProcAddress(mpr, MAKEINTRESOURCEA(ord)) != NULL);
    }

    multinet_err_a_fn p_ord13_err_a =
        (multinet_err_a_fn)(void *)GetProcAddress(mpr, MAKEINTRESOURCEA(13));
    multinet_err_w_fn p_ord14_err_w =
        (multinet_err_w_fn)(void *)GetProcAddress(mpr, MAKEINTRESOURCEA(14));
    add_conn2_w_fn p_ord16_add2_w =
        (add_conn2_w_fn)(void *)GetProcAddress(mpr, MAKEINTRESOURCEA(16));
    cancel_conn2_a_fn p_cancel =
        (cancel_conn2_a_fn)(void *)GetProcAddress(mpr, "WNetCancelConnection2A");
    CHECK(p_cancel);
    // 2. WNetGetHomeDirectoryW: negative pointers, sizing, unaligned I/O, HOMESHARE/HOMEDRIVE.
    SavedEnv sv_share, sv_drive, sv_path;
    save_env(&sv_share, L"HOMESHARE");
    save_env(&sv_drive, L"HOMEDRIVE");
    save_env(&sv_path, L"HOMEPATH");

    WCHAR home_buf[64];
    DWORD home_cap = 64;
    CHECK(p_get_home_w(NULL, home_buf, NULL) == ERROR_INVALID_ADDRESS);
    CHECK(p_get_home_w(NULL, NULL, &home_cap) == ERROR_INVALID_ADDRESS);
    CHECK(p_get_home_w(NULL, (LPWSTR)(uintptr_t)0x1234, &home_cap) == ERROR_INVALID_ADDRESS);
    CHECK(p_get_home_w(NULL, home_buf, (LPDWORD)(uintptr_t)0x1234) == ERROR_INVALID_ADDRESS);

    CHECK(SetEnvironmentVariableW(L"HOMESHARE", NULL));
    CHECK(SetEnvironmentVariableW(L"HOMEDRIVE", L"Z:"));
    CHECK(SetEnvironmentVariableW(L"HOMEPATH", L"\\Users\\guest"));

    DWORD needed = 0;
    CHECK(p_get_home_w(NULL, NULL, &needed) == ERROR_MORE_DATA);
    CHECK(needed == 15u); // L"Z:\\Users\\guest" (14) + NUL

    // Unaligned odd-offset lpDirectory & lpBufferSize with sentinel bytes.
    BYTE raw_dir[64];
    BYTE raw_sz[8];
    memset(raw_dir, 0x5A, sizeof(raw_dir));
    memset(raw_sz, 0xA5, sizeof(raw_sz));
    DWORD short_cap = 14u;
    memcpy(raw_sz + 1, &short_cap, sizeof(DWORD));
    CHECK(p_get_home_w(NULL, (LPWSTR)(void *)(raw_dir + 1), (LPDWORD)(void *)(raw_sz + 1)) ==
          ERROR_MORE_DATA);
    DWORD reported = 0;
    memcpy(&reported, raw_sz + 1, sizeof(DWORD));
    CHECK(reported == 15u);
    for (size_t i = 0; i < sizeof(raw_dir); ++i) CHECK(raw_dir[i] == 0x5A);

    DWORD roomy_cap = 20u;
    memcpy(raw_sz + 1, &roomy_cap, sizeof(DWORD));
    CHECK(p_get_home_w(L"IgnoredProvider", (LPWSTR)(void *)(raw_dir + 1), (LPDWORD)(void *)(raw_sz + 1)) ==
          NO_ERROR);
    memcpy(&reported, raw_sz + 1, sizeof(DWORD));
    CHECK(reported == 20u); // unchanged on success
    CHECK(raw_dir[0] == 0x5A && raw_dir[1 + 15 * 2] == 0x5A);
    CHECK(raw_sz[0] == 0xA5 && raw_sz[5] == 0xA5);
    WCHAR aligned_out[20];
    memcpy(aligned_out, raw_dir + 1, 15 * sizeof(WCHAR));
    CHECK(wcscmp(aligned_out, L"Z:\\Users\\guest") == 0);

    // HOMESHARE takes precedence over HOMEDRIVE.
    CHECK(SetEnvironmentVariableW(L"HOMESHARE", L"\\\\filesrv\\homes"));
    home_cap = 64;
    CHECK(p_get_home_w(L"Microsoft Windows Network", home_buf, &home_cap) == NO_ERROR);
    CHECK(home_cap == 64u);
    CHECK(wcscmp(home_buf, L"\\\\filesrv\\homes\\Users\\guest") == 0);

    // Unset HOMEPATH -> ERROR_NOT_SUPPORTED (both suffix and prefix forms).
    CHECK(SetEnvironmentVariableW(L"HOMESHARE", NULL));
    CHECK(SetEnvironmentVariableW(L"HOMEDRIVE", L"C:"));
    CHECK(SetEnvironmentVariableW(L"HOMEPATH", NULL));
    home_cap = 64;
    CHECK(p_get_home_w(NULL, home_buf, &home_cap) == ERROR_NOT_SUPPORTED);

    CHECK(SetEnvironmentVariableW(L"HOMESHARE", L""));
    home_cap = 64;
    CHECK(p_get_home_w(NULL, home_buf, &home_cap) == ERROR_NOT_SUPPORTED);

    restore_env(&sv_share);
    restore_env(&sv_drive);
    restore_env(&sv_path);

    // 3. #14 MultinetGetErrorTextW and #13 MultinetGetErrorTextA.
    WCHAR ext_desc[] = L"Retail extended error";
    WCHAR ext_prov[] = L"GuestNetProv";
    p_set_last_err_w(0x4321u, ext_desc, ext_prov);
    SetLastError(ERROR_EXTENDED_ERROR);

    CHECK(p_ord14_err_w(NULL, NULL, NULL, NULL) == NO_ERROR);
    CHECK(GetLastError() == ERROR_EXTENDED_ERROR);

    WCHAR err_w[64];
    WCHAR prov_w[64];
    CHECK(p_ord14_err_w(err_w, NULL, NULL, NULL) == ERROR_INVALID_ADDRESS);
    CHECK(GetLastError() == ERROR_EXTENDED_ERROR);

    DWORD ew_cap = 4u;
    DWORD pw_cap = 3u;
    CHECK(p_ord14_err_w(err_w, &ew_cap, prov_w, &pw_cap) == ERROR_MORE_DATA);
    CHECK(ew_cap == 22u && pw_cap == 13u);
    CHECK(GetLastError() == ERROR_EXTENDED_ERROR);

    BYTE raw_ew[64];
    BYTE raw_pw[64];
    memset(raw_ew, 0x5A, sizeof(raw_ew));
    memset(raw_pw, 0x5A, sizeof(raw_pw));
    CHECK(p_ord14_err_w(
              (LPWSTR)(void *)(raw_ew + 1), &ew_cap, (LPWSTR)(void *)(raw_pw + 1), &pw_cap) ==
          NO_ERROR);
    CHECK(GetLastError() == ERROR_EXTENDED_ERROR);
    CHECK(raw_ew[0] == 0x5A && raw_pw[0] == 0x5A);
    memcpy(err_w, raw_ew + 1, 22 * sizeof(WCHAR));
    memcpy(prov_w, raw_pw + 1, 13 * sizeof(WCHAR));
    CHECK(wcscmp(err_w, L"Retail extended error") == 0);
    CHECK(wcscmp(prov_w, L"GuestNetProv") == 0);

    // ANSI #13: short buffer -> ERROR_MORE_DATA + SetLastError, then exact fit -> NO_ERROR.
    char err_a[64];
    char prov_a[64];
    DWORD ea_cap = 5u;
    DWORD pa_cap = 64u;
    CHECK(p_ord13_err_a(err_a, &ea_cap, prov_a, &pa_cap) == ERROR_MORE_DATA);
    CHECK(ea_cap == 22u);
    CHECK(GetLastError() == ERROR_MORE_DATA);

    SetLastError(ERROR_EXTENDED_ERROR);
    CHECK(p_ord13_err_a(err_a, &ea_cap, prov_a, &pa_cap) == NO_ERROR);
    CHECK(GetLastError() == ERROR_EXTENDED_ERROR);
    CHECK(strcmp(err_a, "Retail extended error") == 0);
    CHECK(strcmp(prov_a, "GuestNetProv") == 0);

    // Non-extended Win32 system error formats system text with empty provider name.
    SetLastError(ERROR_ACCESS_DENIED);
    ew_cap = 64u;
    pw_cap = 64u;
    CHECK(p_ord14_err_w(err_w, &ew_cap, prov_w, &pw_cap) == NO_ERROR);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(err_w[0] != 0 && prov_w[0] == 0);

    WCHAR drv_z[] = L"Z:";
    WCHAR rem_z[] = L"\\\\filesrv\\retail";
    NETRESOURCEW nr_z;
    memset(&nr_z, 0, sizeof(nr_z));
    nr_z.dwType = RESOURCETYPE_DISK;
    nr_z.lpLocalName = drv_z;
    nr_z.lpRemoteName = rem_z;
    CHECK(p_ord16_add2_w(&nr_z, NULL, NULL, 0) == NO_ERROR);

    CHECK(p_ord16_add2_w(&nr_z, NULL, NULL, 0) == ERROR_ALREADY_ASSIGNED);
    CHECK(p_cancel("Z:", 0, TRUE) == NO_ERROR);
    puts("PASS zero_mpr_retail");
    return 0;
}
