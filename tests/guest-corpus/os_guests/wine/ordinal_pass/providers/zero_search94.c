// Dynamic Win64 guest test for verified historical XP SP3 / Server 2003 SP2
// shdocvw.dll ordinal-only exports backed by shdocvw/search94.rs:
//   #191 SHIsRegisteredClient
//   #213 UseCustomInternetSearch
//   #214 GetSearchAssistantUrlW
//   #215 GetSearchAssistantUrlA
//   #216 GetDefaultInternetSearchUrlW
//   #217 GetDefaultInternetSearchUrlA
//   #224 IsResetWebSettingsRequired
//   #227 SHUseClassicToolbarGlyphs
#undef _WIN32_WINNT
#include "check.h"

typedef BOOL    (WINAPI *sh_is_reg_client_fn)(LPCWSTR);
typedef int32_t (WINAPI *use_custom_search_i32_fn)(void);
typedef int16_t (WINAPI *use_custom_search_vb_fn)(void);
typedef BOOL    (WINAPI *get_sa_url_w_fn)(LPWSTR, int, BOOL, BOOL);
typedef BOOL    (WINAPI *get_sa_url_a_fn)(LPSTR, int, BOOL, BOOL);
typedef BOOL    (WINAPI *get_def_url_w_fn)(LPWSTR, int, BOOL);
typedef BOOL    (WINAPI *get_def_url_a_fn)(LPSTR, int, BOOL);
typedef BOOL    (WINAPI *is_reset_web_fn)(void);
typedef BOOL    (WINAPI *use_classic_glyphs_fn)(void);

typedef DWORD   (WINAPI *sh_get_color_res_fn)(void);
typedef DWORD   (WINAPI *get_ui_version_fn)(void);

