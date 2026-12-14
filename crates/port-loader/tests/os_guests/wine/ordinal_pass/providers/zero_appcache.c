// Win64 guest test for NtApphelpCacheControl, BaseCheckAppcompatCache,
// BaseDumpAppcompatCache (kernel32/kernelbase), and apphelp!ShimDumpCache.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef LONG NTSTATUS;

typedef struct {
    USHORT Length;
    USHORT MaximumLength;
    PWSTR  Buffer;
} UNICODE_STR;

typedef struct {
    UNICODE_STR ImageName;
    HANDLE      ImageHandle;
} APPHELP_CACHE_LOOKUP;

_Static_assert(sizeof(UNICODE_STR) == 16, "Win64 UNICODE_STRING size");
_Static_assert(sizeof(APPHELP_CACHE_LOOKUP) == 24, "Win64 APPHELP_CACHE_SERVICE_LOOKUP size");
_Static_assert(offsetof(APPHELP_CACHE_LOOKUP, ImageHandle) == 16, "ImageHandle offset");

#define APPHELP_SVC_LOOKUP   0u
#define APPHELP_SVC_REMOVE   1u
#define APPHELP_SVC_UPDATE   2u
#define APPHELP_SVC_FLUSH    3u
#define APPHELP_SVC_DUMP     4u
#define APPHELP_DBG_READ     0x100u
#define APPHELP_DBG_WRITE    0x101u

#define NT_STATUS_SUCCESS           ((NTSTATUS)0x00000000L)
#define NT_STATUS_NOT_IMPLEMENTED   ((NTSTATUS)0xC0000002L)
#define NT_STATUS_INVALID_HANDLE    ((NTSTATUS)0xC0000008L)
#define NT_STATUS_INVALID_PARAMETER ((NTSTATUS)0xC000000DL)
#define NT_STATUS_NOT_FOUND         ((NTSTATUS)0xC0000225L)

typedef NTSTATUS (WINAPI *NtApphelpCacheControlFn)(ULONG, PVOID);
typedef BOOL (WINAPI *BaseCheckAppcompatCacheFn)(LPCWSTR, HANDLE, LPCWSTR, PULONG);
typedef BOOL (WINAPI *BaseDumpAppcompatCacheFn)(VOID);
typedef BOOL (WINAPI *BaseFlushAppcompatCacheFn)(VOID);
typedef BOOL (WINAPI *ShimDumpCacheFn)(HWND, HINSTANCE, LPCSTR, int);
typedef BOOL (WINAPI *SdbSetPermLayerKeysFn)(LPCWSTR, LPCWSTR, BOOL);
typedef LSTATUS (WINAPI *RegCreateKeyExWFn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD
);
typedef LSTATUS (WINAPI *RegSetValueExWFn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *RegDeleteValueWFn)(HKEY, LPCWSTR);
typedef LSTATUS (WINAPI *RegCloseKeyFn)(HKEY);

