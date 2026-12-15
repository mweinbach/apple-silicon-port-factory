// Win11 26000 AMD64 win32u!NtUserGetSysMenuOffset(HWND) -> ULONG_PTR check.
// Follows user32!xxxMNCanClose (0x71e98) and user32!MNLookUpItem through the
// read-only shared desktop-heap projection anchored by NtUserMapDesktopObject.
#include "check.h"
#include <stdint.h>
#include <string.h>

#ifndef ERROR_INVALID_WINDOW_HANDLE
#define ERROR_INVALID_WINDOW_HANDLE 1400u
#endif
#ifndef SC_CLOSE
#define SC_CLOSE 0xF060u
#endif
#ifndef MF_BYCOMMAND
#define MF_BYCOMMAND 0x00000000u
#endif
#ifndef MF_ENABLED
#define MF_ENABLED 0x00000000u
#endif
#ifndef MF_GRAYED
#define MF_GRAYED 0x00000001u
#endif
#ifndef MF_DISABLED
#define MF_DISABLED 0x00000002u
#endif

/* Restricted shared desktop-heap field offsets (Win11 26000 AMD64). */
#define WND_OFF_HWND      0x00u
#define WND_OFF_SELF      0x08u

#define MENU_OFF_HMENU    0x00u
#define MENU_OFF_SELF     0x08u
#define MENU_OFF_ITEMS    0x20u
#define MENU_OFF_COUNT    0x2cu

#define ITEM_STRIDE       0x70u
#define ITEM_OFF_STATE    0x04u
#define ITEM_OFF_ID       0x08u
#define ITEM_OFF_SUBMENU  0x10u

typedef const BYTE *(WINAPI *MapDesktopObjectFn)(HANDLE);
typedef ULONG_PTR (WINAPI *GetSysMenuOffsetFn)(HWND);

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

static HMENU rd_hmenu(const BYTE *p) {
    HMENU v;
    memcpy(&v, p, sizeof v);
    return v;
}

static int check_readonly_span(const BYTE *p, size_t len) {
    if (!p || len == 0) return 0;
    MEMORY_BASIC_INFORMATION mbi;
    memset(&mbi, 0, sizeof mbi);
    if (VirtualQuery(p, &mbi, sizeof mbi) != sizeof mbi) return 0;
    if (mbi.State != (DWORD)MEM_COMMIT || mbi.Protect != (DWORD)PAGE_READONLY) return 0;
    uintptr_t start = (uintptr_t)p;
    uintptr_t end = start + len;
    if (end < start) return 0;
    uintptr_t reg_end = (uintptr_t)mbi.BaseAddress + mbi.RegionSize;
    if (end <= reg_end) return 1;
    memset(&mbi, 0, sizeof mbi);
    if (VirtualQuery(p + len - 1u, &mbi, sizeof mbi) != sizeof mbi) return 0;
    return mbi.State == (DWORD)MEM_COMMIT && mbi.Protect == (DWORD)PAGE_READONLY;
}

static int check_shared_wnd(const BYTE *pwnd, HWND hwnd, uintptr_t expected_base,
                            uintptr_t *out_base, uint64_t *out_self) {
    if (!pwnd) return 0;
    if (!check_readonly_span(pwnd, WND_OFF_SELF + 8u)) return 0;
    if (rd_hwnd(pwnd + WND_OFF_HWND) != hwnd) return 0;
    uint64_t self_off = rd_u64(pwnd + WND_OFF_SELF);
    if (self_off == 0) return 0;
    uintptr_t base = (uintptr_t)pwnd - (uintptr_t)self_off;
    if (base == 0) return 0;
    if (expected_base != 0 && base != expected_base) return 0;
    if ((const BYTE *)(base + (uintptr_t)self_off) != pwnd) return 0;
    if (out_base) *out_base = base;
    if (out_self) *out_self = self_off;
    return 1;
}

/* Mirrors user32!MNLookUpItem (fByPosition = FALSE) using only the
 * restricted menu (+8 self, +0x20 items, +0x2c count) and item (0x70 stride,
 * +8 id, +0x10 submenu) fields. */
