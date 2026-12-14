// Verified Win64 dynamic guest test for win32u DComposition HWND target,
// HWND bitmap, and window redirection info syscalls (win32u/target86.rs):
// - NtUserCreateDCompositionHwndTarget
// - NtUserDestroyDCompositionHwndTarget
// - NtUserGetDCompositionHwndBitmap
// - NtUserHwndQueryRedirectionInfo
// - NtUserHwndSetRedirectionInfo
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

typedef LONG NTSTATUS;

#define NT_STATUS_SUCCESS                                ((NTSTATUS)0x00000000L)
#define NT_STATUS_UNSUCCESSFUL                           ((NTSTATUS)0xC0000001L)
#define NT_STATUS_NOT_IMPLEMENTED                        ((NTSTATUS)0xC0000002L)
#define NT_STATUS_INVALID_INFO_CLASS                     ((NTSTATUS)0xC0000003L)
#define NT_STATUS_ACCESS_VIOLATION                       ((NTSTATUS)0xC0000005L)
#define NT_STATUS_INVALID_PARAMETER                      ((NTSTATUS)0xC000000DL)
#define NT_STATUS_ACCESS_DENIED                          ((NTSTATUS)0xC0000022L)
#define NT_STATUS_OBJECT_TYPE_MISMATCH                   ((NTSTATUS)0xC0000024L)
#define NT_STATUS_INVALID_BUFFER_SIZE                    ((NTSTATUS)0xC0000206L)
#define NT_STATUS_NOT_FOUND                              ((NTSTATUS)0xC0000225L)
#define NT_STATUS_GRAPHICS_PRESENT_REDIRECTION_DISABLED  ((NTSTATUS)0xC01E000BL)
#define DCOMP_ERR_WINDOW_ALREADY_COMPOSED                ((NTSTATUS)0x803E0006L)

#ifndef HWND_MESSAGE
#define HWND_MESSAGE ((HWND)(INT_PTR)-3)
#endif
#ifndef WS_EX_LAYERED
#define WS_EX_LAYERED 0x00080000u
#endif
#ifndef WS_EX_NOREDIRECTIONBITMAP
#define WS_EX_NOREDIRECTIONBITMAP 0x00200000u
#endif
#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
#endif
#ifndef ERROR_GEN_FAILURE
#define ERROR_GEN_FAILURE 31u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_NOT_FOUND
#define ERROR_NOT_FOUND 1168u
#endif
#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif
#ifndef ERROR_INVALID_USER_BUFFER
#define ERROR_INVALID_USER_BUFFER 1784u
#endif
#ifndef ERROR_MR_MID_NOT_FOUND
#define ERROR_MR_MID_NOT_FOUND 317u
#endif

#define DXGI_FORMAT_B8G8R8A8_UNORM 87u

typedef BOOL     (WINAPI *CreateDCompTargetFn)(HWND, DWORD, HANDLE *);
typedef BOOL     (WINAPI *DestroyDCompTargetFn)(HWND, DWORD);
typedef BOOL     (WINAPI *GetDCompBitmapFn)(HWND, HANDLE *);
typedef BOOL     (WINAPI *HwndQueryRedirFn)(HWND, DWORD, void *, DWORD *);
typedef BOOL     (WINAPI *HwndSetRedirFn)(HWND, DWORD, const void *, DWORD);
typedef NTSTATUS (WINAPI *ValidateSurfaceFn)(HANDLE, UINT64 *);
typedef NTSTATUS (WINAPI *RtlGetLastNtStatusFn)(void);
typedef NTSTATUS (WINAPI *NtCloseFn)(HANDLE);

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

static HANDLE rd_handle(const unsigned char *p) {
    HANDLE h = NULL;
    memcpy(&h, p, sizeof(h));
    return h;
}

static void wr_handle(unsigned char *p, HANDLE h) {
    memcpy(p, &h, sizeof(h));
}

static HWND make_window(const WCHAR *cls_name, DWORD exstyle, DWORD style, int w, int h, HWND parent) {
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = DefWindowProcW;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = cls_name;
    RegisterClassExW(&wc);
    HWND hwnd = CreateWindowExW(
        exstyle, cls_name, L"", style,
        0, 0, w, h,
        parent, NULL, wc.hInstance, NULL
    );
    return hwnd;
}