static void init_lookup(APPHELP_CACHE_LOOKUP *req, WCHAR *path, HANDLE handle) {
    size_t chars = wcslen(path);
    req->ImageName.Length = (USHORT)(chars * sizeof(WCHAR));
    req->ImageName.MaximumLength = (USHORT)((chars + 1) * sizeof(WCHAR));
    req->ImageName.Buffer = path;
    req->ImageHandle = handle;
}

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE kb = LoadLibraryA("kernelbase.dll");
    HMODULE app = LoadLibraryA("apphelp.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(nt && k32 && kb && app && adv);

    NtApphelpCacheControlFn pNtApphelpCacheControl =
        (NtApphelpCacheControlFn)(void *)GetProcAddress(nt, "NtApphelpCacheControl");
    BaseCheckAppcompatCacheFn pK32Check =
        (BaseCheckAppcompatCacheFn)(void *)GetProcAddress(k32, "BaseCheckAppcompatCache");
    BaseDumpAppcompatCacheFn pK32Dump =
        (BaseDumpAppcompatCacheFn)(void *)GetProcAddress(k32, "BaseDumpAppcompatCache");
    BaseFlushAppcompatCacheFn pK32Flush =
        (BaseFlushAppcompatCacheFn)(void *)GetProcAddress(k32, "BaseFlushAppcompatCache");
    BaseCheckAppcompatCacheFn pKbCheck =
        (BaseCheckAppcompatCacheFn)(void *)GetProcAddress(kb, "BaseCheckAppcompatCache");
    BaseDumpAppcompatCacheFn pKbDump =
        (BaseDumpAppcompatCacheFn)(void *)GetProcAddress(kb, "BaseDumpAppcompatCache");
    BaseFlushAppcompatCacheFn pKbFlush =
        (BaseFlushAppcompatCacheFn)(void *)GetProcAddress(kb, "BaseFlushAppcompatCache");
    ShimDumpCacheFn pShimDumpCache =
        (ShimDumpCacheFn)(void *)GetProcAddress(app, "ShimDumpCache");
    SdbSetPermLayerKeysFn pSdbSetPermLayerKeys =
        (SdbSetPermLayerKeysFn)(void *)GetProcAddress(app, "SdbSetPermLayerKeys");
    RegCreateKeyExWFn pRegCreateKeyExW =
        (RegCreateKeyExWFn)(void *)GetProcAddress(adv, "RegCreateKeyExW");
    RegSetValueExWFn pRegSetValueExW =
        (RegSetValueExWFn)(void *)GetProcAddress(adv, "RegSetValueExW");
    RegDeleteValueWFn pRegDeleteValueW =
        (RegDeleteValueWFn)(void *)GetProcAddress(adv, "RegDeleteValueW");
    RegCloseKeyFn pRegCloseKey =
        (RegCloseKeyFn)(void *)GetProcAddress(adv, "RegCloseKey");

    CHECK(pNtApphelpCacheControl && pK32Check && pK32Dump && pK32Flush);
    CHECK(pKbCheck && pKbDump && pKbFlush);
    CHECK(pShimDumpCache && pSdbSetPermLayerKeys);
    CHECK(pRegCreateKeyExW && pRegSetValueExW && pRegDeleteValueW && pRegCloseKey);

    CHECK(pNtApphelpCacheControl(APPHELP_SVC_FLUSH, NULL) == NT_STATUS_SUCCESS);

    /* Create a temporary guest executable file for file-stamped cache checks. */
    WCHAR temp_dir[MAX_PATH], exe_dos[MAX_PATH], exe_nt[MAX_PATH + 8];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH);
    CHECK(GetTempFileNameW(temp_dir, L"apc", 0, exe_dos));
    swprintf(exe_nt, MAX_PATH + 8, L"\\??\\%s", exe_dos);

    HANDLE fh = CreateFileW(
        exe_dos,
        GENERIC_READ | GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        NULL,
        CREATE_ALWAYS,
        FILE_ATTRIBUTE_NORMAL,
        NULL
    );
    CHECK(fh != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    CHECK(WriteFile(fh, "MZ-appcache-v1", 14, &written, NULL) && written == 14);

    /* 1. Unaligned NtApphelpCacheControl Update/Lookup + kernel32/kernelbase Check. */
    APPHELP_CACHE_LOOKUP req;
    init_lookup(&req, exe_nt, fh);
    BYTE req_raw[sizeof(req) + 2];
    req_raw[0] = 0xAA;
    req_raw[sizeof(req) + 1] = 0xBB;
    memcpy(req_raw + 1, &req, sizeof(req));

    CHECK(pNtApphelpCacheControl(APPHELP_SVC_LOOKUP, req_raw + 1) == NT_STATUS_NOT_FOUND);
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, req_raw + 1) == NT_STATUS_SUCCESS);
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_LOOKUP, req_raw + 1) == NT_STATUS_SUCCESS);
    CHECK(req_raw[0] == 0xAA && req_raw[sizeof(req) + 1] == 0xBB);

    BYTE reason_raw[6];
    memset(reason_raw, 0x55, sizeof(reason_raw));
    PULONG unaligned_reason = (PULONG)(void *)(reason_raw + 1);

    SetLastError(0x1357u);
    CHECK(pK32Check(exe_dos, fh, NULL, unaligned_reason));
    ULONG reason_val = 0xFFFFu;
    memcpy(&reason_val, reason_raw + 1, sizeof(reason_val));
    CHECK(reason_val == 0 && reason_raw[0] == 0x55 && reason_raw[5] == 0x55);
    CHECK(GetLastError() == 0x1357u);

    CHECK(pKbCheck(exe_dos, fh, NULL, &reason_val) && reason_val == 0);

    /* 2. Dump entry points succeed without evicting cache or clobbering LastError. */
    SetLastError(0x2468u);
    CHECK(pK32Dump());
    CHECK(pKbDump());
    CHECK(pShimDumpCache(NULL, NULL, NULL, 0));
    CHECK(GetLastError() == 0x2468u);
    CHECK(pK32Check(exe_dos, fh, NULL, &reason_val) && reason_val == 0);

    /* 3. Modifying file size invalidates cached file stamp. */
    CHECK(WriteFile(fh, "-modified-bytes", 15, &written, NULL) && written == 15);
    CHECK(!pK32Check(exe_dos, fh, NULL, &reason_val) && reason_val == 1);
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_LOOKUP, req_raw + 1) == NT_STATUS_NOT_FOUND);

    /* 4. Re-cache then flush via BaseFlushAppcompatCache; verify invalidation. */
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, req_raw + 1) == NT_STATUS_SUCCESS);
    CHECK(pK32Check(exe_dos, fh, NULL, &reason_val) && reason_val == 0);
    CHECK(pKbFlush());
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_LOOKUP, req_raw + 1) == NT_STATUS_NOT_FOUND);
    CHECK(!pK32Check(exe_dos, fh, NULL, &reason_val) && reason_val == 1);

    /* 5. Remove transitions from STATUS_SUCCESS to STATUS_NOT_FOUND. */
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, req_raw + 1) == NT_STATUS_SUCCESS);
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_REMOVE, req_raw + 1) == NT_STATUS_SUCCESS);
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_REMOVE, req_raw + 1) == NT_STATUS_NOT_FOUND);

    /* 6. Environment __COMPAT_LAYER bypasses without eviction; empty value does not bypass. */
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, req_raw + 1) == NT_STATUS_SUCCESS);
    static const WCHAR env_bypass[] = L"FOO=1\0__COMPAT_LAYER=WINXPSP3\0";
    static const WCHAR env_empty[]  = L"FOO=1\0__COMPAT_LAYER=   \0";
    CHECK(!pK32Check(exe_dos, fh, env_bypass, &reason_val) && reason_val == 2);
    CHECK(pK32Check(exe_dos, fh, env_empty, &reason_val) && reason_val == 0);

    /* 7. Permanent layer in apphelp excludes and evicts the cache entry. */
    CHECK(pSdbSetPermLayerKeys(exe_dos, L"WINXPSP3", FALSE));
    CHECK(!pK32Check(exe_dos, fh, NULL, &reason_val) && reason_val == 1);
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_LOOKUP, req_raw + 1) == NT_STATUS_NOT_FOUND);
    CHECK(pSdbSetPermLayerKeys(exe_dos, L"", FALSE));

    /* 8. Guest registry AppCompatFlags\Layers exclusion also evicts the entry. */
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, req_raw + 1) == NT_STATUS_SUCCESS);
    HKEY hkey = NULL;
    CHECK(pRegCreateKeyExW(
        HKEY_CURRENT_USER,
        L"Software\\Microsoft\\Windows NT\\CurrentVersion\\AppCompatFlags\\Layers",
        0,
        NULL,
        0,
        KEY_SET_VALUE | KEY_QUERY_VALUE,
        NULL,
        &hkey,
        NULL
    ) == ERROR_SUCCESS);
    static const WCHAR reg_layer[] = L"RUNASADMIN";
    CHECK(pRegSetValueExW(
        hkey,
        exe_dos,
        0,
        REG_SZ,
        (const BYTE *)reg_layer,
        (DWORD)sizeof(reg_layer)
    ) == ERROR_SUCCESS);
    CHECK(!pKbCheck(exe_dos, fh, NULL, &reason_val) && reason_val == 1);
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_LOOKUP, req_raw + 1) == NT_STATUS_NOT_FOUND);
    CHECK(pRegDeleteValueW(hkey, exe_dos) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(hkey) == ERROR_SUCCESS);

    /* 9. Closed handle fails Update with STATUS_INVALID_HANDLE without inserting. */
    CHECK(CloseHandle(fh));
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, req_raw + 1) == NT_STATUS_INVALID_HANDLE);
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_LOOKUP, req_raw + 1) == NT_STATUS_NOT_FOUND);

    /* 10. Name-only entry (INVALID_HANDLE_VALUE) roundtrips cleanly. */
    APPHELP_CACHE_LOOKUP name_only;
    init_lookup(&name_only, exe_dos, INVALID_HANDLE_VALUE);
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, &name_only) == NT_STATUS_SUCCESS);
    CHECK(pK32Check(exe_dos, INVALID_HANDLE_VALUE, NULL, &reason_val) && reason_val == 0);
    CHECK(pK32Flush());
    CHECK(!pK32Check(exe_dos, INVALID_HANDLE_VALUE, NULL, &reason_val) && reason_val == 1);

    /* 11. Negative parameter validation for NtApphelpCacheControl and BaseCheckAppcompatCache. */
    CHECK(pNtApphelpCacheControl(99u, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtApphelpCacheControl(APPHELP_DBG_READ, NULL) == NT_STATUS_NOT_IMPLEMENTED);
    CHECK(pNtApphelpCacheControl(APPHELP_DBG_WRITE, NULL) == NT_STATUS_NOT_IMPLEMENTED);
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_LOOKUP, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_REMOVE, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, NULL) == NT_STATUS_INVALID_PARAMETER);

    APPHELP_CACHE_LOOKUP malformed;
    memset(&malformed, 0, sizeof(malformed));
    malformed.ImageName.Length = 3;
    malformed.ImageName.MaximumLength = 4;
    malformed.ImageName.Buffer = exe_dos;
    malformed.ImageHandle = INVALID_HANDLE_VALUE;
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_LOOKUP, &malformed) == NT_STATUS_INVALID_PARAMETER);

    malformed.ImageName.Length = 8;
    malformed.ImageName.MaximumLength = 4;
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, &malformed) == NT_STATUS_INVALID_PARAMETER);

    malformed.ImageName.Length = 4;
    malformed.ImageName.MaximumLength = 4;
    malformed.ImageName.Buffer = NULL;
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_REMOVE, &malformed) == NT_STATUS_INVALID_PARAMETER);

    SetLastError(0);
    CHECK(!pK32Check(NULL, INVALID_HANDLE_VALUE, NULL, &reason_val));
    CHECK(reason_val == 1 && GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(!pK32Check(L"", INVALID_HANDLE_VALUE, NULL, &reason_val));
    CHECK(reason_val == 1 && GetLastError() == ERROR_INVALID_PARAMETER);

    /* Cleanup temp file and loaded DLL references. */
    CHECK(DeleteFileW(exe_dos));
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(app));
    CHECK(FreeLibrary(kb));

    puts("PASS zero_appcache");
    return 0;
}