static const BYTE *mn_lookup_item(const BYTE *menu, uint32_t id, unsigned depth) {
    if (!menu || depth > 4u) return NULL;
    if (!check_readonly_span(menu, MENU_OFF_COUNT + 4u)) return NULL;
    uint32_t count = rd_u32(menu + MENU_OFF_COUNT);
    if (count == 0 || id == 0xffffffffu) return NULL;
    uint64_t items_off = rd_u64(menu + MENU_OFF_ITEMS);
    if (items_off == 0) return NULL;
    uint64_t menu_self = rd_u64(menu + MENU_OFF_SELF);
    const BYTE *items = (const BYTE *)((uintptr_t)menu - (uintptr_t)menu_self + (uintptr_t)items_off);
    if (!check_readonly_span(items, (size_t)count * ITEM_STRIDE)) return NULL;

    const BYTE *fallback = NULL;
    for (uint32_t i = 0; i < count; ++i) {
        const BYTE *item = items + (size_t)i * ITEM_STRIDE;
        uint64_t sub_off = rd_u64(item + ITEM_OFF_SUBMENU);
        if (sub_off == 0) {
            if (rd_u32(item + ITEM_OFF_ID) == id) return item;
        } else {
            if (rd_u32(item + ITEM_OFF_ID) == id) fallback = item;
            const BYTE *sub = (const BYTE *)((uintptr_t)menu - (uintptr_t)menu_self + (uintptr_t)sub_off);
            const BYTE *hit = mn_lookup_item(sub, id, depth + 1u);
            if (hit) return hit;
        }
    }
    return fallback;
}

typedef struct {
    ULONG_PTR outer_off;
    const BYTE *outer;
    const BYTE *popup;
    HMENU popup_hmenu;
    DWORD popup_count;
    const BYTE *sc_close;
    DWORD sc_close_state;
} SysMenuView;

/* Resolves outer and popup menus via NtUserGetSysMenuOffset + base, checks
 * every restricted field and PAGE_READONLY mapping, cross-checks popup item
 * IDs against GetMenuItemID when expected_hmenu is supplied, and verifies
 * MNLookUpItem parity for SC_CLOSE. */
