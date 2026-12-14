// Dynamic Win64 guest test for retail-verified kernel32.dll exports:
//   BaseUpdateAppcompatCache (#75, RVA 0x5ace0 / worker 0x77f90)
//   SetVDMCurrentDirectories (#1460, RVA 0x600d0)
//   GetVDMCurrentDirectories (#842, RVA 0x5fab0)
//   ExitVDM (#387, RVA 0x54470)
//   RegisterWowBaseHandlers (#1245, RVA 0x59650, invoked via GlobalFree)
// Cross-checks unaligned guest memory, guard pages, executable callback slot
// validation & lifetime retirement, live provider interop, and withheld stub
// presence for the 14 omitted console/VDM/AppcompatCache exports.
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

#define NT_STATUS_SUCCESS   ((NTSTATUS)0x00000000L)
#define NT_STATUS_NOT_FOUND ((NTSTATUS)0xC0000225L)

typedef NTSTATUS (WINAPI *fn_NtApphelpCacheControl)(ULONG, PVOID);
typedef BOOL (WINAPI *fn_BaseCheckAppcompatCache)(LPCWSTR, HANDLE, LPCWSTR, PULONG);
typedef BOOL (WINAPI *fn_BaseUpdateAppcompatCache)(LPCWSTR, HANDLE, BOOL);
typedef BOOL (WINAPI *fn_SetVDMCurrentDirectories)(DWORD, LPSTR);
typedef DWORD (WINAPI *fn_GetVDMCurrentDirectories)(DWORD, LPSTR);
typedef VOID (WINAPI *fn_ExitVDM)(BOOL, ULONG);
typedef VOID (WINAPI *fn_RegisterWowBaseHandlers)(const void *);

static volatile LONG g_wow_cb_calls = 0;
static HGLOBAL volatile g_wow_last_handle = NULL;
static HGLOBAL volatile g_wow_suppress_handle = NULL;

static BOOL WINAPI wow_global_free_cb(HGLOBAL hMem) {
    InterlockedIncrement(&g_wow_cb_calls);
    g_wow_last_handle = hMem;
    if (g_wow_suppress_handle != NULL && hMem == g_wow_suppress_handle) {
        return FALSE;
    }
    return TRUE;
}

