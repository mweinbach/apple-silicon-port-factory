// Verified Win64 dynamic guest test for ordinal-only user32.dll window
// redirection info wrappers (retail Windows 11 26100.712 user32.dll):
// - #1550 (RVA 0x8d680, DwmGetRedirSurfaceUpdateId): class 1 query
// - #1551 (RVA 0x8d710, DwmSetRedirSurfacePresentFlags): class 2 set
// - #1552 (RVA 0x8d630, DwmGetRedirSurfacePresentFlags): class 2 query
// Cross-checked against live win32u!NtUserHwndQueryRedirectionInfo /
// NtUserHwndSetRedirectionInfo state with unaligned and protected guest memory.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define BIND_ORD(mod, ord, var, type) \
    type var = (type)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(ord)); \
    CHECK(var != NULL)

typedef LONG NTSTATUS;

#define NT_STATUS_INVALID_PARAMETER                      ((NTSTATUS)0xC000000DL)
#define NT_STATUS_GRAPHICS_PRESENT_REDIRECTION_DISABLED  ((NTSTATUS)0xC01E000BL)

#ifndef HWND_MESSAGE
#define HWND_MESSAGE ((HWND)(INT_PTR)-3)
#endif
#ifndef WS_EX_LAYERED
#define WS_EX_LAYERED 0x00080000u
#endif
#ifndef WS_EX_NOREDIRECTIONBITMAP
#define WS_EX_NOREDIRECTIONBITMAP 0x00200000u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_MR_MID_NOT_FOUND
#define ERROR_MR_MID_NOT_FOUND 317u
#endif
#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif

typedef BOOL     (WINAPI *Ord1550Fn)(HWND, UINT64 *, UINT64 *);
typedef BOOL     (WINAPI *Ord1551Fn)(HWND, DWORD);
typedef BOOL     (WINAPI *Ord1552Fn)(HWND, DWORD *);
typedef BOOL     (WINAPI *HwndQueryRedirFn)(HWND, DWORD, void *, DWORD *);
typedef BOOL     (WINAPI *HwndSetRedirFn)(HWND, DWORD, const void *, DWORD);
typedef NTSTATUS (WINAPI *RtlGetLastNtStatusFn)(void);

typedef ATOM     (WINAPI *RegClassExWFn)(const WNDCLASSEXW *);
typedef BOOL     (WINAPI *UnregClassWFn)(LPCWSTR, HINSTANCE);
typedef HWND     (WINAPI *CreateWinExWFn)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL     (WINAPI *SetWinPosFn)(HWND, HWND, int, int, int, int, UINT);
typedef BOOL     (WINAPI *DestroyWinFn)(HWND);
typedef LRESULT  (WINAPI *DefWinProcWFn)(HWND, UINT, WPARAM, LPARAM);
typedef HWND     (WINAPI *GetDesktopWinFn)(void);

static DefWinProcWFn g_def_proc = NULL;

static LRESULT CALLBACK redir400_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_def_proc(hwnd, msg, wp, lp);
}