static int inspect_sysmenu(GetSysMenuOffsetFn get_sysmenu_off,
                           const BYTE *pwnd, HWND hwnd,
                           uintptr_t base, uint64_t wnd_self,
                           HMENU expected_hmenu, DWORD sentinel,
                           SysMenuView *out) {
    memset(out, 0, sizeof *out);
    SetLastError(sentinel);
    ULONG_PTR outer_off = get_sysmenu_off(hwnd);
    if (outer_off == 0 || GetLastError() != sentinel) return 0;
    if (outer_off == (ULONG_PTR)wnd_self) return 0;

    /* user32!xxxMNCanClose (0x71ef5): outer = (outer_off - pwnd->self) + pwnd. */
    const BYTE *outer = (const BYTE *)(base + (uintptr_t)outer_off);
    if (outer != (const BYTE *)((uintptr_t)pwnd - (uintptr_t)wnd_self + (uintptr_t)outer_off)) return 0;
    if (outer == pwnd) return 0;
    if (!check_readonly_span(outer, MENU_OFF_COUNT + 4u)) return 0;

    uint64_t outer_self = rd_u64(outer + MENU_OFF_SELF);
    if (outer_self != (uint64_t)outer_off) return 0;
    uint64_t outer_items_off = rd_u64(outer + MENU_OFF_ITEMS);
    DWORD outer_count = rd_u32(outer + MENU_OFF_COUNT);
    if (outer_items_off == 0 || outer_count < 1u) return 0;

    const BYTE *outer_items = (const BYTE *)((uintptr_t)outer - (uintptr_t)outer_self + (uintptr_t)outer_items_off);
    if (outer_items != (const BYTE *)(base + (uintptr_t)outer_items_off)) return 0;
    if (!check_readonly_span(outer_items, (size_t)outer_count * ITEM_STRIDE)) return 0;

    /* Outer item 0 +0x10 holds the desktop-heap offset of the popup system menu. */
    uint64_t sub_off = rd_u64(outer_items + ITEM_OFF_SUBMENU);
    if (sub_off == 0 || sub_off == (uint64_t)outer_off || sub_off == wnd_self) return 0;

    const BYTE *popup = (const BYTE *)((uintptr_t)outer - (uintptr_t)outer_self + (uintptr_t)sub_off);
    if (popup != (const BYTE *)(base + (uintptr_t)sub_off)) return 0;
    if (popup == outer || popup == pwnd) return 0;
    if (!check_readonly_span(popup, MENU_OFF_COUNT + 4u)) return 0;

    HMENU popup_hmenu = rd_hmenu(popup + MENU_OFF_HMENU);
    if (popup_hmenu == NULL) return 0;
    if (expected_hmenu != NULL && popup_hmenu != expected_hmenu) return 0;

    uint64_t popup_self = rd_u64(popup + MENU_OFF_SELF);
    if (popup_self != sub_off) return 0;
    uint64_t popup_items_off = rd_u64(popup + MENU_OFF_ITEMS);
    DWORD popup_count = rd_u32(popup + MENU_OFF_COUNT);

    if (expected_hmenu != NULL) {
        int api_count = GetMenuItemCount(expected_hmenu);
        if (api_count < 0 || popup_count != (DWORD)api_count) return 0;
    }

    const BYTE *direct_close = NULL;
    unsigned close_hits = 0;
    if (popup_count > 0) {
        if (popup_items_off == 0) return 0;
        const BYTE *popup_items = (const BYTE *)((uintptr_t)popup - (uintptr_t)popup_self + (uintptr_t)popup_items_off);
        if (popup_items != (const BYTE *)(base + (uintptr_t)popup_items_off)) return 0;
        if (!check_readonly_span(popup_items, (size_t)popup_count * ITEM_STRIDE)) return 0;

        for (DWORD i = 0; i < popup_count; ++i) {
            const BYTE *item = popup_items + (size_t)i * ITEM_STRIDE;
            uint32_t item_id = rd_u32(item + ITEM_OFF_ID);
            uint64_t item_sub = rd_u64(item + ITEM_OFF_SUBMENU);
            if (expected_hmenu != NULL && item_sub == 0) {
                UINT api_id = GetMenuItemID(expected_hmenu, (int)i);
                if (api_id != (UINT)item_id) return 0;
            }
            if (item_sub == 0 && item_id == (uint32_t)SC_CLOSE) {
                direct_close = item;
                ++close_hits;
            }
        }
    }
    if (close_hits > 1u) return 0;

    const BYTE *looked_up = mn_lookup_item(outer, (uint32_t)SC_CLOSE, 0);
    if (looked_up != direct_close) return 0;

    out->outer_off = outer_off;
    out->outer = outer;
    out->popup = popup;
    out->popup_hmenu = popup_hmenu;
    out->popup_count = popup_count;
    out->sc_close = direct_close;
    out->sc_close_state = direct_close ? rd_u32(direct_close + ITEM_OFF_STATE) : 0u;
    return 1;
}

static HWND make_top_win(LPCWSTR cls_name, LPCWSTR title, DWORD style, HINSTANCE inst) {
    return CreateWindowExW(0, cls_name, title, style, 24, 24, 240, 160,
                           NULL, NULL, inst, NULL);
}