typedef LONG (WINAPI *reg_create_key_ex_w_fn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG (WINAPI *reg_open_key_ex_w_fn)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG (WINAPI *reg_set_value_ex_w_fn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *reg_delete_value_w_fn)(HKEY, LPCWSTR);
typedef LONG (WINAPI *reg_delete_key_w_fn)(HKEY, LPCWSTR);
typedef LONG (WINAPI *reg_close_key_fn)(HKEY);

static reg_create_key_ex_w_fn p_reg_create_key_ex_w = NULL;
static reg_open_key_ex_w_fn   p_reg_open_key_ex_w   = NULL;
static reg_set_value_ex_w_fn  p_reg_set_value_ex_w  = NULL;
static reg_delete_value_w_fn  p_reg_delete_value_w  = NULL;
static reg_delete_key_w_fn    p_reg_delete_key_w    = NULL;
static reg_close_key_fn       p_reg_close_key       = NULL;

#define SLOT(type, var, ord, hidden) \
    type var = (type)(void *)GetProcAddress(shdocvw, MAKEINTRESOURCEA(ord)); \
    CHECK(var != NULL); \
    CHECK(GetProcAddress(shdocvw, hidden) == NULL); \
    CHECK(GetProcAddress(shdocvw, "#" #ord) == NULL)

static BOOL set_reg_sz(HKEY root, LPCWSTR subkey, LPCWSTR name, LPCWSTR value) {
    HKEY hkey = NULL;
    LONG rc = p_reg_create_key_ex_w(root, subkey, 0, NULL, 0, KEY_WRITE, NULL, &hkey, NULL);
    if (rc != ERROR_SUCCESS || !hkey) return FALSE;
    DWORD cb = (DWORD)((wcslen(value) + 1) * sizeof(WCHAR));
    rc = p_reg_set_value_ex_w(hkey, name, 0, REG_SZ, (const BYTE *)value, cb);
    p_reg_close_key(hkey);
    return rc == ERROR_SUCCESS;
}

static BOOL set_reg_dw(HKEY root, LPCWSTR subkey, LPCWSTR name, DWORD value) {
    HKEY hkey = NULL;
    LONG rc = p_reg_create_key_ex_w(root, subkey, 0, NULL, 0, KEY_WRITE, NULL, &hkey, NULL);
    if (rc != ERROR_SUCCESS || !hkey) return FALSE;
    rc = p_reg_set_value_ex_w(hkey, name, 0, REG_DWORD, (const BYTE *)&value, sizeof(value));
    p_reg_close_key(hkey);
    return rc == ERROR_SUCCESS;
}

static void del_reg_val(HKEY root, LPCWSTR subkey, LPCWSTR name) {
    HKEY hkey = NULL;
    if (p_reg_open_key_ex_w(root, subkey, 0, KEY_WRITE, &hkey) == ERROR_SUCCESS && hkey) {
        p_reg_delete_value_w(hkey, name);
        p_reg_close_key(hkey);
    }
}

static BOOL write_guest_file(LPCWSTR path, const char *text) {
    HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD len = (DWORD)strlen(text);
    DWORD written = 0;
    BOOL ok = WriteFile(h, text, len, &written, NULL) && written == len;
    CloseHandle(h);
    return ok;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE advapi32 = LoadLibraryW(L"advapi32.dll");
    HMODULE shlwapi = LoadLibraryW(L"shlwapi.dll");
    HMODULE shdocvw = LoadLibraryW(L"shdocvw.dll");
    CHECK(k32 && advapi32 && shlwapi && shdocvw);
    CHECK(is_port_builtin(k32) && is_port_builtin(advapi32));
    CHECK(is_port_builtin(shlwapi) && is_port_builtin(shdocvw));

    p_reg_create_key_ex_w = (reg_create_key_ex_w_fn)(void *)GetProcAddress(advapi32, "RegCreateKeyExW");
    p_reg_open_key_ex_w   = (reg_open_key_ex_w_fn)(void *)GetProcAddress(advapi32, "RegOpenKeyExW");
    p_reg_set_value_ex_w  = (reg_set_value_ex_w_fn)(void *)GetProcAddress(advapi32, "RegSetValueExW");
    p_reg_delete_value_w  = (reg_delete_value_w_fn)(void *)GetProcAddress(advapi32, "RegDeleteValueW");
    p_reg_delete_key_w    = (reg_delete_key_w_fn)(void *)GetProcAddress(advapi32, "RegDeleteKeyW");
    p_reg_close_key       = (reg_close_key_fn)(void *)GetProcAddress(advapi32, "RegCloseKey");
    CHECK(p_reg_create_key_ex_w && p_reg_open_key_ex_w && p_reg_set_value_ex_w);
    CHECK(p_reg_delete_value_w && p_reg_delete_key_w && p_reg_close_key);

    sh_get_color_res_fn p_color_res =
        (sh_get_color_res_fn)(void *)GetProcAddress(shlwapi, MAKEINTRESOURCEA(193));
    get_ui_version_fn p_ui_ver =
        (get_ui_version_fn)(void *)GetProcAddress(shlwapi, MAKEINTRESOURCEA(542));
    CHECK(p_color_res && p_ui_ver);

    // Verify ordinal-only (-noname) visibility for all 8 shdocvw exports.
    SLOT(sh_is_reg_client_fn,      p_is_reg_client, 191, "SHIsRegisteredClient");
    SLOT(use_custom_search_i32_fn, p_use_custom_i32, 213, "UseCustomInternetSearch");
    SLOT(get_sa_url_w_fn,          p_get_sa_w,      214, "GetSearchAssistantUrlW");
    SLOT(get_sa_url_a_fn,          p_get_sa_a,      215, "GetSearchAssistantUrlA");
    SLOT(get_def_url_w_fn,         p_get_def_w,     216, "GetDefaultInternetSearchUrlW");
    SLOT(get_def_url_a_fn,         p_get_def_a,     217, "GetDefaultInternetSearchUrlA");
    SLOT(is_reset_web_fn,          p_is_reset_web,  224, "IsResetWebSettingsRequired");
    SLOT(use_classic_glyphs_fn,    p_classic_glyph, 227, "SHUseClassicToolbarGlyphs");
    use_custom_search_vb_fn p_use_custom_vb = (use_custom_search_vb_fn)(void *)p_use_custom_i32;

    static const WCHAR k_ie_main[]   = L"Software\\Microsoft\\Internet Explorer\\Main";
    static const WCHAR k_ie_search[] = L"Software\\Microsoft\\Internet Explorer\\Search";
    static const WCHAR k_client[]    = L"Search94GuestMail";
    static const WCHAR k_client_key[] = L"Software\\Clients\\Search94GuestMail";

    // -----------------------------------------------------------------------
    // 1. #191 SHIsRegisteredClient
    // -----------------------------------------------------------------------
    CHECK(p_is_reg_client(NULL) == FALSE);
    CHECK(p_is_reg_client((LPCWSTR)(uintptr_t)0x1234) == FALSE);

    p_reg_delete_key_w(HKEY_LOCAL_MACHINE, k_client_key);
    p_reg_delete_key_w(HKEY_CURRENT_USER, k_client_key);
    CHECK(p_is_reg_client(k_client) == FALSE);

    // HKCU alone must not satisfy HKLM-only check.
    CHECK(set_reg_sz(HKEY_CURRENT_USER, k_client_key, NULL, L"UserClient"));
    CHECK(p_is_reg_client(k_client) == FALSE);
    p_reg_delete_key_w(HKEY_CURRENT_USER, k_client_key);

    // HKLM key with empty default value (cb == 2) -> FALSE.
    CHECK(set_reg_sz(HKEY_LOCAL_MACHINE, k_client_key, NULL, L""));
    CHECK(p_is_reg_client(k_client) == FALSE);

    // HKLM key with non-empty default value (cb > 2) -> TRUE, including odd-aligned input.
    CHECK(set_reg_sz(HKEY_LOCAL_MACHINE, k_client_key, NULL, L"GuestMailer"));
    CHECK(p_is_reg_client(k_client) == TRUE);

    BYTE unaligned_client[64];
    size_t client_bytes = (wcslen(k_client) + 1) * sizeof(WCHAR);
    memset(unaligned_client, 0x5A, sizeof(unaligned_client));
    memcpy(unaligned_client + 1, k_client, client_bytes);
    CHECK(p_is_reg_client((LPCWSTR)(const void *)(unaligned_client + 1)) == TRUE);
    CHECK(unaligned_client[0] == 0x5A && unaligned_client[1 + client_bytes] == 0x5A);

    p_reg_delete_key_w(HKEY_LOCAL_MACHINE, k_client_key);
    CHECK(p_is_reg_client(k_client) == FALSE);

    // -----------------------------------------------------------------------
    // 2. #213 UseCustomInternetSearch
    // -----------------------------------------------------------------------
    del_reg_val(HKEY_CURRENT_USER, k_ie_main, L"Use Custom Search URL");
    del_reg_val(HKEY_LOCAL_MACHINE, k_ie_main, L"Use Custom Search URL");
    CHECK(p_use_custom_i32() == 0);
    CHECK(p_use_custom_vb() == 0);

    // HKLM alone must remain 0.
    CHECK(set_reg_dw(HKEY_LOCAL_MACHINE, k_ie_main, L"Use Custom Search URL", 1u));
    CHECK(p_use_custom_i32() == 0);
    del_reg_val(HKEY_LOCAL_MACHINE, k_ie_main, L"Use Custom Search URL");

    // HKCU DWORD 0 -> 0; nonzero -> -1 (VARIANT_TRUE in ax and -1 in eax).
    CHECK(set_reg_dw(HKEY_CURRENT_USER, k_ie_main, L"Use Custom Search URL", 0u));
    CHECK(p_use_custom_i32() == 0);
    CHECK(set_reg_dw(HKEY_CURRENT_USER, k_ie_main, L"Use Custom Search URL", 1u));
    CHECK(p_use_custom_i32() == -1);
    CHECK(p_use_custom_vb() == (int16_t)-1);

    // Value exceeding 4 bytes (ERROR_MORE_DATA) -> 0.
    CHECK(set_reg_sz(HKEY_CURRENT_USER, k_ie_main, L"Use Custom Search URL", L"toolong"));
    CHECK(p_use_custom_i32() == 0);
    del_reg_val(HKEY_CURRENT_USER, k_ie_main, L"Use Custom Search URL");

    // -----------------------------------------------------------------------
    // 3. #214/#215 GetSearchAssistantUrlW/A & #216/#217 GetDefaultInternetSearchUrlW/A
    // -----------------------------------------------------------------------
    del_reg_val(HKEY_CURRENT_USER, k_ie_main, L"Search Bar");
    del_reg_val(HKEY_LOCAL_MACHINE, k_ie_search, L"SearchAssistant");
    del_reg_val(HKEY_LOCAL_MACHINE, k_ie_search, L"CustomizeSearch");

    WCHAR wbuf[256];
    char  abuf[256];
    wbuf[0] = 0x5555;
    abuf[0] = 0x55;

    // Invalid parameters fail safely.
    CHECK(p_get_sa_w(NULL, 128, FALSE, FALSE) == FALSE);
    CHECK(p_get_sa_w(wbuf, 0, FALSE, FALSE) == FALSE);
    CHECK(p_get_sa_w(wbuf, -1, FALSE, FALSE) == FALSE);
    CHECK(p_get_sa_w((LPWSTR)(uintptr_t)0x1234, 32, FALSE, FALSE) == FALSE);
    CHECK(p_get_sa_a(NULL, 128, FALSE, FALSE) == FALSE);
    CHECK(p_get_sa_a(abuf, 0, FALSE, FALSE) == FALSE);
    CHECK(p_get_sa_a((LPSTR)(uintptr_t)0x1234, 32, FALSE, FALSE) == FALSE);
    CHECK(p_get_def_w(NULL, 128, FALSE) == FALSE);
    CHECK(p_get_def_w(wbuf, 0, FALSE) == FALSE);
    CHECK(p_get_def_w((LPWSTR)(uintptr_t)0x1234, 32, FALSE) == FALSE);
    CHECK(p_get_def_a(NULL, 128, FALSE) == FALSE);
    CHECK(p_get_def_a(abuf, 0, FALSE) == FALSE);
    CHECK(p_get_def_a((LPSTR)(uintptr_t)0x1234, 32, FALSE) == FALSE);

    // Absent registry entries return FALSE and empty buffers (no fabricated defaults).
    wbuf[0] = 0x5555;
    CHECK(p_get_sa_w(wbuf, 256, FALSE, FALSE) == FALSE && wbuf[0] == 0);
    abuf[0] = 0x55;
    CHECK(p_get_sa_a(abuf, 256, FALSE, FALSE) == FALSE && abuf[0] == 0);
    wbuf[0] = 0x5555;
    CHECK(p_get_def_w(wbuf, 256, TRUE) == FALSE && wbuf[0] == 0);
    abuf[0] = 0x55;
    CHECK(p_get_def_a(abuf, 256, TRUE) == FALSE && abuf[0] == 0);

    // Populate SearchAssistant and CustomizeSearch in HKLM.
    CHECK(set_reg_sz(HKEY_LOCAL_MACHINE, k_ie_search, L"SearchAssistant",
                     L"https://sa.example.invalid/?os={SUB_OS}"));
    CHECK(set_reg_sz(HKEY_LOCAL_MACHINE, k_ie_search, L"CustomizeSearch",
                     L"https://cs.example.invalid/?os={SUB_OS}"));

    // Raw vs substituted wide queries.
    CHECK(p_get_sa_w(wbuf, 256, FALSE, FALSE) == TRUE);
    CHECK(wcscmp(wbuf, L"https://sa.example.invalid/?os={SUB_OS}") == 0);
    CHECK(p_get_sa_w(wbuf, 256, TRUE, FALSE) == TRUE);
    CHECK(wcscmp(wbuf, L"https://sa.example.invalid/?os=N6") == 0);
    CHECK(p_get_sa_w(wbuf, 256, FALSE, TRUE) == TRUE);
    CHECK(wcscmp(wbuf, L"https://cs.example.invalid/?os={SUB_OS}") == 0);
    CHECK(p_get_sa_w(wbuf, 256, TRUE, TRUE) == TRUE);
    CHECK(wcscmp(wbuf, L"https://cs.example.invalid/?os=N6") == 0);

    // Undersized raw wide buffer fails cleanly and writes NUL at [0].
    wbuf[0] = 0x5555;
    CHECK(p_get_sa_w(wbuf, 8, FALSE, FALSE) == FALSE && wbuf[0] == 0);

    // ANSI #215 full and truncated outputs.
    CHECK(p_get_sa_a(abuf, 256, FALSE, FALSE) == TRUE);
    CHECK(strcmp(abuf, "https://sa.example.invalid/?os={SUB_OS}") == 0);
    CHECK(p_get_sa_a(abuf, 256, TRUE, TRUE) == TRUE);
    CHECK(strcmp(abuf, "https://cs.example.invalid/?os=N6") == 0);
    CHECK(p_get_sa_a(abuf, 9, TRUE, TRUE) == TRUE);
    CHECK(strcmp(abuf, "https://") == 0);

    // Odd-byte unaligned LPWSTR / LPSTR outputs preserve guard bytes.
    BYTE raw_w[520];
    memset(raw_w, 0xA5, sizeof(raw_w));
    CHECK(p_get_sa_w((LPWSTR)(void *)(raw_w + 1), 256, TRUE, FALSE) == TRUE);
    CHECK(raw_w[0] == 0xA5 && raw_w[519] == 0xA5);
    memcpy(wbuf, raw_w + 1, sizeof(wbuf));
    CHECK(wcscmp(wbuf, L"https://sa.example.invalid/?os=N6") == 0);

    BYTE raw_a[260];
    memset(raw_a, 0xA5, sizeof(raw_a));
    CHECK(p_get_sa_a((LPSTR)(raw_a + 1), 256, TRUE, TRUE) == TRUE);
    CHECK(raw_a[0] == 0xA5 && raw_a[259] == 0xA5);
    CHECK(strcmp((const char *)(raw_a + 1), "https://cs.example.invalid/?os=N6") == 0);

    // #216/#217: Use Custom Search URL = 1 with absent Search Bar -> falls back to SearchAssistant.
    CHECK(set_reg_dw(HKEY_CURRENT_USER, k_ie_main, L"Use Custom Search URL", 1u));
    CHECK(p_get_def_w(wbuf, 256, TRUE) == TRUE);
    CHECK(wcscmp(wbuf, L"https://sa.example.invalid/?os=N6") == 0);
    CHECK(p_get_def_a(abuf, 256, FALSE) == TRUE);
    CHECK(strcmp(abuf, "https://sa.example.invalid/?os={SUB_OS}") == 0);

    // With Search Bar present and Use Custom Search URL = 1 -> returns Search Bar verbatim (no sub).
    CHECK(set_reg_sz(HKEY_CURRENT_USER, k_ie_main, L"Search Bar",
                     L"https://bar.example.invalid/?raw={SUB_OS}"));
    memset(raw_w, 0xA5, sizeof(raw_w));
    CHECK(p_get_def_w((LPWSTR)(void *)(raw_w + 1), 256, TRUE) == TRUE);
    CHECK(raw_w[0] == 0xA5 && raw_w[519] == 0xA5);
    memcpy(wbuf, raw_w + 1, sizeof(wbuf));
    CHECK(wcscmp(wbuf, L"https://bar.example.invalid/?raw={SUB_OS}") == 0);

    CHECK(p_get_def_a(abuf, 256, TRUE) == TRUE);
    CHECK(strcmp(abuf, "https://bar.example.invalid/?raw={SUB_OS}") == 0);

    // Use Custom Search URL = 0 -> ignores Search Bar and uses SearchAssistant.
    CHECK(set_reg_dw(HKEY_CURRENT_USER, k_ie_main, L"Use Custom Search URL", 0u));
    CHECK(p_get_def_w(wbuf, 256, TRUE) == TRUE);
    CHECK(wcscmp(wbuf, L"https://sa.example.invalid/?os=N6") == 0);

    del_reg_val(HKEY_CURRENT_USER, k_ie_main, L"Use Custom Search URL");
    del_reg_val(HKEY_CURRENT_USER, k_ie_main, L"Search Bar");
    del_reg_val(HKEY_LOCAL_MACHINE, k_ie_search, L"SearchAssistant");
    del_reg_val(HKEY_LOCAL_MACHINE, k_ie_search, L"CustomizeSearch");

    // -----------------------------------------------------------------------
    // 4. #224 IsResetWebSettingsRequired (private guest drive <WinDir>\inf\iereset.inf)
    // -----------------------------------------------------------------------
    WCHAR win_dir[MAX_PATH];
    WCHAR inf_dir[MAX_PATH];
    WCHAR inf_path[MAX_PATH];
    DWORD wlen = GetWindowsDirectoryW(win_dir, MAX_PATH);
    CHECK(wlen > 0 && wlen < MAX_PATH - 32);
    wcscpy(inf_dir, win_dir);
    wcscat(inf_dir, L"\\inf");
    wcscpy(inf_path, inf_dir);
    wcscat(inf_path, L"\\iereset.inf");

    DeleteFileW(inf_path);
    del_reg_val(HKEY_LOCAL_MACHINE, k_ie_main, L"Default_Page_URL");

    // Absent iereset.inf -> FALSE.
    CHECK(p_is_reset_web() == FALSE);

    CreateDirectoryW(win_dir, NULL);
    CreateDirectoryW(inf_dir, NULL);
    CHECK(write_guest_file(inf_path,
                           "[Strings]\r\nSTART_PAGE_URL=\"http://home.example.invalid/\"\r\n"));

    // Absent Default_Page_URL -> FALSE.
    CHECK(p_is_reset_web() == FALSE);

    // Matching Default_Page_URL -> FALSE.
    CHECK(set_reg_sz(HKEY_LOCAL_MACHINE, k_ie_main, L"Default_Page_URL",
                     L"http://home.example.invalid/"));
    CHECK(p_is_reset_web() == FALSE);

    // Clobbered Default_Page_URL -> TRUE.
    CHECK(set_reg_sz(HKEY_LOCAL_MACHINE, k_ie_main, L"Default_Page_URL",
                     L"http://clobbered.example.invalid/"));
    CHECK(p_is_reset_web() == TRUE);

    // Case-sensitive StrCmpW mismatch -> TRUE.
    CHECK(set_reg_sz(HKEY_LOCAL_MACHINE, k_ie_main, L"Default_Page_URL",
                     L"HTTP://home.example.invalid/"));
    CHECK(p_is_reset_web() == TRUE);

    // Restored Default_Page_URL -> FALSE.
    CHECK(set_reg_sz(HKEY_LOCAL_MACHINE, k_ie_main, L"Default_Page_URL",
                     L"http://home.example.invalid/"));
    CHECK(p_is_reset_web() == FALSE);

    // Empty START_PAGE_URL -> FALSE even when Default_Page_URL differs.
    CHECK(write_guest_file(inf_path, "[Strings]\r\nSTART_PAGE_URL=\r\n"));
    CHECK(set_reg_sz(HKEY_LOCAL_MACHINE, k_ie_main, L"Default_Page_URL",
                     L"http://other.example.invalid/"));
    CHECK(p_is_reset_web() == FALSE);

    del_reg_val(HKEY_LOCAL_MACHINE, k_ie_main, L"Default_Page_URL");
    CHECK(DeleteFileW(inf_path));

    // -----------------------------------------------------------------------
    // 5. #227 SHUseClassicToolbarGlyphs
    // -----------------------------------------------------------------------
    DWORD bpp = p_color_res();
    DWORD uiver = p_ui_ver();
    BOOL expected_classic = (bpp <= 8u || uiver <= 5u) ? TRUE : FALSE;
    CHECK(p_classic_glyph() == expected_classic);
    CHECK(bpp > 8u && uiver > 5u && p_classic_glyph() == FALSE);

    CHECK(FreeLibrary(shdocvw));
    CHECK(FreeLibrary(shlwapi));
    CHECK(FreeLibrary(advapi32));
    puts("PASS zero_search94");
    return 0;
}
