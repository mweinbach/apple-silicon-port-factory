// Isolated Win64 guest test for verified WinINet Nexus lookup exports:
//   void ForceNexusLookup(void)
//   BOOL ForceNexusLookupExW(DWORD flags, PWSTR regUrl, DWORD *regCch,
//                            PWSTR realm, DWORD *realmCch)
//
// Strictly guest-local: creates the Passport registry key with no overrides
// and commits a synthetic unexpired HTTPS URL cache entry for
// https://nexus.passport.com/rdr/pprdr.asp; zero prior external calls,
// credentials/account/auth work, or network activity.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define NORMAL_CACHE_ENTRY_VAL 0x00000001u

typedef void (WINAPI *fn_ForceNexusLookup)(void);
typedef BOOL (WINAPI *fn_ForceNexusLookupExW)(
    DWORD  flags,
    PWSTR  regUrl,
    DWORD *regCch,
    PWSTR  realm,
    DWORD *realmCch
);

typedef BOOL (WINAPI *fn_CreateUrlCacheEntryA)(LPCSTR, DWORD, LPCSTR, LPSTR, DWORD);
typedef BOOL (WINAPI *fn_CommitUrlCacheEntryA)(
    LPCSTR, LPCSTR, FILETIME, FILETIME, DWORD, LPBYTE, DWORD, LPCSTR, LPCSTR
);
typedef BOOL (WINAPI *fn_DeleteUrlCacheEntryA)(LPCSTR);

static const WCHAR kPassportKey[] =
    L"SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Internet Settings\\Passport";
static const char kNexusUrl[] = "https://nexus.passport.com/rdr/pprdr.asp";
static const char kNexusHeaders[] =
    "HTTP/1.1 200 OK\r\n"
    "PassportURLs: DALogin=login.example.invalid/path,"
    "DARealm=realm.example.invalid,"
    "DAReg=https://reg.example.invalid/path\r\n"
    "Content-Length: 1\r\n"
    "\r\n";
static const char kNexusBody[1] = { 'x' };

static const WCHAR kExpectedLoginUrl[] = L"https://login.example.invalid/path";
static const WCHAR kExpectedRealm[]    = L"realm.example.invalid";
static const WCHAR kExpectedRegUrl[]   = L"https://reg.example.invalid/path";

static void fill_wchars(WCHAR *buf, size_t count, WCHAR val) {
    for (size_t i = 0; i < count; ++i) {
        buf[i] = val;
    }
}

static int commit_nexus_cache(
    fn_CreateUrlCacheEntryA pCreateCacheA,
    fn_CommitUrlCacheEntryA pCommitCacheA
) {
    char local_path[MAX_PATH];
    memset(local_path, 0, sizeof(local_path));
    if (!pCreateCacheA(kNexusUrl, (DWORD)sizeof(kNexusBody), NULL, local_path, 0u)) {
        return 0;
    }

    HANDLE h = CreateFileA(
        local_path,
        GENERIC_WRITE,
        0,
        NULL,
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
        NULL
    );
    if (h == INVALID_HANDLE_VALUE) {
        return 0;
    }
    DWORD written = 0;
    BOOL wrote = WriteFile(h, kNexusBody, (DWORD)sizeof(kNexusBody), &written, NULL);
    CloseHandle(h);
    if (!wrote || written != (DWORD)sizeof(kNexusBody)) {
        return 0;
    }

    FILETIME now_ft = { 0, 0 };
    GetSystemTimeAsFileTime(&now_ft);
    ULARGE_INTEGER ui;
    ui.LowPart = now_ft.dwLowDateTime;
    ui.HighPart = now_ft.dwHighDateTime;
    ui.QuadPart += 3600ULL * 10000000ULL;
    FILETIME exp_ft;
    exp_ft.dwLowDateTime = ui.LowPart;
    exp_ft.dwHighDateTime = ui.HighPart;

    char hdr_buf[sizeof(kNexusHeaders)];
    memcpy(hdr_buf, kNexusHeaders, sizeof(kNexusHeaders));
    DWORD hdr_len = (DWORD)(sizeof(kNexusHeaders) - 1u);

    return pCommitCacheA(
        kNexusUrl,
        local_path,
        exp_ft,
        now_ft,
        NORMAL_CACHE_ENTRY_VAL,
        (LPBYTE)hdr_buf,
        hdr_len,
        NULL,
        NULL
    ) != FALSE;
}

