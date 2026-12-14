// Dynamic Win64 guest test for retail-verified guest-local kernel32.dll /
// kernelbase.dll AppCompat cache lifecycle, persistence, temp-dir bypass,
// custom-SDB exclusion, AppHelp database invalidation, and console last-event
// exports:
//   BaseInitAppcompatCacheSupport    (kernel32.dll, kernelbase.dll)
//   BaseCleanupAppcompatCacheSupport (kernel32.dll, kernelbase.dll)
//   BaseInitAppcompatCache           (kernel32.dll)
//   BaseCleanupAppcompatCache        (kernel32.dll)
//   SetLastConsoleEventActive        (kernel32.dll, kernelbase.dll)
// Strictly guest-local: isolates HKLM/HKCU via RegOverridePredefKey, saves and
// restores SystemDrive, and cleans up all temporary files and registry keys.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define CACHE132_PAGE_STRIDE 0x4000u
#define SHIM_XP_MAGIC        0xDEADBEEFu
#define SHIM_XP_MAX_ENTRIES  96u
#define SHIM_XP_BLOB_BYTES   (16u + 96u * 0x22Cu) /* 0xD090 = 53392 */

#define APPHELP_CACHE_UPDATE 2u
#define APPHELP_CACHE_FLUSH  3u

typedef LONG NTSTATUS;

typedef struct {
    USHORT Length;
    USHORT MaximumLength;
    ULONG  Pad;
    PWSTR  Buffer;
    HANDLE ImageHandle;
} APPHELP_CACHE_LOOKUP_64;

_Static_assert(sizeof(APPHELP_CACHE_LOOKUP_64) == 24, "APPHELP_CACHE_LOOKUP_64 size");

// New scoped exports under test
typedef BOOL     (WINAPI *fn_BaseInitAppcompatCacheSupport)(void);
typedef BOOL     (WINAPI *fn_BaseCleanupAppcompatCacheSupport)(PVOID);
typedef BOOL     (WINAPI *fn_BaseInitAppcompatCache)(void);
typedef NTSTATUS (WINAPI *fn_BaseCleanupAppcompatCache)(void);
typedef VOID     (WINAPI *fn_SetLastConsoleEventActive)(void);

// Existing AppCompat cache / console / AppHelp / registry providers
typedef BOOL     (WINAPI *fn_BaseCheckAppcompatCache)(LPCWSTR, HANDLE, LPCWSTR, ULONG *);
typedef BOOL     (WINAPI *fn_BaseFlushAppcompatCache)(void);
typedef BOOL     (WINAPI *fn_BaseDumpAppcompatCache)(void);
typedef NTSTATUS (WINAPI *fn_NtApphelpCacheControl)(ULONG, PVOID);
typedef DWORD    (WINAPI *fn_CtrlRoutine)(PVOID);
typedef BOOL     (WINAPI *fn_SdbRegisterDatabase)(LPCWSTR, DWORD);
typedef BOOL     (WINAPI *fn_SdbUnregisterDatabase)(const GUID *);

typedef LONG (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG (WINAPI *fn_RegOpenKeyExW)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG (WINAPI *fn_RegQueryValueExW)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *fn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *fn_RegOverridePredefKey)(HKEY, HKEY);
typedef LONG (WINAPI *fn_RegCloseKey)(HKEY);

