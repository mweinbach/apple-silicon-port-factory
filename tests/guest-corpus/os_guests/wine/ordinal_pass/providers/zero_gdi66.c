// Verified Win64 dynamic guest test for win32u!NtGdiGetPhysicalMonitorFromTarget,
// win32u!NtGdiGetProcessSessionFonts backed by win32u/gdi66.rs.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

#define NT_STATUS_SUCCESS                          ((LONG)0x00000000L)
#define NT_STATUS_NOT_IMPLEMENTED                  ((LONG)0xC0000002L)
#define NT_STATUS_ACCESS_VIOLATION                 ((LONG)0xC0000005L)
#define NT_STATUS_INVALID_HANDLE                   ((LONG)0xC0000008L)
#define NT_STATUS_INVALID_PARAMETER                ((LONG)0xC000000DL)
#define NT_STATUS_ACCESS_DENIED                    ((LONG)0xC0000022L)
#define NT_STATUS_BUFFER_TOO_SMALL                 ((LONG)0xC0000023L)
#define NT_STATUS_OBJECT_TYPE_MISMATCH             ((LONG)0xC0000024L)
#define NT_STATUS_INTEGER_OVERFLOW                 ((LONG)0xC0000095L)
#define NT_STATUS_GRAPHICS_INVALID_VIDPN_TARGET    ((LONG)0xC01E0333L)

#ifndef QDC_ONLY_ACTIVE_PATHS
#define QDC_ONLY_ACTIVE_PATHS 2u
#endif
#ifndef FR_PRIVATE
#define FR_PRIVATE 0x10u
#endif
#ifndef PROCESS_DUP_HANDLE
#define PROCESS_DUP_HANDLE 0x0040u
#endif
#ifndef PROCESS_QUERY_LIMITED_INFORMATION
#define PROCESS_QUERY_LIMITED_INFORMATION 0x1000u
#endif

#define FLG_POOL_ENABLE_TAGGING 0x00000400u
#define GDI66_OBJECT_OWNER_CURRENT 0x80000002u
#define GDI66_FILE_GENERIC_READ 0x00120089u

typedef LONG  (WINAPI *GetPhysMonFromTargetFn)(uint64_t, DWORD, HANDLE *);
typedef LONG  (WINAPI *GetPhysMonDescFn)(HANDLE, DWORD, WCHAR *);
typedef LONG  (WINAPI *DestroyPhysMonFn)(HANDLE);
typedef LONG  (WINAPI *DdcciGetCapLenFn)(HANDLE, DWORD *);
typedef LONG  (WINAPI *GetDispCfgSizesFn)(DWORD, DWORD *, DWORD *);
typedef LONG  (WINAPI *QueryDispCfgFn)(DWORD, DWORD *, void *, DWORD *, void *, DWORD *);
typedef LONG  (WINAPI *GetProcSessionFontsFn)(HANDLE, HANDLE *, ULONG *, WCHAR *, ULONG *);

typedef LONG  (WINAPI *NtQueryObjectFn)(HANDLE, ULONG, void *, ULONG, ULONG *);

typedef HDC    (WINAPI *CreateCompatDcFn)(HDC);
typedef BOOL   (WINAPI *DeleteDcFn)(HDC);
typedef BOOL   (WINAPI *GetFontRealInfoFn)(HDC, DWORD *);
typedef BOOL   (WINAPI *GetFontFileInfoFn)(DWORD, DWORD, void *, SIZE_T, SIZE_T *);
typedef BOOL   (WINAPI *GetFontFileDataFn)(DWORD, DWORD, uint64_t, void *, SIZE_T);
typedef int    (WINAPI *AddFontResExWFn)(LPCWSTR, DWORD, PVOID);
typedef BOOL   (WINAPI *RemoveFontResExWFn)(LPCWSTR, DWORD, PVOID);
typedef HANDLE (WINAPI *AddFontMemResExFn)(const void *, DWORD, PVOID, DWORD *);
typedef BOOL   (WINAPI *RemoveFontMemResExFn)(HANDLE);