static int clear_passport_outputs(HKEY hkey) {
    LONG rc = RegDeleteValueW(hkey, L"LoginServerUrl");
    if (rc != ERROR_SUCCESS && rc != ERROR_FILE_NOT_FOUND) {
        return 0;
    }
    rc = RegDeleteValueW(hkey, L"LoginServerRealm");
    if (rc != ERROR_SUCCESS && rc != ERROR_FILE_NOT_FOUND) {
        return 0;
    }
    rc = RegDeleteValueW(hkey, L"RegistrationUrl");
    return rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND;
}

static int check_reg_sz(HKEY hkey, LPCWSTR name, LPCWSTR expected) {
    WCHAR buf[128];
    fill_wchars(buf, 128u, 0x5A5Au);
    DWORD type = 0;
    DWORD cb = (DWORD)sizeof(buf);
    LONG rc = RegQueryValueExW(hkey, name, NULL, &type, (LPBYTE)buf, &cb);
    if (rc != ERROR_SUCCESS || type != REG_SZ) {
        return 0;
    }
    size_t expected_len = wcslen(expected);
    DWORD expected_cb = (DWORD)((expected_len + 1u) * sizeof(WCHAR));
    if (cb != expected_cb || buf[expected_len] != L'\0') {
        return 0;
    }
    return wcscmp(buf, expected) == 0;
}

