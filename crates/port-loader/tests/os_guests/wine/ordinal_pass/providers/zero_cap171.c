// Verified Win64 dynamic guest test for win32u!NtDesktopCaptureBits and
// win32u!NtVisualCaptureBits (win32u/cap171.rs).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE 0x4000u

#define STATUS_SUCCESS_VAL              ((LONG)0x00000000L)
#define STATUS_INVALID_HANDLE_VAL       ((LONG)0xC0000008L)
#define STATUS_INVALID_PARAMETER_VAL    ((LONG)0xC000000DL)
#define STATUS_ACCESS_DENIED_VAL        ((LONG)0xC0000022L)
#define STATUS_OBJECT_TYPE_MISMATCH_VAL ((LONG)0xC0000024L)

#define DXGI_FORMAT_R32G32B32A32_FLOAT_VAL 2u
#define DXGI_FORMAT_R16G16B16A16_FLOAT_VAL 10u
#define DXGI_FORMAT_R16G16B16A16_UNORM_VAL 11u
#define DXGI_FORMAT_R10G10B10A2_UNORM_VAL  24u
#define DXGI_FORMAT_R8G8B8A8_UNORM_VAL     28u
#define DXGI_FORMAT_R8G8_UNORM_VAL         49u
#define DXGI_FORMAT_R8_UNORM_VAL           61u
#define DXGI_FORMAT_A8_UNORM_VAL           65u
#define DXGI_FORMAT_B8G8R8A8_UNORM_VAL     87u
#define DXGI_FORMAT_B8G8R8X8_UNORM_VAL     88u
#define DXGI_FORMAT_B8G8R8A8_UNORM_SRGB_V  91u

#define DWMWA_CLOAK_VAL 13u
#define CMD_CREATE_RESOURCE 2u
#define MIL_RESOURCE_TYPE_VISUAL 0xB5u
#define DEFAULT_DESKTOP_LUID_U64 0xFFFFFFFE00000000ULL

typedef LONG (WINAPI *PFN_NtDesktopCaptureBits)(
    const uint64_t *display_id, int x, int y, UINT w, UINT h, UINT fmt, HANDLE ev, HANDLE sec);
typedef LONG (WINAPI *PFN_NtVisualCaptureBits)(
    ULONG ch, ULONG visual, int x, int y, UINT w, UINT h, UINT fmt, HANDLE ev, HANDLE sec);
typedef LONG (WINAPI *PFN_NtDCompositionCreateChannel)(HANDLE *, SIZE_T *, void **);
typedef LONG (WINAPI *PFN_NtDCompositionDestroyChannel)(HANDLE);
typedef LONG (WINAPI *PFN_NtDCompositionCommitChannel)(HANDLE, ULONG *, BYTE *, BYTE, HANDLE);
typedef LONG (WINAPI *PFN_NtDCompositionProcessChannelBatchBuffer)(ULONG, ULONG, ULONG *, BYTE *);
typedef LONG (WINAPI *PFN_NtDCompositionCreateAndBindSharedSection)(ULONG, ULONG, SIZE_T, HANDLE *);

