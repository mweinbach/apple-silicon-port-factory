// Dynamic Win64 guest checks for windows.storage.dll library policy exports:
// - IsLibraryPolicyEnabled (ord 315, RVA 0x1abf0)
// - IsLibraryCreatedByPolicy (ord 314, RVA 0x4bd9a0)
// ABI and behavior verified read-only against Windows x64 windows.storage.dll,
// shell32.dll, and shcore.dll.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdlib.h>

typedef BOOL (WINAPI *pfn_is_library_policy_enabled)(void);
typedef BOOL (WINAPI *pfn_is_library_created_by_policy)(LPCWSTR library_name);

typedef LONG (WINAPI *pfn_reg_open_w)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG (WINAPI *pfn_reg_create_w)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, PHKEY, LPDWORD);
typedef LONG (WINAPI *pfn_reg_set_w)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *pfn_reg_query_w)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG (WINAPI *pfn_reg_del_val_w)(HKEY, LPCWSTR);
typedef LONG (WINAPI *pfn_reg_del_key_w)(HKEY, LPCWSTR);
typedef LONG (WINAPI *pfn_reg_del_tree_w)(HKEY, LPCWSTR);
typedef LONG (WINAPI *pfn_reg_close)(HKEY);

static const WCHAR k_policy_subkey[] = L"Software\\Policies\\Microsoft\\Windows\\Explorer";
static const WCHAR k_policy_value[] = L"DefaultLibrariesLocation";
static const WCHAR k_libraries_prefix[] =
    L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Libraries";

#define MAX_SUBKEY_CCH 260u
// 260 - 1 (NUL) - 60 (prefix) - 1 ('\\') = 198
#define MAX_LIBRARY_NAME_CCH (MAX_SUBKEY_CCH - 1u - 60u - 1u)

typedef struct {
    HKEY root;
    BOOL key_existed;
    BOOL val_existed;
    DWORD val_type;
    BYTE *val_data;
    DWORD val_len;
} saved_policy_slot_t;

typedef struct {
    pfn_reg_open_w open_w;
    pfn_reg_create_w create_w;
    pfn_reg_set_w set_w;
    pfn_reg_query_w query_w;
    pfn_reg_del_val_w del_val_w;
    pfn_reg_del_key_w del_key_w;
    pfn_reg_del_tree_w del_tree_w;
    pfn_reg_close close_key;

    saved_policy_slot_t hklm_policy;
    saved_policy_slot_t hkcu_policy;
    BOOL hkcu_libs_existed;
    BOOL hklm_libs_existed;

    WCHAR hkcu_alpha_subkey[320];
    WCHAR hkcu_198_subkey[320];
    WCHAR hkcu_199_subkey[320];
    WCHAR hklm_only_subkey[320];
    BOOL restored;
} reg_guard_t;

static reg_guard_t g_reg;

static BOOL key_exists(HKEY root, LPCWSTR subkey) {
    HKEY h = NULL;
    if (g_reg.open_w(root, subkey, 0, KEY_QUERY_VALUE, &h) == ERROR_SUCCESS) {
        g_reg.close_key(h);
        return TRUE;
    }
    return FALSE;
}

static BOOL capture_and_clear_policy(HKEY root, saved_policy_slot_t *slot) {
    memset(slot, 0, sizeof(*slot));
    slot->root = root;

    HKEY h = NULL;
    if (g_reg.open_w(root, k_policy_subkey, 0, KEY_ALL_ACCESS, &h) != ERROR_SUCCESS) {
        return TRUE;
    }
    slot->key_existed = TRUE;

    DWORD ty = 0;
    DWORD len = 0;
    if (g_reg.query_w(h, k_policy_value, NULL, &ty, NULL, &len) == ERROR_SUCCESS) {
        BYTE *buf = NULL;
        if (len > 0) {
            buf = (BYTE *)malloc(len);
            if (!buf) {
                g_reg.close_key(h);
                return FALSE;
            }
        }
        if (g_reg.query_w(h, k_policy_value, NULL, &ty, buf, &len) == ERROR_SUCCESS) {
            slot->val_existed = TRUE;
            slot->val_type = ty;
            slot->val_data = buf;
            slot->val_len = len;
        } else {
            free(buf);
        }
        g_reg.del_val_w(h, k_policy_value);
    }

    g_reg.close_key(h);
    return TRUE;
}

