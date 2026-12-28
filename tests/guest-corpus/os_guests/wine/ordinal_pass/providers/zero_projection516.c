// Win11 AMD64 win32u desktop-heap window projection & enabled-popup offset test:
// - win32u!NtUserMapDesktopObject(HANDLE) -> PVOID (direct tagWND user record,
//   NULL on invalid/destroyed handle without modifying LastError)
// - win32u!NtUserDWP_GetEnabledPopupOffset(HWND) -> ULONG_PTR (desktop-heap byte
//   offset of the enabled visible owned popup in the same queue, or 0)
#include "check.h"
#include <stdint.h>
#include <string.h>

#ifndef GW_ENABLEDPOPUP
#define GW_ENABLEDPOPUP 6u
#endif
#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif

#define WND_OFF_HWND     0x00u
#define WND_OFF_SELF     0x08u
#define WND_OFF_STYLE    0x1cu
#define WND_OFF_STYLE_HI 0x1fu
#define WND_OFF_BAND     0xecu
#define ZBID_DESKTOP_VAL 1u

typedef const BYTE *(WINAPI *MapDesktopObjectFn)(HANDLE);
typedef ULONG_PTR (WINAPI *GetEnabledPopupOffsetFn)(HWND);

static uint32_t rd_u32(const BYTE *p) {
    uint32_t v;
    memcpy(&v, p, sizeof v);
    return v;
}

static uint64_t rd_u64(const BYTE *p) {
    uint64_t v;
    memcpy(&v, p, sizeof v);
    return v;
}

static HWND rd_hwnd(const BYTE *p) {
    HWND v;
    memcpy(&v, p, sizeof v);
    return v;
}

static const BYTE *rebase_wnd(const BYTE *anchor, ULONG_PTR target_off) {
    uintptr_t self_off = (uintptr_t)rd_u64(anchor + WND_OFF_SELF);
    uintptr_t base = (uintptr_t)anchor - self_off;
    return (const BYTE *)(base + (uintptr_t)target_off);
}

static int check_wnd_record(const BYTE *rec, HWND expected_hwnd,
                            int expect_visible, int expect_disabled,
                            uintptr_t expected_base, ULONG_PTR *out_off) {
    if (!rec) return 0;
    if (rd_hwnd(rec + WND_OFF_HWND) != expected_hwnd) return 0;
    uint64_t self_off = rd_u64(rec + WND_OFF_SELF);
    if (self_off == 0) return 0;
    uintptr_t base = (uintptr_t)rec - (uintptr_t)self_off;
    if (base == 0) return 0;
    if (expected_base != 0 && base != expected_base) return 0;
    if ((const BYTE *)(base + (uintptr_t)self_off) != rec) return 0;
    uint32_t style = rd_u32(rec + WND_OFF_STYLE);
    int vis = (style & (uint32_t)WS_VISIBLE) != 0;
    int dis = (style & (uint32_t)WS_DISABLED) != 0;
    if (vis != expect_visible || dis != expect_disabled) return 0;
    unsigned expected_hi = (expect_visible ? 0x10u : 0u) | (expect_disabled ? 0x08u : 0u);
    if (((unsigned)rec[WND_OFF_STYLE_HI] & 0x18u) != expected_hi) return 0;
    if (rd_u32(rec + WND_OFF_BAND) != ZBID_DESKTOP_VAL) return 0;
    if (out_off) *out_off = (ULONG_PTR)self_off;
    return 1;
}

static HWND make_win(LPCWSTR cls_name, LPCWSTR title, DWORD style, HWND owner, HINSTANCE inst) {
    return CreateWindowExW(0, cls_name, title, style, 16, 16, 180, 120,
                           owner, NULL, inst, NULL);
}

