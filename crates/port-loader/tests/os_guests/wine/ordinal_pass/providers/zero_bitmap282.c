// Dynamic Win64 guest test for kernel32!InvalidateConsoleDIBits and
// kernel32!SetConsoleCursor (kernel32/console/bitmap282.rs) with genuine
// CONSOLE_GRAPHICS_BUFFER producer and observable ConsoleWindowClass
// GDI32 / WM_PAINT / PrintWindow / WM_SETCURSOR / GetCursor consumers.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define LOAD(dll, type, local, sym) \
    type local = (type)(void *)GetProcAddress(dll, #sym); \
    CHECK(local != NULL)

#define CONSOLE_GRAPHICS_BUFFER_LOCAL 2u
#define ERROR_ARITHMETIC_OVERFLOW_LOCAL 534u
#define PW_CLIENTONLY_LOCAL 1u

typedef struct {
    DWORD        dwBitMapInfoLength;
    LPBITMAPINFO lpBitMapInfo;
    DWORD        dwUsage;
    HANDLE       hMutex;
    PVOID        lpBitMap;
} CONSOLE_GRAPHICS_BUFFER_INFO_LOCAL;

_Static_assert(sizeof(CONSOLE_GRAPHICS_BUFFER_INFO_LOCAL) == 40,
               "CONSOLE_GRAPHICS_BUFFER_INFO must be 40 bytes on Win64");
_Static_assert(offsetof(CONSOLE_GRAPHICS_BUFFER_INFO_LOCAL, dwBitMapInfoLength) == 0x00, "off 0x00");
_Static_assert(offsetof(CONSOLE_GRAPHICS_BUFFER_INFO_LOCAL, lpBitMapInfo) == 0x08, "off 0x08");
_Static_assert(offsetof(CONSOLE_GRAPHICS_BUFFER_INFO_LOCAL, dwUsage) == 0x10, "off 0x10");
_Static_assert(offsetof(CONSOLE_GRAPHICS_BUFFER_INFO_LOCAL, hMutex) == 0x18, "off 0x18");
_Static_assert(offsetof(CONSOLE_GRAPHICS_BUFFER_INFO_LOCAL, lpBitMap) == 0x20, "off 0x20");

typedef BOOL (WINAPI *PFN_InvalidateConsoleDIBits)(HANDLE, const SMALL_RECT *);
typedef BOOL (WINAPI *PFN_SetConsoleCursor)(HANDLE, HCURSOR);
typedef int  (WINAPI *PFN_ShowConsoleCursor)(HANDLE, BOOL);
typedef HWND (WINAPI *PFN_GetConsoleWindow)(void);

typedef BOOL (WINAPI *PFN_IsWindow)(HWND);
typedef int  (WINAPI *PFN_GetClassNameW)(HWND, LPWSTR, int);
typedef HDC  (WINAPI *PFN_GetDC)(HWND);
typedef int  (WINAPI *PFN_ReleaseDC)(HWND, HDC);
typedef BOOL (WINAPI *PFN_InvalidateRect)(HWND, const RECT *, BOOL);
typedef BOOL (WINAPI *PFN_UpdateWindow)(HWND);
typedef BOOL (WINAPI *PFN_PrintWindow)(HWND, HDC, UINT);
typedef LRESULT (WINAPI *PFN_SendMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL (WINAPI *PFN_PeekMessageW)(LPMSG, HWND, UINT, UINT, UINT);
typedef HCURSOR (WINAPI *PFN_LoadCursorW)(HINSTANCE, LPCWSTR);
typedef HCURSOR (WINAPI *PFN_CreateCursor)(HINSTANCE, int, int, int, int, const void *, const void *);
typedef BOOL (WINAPI *PFN_DestroyCursor)(HCURSOR);
typedef HCURSOR (WINAPI *PFN_SetCursor)(HCURSOR);
typedef HCURSOR (WINAPI *PFN_GetCursor)(void);

typedef COLORREF (WINAPI *PFN_GetPixel)(HDC, int, int);
typedef HDC (WINAPI *PFN_CreateCompatibleDC)(HDC);
typedef HBITMAP (WINAPI *PFN_CreateCompatibleBitmap)(HDC, int, int);
typedef HGDIOBJ (WINAPI *PFN_SelectObject)(HDC, HGDIOBJ);
typedef BOOL (WINAPI *PFN_DeleteObject)(HGDIOBJ);
typedef BOOL (WINAPI *PFN_DeleteDC)(HDC);

typedef struct {
    PFN_InvalidateConsoleDIBits pInvalidate;
    HANDLE hGfx;
    SMALL_RECT rc;
    BOOL ok;
} WorkerArgs;

static DWORD WINAPI invalidate_worker(LPVOID param) {
    WorkerArgs *a = (WorkerArgs *)param;
    a->ok = a->pInvalidate(a->hGfx, &a->rc);
    return 0;
}

static void fill_bmi_header(BITMAPINFOHEADER *hdr, LONG w, LONG h, WORD bpp, DWORD size_image, DWORD clr_used) {
    memset(hdr, 0, sizeof(*hdr));
    hdr->biSize = sizeof(BITMAPINFOHEADER);
    hdr->biWidth = w;
    hdr->biHeight = h;
    hdr->biPlanes = 1;
    hdr->biBitCount = bpp;
    hdr->biCompression = BI_RGB;
    hdr->biSizeImage = size_image;
    hdr->biClrUsed = clr_used;
}

int main(void) {
    HMODULE k32 = LoadLibraryA("kernel32.dll");
    HMODULE u32 = LoadLibraryA("user32.dll");
    HMODULE g32 = LoadLibraryA("gdi32.dll");
    CHECK(k32 && u32 && g32);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32) && is_port_builtin(g32));

    LOAD(k32, PFN_InvalidateConsoleDIBits, pInvalidateConsoleDIBits, InvalidateConsoleDIBits);
    LOAD(k32, PFN_SetConsoleCursor, pSetConsoleCursor, SetConsoleCursor);
    LOAD(k32, PFN_ShowConsoleCursor, pShowConsoleCursor, ShowConsoleCursor);
    LOAD(k32, PFN_GetConsoleWindow, pGetConsoleWindow, GetConsoleWindow);

    LOAD(u32, PFN_IsWindow, pIsWindow, IsWindow);
    LOAD(u32, PFN_GetClassNameW, pGetClassNameW, GetClassNameW);
    LOAD(u32, PFN_GetDC, pGetDC, GetDC);
    LOAD(u32, PFN_ReleaseDC, pReleaseDC, ReleaseDC);
    LOAD(u32, PFN_InvalidateRect, pInvalidateRect, InvalidateRect);
    LOAD(u32, PFN_UpdateWindow, pUpdateWindow, UpdateWindow);
    LOAD(u32, PFN_PrintWindow, pPrintWindow, PrintWindow);
    LOAD(u32, PFN_SendMessageW, pSendMessageW, SendMessageW);
    LOAD(u32, PFN_PeekMessageW, pPeekMessageW, PeekMessageW);
    LOAD(u32, PFN_LoadCursorW, pLoadCursorW, LoadCursorW);
    LOAD(u32, PFN_CreateCursor, pCreateCursor, CreateCursor);
    LOAD(u32, PFN_DestroyCursor, pDestroyCursor, DestroyCursor);
    LOAD(u32, PFN_SetCursor, pSetCursor, SetCursor);
    LOAD(u32, PFN_GetCursor, pGetCursor, GetCursor);

    LOAD(g32, PFN_GetPixel, pGetPixel, GetPixel);
    LOAD(g32, PFN_CreateCompatibleDC, pCreateCompatibleDC, CreateCompatibleDC);
    LOAD(g32, PFN_CreateCompatibleBitmap, pCreateCompatibleBitmap, CreateCompatibleBitmap);
    LOAD(g32, PFN_SelectObject, pSelectObject, SelectObject);
    LOAD(g32, PFN_DeleteObject, pDeleteObject, DeleteObject);
    LOAD(g32, PFN_DeleteDC, pDeleteDC, DeleteDC);

    /* 1. Detached console checks */
    FreeConsole();
    CHECK(pGetConsoleWindow() == NULL);
    SMALL_RECT sample_rc = { 0, 0, 3, 3 };
    CHECK(!pInvalidateConsoleDIBits(INVALID_HANDLE_VALUE, &sample_rc)
          && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!pSetConsoleCursor(INVALID_HANDLE_VALUE, NULL)
          && GetLastError() == ERROR_INVALID_HANDLE);

    BITMAPINFOHEADER detached_hdr;
    fill_bmi_header(&detached_hdr, 8, -8, 32, 8 * 8 * 4, 0);
    CONSOLE_GRAPHICS_BUFFER_INFO_LOCAL detached_gbi = {
        sizeof(detached_hdr), (LPBITMAPINFO)&detached_hdr, DIB_RGB_COLORS, NULL, NULL
    };
    CHECK(CreateConsoleScreenBuffer(
              GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
              NULL, CONSOLE_GRAPHICS_BUFFER_LOCAL, &detached_gbi) == INVALID_HANDLE_VALUE
          && GetLastError() == ERROR_INVALID_HANDLE);

    /* 2. Attach fresh console & validate negative / fault-safety cases */
    CHECK(AllocConsole());
    HANDLE hText = CreateConsoleScreenBuffer(
        GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
        NULL, CONSOLE_TEXTMODE_BUFFER, NULL);
    CHECK(hText != INVALID_HANDLE_VALUE);

    CHECK(CreateConsoleScreenBuffer(
              GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
              NULL, CONSOLE_GRAPHICS_BUFFER_LOCAL, NULL) == INVALID_HANDLE_VALUE
          && GetLastError() == ERROR_INVALID_PARAMETER);

    CONSOLE_GRAPHICS_BUFFER_INFO_LOCAL bad_gbi = detached_gbi;
    bad_gbi.dwBitMapInfoLength = 0xFFE8u;
    CHECK(CreateConsoleScreenBuffer(
              GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
              NULL, CONSOLE_GRAPHICS_BUFFER_LOCAL, &bad_gbi) == INVALID_HANDLE_VALUE
          && GetLastError() == ERROR_ARITHMETIC_OVERFLOW_LOCAL);

    BITMAPINFOHEADER zero_hdr;
    fill_bmi_header(&zero_hdr, 8, -8, 32, 0, 0);
    bad_gbi.dwBitMapInfoLength = sizeof(zero_hdr);
    bad_gbi.lpBitMapInfo = (LPBITMAPINFO)&zero_hdr;
    CHECK(CreateConsoleScreenBuffer(
              GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
              NULL, CONSOLE_GRAPHICS_BUFFER_LOCAL, &bad_gbi) == INVALID_HANDLE_VALUE
          && GetLastError() == ERROR_INVALID_PARAMETER);

    void *ro_page = VirtualAlloc(NULL, 0x4000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    memcpy(ro_page, &detached_gbi, sizeof(detached_gbi));
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 0x4000, PAGE_READONLY, &old_prot));
    CHECK(CreateConsoleScreenBuffer(
              GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
              NULL, CONSOLE_GRAPHICS_BUFFER_LOCAL, ro_page) == INVALID_HANDLE_VALUE
          && GetLastError() == ERROR_NOACCESS);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));

    /* 3. Create 16x12 32bpp graphics buffer via odd-aligned GBI + BITMAPINFO */
    BYTE bmi_raw[sizeof(BITMAPINFOHEADER) + 2];
    memset(bmi_raw, 0xAA, sizeof(bmi_raw));
    BITMAPINFOHEADER hdr32;
    fill_bmi_header(&hdr32, 16, -12, 32, 16 * 12 * 4, 0);
    memcpy(bmi_raw + 1, &hdr32, sizeof(hdr32));

    BYTE gbi_raw[sizeof(CONSOLE_GRAPHICS_BUFFER_INFO_LOCAL) + 2];
    memset(gbi_raw, 0xBB, sizeof(gbi_raw));
    CONSOLE_GRAPHICS_BUFFER_INFO_LOCAL gbi_in;
    memset(&gbi_in, 0, sizeof(gbi_in));
    gbi_in.dwBitMapInfoLength = sizeof(BITMAPINFOHEADER);
    gbi_in.lpBitMapInfo = (LPBITMAPINFO)(bmi_raw + 1);
    gbi_in.dwUsage = DIB_RGB_COLORS;
    memcpy(gbi_raw + 1, &gbi_in, sizeof(gbi_in));

    HANDLE hGfx = CreateConsoleScreenBuffer(
        GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
        NULL, CONSOLE_GRAPHICS_BUFFER_LOCAL, gbi_raw + 1);
    CHECK(hGfx != INVALID_HANDLE_VALUE);
    CHECK(gbi_raw[0] == 0xBB && gbi_raw[sizeof(gbi_raw) - 1] == 0xBB);

    CONSOLE_GRAPHICS_BUFFER_INFO_LOCAL gbi_out;
    memcpy(&gbi_out, gbi_raw + 1, sizeof(gbi_out));
    CHECK(gbi_out.hMutex != NULL && gbi_out.lpBitMap != NULL);

    CONSOLE_SCREEN_BUFFER_INFO csbi;
    CHECK(GetConsoleScreenBufferInfo(hGfx, &csbi));
    CHECK(csbi.dwSize.X == 16 && csbi.dwSize.Y == 12);
    CHECK(csbi.srWindow.Left == 0 && csbi.srWindow.Top == 0
          && csbi.srWindow.Right == 15 && csbi.srWindow.Bottom == 11);

    /* Text-mode, read-only, null rect, and PAGE_NOACCESS rect rejections */
    CHECK(!pInvalidateConsoleDIBits(hText, &sample_rc)
          && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pInvalidateConsoleDIBits(hGfx, NULL)
          && GetLastError() == ERROR_INVALID_PARAMETER);

    void *noacc = VirtualAlloc(NULL, 0x4000, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS);
    CHECK(noacc != NULL);
    CHECK(!pInvalidateConsoleDIBits(hGfx, (const SMALL_RECT *)noacc)
          && GetLastError() == ERROR_NOACCESS);
    CHECK(VirtualFree(noacc, 0, MEM_RELEASE));

    CONSOLE_GRAPHICS_BUFFER_INFO_LOCAL ro_gbi = detached_gbi;
    HANDLE hGfxRo = CreateConsoleScreenBuffer(
        GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE,
        NULL, CONSOLE_GRAPHICS_BUFFER_LOCAL, &ro_gbi);
    CHECK(hGfxRo != INVALID_HANDLE_VALUE && ro_gbi.hMutex != NULL);
    CHECK(!pInvalidateConsoleDIBits(hGfxRo, &sample_rc)
          && GetLastError() == ERROR_ACCESS_DENIED);

    /* 4. Activate hGfx & verify ConsoleWindowClass + partial-rect DIB readback */
    CHECK(SetConsoleActiveScreenBuffer(hGfx));
    HWND hwnd = pGetConsoleWindow();
    CHECK(hwnd != NULL && pIsWindow(hwnd));
    WCHAR cls[32];
    int clen = pGetClassNameW(hwnd, cls, 32);
    CHECK(clen > 0 && wcscmp(cls, L"ConsoleWindowClass") == 0);

    /* Same-thread reentrant hMutex hold across odd-aligned SMALL_RECT invalidation */
    CHECK(WaitForSingleObject(gbi_out.hMutex, INFINITE) == WAIT_OBJECT_0);
    BYTE *bits = (BYTE *)gbi_out.lpBitMap;
    /* (0, 0): BGR = [0x10, 0x20, 0x30] -> COLORREF 0x00102030 (outside rect) */
    bits[0] = 0x10; bits[1] = 0x20; bits[2] = 0x30; bits[3] = 0xFF;
    /* (2, 3): BGR = [0x78, 0x56, 0x34] -> COLORREF 0x00785634 (inside rect) */
    BYTE *p23 = bits + (3 * 16 + 2) * 4;
    p23[0] = 0x78; p23[1] = 0x56; p23[2] = 0x34; p23[3] = 0xFF;
    /* (5, 6): BGR = [0xEF, 0xCD, 0xAB] -> COLORREF 0x00EFCDAB (inside rect) */
    BYTE *p56 = bits + (6 * 16 + 5) * 4;
    p56[0] = 0xEF; p56[1] = 0xCD; p56[2] = 0xAB; p56[3] = 0xFF;

    BYTE rect_raw[sizeof(SMALL_RECT) + 2];
    memset(rect_raw, 0xDD, sizeof(rect_raw));
    SMALL_RECT sub_rc = { 2, 3, 5, 6 };
    memcpy(rect_raw + 1, &sub_rc, sizeof(sub_rc));
    CHECK(pInvalidateConsoleDIBits(hGfx, (const SMALL_RECT *)(rect_raw + 1)));
    CHECK(rect_raw[0] == 0xDD && rect_raw[sizeof(rect_raw) - 1] == 0xDD);
    CHECK(ReleaseMutex(gbi_out.hMutex));

    HDC hdc = pGetDC(hwnd);
    CHECK(hdc != NULL);
    CHECK(pGetPixel(hdc, 2, 3) == RGB(0x34, 0x56, 0x78));
    CHECK(pGetPixel(hdc, 5, 6) == RGB(0xAB, 0xCD, 0xEF));
    CHECK(pGetPixel(hdc, 0, 0) == RGB(0x00, 0x00, 0x00));

    SMALL_RECT top_rc = { 0, 0, 1, 1 };
    CHECK(pInvalidateConsoleDIBits(hGfx, &top_rc));
    CHECK(pGetPixel(hdc, 0, 0) == RGB(0x30, 0x20, 0x10));
    CHECK(pGetPixel(hdc, 2, 3) == RGB(0x34, 0x56, 0x78));
    pReleaseDC(hwnd, hdc);

    /* Scrolled viewport via SetConsoleWindowInfo: DIB (2,3) -> client (0,0) */
    SMALL_RECT scroll_win = { 2, 3, 9, 10 };
    CHECK(SetConsoleWindowInfo(hGfx, TRUE, &scroll_win));
    CHECK(pInvalidateConsoleDIBits(hGfx, &scroll_win));
    HDC hdc_scroll = pGetDC(hwnd);
    CHECK(hdc_scroll != NULL);
    CHECK(pGetPixel(hdc_scroll, 0, 0) == RGB(0x34, 0x56, 0x78));
    CHECK(pGetPixel(hdc_scroll, 3, 3) == RGB(0xAB, 0xCD, 0xEF));
    pReleaseDC(hwnd, hdc_scroll);

    SMALL_RECT full_win = { 0, 0, 15, 11 };
    CHECK(SetConsoleWindowInfo(hGfx, TRUE, &full_win));
    CHECK(pInvalidateConsoleDIBits(hGfx, &full_win));
    hdc = pGetDC(hwnd);
    CHECK(hdc != NULL);

    /* WM_PAINT and PrintWindow observe live DIB updates */
    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    CHECK(IsWindowVisible(hwnd));
    BYTE *p11 = bits + (1 * 16 + 1) * 4;
    p11[0] = 0x44; p11[1] = 0x55; p11[2] = 0x66; p11[3] = 0xFF;
    CHECK(pInvalidateRect(hwnd, NULL, FALSE));
    CHECK(pUpdateWindow(hwnd));
    CHECK(pGetPixel(hdc, 1, 1) == RGB(0x66, 0x55, 0x44));

    HDC memdc = pCreateCompatibleDC(hdc);
    HBITMAP membm = pCreateCompatibleBitmap(hdc, 16, 12);
    CHECK(memdc != NULL && membm != NULL);
    HGDIOBJ old_bm = pSelectObject(memdc, membm);
    CHECK(pPrintWindow(hwnd, memdc, PW_CLIENTONLY_LOCAL));
    CHECK(pGetPixel(memdc, 1, 1) == RGB(0x66, 0x55, 0x44));
    CHECK(pGetPixel(memdc, 2, 3) == RGB(0x34, 0x56, 0x78));
    pSelectObject(memdc, old_bm);
    pDeleteObject(membm);
    pDeleteDC(memdc);

    /* Cross-thread hMutex synchronization + early client CloseHandle(hMutex) */
    CHECK(WaitForSingleObject(gbi_out.hMutex, INFINITE) == WAIT_OBJECT_0);
    WorkerArgs wargs = { pInvalidateConsoleDIBits, hGfx, { 4, 4, 4, 4 }, FALSE };
    HANDLE hThread = CreateThread(NULL, 0, invalidate_worker, &wargs, 0, NULL);
    CHECK(hThread != NULL);
    Sleep(20);
    BYTE *p44 = bits + (4 * 16 + 4) * 4;
    p44[0] = 0x99; p44[1] = 0x88; p44[2] = 0x77; p44[3] = 0xFF;
    CHECK(ReleaseMutex(gbi_out.hMutex));
    CHECK(WaitForSingleObject(hThread, 5000) == WAIT_OBJECT_0);
    CHECK(wargs.ok);
    CHECK(CloseHandle(hThread));
    CHECK(pGetPixel(hdc, 4, 4) == RGB(0x77, 0x88, 0x99));

    CHECK(CloseHandle(gbi_out.hMutex));
    p44[0] = 0x12; p44[1] = 0x34; p44[2] = 0x56; p44[3] = 0xFF;
    SMALL_RECT p44_rc = { 4, 4, 4, 4 };
    CHECK(pInvalidateConsoleDIBits(hGfx, &p44_rc));
    CHECK(pGetPixel(hdc, 4, 4) == RGB(0x56, 0x34, 0x12));

    /* 5. Second inactive 8bpp indexed buffer with positive biHeight (+8 -> top-down) */
    struct {
        BITMAPINFOHEADER hdr;
        RGBQUAD colors[4];
    } bmi8;
    fill_bmi_header(&bmi8.hdr, 8, 8, 8, 8 * 8, 4);
    memset(bmi8.colors, 0, sizeof(bmi8.colors));
    bmi8.colors[1].rgbBlue = 0xAA;
    bmi8.colors[1].rgbGreen = 0xBB;
    bmi8.colors[1].rgbRed = 0xCC;

    CONSOLE_GRAPHICS_BUFFER_INFO_LOCAL gbi2 = {
        sizeof(bmi8), (LPBITMAPINFO)&bmi8, DIB_RGB_COLORS, NULL, NULL
    };
    HANDLE hGfx2 = CreateConsoleScreenBuffer(
        GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
        NULL, CONSOLE_GRAPHICS_BUFFER_LOCAL, &gbi2);
    CHECK(hGfx2 != INVALID_HANDLE_VALUE && gbi2.hMutex != NULL && gbi2.lpBitMap != NULL);
    ((BYTE *)gbi2.lpBitMap)[1 * 8 + 2] = 1;

    /* Inactive buffer invalidation succeeds without clobbering active hGfx */
    SMALL_RECT rc8 = { 0, 0, 7, 7 };
    CHECK(pInvalidateConsoleDIBits(hGfx2, &rc8));
    CHECK(pGetPixel(hdc, 2, 3) == RGB(0x34, 0x56, 0x78));
    pReleaseDC(hwnd, hdc);

    /* Activating hGfx2 resizes and paints its indexed DIB onto ConsoleWindowClass */
    CHECK(SetConsoleActiveScreenBuffer(hGfx2));
    HDC hdc2 = pGetDC(hwnd);
    CHECK(hdc2 != NULL);
    CHECK(pGetPixel(hdc2, 2, 1) == RGB(0xCC, 0xBB, 0xAA));
    CHECK(pGetPixel(hdc2, 0, 0) == RGB(0x00, 0x00, 0x00));
    pReleaseDC(hwnd, hdc2);

    /* 6. SetConsoleCursor + WM_SETCURSOR / ShowConsoleCursor / buffer switch / reset */
    HCURSOR hArrow = pLoadCursorW(NULL, (LPCWSTR)(uintptr_t)32512u);
    HCURSOR hCross = pLoadCursorW(NULL, (LPCWSTR)(uintptr_t)32515u);
    BYTE and_mask[32], xor_mask[32];
    memset(and_mask, 0xFF, sizeof(and_mask));
    memset(xor_mask, 0x01, sizeof(xor_mask));
    HCURSOR hCustom = pCreateCursor(NULL, 2, 2, 16, 16, and_mask, xor_mask);
    CHECK(hArrow != NULL && hCross != NULL && hCustom != NULL && hCustom != hArrow);

    CHECK(!pSetConsoleCursor(hText, hCustom) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!pSetConsoleCursor(hGfxRo, hCustom) && GetLastError() == ERROR_ACCESS_DENIED);

    CHECK(SetConsoleActiveScreenBuffer(hGfx));
    MSG msg;
    while (pPeekMessageW(&msg, hwnd, WM_SETCURSOR, WM_SETCURSOR, PM_REMOVE)) {}

    CHECK(pSetConsoleCursor(hGfx, hCustom));
    CHECK(pPeekMessageW(&msg, hwnd, WM_SETCURSOR, WM_SETCURSOR, PM_REMOVE));
    CHECK(msg.message == WM_SETCURSOR && msg.wParam == 0 && msg.lParam == (LPARAM)-1);

    pSetCursor(hArrow);
    CHECK(pSendMessageW(hwnd, WM_SETCURSOR, (WPARAM)hwnd, MAKELONG(HTCLIENT, WM_MOUSEMOVE)) == 1);
    CHECK(pGetCursor() == hCustom);

    CHECK(pShowConsoleCursor(hGfx, FALSE) == -1);
    CHECK(pSendMessageW(hwnd, WM_SETCURSOR, (WPARAM)hwnd, MAKELONG(HTCLIENT, WM_MOUSEMOVE)) == 1);
    CHECK(pGetCursor() == NULL);

    CHECK(pShowConsoleCursor(hGfx, TRUE) == 0);
    CHECK(pSendMessageW(hwnd, WM_SETCURSOR, (WPARAM)hwnd, MAKELONG(HTCLIENT, WM_MOUSEMOVE)) == 1);
    CHECK(pGetCursor() == hCustom);

    /* Independent cursor on hGfx2 takes effect upon SetConsoleActiveScreenBuffer */
    CHECK(pSetConsoleCursor(hGfx2, hCross));
    CHECK(pSendMessageW(hwnd, WM_SETCURSOR, (WPARAM)hwnd, MAKELONG(HTCLIENT, WM_MOUSEMOVE)) == 1);
    CHECK(pGetCursor() == hCustom);

    CHECK(SetConsoleActiveScreenBuffer(hGfx2));
    CHECK(pSendMessageW(hwnd, WM_SETCURSOR, (WPARAM)hwnd, MAKELONG(HTCLIENT, WM_MOUSEMOVE)) == 1);
    CHECK(pGetCursor() == hCross);

    /* NULL resets cursor back to IDC_ARROW */
    CHECK(pSetConsoleCursor(hGfx2, NULL));
    CHECK(pSendMessageW(hwnd, WM_SETCURSOR, (WPARAM)hwnd, MAKELONG(HTCLIENT, WM_MOUSEMOVE)) == 1);
    CHECK(pGetCursor() == hArrow);

    /* Cleanup and FreeConsole window lifetime verification */
    CHECK(pDestroyCursor(hCustom));
    CHECK(CloseHandle(ro_gbi.hMutex));
    CHECK(CloseHandle(hGfxRo));
    CHECK(CloseHandle(gbi2.hMutex));
    CHECK(CloseHandle(hGfx2));
    CHECK(CloseHandle(hGfx));
    CHECK(CloseHandle(hText));

    FreeConsole();
    CHECK(!pIsWindow(hwnd));
    CHECK(pGetConsoleWindow() == NULL);

    puts("PASS zero_bitmap282");
    return 0;
}