static BOOL set_policy_raw(HKEY root, DWORD ty, const BYTE *data, DWORD len) {
    HKEY h = NULL;
    if (g_reg.create_w(
            root, k_policy_subkey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h, NULL) != ERROR_SUCCESS) {
        return FALSE;
    }
    LONG rc = g_reg.set_w(h, k_policy_value, 0, ty, data, len);
    LONG close_rc = g_reg.close_key(h);
    return rc == ERROR_SUCCESS && close_rc == ERROR_SUCCESS;
}

static BOOL set_policy_sz(HKEY root, LPCWSTR value) {
    DWORD bytes = (DWORD)((wcslen(value) + 1u) * sizeof(WCHAR));
    return set_policy_raw(root, REG_SZ, (const BYTE *)value, bytes);
}

static BOOL set_policy_dword(HKEY root, DWORD value) {
    return set_policy_raw(root, REG_DWORD, (const BYTE *)&value, sizeof(value));
}

static void clear_policy_value(HKEY root) {
    HKEY h = NULL;
    if (g_reg.open_w(root, k_policy_subkey, 0, KEY_SET_VALUE, &h) == ERROR_SUCCESS) {
        g_reg.del_val_w(h, k_policy_value);
        g_reg.close_key(h);
    }
}

static void restore_policy_slot(saved_policy_slot_t *slot) {
    if (slot->val_existed) {
        (void)set_policy_raw(slot->root, slot->val_type, slot->val_data, slot->val_len);
    } else {
        clear_policy_value(slot->root);
        if (!slot->key_existed) {
            g_reg.del_key_w(slot->root, k_policy_subkey);
        }
    }
    free(slot->val_data);
    slot->val_data = NULL;
    slot->val_len = 0;
}

static void restore_registry_state(void) {
    if (g_reg.restored) {
        return;
    }
    g_reg.restored = TRUE;

    if (g_reg.hkcu_alpha_subkey[0]) {
        g_reg.del_tree_w(HKEY_CURRENT_USER, g_reg.hkcu_alpha_subkey);
    }
    if (g_reg.hkcu_198_subkey[0]) {
        g_reg.del_tree_w(HKEY_CURRENT_USER, g_reg.hkcu_198_subkey);
    }
    if (g_reg.hkcu_199_subkey[0]) {
        g_reg.del_tree_w(HKEY_CURRENT_USER, g_reg.hkcu_199_subkey);
    }
    if (g_reg.hklm_only_subkey[0]) {
        g_reg.del_tree_w(HKEY_LOCAL_MACHINE, g_reg.hklm_only_subkey);
    }
    if (!g_reg.hkcu_libs_existed) {
        g_reg.del_key_w(HKEY_CURRENT_USER, k_libraries_prefix);
    }
    if (!g_reg.hklm_libs_existed) {
        g_reg.del_key_w(HKEY_LOCAL_MACHINE, k_libraries_prefix);
    }

    restore_policy_slot(&g_reg.hklm_policy);
    restore_policy_slot(&g_reg.hkcu_policy);
}

static BOOL create_key_and_close(HKEY root, LPCWSTR subkey) {
    HKEY h = NULL;
    if (g_reg.create_w(root, subkey, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &h, NULL) != ERROR_SUCCESS) {
        return FALSE;
    }
    return g_reg.close_key(h) == ERROR_SUCCESS;
}