int main(void) {
    HMODULE wininet = LoadLibraryA("wininet.dll");
    CHECK(wininet != NULL);

    fn_ForceNexusLookup pForceNexusLookup =
        (fn_ForceNexusLookup)(void *)GetProcAddress(wininet, "ForceNexusLookup");
    fn_ForceNexusLookupExW pForceNexusLookupExW =
        (fn_ForceNexusLookupExW)(void *)GetProcAddress(wininet, "ForceNexusLookupExW");
    CHECK(pForceNexusLookup != NULL);
    CHECK(pForceNexusLookupExW != NULL);
    CHECK((void *)pForceNexusLookup != (void *)pForceNexusLookupExW);

    fn_CreateUrlCacheEntryA pCreateCacheA =
        (fn_CreateUrlCacheEntryA)(void *)GetProcAddress(wininet, "CreateUrlCacheEntryA");
    fn_CommitUrlCacheEntryA pCommitCacheA =
        (fn_CommitUrlCacheEntryA)(void *)GetProcAddress(wininet, "CommitUrlCacheEntryA");
    fn_DeleteUrlCacheEntryA pDeleteCacheA =
        (fn_DeleteUrlCacheEntryA)(void *)GetProcAddress(wininet, "DeleteUrlCacheEntryA");
    CHECK(pCreateCacheA != NULL && pCommitCacheA != NULL && pDeleteCacheA != NULL);

    // 1. Guest-created Passport key with no overrides + local unexpired HTTPS cache entry.
    HKEY hkey = NULL;
    CHECK(RegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        kPassportKey,
        0u,
        NULL,
        0u,
        KEY_ALL_ACCESS,
        NULL,
        &hkey,
        NULL
    ) == ERROR_SUCCESS);
    CHECK(clear_passport_outputs(hkey));
    CHECK(!pForceNexusLookupExW(1, NULL, NULL, NULL, NULL));
    CHECK(commit_nexus_cache(pCreateCacheA, pCommitCacheA));

    // 2. void ForceNexusLookup(void) populates LoginServerUrl and LoginServerRealm.
    pForceNexusLookup();
    CHECK(check_reg_sz(hkey, L"LoginServerUrl", kExpectedLoginUrl));
    CHECK(check_reg_sz(hkey, L"LoginServerRealm", kExpectedRealm));
    CHECK(check_reg_sz(hkey, L"RegistrationUrl", kExpectedRegUrl));

    const DWORD expected_reg_cch = (DWORD)(sizeof(kExpectedRegUrl) / sizeof(WCHAR));
    const DWORD expected_realm_cch = (DWORD)(sizeof(kExpectedRealm) / sizeof(WCHAR));
    CHECK(expected_reg_cch == 33u);
    CHECK(expected_realm_cch == 22u);

    // 3. ForceNexusLookupExW with NULL optional outputs.
    CHECK(clear_passport_outputs(hkey));
    CHECK(pForceNexusLookupExW(0u, NULL, NULL, NULL, NULL) != FALSE);
    CHECK(check_reg_sz(hkey, L"LoginServerUrl", kExpectedLoginUrl));
    CHECK(check_reg_sz(hkey, L"LoginServerRealm", kExpectedRealm));

    WCHAR reg_buf[128];
    WCHAR realm_buf[128];
    DWORD reg_cch = 0;
    DWORD realm_cch = 0;

    fill_wchars(reg_buf, 128u, 0x5A5Au);
    reg_cch = 128u;
    CHECK(pForceNexusLookupExW(0u, reg_buf, &reg_cch, NULL, NULL) != FALSE);
    CHECK(wcscmp(reg_buf, kExpectedRegUrl) == 0);
    CHECK(reg_cch == expected_reg_cch);

    fill_wchars(realm_buf, 128u, 0x5A5Au);
    realm_cch = 128u;
    CHECK(pForceNexusLookupExW(0u, NULL, NULL, realm_buf, &realm_cch) != FALSE);
    CHECK(wcscmp(realm_buf, kExpectedRealm) == 0);
    CHECK(realm_cch == expected_realm_cch);

    // 4. ForceNexusLookupExW with both outputs: ample and exact-fit (WCHARs incl. NUL).
    fill_wchars(reg_buf, 128u, 0x5A5Au);
    fill_wchars(realm_buf, 128u, 0x5A5Au);
    reg_cch = 128u;
    realm_cch = 128u;
    CHECK(pForceNexusLookupExW(0u, reg_buf, &reg_cch, realm_buf, &realm_cch) != FALSE);
    CHECK(wcscmp(reg_buf, kExpectedRegUrl) == 0);
    CHECK(wcscmp(realm_buf, kExpectedRealm) == 0);
    CHECK(reg_cch == expected_reg_cch);
    CHECK(realm_cch == expected_realm_cch);

    fill_wchars(reg_buf, 128u, 0x5A5Au);
    fill_wchars(realm_buf, 128u, 0x5A5Au);
    reg_cch = expected_reg_cch;
    realm_cch = expected_realm_cch;
    CHECK(pForceNexusLookupExW(0u, reg_buf, &reg_cch, realm_buf, &realm_cch) != FALSE);
    CHECK(wcscmp(reg_buf, kExpectedRegUrl) == 0);
    CHECK(wcscmp(realm_buf, kExpectedRealm) == 0);
    CHECK(reg_cch == expected_reg_cch);
    CHECK(realm_cch == expected_realm_cch);
    CHECK(reg_buf[expected_reg_cch] == 0x5A5Au);
    CHECK(realm_buf[expected_realm_cch] == 0x5A5Au);

    // 5. Short buffer lengths (WCHARs including NUL): off-by-one, small, and zero.
    fill_wchars(reg_buf, 128u, 0x5A5Au);
    reg_cch = expected_reg_cch - 1u;
    SetLastError(597);
    CHECK(pForceNexusLookupExW(0u, reg_buf, &reg_cch, NULL, NULL) == FALSE);
    CHECK(GetLastError() == 597);
    CHECK(reg_cch == expected_reg_cch);
    CHECK(reg_buf[expected_reg_cch - 1u] == 0x5A5Au);

    fill_wchars(reg_buf, 128u, 0x5A5Au);
    reg_cch = 4u;
    CHECK(pForceNexusLookupExW(0u, reg_buf, &reg_cch, NULL, NULL) == FALSE);
    CHECK(reg_cch == expected_reg_cch);
    CHECK(reg_buf[4u] == 0x5A5Au);

    fill_wchars(reg_buf, 128u, 0x5A5Au);
    reg_cch = 0u;
    CHECK(pForceNexusLookupExW(0u, reg_buf, &reg_cch, NULL, NULL) == FALSE);
    CHECK(reg_cch == expected_reg_cch);
    CHECK(reg_buf[0u] == 0x5A5Au);

    fill_wchars(realm_buf, 128u, 0x5A5Au);
    realm_cch = expected_realm_cch - 1u;
    SetLastError(598);
    CHECK(pForceNexusLookupExW(0u, NULL, NULL, realm_buf, &realm_cch) == FALSE);
    CHECK(GetLastError() == 598);
    CHECK(realm_cch == expected_realm_cch);
    CHECK(realm_buf[expected_realm_cch - 1u] == 0x5A5Au);

    fill_wchars(reg_buf, 128u, 0x5A5Au);
    fill_wchars(realm_buf, 128u, 0x5A5Au);
    reg_cch = 128u;
    realm_cch = expected_realm_cch - 1u;
    CHECK(clear_passport_outputs(hkey));
    CHECK(pForceNexusLookupExW(0u, reg_buf, &reg_cch, realm_buf, &realm_cch) == FALSE);
    CHECK(check_reg_sz(hkey, L"LoginServerRealm", kExpectedRealm));
    CHECK(RegQueryValueExW(hkey, L"RegistrationUrl", NULL, NULL, NULL, NULL) == ERROR_FILE_NOT_FOUND);
    CHECK(reg_cch == 128 && reg_buf[0] == 0x5A5A);
    CHECK(realm_cch == expected_realm_cch);
    CHECK(realm_buf[expected_realm_cch - 1u] == 0x5A5Au);

    fill_wchars(realm_buf, 128u, 0x5A5Au);
    realm_cch = 4u;
    CHECK(pForceNexusLookupExW(0u, NULL, NULL, realm_buf, &realm_cch) == FALSE);
    CHECK(realm_cch == expected_realm_cch);
    CHECK(realm_buf[4u] == 0x5A5Au);

    fill_wchars(realm_buf, 128u, 0x5A5Au);
    realm_cch = 0u;
    CHECK(pForceNexusLookupExW(0u, NULL, NULL, realm_buf, &realm_cch) == FALSE);
    CHECK(realm_cch == expected_realm_cch);
    CHECK(realm_buf[0u] == 0x5A5Au);

    // A stale cache or invalid/aliased output cannot publish any new values.
    CHECK(clear_passport_outputs(hkey));
    reg_cch = realm_cch = 128;
    CHECK(!pForceNexusLookupExW(0, reg_buf, &reg_cch, reg_buf, &realm_cch));
    CHECK(!pForceNexusLookupExW(0, reg_buf, NULL, NULL, NULL));
    CHECK(!pForceNexusLookupExW(0, (PWSTR)(uintptr_t)1, &reg_cch, realm_buf, &realm_cch));
    CHECK(reg_cch == 128 && realm_cch == 128 && realm_buf[0] == 0x5A5A);
    CHECK(RegQueryValueExW(hkey, L"LoginServerUrl", NULL, NULL, NULL, NULL) == ERROR_FILE_NOT_FOUND);
    const WCHAR override[] = L"test.invalid";
    CHECK(RegSetValueExW(hkey, L"NexusHost", 0, REG_SZ, (BYTE*)override, sizeof(override)) == ERROR_SUCCESS);
    CHECK(!pForceNexusLookupExW(1, NULL, NULL, NULL, NULL));
    CHECK(RegDeleteValueW(hkey, L"NexusHost") == ERROR_SUCCESS);
    CHECK(pDeleteCacheA(kNexusUrl) != FALSE);
    CHECK(!pForceNexusLookupExW(1, NULL, NULL, NULL, NULL));
    CHECK(RegQueryValueExW(hkey, L"LoginServerUrl", NULL, NULL, NULL, NULL) == ERROR_FILE_NOT_FOUND);
    CHECK(RegCloseKey(hkey) == ERROR_SUCCESS);
    CHECK(FreeLibrary(wininet) != FALSE);

    puts("PASS zero_nexus597");
    return 0;
}
