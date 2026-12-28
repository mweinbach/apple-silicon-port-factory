// Verified Win64 dynamic guest test for win32u!NtUserSetDesktopColorTransform
// and live desktop pixel composition via win32u!NtDesktopCaptureBits +
// magnification.dll fullscreen color effects:
//   - win32u!NtUserSetDesktopColorTransform(const float *matrix) -> BOOL
//
// Verifies:
// - 5x5 row-major [R, G, B, A, 1] * M persistent color transform applied to
//   live opaque guest windows observed through NtDesktopCaptureBits BGRA pixels
//   (non-symmetric channel permutation + homogeneous row-4 translation).
// - Non-commutative persistent * transient composition via MagInitialize /
//   MagSetFullscreenColorEffect, while MagGetFullscreenColorEffect remains
//   strictly independent of the persistent desktop color transform.
// - Independent identity resets for transient and persistent transforms.
// - Invalid input rejection (NULL, PAGE_NOACCESS, page-straddling 100-byte
//   buffers) without clobbering active state, unaligned (+1) and read-only and
//   exact end-of-page inputs, and LastError preservation on success and probe failure.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE 0x4000u

#define STATUS_SUCCESS_VAL         ((LONG)0x00000000L)
#define DXGI_FORMAT_B8G8R8A8_UNORM 87u

#ifndef WAIT_OBJECT_0
#define WAIT_OBJECT_0 0u
#endif
#ifndef PATCOPY
#define PATCOPY 0x00F00021u
#endif
#define PROBE_SENTINEL 0x4890BAD0u

#define WIN_X     60
#define WIN_Y     60
#define WIN_W     16
#define WIN_H     16
#define CAP_W     32u
#define CAP_H     4u
#define CAP_BYTES (CAP_W * CAP_H * 4u)

typedef struct {
    float transform[5][5];
} ColorMatrix5x5;

_Static_assert(sizeof(ColorMatrix5x5) == 100u, "5x5 float matrix must be 100 bytes");

typedef BOOL (WINAPI *PFN_NtUserSetDesktopColorTransform)(const float *);
typedef LONG (WINAPI *PFN_NtDesktopCaptureBits)(
    const uint64_t *, int, int, UINT, UINT, UINT, HANDLE, HANDLE);

typedef BOOL (WINAPI *PFN_MagInitialize)(void);
typedef BOOL (WINAPI *PFN_MagUninitialize)(void);
typedef BOOL (WINAPI *PFN_MagSetFullscreenColorEffect)(const ColorMatrix5x5 *);
typedef BOOL (WINAPI *PFN_MagGetFullscreenColorEffect)(ColorMatrix5x5 *);

typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef HDC     (WINAPI *PFN_GetWindowDC)(HWND);
typedef int     (WINAPI *PFN_ReleaseDC)(HWND, HDC);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);

typedef HBRUSH  (WINAPI *PFN_CreateSolidBrush)(COLORREF);
typedef HGDIOBJ (WINAPI *PFN_SelectObject)(HDC, HGDIOBJ);
typedef BOOL    (WINAPI *PFN_PatBlt)(HDC, int, int, int, int, DWORD);
typedef BOOL    (WINAPI *PFN_DeleteObject)(HGDIOBJ);

static void init_identity_matrix(ColorMatrix5x5 *m) {
    memset(m, 0, sizeof(*m));
    m->transform[0][0] = 1.0f;
    m->transform[1][1] = 1.0f;
    m->transform[2][2] = 1.0f;
    m->transform[3][3] = 1.0f;
    m->transform[4][4] = 1.0f;
}