int main(void) {
    CHECK(sizeof(HWND) == 8 && sizeof(ULONG_PTR) == 8 && (UINT)GW_ENABLEDPOPUP == 6u);

    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    CHECK(win32u != NULL);
    MapDesktopObjectFn map_obj =
        (MapDesktopObjectFn)(void *)GetProcAddress(win32u, "NtUserMapDesktopObject");
    GetEnabledPopupOffsetFn get_popup_off =
        (GetEnabledPopupOffsetFn)(void *)GetProcAddress(win32u, "NtUserDWP_GetEnabledPopupOffset");
    CHECK(map_obj != NULL && get_popup_off != NULL);

    /* Invalid handles: MapDesktopObject preserves LastError; GetEnabledPopupOffset
     * validates via ValidateHwnd (ERROR_INVALID_WINDOW_HANDLE). */
    HANDLE invalid_handles[3] = {
        NULL,
        (HANDLE)(uintptr_t)0xdeadbeefULL,
        (HANDLE)(uintptr_t)~(uintptr_t)0
    };
    for (unsigned i = 0; i < 3u; ++i) {
        SetLastError(0x5160u + i);
        CHECK(map_obj(invalid_handles[i]) == NULL && GetLastError() == 0x5160u + i);
        SetLastError(0x5170u + i);
        CHECK(get_popup_off((HWND)invalid_handles[i]) == 0 &&
              GetLastError() == (DWORD)ERROR_INVALID_WINDOW_HANDLE);
        SetLastError(0x5180u + i);
        CHECK(GetWindow((HWND)invalid_handles[i], GW_ENABLEDPOPUP) == NULL &&
              GetLastError() == (DWORD)ERROR_INVALID_WINDOW_HANDLE);
    }

    WNDCLASSW cls;
    memset(&cls, 0, sizeof cls);
    cls.lpfnWndProc = DefWindowProcW;
    cls.hInstance = GetModuleHandleW(NULL);
    cls.lpszClassName = L"ZeroProjection516";
    CHECK(RegisterClassW(&cls) != 0);

    /* Root top-level owner in the current thread/queue. */
    HWND owner = make_win(cls.lpszClassName, L"owner",
                          WS_OVERLAPPEDWINDOW | WS_VISIBLE, NULL, cls.hInstance);
    CHECK(owner != NULL && IsWindow(owner));

    SetLastError(0x5161u);
    const BYTE *p_owner = map_obj(owner);
    CHECK(p_owner != NULL && GetLastError() == 0x5161u);
    CHECK(map_obj(owner) == p_owner);

    ULONG_PTR off_owner = 0;
    CHECK(check_wnd_record(p_owner, owner, 1, 0, 0, &off_owner));
    uintptr_t base = (uintptr_t)p_owner - (uintptr_t)off_owner;
    CHECK(base != 0);

    SetLastError(0x5162u);
    CHECK(get_popup_off(owner) == 0 && GetLastError() == 0x5162u);
    CHECK(GetWindow(owner, GW_ENABLEDPOPUP) == NULL);

    /* Direct owned popups: pointer arithmetic, style bits, hidden/disabled transitions,
     * and GetWindow(..., GW_ENABLEDPOPUP) consistency. */
    HWND popup1 = make_win(cls.lpszClassName, L"popup1",
                           WS_POPUP | WS_VISIBLE, owner, cls.hInstance);
    CHECK(popup1 != NULL && popup1 != owner);
    const BYTE *p_popup1 = map_obj(popup1);
    ULONG_PTR off_popup1 = 0;
    CHECK(p_popup1 != NULL && p_popup1 != p_owner);
    CHECK(check_wnd_record(p_popup1, popup1, 1, 0, base, &off_popup1));
    CHECK(off_popup1 != off_owner);

    SetLastError(0x5163u);
    ULONG_PTR off = get_popup_off(owner);
    CHECK(off == off_popup1 && GetLastError() == 0x5163u);
    const BYTE *resolved = rebase_wnd(p_owner, off);
    CHECK(resolved == p_popup1 && check_wnd_record(resolved, popup1, 1, 0, base, NULL));
    CHECK(GetWindow(owner, GW_ENABLEDPOPUP) == popup1);
    CHECK(get_popup_off(popup1) == 0 && GetWindow(popup1, GW_ENABLEDPOPUP) == NULL);

    /* Second owned popup starts hidden above popup1: skipped until shown. */
    HWND popup2 = make_win(cls.lpszClassName, L"popup2",
                           WS_POPUP, owner, cls.hInstance);
    CHECK(popup2 != NULL && popup2 != owner && popup2 != popup1);
    const BYTE *p_popup2 = map_obj(popup2);
    ULONG_PTR off_popup2 = 0;
    CHECK(p_popup2 != NULL && p_popup2 != p_owner && p_popup2 != p_popup1);
    CHECK(check_wnd_record(p_popup2, popup2, 0, 0, base, &off_popup2));
    CHECK(off_popup2 != off_owner && off_popup2 != off_popup1);
    CHECK(get_popup_off(owner) == off_popup1 && GetWindow(owner, GW_ENABLEDPOPUP) == popup1);

    /* Show popup2 without altering Z-order: now top enabled visible popup. */
    CHECK(!ShowWindow(popup2, SW_SHOWNA));
    off = get_popup_off(owner);
    CHECK(off == off_popup2);
    resolved = rebase_wnd(p_owner, off);
    CHECK(resolved == p_popup2 && check_wnd_record(resolved, popup2, 1, 0, base, NULL));
    CHECK(GetWindow(owner, GW_ENABLEDPOPUP) == popup2);

    /* Disable popup2: style projection reflects WS_DISABLED, lookup falls back to popup1. */
    CHECK(!EnableWindow(popup2, FALSE));
    off = get_popup_off(owner);
    CHECK(off == off_popup1 && rebase_wnd(p_owner, off) == p_popup1);
    CHECK(GetWindow(owner, GW_ENABLEDPOPUP) == popup1);
    CHECK(map_obj(popup2) == p_popup2 && check_wnd_record(p_popup2, popup2, 1, 1, base, NULL));

    /* Hide popup1 while popup2 is disabled: no eligible popup remains. */
    CHECK(ShowWindow(popup1, SW_HIDE));
    SetLastError(0x5164u);
    CHECK(get_popup_off(owner) == 0 && GetLastError() == 0x5164u);
    CHECK(GetWindow(owner, GW_ENABLEDPOPUP) == NULL);
    CHECK(map_obj(popup1) == p_popup1 && check_wnd_record(p_popup1, popup1, 0, 0, base, NULL));

    /* Re-enable popup2, re-show popup1 behind it, then destroy popup2 and popup1. */
    CHECK(EnableWindow(popup2, TRUE));
    off = get_popup_off(owner);
    CHECK(off == off_popup2 && rebase_wnd(p_owner, off) == p_popup2);
    CHECK(check_wnd_record(p_popup2, popup2, 1, 0, base, NULL));
    CHECK(GetWindow(owner, GW_ENABLEDPOPUP) == popup2);

    CHECK(!ShowWindow(popup1, SW_SHOWNA));
    CHECK(get_popup_off(owner) == off_popup2 && GetWindow(owner, GW_ENABLEDPOPUP) == popup2);

    CHECK(DestroyWindow(popup2) && !IsWindow(popup2));
    off = get_popup_off(owner);
    CHECK(off == off_popup1 && rebase_wnd(p_owner, off) == p_popup1);
    CHECK(GetWindow(owner, GW_ENABLEDPOPUP) == popup1);
    SetLastError(0x5165u);
    CHECK(map_obj(popup2) == NULL && GetLastError() == 0x5165u);
    SetLastError(0x5166u);
    CHECK(get_popup_off(popup2) == 0 && GetLastError() == (DWORD)ERROR_INVALID_WINDOW_HANDLE);

    CHECK(DestroyWindow(popup1) && !IsWindow(popup1));
    CHECK(get_popup_off(owner) == 0 && GetWindow(owner, GW_ENABLEDPOPUP) == NULL);
    SetLastError(0x5167u);
    CHECK(map_obj(popup1) == NULL && GetLastError() == 0x5167u);
    SetLastError(0x5168u);
    CHECK(get_popup_off(popup1) == 0 && GetLastError() == (DWORD)ERROR_INVALID_WINDOW_HANDLE);

    /* Transitive owner chain: owner -> mid -> leaf. */
    HWND mid = make_win(cls.lpszClassName, L"mid", WS_POPUP, owner, cls.hInstance);
    HWND leaf = make_win(cls.lpszClassName, L"leaf", WS_POPUP | WS_VISIBLE, mid, cls.hInstance);
    CHECK(mid != NULL && leaf != NULL && mid != owner && leaf != owner && leaf != mid);

    const BYTE *p_mid = map_obj(mid);
    const BYTE *p_leaf = map_obj(leaf);
    ULONG_PTR off_mid = 0, off_leaf = 0;
    CHECK(p_mid != NULL && p_leaf != NULL && p_mid != p_owner && p_leaf != p_owner && p_leaf != p_mid);
    CHECK(check_wnd_record(p_mid, mid, 0, 0, base, &off_mid));
    CHECK(check_wnd_record(p_leaf, leaf, 1, 0, base, &off_leaf));

    /* Direct owner mid resolves leaf (consistent with GetWindow(mid, 6)). */
    off = get_popup_off(mid);
    CHECK(off == off_leaf && rebase_wnd(p_mid, off) == p_leaf);
    CHECK(GetWindow(mid, GW_ENABLEDPOPUP) == leaf);

    /* Transitive owner resolves leaf even though intermediate owner mid is hidden. */
    off = get_popup_off(owner);
    CHECK(off == off_leaf);
    resolved = rebase_wnd(p_owner, off);
    CHECK(resolved == p_leaf && check_wnd_record(resolved, leaf, 1, 0, base, NULL));

    /* Visible but disabled intermediate owner mid is skipped; owner still finds leaf. */
    CHECK(!ShowWindow(mid, SW_SHOWNA));
    CHECK(!EnableWindow(mid, FALSE));
    off = get_popup_off(owner);
    CHECK(off == off_leaf && rebase_wnd(p_owner, off) == p_leaf);
    CHECK(map_obj(mid) == p_mid && check_wnd_record(p_mid, mid, 1, 1, base, NULL));

    /* Disabling leaf leaves neither mid nor owner with an enabled popup. */
    CHECK(!EnableWindow(leaf, FALSE));
    CHECK(get_popup_off(mid) == 0 && GetWindow(mid, GW_ENABLEDPOPUP) == NULL);
    CHECK(get_popup_off(owner) == 0);
    CHECK(map_obj(leaf) == p_leaf && check_wnd_record(p_leaf, leaf, 1, 1, base, NULL));

    /* Re-enabling mid while leaf stays disabled resolves mid directly. */
    CHECK(EnableWindow(mid, TRUE));
    CHECK(get_popup_off(mid) == 0 && GetWindow(mid, GW_ENABLEDPOPUP) == NULL);
    off = get_popup_off(owner);
    CHECK(off == off_mid && rebase_wnd(p_owner, off) == p_mid);
    CHECK(GetWindow(owner, GW_ENABLEDPOPUP) == mid);

    /* Re-enabling leaf and disabling mid restores transitive resolution of leaf. */
    CHECK(EnableWindow(leaf, TRUE));
    CHECK(!EnableWindow(mid, FALSE));
    CHECK(get_popup_off(mid) == off_leaf && GetWindow(mid, GW_ENABLEDPOPUP) == leaf);
    CHECK(get_popup_off(owner) == off_leaf && rebase_wnd(p_owner, off_leaf) == p_leaf);

    /* Destroy leaf, then mid; verify stale handles are rejected immediately. */
    CHECK(DestroyWindow(leaf) && !IsWindow(leaf));
    SetLastError(0x5169u);
    CHECK(map_obj(leaf) == NULL && GetLastError() == 0x5169u);
    SetLastError(0x516au);
    CHECK(get_popup_off(leaf) == 0 && GetLastError() == (DWORD)ERROR_INVALID_WINDOW_HANDLE);
    CHECK(get_popup_off(mid) == 0 && GetWindow(mid, GW_ENABLEDPOPUP) == NULL);
    CHECK(get_popup_off(owner) == 0);

    CHECK(DestroyWindow(mid) && !IsWindow(mid));
    SetLastError(0x516bu);
    CHECK(map_obj(mid) == NULL && GetLastError() == 0x516bu);
    SetLastError(0x516cu);
    CHECK(get_popup_off(mid) == 0 && GetLastError() == (DWORD)ERROR_INVALID_WINDOW_HANDLE);

    /* Allocate a fresh owned popup after prior destructions and re-verify that all
     * previously destroyed HWND identities stay rejected even if heap slots are reused. */
    HWND fresh = make_win(cls.lpszClassName, L"fresh",
                          WS_POPUP | WS_VISIBLE, owner, cls.hInstance);
    CHECK(fresh != NULL && fresh != owner && fresh != popup1 &&
          fresh != popup2 && fresh != mid && fresh != leaf);
    const BYTE *p_fresh = map_obj(fresh);
    ULONG_PTR off_fresh = 0;
    CHECK(p_fresh != NULL && p_fresh != p_owner);
    CHECK(check_wnd_record(p_fresh, fresh, 1, 0, base, &off_fresh));
    CHECK(off_fresh != off_owner);
    off = get_popup_off(owner);
    CHECK(off == off_fresh && rebase_wnd(p_owner, off) == p_fresh);
    CHECK(GetWindow(owner, GW_ENABLEDPOPUP) == fresh);

    HWND stale[4] = { popup1, popup2, mid, leaf };
    for (unsigned i = 0; i < 4u; ++i) {
        CHECK(!IsWindow(stale[i]));
        SetLastError(0x5190u + i);
        CHECK(map_obj(stale[i]) == NULL && GetLastError() == 0x5190u + i);
        SetLastError(0x51a0u + i);
        CHECK(get_popup_off(stale[i]) == 0 &&
              GetLastError() == (DWORD)ERROR_INVALID_WINDOW_HANDLE);
    }

    /* Destroying owner tears down its owned popup and invalidates both identities. */
    CHECK(DestroyWindow(owner));
    CHECK(!IsWindow(owner) && !IsWindow(fresh));
    SetLastError(0x51b0u);
    CHECK(map_obj(owner) == NULL && GetLastError() == 0x51b0u);
    SetLastError(0x51b1u);
    CHECK(map_obj(fresh) == NULL && GetLastError() == 0x51b1u);
    SetLastError(0x51b2u);
    CHECK(get_popup_off(owner) == 0 && GetLastError() == (DWORD)ERROR_INVALID_WINDOW_HANDLE);
    SetLastError(0x51b3u);
    CHECK(get_popup_off(fresh) == 0 && GetLastError() == (DWORD)ERROR_INVALID_WINDOW_HANDLE);

    CHECK(UnregisterClassW(cls.lpszClassName, cls.hInstance));
    CHECK(FreeLibrary(win32u));
    puts("PASS zero_projection516");
    return 0;
}