int main(void) {
    HMODULE w32u = LoadLibraryW(L"win32u.dll");
    HMODULE ntdll = LoadLibraryW(L"ntdll.dll");
    CHECK(w32u != NULL && ntdll != NULL);

    BIND(w32u, NtUserCreateDCompositionHwndTarget, CreateDCompTargetFn);
    BIND(w32u, NtUserDestroyDCompositionHwndTarget, DestroyDCompTargetFn);
    BIND(w32u, NtUserGetDCompositionHwndBitmap, GetDCompBitmapFn);
    BIND(w32u, NtUserHwndQueryRedirectionInfo, HwndQueryRedirFn);
    BIND(w32u, NtUserHwndSetRedirectionInfo, HwndSetRedirFn);
    BIND(w32u, NtValidateCompositionSurfaceHandle, ValidateSurfaceFn);
    BIND(ntdll, RtlGetLastNtStatus, RtlGetLastNtStatusFn);
    BIND(ntdll, NtClose, NtCloseFn);

    HWND w_top = make_window(L"ZeroTarget86Top", 0, WS_OVERLAPPEDWINDOW, 140, 96, NULL);
    HWND w_child = make_window(L"ZeroTarget86Child", 0, WS_CHILD, 40, 30, w_top);
    HWND w_lchild = make_window(L"ZeroTarget86LChild", WS_EX_LAYERED, WS_CHILD, 40, 30, w_top);
    HWND w_noredir = make_window(L"ZeroTarget86NoRedir", WS_EX_NOREDIRECTIONBITMAP, WS_OVERLAPPEDWINDOW, 100, 80, NULL);
    HWND w_zero = make_window(L"ZeroTarget86Zero", 0, WS_POPUP, 0, 0, NULL);
    HWND w_msg = make_window(L"ZeroTarget86Msg", 0, 0, 16, 16, HWND_MESSAGE);
    HWND w_desk = GetDesktopWindow();
    CHECK(w_top && w_child && w_lchild && w_noredir && w_zero && w_msg && w_desk);

    // -----------------------------------------------------------------------
    // 1. NtUserCreateDCompositionHwndTarget / NtUserDestroyDCompositionHwndTarget
    // -----------------------------------------------------------------------
    unsigned char hguard[10];
    memset(hguard, 0xA5, sizeof(hguard));
    HANDLE *unaligned_h = (HANDLE *)(hguard + 1);
    HANDLE sentinel = (HANDLE)(uintptr_t)0x11223344ULL;
    wr_handle(hguard + 1, sentinel);

    SetLastError(0x86001001u);
    CHECK(pNtUserCreateDCompositionHwndTarget(w_top, 0, unaligned_h));
    HANDLE ht0 = rd_handle(hguard + 1);
    CHECK(ht0 != NULL && ht0 != sentinel);
    CHECK(hguard[0] == 0xA5 && hguard[9] == 0xA5);

    CHECK(pNtUserCreateDCompositionHwndTarget(w_top, 1, unaligned_h));
    HANDLE ht1 = rd_handle(hguard + 1);
    CHECK(ht1 != NULL && ht1 != ht0);

    CHECK(pNtUserCreateDCompositionHwndTarget(w_top, 2, unaligned_h));
    HANDLE ht2 = rd_handle(hguard + 1);
    CHECK(ht2 != NULL && ht2 != ht0 && ht2 != ht1);
    CHECK(GetLastError() == 0x86001001u);

    // Target handle is not a CompositionSurface handle.
    UINT64 surf_luid = 0;
    CHECK(pNtValidateCompositionSurfaceHandle(ht0, &surf_luid) == NT_STATUS_OBJECT_TYPE_MISMATCH);

    // Duplicate handle succeeds and closes cleanly; closing user handle does not clear slot.
    HANDLE ht0_dup = NULL;
    CHECK(DuplicateHandle(
        GetCurrentProcess(), ht0, GetCurrentProcess(), &ht0_dup,
        0, FALSE, DUPLICATE_SAME_ACCESS
    ));
    CHECK(ht0_dup != NULL && ht0_dup != ht0);
    CHECK(CloseHandle(ht0));
    CHECK(pNtClose(ht0_dup) == NT_STATUS_SUCCESS);

    wr_handle(hguard + 1, sentinel);
    SetLastError(0x86001002u);
    CHECK(!pNtUserCreateDCompositionHwndTarget(w_top, 0, unaligned_h));
    CHECK(pRtlGetLastNtStatus() == DCOMP_ERR_WINDOW_ALREADY_COMPOSED);
    CHECK(GetLastError() == 0x86001002u);
    CHECK(rd_handle(hguard + 1) == sentinel);

    // Destroy slot 0, verify double-destroy fails with STATUS_NOT_FOUND / ERROR_NOT_FOUND,
    // verify slots 1 & 2 stay live, and recreate slot 0.
    CHECK(pNtUserDestroyDCompositionHwndTarget(w_top, 0));
    CHECK(!pNtUserDestroyDCompositionHwndTarget(w_top, 0));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_NOT_FOUND);
    CHECK(GetLastError() == ERROR_NOT_FOUND);

    CHECK(!pNtUserCreateDCompositionHwndTarget(w_top, 1, unaligned_h));
    CHECK(pRtlGetLastNtStatus() == DCOMP_ERR_WINDOW_ALREADY_COMPOSED);

    CHECK(pNtUserCreateDCompositionHwndTarget(w_top, 0, unaligned_h));
    HANDLE ht0_re = rd_handle(hguard + 1);
    CHECK(ht0_re != NULL);

    // Negative target_type, null out, desktop, message-only, bogus HWND.
    SetLastError(0x86001003u);
    CHECK(!pNtUserCreateDCompositionHwndTarget(w_top, 3, unaligned_h));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);
    CHECK(GetLastError() == 0x86001003u);

    CHECK(!pNtUserCreateDCompositionHwndTarget(w_top, 0, NULL));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);

    CHECK(!pNtUserDestroyDCompositionHwndTarget(w_top, 3));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    HWND specials[2] = { w_desk, w_msg };
    for (int i = 0; i < 2; ++i) {
        SetLastError(0x86001004u);
        CHECK(!pNtUserCreateDCompositionHwndTarget(specials[i], 0, unaligned_h));
        CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);
        CHECK(GetLastError() == 0x86001004u);

        CHECK(!pNtUserDestroyDCompositionHwndTarget(specials[i], 0));
        CHECK(pRtlGetLastNtStatus() == NT_STATUS_UNSUCCESSFUL);
        CHECK(GetLastError() == ERROR_GEN_FAILURE);
    }

    HWND bogus = (HWND)(uintptr_t)0xDEADBEEFULL;
    CHECK(!pNtUserCreateDCompositionHwndTarget(bogus, 0, unaligned_h));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);

    CHECK(!pNtUserDestroyDCompositionHwndTarget(bogus, 0));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_UNSUCCESSFUL);
    CHECK(GetLastError() == ERROR_GEN_FAILURE);

    // -----------------------------------------------------------------------
    // 2. NtUserGetDCompositionHwndBitmap
    // -----------------------------------------------------------------------
    wr_handle(hguard + 1, sentinel);
    SetLastError(0x86002001u);
    CHECK(pNtUserGetDCompositionHwndBitmap(w_top, unaligned_h));
    HANDLE hbm1 = rd_handle(hguard + 1);
    CHECK(hbm1 != NULL && hbm1 != sentinel);
    CHECK(hguard[0] == 0xA5 && hguard[9] == 0xA5);

    CHECK(pNtUserGetDCompositionHwndBitmap(w_top, unaligned_h));
    HANDLE hbm2 = rd_handle(hguard + 1);
    CHECK(hbm2 != NULL && hbm2 != hbm1);
    CHECK(GetLastError() == 0x86002001u);

    HANDLE hbm_dup = NULL;
    CHECK(DuplicateHandle(
        GetCurrentProcess(), hbm1, GetCurrentProcess(), &hbm_dup,
        0, FALSE, DUPLICATE_SAME_ACCESS
    ));
    CHECK(hbm_dup != NULL && hbm_dup != hbm1);
    CHECK(CloseHandle(hbm1));
    CHECK(CloseHandle(hbm2));
    CHECK(CloseHandle(hbm_dup));

    SetLastError(0x86002002u);
    CHECK(!pNtUserGetDCompositionHwndBitmap(w_top, NULL));
    CHECK(!pNtUserGetDCompositionHwndBitmap(w_desk, unaligned_h));
    CHECK(!pNtUserGetDCompositionHwndBitmap(w_msg, unaligned_h));
    CHECK(GetLastError() == 0x86002002u);

    CHECK(!pNtUserGetDCompositionHwndBitmap(bogus, unaligned_h));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);

    // -----------------------------------------------------------------------
    // 3. NtUserHwndQueryRedirectionInfo & NtUserHwndSetRedirectionInfo
    // -----------------------------------------------------------------------
    unsigned char buf32_guard[34];
    memset(buf32_guard, 0x5A, sizeof(buf32_guard));
    memset(buf32_guard + 1, 0, 32);
    unsigned char sz_guard[6];
    memset(sz_guard, 0xC3, sizeof(sz_guard));
    wr_u32(sz_guard, 1, 32u);

    SetLastError(0x86003001u);
    CHECK(pNtUserHwndQueryRedirectionInfo(w_top, 0, buf32_guard + 1, (DWORD *)(sz_guard + 1)));
    CHECK(buf32_guard[0] == 0x5A && buf32_guard[33] == 0x5A);
    CHECK(sz_guard[0] == 0xC3 && sz_guard[5] == 0xC3);
    CHECK(rd_u32(sz_guard, 1) == 32u);
    CHECK(GetLastError() == 0x86003001u);

    uint32_t fmt = rd_u32(buf32_guard + 1, 0);
    uint32_t flags0 = rd_u32(buf32_guard + 1, 4);
    uint64_t uid0 = rd_u64(buf32_guard + 1, 8);
    uint64_t luid0 = rd_u64(buf32_guard + 1, 16);
    uint64_t sh0 = rd_u64(buf32_guard + 1, 24);
    CHECK(fmt == DXGI_FORMAT_B8G8R8A8_UNORM);
    CHECK(flags0 == 0u);
    CHECK(uid0 != 0ULL);
    CHECK(luid0 != 0ULL);
    CHECK(sh0 == 0ULL);

    // Setting class 2 on non-layered child updates the shared top-level redirection flags;
    // layered child stays isolated.
    unsigned char set_guard[6];
    memset(set_guard, 0x7E, sizeof(set_guard));
    wr_u32(set_guard, 1, 0x00000007u);
    CHECK(pNtUserHwndSetRedirectionInfo(w_child, 2, set_guard + 1, 4u));

    unsigned char q2_guard[6];
    memset(q2_guard, 0x33, sizeof(q2_guard));
    DWORD sz = 4u;
    CHECK(pNtUserHwndQueryRedirectionInfo(w_top, 2, q2_guard + 1, &sz));
    CHECK(sz == 4u && rd_u32(q2_guard, 1) == 0x00000007u);
    CHECK(q2_guard[0] == 0x33 && q2_guard[5] == 0x33);

    DWORD lchild_flags = 0xDEADBEEFu;
    sz = 4u;
    CHECK(pNtUserHwndQueryRedirectionInfo(w_lchild, 2, &lchild_flags, &sz));
    CHECK(sz == 4u && lchild_flags == 0u);

    // Class 0 with sync-LUID bit (0x4) and mismatched LUID refreshes and reflects bit 63.
    memset(buf32_guard + 1, 0, 32);
    wr_u32(buf32_guard + 1, 4, 0x4u);
    wr_u64(buf32_guard + 1, 16, luid0 ^ 0x1234ULL);
    sz = 32u;
    CHECK(pNtUserHwndQueryRedirectionInfo(w_top, 0, buf32_guard + 1, &sz));
    CHECK(sz == 32u);
    CHECK(rd_u32(buf32_guard + 1, 4) == 0x00000007u);
    uint64_t uid_sync = rd_u64(buf32_guard + 1, 8);
    CHECK((uid_sync & (1ULL << 63)) != 0ULL);
    CHECK((uid_sync & ~(1ULL << 63)) > uid0);
    CHECK(rd_u64(buf32_guard + 1, 16) == luid0);

    // Class 1 reflects bit 63 and advances on window resize.
    unsigned char buf16[16];
    memset(buf16, 0, sizeof(buf16));
    sz = 16u;
    CHECK(pNtUserHwndQueryRedirectionInfo(w_top, 1, buf16, &sz));
    CHECK(sz == 16u);
    uint64_t c1_uid = rd_u64(buf16, 0);
    uint64_t c1_rev = rd_u64(buf16, 8);
    CHECK(c1_uid == uid_sync);
    CHECK(c1_rev != 0ULL);

    CHECK(SetWindowPos(w_top, NULL, 0, 0, 200, 130, SWP_NOMOVE | SWP_NOZORDER));
    sz = 16u;
    CHECK(pNtUserHwndQueryRedirectionInfo(w_top, 1, buf16, &sz));
    CHECK((rd_u64(buf16, 0) & ~(1ULL << 63)) > (c1_uid & ~(1ULL << 63)));
    CHECK(rd_u64(buf16, 8) > c1_rev);

    // Unrealized 0x0 WS_POPUP window -> resize realizes DIB and surfaces stored flags.
    DWORD zero_set = 0x00000015u;
    CHECK(pNtUserHwndSetRedirectionInfo(w_zero, 2, &zero_set, 4u));
    memset(buf32_guard + 1, 0, 32);
    sz = 32u;
    CHECK(!pNtUserHwndQueryRedirectionInfo(w_zero, 0, buf32_guard + 1, &sz));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_NOT_IMPLEMENTED);

    sz = 16u;
    CHECK(!pNtUserHwndQueryRedirectionInfo(w_zero, 1, buf16, &sz));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_GRAPHICS_PRESENT_REDIRECTION_DISABLED);

    DWORD zero_q = 0u;
    sz = 4u;
    CHECK(pNtUserHwndQueryRedirectionInfo(w_zero, 2, &zero_q, &sz));
    CHECK(sz == 4u && zero_q == 1u);

    CHECK(SetWindowPos(w_zero, NULL, 0, 0, 64, 48, SWP_NOMOVE | SWP_NOZORDER));
    zero_q = 0u;
    sz = 4u;
    CHECK(pNtUserHwndQueryRedirectionInfo(w_zero, 2, &zero_q, &sz));
    CHECK(sz == 4u && zero_q == 0x00000015u);

    // WS_EX_NOREDIRECTIONBITMAP rejects query (0xC01E000B) and set (0xC000000D).
    sz = 4u;
    CHECK(!pNtUserHwndQueryRedirectionInfo(w_noredir, 2, &zero_q, &sz));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_GRAPHICS_PRESENT_REDIRECTION_DISABLED);
    CHECK(GetLastError() == ERROR_MR_MID_NOT_FOUND);

    CHECK(!pNtUserHwndSetRedirectionInfo(w_noredir, 2, &zero_set, 4u));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Class 3 (DWM-only), invalid classes, short buffers, invalid input flags, special/null args.
    sz = 16u;
    CHECK(!pNtUserHwndQueryRedirectionInfo(w_top, 3, buf16, &sz));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_ACCESS_DENIED);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);

    sz = 32u;
    CHECK(!pNtUserHwndQueryRedirectionInfo(w_top, 4, buf32_guard + 1, &sz));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_INFO_CLASS);
    CHECK(!pNtUserHwndQueryRedirectionInfo(w_top, 5, buf32_guard + 1, &sz));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_INFO_CLASS);

    sz = 12u;
    CHECK(!pNtUserHwndQueryRedirectionInfo(w_top, 0, buf32_guard + 1, &sz));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_BUFFER_SIZE);
    CHECK(GetLastError() == ERROR_INVALID_USER_BUFFER);

    memset(buf32_guard + 1, 0, 32);
    wr_u32(buf32_guard + 1, 4, 0x1u); // invalid input flag bit
    sz = 32u;
    CHECK(!pNtUserHwndQueryRedirectionInfo(w_top, 0, buf32_guard + 1, &sz));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);

    CHECK(!pNtUserHwndQueryRedirectionInfo(w_top, 2, NULL, &sz));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);
    CHECK(!pNtUserHwndQueryRedirectionInfo(w_top, 2, &zero_q, NULL));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);

    CHECK(!pNtUserHwndQueryRedirectionInfo(w_desk, 2, &zero_q, &sz));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);
    CHECK(!pNtUserHwndQueryRedirectionInfo(w_msg, 2, &zero_q, &sz));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);

    CHECK(!pNtUserHwndSetRedirectionInfo(w_top, 1, &zero_set, 4u));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_INFO_CLASS);
    CHECK(!pNtUserHwndSetRedirectionInfo(w_top, 2, &zero_set, 3u));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_BUFFER_SIZE);
    CHECK(GetLastError() == ERROR_INVALID_USER_BUFFER);
    CHECK(!pNtUserHwndSetRedirectionInfo(w_top, 2, NULL, 4u));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);
    CHECK(!pNtUserHwndSetRedirectionInfo(w_desk, 2, &zero_set, 4u));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);
    CHECK(!pNtUserHwndSetRedirectionInfo(w_msg, 2, &zero_set, 4u));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);

    // -----------------------------------------------------------------------
    // 4. Protected guest memory (PAGE_READONLY, straddling RW->RO, PAGE_NOACCESS)
    // -----------------------------------------------------------------------
    unsigned char *pages = (unsigned char *)VirtualAlloc(NULL, 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    unsigned char *ro_page = pages + 0x4000;
    wr_u32(ro_page, 0, 32u);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 0x1000, PAGE_READONLY, &old_prot));

    // Free slot 2, attempt Create into RO and straddling RW->RO -> fails with no leak/partial write.
    CHECK(pNtUserDestroyDCompositionHwndTarget(w_top, 2));
    wr_u32(ro_page - 4, 0, 0xCAFEBABEu);
    CHECK(!pNtUserCreateDCompositionHwndTarget(w_top, 2, (HANDLE *)ro_page));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_ACCESS_VIOLATION);
    CHECK(!pNtUserCreateDCompositionHwndTarget(w_top, 2, (HANDLE *)(ro_page - 4)));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_ACCESS_VIOLATION);
    CHECK(rd_u32(ro_page - 4, 0) == 0xCAFEBABEu);
    // Slot 2 is still free after fault rollback.
    CHECK(pNtUserCreateDCompositionHwndTarget(w_top, 2, unaligned_h));
    HANDLE ht2_re = rd_handle(hguard + 1);
    CHECK(ht2_re != NULL);

    CHECK(!pNtUserGetDCompositionHwndBitmap(w_top, (HANDLE *)ro_page));
    CHECK(!pNtUserGetDCompositionHwndBitmap(w_top, (HANDLE *)(ro_page - 4)));
    CHECK(rd_u32(ro_page - 4, 0) == 0xCAFEBABEu);

    // Query into RO buffer or RO inout_size fails cleanly without modifying state.
    sz = 4u;
    CHECK(!pNtUserHwndQueryRedirectionInfo(w_top, 2, ro_page, &sz));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);
    CHECK(!pNtUserHwndQueryRedirectionInfo(w_top, 2, &zero_q, (DWORD *)ro_page));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);

    // PAGE_NOACCESS rejects readable input for SetRedirectionInfo and QueryRedirectionInfo.
    CHECK(VirtualProtect(ro_page, 0x1000, PAGE_NOACCESS, &old_prot));
    CHECK(!pNtUserHwndSetRedirectionInfo(w_top, 2, ro_page, 4u));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);
    CHECK(!pNtUserHwndQueryRedirectionInfo(w_top, 2, &zero_q, (DWORD *)ro_page));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);

    CHECK(VirtualFree(pages, 0, MEM_RELEASE));

    // -----------------------------------------------------------------------
    // 5. Window destruction retires targets, bitmap lookup, and redirection state
    // -----------------------------------------------------------------------
    CHECK(DestroyWindow(w_top));
    CHECK(DestroyWindow(w_noredir));
    CHECK(DestroyWindow(w_zero));
    CHECK(DestroyWindow(w_msg));

    CHECK(!pNtUserCreateDCompositionHwndTarget(w_top, 0, unaligned_h));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(!pNtUserDestroyDCompositionHwndTarget(w_top, 0));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_UNSUCCESSFUL);
    CHECK(!pNtUserGetDCompositionHwndBitmap(w_top, unaligned_h));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    sz = 4u;
    CHECK(!pNtUserHwndQueryRedirectionInfo(w_top, 2, &zero_q, &sz));
    CHECK(GetLastError() == ERROR_INVALID_WINDOW_HANDLE);
    CHECK(!pNtUserHwndSetRedirectionInfo(w_top, 2, &zero_set, 4u));
    CHECK(pRtlGetLastNtStatus() == NT_STATUS_INVALID_PARAMETER);

    CHECK(CloseHandle(ht1));
    CHECK(CloseHandle(ht2));
    CHECK(CloseHandle(ht0_re));
    CHECK(CloseHandle(ht2_re));

    puts("PASS zero_target86");
    return 0;
}