typedef ATOM (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef HWND (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL (WINAPI *PFN_DestroyWindow)(HWND);
typedef BOOL (WINAPI *PFN_ShowWindow)(HWND, int);
typedef HDC  (WINAPI *PFN_GetWindowDC)(HWND);
typedef int  (WINAPI *PFN_ReleaseDC)(HWND, HDC);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);

typedef HBRUSH  (WINAPI *PFN_CreateSolidBrush)(COLORREF);
typedef HGDIOBJ (WINAPI *PFN_SelectObject)(HDC, HGDIOBJ);
typedef BOOL    (WINAPI *PFN_PatBlt)(HDC, int, int, int, int, DWORD);
typedef BOOL    (WINAPI *PFN_DeleteObject)(HGDIOBJ);

typedef HRESULT (WINAPI *PFN_DwmSetWindowAttribute)(HWND, DWORD, const void *, DWORD);

static void wr_u32(uint8_t *p, uint32_t v) {
    memcpy(p, &v, sizeof(v));
}

static uint16_t rd_u16(const uint8_t *p) {
    uint16_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static uint32_t rd_u32(const uint8_t *p) {
    uint32_t v = 0;
    memcpy(&v, p, sizeof(v));
    return v;
}

static float rd_f32(const uint8_t *p) {
    float v = 0.0f;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void fill_section(HANDLE sec, size_t size, uint8_t byte) {
    void *view = MapViewOfFile(sec, FILE_MAP_WRITE, 0, 0, size);
    if (!view) {
        fprintf(stderr, "FAIL: fill_section MapViewOfFile err=%lu\n", GetLastError());
        ExitProcess(1);
    }
    memset(view, byte, size);
    UnmapViewOfFile(view);
}

static void read_section(HANDLE sec, uint8_t *out, size_t size) {
    void *view = MapViewOfFile(sec, FILE_MAP_READ, 0, 0, size);
    if (!view) {
        fprintf(stderr, "FAIL: read_section MapViewOfFile err=%lu\n", GetLastError());
        ExitProcess(1);
    }
    memcpy(out, view, size);
    UnmapViewOfFile(view);
}

static HWND make_painted_window(
    PFN_RegisterClassExW pReg,
    PFN_CreateWindowExW pCreate,
    PFN_GetWindowDC pGetWindowDC,
    PFN_ReleaseDC pReleaseDC,
    PFN_DefWindowProcW pDefProc,
    PFN_CreateSolidBrush pBrush,
    PFN_SelectObject pSelect,
    PFN_PatBlt pPatBlt,
    PFN_DeleteObject pDelObj,
    const WCHAR *cls,
    int x, int y, int w, int h,
    COLORREF color
) {
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = pDefProc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = cls;
    pReg(&wc);

    HWND hwnd = pCreate(
        0, cls, L"", WS_POPUP | WS_VISIBLE,
        x, y, w, h, NULL, NULL, wc.hInstance, NULL);
    if (!hwnd) {
        fprintf(stderr, "FAIL: CreateWindowExW err=%lu\n", GetLastError());
        ExitProcess(1);
    }
    HDC hdc = pGetWindowDC(hwnd);
    if (!hdc) {
        fprintf(stderr, "FAIL: GetWindowDC err=%lu\n", GetLastError());
        ExitProcess(1);
    }
    HBRUSH br = pBrush(color);
    HGDIOBJ old = pSelect(hdc, br);
    pPatBlt(hdc, 0, 0, w, h, PATCOPY);
    pSelect(hdc, old);
    pDelObj(br);
    pReleaseDC(hwnd, hdc);
    return hwnd;
}

typedef struct {
    PFN_NtDesktopCaptureBits fn;
    HANDLE start_ev;
    HANDLE done_ev;
    HANDLE sec;
    LONG status;
    uint8_t sample[4];
} RaceCtx;

static DWORD WINAPI desktop_race_worker(LPVOID arg) {
    RaceCtx *ctx = (RaceCtx *)arg;
    if (WaitForSingleObject(ctx->start_ev, 5000u) != WAIT_OBJECT_0) {
        ctx->status = (LONG)0xC0000001L;
        return 1;
    }
    ctx->status = ctx->fn(NULL, 64, 64, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, ctx->done_ev, ctx->sec);
    if (ctx->status == STATUS_SUCCESS_VAL &&
        WaitForSingleObject(ctx->done_ev, 5000u) == WAIT_OBJECT_0) {
        read_section(ctx->sec, ctx->sample, 4);
    }
    return 0;
}

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    HMODULE u32  = LoadLibraryW(L"user32.dll");
    HMODULE gdi  = LoadLibraryW(L"gdi32.dll");
    HMODULE dwm  = LoadLibraryW(L"dwmapi.dll");
    CHECK(w32u != NULL && u32 != NULL && gdi != NULL && dwm != NULL);

    BIND(w32u, NtDesktopCaptureBits, PFN_NtDesktopCaptureBits);
    BIND(w32u, NtVisualCaptureBits, PFN_NtVisualCaptureBits);

    // First-probe checks on both scoped exports.
    SetLastError(0x13572468u);
    CHECK(pNtDesktopCaptureBits(NULL, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, NULL, NULL)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtVisualCaptureBits(0u, 0u, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, NULL, NULL)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(GetLastError() == 0x13572468u);

    BIND(w32u, NtDCompositionCreateChannel, PFN_NtDCompositionCreateChannel);
    BIND(w32u, NtDCompositionDestroyChannel, PFN_NtDCompositionDestroyChannel);
    BIND(w32u, NtDCompositionCommitChannel, PFN_NtDCompositionCommitChannel);
    BIND(w32u, NtDCompositionProcessChannelBatchBuffer, PFN_NtDCompositionProcessChannelBatchBuffer);
    BIND(w32u, NtDCompositionCreateAndBindSharedSection, PFN_NtDCompositionCreateAndBindSharedSection);

    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, ShowWindow, PFN_ShowWindow);
    BIND(u32, GetWindowDC, PFN_GetWindowDC);
    BIND(u32, ReleaseDC, PFN_ReleaseDC);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);

    BIND(gdi, CreateSolidBrush, PFN_CreateSolidBrush);
    BIND(gdi, SelectObject, PFN_SelectObject);
    BIND(gdi, PatBlt, PFN_PatBlt);
    BIND(gdi, DeleteObject, PFN_DeleteObject);

    BIND(dwm, DwmSetWindowAttribute, PFN_DwmSetWindowAttribute);

    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE sec_rw = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 4096u, NULL);
    HANDLE sec_ro = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READONLY, 0, 4096u, NULL);
    CHECK(ev != NULL && sec_rw != NULL && sec_ro != NULL);

    HANDLE wait_only = CreateEventExW(NULL, L"Capture171Rights", 0, SYNCHRONIZE);
    HANDLE signal_only = OpenEventW(EVENT_MODIFY_STATE, FALSE, L"Capture171Rights");
    HANDLE copy = NULL;
    CHECK(wait_only && signal_only);
    CHECK(SetHandleInformation(wait_only, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT));
    CHECK(DuplicateHandle(GetCurrentProcess(), wait_only, GetCurrentProcess(), &copy,
                          0, FALSE, DUPLICATE_SAME_ACCESS));
    CHECK(pNtDesktopCaptureBits(NULL, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, copy, sec_rw)
          == STATUS_ACCESS_DENIED_VAL);
    CHECK(pNtDesktopCaptureBits(NULL, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, signal_only, sec_rw)
          == STATUS_ACCESS_DENIED_VAL);
    CHECK(WaitForSingleObject(wait_only, 0) == WAIT_TIMEOUT);
    DWORD public_flags = 0;
    CHECK(GetHandleInformation(wait_only, &public_flags) && public_flags == HANDLE_FLAG_INHERIT);
    CHECK(!SetEvent(copy) && GetLastError() == ERROR_ACCESS_DENIED);
    HANDLE elevated = NULL;
    CHECK(!DuplicateHandle(GetCurrentProcess(), copy, GetCurrentProcess(), &elevated,
                           EVENT_ALL_ACCESS, FALSE, 0) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(!elevated);
    CHECK(SignalObjectAndWait(signal_only, signal_only, 0, FALSE) == WAIT_FAILED);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(WaitForSingleObject(copy, 0) == WAIT_TIMEOUT);
    CHECK(SetEvent(signal_only));
    CHECK(!ResetEvent(wait_only) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(WaitForMultipleObjects(1, &signal_only, FALSE, 0) == WAIT_FAILED);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(WaitForSingleObject(signal_only, 0) == WAIT_FAILED);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(WaitForSingleObject(wait_only, 0) == WAIT_OBJECT_0);
    CHECK(CloseHandle(copy) && CloseHandle(wait_only) && CloseHandle(signal_only));

    HANDLE sec_dup_ro = NULL;
    CHECK(DuplicateHandle(
        GetCurrentProcess(), sec_rw, GetCurrentProcess(), &sec_dup_ro,
        FILE_MAP_READ, FALSE, 0));

    // Guard-page fixture for display_id readability & straddle checks.
    uint8_t *pair = (uint8_t *)VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pair != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    SetLastError(0xCAFE0171u);
    // Unreadable / straddling display_id -> STATUS_INVALID_PARAMETER.
    CHECK(pNtDesktopCaptureBits(
        (const uint64_t *)(pair + PAGE_STRIDE), 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, ev, sec_rw)
        == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtDesktopCaptureBits(
        (const uint64_t *)(pair + PAGE_STRIDE - 4u), 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, ev, sec_rw)
        == STATUS_INVALID_PARAMETER_VAL);

    // Wrong handle types, pseudo/invalid handles, and insufficient section rights.
    CHECK(pNtDesktopCaptureBits(NULL, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, sec_rw, sec_rw)
          == STATUS_OBJECT_TYPE_MISMATCH_VAL);
    CHECK(pNtDesktopCaptureBits(NULL, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, ev, ev)
          == STATUS_OBJECT_TYPE_MISMATCH_VAL);
    CHECK(pNtDesktopCaptureBits(NULL, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, GetCurrentProcess(), sec_rw)
          == STATUS_INVALID_HANDLE_VAL);
    CHECK(pNtDesktopCaptureBits(NULL, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, ev, (HANDLE)(uintptr_t)0xDEADBEEFu)
          == STATUS_INVALID_HANDLE_VAL);
    CHECK(pNtDesktopCaptureBits(NULL, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, ev, sec_ro)
          == STATUS_ACCESS_DENIED_VAL);
    CHECK(pNtDesktopCaptureBits(NULL, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, ev, sec_dup_ro)
          == STATUS_ACCESS_DENIED_VAL);
    CHECK(WaitForSingleObject(ev, 0) == WAIT_TIMEOUT);
    CHECK(GetLastError() == 0xCAFE0171u);

    // Create two overlapping painted guest windows:
    //   back  at (60, 60, 24x24): RGB(0x20, 0x40, 0x60) -> COLORREF 0x00604020
    //   front at (70, 60, 14x24): RGB(0xAA, 0xBB, 0xCC) -> COLORREF 0x00CCBBAA
    HWND w_back = make_painted_window(
        pRegisterClassExW, pCreateWindowExW, pGetWindowDC, pReleaseDC, pDefWindowProcW,
        pCreateSolidBrush, pSelectObject, pPatBlt, pDeleteObject,
        L"ZeroCap171Back", 60, 60, 24, 24, RGB(0x20, 0x40, 0x60));
    HWND w_front = make_painted_window(
        pRegisterClassExW, pCreateWindowExW, pGetWindowDC, pReleaseDC, pDefWindowProcW,
        pCreateSolidBrush, pSelectObject, pPatBlt, pDeleteObject,
        L"ZeroCap171Front", 70, 60, 14, 24, RGB(0xAA, 0xBB, 0xCC));

    // Capture 20x4 strip at (60, 60) using odd-aligned default LUID.
    uint8_t odd_luid[10];
    memset(odd_luid, 0x5A, sizeof(odd_luid));
    uint64_t def_luid = DEFAULT_DESKTOP_LUID_U64;
    memcpy(odd_luid + 1, &def_luid, sizeof(def_luid));

    fill_section(sec_rw, 4096u, 0x77u);
    SetLastError(0xCAFE0171u);
    CHECK(pNtDesktopCaptureBits(
        (const uint64_t *)(odd_luid + 1), 60, 60, 20, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, ev, sec_rw)
        == STATUS_SUCCESS_VAL);
    CHECK(WaitForSingleObject(ev, 0) == WAIT_OBJECT_0);
    CHECK(GetLastError() == 0xCAFE0171u);

    uint8_t buf[512];
    read_section(sec_rw, buf, sizeof(buf));
    // Col 2 -> back window (BGRA = 60, 40, 20, FF)
    CHECK(buf[2 * 4 + 0] == 0x60u && buf[2 * 4 + 1] == 0x40u &&
          buf[2 * 4 + 2] == 0x20u && buf[2 * 4 + 3] == 0xFFu);
    // Col 12 -> front window (BGRA = CC, BB, AA, FF)
    CHECK(buf[12 * 4 + 0] == 0xCCu && buf[12 * 4 + 1] == 0xBBu &&
          buf[12 * 4 + 2] == 0xAAu && buf[12 * 4 + 3] == 0xFFu);
    // Sentinel past 20*4*4 = 320 bytes untouched.
    CHECK(buf[320] == 0x77u);

    // Cloak front window -> back window is now visible at col 12 in RGBA order.
    DWORD cloak = 1u;
    CHECK(pDwmSetWindowAttribute(w_front, DWMWA_CLOAK_VAL, &cloak, sizeof(cloak)) == S_OK);
    CHECK(ResetEvent(ev));
    CHECK(pNtDesktopCaptureBits(NULL, 60, 60, 20, 4, DXGI_FORMAT_R8G8B8A8_UNORM_VAL, ev, sec_rw)
          == STATUS_SUCCESS_VAL);
    CHECK(WaitForSingleObject(ev, 0) == WAIT_OBJECT_0);
    read_section(sec_rw, buf, 320u);
    CHECK(buf[12 * 4 + 0] == 0x20u && buf[12 * 4 + 1] == 0x40u &&
          buf[12 * 4 + 2] == 0x60u && buf[12 * 4 + 3] == 0xFFu);

    // Uncloak and test R8_UNORM odd width 3 stride alignment + zero padding.
    cloak = 0u;
    CHECK(pDwmSetWindowAttribute(w_front, DWMWA_CLOAK_VAL, &cloak, sizeof(cloak)) == S_OK);
    CHECK(ResetEvent(ev));
    fill_section(sec_rw, 64u, 0xEEu);
    CHECK(pNtDesktopCaptureBits(NULL, 70, 60, 3, 2, DXGI_FORMAT_R8_UNORM_VAL, ev, sec_rw)
          == STATUS_SUCCESS_VAL);
    read_section(sec_rw, buf, 16u);
    CHECK(buf[0] == 0xAAu && buf[1] == 0xAAu && buf[2] == 0xAAu && buf[3] == 0x00u);
    CHECK(buf[4] == 0xAAu && buf[5] == 0xAAu && buf[6] == 0xAAu && buf[7] == 0x00u);
    CHECK(buf[8] == 0xEEu);

    // Format conversions: B8G8R8X8, R16G16B16A16_UNORM, R16G16B16A16_FLOAT, R32G32B32A32_FLOAT, R10G10B10A2, R8G8, A8.
    CHECK(ResetEvent(ev));
    CHECK(pNtDesktopCaptureBits(NULL, 70, 60, 1, 1, DXGI_FORMAT_B8G8R8X8_UNORM_VAL, ev, sec_rw)
          == STATUS_SUCCESS_VAL);
    read_section(sec_rw, buf, 4u);
    CHECK(buf[0] == 0xCCu && buf[1] == 0xBBu && buf[2] == 0xAAu && buf[3] == 0xFFu);

    CHECK(ResetEvent(ev));
    CHECK(pNtDesktopCaptureBits(NULL, 70, 60, 1, 1, DXGI_FORMAT_R16G16B16A16_UNORM_VAL, ev, sec_rw)
          == STATUS_SUCCESS_VAL);
    read_section(sec_rw, buf, 8u);
    CHECK(rd_u16(buf + 0) == 0xAAAAu && rd_u16(buf + 2) == 0xBBBBu &&
          rd_u16(buf + 4) == 0xCCCCu && rd_u16(buf + 6) == 0xFFFFu);

    CHECK(ResetEvent(ev));
    CHECK(pNtDesktopCaptureBits(NULL, 70, 60, 1, 1, DXGI_FORMAT_R16G16B16A16_FLOAT_VAL, ev, sec_rw)
          == STATUS_SUCCESS_VAL);
    read_section(sec_rw, buf, 8u);
    CHECK(rd_u16(buf + 6) == 0x3C00u);

    CHECK(ResetEvent(ev));
    CHECK(pNtDesktopCaptureBits(NULL, 70, 60, 1, 1, DXGI_FORMAT_R32G32B32A32_FLOAT_VAL, ev, sec_rw)
          == STATUS_SUCCESS_VAL);
    read_section(sec_rw, buf, 16u);
    CHECK(rd_f32(buf + 12) == 1.0f);

    CHECK(ResetEvent(ev));
    CHECK(pNtDesktopCaptureBits(NULL, 70, 60, 1, 1, DXGI_FORMAT_R10G10B10A2_UNORM_VAL, ev, sec_rw)
          == STATUS_SUCCESS_VAL);
    read_section(sec_rw, buf, 4u);
    CHECK((rd_u32(buf) >> 30) == 3u);

    CHECK(ResetEvent(ev));
    CHECK(pNtDesktopCaptureBits(NULL, 70, 60, 1, 1, DXGI_FORMAT_R8G8_UNORM_VAL, ev, sec_rw)
          == STATUS_SUCCESS_VAL);
    read_section(sec_rw, buf, 4u);
    CHECK(buf[0] == 0xAAu && buf[1] == 0xBBu && buf[2] == 0x00u && buf[3] == 0x00u);

    CHECK(ResetEvent(ev));
    CHECK(pNtDesktopCaptureBits(NULL, 70, 60, 1, 1, DXGI_FORMAT_A8_UNORM_VAL, ev, sec_rw)
          == STATUS_SUCCESS_VAL);
    read_section(sec_rw, buf, 4u);
    CHECK(buf[0] == 0xFFu && buf[1] == 0x00u && buf[2] == 0x00u && buf[3] == 0x00u);

    // Hide front window -> back window visible again.
    pShowWindow(w_front, SW_HIDE);
    CHECK(ResetEvent(ev));
    CHECK(pNtDesktopCaptureBits(NULL, 70, 60, 1, 1, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB_V, ev, sec_rw)
          == STATUS_SUCCESS_VAL);
    read_section(sec_rw, buf, 4u);
    CHECK(buf[0] == 0x60u && buf[1] == 0x40u && buf[2] == 0x20u && buf[3] == 0xFFu);

    // Unknown LUID & unsupported format still signal event without overwriting section.
    uint64_t bad_luid = 0x1122334455667788ULL;
    fill_section(sec_rw, 64u, 0xA5u);
    CHECK(ResetEvent(ev));
    CHECK(pNtDesktopCaptureBits(&bad_luid, 60, 60, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, ev, sec_rw)
          == STATUS_SUCCESS_VAL);
    CHECK(WaitForSingleObject(ev, 0) == WAIT_OBJECT_0);
    read_section(sec_rw, buf, 4u);
    CHECK(buf[0] == 0xA5u);

    CHECK(ResetEvent(ev));
    CHECK(pNtDesktopCaptureBits(NULL, 60, 60, 4, 4, 999u, ev, sec_rw) == STATUS_SUCCESS_VAL);
    CHECK(WaitForSingleObject(ev, 0) == WAIT_OBJECT_0);
    read_section(sec_rw, buf, 4u);
    CHECK(buf[0] == 0xA5u);

    // Concurrent multi-thread desktop captures.
    HANDLE start_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(start_ev != NULL);
    RaceCtx rctx[2];
    HANDLE threads[2];
    for (int i = 0; i < 2; ++i) {
        memset(&rctx[i], 0, sizeof(rctx[i]));
        rctx[i].fn = pNtDesktopCaptureBits;
        rctx[i].start_ev = start_ev;
        rctx[i].done_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
        rctx[i].sec = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 4096u, NULL);
        CHECK(rctx[i].done_ev != NULL && rctx[i].sec != NULL);
        threads[i] = CreateThread(NULL, 0, desktop_race_worker, &rctx[i], 0, NULL);
        CHECK(threads[i] != NULL);
    }
    CHECK(SetEvent(start_ev));
    CHECK(WaitForMultipleObjects(2u, threads, TRUE, 10000u) == WAIT_OBJECT_0);
    for (int i = 0; i < 2; ++i) {
        CHECK(rctx[i].status == STATUS_SUCCESS_VAL);
        CHECK(rctx[i].sample[0] == 0x60u && rctx[i].sample[1] == 0x40u &&
              rctx[i].sample[2] == 0x20u && rctx[i].sample[3] == 0xFFu);
        CHECK(CloseHandle(threads[i]));
        CHECK(CloseHandle(rctx[i].done_ev));
        CHECK(CloseHandle(rctx[i].sec));
    }
    CHECK(CloseHandle(start_ev));

    CHECK(pDestroyWindow(w_front));
    CHECK(pDestroyWindow(w_back));

    // --- NtVisualCaptureBits lifecycle & validation ---
    HANDLE ch = NULL;
    SIZE_T ch_sz = PAGE_STRIDE;
    void *ch_map = NULL;
    CHECK(pNtDCompositionCreateChannel(&ch, &ch_sz, &ch_map) == STATUS_SUCCESS_VAL);
    CHECK(ch != NULL && ch_map != NULL);
    ULONG cid = (ULONG)(ULONG_PTR)ch;

    // Create visual #1 via batch command 2 (TYPE_VISUAL = 0xB5).
    uint32_t create_cmd[4] = { CMD_CREATE_RESOURCE, 1u, MIL_RESOURCE_TYPE_VISUAL, 0u };
    for (size_t i = 0; i < 4u; ++i) {
        wr_u32((uint8_t *)ch_map + i * 4u, create_cmd[i]);
    }
    ULONG processed = 0u;
    BYTE has_del = 0xAAu;
    CHECK(pNtDCompositionProcessChannelBatchBuffer(cid, 16u, &processed, &has_del) == STATUS_SUCCESS_VAL);
    CHECK(processed == 1u);

    // Bind non-visual shared section at resource ID 2.
    HANDLE shared_sec = NULL;
    CHECK(pNtDCompositionCreateAndBindSharedSection(cid, 2u, 4096u, &shared_sec) == STATUS_SUCCESS_VAL);
    CHECK(shared_sec != NULL);

    HANDLE vev1 = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE vev2 = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE vsec1 = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 4096u, NULL);
    HANDLE vsec2 = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 4096u, NULL);
    CHECK(vev1 && vev2 && vsec1 && vsec2);
    fill_section(vsec1, 128u, 0xCCu);
    fill_section(vsec2, 128u, 0xDDu);

    // Negative visual capture checks.
    CHECK(pNtVisualCaptureBits(0u, 1u, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, vev1, vsec1)
          == STATUS_ACCESS_DENIED_VAL);
    CHECK(pNtVisualCaptureBits(cid, 2u, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, vev1, vsec1)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtVisualCaptureBits(cid, 99u, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, vev1, vsec1)
          == STATUS_INVALID_PARAMETER_VAL);
    CHECK(pNtVisualCaptureBits(cid, 1u, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, vev1, sec_ro)
          == STATUS_ACCESS_DENIED_VAL);
    CHECK(pNtVisualCaptureBits(cid, 1u, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, vsec1, vsec1)
          == STATUS_OBJECT_TYPE_MISMATCH_VAL);

    // Queue #1 -> must stay pending until commit.
    CHECK(pNtVisualCaptureBits(cid, 1u, 0, 0, 4, 4, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, vev1, vsec1)
          == STATUS_SUCCESS_VAL);
    CHECK(WaitForSingleObject(vev1, 0) == WAIT_TIMEOUT);
    read_section(vsec1, buf, 4u);
    CHECK(buf[0] == 0xCCu);

    // Overwrite pending capture with #2 (odd width 3 R8_UNORM = 8 bytes), close caller's vsec2 handle.
    CHECK(pNtVisualCaptureBits(cid, 1u, 0, 0, 3, 2, DXGI_FORMAT_R8_UNORM_VAL, vev2, vsec2)
          == STATUS_SUCCESS_VAL);
    HANDLE vsec2_ro = NULL;
    CHECK(DuplicateHandle(
        GetCurrentProcess(), vsec2, GetCurrentProcess(), &vsec2_ro, FILE_MAP_READ, FALSE, 0));
    CHECK(CloseHandle(vsec2));

    // Commit channel -> executes #2 only, leaving #1 untouched and unsignaled.
    ULONG batch_id = 0u;
    BYTE in_sync = 0x55u;
    CHECK(pNtDCompositionCommitChannel(ch, &batch_id, &in_sync, 0u, NULL) == STATUS_SUCCESS_VAL);
    CHECK(WaitForSingleObject(vev1, 0) == WAIT_TIMEOUT);
    CHECK(WaitForSingleObject(vev2, 0) == WAIT_OBJECT_0);
    read_section(vsec1, buf, 4u);
    CHECK(buf[0] == 0xCCu);
    read_section(vsec2_ro, buf, 16u);
    for (int i = 0; i < 8; ++i) CHECK(buf[i] == 0x00u);
    for (int i = 8; i < 16; ++i) CHECK(buf[i] == 0xDDu);

    // Pending capture on DestroyChannel signals event (CompleteDisconnection).
    CHECK(pNtVisualCaptureBits(cid, 1u, 0, 0, 2, 2, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, vev1, vsec1)
          == STATUS_SUCCESS_VAL);
    CHECK(WaitForSingleObject(vev1, 0) == WAIT_TIMEOUT);
    CHECK(pNtDCompositionDestroyChannel(ch) == STATUS_SUCCESS_VAL);
    CHECK(WaitForSingleObject(vev1, 0) == WAIT_OBJECT_0);
    CHECK(pNtVisualCaptureBits(cid, 1u, 0, 0, 2, 2, DXGI_FORMAT_B8G8R8A8_UNORM_VAL, vev1, vsec1)
          == STATUS_ACCESS_DENIED_VAL);

    CHECK(CloseHandle(vsec2_ro));
    CHECK(CloseHandle(vsec1));
    CHECK(CloseHandle(vev2));
    CHECK(CloseHandle(vev1));
    CHECK(CloseHandle(shared_sec));
    CHECK(VirtualFree(pair, 0, MEM_RELEASE));
    CHECK(CloseHandle(sec_dup_ro));
    CHECK(CloseHandle(sec_ro));
    CHECK(CloseHandle(sec_rw));
    CHECK(CloseHandle(ev));

    puts("PASS zero_cap171");
    return 0;
}
