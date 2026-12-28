// Verified Win64 guest regression for software screen-capture cursor control:
//   - win32u!NtUserEnableSoftwareCursorForScreenCapture(BOOL) -> BOOL
//   - user32!#2606 (-noname forwarder to NtUserEnableSoftwareCursorForScreenCapture)
//
// Retail Win11 26100.863 win32kfull.sys verification:
//   - NtUserEnableSoftwareCursorForScreenCapture (0x1c025e580):
//     enters user crit, gates on IsCurrentProcessDwm (0x1c00bb520), returning
//     FALSE without modifying LastError when not DWM; compares raw BOOL against
//     W32GetUserSessionState()+0x8b88, calls ChangeComposableCursor (0x1c0253598)
//     to update the composable cursor count/state at +0x8b80/+0x8b84 on change,
//     stores raw BOOL at +0x8b88, and returns TRUE preserving LastError.
//
// Link requirements: none (default CRT + kernel32 only); win32u.dll,
// user32.dll, and gdi32.dll are resolved dynamically via LoadLibraryA and
// GetProcAddress.
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p##name != NULL)

typedef LONG NTSTATUS;

#define NT_STATUS_SUCCESS          ((NTSTATUS)0x00000000L)
#define DXGI_FORMAT_B8G8R8A8_UNORM 87u

#ifndef WAIT_OBJECT_0
#define WAIT_OBJECT_0 0u
#endif
#ifndef COLOR_DESKTOP
#define COLOR_DESKTOP 1
#endif
#ifndef DIB_RGB_COLORS
#define DIB_RGB_COLORS 0u
#endif
#ifndef BI_RGB
#define BI_RGB 0u
#endif

#define CAP_X      32
#define CAP_Y      32
#define CAP_W      96u
#define CAP_H      96u
#define CAP_BYTES  (CAP_W * CAP_H * 4u)

#define CUR_W      32u
#define CUR_H      32u
#define CUR_HOT_X  3u
#define CUR_HOT_Y  5u
#define CUR_BOX_X0 8u
#define CUR_BOX_X1 16u
#define CUR_BOX_Y0 10u
#define CUR_BOX_Y1 18u

typedef BOOL     (WINAPI *PFN_EnableSoftwareCursor)(BOOL);
typedef NTSTATUS (WINAPI *PFN_NtDCompositionCreateConnection)(BOOL, HANDLE, HANDLE *);
typedef NTSTATUS (WINAPI *PFN_NtDCompositionDestroyConnection)(HANDLE);
typedef NTSTATUS (WINAPI *PFN_NtDesktopCaptureBits)(
    const uint64_t *, int, int, UINT, UINT, UINT, HANDLE, HANDLE);

typedef HICON    (WINAPI *PFN_CreateIconIndirect)(PICONINFO);
typedef BOOL     (WINAPI *PFN_DestroyCursor)(HCURSOR);
typedef HCURSOR  (WINAPI *PFN_SetCursor)(HCURSOR);
typedef BOOL     (WINAPI *PFN_SetCursorPos)(int, int);
typedef BOOL     (WINAPI *PFN_GetCursorPos)(LPPOINT);
typedef DWORD    (WINAPI *PFN_GetSysColor)(int);

typedef HBITMAP  (WINAPI *PFN_CreateDIBSection)(
    HDC, const BITMAPINFO *, UINT, void **, HANDLE, DWORD);
typedef HBITMAP  (WINAPI *PFN_CreateBitmap)(int, int, UINT, UINT, const void *);
typedef BOOL     (WINAPI *PFN_DeleteObject)(HGDIOBJ);

static uint8_t g_baseline[CAP_BYTES];
static uint8_t g_capture[CAP_BYTES];

static int capture_desktop_bgra(
    PFN_NtDesktopCaptureBits pCapture,
    HANDLE ev,
    HANDLE sec,
    uint8_t out_buf[CAP_BYTES]
) {
    void *wview = MapViewOfFile(sec, FILE_MAP_WRITE, 0, 0, CAP_BYTES);
    if (!wview) return 0;
    memset(wview, 0x5A, CAP_BYTES);
    if (!UnmapViewOfFile(wview)) return 0;

    if (!ResetEvent(ev)) return 0;
    if (pCapture(NULL, CAP_X, CAP_Y, CAP_W, CAP_H, DXGI_FORMAT_B8G8R8A8_UNORM, ev, sec)
        != NT_STATUS_SUCCESS) {
        return 0;
    }
    if (WaitForSingleObject(ev, 5000) != WAIT_OBJECT_0) return 0;

    const void *rview = MapViewOfFile(sec, FILE_MAP_READ, 0, 0, CAP_BYTES);
    if (!rview) return 0;
    memcpy(out_buf, rview, CAP_BYTES);
    if (!UnmapViewOfFile(rview)) return 0;
    return 1;
}