#define BIND(mod, var, type, sym) \
    type var = (type)(void *)GetProcAddress(mod, #sym); \
    CHECK(var != NULL)

static volatile LONG g_ctrl_hits = 0;
static volatile DWORD g_last_ctrl_event = 0xFFFFFFFFu;

static BOOL WINAPI cache132_ctrl_handler(DWORD ctrl_event) {
    InterlockedIncrement(&g_ctrl_hits);
    g_last_ctrl_event = ctrl_event;
    return TRUE;
}

static void join_w(WCHAR *dst, size_t cap, const WCHAR *dir, const WCHAR *leaf) {
    size_t dlen = wcslen(dir);
    size_t llen = wcslen(leaf);
    if (dlen + 1 + llen + 1 > cap) return;
    memcpy(dst, dir, dlen * sizeof(WCHAR));
    while (dlen > 0 && (dst[dlen - 1] == L'\\' || dst[dlen - 1] == L'/')) {
        dlen--;
    }
    dst[dlen++] = L'\\';
    memcpy(dst + dlen, leaf, (llen + 1) * sizeof(WCHAR));
}

static HANDLE create_test_file(const WCHAR *path, const void *data, DWORD len) {
    HANDLE fh = CreateFileW(
        path,
        GENERIC_READ | GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        NULL,
        CREATE_ALWAYS,
        FILE_ATTRIBUTE_NORMAL,
        NULL
    );
    if (fh == INVALID_HANDLE_VALUE) return INVALID_HANDLE_VALUE;
    DWORD written = 0;
    if (!WriteFile(fh, data, len, &written, NULL) || written != len) {
        CloseHandle(fh);
        return INVALID_HANDLE_VALUE;
    }
    return fh;
}

static NTSTATUS cache_insert(fn_NtApphelpCacheControl p_ctrl, const WCHAR *path, HANDLE fh) {
    size_t chars = wcslen(path);
    APPHELP_CACHE_LOOKUP_64 req;
    memset(&req, 0, sizeof(req));
    req.Length = (USHORT)(chars * sizeof(WCHAR));
    req.MaximumLength = (USHORT)((chars + 1u) * sizeof(WCHAR));
    req.Buffer = (PWSTR)path;
    req.ImageHandle = fh;
    return p_ctrl(APPHELP_CACHE_UPDATE, &req);
}

static uint32_t rd_u32_le(const BYTE *p) {
    return (uint32_t)p[0]
         | ((uint32_t)p[1] << 8)
         | ((uint32_t)p[2] << 16)
         | ((uint32_t)p[3] << 24);
}

static void wr_u16_le(BYTE *p, uint16_t v) {
    p[0] = (BYTE)(v & 0xFFu);
    p[1] = (BYTE)((v >> 8) & 0xFFu);
}

static void wr_u32_le(BYTE *p, uint32_t v) {
    p[0] = (BYTE)(v & 0xFFu);
    p[1] = (BYTE)((v >> 8) & 0xFFu);
    p[2] = (BYTE)((v >> 16) & 0xFFu);
    p[3] = (BYTE)((v >> 24) & 0xFFu);
}

static size_t build_minimal_sdb(BYTE *buf, size_t cap, const WCHAR *name, const GUID *guid) {
    size_t name_bytes = (wcslen(name) + 1u) * sizeof(WCHAR);
    size_t st_len = 6u + name_bytes;
    size_t db_len = 6u + 6u + 16u; /* TAG_NAME(6) + TAG_DATABASE_ID(6+16) */
    size_t total = 12u + 6u + db_len + 6u + st_len;
    if (total > cap) return 0;

    size_t pos = 0;
    /* 12-byte SDB header: major=2, minor=1, magic="sdbf" */
    wr_u32_le(buf + pos, 2u); pos += 4;
    wr_u32_le(buf + pos, 1u); pos += 4;
    memcpy(buf + pos, "sdbf", 4); pos += 4;

    /* TAG_DATABASE (0x7001) */
    wr_u16_le(buf + pos, 0x7001u); pos += 2;
    wr_u32_le(buf + pos, (uint32_t)db_len); pos += 4;
    /* TAG_NAME (0x6001) -> stringtable offset 6 */
    wr_u16_le(buf + pos, 0x6001u); pos += 2;
    wr_u32_le(buf + pos, 6u); pos += 4;
    /* TAG_DATABASE_ID (0x9007) -> 16-byte GUID */
    wr_u16_le(buf + pos, 0x9007u); pos += 2;
    wr_u32_le(buf + pos, 16u); pos += 4;
    memcpy(buf + pos, guid, 16); pos += 16;

    /* TAG_STRINGTABLE (0x7801) */
    wr_u16_le(buf + pos, 0x7801u); pos += 2;
    wr_u32_le(buf + pos, (uint32_t)st_len); pos += 4;
    /* TAG_STRINGTABLE_ITEM (0x8801) */
    wr_u16_le(buf + pos, 0x8801u); pos += 2;
    wr_u32_le(buf + pos, (uint32_t)name_bytes); pos += 4;
    memcpy(buf + pos, name, name_bytes); pos += name_bytes;

    return pos;
}

typedef struct {
    fn_BaseInitAppcompatCacheSupport    pInitSupport;
    fn_BaseInitAppcompatCache           pInitCache;
    fn_BaseCleanupAppcompatCache        pCleanupCache;
    fn_BaseCheckAppcompatCache          pCheck;
    fn_BaseDumpAppcompatCache           pDump;
    fn_SetLastConsoleEventActive        pSetLastConsole;
    const WCHAR                        *normal_path;
    HANDLE                              normal_handle;
    DWORD                               tid;
    int                                 ok;
} WORKER_CTX;

static DWORD WINAPI cache132_worker(LPVOID param) {
    WORKER_CTX *ctx = (WORKER_CTX *)param;
    for (DWORD i = 0; i < 48u; i++) {
        DWORD marker = 0x132000u + (ctx->tid << 8) + i;
        SetLastError(marker);
        if ((i & 3u) == 0u) {
            if (!ctx->pInitSupport()) return 1;
            if (GetLastError() != marker) return 2;
        } else if ((i & 3u) == 1u) {
            (void)ctx->pInitCache();
            if (GetLastError() != marker) return 3;
        } else if ((i & 3u) == 2u) {
            if (ctx->pCleanupCache() != 0) return 4;
            if (GetLastError() != marker) return 5;
        } else {
            ULONG reason = 0xDEADu;
            (void)ctx->pCheck(ctx->normal_path, ctx->normal_handle, NULL, &reason);
            if (!ctx->pDump()) return 6;
        }
        SetLastError(marker);
        ctx->pSetLastConsole();
        if (GetLastError() != marker) return 7;
    }
    ctx->ok = 1;
    return 0;
}

int main(void) {
    HMODULE k32     = GetModuleHandleW(L"kernel32.dll");
    HMODULE kbase   = LoadLibraryW(L"kernelbase.dll");
    HMODULE ntdll   = GetModuleHandleW(L"ntdll.dll");
    HMODULE adv     = LoadLibraryW(L"advapi32.dll");
    HMODULE apphelp = LoadLibraryW(L"apphelp.dll");
    CHECK(k32 != NULL && kbase != NULL && ntdll != NULL && adv != NULL && apphelp != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(kbase) && is_port_builtin(ntdll));
    CHECK(is_port_builtin(adv) && is_port_builtin(apphelp));

    // -------------------------------------------------------------------------
    // 0. First probe: resolve and exercise the primary scoped exception before
    //    binding any of the other new APIs.
    // -------------------------------------------------------------------------
    BIND(k32, pInitSupport, fn_BaseInitAppcompatCacheSupport, BaseInitAppcompatCacheSupport);
    SetLastError(0x1320AAAAu);
    CHECK(pInitSupport() == TRUE);
    CHECK(GetLastError() == 0x1320AAAAu);

    // Bind remaining new exports from kernel32.dll and kernelbase.dll
    BIND(k32,   pCleanupSupport,   fn_BaseCleanupAppcompatCacheSupport, BaseCleanupAppcompatCacheSupport);
    BIND(k32,   pInitCache,        fn_BaseInitAppcompatCache,           BaseInitAppcompatCache);
    BIND(k32,   pCleanupCache,     fn_BaseCleanupAppcompatCache,        BaseCleanupAppcompatCache);
    BIND(k32,   pSetLastConsole,   fn_SetLastConsoleEventActive,        SetLastConsoleEventActive);

    BIND(kbase, pKbInitSupport,    fn_BaseInitAppcompatCacheSupport,    BaseInitAppcompatCacheSupport);
    BIND(kbase, pKbCleanupSupport, fn_BaseCleanupAppcompatCacheSupport, BaseCleanupAppcompatCacheSupport);
    BIND(kbase, pKbSetLastConsole, fn_SetLastConsoleEventActive,        SetLastConsoleEventActive);

    // Each DLL can have its own PE thunk. Check shared state across the
    // two entry points rather than comparing thunk addresses.
    CHECK(pKbCleanupSupport(NULL) == TRUE);
    CHECK(pInitCache() == FALSE);
    CHECK(pKbInitSupport() == TRUE);
    CHECK(pInitCache() == TRUE);

    // Withheld kernel32.dll stub rows remain distinct unresolved stub thunks
    // and are never invoked.
    static const char *const k_withheld[] = {
        "BaseAttachCompleteThunk",
        "BaseProcessInitPostImport",
        "ConsoleSubst",
        "GetNextVDMCommand",
        "RegisterWowExec",
        "SetMessageWaitingIndicator",
        "VDMOperationStarted",
    };
    for (size_t i = 0; i < sizeof(k_withheld) / sizeof(k_withheld[0]); i++) {
        FARPROC stub_fn = GetProcAddress(k32, k_withheld[i]);
        CHECK(stub_fn != NULL);
        CHECK((void *)stub_fn != (void *)pInitSupport);
        CHECK((void *)stub_fn != (void *)pCleanupSupport);
        CHECK((void *)stub_fn != (void *)pInitCache);
        CHECK((void *)stub_fn != (void *)pCleanupCache);
        CHECK((void *)stub_fn != (void *)pSetLastConsole);
    }

    // Bind existing live producers/consumers.
    BIND(k32,     pCheck,        fn_BaseCheckAppcompatCache, BaseCheckAppcompatCache);
    BIND(k32,     pFlush,        fn_BaseFlushAppcompatCache, BaseFlushAppcompatCache);
    BIND(k32,     pDump,         fn_BaseDumpAppcompatCache,  BaseDumpAppcompatCache);
    BIND(ntdll,   pNtCacheCtrl,  fn_NtApphelpCacheControl,   NtApphelpCacheControl);
    BIND(kbase,   pCtrlRoutine,  fn_CtrlRoutine,             CtrlRoutine);
    BIND(apphelp, pSdbRegister,  fn_SdbRegisterDatabase,     SdbRegisterDatabase);
    BIND(apphelp, pSdbUnreg,     fn_SdbUnregisterDatabase,   SdbUnregisterDatabase);

    BIND(adv, pRegCreateKeyExW,      fn_RegCreateKeyExW,      RegCreateKeyExW);
    BIND(adv, pRegOpenKeyExW,        fn_RegOpenKeyExW,        RegOpenKeyExW);
    BIND(adv, pRegQueryValueExW,     fn_RegQueryValueExW,     RegQueryValueExW);
    BIND(adv, pRegSetValueExW,       fn_RegSetValueExW,       RegSetValueExW);
    BIND(adv, pRegDeleteTreeW,       fn_RegDeleteTreeW,       RegDeleteTreeW);
    BIND(adv, pRegOverridePredefKey, fn_RegOverridePredefKey, RegOverridePredefKey);
    BIND(adv, pRegCloseKey,          fn_RegCloseKey,          RegCloseKey);

    // -------------------------------------------------------------------------
    // 1. Isolate guest HKLM/HKCU and save SystemDrive for full cleanup
    // -------------------------------------------------------------------------
    DWORD pid = GetCurrentProcessId();
    WCHAR hklm_hive[64];
    WCHAR hkcu_hive[64];
    swprintf(hklm_hive, 64, L"Cache132GuestHKLM_%lu", (unsigned long)pid);
    swprintf(hkcu_hive, 64, L"Cache132GuestHKCU_%lu", (unsigned long)pid);

    HKEY h_lm = NULL, h_cu = NULL;
    DWORD disp_lm = 0, disp_cu = 0;
    CHECK(pRegCreateKeyExW(HKEY_USERS, hklm_hive, 0, NULL, 0, KEY_ALL_ACCESS,
                           NULL, &h_lm, &disp_lm) == ERROR_SUCCESS);
    CHECK(pRegCreateKeyExW(HKEY_USERS, hkcu_hive, 0, NULL, 0, KEY_ALL_ACCESS,
                           NULL, &h_cu, &disp_cu) == ERROR_SUCCESS);
    CHECK(pRegOverridePredefKey(HKEY_LOCAL_MACHINE, h_lm) == ERROR_SUCCESS);
    CHECK(pRegOverridePredefKey(HKEY_CURRENT_USER,  h_cu) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(h_lm) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(h_cu) == ERROR_SUCCESS);

    WCHAR prev_sysdrive[MAX_PATH];
    DWORD prev_sysdrive_len = GetEnvironmentVariableW(L"SystemDrive", prev_sysdrive, MAX_PATH);
    BOOL had_prev_sysdrive = (prev_sysdrive_len > 0 && prev_sysdrive_len < MAX_PATH);

    WCHAR tmp_base[MAX_PATH];
    DWORD tmp_len = GetTempPathW(MAX_PATH, tmp_base);
    CHECK(tmp_len > 0 && tmp_len < MAX_PATH);

    WCHAR root_dir[MAX_PATH];
    WCHAR sub_name[64];
    swprintf(sub_name, 64, L"cache132_%lu", (unsigned long)pid);
    join_w(root_dir, MAX_PATH, tmp_base, sub_name);

    WCHAR dir_temp[MAX_PATH];
    WCHAR dir_temporary[MAX_PATH];
    WCHAR dir_apps[MAX_PATH];
    WCHAR dir_alt_root[MAX_PATH];
    WCHAR dir_alt_temp[MAX_PATH];
    join_w(dir_temp,      MAX_PATH, root_dir, L"TEMP");
    join_w(dir_temporary, MAX_PATH, root_dir, L"TEMPORARY");
    join_w(dir_apps,      MAX_PATH, root_dir, L"apps");
    join_w(dir_alt_root,  MAX_PATH, root_dir, L"alt");
    join_w(dir_alt_temp,  MAX_PATH, dir_alt_root, L"TEMP");

    CHECK(CreateDirectoryW(root_dir, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(CreateDirectoryW(dir_temp, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(CreateDirectoryW(dir_temporary, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(CreateDirectoryW(dir_apps, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(CreateDirectoryW(dir_alt_root, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);
    CHECK(CreateDirectoryW(dir_alt_temp, NULL) || GetLastError() == ERROR_ALREADY_EXISTS);

    WCHAR path_temp[MAX_PATH];
    WCHAR path_uncached_temp[MAX_PATH];
    WCHAR path_boundary[MAX_PATH];
    WCHAR path_normal[MAX_PATH];
    WCHAR path_modified[MAX_PATH];
    WCHAR path_custom[MAX_PATH];
    WCHAR path_alt_temp[MAX_PATH];
    WCHAR path_sdb[MAX_PATH];
    join_w(path_temp,          MAX_PATH, dir_temp,      L"temp_app.exe");
    join_w(path_uncached_temp, MAX_PATH, dir_temp,      L"uncached_temp.exe");
    join_w(path_boundary,      MAX_PATH, dir_temporary, L"boundary_app.exe");
    join_w(path_normal,        MAX_PATH, dir_apps,      L"normal_app.exe");
    join_w(path_modified,      MAX_PATH, dir_apps,      L"modified_app.exe");
    join_w(path_custom,        MAX_PATH, dir_apps,      L"custom_app.exe");
    join_w(path_alt_temp,      MAX_PATH, dir_alt_temp,  L"alt_temp.exe");
    join_w(path_sdb,           MAX_PATH, dir_apps,      L"cache132.sdb");

    HANDLE fh_temp     = create_test_file(path_temp,     "MZ-temp",     7);
    HANDLE fh_boundary = create_test_file(path_boundary, "MZ-boundary", 11);
    HANDLE fh_normal   = create_test_file(path_normal,   "MZ-normal",   9);
    HANDLE fh_modified = create_test_file(path_modified, "MZ-mod-v1",   9);
    HANDLE fh_custom   = create_test_file(path_custom,   "MZ-custom",   9);
    HANDLE fh_alt_temp = create_test_file(path_alt_temp, "MZ-alttemp",  10);
    CHECK(fh_temp != INVALID_HANDLE_VALUE && fh_boundary != INVALID_HANDLE_VALUE);
    CHECK(fh_normal != INVALID_HANDLE_VALUE && fh_modified != INVALID_HANDLE_VALUE);
    CHECK(fh_custom != INVALID_HANDLE_VALUE && fh_alt_temp != INVALID_HANDLE_VALUE);

    // -------------------------------------------------------------------------
    // 2. Support lifecycle + temp-dir bypass producer/consumer
    // -------------------------------------------------------------------------
    CHECK(pCleanupSupport(NULL) == TRUE);
    CHECK(pFlush() == TRUE);

    // Negative: BaseInitAppcompatCache fails when cache support is inactive.
    SetLastError(0x13201111u);
    CHECK(pInitCache() == FALSE);
    CHECK(GetLastError() == 0x13201111u);

    CHECK(SetEnvironmentVariableW(L"SystemDrive", root_dir) == TRUE);

    CHECK(cache_insert(pNtCacheCtrl, path_temp,     fh_temp)     == 0);
    CHECK(cache_insert(pNtCacheCtrl, path_boundary, fh_boundary) == 0);
    CHECK(cache_insert(pNtCacheCtrl, path_normal,   fh_normal)   == 0);
    CHECK(cache_insert(pNtCacheCtrl, path_modified, fh_modified) == 0);
    CHECK(cache_insert(pNtCacheCtrl, path_alt_temp, fh_alt_temp) == 0);

    // Before BaseInitAppcompatCacheSupport: temp-dir bypass is not active -> hit.
    ULONG reason = 99u;
    CHECK(pCheck(path_temp, fh_temp, NULL, &reason) == TRUE && reason == 0u);

    // Activate support -> captures %SystemDrive%\TEMP = <root_dir>\TEMP.
    SetLastError(0x13202222u);
    CHECK(pInitSupport() == TRUE);
    CHECK(GetLastError() == 0x13202222u);
    CHECK(pInitCache() == TRUE);
    CHECK(GetLastError() == 0x13202222u);

    // Cached file inside \TEMP -> bypassed (FALSE, reason 0x12 = 0x10 | 0x02),
    // without evicting the entry; uncached file inside \TEMP -> reason 0x13.
    reason = 99u;
    CHECK(pCheck(path_temp, fh_temp, NULL, &reason) == FALSE && reason == 0x12u);
    reason = 99u;
    CHECK(pCheck(path_uncached_temp, INVALID_HANDLE_VALUE, NULL, &reason) == FALSE && reason == 0x13u);

    // Directory boundary check: \TEMPORARY must NOT match \TEMP.
    reason = 99u;
    CHECK(pCheck(path_boundary, fh_boundary, NULL, &reason) == TRUE && reason == 0u);
    reason = 99u;
    CHECK(pCheck(path_normal, fh_normal, NULL, &reason) == TRUE && reason == 0u);
    reason = 99u;
    CHECK(pCheck(path_alt_temp, fh_alt_temp, NULL, &reason) == TRUE && reason == 0u);

    // BaseCleanupAppcompatCache clears temp-dir prefixes while keeping support active.
    SetLastError(0x13203333u);
    CHECK(pCleanupCache() == 0);
    CHECK(GetLastError() == 0x13203333u);
    reason = 99u;
    CHECK(pCheck(path_temp, fh_temp, NULL, &reason) == TRUE && reason == 0u);

    // Update SystemDrive and re-attach via BaseInitAppcompatCache -> refreshes prefix!
    CHECK(SetEnvironmentVariableW(L"SystemDrive", dir_alt_root) == TRUE);
    SetLastError(0x13204444u);
    CHECK(pInitCache() == TRUE);
    CHECK(GetLastError() == 0x13204444u);
    reason = 99u;
    CHECK(pCheck(path_temp, fh_temp, NULL, &reason) == TRUE && reason == 0u);
    reason = 99u;
    CHECK(pCheck(path_alt_temp, fh_alt_temp, NULL, &reason) == FALSE && reason == 0x12u);

    // -------------------------------------------------------------------------
    // 3. Guard-page non-dereference + XP 0xDEADBEEF registry persistence & reload
    // -------------------------------------------------------------------------
    BYTE *guard_region = (BYTE *)VirtualAlloc(
        NULL,
        CACHE132_PAGE_STRIDE * 2u,
        MEM_COMMIT | MEM_RESERVE,
        PAGE_READWRITE
    );
    CHECK(guard_region != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_region + CACHE132_PAGE_STRIDE, CACHE132_PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    BYTE *noacc_page = guard_region + CACHE132_PAGE_STRIDE;

    // Pass PAGE_NOACCESS pointer as non-null pSave flag: must NEVER dereference it,
    // and must persist live entries to HKLM\...\AppCompatibility\AppCompatCache.
    SetLastError(0x13205555u);
    CHECK(pCleanupSupport((PVOID)noacc_page) == TRUE);
    CHECK(GetLastError() == 0x13205555u);

    // Support is now inactive -> BaseInitAppcompatCache returns FALSE.
    CHECK(pInitCache() == FALSE);

    // Verify exact XP 0xDEADBEEF REG_BINARY blob written to isolated HKLM.
    static const WCHAR kCacheSubkey[] =
        L"System\\CurrentControlSet\\Control\\Session Manager\\AppCompatibility";
    static const WCHAR kCacheValue[] = L"AppCompatCache";
    {
        HKEY hk = NULL;
        CHECK(pRegOpenKeyExW(HKEY_LOCAL_MACHINE, kCacheSubkey, 0, KEY_QUERY_VALUE, &hk) == ERROR_SUCCESS);
        DWORD reg_ty = 0, reg_sz = 0;
        CHECK(pRegQueryValueExW(hk, kCacheValue, NULL, &reg_ty, NULL, &reg_sz) == ERROR_SUCCESS);
        CHECK(reg_ty == REG_BINARY && reg_sz == SHIM_XP_BLOB_BYTES);

        BYTE *blob = (BYTE *)HeapAlloc(GetProcessHeap(), 0, reg_sz);
        CHECK(blob != NULL);
        DWORD actual = reg_sz;
        CHECK(pRegQueryValueExW(hk, kCacheValue, NULL, &reg_ty, blob, &actual) == ERROR_SUCCESS);
        CHECK(actual == SHIM_XP_BLOB_BYTES);
        CHECK(rd_u32_le(blob + 0) == SHIM_XP_MAGIC);
        CHECK(rd_u32_le(blob + 4) == SHIM_XP_MAX_ENTRIES);
        CHECK(rd_u32_le(blob + 8) >= 4u && rd_u32_le(blob + 8) <= SHIM_XP_MAX_ENTRIES);
        CHECK(HeapFree(GetProcessHeap(), 0, blob));
        CHECK(pRegCloseKey(hk) == ERROR_SUCCESS);
    }

    // Flush live cache, then mutate modified_app.exe on disk before hydrating.
    CHECK(pFlush() == TRUE);
    reason = 99u;
    CHECK(pCheck(path_normal, fh_normal, NULL, &reason) == FALSE && reason == 1u);

    {
        const char extra[] = "-changed-size";
        DWORD w = 0;
        CHECK(WriteFile(fh_modified, extra, (DWORD)(sizeof(extra) - 1u), &w, NULL) && w == sizeof(extra) - 1u);
    }

    // Hydrate from HKLM via kernelbase!BaseInitAppcompatCacheSupport.
    CHECK(pKbInitSupport() == TRUE);
    CHECK(pDump() == TRUE);

    // Unmodified file hits; modified file misses due to real FileStamp mismatch!
    reason = 99u;
    CHECK(pCheck(path_normal, fh_normal, NULL, &reason) == TRUE && reason == 0u);
    reason = 99u;
    CHECK(pCheck(path_modified, fh_modified, NULL, &reason) == FALSE && reason == 1u);

    // -------------------------------------------------------------------------
    // 4. Negative persisted blob corruption checks + NULL pSave non-overwrite
    // -------------------------------------------------------------------------
    {
        HKEY hk = NULL;
        DWORD disp = 0;
        CHECK(pRegCreateKeyExW(HKEY_LOCAL_MACHINE, kCacheSubkey, 0, NULL, 0,
                               KEY_SET_VALUE | KEY_QUERY_VALUE, NULL, &hk, &disp) == ERROR_SUCCESS);

        // (a) Truncated blob (12 bytes)
        BYTE trunc_blob[12];
        wr_u32_le(trunc_blob + 0, SHIM_XP_MAGIC);
        wr_u32_le(trunc_blob + 4, 96u);
        wr_u32_le(trunc_blob + 8, 1u);
        CHECK(pRegSetValueExW(hk, kCacheValue, 0, REG_BINARY, trunc_blob, sizeof(trunc_blob)) == ERROR_SUCCESS);
        CHECK(pFlush() == TRUE);
        CHECK(pInitSupport() == TRUE);
        reason = 99u;
        CHECK(pCheck(path_normal, fh_normal, NULL, &reason) == FALSE && reason == 1u);

        // (b) Duplicate LRU index in full-size blob
        BYTE *corrupt = (BYTE *)HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, SHIM_XP_BLOB_BYTES);
        CHECK(corrupt != NULL);
        wr_u32_le(corrupt + 0, SHIM_XP_MAGIC);
        wr_u32_le(corrupt + 4, 96u);
        wr_u32_le(corrupt + 8, 2u);
        wr_u32_le(corrupt + 16, 0u);
        wr_u32_le(corrupt + 20, 0u); /* duplicate slot 0 */
        for (DWORD s = 2; s < 96u; s++) {
            wr_u32_le(corrupt + 16u + s * 4u, 0xFFFFFFFFu);
        }
        CHECK(pRegSetValueExW(hk, kCacheValue, 0, REG_BINARY, corrupt, SHIM_XP_BLOB_BYTES) == ERROR_SUCCESS);
        CHECK(pFlush() == TRUE);
        CHECK(pInitSupport() == TRUE);
        reason = 99u;
        CHECK(pCheck(path_normal, fh_normal, NULL, &reason) == FALSE && reason == 1u);
        CHECK(HeapFree(GetProcessHeap(), 0, corrupt));

        // (c) Wrong registry type (REG_DWORD) + BaseCleanupAppcompatCacheSupport(NULL)
        // must NOT overwrite existing value when pSave == NULL.
        DWORD sentinel_dw = 0x1320CAFEu;
        CHECK(pRegSetValueExW(hk, kCacheValue, 0, REG_DWORD, (const BYTE *)&sentinel_dw, sizeof(sentinel_dw)) == ERROR_SUCCESS);
        CHECK(pFlush() == TRUE);
        CHECK(pInitSupport() == TRUE);
        CHECK(pKbCleanupSupport(NULL) == TRUE);

        DWORD check_ty = 0, check_val = 0, check_sz = sizeof(check_val);
        CHECK(pRegQueryValueExW(hk, kCacheValue, NULL, &check_ty, (BYTE *)&check_val, &check_sz) == ERROR_SUCCESS);
        CHECK(check_ty == REG_DWORD && check_val == 0x1320CAFEu);
        CHECK(pRegCloseKey(hk) == ERROR_SUCCESS);
    }

    // -------------------------------------------------------------------------
    // 5. AppHelp Custom SDB exclusion + SdbRegisterDatabase/UnregisterDatabase
    // -------------------------------------------------------------------------
    CHECK(cache_insert(pNtCacheCtrl, path_custom, fh_custom) == 0);
    reason = 99u;
    CHECK(pCheck(path_custom, fh_custom, NULL, &reason) == TRUE && reason == 0u);

    {
        static const WCHAR kCustomExeKey[] =
            L"Software\\Microsoft\\Windows NT\\CurrentVersion\\AppCompatFlags\\Custom\\custom_app.exe";
        HKEY hc = NULL;
        DWORD disp = 0;
        CHECK(pRegCreateKeyExW(HKEY_LOCAL_MACHINE, kCustomExeKey, 0, NULL, 0,
                               KEY_SET_VALUE, NULL, &hc, &disp) == ERROR_SUCCESS);
        uint64_t ts = 0x01DB132000000001ULL;
        CHECK(pRegSetValueExW(hc, L"{13201320-1111-2222-3333-444455556666}.sdb", 0,
                              REG_QWORD, (const BYTE *)&ts, sizeof(ts)) == ERROR_SUCCESS);
        CHECK(pRegCloseKey(hc) == ERROR_SUCCESS);

        // Custom SDB registration excludes & evicts custom_app.exe from cache.
        reason = 99u;
        CHECK(pCheck(path_custom, fh_custom, NULL, &reason) == FALSE && reason == 1u);

        CHECK(pRegDeleteTreeW(HKEY_LOCAL_MACHINE, kCustomExeKey) == ERROR_SUCCESS);
    }

    // Real SdbRegisterDatabase / SdbUnregisterDatabase cache invalidation.
    {
        static const GUID kSdbGuid = {
            0x1320BEEFu, 0x1122u, 0x3344u,
            { 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC }
        };
        BYTE sdb_buf[256];
        size_t sdb_len = build_minimal_sdb(sdb_buf, sizeof(sdb_buf), L"Cache132GuestSDB", &kSdbGuid);
        CHECK(sdb_len > 0);
        HANDLE fh_sdb = create_test_file(path_sdb, sdb_buf, (DWORD)sdb_len);
        CHECK(fh_sdb != INVALID_HANDLE_VALUE);
        CHECK(CloseHandle(fh_sdb));

        CHECK(cache_insert(pNtCacheCtrl, path_custom, fh_custom) == 0);
        reason = 99u;
        CHECK(pCheck(path_custom, fh_custom, NULL, &reason) == TRUE && reason == 0u);

        CHECK(pSdbRegister(path_sdb, 0u) == TRUE);
        reason = 99u;
        CHECK(pCheck(path_custom, fh_custom, NULL, &reason) == FALSE && reason == 1u);

        CHECK(cache_insert(pNtCacheCtrl, path_custom, fh_custom) == 0);
        reason = 99u;
        CHECK(pCheck(path_custom, fh_custom, NULL, &reason) == TRUE && reason == 0u);

        CHECK(pSdbUnreg(&kSdbGuid) == TRUE);
        reason = 99u;
        CHECK(pCheck(path_custom, fh_custom, NULL, &reason) == FALSE && reason == 1u);
    }

    // -------------------------------------------------------------------------
    // 6. Unaligned inputs/outputs + guard-page negative tests
    // -------------------------------------------------------------------------
    CHECK(cache_insert(pNtCacheCtrl, path_normal, fh_normal) == 0);
    {
        size_t path_bytes = (wcslen(path_normal) + 1u) * sizeof(WCHAR);
        BYTE odd_path[MAX_PATH * 2u + 4u];
        memset(odd_path, 0xA5, sizeof(odd_path));
        memcpy(odd_path + 1, path_normal, path_bytes);

        BYTE odd_reason[8];
        memset(odd_reason, 0x5A, sizeof(odd_reason));
        wr_u32_le(odd_reason + 1, 0xDEADBEEFu);

        CHECK(pCheck((LPCWSTR)(odd_path + 1), fh_normal, NULL, (ULONG *)(odd_reason + 1)) == TRUE);
        CHECK(rd_u32_le(odd_reason + 1) == 0u);
        CHECK(odd_path[0] == 0xA5 && odd_path[1 + path_bytes] == 0xA5);
        CHECK(odd_reason[0] == 0x5A && odd_reason[5] == 0x5A);

        // Protected pointers (NOACCESS input, READONLY / NOACCESS output).
        ULONG r_out = 77u;
        CHECK(pCheck((LPCWSTR)noacc_page, fh_normal, NULL, &r_out) == FALSE);
        CHECK(pCheck(path_normal, fh_normal, NULL, (ULONG *)noacc_page) == FALSE);
        CHECK(GetLastError() == ERROR_NOACCESS);

        BYTE *ro_page = (BYTE *)VirtualAlloc(NULL, CACHE132_PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
        CHECK(ro_page != NULL);
        CHECK(pCheck(path_normal, fh_normal, NULL, (ULONG *)ro_page) == FALSE);
        CHECK(GetLastError() == ERROR_NOACCESS);
        CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    }
    CHECK(VirtualFree(guard_region, 0, MEM_RELEASE));

    // -------------------------------------------------------------------------
    // 7. SetLastConsoleEventActive + CtrlRoutine live gating
    // -------------------------------------------------------------------------
    g_ctrl_hits = 0;
    g_last_ctrl_event = 0xFFFFFFFFu;
    CHECK(SetConsoleCtrlHandler(cache132_ctrl_handler, TRUE) == TRUE);

    // Before SetLastConsoleEventActive: event 3 (CTRL_LAST_CLOSE_EVENT) is gated off.
    CHECK(pCtrlRoutine((PVOID)(uintptr_t)3u) == 0u);
    CHECK(g_ctrl_hits == 0);

    // Normal CTRL_CLOSE_EVENT (2) dispatches normally.
    CHECK(pCtrlRoutine((PVOID)(uintptr_t)2u) == 1u);
    CHECK(g_ctrl_hits == 1 && g_last_ctrl_event == 2u);

    // Activate via kernel32!SetLastConsoleEventActive (preserves LastError).
    SetLastError(0x13207777u);
    pSetLastConsole();
    CHECK(GetLastError() == 0x13207777u);

    // Now event 3 dispatches cleanly; bit-31 flagged event (0x80000003) strips bit 31.
    CHECK(pCtrlRoutine((PVOID)(uintptr_t)3u) == 1u);
    CHECK(g_ctrl_hits == 2 && g_last_ctrl_event == 3u);
    CHECK(pCtrlRoutine((PVOID)(uintptr_t)(0x80000000u | 3u)) == 1u);
    CHECK(g_ctrl_hits == 3 && g_last_ctrl_event == 3u);

    // Idempotent via kernelbase!SetLastConsoleEventActive.
    SetLastError(0x13208888u);
    pKbSetLastConsole();
    CHECK(GetLastError() == 0x13208888u);

    CHECK(SetConsoleCtrlHandler(cache132_ctrl_handler, FALSE) == TRUE);

    // -------------------------------------------------------------------------
    // 8. Concurrent multi-threaded stress (no deadlocks, LastError preserved)
    // -------------------------------------------------------------------------
    CHECK(pInitSupport() == TRUE);
    {
        HANDLE threads[4];
        WORKER_CTX ctxs[4];
        for (DWORD t = 0; t < 4u; t++) {
            ctxs[t].pInitSupport    = pInitSupport;
            ctxs[t].pInitCache      = pInitCache;
            ctxs[t].pCleanupCache   = pCleanupCache;
            ctxs[t].pCheck          = pCheck;
            ctxs[t].pDump           = pDump;
            ctxs[t].pSetLastConsole = pSetLastConsole;
            ctxs[t].normal_path     = path_normal;
            ctxs[t].normal_handle   = fh_normal;
            ctxs[t].tid             = t + 1u;
            ctxs[t].ok              = 0;
            threads[t] = CreateThread(NULL, 0, cache132_worker, &ctxs[t], 0, NULL);
            CHECK(threads[t] != NULL);
        }
        CHECK(WaitForMultipleObjects(4u, threads, TRUE, 30000u) == WAIT_OBJECT_0);
        for (DWORD t = 0; t < 4u; t++) {
            DWORD code = 99u;
            CHECK(GetExitCodeThread(threads[t], &code) && code == 0u && ctxs[t].ok == 1);
            CHECK(CloseHandle(threads[t]));
        }
    }

    // -------------------------------------------------------------------------
    // 9. Full cleanup of cache, env, registry overrides, and temporary files
    // -------------------------------------------------------------------------
    CHECK(pCleanupSupport(NULL) == TRUE);
    CHECK(pFlush() == TRUE);

    if (had_prev_sysdrive) {
        CHECK(SetEnvironmentVariableW(L"SystemDrive", prev_sysdrive) == TRUE);
    } else {
        (void)SetEnvironmentVariableW(L"SystemDrive", NULL);
    }

    CHECK(pRegOverridePredefKey(HKEY_LOCAL_MACHINE, NULL) == ERROR_SUCCESS);
    CHECK(pRegOverridePredefKey(HKEY_CURRENT_USER,  NULL) == ERROR_SUCCESS);
    (void)pRegDeleteTreeW(HKEY_USERS, hklm_hive);
    (void)pRegDeleteTreeW(HKEY_USERS, hkcu_hive);

    CHECK(CloseHandle(fh_temp));
    CHECK(CloseHandle(fh_boundary));
    CHECK(CloseHandle(fh_normal));
    CHECK(CloseHandle(fh_modified));
    CHECK(CloseHandle(fh_custom));
    CHECK(CloseHandle(fh_alt_temp));

    (void)DeleteFileW(path_temp);
    (void)DeleteFileW(path_boundary);
    (void)DeleteFileW(path_normal);
    (void)DeleteFileW(path_modified);
    (void)DeleteFileW(path_custom);
    (void)DeleteFileW(path_alt_temp);
    (void)DeleteFileW(path_sdb);
    (void)RemoveDirectoryW(dir_alt_temp);
    (void)RemoveDirectoryW(dir_alt_root);
    (void)RemoveDirectoryW(dir_temp);
    (void)RemoveDirectoryW(dir_temporary);
    (void)RemoveDirectoryW(dir_apps);
    (void)RemoveDirectoryW(root_dir);

    puts("PASS zero_cache132");
    return 0;
}