#define RCHECK(expr) do { \
    if (!(expr)) { \
        DWORD saved_err_ = GetLastError(); \
        restore_registry_state(); \
        SetLastError(saved_err_); \
        CHECK(0 && #expr); \
    } \
} while (0)

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE ws = LoadLibraryW(L"windows.storage.dll");
    HMODULE advapi = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 && ws && advapi);
    CHECK(is_port_builtin(k32) && is_port_builtin(ws));

    pfn_is_library_policy_enabled p_policy_enabled =
        (pfn_is_library_policy_enabled)(void *)GetProcAddress(ws, "IsLibraryPolicyEnabled");
    pfn_is_library_created_by_policy p_created_by_policy =
        (pfn_is_library_created_by_policy)(void *)GetProcAddress(ws, "IsLibraryCreatedByPolicy");
    CHECK(p_policy_enabled && p_created_by_policy);

    g_reg.open_w = (pfn_reg_open_w)(void *)GetProcAddress(advapi, "RegOpenKeyExW");
    g_reg.create_w = (pfn_reg_create_w)(void *)GetProcAddress(advapi, "RegCreateKeyExW");
    g_reg.set_w = (pfn_reg_set_w)(void *)GetProcAddress(advapi, "RegSetValueExW");
    g_reg.query_w = (pfn_reg_query_w)(void *)GetProcAddress(advapi, "RegQueryValueExW");
    g_reg.del_val_w = (pfn_reg_del_val_w)(void *)GetProcAddress(advapi, "RegDeleteValueW");
    g_reg.del_key_w = (pfn_reg_del_key_w)(void *)GetProcAddress(advapi, "RegDeleteKeyW");
    g_reg.del_tree_w = (pfn_reg_del_tree_w)(void *)GetProcAddress(advapi, "RegDeleteTreeW");
    g_reg.close_key = (pfn_reg_close)(void *)GetProcAddress(advapi, "RegCloseKey");
    CHECK(g_reg.open_w && g_reg.create_w && g_reg.set_w && g_reg.query_w);
    CHECK(g_reg.del_val_w && g_reg.del_key_w && g_reg.del_tree_w && g_reg.close_key);

    // Capture and isolate guest registry state before any writes.
    g_reg.hkcu_libs_existed = key_exists(HKEY_CURRENT_USER, k_libraries_prefix);
    g_reg.hklm_libs_existed = key_exists(HKEY_LOCAL_MACHINE, k_libraries_prefix);
    CHECK(capture_and_clear_policy(HKEY_LOCAL_MACHINE, &g_reg.hklm_policy));
    RCHECK(capture_and_clear_policy(HKEY_CURRENT_USER, &g_reg.hkcu_policy));

    DWORD pid = GetCurrentProcessId();
    WCHAR alpha_name[96];
    WCHAR alpha_upper[96];
    WCHAR missing_name[96];
    WCHAR hklm_only_name[96];
    swprintf(alpha_name, 96, L"lib58_%lu_alpha.library-ms", (unsigned long)pid);
    swprintf(alpha_upper, 96, L"LIB58_%lu_ALPHA.LIBRARY-MS", (unsigned long)pid);
    swprintf(missing_name, 96, L"lib58_%lu_missing.library-ms", (unsigned long)pid);
    swprintf(hklm_only_name, 96, L"lib58_%lu_hklm.library-ms", (unsigned long)pid);

    WCHAR exact_198[MAX_LIBRARY_NAME_CCH + 1u];
    WCHAR over_199[MAX_LIBRARY_NAME_CCH + 2u];
    swprintf(exact_198, MAX_LIBRARY_NAME_CCH + 1u, L"lib58_%lu_", (unsigned long)pid);
    size_t prefix_len = wcslen(exact_198);
    RCHECK(prefix_len < MAX_LIBRARY_NAME_CCH);
    for (size_t i = prefix_len; i < MAX_LIBRARY_NAME_CCH; ++i) {
        exact_198[i] = L'x';
    }
    exact_198[MAX_LIBRARY_NAME_CCH] = L'\0';
    memcpy(over_199, exact_198, MAX_LIBRARY_NAME_CCH * sizeof(WCHAR));
    over_199[MAX_LIBRARY_NAME_CCH] = L'y';
    over_199[MAX_LIBRARY_NAME_CCH + 1u] = L'\0';

    swprintf(g_reg.hkcu_alpha_subkey, 320, L"%ls\\%ls", k_libraries_prefix, alpha_name);
    swprintf(g_reg.hkcu_198_subkey, 320, L"%ls\\%ls", k_libraries_prefix, exact_198);
    swprintf(g_reg.hkcu_199_subkey, 320, L"%ls\\%ls", k_libraries_prefix, over_199);
    swprintf(g_reg.hklm_only_subkey, 320, L"%ls\\%ls", k_libraries_prefix, hklm_only_name);

    // 1. IsLibraryPolicyEnabled: absent, HKCU, 259-char cap, 260-char overflow, DWORD, HKLM precedence.
    RCHECK(p_policy_enabled() == FALSE);

    RCHECK(set_policy_sz(HKEY_CURRENT_USER, L"C:\\PolicyLibraries"));
    RCHECK(p_policy_enabled() == TRUE);

    // Exact 259 WCHARs + NUL = 520 bytes (0x208) -> succeeds -> TRUE.
    WCHAR max_policy_val[260];
    for (size_t i = 0; i < 259u; ++i) {
        max_policy_val[i] = L'A';
    }
    max_policy_val[259] = L'\0';
    RCHECK(set_policy_sz(HKEY_CURRENT_USER, max_policy_val));
    RCHECK(p_policy_enabled() == TRUE);

    // 260 WCHARs + NUL = 522 bytes (> 0x208) -> ERROR_MORE_DATA -> FALSE.
    WCHAR over_policy_val[261];
    for (size_t i = 0; i < 260u; ++i) {
        over_policy_val[i] = L'B';
    }
    over_policy_val[260] = L'\0';
    RCHECK(set_policy_sz(HKEY_CURRENT_USER, over_policy_val));
    RCHECK(p_policy_enabled() == FALSE);

    // Wrong registry value type (REG_DWORD) -> FALSE.
    RCHECK(set_policy_dword(HKEY_CURRENT_USER, 1u));
    RCHECK(p_policy_enabled() == FALSE);

    // HKLM alone -> TRUE.
    clear_policy_value(HKEY_CURRENT_USER);
    RCHECK(set_policy_sz(HKEY_LOCAL_MACHINE, L"D:\\OrgLibraries"));
    RCHECK(p_policy_enabled() == TRUE);

    // Malformed HKLM value blocks HKCU fallback -> FALSE.
    RCHECK(set_policy_sz(HKEY_CURRENT_USER, L"C:\\FallbackLibraries"));
    RCHECK(set_policy_dword(HKEY_LOCAL_MACHINE, 1u));
    RCHECK(p_policy_enabled() == FALSE);

    // Removing HKLM value re-exposes HKCU policy -> TRUE.
    clear_policy_value(HKEY_LOCAL_MACHINE);
    RCHECK(p_policy_enabled() == TRUE);

    clear_policy_value(HKEY_CURRENT_USER);
    RCHECK(p_policy_enabled() == FALSE);

    // Set up guard-page buffer for boundary checks.
    const SIZE_T k_stride = 0x4000u;
    BYTE *region = (BYTE *)VirtualAlloc(
        NULL, k_stride * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    RCHECK(region != NULL);
    DWORD old_prot = 0;
    BYTE *guard = region + k_stride;
    RCHECK(VirtualProtect(guard, k_stride, PAGE_NOACCESS, &old_prot));

    // 2. IsLibraryCreatedByPolicy gated FALSE when policy is disabled.
    RCHECK(create_key_and_close(HKEY_CURRENT_USER, g_reg.hkcu_alpha_subkey));
    RCHECK(create_key_and_close(HKEY_CURRENT_USER, g_reg.hkcu_198_subkey));
    RCHECK(create_key_and_close(HKEY_CURRENT_USER, g_reg.hkcu_199_subkey));
    RCHECK(create_key_and_close(HKEY_LOCAL_MACHINE, g_reg.hklm_only_subkey));

    RCHECK(p_created_by_policy(alpha_name) == FALSE);
    RCHECK(p_created_by_policy(NULL) == FALSE);
    RCHECK(p_created_by_policy(L"") == FALSE);
    RCHECK(p_created_by_policy((LPCWSTR)(const void *)guard) == FALSE);

    // 3. IsLibraryCreatedByPolicy with policy enabled.
    RCHECK(set_policy_sz(HKEY_CURRENT_USER, L"C:\\PolicyLibraries"));
    RCHECK(p_policy_enabled() == TRUE);

    // Null and empty strings rejected even when parent Libraries key exists.
    RCHECK(p_created_by_policy(NULL) == FALSE);
    RCHECK(p_created_by_policy(L"") == FALSE);

    // Missing vs present vs case-insensitive match in HKCU.
    RCHECK(p_created_by_policy(missing_name) == FALSE);
    RCHECK(p_created_by_policy(alpha_name) == TRUE);
    RCHECK(p_created_by_policy(alpha_upper) == TRUE);

    // Unaligned LPCWSTR input.
    size_t alpha_bytes = (wcslen(alpha_name) + 1u) * sizeof(WCHAR);
    BYTE unaligned_buf[256];
    RCHECK(alpha_bytes + 2u <= sizeof(unaligned_buf));
    memset(unaligned_buf, 0x5A, sizeof(unaligned_buf));
    memcpy(unaligned_buf + 1u, alpha_name, alpha_bytes);
    RCHECK(p_created_by_policy((LPCWSTR)(const void *)(unaligned_buf + 1u)) == TRUE);
    RCHECK(unaligned_buf[0] == 0x5A && unaligned_buf[1u + alpha_bytes] == 0x5A);

    // HKLM-only library key is never consulted (HKCU only).
    RCHECK(p_created_by_policy(hklm_only_name) == FALSE);

    // Exact 198-WCHAR name fits WCHAR[260] (60 + 1 + 198 + 1 == 260); 199-WCHAR overflows.
    RCHECK(p_created_by_policy(exact_198) == TRUE);
    RCHECK(p_created_by_policy(over_199) == FALSE);

    // Guard-page boundary checks: direct guard and unterminated straddle return FALSE;
    // NUL-terminated string flush with guard boundary succeeds.
    RCHECK(p_created_by_policy((LPCWSTR)(const void *)guard) == FALSE);
    memcpy(guard - 8u, alpha_name, 8u);
    RCHECK(p_created_by_policy((LPCWSTR)(const void *)(guard - 8u)) == FALSE);
    memcpy(guard - alpha_bytes, alpha_name, alpha_bytes);
    RCHECK(p_created_by_policy((LPCWSTR)(const void *)(guard - alpha_bytes)) == TRUE);

    // Live registry toggle: deleting HKCU library key flips result immediately.
    RCHECK(g_reg.del_tree_w(HKEY_CURRENT_USER, g_reg.hkcu_alpha_subkey) == ERROR_SUCCESS);
    RCHECK(p_created_by_policy(alpha_name) == FALSE);

    // Recreate key, then disable policy: gate returns FALSE.
    RCHECK(create_key_and_close(HKEY_CURRENT_USER, g_reg.hkcu_alpha_subkey));
    RCHECK(p_created_by_policy(alpha_name) == TRUE);
    clear_policy_value(HKEY_CURRENT_USER);
    RCHECK(p_created_by_policy(alpha_name) == FALSE);

    // 4. Restore guest registry state and verify cleanup.
    restore_registry_state();
    CHECK(!key_exists(HKEY_CURRENT_USER, g_reg.hkcu_alpha_subkey));
    CHECK(!key_exists(HKEY_CURRENT_USER, g_reg.hkcu_198_subkey));
    CHECK(!key_exists(HKEY_CURRENT_USER, g_reg.hkcu_199_subkey));
    CHECK(!key_exists(HKEY_LOCAL_MACHINE, g_reg.hklm_only_subkey));

    CHECK(VirtualFree(region, 0, MEM_RELEASE));
    CHECK(FreeLibrary(advapi));
    CHECK(FreeLibrary(ws));

    puts("PASS zero_lib58");
    return 0;
}
