// Dynamic Win64 guest test for retail-verified apphelp.dll!ApphelpUpdateCacheEntry
// (Win11 24H2 ord #61, RVA 0x3c070 -> CompatCacheRemoveExe 0x4096c ->
//  COMPAT_CACHE_AUTO_EXE::Init 0x25970; BOOL(LPCWSTR, HANDLE, BOOL, BOOL)).
// Cross-checks:
//   - Flag semantics: 4th parameter (r9d != 0) immediately returns FALSE without
//     touching the cache, filesystem, or LastError; 3rd parameter (r8d == FALSE
//     or TRUE) is ignored when 4th parameter is FALSE
//   - Genuine file identity: caller handle must be a live disk file matching
//     the target path (cross-file handle mismatch, closed handle, bogus handle,
//     event handle, directory handle, directory path, non-existent file, and
//     exclusive sharing conflict on sentinel handles all fail without evicting)
//   - Unaligned UTF-16 paths, guard/PAGE_NOACCESS pages, `\??\`, `\\?\`,
//     `sub\..\`, and relative paths against live kernel32/kernelbase
//     BaseCheckAppcompatCache, NtApphelpCacheControl, and apphelp!ShimDumpCache
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define LOAD(dll, type, local, sym) \
    type local = (type)(void *)GetProcAddress((dll), #sym); \
    CHECK((local) != NULL)

#define PAGE_STRIDE 0x4000u

typedef LONG NTSTATUS;

typedef struct {
    USHORT Length;
    USHORT MaximumLength;
    PWSTR  Buffer;
} ZUnicodeString;

typedef struct {
    ZUnicodeString ImageName;
    HANDLE         ImageHandle;
} ZApphelpCacheLookup;

_Static_assert(sizeof(ZUnicodeString) == 16, "Win64 UNICODE_STRING size");
_Static_assert(sizeof(ZApphelpCacheLookup) == 24, "Win64 APPHELP_CACHE_SERVICE_LOOKUP size");
_Static_assert(offsetof(ZApphelpCacheLookup, ImageHandle) == 16, "ImageHandle offset");

#define APPHELP_SVC_LOOKUP 0u
#define APPHELP_SVC_UPDATE 2u
#define APPHELP_SVC_FLUSH  3u

#define NT_STATUS_SUCCESS        ((NTSTATUS)0x00000000L)
#define NT_STATUS_INVALID_HANDLE ((NTSTATUS)0xC0000008L)
#define NT_STATUS_NOT_FOUND      ((NTSTATUS)0xC0000225L)

typedef NTSTATUS (WINAPI *fn_NtApphelpCacheControl)(ULONG, PVOID);
typedef BOOL     (WINAPI *fn_BaseCheckAppcompatCache)(LPCWSTR, HANDLE, LPCWSTR, PULONG);
typedef BOOL     (WINAPI *fn_BaseDumpAppcompatCache)(VOID);
typedef BOOL     (WINAPI *fn_BaseFlushAppcompatCache)(VOID);
typedef BOOL     (WINAPI *fn_ShimDumpCache)(HWND, HINSTANCE, LPCSTR, int);
typedef BOOL     (WINAPI *fn_ApphelpUpdateCacheEntry)(LPCWSTR, HANDLE, BOOL, BOOL);
typedef BOOL     (WINAPI *fn_SetPermLayers)(LPCWSTR, LPCWSTR, BOOL);
typedef BOOL     (WINAPI *fn_SetPermLayerState)(LPCWSTR, LPCWSTR, DWORD, BOOL, BOOL);

static void init_lookup(ZApphelpCacheLookup *req, WCHAR *path, HANDLE handle) {
    size_t chars = wcslen(path);
    req->ImageName.Length = (USHORT)(chars * sizeof(WCHAR));
    req->ImageName.MaximumLength = (USHORT)((chars + 1) * sizeof(WCHAR));
    req->ImageName.Buffer = path;
    req->ImageHandle = handle;
}

static HANDLE create_test_file(LPCWSTR path, DWORD share, const char *payload, DWORD len) {
    HANDLE h = CreateFileW(
        path,
        GENERIC_READ | GENERIC_WRITE,
        share,
        NULL,
        CREATE_ALWAYS,
        FILE_ATTRIBUTE_NORMAL,
        NULL
    );
    if (h == INVALID_HANDLE_VALUE) {
        return INVALID_HANDLE_VALUE;
    }
    DWORD written = 0;
    if (!WriteFile(h, payload, len, &written, NULL) || written != len) {
        CloseHandle(h);
        return INVALID_HANDLE_VALUE;
    }
    return h;
}

int main(void) {
    HMODULE nt  = GetModuleHandleW(L"ntdll.dll");
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE kb  = LoadLibraryA("kernelbase.dll");
    HMODULE app = LoadLibraryA("apphelp.dll");
    CHECK(nt != NULL && k32 != NULL && kb != NULL && app != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(app));

    LOAD(nt,  fn_NtApphelpCacheControl,   pNtApphelpCacheControl,   NtApphelpCacheControl);
    LOAD(k32, fn_BaseCheckAppcompatCache, pK32Check,                BaseCheckAppcompatCache);
    LOAD(k32, fn_BaseDumpAppcompatCache,  pK32Dump,                 BaseDumpAppcompatCache);
    LOAD(k32, fn_BaseFlushAppcompatCache, pK32Flush,                BaseFlushAppcompatCache);
    LOAD(kb,  fn_BaseCheckAppcompatCache, pKbCheck,                 BaseCheckAppcompatCache);
    LOAD(app, fn_ShimDumpCache,           pShimDumpCache,           ShimDumpCache);
    LOAD(app, fn_ApphelpUpdateCacheEntry, pApphelpUpdateCacheEntry, ApphelpUpdateCacheEntry);
    LOAD(app, fn_SetPermLayers, pSetPermLayers, SetPermLayers);
    LOAD(app, fn_SetPermLayerState, pSetPermLayerState, SetPermLayerState);

    CHECK(pNtApphelpCacheControl(APPHELP_SVC_FLUSH, NULL) == NT_STATUS_SUCCESS);

    /* Guard-page allocation: RW page followed immediately by PAGE_NOACCESS. */
    BYTE *guard_pages = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_pages != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    BYTE *rw_page = guard_pages;
    BYTE *noacc_page = guard_pages + PAGE_STRIDE;

    /* Unterminated UTF-16 characters flush against the PAGE_NOACCESS boundary. */
    WCHAR *straddle = (WCHAR *)(void *)(rw_page + PAGE_STRIDE - 8);
    straddle[0] = L'C';
    straddle[1] = L':';
    straddle[2] = L'\\';
    straddle[3] = L'X';

    /* Create isolated guest temp workspace and real executable fixtures. */
    WCHAR temp_root[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_root);
    CHECK(tlen > 0 && tlen < MAX_PATH - 64);
    while (tlen > 0 && (temp_root[tlen - 1] == L'\\' || temp_root[tlen - 1] == L'/')) {
        temp_root[--tlen] = L'\0';
    }

    WCHAR work_dir[MAX_PATH], sub_dir[MAX_PATH];
    WCHAR exe_a[MAX_PATH], exe_a_nt[MAX_PATH + 16], exe_a_ext[MAX_PATH + 16];
    WCHAR exe_a_dotdot[MAX_PATH + 16], exe_a_trail[MAX_PATH + 4];
    WCHAR exe_b[MAX_PATH], exe_excl[MAX_PATH], exe_missing[MAX_PATH];

    swprintf(work_dir, MAX_PATH, L"%ls\\c383_%lu", temp_root, (unsigned long)GetCurrentProcessId());
    swprintf(sub_dir, MAX_PATH, L"%ls\\sub", work_dir);
    (void)CreateDirectoryW(work_dir, NULL);
    (void)CreateDirectoryW(sub_dir, NULL);

    swprintf(exe_a,        MAX_PATH,      L"%ls\\alpha.exe", work_dir);
    swprintf(exe_a_nt,     MAX_PATH + 16, L"\\??\\%ls", exe_a);
    swprintf(exe_a_ext,    MAX_PATH + 16, L"\\\\?\\%ls", exe_a);
    swprintf(exe_a_dotdot, MAX_PATH + 16, L"%ls\\sub\\..\\alpha.exe", work_dir);
    swprintf(exe_a_trail,  MAX_PATH + 4,  L"%ls\\", exe_a);
    swprintf(exe_b,        MAX_PATH,      L"%ls\\beta.exe", work_dir);
    swprintf(exe_excl,     MAX_PATH,      L"%ls\\excl.exe", work_dir);
    swprintf(exe_missing,  MAX_PATH,      L"%ls\\missing.exe", work_dir);

    /* Ensure missing.exe genuinely does not exist. */
    (void)DeleteFileW(exe_missing);

    HANDLE fh_a = create_test_file(exe_a, FILE_SHARE_READ | FILE_SHARE_WRITE, "MZ-c383-a001", 12);
    HANDLE fh_b = create_test_file(exe_b, FILE_SHARE_READ | FILE_SHARE_WRITE, "MZ-c383-b002", 12);
    HANDLE fh_excl = create_test_file(exe_excl, 0, "MZ-c383-excl", 12);
    CHECK(fh_a != INVALID_HANDLE_VALUE && fh_b != INVALID_HANDLE_VALUE && fh_excl != INVALID_HANDLE_VALUE);

    /* Seed live kernel32 AppCompat cache with alpha and beta. */
    ZApphelpCacheLookup req_a, req_b, req_excl, req_missing;
    init_lookup(&req_a, exe_a_nt, fh_a);
    init_lookup(&req_b, exe_b, fh_b);
    init_lookup(&req_excl, exe_excl, fh_excl);
    init_lookup(&req_missing, exe_missing, INVALID_HANDLE_VALUE);

    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, &req_a) == NT_STATUS_SUCCESS);
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, &req_b) == NT_STATUS_SUCCESS);

    ULONG reason = 99u;
    CHECK(pK32Check(exe_a, fh_a, NULL, &reason) && reason == 0);
    CHECK(pKbCheck(exe_a, fh_a, NULL, &reason) && reason == 0);
    CHECK(pK32Check(exe_b, fh_b, NULL, &reason) && reason == 0);

    SetLastError(0x1020u);
    CHECK(pShimDumpCache(NULL, NULL, NULL, 0));
    CHECK(pK32Dump());
    CHECK(GetLastError() == 0x1020u);

    /* =========================================================================
       1. Negative flag check: 4th parameter (r9d != 0) returns FALSE immediately
          without mutating the cache, touching files, or changing LastError.
       ========================================================================= */
    SetLastError(0x1357u);
    CHECK(!pApphelpUpdateCacheEntry(exe_a, fh_a, TRUE, TRUE));
    CHECK(!pApphelpUpdateCacheEntry(exe_a, fh_a, FALSE, TRUE));
    CHECK(!pApphelpUpdateCacheEntry(exe_a, INVALID_HANDLE_VALUE, TRUE, 5));
    CHECK(!pApphelpUpdateCacheEntry(NULL, NULL, TRUE, TRUE));
    CHECK(!pApphelpUpdateCacheEntry((LPCWSTR)(void *)noacc_page, fh_a, TRUE, TRUE));
    CHECK(GetLastError() == 0x1357u);
    CHECK(pK32Check(exe_a, fh_a, NULL, &reason) && reason == 0);

    /* =========================================================================
       2. Negative path, guard-page, handle-type, and cross-file identity checks.
       ========================================================================= */
    HANDLE h_event = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(h_event != NULL);
    HANDLE h_dir = CreateFileW(
        work_dir,
        GENERIC_READ,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        NULL,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS,
        NULL
    );
    CHECK(h_dir != INVALID_HANDLE_VALUE);

    SetLastError(0x2468u);
    CHECK(!pApphelpUpdateCacheEntry(NULL, fh_a, TRUE, FALSE));
    CHECK(!pApphelpUpdateCacheEntry(L"", fh_a, TRUE, FALSE));
    CHECK(!pApphelpUpdateCacheEntry(L"   ", fh_a, TRUE, FALSE));
    CHECK(!pApphelpUpdateCacheEntry(exe_a_trail, fh_a, TRUE, FALSE));
    CHECK(!pApphelpUpdateCacheEntry(L"\\\\.\\PhysicalDrive0", INVALID_HANDLE_VALUE, TRUE, FALSE));
    CHECK(!pApphelpUpdateCacheEntry(L"NUL", INVALID_HANDLE_VALUE, TRUE, FALSE));
    CHECK(!pApphelpUpdateCacheEntry((LPCWSTR)(void *)noacc_page, fh_a, TRUE, FALSE));
    CHECK(!pApphelpUpdateCacheEntry(straddle, fh_a, TRUE, FALSE));
    CHECK(!pApphelpUpdateCacheEntry(exe_a, (HANDLE)(uintptr_t)0xDEADu, TRUE, FALSE));
    CHECK(!pApphelpUpdateCacheEntry(exe_a, h_event, TRUE, FALSE));
    CHECK(!pApphelpUpdateCacheEntry(exe_a, h_dir, TRUE, FALSE));
    CHECK(!pApphelpUpdateCacheEntry(work_dir, INVALID_HANDLE_VALUE, TRUE, FALSE));
    /* Cross-file identity mismatch: alpha path paired with beta handle. */
    CHECK(!pApphelpUpdateCacheEntry(exe_a, fh_b, TRUE, FALSE));
    CHECK(GetLastError() == 0x2468u);

    CHECK(CloseHandle(h_dir));
    CHECK(CloseHandle(h_event));

    /* Both alpha and beta remain live in the AppCompat cache. */
    CHECK(pK32Check(exe_a, fh_a, NULL, &reason) && reason == 0);
    CHECK(pK32Check(exe_b, fh_b, NULL, &reason) && reason == 0);

    /* =========================================================================
       3. Non-existent file with a name-only cache entry cannot be evicted.
       ========================================================================= */
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, &req_missing) == NT_STATUS_SUCCESS);
    CHECK(pK32Check(exe_missing, INVALID_HANDLE_VALUE, NULL, &reason) && reason == 0);
    CHECK(!pApphelpUpdateCacheEntry(exe_missing, INVALID_HANDLE_VALUE, TRUE, FALSE));
    CHECK(!pApphelpUpdateCacheEntry(exe_missing, NULL, TRUE, FALSE));
    CHECK(!pApphelpUpdateCacheEntry(exe_missing, fh_a, TRUE, FALSE));
    CHECK(pK32Check(exe_missing, INVALID_HANDLE_VALUE, NULL, &reason) && reason == 0);

    /* =========================================================================
       4. Positive eviction: unaligned odd-offset `\??\` path + borrowed handle.
       ========================================================================= */
    size_t nt_bytes = (wcslen(exe_a_nt) + 1) * sizeof(WCHAR);
    BYTE odd_nt[(MAX_PATH + 16) * sizeof(WCHAR) + 2];
    memset(odd_nt, 0xAA, sizeof(odd_nt));
    memcpy(odd_nt + 1, exe_a_nt, nt_bytes);

    SetLastError(0x369Cu);
    CHECK(pApphelpUpdateCacheEntry((LPCWSTR)(void *)(odd_nt + 1), fh_a, TRUE, FALSE));
    CHECK(GetLastError() == 0x369Cu);
    CHECK(odd_nt[0] == 0xAA && odd_nt[1 + nt_bytes] == 0xAA);

    /* Caller handle must stay open (`bOwnHandle = 0`). */
    LARGE_INTEGER fsize;
    fsize.QuadPart = 0;
    CHECK(GetFileSizeEx(fh_a, &fsize) && fsize.QuadPart == 12);

    /* Eviction observed by BaseCheckAppcompatCache (k32/kb), Lookup, and Dump. */
    CHECK(!pK32Check(exe_a, fh_a, NULL, &reason) && reason == 1);
    CHECK(!pKbCheck(exe_a, fh_a, NULL, &reason) && reason == 1);
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_LOOKUP, &req_a) == NT_STATUS_NOT_FOUND);
    CHECK(!pApphelpUpdateCacheEntry(exe_a, fh_a, TRUE, FALSE));
    CHECK(pK32Check(exe_b, fh_b, NULL, &reason) && reason == 0);
    CHECK(pShimDumpCache(NULL, NULL, NULL, 0));

    /* =========================================================================
       5. Positive flag check: 3rd parameter (r8d == FALSE) is ignored on Win10/11
          when 4th parameter (r9d) is FALSE, so removal still succeeds.
       ========================================================================= */
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, &req_a) == NT_STATUS_SUCCESS);
    CHECK(pK32Check(exe_a, fh_a, NULL, &reason) && reason == 0);
    CHECK(pApphelpUpdateCacheEntry(exe_a, fh_a, FALSE, FALSE));
    CHECK(!pK32Check(exe_a, fh_a, NULL, &reason) && reason == 1);

    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, &req_a) == NT_STATUS_SUCCESS);
    CHECK(!pSetPermLayers(exe_a, NULL, FALSE));
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_LOOKUP, &req_a) == NT_STATUS_SUCCESS);
    CHECK(pSetPermLayers(exe_a, L"WIN7RTM", FALSE));
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_LOOKUP, &req_a) == NT_STATUS_NOT_FOUND);
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, &req_a) == NT_STATUS_SUCCESS);
    CHECK(pSetPermLayerState(exe_a, L"WIN7RTM", 0, FALSE, FALSE));
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_LOOKUP, &req_a) == NT_STATUS_NOT_FOUND);

    /* =========================================================================
       6. Positive sentinel handles (INVALID_HANDLE_VALUE / NULL): internal open
          + close across `\\?\`, `sub\..\`, and relative paths.
       ========================================================================= */
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, &req_a) == NT_STATUS_SUCCESS);
    CHECK(pApphelpUpdateCacheEntry(exe_a_ext, INVALID_HANDLE_VALUE, TRUE, FALSE));
    CHECK(!pK32Check(exe_a, fh_a, NULL, &reason) && reason == 1);

    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, &req_a) == NT_STATUS_SUCCESS);
    CHECK(pApphelpUpdateCacheEntry(exe_a_dotdot, NULL, FALSE, FALSE));
    CHECK(!pK32Check(exe_a, fh_a, NULL, &reason) && reason == 1);

    WCHAR saved_cwd[MAX_PATH];
    DWORD cwd_len = GetCurrentDirectoryW(MAX_PATH, saved_cwd);
    CHECK(cwd_len > 0 && cwd_len < MAX_PATH);
    CHECK(SetCurrentDirectoryW(work_dir));
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, &req_a) == NT_STATUS_SUCCESS);
    CHECK(pApphelpUpdateCacheEntry(L"alpha.exe", INVALID_HANDLE_VALUE, TRUE, FALSE));
    CHECK(!pK32Check(exe_a, fh_a, NULL, &reason) && reason == 1);
    CHECK(SetCurrentDirectoryW(saved_cwd));

    /* =========================================================================
       7. Exclusive-open file: sentinel handle fails (sharing violation), while
          caller's own matching handle succeeds and evicts.
       ========================================================================= */
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, &req_excl) == NT_STATUS_SUCCESS);
    CHECK(pK32Check(exe_excl, fh_excl, NULL, &reason) && reason == 0);
    CHECK(!pApphelpUpdateCacheEntry(exe_excl, INVALID_HANDLE_VALUE, TRUE, FALSE));
    CHECK(pK32Check(exe_excl, fh_excl, NULL, &reason) && reason == 0);
    CHECK(pApphelpUpdateCacheEntry(exe_excl, fh_excl, TRUE, FALSE));
    CHECK(!pK32Check(exe_excl, fh_excl, NULL, &reason) && reason == 1);

    /* =========================================================================
       8. Closed handle fails without evicting beta; valid handle evicts beta.
       ========================================================================= */
    CHECK(CloseHandle(fh_a));
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, &req_a) == NT_STATUS_INVALID_HANDLE);
    CHECK(!pApphelpUpdateCacheEntry(exe_b, fh_a, TRUE, FALSE));
    CHECK(pK32Check(exe_b, fh_b, NULL, &reason) && reason == 0);
    CHECK(pApphelpUpdateCacheEntry(exe_b, fh_b, TRUE, FALSE));
    CHECK(!pK32Check(exe_b, fh_b, NULL, &reason) && reason == 1);

    CHECK(pShimDumpCache(NULL, NULL, NULL, 0));
    CHECK(pK32Flush());
    CHECK(!pK32Check(exe_missing, INVALID_HANDLE_VALUE, NULL, &reason) && reason == 1);

    /* Cleanup handles, guard pages, temporary files, and loaded modules. */
    CHECK(CloseHandle(fh_b));
    CHECK(CloseHandle(fh_excl));
    CHECK(DeleteFileW(exe_a));
    CHECK(DeleteFileW(exe_b));
    CHECK(DeleteFileW(exe_excl));
    CHECK(RemoveDirectoryW(sub_dir));
    CHECK(RemoveDirectoryW(work_dir));
    CHECK(VirtualFree(guard_pages, 0, MEM_RELEASE));

    CHECK(FreeLibrary(app));
    CHECK(FreeLibrary(kb));

    puts("PASS zero_cache383");
    return 0;
}