static BOOL ends_with_ci_w(const WCHAR *haystack, const WCHAR *suffix) {
    size_t hlen = wcslen(haystack);
    size_t slen = wcslen(suffix);
    if (slen > hlen) {
        return FALSE;
    }
    const WCHAR *tail = haystack + (hlen - slen);
    for (size_t i = 0; i < slen; i++) {
        WCHAR a = tail[i];
        WCHAR b = suffix[i];
        if (a >= L'A' && a <= L'Z') a = (WCHAR)(a + 32);
        if (b >= L'A' && b <= L'Z') b = (WCHAR)(b + 32);
        if (a != b) {
            return FALSE;
        }
    }
    return TRUE;
}

static int test_physical_monitor_from_target(HMODULE win32u) {
    BIND(win32u, NtGdiGetPhysicalMonitorFromTarget, GetPhysMonFromTargetFn);
    BIND(win32u, NtGdiGetPhysicalMonitorDescription, GetPhysMonDescFn);
    BIND(win32u, NtGdiDestroyPhysicalMonitor, DestroyPhysMonFn);
    BIND(win32u, NtGdiDDCCIGetCapabilitiesStringLength, DdcciGetCapLenFn);
    BIND(win32u, NtUserGetDisplayConfigBufferSizes, GetDispCfgSizesFn);
    BIND(win32u, NtUserQueryDisplayConfig, QueryDispCfgFn);

    DWORD np = 0, nm = 0;
    CHECK(NtUserGetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &np, &nm) == 0);
    CHECK(np >= 1 && nm >= 2);

    BYTE *paths = (BYTE *)calloc(np, 72);
    BYTE *modes = (BYTE *)calloc(nm, 64);
    CHECK(paths && modes);
    CHECK(NtUserQueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &np, paths, &nm, modes, NULL) == 0);

    uint64_t luid = 0;
    DWORD target_id = 0;
    memcpy(&luid, paths + 20, sizeof(luid));
    memcpy(&target_id, paths + 28, sizeof(target_id));
    CHECK(luid != 0);

    // Negative parameter / LUID / target checks preserve LastError.
    SetLastError(0x13572468u);
    CHECK(NtGdiGetPhysicalMonitorFromTarget(luid, target_id, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(NtGdiGetPhysicalMonitorFromTarget(luid, target_id, (HANDLE *)(uintptr_t)1) == NT_STATUS_INVALID_PARAMETER);

    HANDLE out = NULL;
    CHECK(NtGdiGetPhysicalMonitorFromTarget(0, target_id, &out) == NT_STATUS_INVALID_PARAMETER);
    CHECK(NtGdiGetPhysicalMonitorFromTarget(luid ^ 0x55AA1234ULL, target_id, &out) == NT_STATUS_INVALID_PARAMETER);
    CHECK(NtGdiGetPhysicalMonitorFromTarget(luid, np + 100u, &out) == NT_STATUS_GRAPHICS_INVALID_VIDPN_TARGET);
    CHECK(out == NULL);
    CHECK(GetLastError() == 0x13572468u);

    // Unaligned output pointer with guard bytes succeeds and interoperates with monitor syscalls.
    BYTE raw[16];
    memset(raw, 0xA5, sizeof(raw));
    HANDLE *unaligned = (HANDLE *)(raw + 1);
    CHECK(NtGdiGetPhysicalMonitorFromTarget(luid, target_id, unaligned) == NT_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x13572468u);
    CHECK(raw[0] == 0xA5 && raw[9] == 0xA5);

    HANDLE hmon = NULL;
    memcpy(&hmon, unaligned, sizeof(hmon));
    CHECK(hmon != NULL);

    WCHAR desc[128];
    memset(desc, 0, sizeof(desc));
    CHECK(NtGdiGetPhysicalMonitorDescription(hmon, 128, desc) == NT_STATUS_SUCCESS);
    CHECK(desc[0] != 0);

    DWORD cap_len = 0;
    CHECK(NtGdiDDCCIGetCapabilitiesStringLength(hmon, &cap_len) == NT_STATUS_SUCCESS);
    CHECK(cap_len > 0);

    CHECK(NtGdiDestroyPhysicalMonitor(hmon) == NT_STATUS_SUCCESS);
    CHECK(NtGdiDestroyPhysicalMonitor(hmon) == NT_STATUS_INVALID_HANDLE);
    CHECK(NtGdiGetPhysicalMonitorDescription(hmon, 128, desc) == NT_STATUS_INVALID_HANDLE);

    free(modes);
    free(paths);
    return 0;
}

static int test_process_session_fonts(HMODULE win32u, HMODULE gdi32, HMODULE ntdll) {
    BIND(win32u, NtGdiGetProcessSessionFonts, GetProcSessionFontsFn);
    BIND(ntdll, NtQueryObject, NtQueryObjectFn);
    BIND(gdi32, CreateCompatibleDC, CreateCompatDcFn);
    BIND(gdi32, DeleteDC, DeleteDcFn);
    BIND(gdi32, GetFontRealizationInfo, GetFontRealInfoFn);
    BIND(gdi32, GetFontFileInfo, GetFontFileInfoFn);
    BIND(gdi32, GetFontFileData, GetFontFileDataFn);
    BIND(gdi32, AddFontResourceExW, AddFontResExWFn);
    BIND(gdi32, RemoveFontResourceExW, RemoveFontResExWFn);
    BIND(gdi32, AddFontMemResourceEx, AddFontMemResExFn);
    BIND(gdi32, RemoveFontMemResourceEx, RemoveFontMemResExFn);

    HANDLE self = GetCurrentProcess();
    DWORD pid = GetCurrentProcessId();

    // Pointer / overflow / query-mode validation and LastError mapping.
    ULONG count = 0, wchars = 0;
    CHECK(NtGdiGetProcessSessionFonts(self, NULL, NULL, NULL, &wchars) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(NtGdiGetProcessSessionFonts(self, NULL, &count, NULL, NULL) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(GetLastError() == ERROR_NOACCESS);

    count = 0x20000000u;
    wchars = 0;
    CHECK(NtGdiGetProcessSessionFonts(self, NULL, &count, NULL, &wchars) == NT_STATUS_INTEGER_OVERFLOW);
    count = 0;
    wchars = 0x80000000u;
    CHECK(NtGdiGetProcessSessionFonts(self, NULL, &count, NULL, &wchars) == NT_STATUS_INTEGER_OVERFLOW);

    HANDLE dummy_h = NULL;
    WCHAR dummy_w = 0;
    count = 0;
    wchars = 0;
    CHECK(NtGdiGetProcessSessionFonts(self, &dummy_h, &count, NULL, &wchars) == NT_STATUS_INVALID_PARAMETER);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(NtGdiGetProcessSessionFonts(self, NULL, &count, &dummy_w, &wchars) == NT_STATUS_INVALID_PARAMETER);
    wchars = 1;
    CHECK(NtGdiGetProcessSessionFonts(self, NULL, &count, NULL, &wchars) == NT_STATUS_INVALID_PARAMETER);

    // Process handle & PROCESS_DUP_HANDLE enforcement.
    count = 0;
    wchars = 0;
    CHECK(NtGdiGetProcessSessionFonts(NULL, NULL, &count, NULL, &wchars) == NT_STATUS_INVALID_HANDLE);
    CHECK(NtGdiGetProcessSessionFonts((HANDLE)(uintptr_t)0xDEADu, NULL, &count, NULL, &wchars) == NT_STATUS_INVALID_HANDLE);

    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev != NULL);
    CHECK(NtGdiGetProcessSessionFonts(ev, NULL, &count, NULL, &wchars) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    CHECK(CloseHandle(ev));

    HANDLE limited_proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
    CHECK(limited_proc != NULL);
    CHECK(NtGdiGetProcessSessionFonts(limited_proc, NULL, &count, NULL, &wchars) == NT_STATUS_ACCESS_DENIED);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(CloseHandle(limited_proc));

    // Baseline query preserves LastError.
    SetLastError(0x31415926u);
    ULONG base_files = 0, base_wchars = 0;
    CHECK(NtGdiGetProcessSessionFonts(self, NULL, &base_files, NULL, &base_wchars) == NT_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x31415926u);

    // Extract a real SFNT font payload from the guest default DC.
    HDC dc = CreateCompatibleDC(NULL);
    CHECK(dc != NULL);
    DWORD info[6] = {24, 0, 0, 0, 0, 0};
    CHECK(GetFontRealizationInfo(dc, info));
    uint64_t hdr[128];
    memset(hdr, 0, sizeof(hdr));
    CHECK(GetFontFileInfo(info[3], 0, hdr, sizeof(hdr), NULL));
    SIZE_T sfnt_len = (SIZE_T)hdr[1];
    CHECK(sfnt_len >= 16 && sfnt_len <= (64u * 1024u * 1024u));
    BYTE *sfnt = (BYTE *)malloc(sfnt_len);
    CHECK(sfnt != NULL);
    CHECK(GetFontFileData(info[3], 0, 0, sfnt, sfnt_len));
    CHECK(DeleteDC(dc));

    // Memory-only fonts must not appear in session font files.
    DWORD mem_faces = 0;
    HANDLE mem_font = AddFontMemResourceEx(sfnt, (DWORD)sfnt_len, NULL, &mem_faces);
    CHECK(mem_font != NULL);
    ULONG mem_files = 0, mem_wchars = 0;
    CHECK(NtGdiGetProcessSessionFonts(self, NULL, &mem_files, NULL, &mem_wchars) == NT_STATUS_SUCCESS);
    CHECK(mem_files == base_files && mem_wchars == base_wchars);
    CHECK(RemoveFontMemResourceEx(mem_font));

    // Write real SFNT bytes to a guest temp font file and register it.
    WCHAR temp_dir[260];
    DWORD tlen = GetTempPathW(260, temp_dir);
    CHECK(tlen > 0 && tlen < 220);
    WCHAR fname[64];
    swprintf(fname, 64, L"gdi66_guest_%lu.ttf", (unsigned long)pid);
    WCHAR full_path[320];
    wcscpy(full_path, temp_dir);
    wcscat(full_path, fname);

    HANDLE fh = CreateFileW(full_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(fh != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    CHECK(WriteFile(fh, sfnt, (DWORD)sfnt_len, &written, NULL) && written == (DWORD)sfnt_len);
    CHECK(CloseHandle(fh));

    CHECK(AddFontResourceExW(full_path, FR_PRIVATE, NULL) > 0);

    // Unaligned query-only call observes the new file-backed font.
    BYTE raw_c[8], raw_w[8];
    memset(raw_c, 0x5A, sizeof(raw_c));
    memset(raw_w, 0x5A, sizeof(raw_w));
    ULONG zero = 0;
    memcpy(raw_c + 1, &zero, 4);
    memcpy(raw_w + 1, &zero, 4);
    SetLastError(0x27182818u);
    CHECK(NtGdiGetProcessSessionFonts(
        self,
        NULL,
        (ULONG *)(raw_c + 1),
        NULL,
        (ULONG *)(raw_w + 1)
    ) == NT_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x27182818u);
    CHECK(raw_c[0] == 0x5A && raw_c[5] == 0x5A && raw_w[0] == 0x5A && raw_w[5] == 0x5A);

    ULONG needed_files = 0, needed_wchars = 0;
    memcpy(&needed_files, raw_c + 1, 4);
    memcpy(&needed_wchars, raw_w + 1, 4);
    CHECK(needed_files == base_files + 1);
    CHECK(needed_wchars > base_wchars);

    HANDLE *handles_buf = (HANDLE *)calloc(needed_files, sizeof(HANDLE));
    WCHAR *paths_buf = (WCHAR *)calloc(needed_wchars, sizeof(WCHAR));
    CHECK(handles_buf && paths_buf);

    // Short path buffer returns STATUS_BUFFER_TOO_SMALL and updates both counts.
    ULONG short_files = needed_files;
    ULONG short_wchars = needed_wchars - 1;
    CHECK(NtGdiGetProcessSessionFonts(self, handles_buf, &short_files, paths_buf, &short_wchars) == NT_STATUS_BUFFER_TOO_SMALL);
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(short_files == needed_files && short_wchars == needed_wchars);

    // NULL handle output array when counts fit returns STATUS_ACCESS_VIOLATION.
    ULONG bad_files = needed_files;
    ULONG bad_wchars = needed_wchars;
    CHECK(NtGdiGetProcessSessionFonts(self, NULL, &bad_files, paths_buf, &bad_wchars) == NT_STATUS_ACCESS_VIOLATION);

    // Full fill with PROCESS_DUP_HANDLE returns readable file handles and NUL-terminated paths.
    HANDLE dup_proc = OpenProcess(PROCESS_DUP_HANDLE, FALSE, pid);
    CHECK(dup_proc != NULL);
    ULONG got_files = needed_files;
    ULONG got_wchars = needed_wchars;
    SetLastError(0x11223344u);
    CHECK(NtGdiGetProcessSessionFonts(dup_proc, handles_buf, &got_files, paths_buf, &got_wchars) == NT_STATUS_SUCCESS);
    CHECK(GetLastError() == 0x11223344u);
    CHECK(got_files == needed_files && got_wchars == needed_wchars);
    CHECK(CloseHandle(dup_proc));

    int found_idx = -1;
    ULONG cursor = 0;
    for (ULONG i = 0; i < got_files; i++) {
        CHECK(cursor < got_wchars);
        const WCHAR *entry = paths_buf + cursor;
        size_t len = wcslen(entry);
        CHECK(cursor + len + 1 <= got_wchars);
        if (ends_with_ci_w(entry, fname)) {
            found_idx = (int)i;
        }
        cursor += (ULONG)(len + 1);
    }
    CHECK(cursor == got_wchars);
    CHECK(found_idx >= 0);

    HANDLE font_h = handles_buf[found_idx];
    CHECK(font_h != NULL && font_h != INVALID_HANDLE_VALUE);

    BYTE basic[56];
    memset(basic, 0, sizeof(basic));
    CHECK(NtQueryObject(font_h, 0, basic, sizeof(basic), NULL) == NT_STATUS_SUCCESS);
    DWORD granted = 0;
    memcpy(&granted, basic + 4, sizeof(granted));
    CHECK(granted == GDI66_FILE_GENERIC_READ);

    CHECK(GetFileSize(font_h, NULL) == (DWORD)sfnt_len);
    BYTE head[16];
    DWORD got_bytes = 0;
    CHECK(ReadFile(font_h, head, 16, &got_bytes, NULL) && got_bytes == 16);
    CHECK(memcmp(head, sfnt, 16) == 0);

    for (ULONG i = 0; i < got_files; i++) {
        CHECK(CloseHandle(handles_buf[i]));
    }
    CHECK(RemoveFontResourceExW(full_path, FR_PRIVATE, NULL));
    CHECK(DeleteFileW(full_path));

    ULONG final_files = 0, final_wchars = 0;
    CHECK(NtGdiGetProcessSessionFonts(self, NULL, &final_files, NULL, &final_wchars) == NT_STATUS_SUCCESS);
    CHECK(final_files == base_files && final_wchars == base_wchars);

    free(paths_buf);
    free(handles_buf);
    free(sfnt);
    return 0;
}

int main(void) {
    HMODULE win32u = LoadLibraryA("win32u.dll");
    HMODULE gdi32 = LoadLibraryA("gdi32.dll");
    HMODULE ntdll = GetModuleHandleA("ntdll.dll");
    CHECK(win32u && gdi32 && ntdll);

    if (test_physical_monitor_from_target(win32u) != 0) return 1;
    if (test_process_session_fonts(win32u, gdi32, ntdll) != 0) return 1;

    puts("PASS zero_gdi66");
    return 0;
}