static int matrix_eq(const ColorMatrix5x5 *a, const ColorMatrix5x5 *b) {
    return memcmp(a, b, sizeof(*a)) == 0;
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
    int x,
    int y,
    int w,
    int h,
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

static int capture_and_verify_windows(
    PFN_NtDesktopCaptureBits pCapture,
    HANDLE ev,
    HANDLE sec,
    const uint8_t exp_red_bgra[4],
    const uint8_t exp_blue_bgra[4]
) {
    const size_t check_bytes = CAP_BYTES + 16u;
    void *wview = MapViewOfFile(sec, FILE_MAP_WRITE, 0, 0, check_bytes);
    if (!wview) return 0;
    memset(wview, 0x5A, check_bytes);
    if (!UnmapViewOfFile(wview)) return 0;

    if (!ResetEvent(ev)) return 0;
    if (pCapture(NULL, WIN_X, WIN_Y, CAP_W, CAP_H, DXGI_FORMAT_B8G8R8A8_UNORM, ev, sec)
        != STATUS_SUCCESS_VAL) {
        return 0;
    }
    if (WaitForSingleObject(ev, 5000u) != WAIT_OBJECT_0) {
        return 0;
    }

    uint8_t buf[CAP_BYTES + 16u];
    const void *rview = MapViewOfFile(sec, FILE_MAP_READ, 0, 0, check_bytes);
    if (!rview) return 0;
    memcpy(buf, rview, check_bytes);
    if (!UnmapViewOfFile(rview)) return 0;

    if (buf[CAP_BYTES] != 0x5Au) {
        fprintf(stderr, "FAIL: sentinel byte overwritten: 0x%02X\n", buf[CAP_BYTES]);
        return 0;
    }

    // Verify all pixels on row 1 across both 16px-wide test windows.
    const size_t row_off = (size_t)CAP_W * 4u;
    for (UINT col = 0; col < (UINT)WIN_W; ++col) {
        const uint8_t *px = buf + row_off + (size_t)col * 4u;
        if (memcmp(px, exp_red_bgra, 4u) != 0) {
            fprintf(
                stderr,
                "FAIL: red-window col %u got BGRA (%02X,%02X,%02X,%02X) want (%02X,%02X,%02X,%02X)\n",
                col, px[0], px[1], px[2], px[3],
                exp_red_bgra[0], exp_red_bgra[1], exp_red_bgra[2], exp_red_bgra[3]);
            return 0;
        }
    }
    for (UINT col = (UINT)WIN_W; col < CAP_W; ++col) {
        const uint8_t *px = buf + row_off + (size_t)col * 4u;
        if (memcmp(px, exp_blue_bgra, 4u) != 0) {
            fprintf(
                stderr,
                "FAIL: blue-window col %u got BGRA (%02X,%02X,%02X,%02X) want (%02X,%02X,%02X,%02X)\n",
                col, px[0], px[1], px[2], px[3],
                exp_blue_bgra[0], exp_blue_bgra[1], exp_blue_bgra[2], exp_blue_bgra[3]);
            return 0;
        }
    }
    return 1;
}

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    HMODULE u32  = LoadLibraryW(L"user32.dll");
    HMODULE gdi  = LoadLibraryW(L"gdi32.dll");
    HMODULE mag  = LoadLibraryW(L"magnification.dll");
    CHECK(w32u != NULL && u32 != NULL && gdi != NULL && mag != NULL);

    BIND(w32u, NtUserSetDesktopColorTransform, PFN_NtUserSetDesktopColorTransform);
    BIND(w32u, NtDesktopCaptureBits, PFN_NtDesktopCaptureBits);

    BIND(mag, MagInitialize, PFN_MagInitialize);
    BIND(mag, MagUninitialize, PFN_MagUninitialize);
    BIND(mag, MagSetFullscreenColorEffect, PFN_MagSetFullscreenColorEffect);
    BIND(mag, MagGetFullscreenColorEffect, PFN_MagGetFullscreenColorEffect);

    BIND(u32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(u32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(u32, DestroyWindow, PFN_DestroyWindow);
    BIND(u32, GetWindowDC, PFN_GetWindowDC);
    BIND(u32, ReleaseDC, PFN_ReleaseDC);
    BIND(u32, DefWindowProcW, PFN_DefWindowProcW);

    BIND(gdi, CreateSolidBrush, PFN_CreateSolidBrush);
    BIND(gdi, SelectObject, PFN_SelectObject);
    BIND(gdi, PatBlt, PFN_PatBlt);
    BIND(gdi, DeleteObject, PFN_DeleteObject);

    // BGRA expected color constants (all exact 0x00 / 0xFF channels).
    static const uint8_t BGRA_RED[4]     = { 0x00u, 0x00u, 0xFFu, 0xFFu };
    static const uint8_t BGRA_GREEN[4]   = { 0x00u, 0xFFu, 0x00u, 0xFFu };
    static const uint8_t BGRA_BLUE[4]    = { 0xFFu, 0x00u, 0x00u, 0xFFu };
    static const uint8_t BGRA_YELLOW[4]  = { 0x00u, 0xFFu, 0xFFu, 0xFFu };
    static const uint8_t BGRA_CYAN[4]    = { 0xFFu, 0xFFu, 0x00u, 0xFFu };
    static const uint8_t BGRA_MAGENTA[4] = { 0xFFu, 0x00u, 0xFFu, 0xFFu };

    // 5x5 row-major matrices ([R, G, B, A, 1] * M):
    // 1. Identity
    ColorMatrix5x5 m_ident;
    init_identity_matrix(&m_ident);

    // 2. Non-symmetric 3-cycle permutation P_cyc: R->G, G->B, B->R
    //    (transposed M^T would send Red->Blue instead of Red->Green).
    ColorMatrix5x5 p_cyc;
    memset(&p_cyc, 0, sizeof(p_cyc));
    p_cyc.transform[0][1] = 1.0f;
    p_cyc.transform[1][2] = 1.0f;
    p_cyc.transform[2][0] = 1.0f;
    p_cyc.transform[3][3] = 1.0f;
    p_cyc.transform[4][4] = 1.0f;

    // 3. Channel swap R<->B plus homogeneous translation +1.0 on G (row 4, col 1).
    ColorMatrix5x5 p_perm_trans;
    memset(&p_perm_trans, 0, sizeof(p_perm_trans));
    p_perm_trans.transform[0][2] = 1.0f;
    p_perm_trans.transform[1][1] = 1.0f;
    p_perm_trans.transform[2][0] = 1.0f;
    p_perm_trans.transform[3][3] = 1.0f;
    p_perm_trans.transform[4][1] = 1.0f;
    p_perm_trans.transform[4][4] = 1.0f;

    // 4. Identity plus homogeneous translation +1.0 on G (row 4, col 1).
    ColorMatrix5x5 p_add_g;
    init_identity_matrix(&p_add_g);
    p_add_g.transform[4][1] = 1.0f;

    // 5. Transient swap G<->B (does not commute with P_cyc).
    ColorMatrix5x5 t_swap_gb;
    memset(&t_swap_gb, 0, sizeof(t_swap_gb));
    t_swap_gb.transform[0][0] = 1.0f;
    t_swap_gb.transform[1][2] = 1.0f;
    t_swap_gb.transform[2][1] = 1.0f;
    t_swap_gb.transform[3][3] = 1.0f;
    t_swap_gb.transform[4][4] = 1.0f;

    // 6. Transient reverse 3-cycle: R->B, G->R, B->G (transforms P_add_g's row-4 translation).
    ColorMatrix5x5 t_cyc_rev;
    memset(&t_cyc_rev, 0, sizeof(t_cyc_rev));
    t_cyc_rev.transform[0][2] = 1.0f;
    t_cyc_rev.transform[1][0] = 1.0f;
    t_cyc_rev.transform[2][1] = 1.0f;
    t_cyc_rev.transform[3][3] = 1.0f;
    t_cyc_rev.transform[4][4] = 1.0f;

    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE sec = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 4096u, NULL);
    CHECK(ev != NULL && sec != NULL);

    uint8_t *pair = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    uint8_t *ro = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pair != NULL && ro != NULL);
    memcpy(ro, &p_cyc, sizeof(p_cyc));
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(VirtualProtect(ro, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    // Create two side-by-side opaque guest windows:
    //   left  (60, 60, 16x16): pure Red  RGB(255, 0, 0)
    //   right (76, 60, 16x16): pure Blue RGB(0, 0, 255)
    HWND w_red = make_painted_window(
        pRegisterClassExW, pCreateWindowExW, pGetWindowDC, pReleaseDC, pDefWindowProcW,
        pCreateSolidBrush, pSelectObject, pPatBlt, pDeleteObject,
        L"ZeroColor489Red", WIN_X, WIN_Y, WIN_W, WIN_H, RGB(0xFF, 0x00, 0x00));
    HWND w_blue = make_painted_window(
        pRegisterClassExW, pCreateWindowExW, pGetWindowDC, pReleaseDC, pDefWindowProcW,
        pCreateSolidBrush, pSelectObject, pPatBlt, pDeleteObject,
        L"ZeroColor489Blue", WIN_X + WIN_W, WIN_Y, WIN_W, WIN_H, RGB(0x00, 0x00, 0xFF));

    // 1. Baseline identity desktop capture.
    CHECK(capture_and_verify_windows(pNtDesktopCaptureBits, ev, sec, BGRA_RED, BGRA_BLUE));

    // 2. Invalid input rejection (NULL, PAGE_NOACCESS, mid-page and tail-byte straddles).
    // win32kfull 26100.863, SEH target 0x2a59de: FALSE, no LastError write.
    SetLastError(PROBE_SENTINEL);
    CHECK(!pNtUserSetDesktopColorTransform(NULL));
    CHECK(GetLastError() == PROBE_SENTINEL);
    CHECK(!pNtUserSetDesktopColorTransform((const float *)(uintptr_t)1));
    CHECK(GetLastError() == PROBE_SENTINEL);

    SetLastError(PROBE_SENTINEL);
    CHECK(!pNtUserSetDesktopColorTransform((const float *)(const void *)(pair + PAGE_STRIDE)));
    CHECK(GetLastError() == PROBE_SENTINEL);

    SetLastError(PROBE_SENTINEL);
    CHECK(!pNtUserSetDesktopColorTransform(
        (const float *)(const void *)(pair + PAGE_STRIDE - 52u)));
    CHECK(GetLastError() == PROBE_SENTINEL);

    SetLastError(PROBE_SENTINEL);
    CHECK(!pNtUserSetDesktopColorTransform(
        (const float *)(const void *)(pair + PAGE_STRIDE - (sizeof(ColorMatrix5x5) - 1u))));
    CHECK(GetLastError() == PROBE_SENTINEL);

    CHECK(capture_and_verify_windows(pNtDesktopCaptureBits, ev, sec, BGRA_RED, BGRA_BLUE));

    // 3. Persistent row-major 3-cycle P_cyc from PAGE_READONLY input; LastError preserved.
    //    Red [1,0,0,1,1] * P_cyc = [0,1,0,1,1] (Green)
    //    Blue [0,0,1,1,1] * P_cyc = [1,0,0,1,1] (Red)
    SetLastError(0x48901111u);
    CHECK(pNtUserSetDesktopColorTransform((const float *)(const void *)ro));
    CHECK(GetLastError() == 0x48901111u);
    CHECK(capture_and_verify_windows(pNtDesktopCaptureBits, ev, sec, BGRA_GREEN, BGRA_RED));

    // Failed calls must not clear or corrupt the active persistent transform.
    SetLastError(PROBE_SENTINEL);
    CHECK(!pNtUserSetDesktopColorTransform(NULL));
    CHECK(GetLastError() == PROBE_SENTINEL);
    SetLastError(PROBE_SENTINEL);
    CHECK(!pNtUserSetDesktopColorTransform(
        (const float *)(const void *)(pair + PAGE_STRIDE - (sizeof(ColorMatrix5x5) - 1u))));
    CHECK(GetLastError() == PROBE_SENTINEL);
    CHECK(capture_and_verify_windows(pNtDesktopCaptureBits, ev, sec, BGRA_GREEN, BGRA_RED));

    // 4. Unaligned (+1) input with permutation + homogeneous translation (P_perm_trans),
    //    plus LastError preservation and guard sentinels.
    //    Red [1,0,0,1,1] * P_perm_trans = [0,1,1,1,1] (Cyan)
    //    Blue [0,0,1,1,1] * P_perm_trans = [1,1,0,1,1] (Yellow)
    uint8_t unaligned[sizeof(ColorMatrix5x5) + 2u];
    memset(unaligned, 0xA5, sizeof(unaligned));
    memcpy(unaligned + 1u, &p_perm_trans, sizeof(p_perm_trans));
    SetLastError(0x48902222u);
    CHECK(pNtUserSetDesktopColorTransform((const float *)(const void *)(unaligned + 1u)));
    CHECK(GetLastError() == 0x48902222u);
    CHECK(unaligned[0] == 0xA5u && unaligned[sizeof(ColorMatrix5x5) + 1u] == 0xA5u);
    CHECK(capture_and_verify_windows(pNtDesktopCaptureBits, ev, sec, BGRA_CYAN, BGRA_YELLOW));

    // Exact 100-byte read ending directly before PAGE_NOACCESS must succeed (no over-read).
    memcpy(pair + PAGE_STRIDE - sizeof(ColorMatrix5x5), &p_cyc, sizeof(p_cyc));
    SetLastError(0x48903333u);
    CHECK(pNtUserSetDesktopColorTransform(
        (const float *)(const void *)(pair + PAGE_STRIDE - sizeof(ColorMatrix5x5))));
    CHECK(GetLastError() == 0x48903333u);
    CHECK(capture_and_verify_windows(pNtDesktopCaptureBits, ev, sec, BGRA_GREEN, BGRA_RED));

    // 5. Composition persistent * transient via MagInitialize / MagSetFullscreenColorEffect.
    //    Verify MagGetFullscreenColorEffect remains independent of persistent P_cyc.
    CHECK(pMagInitialize());

    ColorMatrix5x5 got_mag;
    CHECK(!pMagGetFullscreenColorEffect((ColorMatrix5x5 *)(void *)ro));
    CHECK(!pMagSetFullscreenColorEffect((const ColorMatrix5x5 *)(uintptr_t)1));
    memset(&got_mag, 0xCC, sizeof(got_mag));
    CHECK(pMagGetFullscreenColorEffect(&got_mag));
    CHECK(matrix_eq(&got_mag, &m_ident));

    // 5a. Non-commuting permutations: P_cyc * T_swap_gb
    //     Red  [1,0,0,1,1] -> P_cyc [0,1,0,1,1] -> T_swap_gb [0,0,1,1,1] (Blue; T*P would be Green)
    //     Blue [0,0,1,1,1] -> P_cyc [1,0,0,1,1] -> T_swap_gb [1,0,0,1,1] (Red;  T*P would be Blue)
    CHECK(pMagSetFullscreenColorEffect(&t_swap_gb));
    memset(&got_mag, 0xCC, sizeof(got_mag));
    CHECK(pMagGetFullscreenColorEffect(&got_mag));
    CHECK(matrix_eq(&got_mag, &t_swap_gb));
    CHECK(capture_and_verify_windows(pNtDesktopCaptureBits, ev, sec, BGRA_BLUE, BGRA_RED));

    // 5b. Full 5x5 affine composition with homogeneous translation: P_add_g * T_cyc_rev
    //     Set transient T_cyc_rev, then update persistent to P_add_g (+1 on G).
    //     Red  [1,0,0,1,1] -> P_add_g [1,1,0,1,1] -> T_cyc_rev [1,0,1,1,1] (Magenta; T*P would be Cyan)
    //     Blue [0,0,1,1,1] -> P_add_g [0,1,1,1,1] -> T_cyc_rev [1,1,0,1,1] (Yellow;  T*P would be Green)
    CHECK(pMagSetFullscreenColorEffect(&t_cyc_rev));
    SetLastError(0x48904444u);
    CHECK(pNtUserSetDesktopColorTransform(&p_add_g.transform[0][0]));
    CHECK(GetLastError() == 0x48904444u);
    memset(&got_mag, 0xCC, sizeof(got_mag));
    CHECK(pMagGetFullscreenColorEffect(&got_mag));
    CHECK(matrix_eq(&got_mag, &t_cyc_rev));
    CHECK(capture_and_verify_windows(pNtDesktopCaptureBits, ev, sec, BGRA_MAGENTA, BGRA_YELLOW));

    // 6. Independent identity resets.
    // 6a. Reset transient to identity -> only persistent P_add_g remains active.
    //     Red [1,0,0,1,1] -> [1,1,0,1,1] (Yellow); Blue [0,0,1,1,1] -> [0,1,1,1,1] (Cyan)
    CHECK(pMagSetFullscreenColorEffect(&m_ident));
    memset(&got_mag, 0xCC, sizeof(got_mag));
    CHECK(pMagGetFullscreenColorEffect(&got_mag));
    CHECK(matrix_eq(&got_mag, &m_ident));
    CHECK(capture_and_verify_windows(pNtDesktopCaptureBits, ev, sec, BGRA_YELLOW, BGRA_CYAN));
    CHECK(pMagUninitialize());
    CHECK(capture_and_verify_windows(pNtDesktopCaptureBits, ev, sec, BGRA_YELLOW, BGRA_CYAN));
    CHECK(pMagInitialize());

    // 6b. Re-enable transient T_cyc_rev, then reset persistent to identity -> only T_cyc_rev remains.
    //     Red [1,0,0,1,1] -> [0,0,1,1,1] (Blue); Blue [0,0,1,1,1] -> [0,1,0,1,1] (Green)
    CHECK(pMagSetFullscreenColorEffect(&t_cyc_rev));
    SetLastError(0x48905555u);
    CHECK(pNtUserSetDesktopColorTransform(&m_ident.transform[0][0]));
    CHECK(GetLastError() == 0x48905555u);
    memset(&got_mag, 0xCC, sizeof(got_mag));
    CHECK(pMagGetFullscreenColorEffect(&got_mag));
    CHECK(matrix_eq(&got_mag, &t_cyc_rev));
    CHECK(capture_and_verify_windows(pNtDesktopCaptureBits, ev, sec, BGRA_BLUE, BGRA_GREEN));

    // 6c. Reset transient to identity + uninitialize magnification -> original baseline pixels.
    CHECK(pMagSetFullscreenColorEffect(&m_ident));
    CHECK(pMagUninitialize());
    CHECK(capture_and_verify_windows(pNtDesktopCaptureBits, ev, sec, BGRA_RED, BGRA_BLUE));

    CHECK(pDestroyWindow(w_blue));
    CHECK(pDestroyWindow(w_red));
    CHECK(VirtualFree(ro, 0, MEM_RELEASE));
    CHECK(VirtualFree(pair, 0, MEM_RELEASE));
    CHECK(CloseHandle(sec));
    CHECK(CloseHandle(ev));
    CHECK(FreeLibrary(mag));
    CHECK(FreeLibrary(gdi));
    CHECK(FreeLibrary(u32));
    CHECK(FreeLibrary(w32u));

    puts("PASS zero_color489");
    return 0;
}