static int verify_cursor_composited(
    const uint8_t cap[CAP_BYTES],
    const uint8_t baseline[CAP_BYTES],
    int pos_x,
    int pos_y,
    const uint8_t cur_px[4]
) {
    int tl_x = pos_x - (int)CUR_HOT_X - CAP_X;
    int tl_y = pos_y - (int)CUR_HOT_Y - CAP_Y;
    int bx0 = tl_x + (int)CUR_BOX_X0;
    int bx1 = tl_x + (int)CUR_BOX_X1;
    int by0 = tl_y + (int)CUR_BOX_Y0;
    int by1 = tl_y + (int)CUR_BOX_Y1;
    if (bx0 < 0 || by0 < 0 || bx1 > (int)CAP_W || by1 > (int)CAP_H) return 0;

    for (UINT y = 0u; y < CAP_H; ++y) {
        for (UINT x = 0u; x < CAP_W; ++x) {
            size_t off = ((size_t)y * (size_t)CAP_W + (size_t)x) * 4u;
            int in_box = ((int)x >= bx0 && (int)x < bx1 &&
                          (int)y >= by0 && (int)y < by1);
            if (in_box) {
                if (memcmp(cap + off, cur_px, 4u) != 0) return 0;
                if (memcmp(baseline + off, cur_px, 4u) == 0) return 0;
            } else {
                if (memcmp(cap + off, baseline + off, 4u) != 0) return 0;
            }
        }
    }
    return 1;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    HMODULE g32  = LoadLibraryA("gdi32.dll");
    CHECK(w32u != NULL && u32 != NULL && g32 != NULL);
    CHECK(is_port_builtin(w32u) && is_port_builtin(u32) && is_port_builtin(g32));

    BIND(w32u, NtUserEnableSoftwareCursorForScreenCapture, PFN_EnableSoftwareCursor);
    PFN_EnableSoftwareCursor pEnableOrd2606 =
        (PFN_EnableSoftwareCursor)(void *)GetProcAddress(u32, MAKEINTRESOURCEA(2606));
    CHECK(pEnableOrd2606 != NULL);
    CHECK(GetProcAddress(u32, "EnableSoftwareCursorForScreenCapture") == NULL);

    BIND(w32u, NtDCompositionCreateConnection, PFN_NtDCompositionCreateConnection);
    BIND(w32u, NtDCompositionDestroyConnection, PFN_NtDCompositionDestroyConnection);
    BIND(w32u, NtDesktopCaptureBits, PFN_NtDesktopCaptureBits);

    BIND(u32, CreateIconIndirect, PFN_CreateIconIndirect);
    BIND(u32, DestroyCursor, PFN_DestroyCursor);
    BIND(u32, SetCursor, PFN_SetCursor);
    BIND(u32, SetCursorPos, PFN_SetCursorPos);
    BIND(u32, GetCursorPos, PFN_GetCursorPos);
    BIND(u32, GetSysColor, PFN_GetSysColor);

    BIND(g32, CreateDIBSection, PFN_CreateDIBSection);
    BIND(g32, CreateBitmap, PFN_CreateBitmap);
    BIND(g32, DeleteObject, PFN_DeleteObject);

    HANDLE cap_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE cap_sec = CreateFileMappingW(
        INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0u, (DWORD)CAP_BYTES, NULL);
    CHECK(cap_ev != NULL && cap_sec != NULL);

    // Build a real 32x32 custom BGRA alpha cursor with hotspot (3, 5) and an
    // opaque 8x8 block guaranteed distinct from COLOR_DESKTOP, surrounded by
    // transparent pixels and a matching 1-bpp AND mask.
    DWORD desk_cr = pGetSysColor(COLOR_DESKTOP);
    uint8_t cur_px[4];
    cur_px[0] = (uint8_t)(((desk_cr >> 16) & 0xFFu) ^ 0xC3u);
    cur_px[1] = (uint8_t)(((desk_cr >> 8) & 0xFFu) ^ 0x5Au);
    cur_px[2] = (uint8_t)((desk_cr & 0xFFu) ^ 0xA5u);
    cur_px[3] = 0xFFu;

    BITMAPINFO bmi;
    memset(&bmi, 0, sizeof(bmi));
    bmi.bmiHeader.biSize = (DWORD)sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biWidth = (LONG)CUR_W;
    bmi.bmiHeader.biHeight = -(LONG)CUR_H;
    bmi.bmiHeader.biPlanes = 1u;
    bmi.bmiHeader.biBitCount = 32u;
    bmi.bmiHeader.biCompression = BI_RGB;

    void *dib_bits = NULL;
    HBITMAP hbm_color = pCreateDIBSection(
        NULL, &bmi, DIB_RGB_COLORS, &dib_bits, NULL, 0u);
    CHECK(hbm_color != NULL && dib_bits != NULL);
    memset(dib_bits, 0, CUR_W * CUR_H * 4u);

    uint8_t mask_bits[CUR_H * (CUR_W / 8u)];
    memset(mask_bits, 0xFF, sizeof(mask_bits));
    for (UINT y = CUR_BOX_Y0; y < CUR_BOX_Y1; ++y) {
        for (UINT x = CUR_BOX_X0; x < CUR_BOX_X1; ++x) {
            size_t off = ((size_t)y * (size_t)CUR_W + (size_t)x) * 4u;
            memcpy((uint8_t *)dib_bits + off, cur_px, 4u);
            mask_bits[y * (CUR_W / 8u) + (x >> 3u)] &= (uint8_t)~(0x80u >> (x & 7u));
        }
    }

    HBITMAP hbm_mask = pCreateBitmap((int)CUR_W, (int)CUR_H, 1u, 1u, mask_bits);
    CHECK(hbm_mask != NULL);

    ICONINFO ii;
    memset(&ii, 0, sizeof(ii));
    ii.fIcon = FALSE;
    ii.xHotspot = CUR_HOT_X;
    ii.yHotspot = CUR_HOT_Y;
    ii.hbmMask = hbm_mask;
    ii.hbmColor = hbm_color;
    HCURSOR hcur = (HCURSOR)pCreateIconIndirect(&ii);
    CHECK(hcur != NULL);
    CHECK(pDeleteObject(hbm_color));
    CHECK(pDeleteObject(hbm_mask));

    const int pos1_x = 51, pos1_y = 55;
    const int pos2_x = 75, pos2_y = 77;
    HCURSOR prev_cur = pSetCursor(hcur);
    CHECK(pSetCursorPos(pos1_x, pos1_y));
    POINT pt = { 0, 0 };
    CHECK(pGetCursorPos(&pt) && pt.x == pos1_x && pt.y == pos1_y);

    // Baseline capture before DWM connection: hardware cursor is not composited.
    CHECK(capture_desktop_bgra(pNtDesktopCaptureBits, cap_ev, cap_sec, g_baseline));

    // 1. DWM gate before connection: both win32u and user32 #2606 return FALSE,
    //    preserve LastError, and leave desktop capture identical to baseline.
    SetLastError(0x67401111u);
    CHECK(pNtUserEnableSoftwareCursorForScreenCapture(TRUE) == FALSE &&
          GetLastError() == 0x67401111u);
    SetLastError(0x67401112u);
    CHECK(pNtUserEnableSoftwareCursorForScreenCapture(FALSE) == FALSE &&
          GetLastError() == 0x67401112u);
    SetLastError(0x67401113u);
    CHECK(pEnableOrd2606(TRUE) == FALSE && GetLastError() == 0x67401113u);
    SetLastError(0x67401114u);
    CHECK(pEnableOrd2606(FALSE) == FALSE && GetLastError() == 0x67401114u);

    CHECK(capture_desktop_bgra(pNtDesktopCaptureBits, cap_ev, cap_sec, g_capture));
    CHECK(memcmp(g_capture, g_baseline, CAP_BYTES) == 0);

    // 2. Connect guest-local compositor and verify positive live cursor capture.
    HANDLE peer = NULL;
    CHECK(pNtDCompositionCreateConnection(TRUE, NULL, &peer) == NT_STATUS_SUCCESS &&
          peer != NULL);

    CHECK(capture_desktop_bgra(pNtDesktopCaptureBits, cap_ev, cap_sec, g_capture));
    CHECK(memcmp(g_capture, g_baseline, CAP_BYTES) == 0);

    SetLastError(0x67402221u);
    CHECK(pNtUserEnableSoftwareCursorForScreenCapture(TRUE) == TRUE &&
          GetLastError() == 0x67402221u);
    // Repeated identical raw BOOL (1) is idempotent.
    SetLastError(0x67402222u);
    CHECK(pEnableOrd2606(TRUE) == TRUE && GetLastError() == 0x67402222u);

    CHECK(capture_desktop_bgra(pNtDesktopCaptureBits, cap_ev, cap_sec, g_capture));
    CHECK(verify_cursor_composited(g_capture, g_baseline, pos1_x, pos1_y, cur_px));

    // Moving the live cursor updates the captured pixels and restores old area.
    CHECK(pSetCursorPos(pos2_x, pos2_y));
    CHECK(pGetCursorPos(&pt) && pt.x == pos2_x && pt.y == pos2_y);
    CHECK(capture_desktop_bgra(pNtDesktopCaptureBits, cap_ev, cap_sec, g_capture));
    CHECK(verify_cursor_composited(g_capture, g_baseline, pos2_x, pos2_y, cur_px));

    // 3. Disable switches back from composited cursor to hardware cursor.
    SetLastError(0x67403331u);
    CHECK(pEnableOrd2606(FALSE) == TRUE && GetLastError() == 0x67403331u);
    CHECK(capture_desktop_bgra(pNtDesktopCaptureBits, cap_ev, cap_sec, g_capture));
    CHECK(memcmp(g_capture, g_baseline, CAP_BYTES) == 0);

    SetLastError(0x67403332u);
    CHECK(pNtUserEnableSoftwareCursorForScreenCapture(FALSE) == TRUE &&
          GetLastError() == 0x67403332u);
    CHECK(capture_desktop_bgra(pNtDesktopCaptureBits, cap_ev, cap_sec, g_capture));
    CHECK(memcmp(g_capture, g_baseline, CAP_BYTES) == 0);

    // 4. Re-enable (including retail distinct nonzero raw BOOL refcount), then
    //    verify disconnect + reconnect resets state on both DestroyConnection
    //    and final CloseHandle.
    SetLastError(0x67404441u);
    CHECK(pEnableOrd2606(TRUE) == TRUE && GetLastError() == 0x67404441u);
    CHECK(capture_desktop_bgra(pNtDesktopCaptureBits, cap_ev, cap_sec, g_capture));
    CHECK(verify_cursor_composited(g_capture, g_baseline, pos2_x, pos2_y, cur_px));

    SetLastError(0x67404442u);
    CHECK(pNtUserEnableSoftwareCursorForScreenCapture(2) == TRUE &&
          GetLastError() == 0x67404442u);
    SetLastError(0x67404443u);
    CHECK(pEnableOrd2606(FALSE) == TRUE && GetLastError() == 0x67404443u);
    CHECK(capture_desktop_bgra(pNtDesktopCaptureBits, cap_ev, cap_sec, g_capture));
    CHECK(verify_cursor_composited(g_capture, g_baseline, pos2_x, pos2_y, cur_px));

    CHECK(pNtDCompositionDestroyConnection(peer) == NT_STATUS_SUCCESS);
    peer = NULL;
    SetLastError(0x67405551u);
    CHECK(pNtUserEnableSoftwareCursorForScreenCapture(TRUE) == FALSE &&
          GetLastError() == 0x67405551u);
    SetLastError(0x67405552u);
    CHECK(pEnableOrd2606(FALSE) == FALSE && GetLastError() == 0x67405552u);
    CHECK(capture_desktop_bgra(pNtDesktopCaptureBits, cap_ev, cap_sec, g_capture));
    CHECK(memcmp(g_capture, g_baseline, CAP_BYTES) == 0);

    CHECK(pNtDCompositionCreateConnection(TRUE, NULL, &peer) == NT_STATUS_SUCCESS &&
          peer != NULL);
    CHECK(capture_desktop_bgra(pNtDesktopCaptureBits, cap_ev, cap_sec, g_capture));
    CHECK(memcmp(g_capture, g_baseline, CAP_BYTES) == 0);

    SetLastError(0x67406661u);
    CHECK(pNtUserEnableSoftwareCursorForScreenCapture(TRUE) == TRUE &&
          GetLastError() == 0x67406661u);
    CHECK(capture_desktop_bgra(pNtDesktopCaptureBits, cap_ev, cap_sec, g_capture));
    CHECK(verify_cursor_composited(g_capture, g_baseline, pos2_x, pos2_y, cur_px));

    CHECK(CloseHandle(peer));
    peer = NULL;
    SetLastError(0x67407771u);
    CHECK(pNtUserEnableSoftwareCursorForScreenCapture(TRUE) == FALSE &&
          GetLastError() == 0x67407771u);
    CHECK(capture_desktop_bgra(pNtDesktopCaptureBits, cap_ev, cap_sec, g_capture));
    CHECK(memcmp(g_capture, g_baseline, CAP_BYTES) == 0);

    CHECK(pNtDCompositionCreateConnection(TRUE, NULL, &peer) == NT_STATUS_SUCCESS &&
          peer != NULL);
    CHECK(capture_desktop_bgra(pNtDesktopCaptureBits, cap_ev, cap_sec, g_capture));
    CHECK(memcmp(g_capture, g_baseline, CAP_BYTES) == 0);
    CHECK(pNtDCompositionDestroyConnection(peer) == NT_STATUS_SUCCESS);
    peer = NULL;

    // 5. Release all guest resources and restore previous cursor.
    (void)pSetCursor(prev_cur);
    CHECK(pDestroyCursor(hcur));
    CHECK(CloseHandle(cap_sec));
    CHECK(CloseHandle(cap_ev));

    puts("PASS zero_software674");
    return 0;
}