static uint32_t rd_u32(const unsigned char *p, size_t off) {
    uint32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static uint64_t rd_u64(const unsigned char *p, size_t off) {
    uint64_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u64(unsigned char *p, size_t off, uint64_t v) {
    memcpy(p + off, &v, sizeof(v));
}

int main(void) {
    HMODULE u32   = LoadLibraryA("user32.dll");
    HMODULE w32u  = LoadLibraryA("win32u.dll");
    HMODULE ntdll = LoadLibraryA("ntdll.dll");
    CHECK(u32 && w32u && ntdll);
    CHECK(is_port_builtin(u32) && is_port_builtin(w32u) && is_port_builtin(ntdll));

    // Strictly ordinal-only exports in user32.dll.
    BIND_ORD(u32, 1550, pOrd1550, Ord1550Fn);
    BIND_ORD(u32, 1551, pOrd1551, Ord1551Fn);
    BIND_ORD(u32, 1552, pOrd1552, Ord1552Fn);
    CHECK(!GetProcAddress(u32, "#1550"));
    CHECK(!GetProcAddress(u32, "#1551"));
    CHECK(!GetProcAddress(u32, "#1552"));
    CHECK(!GetProcAddress(u32, "DwmGetRedirSurfaceUpdateId"));
    CHECK(!GetProcAddress(u32, "DwmSetRedirSurfacePresentFlags"));
    CHECK(!GetProcAddress(u32, "DwmGetRedirSurfacePresentFlags"));

    BIND(w32u,  NtUserHwndQueryRedirectionInfo, HwndQueryRedirFn);
    BIND(w32u,  NtUserHwndSetRedirectionInfo, HwndSetRedirFn);
    BIND(ntdll, RtlGetLastNtStatus, RtlGetLastNtStatusFn);

    BIND(u32, RegisterClassExW, RegClassExWFn);
    BIND(u32, UnregisterClassW, UnregClassWFn);
    BIND(u32, CreateWindowExW, CreateWinExWFn);
    BIND(u32, SetWindowPos, SetWinPosFn);
    BIND(u32, DestroyWindow, DestroyWinFn);
    BIND(u32, DefWindowProcW, DefWinProcWFn);
    BIND(u32, GetDesktopWindow, GetDesktopWinFn);
    g_def_proc = pDefWindowProcW;

    HINSTANCE hinst = GetModuleHandleW(NULL);
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize        = sizeof(wc);
    wc.lpfnWndProc   = redir400_wndproc;
    wc.hInstance     = hinst;
    wc.lpszClassName = L"ZeroRedir400Cls";
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND w_top     = pCreateWindowExW(0, wc.lpszClassName, L"", WS_OVERLAPPEDWINDOW, 0, 0, 140, 96, NULL, NULL, hinst, NULL);
    HWND w_child   = pCreateWindowExW(0, wc.lpszClassName, L"", WS_CHILD, 0, 0, 40, 30, w_top, NULL, hinst, NULL);
    HWND w_lchild  = pCreateWindowExW(WS_EX_LAYERED, wc.lpszClassName, L"", WS_CHILD, 0, 0, 40, 30, w_top, NULL, hinst, NULL);
    HWND w_noredir = pCreateWindowExW(WS_EX_NOREDIRECTIONBITMAP, wc.lpszClassName, L"", WS_OVERLAPPEDWINDOW, 0, 0, 100, 80, NULL, NULL, hinst, NULL);
    HWND w_zero    = pCreateWindowExW(0, wc.lpszClassName, L"", WS_POPUP, 0, 0, 0, 0, NULL, NULL, hinst, NULL);
    HWND w_msg     = pCreateWindowExW(0, wc.lpszClassName, L"", 0, 0, 0, 16, 16, HWND_MESSAGE, NULL, hinst, NULL);
    HWND w_desk    = pGetDesktopWindow();
    CHECK(w_top && w_child && w_lchild && w_noredir && w_zero && w_msg && w_desk);

    // ------------------------------------------------------------------
    // 1. Initial live state (unaligned buffers) + win32u cross-check
    // ------------------------------------------------------------------
    unsigned char uid_guard[10], rev_guard[10], flg_guard[6];
    memset(uid_guard, 0xA5, sizeof(uid_guard));
    memset(rev_guard, 0x5A, sizeof(rev_guard));
    memset(flg_guard, 0xC3, sizeof(flg_guard));
    wr_u32(flg_guard, 1, 0xDEADBEEFu);

    SetLastError(0x40010001u);
    CHECK(pOrd1552(w_top, (DWORD *)(flg_guard + 1)));
    CHECK(flg_guard[0] == 0xC3 && flg_guard[5] == 0xC3);
    CHECK(rd_u32(flg_guard, 1) == 0u);
    CHECK(GetLastError() == 0x40010001u);

    CHECK(pOrd1550(w_top, (UINT64 *)(uid_guard + 1), (UINT64 *)(rev_guard + 1)));
    CHECK(uid_guard[0] == 0xA5 && uid_guard[9] == 0xA5);
    CHECK(rev_guard[0] == 0x5A && rev_guard[9] == 0x5A);
    CHECK(GetLastError() == 0x40010001u);
    uint64_t uid0 = rd_u64(uid_guard, 1);
    uint64_t rev0 = rd_u64(rev_guard, 1);
    CHECK(uid0 != 0ULL && (uid0 & (1ULL << 63)) == 0ULL && rev0 != 0ULL);

    unsigned char buf16[16];
    memset(buf16, 0, sizeof(buf16));
    DWORD sz = 16u;
    CHECK(pNtUserHwndQueryRedirectionInfo(w_top, 1u, buf16, &sz));
    CHECK(sz == 16u && rd_u64(buf16, 0) == uid0 && rd_u64(buf16, 8) == rev0);

    // ------------------------------------------------------------------
    // 2. #1551 mutation, ancestor/layered isolation, bit-63 & resize sync
    // ------------------------------------------------------------------
    SetLastError(0x40010002u);
    CHECK(pOrd1551(w_child, 0x00000007u));
    CHECK(GetLastError() == 0x40010002u);

    CHECK(pOrd1552(w_top, (DWORD *)(flg_guard + 1)));
    CHECK(rd_u32(flg_guard, 1) == 0x00000007u);
    DWORD raw_flags = 0u;
    sz = 4u;
    CHECK(pNtUserHwndQueryRedirectionInfo(w_top, 2u, &raw_flags, &sz));
    CHECK(sz == 4u && raw_flags == 0x00000007u);

    // Layered child keeps isolated flags.
    DWORD lflags = 0xDEADBEEFu;
    CHECK(pOrd1552(w_lchild, &lflags));
    CHECK(lflags == 0u);

    // Bit 1 (0x2) in present_flags sets bit 63 on #1550 update_id.
    CHECK(pOrd1550(w_top, (UINT64 *)(uid_guard + 1), (UINT64 *)(rev_guard + 1)));
    uint64_t uid1 = rd_u64(uid_guard, 1);
    uint64_t rev1 = rd_u64(rev_guard, 1);
    CHECK((uid1 & (1ULL << 63)) != 0ULL);
    CHECK((uid1 & ~(1ULL << 63)) == uid0 && rev1 == rev0);

    // Reverse cross-check: mutate via win32u, observe via #1552 and #1550.
    DWORD clear_hi = 0x00000005u;
    CHECK(pNtUserHwndSetRedirectionInfo(w_top, 2u, &clear_hi, 4u));
    CHECK(pOrd1552(w_top, (DWORD *)(flg_guard + 1)));
    CHECK(rd_u32(flg_guard, 1) == 0x00000005u);
    CHECK(pOrd1550(w_top, (UINT64 *)(uid_guard + 1), (UINT64 *)(rev_guard + 1)));
    CHECK(rd_u64(uid_guard, 1) == uid0 && rd_u64(rev_guard, 1) == rev0);

    // Resize advances update_id and revision on both #1550 and win32u class 1.
    CHECK(pSetWindowPos(w_top, NULL, 0, 0, 200, 130, SWP_NOMOVE | SWP_NOZORDER));
    CHECK(pOrd1550(w_top, (UINT64 *)(uid_guard + 1), (UINT64 *)(rev_guard + 1)));
    uint64_t uid2 = rd_u64(uid_guard, 1);
    uint64_t rev2 = rd_u64(rev_guard, 1);
    CHECK(uid2 > uid0 && rev2 > rev0);
    sz = 16u;
    CHECK(pNtUserHwndQueryRedirectionInfo(w_top, 1u, buf16, &sz));
    CHECK(rd_u64(buf16, 0) == uid2 && rd_u64(buf16, 8) == rev2);

    // ------------------------------------------------------------------
    // 3. Optional NULL out-pointer contract (verified user32 26100.712)
    // ------------------------------------------------------------------
    UINT64 sent_u = 0x1122334455667788ULL;
    UINT64 sent_r = 0x8877665544332211ULL;
    CHECK(pOrd1550(w_top, NULL, &sent_r));
    CHECK(sent_r == 0x8877665544332211ULL);
    CHECK(pOrd1550(w_top, &sent_u, NULL));
    CHECK(sent_u == 0x1122334455667788ULL);
    CHECK(pOrd1550(w_top, NULL, NULL));
    CHECK(pOrd1552(w_top, NULL));

    // ------------------------------------------------------------------
    // 4. Unrealized 0x0 popup -> resize realizes DIB & surfaces flags
    // ------------------------------------------------------------------
    CHECK(pOrd1551(w_zero, 0x00000015u));
    CHECK(!pOrd1550(w_zero, (UINT64 *)(uid_guard + 1), (UINT64 *)(rev_guard + 1)));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_GRAPHICS_PRESENT_REDIRECTION_DISABLED);

    CHECK(pOrd1552(w_zero, (DWORD *)(flg_guard + 1)));
    CHECK(rd_u32(flg_guard, 1) == 1u);

    CHECK(pSetWindowPos(w_zero, NULL, 0, 0, 64, 48, SWP_NOMOVE | SWP_NOZORDER));
    CHECK(pOrd1552(w_zero, (DWORD *)(flg_guard + 1)));
    CHECK(rd_u32(flg_guard, 1) == 0x00000015u);
    CHECK(pOrd1550(w_zero, (UINT64 *)(uid_guard + 1), (UINT64 *)(rev_guard + 1)));
    CHECK(rd_u64(uid_guard, 1) != 0ULL && rd_u64(rev_guard, 1) != 0ULL);

    // ------------------------------------------------------------------
    // 5. Negative / edge HWNDs
    // ------------------------------------------------------------------
    CHECK(!pOrd1550(w_noredir, (UINT64 *)(uid_guard + 1), (UINT64 *)(rev_guard + 1)));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_GRAPHICS_PRESENT_REDIRECTION_DISABLED);
    CHECK(GetLastError() == ERROR_MR_MID_NOT_FOUND);
    CHECK(!pOrd1552(w_noredir, (DWORD *)(flg_guard + 1)));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_GRAPHICS_PRESENT_REDIRECTION_DISABLED);
    CHECK(!pOrd1551(w_noredir, 1u));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    HWND specials[2] = { w_desk, w_msg };
    for (int i = 0; i < 2; ++i) {
        CHECK(!pOrd1550(specials[i], (UINT64 *)(uid_guard + 1), (UINT64 *)(rev_guard + 1)));
        CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);
        CHECK(!pOrd1551(specials[i], 1u));
        CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);
        CHECK(!pOrd1552(specials[i], (DWORD *)(flg_guard + 1)));
        CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);
    }

    HWND bogus = (HWND)(uintptr_t)0xDEADBEEFULL;
    CHECK(!pOrd1550(bogus, NULL, NULL));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(!pOrd1552(bogus, NULL));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(!pOrd1551(bogus, 1u));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);
    CHECK(!pOrd1550(NULL, (UINT64 *)(uid_guard + 1), (UINT64 *)(rev_guard + 1)));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    // ------------------------------------------------------------------
    // 6. Bounded checked guest memory (PAGE_READONLY, RW->RO, NOACCESS)
    // ------------------------------------------------------------------
    unsigned char *pages = (unsigned char *)VirtualAlloc(NULL, 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    unsigned char *ro_page = pages + 0x4000;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 0x4000, PAGE_READONLY, &old_prot));

    wr_u32(ro_page - 4, 0, 0xCAFEBABEu);
    wr_u64(rev_guard, 1, 0x55AA55AA55AA55AAULL);
    CHECK(!pOrd1550(w_top, (UINT64 *)ro_page, (UINT64 *)(rev_guard + 1)));
    CHECK(rd_u64(rev_guard, 1) == 0x55AA55AA55AA55AAULL);
    CHECK(!pOrd1550(w_top, (UINT64 *)(ro_page - 4), (UINT64 *)(rev_guard + 1)));
    CHECK(rd_u32(ro_page - 4, 0) == 0xCAFEBABEu);
    CHECK(!pOrd1550(w_top, (UINT64 *)(uid_guard + 1), (UINT64 *)(ro_page - 4)));
    CHECK(rd_u32(ro_page - 4, 0) == 0xCAFEBABEu);

    CHECK(!pOrd1552(w_top, (DWORD *)ro_page));
    CHECK(!pOrd1552(w_top, (DWORD *)(ro_page - 2)));
    CHECK(rd_u32(ro_page - 4, 0) == 0xCAFEBABEu);

    CHECK(VirtualProtect(ro_page, 0x4000, PAGE_NOACCESS, &old_prot));
    CHECK(!pOrd1550(w_top, (UINT64 *)ro_page, (UINT64 *)(rev_guard + 1)));
    CHECK(!pOrd1552(w_top, (DWORD *)ro_page));
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));

    // ------------------------------------------------------------------
    // 7. Window destruction retires redirection state
    // ------------------------------------------------------------------
    CHECK(pDestroyWindow(w_top));
    CHECK(pDestroyWindow(w_noredir));
    CHECK(pDestroyWindow(w_zero));
    CHECK(pDestroyWindow(w_msg));

    CHECK(!pOrd1550(w_top, (UINT64 *)(uid_guard + 1), (UINT64 *)(rev_guard + 1)));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(!pOrd1552(w_top, (DWORD *)(flg_guard + 1)));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(!pOrd1551(w_top, 1u));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);

    CHECK(pUnregisterClassW(wc.lpszClassName, hinst));
    puts("PASS zero_redir400");
    return 0;
}