static void init_lookup(ZApphelpCacheLookup *req, WCHAR *path, HANDLE handle) {
    size_t chars = wcslen(path);
    req->ImageName.Length = (USHORT)(chars * sizeof(WCHAR));
    req->ImageName.MaximumLength = (USHORT)((chars + 1) * sizeof(WCHAR));
    req->ImageName.Buffer = path;
    req->ImageHandle = handle;
}

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    CHECK(nt != NULL && k32 != NULL && is_port_builtin(k32));

    LOAD(nt, fn_NtApphelpCacheControl, pNtApphelpCacheControl, NtApphelpCacheControl);
    LOAD(k32, fn_BaseCheckAppcompatCache, pBaseCheckAppcompatCache, BaseCheckAppcompatCache);
    LOAD(k32, fn_BaseUpdateAppcompatCache, pBaseUpdateAppcompatCache, BaseUpdateAppcompatCache);
    LOAD(k32, fn_SetVDMCurrentDirectories, pSetVDMCurrentDirectories, SetVDMCurrentDirectories);
    LOAD(k32, fn_GetVDMCurrentDirectories, pGetVDMCurrentDirectories, GetVDMCurrentDirectories);
    LOAD(k32, fn_ExitVDM, pExitVDM, ExitVDM);
    LOAD(k32, fn_RegisterWowBaseHandlers, pRegisterWowBaseHandlers, RegisterWowBaseHandlers);

    /* Console, VDM and cache exports must stay discoverable. */
    const char *withheld[] = {
        "BaseCleanupAppcompatCache",
        "BaseCleanupAppcompatCacheSupport",
        "BaseInitAppcompatCache",
        "BaseInitAppcompatCacheSupport",
        "ConsoleSubst",
        "GetNextVDMCommand",
        "InvalidateConsoleDIBits",
        "RegisterConsoleOS2",
        "RegisterWowExec",
        "SetConsoleCursor",
        "SetConsoleLocalEUDC",
        "SetConsoleOS2OemFormat",
        "SetLastConsoleEventActive",
        "VDMOperationStarted",
    };
    for (size_t i = 0; i < sizeof(withheld) / sizeof(withheld[0]); i++) {
        FARPROC fp = GetProcAddress(k32, withheld[i]);
        CHECK(fp != NULL);
    }

    BYTE *guard_pages = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_pages != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_pages, PAGE_STRIDE, PAGE_READONLY, &old_prot));
    CHECK(VirtualProtect(guard_pages + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    BYTE *ro_page = guard_pages;
    BYTE *noacc_page = guard_pages + PAGE_STRIDE;

    /* =========================================================================
       1. BaseUpdateAppcompatCache (interop with NtApphelpCacheControl & BaseCheckAppcompatCache)
       ========================================================================= */
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_FLUSH, NULL) == NT_STATUS_SUCCESS);

    WCHAR temp_dir[MAX_PATH], exe_dos[MAX_PATH], exe_nt[MAX_PATH + 8];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH);
    CHECK(GetTempFileNameW(temp_dir, L"k50", 0, exe_dos));
    swprintf(exe_nt, MAX_PATH + 8, L"\\??\\%s", exe_dos);

    HANDLE fh = CreateFileW(
        exe_dos,
        GENERIC_READ | GENERIC_WRITE,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        NULL,
        CREATE_ALWAYS,
        FILE_ATTRIBUTE_NORMAL,
        NULL);
    CHECK(fh != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    CHECK(WriteFile(fh, "MZ-k32-50", 9, &written, NULL) && written == 9);

    ZApphelpCacheLookup req;
    init_lookup(&req, exe_nt, fh);
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, &req) == NT_STATUS_SUCCESS);

    ULONG reason = 99u;
    CHECK(pBaseCheckAppcompatCache(exe_dos, fh, NULL, &reason) && reason == 0);

    /* bRemove == FALSE returns FALSE without evicting or changing LastError. */
    SetLastError(0x1357u);
    CHECK(!pBaseUpdateAppcompatCache(exe_dos, fh, FALSE));
    CHECK(GetLastError() == 0x1357u);
    CHECK(pBaseCheckAppcompatCache(exe_dos, fh, NULL, &reason) && reason == 0);

    /* Bogus non-sentinel handle returns FALSE without evicting. */
    CHECK(!pBaseUpdateAppcompatCache(exe_dos, (HANDLE)(uintptr_t)0xDEADu, TRUE));
    CHECK(pBaseCheckAppcompatCache(exe_dos, fh, NULL, &reason) && reason == 0);

    /* Unaligned odd-offset UTF-16 path with bRemove == TRUE evicts the live entry. */
    size_t nt_bytes = (wcslen(exe_nt) + 1) * sizeof(WCHAR);
    BYTE odd_path[(MAX_PATH + 8) * sizeof(WCHAR) + 2];
    memset(odd_path, 0xAA, sizeof(odd_path));
    memcpy(odd_path + 1, exe_nt, nt_bytes);

    SetLastError(0x2468u);
    CHECK(pBaseUpdateAppcompatCache((LPCWSTR)(void *)(odd_path + 1), fh, TRUE));
    CHECK(GetLastError() == 0x2468u);
    CHECK(odd_path[0] == 0xAA && odd_path[1 + nt_bytes] == 0xAA);
    CHECK(!pBaseCheckAppcompatCache(exe_dos, fh, NULL, &reason) && reason == 1);
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_LOOKUP, &req) == NT_STATUS_NOT_FOUND);
    CHECK(!pBaseUpdateAppcompatCache(exe_dos, fh, TRUE));

    /* Name-only entry removed with INVALID_HANDLE_VALUE and NULL. */
    ZApphelpCacheLookup name_req;
    init_lookup(&name_req, exe_dos, INVALID_HANDLE_VALUE);
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, &name_req) == NT_STATUS_SUCCESS);
    CHECK(pBaseUpdateAppcompatCache(exe_dos, INVALID_HANDLE_VALUE, TRUE));
    CHECK(pNtApphelpCacheControl(APPHELP_SVC_UPDATE, &name_req) == NT_STATUS_SUCCESS);
    CHECK(pBaseUpdateAppcompatCache(exe_dos, NULL, TRUE));

    /* Invalid / guarded paths return FALSE safely. */
    CHECK(!pBaseUpdateAppcompatCache(NULL, fh, TRUE));
    CHECK(!pBaseUpdateAppcompatCache(L"", fh, TRUE));
    CHECK(!pBaseUpdateAppcompatCache((LPCWSTR)(void *)noacc_page, fh, TRUE));

    CHECK(CloseHandle(fh));
    CHECK(DeleteFileW(exe_dos));

    /* =========================================================================
       2. SetVDMCurrentDirectories, GetVDMCurrentDirectories & ExitVDM
       ========================================================================= */
    CHECK(FreeConsole());
    char probe[16] = "C=\\\0";
    SetLastError(0);
    CHECK(!pSetVDMCurrentDirectories(4, probe) && GetLastError() == ERROR_INVALID_PARAMETER);
    SetLastError(0);
    CHECK(pGetVDMCurrentDirectories(sizeof(probe), probe) == 0
          && GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(AllocConsole());
    CHECK(pGetVDMCurrentDirectories(0, NULL) == 0);
    CHECK(pGetVDMCurrentDirectories(sizeof(probe), probe) == 0);

    /* Retail 0x18006012c: cch == 0 or lpszz == NULL is a TRUE no-op. */
    CHECK(pSetVDMCurrentDirectories(0, probe));
    CHECK(pSetVDMCurrentDirectories(4, NULL));
    CHECK(pGetVDMCurrentDirectories(0, NULL) == 0);

    static const char vdm_dirs[] = "C=C:\\DOS\0D=D:\\BIN\0";
    const DWORD vdm_len = (DWORD)sizeof(vdm_dirs); /* includes double NUL */
    BYTE odd_in[sizeof(vdm_dirs) + 2];
    memset(odd_in, 0x55, sizeof(odd_in));
    memcpy(odd_in + 1, vdm_dirs, vdm_len);
    CHECK(pSetVDMCurrentDirectories(vdm_len, (LPSTR)(odd_in + 1)));
    CHECK(odd_in[0] == 0x55 && odd_in[vdm_len + 1] == 0x55);

    /* Zero/null Set preserves stored directories. */
    CHECK(pSetVDMCurrentDirectories(0, (LPSTR)(odd_in + 1)));
    CHECK(pSetVDMCurrentDirectories(8, NULL));

    /* Size query & short buffer return required length + ERROR_INSUFFICIENT_BUFFER. */
    SetLastError(0);
    CHECK(pGetVDMCurrentDirectories(0, NULL) == vdm_len
          && GetLastError() == ERROR_INSUFFICIENT_BUFFER);

    BYTE short_buf[8];
    memset(short_buf, 0xCC, sizeof(short_buf));
    SetLastError(0);
    CHECK(pGetVDMCurrentDirectories(sizeof(short_buf), (LPSTR)short_buf) == vdm_len
          && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    for (size_t i = 0; i < sizeof(short_buf); i++) {
        CHECK(short_buf[i] == 0xCC);
    }

    /* Odd-aligned sufficient buffer receives exact bytes without touching sentinels. */
    BYTE odd_out[sizeof(vdm_dirs) + 2];
    memset(odd_out, 0xBB, sizeof(odd_out));
    CHECK(pGetVDMCurrentDirectories(vdm_len, (LPSTR)(odd_out + 1)) == vdm_len);
    CHECK(memcmp(odd_out + 1, vdm_dirs, vdm_len) == 0);
    CHECK(odd_out[0] == 0xBB && odd_out[vdm_len + 1] == 0xBB);

    /* Guard-page and oversize validation. */
    SetLastError(0);
    CHECK(pGetVDMCurrentDirectories(vdm_len, (LPSTR)ro_page) == 0
          && GetLastError() == ERROR_NOACCESS);
    SetLastError(0);
    CHECK(pGetVDMCurrentDirectories(vdm_len, (LPSTR)noacc_page) == 0
          && GetLastError() == ERROR_NOACCESS);
    SetLastError(0);
    CHECK(!pSetVDMCurrentDirectories(16, (LPSTR)noacc_page)
          && GetLastError() == ERROR_NOACCESS);
    SetLastError(0);
    CHECK(!pSetVDMCurrentDirectories(0x10000000u, (LPSTR)(odd_in + 1))
          && GetLastError() == ERROR_NOT_ENOUGH_MEMORY);

    /* ExitVDM(TRUE, task) preserves DOS VDM dirs & LastError; ExitVDM(FALSE, 0) clears them. */
    SetLastError(0x3141u);
    pExitVDM(TRUE, 1u);
    CHECK(GetLastError() == 0x3141u);
    CHECK(pGetVDMCurrentDirectories(0, NULL) == vdm_len);

    SetLastError(0x5926u);
    pExitVDM(FALSE, 0u);
    CHECK(GetLastError() == 0x5926u);
    CHECK(pGetVDMCurrentDirectories(0, NULL) == 0);

    CHECK(FreeConsole());

    /* =========================================================================
       3. RegisterWowBaseHandlers (live GlobalFree hook + executable slot checks)
       ========================================================================= */
    HGLOBAL h1 = GlobalAlloc(GMEM_MOVEABLE, 64);
    CHECK(h1 != NULL && GlobalSize(h1) == 64);
    void *p1 = GlobalLock(h1);
    CHECK(p1 != NULL);
    memcpy(p1, "WOW-TEST", 9);
    CHECK(GlobalUnlock(h1) == 0 && GetLastError() == NO_ERROR);

    g_wow_cb_calls = 0;
    g_wow_last_handle = NULL;
    g_wow_suppress_handle = h1;
    pRegisterWowBaseHandlers((const void *)wow_global_free_cb);

    /* Callback returns FALSE => GlobalFree returns NULL and leaves h1 allocated. */
    CHECK(GlobalFree(h1) == NULL);
    CHECK(g_wow_cb_calls == 1 && g_wow_last_handle == h1);
    CHECK(GlobalSize(h1) == 64);
    p1 = GlobalLock(h1);
    CHECK(p1 != NULL && memcmp(p1, "WOW-TEST", 9) == 0);
    CHECK(GlobalUnlock(h1) == 0 && GetLastError() == NO_ERROR);

    /* Non-executable RW stack slot is rejected without replacing active handler. */
    BYTE rw_code[16];
    memset(rw_code, 0xC3, sizeof(rw_code));
    SetLastError(0);
    pRegisterWowBaseHandlers((const void *)rw_code);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    /* Callback returns TRUE => GlobalFree proceeds and actually frees h1. */
    g_wow_suppress_handle = NULL;
    CHECK(GlobalFree(h1) == NULL);
    CHECK(g_wow_cb_calls == 2 && g_wow_last_handle == h1);
    CHECK(GlobalSize(h1) == 0);

    /* NULL unregisters callback; subsequent GlobalFree does not invoke it. */
    pRegisterWowBaseHandlers(NULL);
    HGLOBAL h2 = GlobalAlloc(GMEM_MOVEABLE, 32);
    CHECK(h2 != NULL);
    CHECK(GlobalFree(h2) == NULL);
    CHECK(g_wow_cb_calls == 2);

    /* Dynamic executable slot accepted, then safely retired once de-executed/freed. */
    void *exec_slot = VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READ);
    CHECK(exec_slot != NULL);
    SetLastError(0);
    pRegisterWowBaseHandlers(exec_slot);
    CHECK(GetLastError() == 0);
    CHECK(VirtualProtect(exec_slot, PAGE_STRIDE, PAGE_READWRITE, &old_prot));
    CHECK(VirtualFree(exec_slot, 0, MEM_RELEASE));

    HGLOBAL h3 = GlobalAlloc(GMEM_MOVEABLE, 32);
    CHECK(h3 != NULL);
    CHECK(GlobalFree(h3) == NULL);
    CHECK(GlobalSize(h3) == 0);
    CHECK(g_wow_cb_calls == 2);

    pRegisterWowBaseHandlers(NULL);
    CHECK(VirtualFree(guard_pages, 0, MEM_RELEASE));

    puts("PASS zero_kernel32_50");
    return 0;
}