int main(void) {
    CHECK(sizeof(HWND) == 8u && sizeof(HMENU) == 8u && sizeof(ULONG_PTR) == 8u);

    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    CHECK(win32u != NULL);
    MapDesktopObjectFn map_obj =
        (MapDesktopObjectFn)(void *)GetProcAddress(win32u, "NtUserMapDesktopObject");
    GetSysMenuOffsetFn get_sysmenu_off =
        (GetSysMenuOffsetFn)(void *)GetProcAddress(win32u, "NtUserGetSysMenuOffset");
    CHECK(map_obj != NULL && get_sysmenu_off != NULL);

    /* 1. Invalid HWND values fail ValidateHwnd with ERROR_INVALID_WINDOW_HANDLE. */
    HWND bad_hwnds[3] = {
        NULL,
        (HWND)(uintptr_t)0xdeadbeefULL,
        (HWND)(uintptr_t)~(uintptr_t)0
    };
    for (unsigned i = 0; i < 3u; ++i) {
        SetLastError(0x5210u + i);
        CHECK(get_sysmenu_off(bad_hwnds[i]) == 0 &&
              GetLastError() == (DWORD)ERROR_INVALID_WINDOW_HANDLE);
    }

    WNDCLASSW cls;
    memset(&cls, 0, sizeof cls);
    cls.lpfnWndProc = DefWindowProcW;
    cls.hInstance = GetModuleHandleW(NULL);
    cls.lpszClassName = L"ZeroSysMenu521";
    CHECK(RegisterClassW(&cls) != 0);

    /* 2. Real top-level window with WS_SYSMENU; call GetSystemMenu(hwnd, FALSE)
     * before NtUserGetSysMenuOffset lookup. */
    HWND hwnd = make_top_win(cls.lpszClassName, L"sysmenu",
                             WS_OVERLAPPEDWINDOW, cls.hInstance);
    CHECK(hwnd != NULL && IsWindow(hwnd));
    CHECK(((DWORD)GetWindowLongW(hwnd, GWL_STYLE) & (DWORD)WS_SYSMENU) != 0);

    const BYTE *pwnd = map_obj(hwnd);
    uintptr_t base = 0;
    uint64_t wnd_self = 0;
    CHECK(check_shared_wnd(pwnd, hwnd, 0, &base, &wnd_self));

    /* 3. Top-level window without WS_SYSMENU has no system menu offset and
     * preserves LastError. */
    HWND no_sys = make_top_win(cls.lpszClassName, L"no_sys",
                               WS_OVERLAPPED | WS_CAPTION, cls.hInstance);
    CHECK(no_sys != NULL && IsWindow(no_sys) && no_sys != hwnd);
    CHECK(((DWORD)GetWindowLongW(no_sys, GWL_STYLE) & (DWORD)WS_SYSMENU) == 0);
    const BYTE *p_no_sys = map_obj(no_sys);
    CHECK(check_shared_wnd(p_no_sys, no_sys, base, NULL, NULL));
    CHECK(GetSystemMenu(no_sys, FALSE) == NULL);
    SetLastError(0x5214u);
    CHECK(get_sysmenu_off(no_sys) == 0 && GetLastError() == 0x5214u);
    CHECK(DestroyWindow(no_sys) && !IsWindow(no_sys));
    SetLastError(0x5215u);
    CHECK(get_sysmenu_off(no_sys) == 0 &&
          GetLastError() == (DWORD)ERROR_INVALID_WINDOW_HANDLE);

    HMENU hsys1 = GetSystemMenu(hwnd, FALSE);
    CHECK(hsys1 != NULL && IsMenu(hsys1));
    CHECK(GetSystemMenu(hwnd, FALSE) == hsys1);

    /* Passing a live HMENU where an HWND is expected fails ValidateHwnd. */
    SetLastError(0x5216u);
    CHECK(get_sysmenu_off((HWND)hsys1) == 0 &&
          GetLastError() == (DWORD)ERROR_INVALID_WINDOW_HANDLE);

    /* Initial layout check: outer -> item 0 submenu -> popup HMENU == hsys1,
     * SC_CLOSE present and enabled (state & 3 == 0). */
    SysMenuView view;
    CHECK(inspect_sysmenu(get_sysmenu_off, pwnd, hwnd, base, wnd_self,
                          hsys1, 0x5217u, &view));
    CHECK(view.popup_count > 0 && view.sc_close != NULL);
    CHECK((view.sc_close_state & 3u) == (DWORD)MF_ENABLED);
    UINT api_state = GetMenuState(hsys1, (UINT)SC_CLOSE, (UINT)MF_BYCOMMAND);
    CHECK(api_state != (UINT)-1 && (api_state & 3u) == (UINT)MF_ENABLED);
    DWORD initial_count = view.popup_count;

    /* 4. Live SC_CLOSE disable and re-enable transitions (bits 0..1 at +4). */
    CHECK((DWORD)EnableMenuItem(hsys1, (UINT)SC_CLOSE,
                                (UINT)(MF_BYCOMMAND | MF_GRAYED)) == (DWORD)MF_ENABLED);
    CHECK(inspect_sysmenu(get_sysmenu_off, pwnd, hwnd, base, wnd_self,
                          hsys1, 0x5218u, &view));
    CHECK(view.sc_close != NULL && view.popup_count == initial_count);
    CHECK((view.sc_close_state & 3u) == (DWORD)MF_GRAYED);
    CHECK((GetMenuState(hsys1, (UINT)SC_CLOSE, (UINT)MF_BYCOMMAND) & 3u) == (UINT)MF_GRAYED);

    CHECK((DWORD)EnableMenuItem(hsys1, (UINT)SC_CLOSE,
                                (UINT)(MF_BYCOMMAND | MF_DISABLED)) == (DWORD)MF_GRAYED);
    CHECK(inspect_sysmenu(get_sysmenu_off, pwnd, hwnd, base, wnd_self,
                          hsys1, 0x5219u, &view));
    CHECK(view.sc_close != NULL && (view.sc_close_state & 3u) == (DWORD)MF_DISABLED);
    CHECK((GetMenuState(hsys1, (UINT)SC_CLOSE, (UINT)MF_BYCOMMAND) & 3u) == (UINT)MF_DISABLED);

    CHECK((DWORD)EnableMenuItem(hsys1, (UINT)SC_CLOSE,
                                (UINT)(MF_BYCOMMAND | MF_DISABLED | MF_GRAYED)) == (DWORD)MF_DISABLED);
    CHECK(inspect_sysmenu(get_sysmenu_off, pwnd, hwnd, base, wnd_self,
                          hsys1, 0x521au, &view));
    CHECK(view.sc_close != NULL &&
          (view.sc_close_state & 3u) == (DWORD)(MF_DISABLED | MF_GRAYED));
    CHECK((GetMenuState(hsys1, (UINT)SC_CLOSE, (UINT)MF_BYCOMMAND) & 3u) ==
          (UINT)(MF_DISABLED | MF_GRAYED));

    CHECK((DWORD)EnableMenuItem(hsys1, (UINT)SC_CLOSE,
                                (UINT)(MF_BYCOMMAND | MF_ENABLED)) ==
          (DWORD)(MF_DISABLED | MF_GRAYED));
    CHECK(inspect_sysmenu(get_sysmenu_off, pwnd, hwnd, base, wnd_self,
                          hsys1, 0x521bu, &view));
    CHECK(view.sc_close != NULL && (view.sc_close_state & 3u) == (DWORD)MF_ENABLED);
    CHECK((GetMenuState(hsys1, (UINT)SC_CLOSE, (UINT)MF_BYCOMMAND) & 3u) == (UINT)MF_ENABLED);

    /* 5. Live SC_CLOSE delete: count drops by 1 and MNLookUpItem returns NULL. */
    CHECK(DeleteMenu(hsys1, (UINT)SC_CLOSE, (UINT)MF_BYCOMMAND) != 0);
    CHECK(GetMenuState(hsys1, (UINT)SC_CLOSE, (UINT)MF_BYCOMMAND) == (UINT)-1);
    CHECK(inspect_sysmenu(get_sysmenu_off, pwnd, hwnd, base, wnd_self,
                          hsys1, 0x521cu, &view));
    CHECK(view.popup_hmenu == hsys1);
    CHECK(view.popup_count == initial_count - 1u);
    CHECK(view.sc_close == NULL);

    /* 6. Revert and recreate: destroyed HMENU identity never reappears and
     * SC_CLOSE is restored in enabled state. */
    CHECK(GetSystemMenu(hwnd, TRUE) == NULL);
    CHECK(!IsMenu(hsys1));

    SetLastError(0x521du);
    ULONG_PTR after_revert = get_sysmenu_off(hwnd);
    CHECK(GetLastError() == 0x521du);
    if (after_revert != 0) {
        /* Desktop fallback system menu must never expose the destroyed hsys1. */
        CHECK(inspect_sysmenu(get_sysmenu_off, pwnd, hwnd, base, wnd_self,
                              NULL, 0x521eu, &view));
        CHECK(view.popup_hmenu != hsys1 && view.sc_close != NULL);
        CHECK((view.sc_close_state & 3u) == (DWORD)MF_ENABLED);
    }

    HMENU hsys2 = GetSystemMenu(hwnd, FALSE);
    CHECK(hsys2 != NULL && IsMenu(hsys2) && hsys2 != hsys1 && !IsMenu(hsys1));
    CHECK(inspect_sysmenu(get_sysmenu_off, pwnd, hwnd, base, wnd_self,
                          hsys2, 0x521fu, &view));
    CHECK(view.popup_hmenu == hsys2 && view.popup_hmenu != hsys1);
    CHECK(view.popup_count == initial_count);
    CHECK(view.sc_close != NULL && (view.sc_close_state & 3u) == (DWORD)MF_ENABLED);
    CHECK((GetMenuState(hsys2, (UINT)SC_CLOSE, (UINT)MF_BYCOMMAND) & 3u) == (UINT)MF_ENABLED);

    /* Live update on recreated system menu still tracks through the offset. */
    CHECK((DWORD)EnableMenuItem(hsys2, (UINT)SC_CLOSE,
                                (UINT)(MF_BYCOMMAND | MF_GRAYED)) == (DWORD)MF_ENABLED);
    CHECK(inspect_sysmenu(get_sysmenu_off, pwnd, hwnd, base, wnd_self,
                          hsys2, 0x5220u, &view));
    CHECK(view.sc_close != NULL && (view.sc_close_state & 3u) == (DWORD)MF_GRAYED);

    /* 7. Removing WS_SYSMENU dynamically suppresses NtUserGetSysMenuOffset
     * without clobbering LastError; restoring it resumes resolution. */
    LONG orig_style = GetWindowLongW(hwnd, GWL_STYLE);
    SetWindowLongW(hwnd, GWL_STYLE, orig_style & ~(LONG)WS_SYSMENU);
    CHECK(((DWORD)GetWindowLongW(hwnd, GWL_STYLE) & (DWORD)WS_SYSMENU) == 0);
    SetLastError(0x5221u);
    CHECK(get_sysmenu_off(hwnd) == 0 && GetLastError() == 0x5221u);

    SetWindowLongW(hwnd, GWL_STYLE, orig_style);
    CHECK(((DWORD)GetWindowLongW(hwnd, GWL_STYLE) & (DWORD)WS_SYSMENU) != 0);
    CHECK(GetSystemMenu(hwnd, FALSE) == hsys2);
    CHECK(inspect_sysmenu(get_sysmenu_off, pwnd, hwnd, base, wnd_self,
                          hsys2, 0x5222u, &view));
    CHECK(view.popup_hmenu == hsys2 && view.sc_close != NULL &&
          (view.sc_close_state & 3u) == (DWORD)MF_GRAYED);

    /* 8. Destroy hwnd and recreate a fresh top-level window; verify no stale
     * HWND or HMENU identities survive even if desktop-heap slots are reused. */
    CHECK(DestroyWindow(hwnd) && !IsWindow(hwnd));
    CHECK(!IsMenu(hsys1) && !IsMenu(hsys2));
    SetLastError(0x5223u);
    CHECK(map_obj(hwnd) == NULL && GetLastError() == 0x5223u);
    SetLastError(0x5224u);
    CHECK(get_sysmenu_off(hwnd) == 0 &&
          GetLastError() == (DWORD)ERROR_INVALID_WINDOW_HANDLE);

    HWND hwnd2 = make_top_win(cls.lpszClassName, L"sysmenu2",
                              WS_OVERLAPPEDWINDOW, cls.hInstance);
    CHECK(hwnd2 != NULL && IsWindow(hwnd2) && hwnd2 != hwnd && hwnd2 != no_sys);
    const BYTE *pwnd2 = map_obj(hwnd2);
    uint64_t wnd2_self = 0;
    CHECK(check_shared_wnd(pwnd2, hwnd2, base, NULL, &wnd2_self));

    HMENU hsys3 = GetSystemMenu(hwnd2, FALSE);
    CHECK(hsys3 != NULL && IsMenu(hsys3) && hsys3 != hsys1 && hsys3 != hsys2);
    CHECK(!IsWindow(hwnd) && !IsMenu(hsys1) && !IsMenu(hsys2));
    SetLastError(0x5225u);
    CHECK(get_sysmenu_off(hwnd) == 0 &&
          GetLastError() == (DWORD)ERROR_INVALID_WINDOW_HANDLE);

    CHECK(inspect_sysmenu(get_sysmenu_off, pwnd2, hwnd2, base, wnd2_self,
                          hsys3, 0x5226u, &view));
    CHECK(view.popup_hmenu == hsys3 && view.popup_count == initial_count);
    CHECK(view.sc_close != NULL && (view.sc_close_state & 3u) == (DWORD)MF_ENABLED);

    CHECK(DestroyWindow(hwnd2) && !IsWindow(hwnd2) && !IsMenu(hsys3));
    SetLastError(0x5227u);
    CHECK(get_sysmenu_off(hwnd2) == 0 &&
          GetLastError() == (DWORD)ERROR_INVALID_WINDOW_HANDLE);

    CHECK(UnregisterClassW(cls.lpszClassName, cls.hInstance));
    CHECK(FreeLibrary(win32u));
    puts("PASS zero_sysmenu521");
    return 0;
}
