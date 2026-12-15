// Dynamic Win64 guest test for retail-verified HMENU capability scope of:
//   win32u.dll!NtUserSetUserObjectCapability
//   user32.dll!SetUserObjectCapability (named export + ordinal #2672)
// (crates/win32-rt/src/user32/misc/menu/cap384.rs).
//
// Exercises:
// - Cross-entry-point identity and state sharing between win32u!NtUserSetUserObjectCapability,
//   user32!SetUserObjectCapability, and user32!#2672.
// - Genuine effective guest token evaluation across restricted tokens
//   (CreateRestrictedToken + SidsToRestrict, WRITE_RESTRICTED), ImpersonateAnonymousToken
//   (S-1-5-7), lowered integrity tokens (TokenIntegrityLevel = Low 0x1000 < Medium 0x2000),
//   and SecurityAnonymous impersonation level (ImpersonateSelf(0)).
// - Exact HMENU specific access bit enforcement across menu consumers (0x0001, 0x0005,
//   0x0010, 0x0020, 0x0040, 0x0080, 0x0100, 0x0200, 0x0400, 0x0800), raw mask removal,
//   duplicate-add counting, and GENERIC_READ mapping.
// - UserCaptureSid validation (NULL, +1/+2/+3 unaligned, invalid rev/subauth count,
//   0x4000-stride PAGE_NOACCESS + straddle vs flush valid boundary) preserving LastError.
// - USER handle classification (invalid/destroyed/kernel -> ERROR_INVALID_HANDLE,
//   desktop/monitor -> ERROR_ACCESS_DENIED, owned HWND -> TRUE no-op), recursive menu
//   teardown, and bounded ACE storage (ERROR_NOT_ENOUGH_MEMORY).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define LOAD(dll, type, var, sym)                               \
    type var = (type)(void *)GetProcAddress((dll), #sym);       \
    CHECK((var) != NULL)

#define Z_ERROR_ACCESS_DENIED        5u
#define Z_ERROR_INVALID_HANDLE       6u
#define Z_ERROR_NOT_ENOUGH_MEMORY    8u
#define Z_ERROR_INVALID_MENU_HANDLE  1401u

#define Z_TOKEN_ALL_ACCESS           0x000F01FFu
#define Z_TOKEN_IMPERSONATION        2u
#define Z_SECURITY_ANONYMOUS         0u
#define Z_SECURITY_IMPERSONATION     2u
#define Z_WRITE_RESTRICTED           0x00000008u
#define Z_TOKEN_INTEGRITY_LEVEL      25u
#define Z_SE_GROUP_INTEGRITY         0x00000020u

#define Z_MENU_ACCESS_QUERY          0x0001u
#define Z_MENU_ACCESS_BAR_EXTRA      0x0004u
#define Z_MENU_ACCESS_INSERT         0x0010u
#define Z_MENU_ACCESS_DELETE         0x0020u
#define Z_MENU_ACCESS_MODIFY         0x0040u
#define Z_MENU_ACCESS_ENABLE         0x0080u
#define Z_MENU_ACCESS_CHECK          0x0100u
#define Z_MENU_ACCESS_DEFAULT        0x0200u
#define Z_MENU_ACCESS_DATA           0x0400u
#define Z_MENU_ACCESS_SUBMENU        0x0800u
#define Z_MENU_GENERIC_READ_MAPPED   0x00020007u

#define Z_MF_BYCOMMAND               0x0000u
#define Z_MF_BYPOSITION              0x0400u
#define Z_MF_GRAYED                  0x0001u
#define Z_MF_CHECKED                 0x0008u
#define Z_MF_POPUP                   0x0010u
#define Z_MF_HILITE                  0x0080u

#define Z_MIIM_STATE                 0x0001u
#define Z_MIIM_ID                    0x0002u
#define Z_MIIM_SUBMENU               0x0004u
#define Z_MIIM_DATA                  0x0020u
#define Z_MFS_CHECKED                0x0008u
#define Z_MFS_DEFAULT                0x1000u

#define Z_MIM_HELPID                 0x0004u
#define Z_MIM_MENUDATA               0x0008u
#define Z_OBJID_MENU                 ((LONG)-3)
#define Z_PAGE_STRIDE                0x4000u

typedef struct {
    const void *Sid;
    DWORD Attributes;
    DWORD Pad;
} Z_SID_AND_ATTRIBUTES;

typedef struct {
    DWORD cbSize;
    DWORD fMask;
    DWORD dwStyle;
    UINT cyMax;
    HBRUSH hbrBack;
    DWORD dwContextHelpID;
    ULONG_PTR dwMenuData;
} Z_MENUINFO;

typedef struct {
    UINT cbSize;
    UINT fMask;
    UINT fType;
    UINT fState;
    UINT wID;
    HMENU hSubMenu;
    HBITMAP hbmpChecked;
    HBITMAP hbmpUnchecked;
    ULONG_PTR dwItemData;
    LPWSTR dwTypeData;
    UINT cch;
    HBITMAP hbmpItem;
} Z_MENUITEMINFOW;

typedef struct {
    DWORD cbSize;
    RECT rcBar;
    HMENU hMenu;
    HWND hwndMenu;
    DWORD flags;
    DWORD pad;
} Z_MENUBARINFO;

_Static_assert(sizeof(Z_SID_AND_ATTRIBUTES) == 16, "SID_AND_ATTRIBUTES size");
_Static_assert(sizeof(Z_MENUINFO) == 40, "MENUINFO size");
_Static_assert(sizeof(Z_MENUITEMINFOW) == 80, "MENUITEMINFOW size");
_Static_assert(sizeof(Z_MENUBARINFO) == 48, "MENUBARINFO size");

typedef union {
    DWORD align;
    BYTE bytes[28];
} Sid28;

typedef union {
    DWORD align;
    BYTE bytes[12];
} Sid12;

// S-1-5-21-384-1001-1002-1003 (28 bytes, 4-byte aligned, absent from default initial DACL)
static const Sid28 kCapSid = {
    .bytes = {
        1, 5, 0, 0, 0, 0, 0, 5,
        21, 0, 0, 0,
        0x80, 0x01, 0, 0,
        0xE9, 0x03, 0, 0,
        0xEA, 0x03, 0, 0,
        0xEB, 0x03, 0, 0,
    }
};

// S-1-5-7 (NT AUTHORITY\ANONYMOUS LOGON, 12 bytes, 4-byte aligned)
static const Sid12 kAnonSid = {
    .bytes = { 1, 1, 0, 0, 0, 0, 0, 5, 7, 0, 0, 0 }
};

// S-1-16-4096 (Low Mandatory Level, 12 bytes, 4-byte aligned)
static const Sid12 kLowIntegritySid = {
    .bytes = { 1, 1, 0, 0, 0, 0, 0, 16, 0x00, 0x10, 0, 0 }
};

// Invalid SIDs (4-byte aligned)
static const Sid12 kBadRevSid = {
    .bytes = { 2, 1, 0, 0, 0, 0, 0, 5, 7, 0, 0, 0 }
};
static const Sid12 kBadCountSid = {
    .bytes = { 1, 16, 0, 0, 0, 0, 0, 5, 7, 0, 0, 0 }
};

typedef BOOL (WINAPI *fn_SetUserObjectCapability)(HANDLE, DWORD, const void *, BOOL);
typedef BOOL (WINAPI *fn_NtUserSetMenuFlagRtoL)(HMENU);

typedef BOOL (WINAPI *fn_OpenProcessToken)(HANDLE, DWORD, PHANDLE);
typedef BOOL (WINAPI *fn_DuplicateTokenEx)(HANDLE, DWORD, LPVOID, DWORD, DWORD, PHANDLE);
typedef BOOL (WINAPI *fn_CreateRestrictedToken)(
    HANDLE, DWORD, DWORD, const void *, DWORD, const void *, DWORD, const void *, PHANDLE);
typedef BOOL (WINAPI *fn_SetThreadToken)(const HANDLE *, HANDLE);
typedef BOOL (WINAPI *fn_SetTokenInformation)(HANDLE, DWORD, const void *, DWORD);
typedef BOOL (WINAPI *fn_ImpersonateAnonymousToken)(HANDLE);
typedef BOOL (WINAPI *fn_ImpersonateSelf)(DWORD);
typedef BOOL (WINAPI *fn_RevertToSelf)(void);

typedef HMENU (WINAPI *fn_CreateMenu)(void);
typedef HMENU (WINAPI *fn_CreatePopupMenu)(void);
typedef BOOL (WINAPI *fn_DestroyMenu)(HMENU);
typedef BOOL (WINAPI *fn_IsMenu)(HMENU);
typedef BOOL (WINAPI *fn_AppendMenuW)(HMENU, UINT, UINT_PTR, LPCWSTR);
typedef BOOL (WINAPI *fn_InsertMenuW)(HMENU, UINT, UINT, UINT_PTR, LPCWSTR);
typedef BOOL (WINAPI *fn_SetMenuItemInfoW)(HMENU, UINT, BOOL, const Z_MENUITEMINFOW *);
typedef BOOL (WINAPI *fn_EnableMenuItem)(HMENU, UINT, UINT);
typedef DWORD (WINAPI *fn_CheckMenuItem)(HMENU, UINT, UINT);
typedef BOOL (WINAPI *fn_DeleteMenu)(HMENU, UINT, UINT);
typedef BOOL (WINAPI *fn_RemoveMenu)(HMENU, UINT, UINT);
typedef BOOL (WINAPI *fn_SetMenuDefaultItem)(HMENU, UINT, UINT);
typedef BOOL (WINAPI *fn_SetMenuContextHelpId)(HMENU, DWORD);
typedef DWORD (WINAPI *fn_GetMenuContextHelpId)(HMENU);
typedef BOOL (WINAPI *fn_SetMenuInfo)(HMENU, const Z_MENUINFO *);
typedef int (WINAPI *fn_GetMenuItemCount)(HMENU);
typedef UINT (WINAPI *fn_GetMenuIndex)(HMENU, HMENU);
typedef BOOL (WINAPI *fn_SetMenu)(HWND, HMENU);
typedef BOOL (WINAPI *fn_GetMenuBarInfo)(HWND, LONG, LONG, Z_MENUBARINFO *);
typedef BOOL (WINAPI *fn_GetMenuItemRect)(HWND, HMENU, UINT, RECT *);
typedef int (WINAPI *fn_MenuItemFromPoint)(HWND, HMENU, POINT);
typedef BOOL (WINAPI *fn_HiliteMenuItem)(HWND, HMENU, UINT, UINT);
typedef BOOL (WINAPI *fn_SetSystemMenu)(HWND, HMENU);
typedef BOOL (WINAPI *fn_TrackPopupMenuEx)(HMENU, UINT, int, int, HWND, const void *);
typedef HWND (WINAPI *fn_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL (WINAPI *fn_DestroyWindow)(HWND);
typedef HWND (WINAPI *fn_GetDesktopWindow)(void);
typedef HMONITOR (WINAPI *fn_MonitorFromWindow)(HWND, DWORD);

typedef struct {
    fn_RevertToSelf revert;
    fn_DestroyWindow destroy_window;
    fn_DestroyMenu destroy_menu;
    HWND hwnds[4];
    size_t hwnd_count;
    HMENU menus[8];
    size_t menu_count;
    HANDLE handles[12];
    size_t handle_count;
    void *guard_region;
} CleanupCtx;

static void track_hwnd(CleanupCtx *ctx, HWND h) {
    if (h != NULL && ctx->hwnd_count < 4) {
        ctx->hwnds[ctx->hwnd_count++] = h;
    }
}

static void track_menu(CleanupCtx *ctx, HMENU h) {
    if (h != NULL && ctx->menu_count < 8) {
        ctx->menus[ctx->menu_count++] = h;
    }
}

static void track_handle(CleanupCtx *ctx, HANDLE h) {
    if (h != NULL && ctx->handle_count < 12) {
        ctx->handles[ctx->handle_count++] = h;
    }
}

static void cleanup_guest(CleanupCtx *ctx) {
    if (ctx->revert != NULL) {
        ctx->revert();
    }
    if (ctx->destroy_window != NULL) {
        for (size_t i = 0; i < ctx->hwnd_count; ++i) {
            if (ctx->hwnds[i] != NULL) {
                ctx->destroy_window(ctx->hwnds[i]);
                ctx->hwnds[i] = NULL;
            }
        }
    }
    if (ctx->destroy_menu != NULL) {
        for (size_t i = 0; i < ctx->menu_count; ++i) {
            if (ctx->menus[i] != NULL) {
                ctx->destroy_menu(ctx->menus[i]);
                ctx->menus[i] = NULL;
            }
        }
    }
    for (size_t i = 0; i < ctx->handle_count; ++i) {
        if (ctx->handles[i] != NULL) {
            CloseHandle(ctx->handles[i]);
            ctx->handles[i] = NULL;
        }
    }
    if (ctx->guard_region != NULL) {
        VirtualFree(ctx->guard_region, 0, MEM_RELEASE);
        ctx->guard_region = NULL;
    }
}

#define CHECK_CLEAN(expr) do { if (!(expr)) { \
    fprintf(stderr, "FAIL: line %d: %s (last error %lu)\n", __LINE__, #expr, GetLastError()); \
    cleanup_guest(&ctx); \
    return 1; \
} } while (0)

static HANDLE make_restricted_imp(
    CleanupCtx *ctx,
    fn_CreateRestrictedToken pCreateRestrictedToken,
    fn_DuplicateTokenEx pDuplicateTokenEx,
    HANDLE primary,
    DWORD flags,
    const void *restrict_sid
) {
    Z_SID_AND_ATTRIBUTES row = { restrict_sid, 0, 0 };
    HANDLE restricted = NULL;
    if (!pCreateRestrictedToken(primary, flags, 0, NULL, 0, NULL, 1, &row, &restricted)) {
        return NULL;
    }
    track_handle(ctx, restricted);
    HANDLE imp = NULL;
    if (!pDuplicateTokenEx(
            restricted,
            Z_TOKEN_ALL_ACCESS,
            NULL,
            Z_SECURITY_IMPERSONATION,
            Z_TOKEN_IMPERSONATION,
            &imp)) {
        return NULL;
    }
    track_handle(ctx, imp);
    return imp;
}

int main(void) {
    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    HMODULE advapi = LoadLibraryW(L"advapi32.dll");
    CHECK(win32u != NULL && user32 != NULL && advapi != NULL);

    LOAD(win32u, fn_SetUserObjectCapability, pNtCap, NtUserSetUserObjectCapability);
    LOAD(win32u, fn_NtUserSetMenuFlagRtoL, pNtRtl, NtUserSetMenuFlagRtoL);
    LOAD(user32, fn_SetUserObjectCapability, pUserCap, SetUserObjectCapability);
    fn_SetUserObjectCapability pOrdCap =
        (fn_SetUserObjectCapability)(void *)GetProcAddress(user32, (LPCSTR)(uintptr_t)2672);
    CHECK(pOrdCap != NULL);
    CHECK(pOrdCap == pUserCap);

    LOAD(advapi, fn_OpenProcessToken, pOpenProcessToken, OpenProcessToken);
    LOAD(advapi, fn_DuplicateTokenEx, pDuplicateTokenEx, DuplicateTokenEx);
    LOAD(advapi, fn_CreateRestrictedToken, pCreateRestrictedToken, CreateRestrictedToken);
    LOAD(advapi, fn_SetThreadToken, pSetThreadToken, SetThreadToken);
    LOAD(advapi, fn_SetTokenInformation, pSetTokenInformation, SetTokenInformation);
    LOAD(advapi, fn_ImpersonateAnonymousToken, pImpersonateAnonymousToken, ImpersonateAnonymousToken);
    LOAD(advapi, fn_ImpersonateSelf, pImpersonateSelf, ImpersonateSelf);
    LOAD(advapi, fn_RevertToSelf, pRevertToSelf, RevertToSelf);

    LOAD(user32, fn_CreateMenu, pCreateMenu, CreateMenu);
    LOAD(user32, fn_CreatePopupMenu, pCreatePopupMenu, CreatePopupMenu);
    LOAD(user32, fn_DestroyMenu, pDestroyMenu, DestroyMenu);
    LOAD(user32, fn_IsMenu, pIsMenu, IsMenu);
    LOAD(user32, fn_AppendMenuW, pAppendMenuW, AppendMenuW);
    LOAD(user32, fn_InsertMenuW, pInsertMenuW, InsertMenuW);
    LOAD(user32, fn_SetMenuItemInfoW, pSetMenuItemInfoW, SetMenuItemInfoW);
    LOAD(user32, fn_EnableMenuItem, pEnableMenuItem, EnableMenuItem);
    LOAD(user32, fn_CheckMenuItem, pCheckMenuItem, CheckMenuItem);
    LOAD(user32, fn_DeleteMenu, pDeleteMenu, DeleteMenu);
    LOAD(user32, fn_RemoveMenu, pRemoveMenu, RemoveMenu);
    LOAD(user32, fn_SetMenuDefaultItem, pSetMenuDefaultItem, SetMenuDefaultItem);
    LOAD(user32, fn_SetMenuContextHelpId, pSetMenuContextHelpId, SetMenuContextHelpId);
    LOAD(user32, fn_GetMenuContextHelpId, pGetMenuContextHelpId, GetMenuContextHelpId);
    LOAD(user32, fn_SetMenuInfo, pSetMenuInfo, SetMenuInfo);
    LOAD(user32, fn_GetMenuItemCount, pGetMenuItemCount, GetMenuItemCount);
    LOAD(user32, fn_GetMenuIndex, pGetMenuIndex, GetMenuIndex);
    LOAD(user32, fn_SetMenu, pSetMenu, SetMenu);
    LOAD(user32, fn_GetMenuBarInfo, pGetMenuBarInfo, GetMenuBarInfo);
    LOAD(user32, fn_GetMenuItemRect, pGetMenuItemRect, GetMenuItemRect);
    LOAD(user32, fn_MenuItemFromPoint, pMenuItemFromPoint, MenuItemFromPoint);
    LOAD(user32, fn_HiliteMenuItem, pHiliteMenuItem, HiliteMenuItem);
    LOAD(user32, fn_SetSystemMenu, pSetSystemMenu, SetSystemMenu);
    LOAD(user32, fn_TrackPopupMenuEx, pTrackPopupMenuEx, TrackPopupMenuEx);
    LOAD(user32, fn_CreateWindowExW, pCreateWindowExW, CreateWindowExW);
    LOAD(user32, fn_DestroyWindow, pDestroyWindow, DestroyWindow);
    LOAD(user32, fn_GetDesktopWindow, pGetDesktopWindow, GetDesktopWindow);
    LOAD(user32, fn_MonitorFromWindow, pMonitorFromWindow, MonitorFromWindow);

    CleanupCtx ctx;
    memset(&ctx, 0, sizeof(ctx));
    ctx.revert = pRevertToSelf;
    ctx.destroy_window = pDestroyWindow;
    ctx.destroy_menu = pDestroyMenu;

    HANDLE primary = NULL;
    CHECK_CLEAN(pOpenProcessToken(GetCurrentProcess(), Z_TOKEN_ALL_ACCESS, &primary));
    track_handle(&ctx, primary);

    HWND hwnd = pCreateWindowExW(
        0, L"Static", L"ZeroMenu384", WS_OVERLAPPEDWINDOW,
        10, 10, 320, 240, NULL, NULL, NULL, NULL);
    CHECK_CLEAN(hwnd != NULL);
    track_hwnd(&ctx, hwnd);

    HMENU menu = pCreateMenu();
    HMENU sub = pCreatePopupMenu();
    HMENU extra_sub = pCreatePopupMenu();
    CHECK_CLEAN(menu != NULL && sub != NULL && extra_sub != NULL);
    track_menu(&ctx, menu);
    track_menu(&ctx, extra_sub);

    CHECK_CLEAN(pAppendMenuW(menu, 0, 101, L"&File"));
    CHECK_CLEAN(pAppendMenuW(menu, Z_MF_POPUP, (UINT_PTR)sub, L"&Sub"));
    CHECK_CLEAN(pAppendMenuW(sub, 0, 201, L"&Inner"));
    CHECK_CLEAN(pSetMenu(hwnd, menu));

    // 1. Remove before any capability is added returns FALSE without creating an SD.
    CHECK_CLEAN(!pNtCap((HANDLE)menu, Z_MENU_ACCESS_ENABLE, kCapSid.bytes, TRUE));

    // 2. Grant only 0x0080 (EnableMenuItem) via user32 ordinal #2672 and test restricted token.
    CHECK_CLEAN(pOrdCap((HANDLE)menu, Z_MENU_ACCESS_ENABLE, kCapSid.bytes, FALSE));

    HANDLE imp = make_restricted_imp(&ctx, pCreateRestrictedToken, pDuplicateTokenEx, primary, 0, kCapSid.bytes);
    CHECK_CLEAN(imp != NULL);
    CHECK_CLEAN(pSetThreadToken(NULL, imp));

    // Positive: EnableMenuItem (0x0080) succeeds.
    CHECK_CLEAN(pEnableMenuItem(menu, 101, Z_MF_BYCOMMAND | Z_MF_GRAYED) == 0);

    // Negative: all other specific rights fail with ERROR_INVALID_MENU_HANDLE (1401).
    CHECK_CLEAN(pCheckMenuItem(menu, 101, Z_MF_BYCOMMAND | Z_MF_CHECKED) == (DWORD)-1);
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);

    CHECK_CLEAN(!pDeleteMenu(menu, 101, Z_MF_BYCOMMAND));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);
    CHECK_CLEAN(!pRemoveMenu(menu, 101, Z_MF_BYCOMMAND));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);
    CHECK_CLEAN(!pDestroyMenu(menu));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);
    CHECK_CLEAN(pIsMenu(menu));
    CHECK_CLEAN(pGetMenuItemCount(menu) == 2);

    CHECK_CLEAN(!pInsertMenuW(menu, 0, Z_MF_BYPOSITION, 102, L"Blocked"));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);

    CHECK_CLEAN(!pSetMenuDefaultItem(menu, 0, TRUE));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);

    CHECK_CLEAN(!pSetMenuContextHelpId(menu, 42));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);
    CHECK_CLEAN(pGetMenuContextHelpId(menu) == 0);

    CHECK_CLEAN(!pNtRtl(menu));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);

    CHECK_CLEAN(!pHiliteMenuItem(hwnd, menu, 101, Z_MF_BYCOMMAND | Z_MF_HILITE));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);

    CHECK_CLEAN(!pSetMenu(hwnd, menu));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);

    CHECK_CLEAN(pGetMenuIndex(menu, sub) == (UINT)-1);
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);

    RECT item_rc;
    memset(&item_rc, 0, sizeof(item_rc));
    CHECK_CLEAN(!pGetMenuItemRect(hwnd, menu, 0, &item_rc));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);

    POINT pt = { 0, 0 };
    CHECK_CLEAN(pMenuItemFromPoint(hwnd, menu, pt) == -1);
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);

    Z_MENUBARINFO mbi;
    memset(&mbi, 0, sizeof(mbi));
    mbi.cbSize = sizeof(mbi);
    CHECK_CLEAN(!pGetMenuBarInfo(hwnd, Z_OBJID_MENU, 0, &mbi));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);

    CHECK_CLEAN(!pTrackPopupMenuEx(menu, 0, 0, 0, hwnd, NULL));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);

    CHECK_CLEAN(!pSetSystemMenu(hwnd, menu));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);

    Z_MENUINFO mi;
    memset(&mi, 0, sizeof(mi));
    mi.cbSize = sizeof(mi);
    mi.fMask = Z_MIM_HELPID;
    mi.dwContextHelpID = 99;
    CHECK_CLEAN(!pSetMenuInfo(menu, &mi));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);

    mi.fMask = Z_MIM_MENUDATA;
    mi.dwMenuData = 0x3840u;
    CHECK_CLEAN(!pSetMenuInfo(menu, &mi));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);

    // 3. Grant 0x0400 (MENU_ACCESS_DATA): MIM_MENUDATA succeeds while non-data SetMenuInfo fails.
    CHECK_CLEAN(pNtCap((HANDLE)menu, Z_MENU_ACCESS_DATA, kCapSid.bytes, FALSE));
    CHECK_CLEAN(pSetMenuInfo(menu, &mi));
    mi.fMask = Z_MIM_HELPID;
    CHECK_CLEAN(!pSetMenuInfo(menu, &mi));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);

    // 4. Grant 0x0040 (MENU_ACCESS_MODIFY): SetMenuContextHelpId and plain SetMenuItemInfoW
    // succeed, while MIIM_STATE+MFS_CHECKED (0x0040|0x0100) and MIIM_SUBMENU (0x0040|0x0800) fail.
    CHECK_CLEAN(pUserCap((HANDLE)menu, Z_MENU_ACCESS_MODIFY, kCapSid.bytes, FALSE));
    CHECK_CLEAN(pSetMenuContextHelpId(menu, 77));
    CHECK_CLEAN(pGetMenuContextHelpId(menu) == 77);

    Z_MENUITEMINFOW mii;
    memset(&mii, 0, sizeof(mii));
    mii.cbSize = sizeof(mii);
    mii.fMask = Z_MIIM_ID | Z_MIIM_DATA; // needs 0x0040 | 0x0400 (both granted)
    mii.wID = 105;
    mii.dwItemData = 0xABCDu;
    CHECK_CLEAN(pSetMenuItemInfoW(menu, 0, TRUE, &mii));

    memset(&mii, 0, sizeof(mii));
    mii.cbSize = sizeof(mii);
    mii.fMask = Z_MIIM_STATE;
    mii.fState = Z_MFS_CHECKED; // needs 0x0040 | 0x0100 (0x0100 missing)
    CHECK_CLEAN(!pSetMenuItemInfoW(menu, 0, TRUE, &mii));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);

    memset(&mii, 0, sizeof(mii));
    mii.cbSize = sizeof(mii);
    mii.fMask = Z_MIIM_SUBMENU;
    mii.hSubMenu = extra_sub; // needs 0x0040 | 0x0800 (0x0800 missing)
    CHECK_CLEAN(!pSetMenuItemInfoW(menu, 0, TRUE, &mii));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);

    // 5. Query bit 0x0001 vs GetMenuBarInfo bit 0x0005 (0x0001 | 0x0004).
    CHECK_CLEAN(pNtCap((HANDLE)menu, Z_MENU_ACCESS_QUERY, kCapSid.bytes, FALSE));
    CHECK_CLEAN(pGetMenuIndex(menu, sub) == 1);
    CHECK_CLEAN(pGetMenuItemRect(hwnd, menu, 0, &item_rc));
    pt.x = item_rc.left + 1;
    pt.y = item_rc.top + 1;
    CHECK_CLEAN(pMenuItemFromPoint(hwnd, menu, pt) == 0);
    CHECK_CLEAN(!pGetMenuBarInfo(hwnd, Z_OBJID_MENU, 0, &mbi));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);

    CHECK_CLEAN(pNtCap((HANDLE)menu, Z_MENU_ACCESS_BAR_EXTRA, kCapSid.bytes, FALSE));
    CHECK_CLEAN(pGetMenuBarInfo(hwnd, Z_OBJID_MENU, 0, &mbi));
    CHECK_CLEAN(mbi.hMenu == menu);

    // 6. Duplicate add (no dedup) & cross-entry-point removal via win32u!NtUserSetUserObjectCapability.
    CHECK_CLEAN(pNtCap((HANDLE)menu, Z_MENU_ACCESS_ENABLE, kCapSid.bytes, FALSE));
    CHECK_CLEAN(pNtCap((HANDLE)menu, Z_MENU_ACCESS_ENABLE, kCapSid.bytes, TRUE));
    // One copy of 0x0080 remains -> EnableMenuItem still succeeds.
    CHECK_CLEAN(pEnableMenuItem(menu, 105, Z_MF_BYCOMMAND) == Z_MF_GRAYED);
    // Second remove deletes the last copy -> third remove returns FALSE and EnableMenuItem fails.
    CHECK_CLEAN(pUserCap((HANDLE)menu, Z_MENU_ACCESS_ENABLE, kCapSid.bytes, TRUE));
    CHECK_CLEAN(!pNtCap((HANDLE)menu, Z_MENU_ACCESS_ENABLE, kCapSid.bytes, TRUE));
    CHECK_CLEAN(pEnableMenuItem(menu, 105, Z_MF_BYCOMMAND | Z_MF_GRAYED) == (BOOL)-1);
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);

    // 7. Raw GENERIC_READ (0x80000000) maps at evaluation time, removes only by raw mask.
    CHECK_CLEAN(pNtCap((HANDLE)menu, Z_MENU_ACCESS_QUERY, kCapSid.bytes, TRUE));
    CHECK_CLEAN(pNtCap((HANDLE)menu, Z_MENU_ACCESS_BAR_EXTRA, kCapSid.bytes, TRUE));
    CHECK_CLEAN(pGetMenuIndex(menu, sub) == (UINT)-1);
    CHECK_CLEAN(pNtCap((HANDLE)menu, GENERIC_READ, kCapSid.bytes, FALSE));
    CHECK_CLEAN(pGetMenuIndex(menu, sub) == 1);
    CHECK_CLEAN(pGetMenuBarInfo(hwnd, Z_OBJID_MENU, 0, &mbi));
    CHECK_CLEAN(!pNtCap((HANDLE)menu, Z_MENU_GENERIC_READ_MAPPED, kCapSid.bytes, TRUE));
    CHECK_CLEAN(pNtCap((HANDLE)menu, GENERIC_READ, kCapSid.bytes, TRUE));
    CHECK_CLEAN(pGetMenuIndex(menu, sub) == (UINT)-1);
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);

    CHECK_CLEAN(pRevertToSelf());

    // 8. ImpersonateAnonymousToken (S-1-5-7): positive/negative and removal.
    CHECK_CLEAN(pNtCap((HANDLE)menu, Z_MENU_ACCESS_ENABLE, kAnonSid.bytes, FALSE));
    CHECK_CLEAN(pImpersonateAnonymousToken(GetCurrentThread()));
    CHECK_CLEAN(pEnableMenuItem(menu, 105, Z_MF_BYCOMMAND | Z_MF_GRAYED) == 0);
    CHECK_CLEAN(pCheckMenuItem(menu, 105, Z_MF_BYCOMMAND | Z_MF_CHECKED) == (DWORD)-1);
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);
    CHECK_CLEAN(!pDeleteMenu(menu, 105, Z_MF_BYCOMMAND));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);
    CHECK_CLEAN(pRevertToSelf());
    CHECK_CLEAN(pNtCap((HANDLE)menu, Z_MENU_ACCESS_ENABLE, kAnonSid.bytes, TRUE));
    CHECK_CLEAN(!pNtCap((HANDLE)menu, Z_MENU_ACCESS_ENABLE, kAnonSid.bytes, TRUE));
    CHECK_CLEAN(pImpersonateAnonymousToken(GetCurrentThread()));
    CHECK_CLEAN(pEnableMenuItem(menu, 105, Z_MF_BYCOMMAND) == (BOOL)-1);
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);
    CHECK_CLEAN(pRevertToSelf());

    // 9. WRITE_RESTRICTED token: reads pass without capSid, writes denied until capSid granted.
    HANDLE wr_imp = make_restricted_imp(
        &ctx, pCreateRestrictedToken, pDuplicateTokenEx, primary, Z_WRITE_RESTRICTED, kCapSid.bytes);
    CHECK_CLEAN(wr_imp != NULL);
    CHECK_CLEAN(pSetThreadToken(NULL, wr_imp));
    CHECK_CLEAN(pGetMenuIndex(menu, sub) == 1);
    CHECK_CLEAN(pGetMenuBarInfo(hwnd, Z_OBJID_MENU, 0, &mbi));
    CHECK_CLEAN(pEnableMenuItem(menu, 105, Z_MF_BYCOMMAND) == (BOOL)-1);
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);
    CHECK_CLEAN(pNtCap((HANDLE)menu, Z_MENU_ACCESS_ENABLE, kCapSid.bytes, FALSE));
    CHECK_CLEAN(pEnableMenuItem(menu, 105, Z_MF_BYCOMMAND) == Z_MF_GRAYED);
    CHECK_CLEAN(pRevertToSelf());

    // 10. Lowered integrity token (Low 0x1000 < Medium 0x2000): denied by SACL 0x7.
    HANDLE low_imp = NULL;
    CHECK_CLEAN(pDuplicateTokenEx(
        primary, Z_TOKEN_ALL_ACCESS, NULL, Z_SECURITY_IMPERSONATION, Z_TOKEN_IMPERSONATION, &low_imp));
    track_handle(&ctx, low_imp);
    Z_SID_AND_ATTRIBUTES tml = { kLowIntegritySid.bytes, Z_SE_GROUP_INTEGRITY, 0 };
    CHECK_CLEAN(pSetTokenInformation(low_imp, Z_TOKEN_INTEGRITY_LEVEL, &tml, sizeof(tml)));
    CHECK_CLEAN(pSetThreadToken(NULL, low_imp));
    CHECK_CLEAN(pGetMenuIndex(menu, sub) == (UINT)-1);
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);
    CHECK_CLEAN(pEnableMenuItem(menu, 105, Z_MF_BYCOMMAND | Z_MF_GRAYED) == (BOOL)-1);
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);
    CHECK_CLEAN(pRevertToSelf());

    // 11. SecurityAnonymous impersonation level fails access checks.
    CHECK_CLEAN(pImpersonateSelf(Z_SECURITY_ANONYMOUS));
    CHECK_CLEAN(pEnableMenuItem(menu, 105, Z_MF_BYCOMMAND | Z_MF_GRAYED) == (BOOL)-1);
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_MENU_HANDLE);
    CHECK_CLEAN(pRevertToSelf());

    // 12. UserCaptureSid validation preserves LastError (NULL, unaligned, bad SID, guard pages).
    const DWORD kSentinel = 0x6789u;
    SetLastError(kSentinel);
    CHECK_CLEAN(!pNtCap((HANDLE)menu, Z_MENU_ACCESS_ENABLE, NULL, FALSE));
    CHECK_CLEAN(GetLastError() == kSentinel);

    DWORD unaligned_storage[10];
    BYTE *unaligned_base = (BYTE *)unaligned_storage;
    for (size_t off = 1; off <= 3; ++off) {
        memcpy(unaligned_base + off, kCapSid.bytes, sizeof(kCapSid.bytes));
        SetLastError(kSentinel);
        CHECK_CLEAN(!pNtCap((HANDLE)menu, Z_MENU_ACCESS_ENABLE, unaligned_base + off, FALSE));
        CHECK_CLEAN(GetLastError() == kSentinel);
    }

    SetLastError(kSentinel);
    CHECK_CLEAN(!pNtCap((HANDLE)menu, Z_MENU_ACCESS_ENABLE, kBadRevSid.bytes, FALSE));
    CHECK_CLEAN(GetLastError() == kSentinel);

    SetLastError(kSentinel);
    CHECK_CLEAN(!pNtCap((HANDLE)menu, Z_MENU_ACCESS_ENABLE, kBadCountSid.bytes, FALSE));
    CHECK_CLEAN(GetLastError() == kSentinel);

    ctx.guard_region = VirtualAlloc(NULL, Z_PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK_CLEAN(ctx.guard_region != NULL);
    BYTE *guard = (BYTE *)ctx.guard_region + Z_PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK_CLEAN(VirtualProtect(guard, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    SetLastError(kSentinel);
    CHECK_CLEAN(!pNtCap((HANDLE)menu, Z_MENU_ACCESS_ENABLE, guard, FALSE));
    CHECK_CLEAN(GetLastError() == kSentinel);

    BYTE *straddle = guard - 8u;
    memcpy(straddle, kCapSid.bytes, 8u);
    SetLastError(kSentinel);
    CHECK_CLEAN(!pNtCap((HANDLE)menu, Z_MENU_ACCESS_ENABLE, straddle, FALSE));
    CHECK_CLEAN(GetLastError() == kSentinel);

    BYTE *flush = guard - sizeof(kCapSid.bytes);
    memcpy(flush, kCapSid.bytes, sizeof(kCapSid.bytes));
    CHECK_CLEAN(pNtCap((HANDLE)menu, Z_MENU_ACCESS_ENABLE, flush, FALSE));
    CHECK_CLEAN(pNtCap((HANDLE)menu, Z_MENU_ACCESS_ENABLE, flush, TRUE));

    // 13. Handle classification: invalid/kernel -> 6, desktop/monitor -> 5, owned HWND -> TRUE.
    CHECK_CLEAN(!pNtCap(NULL, Z_MENU_ACCESS_ENABLE, kCapSid.bytes, FALSE));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_HANDLE);

    CHECK_CLEAN(!pNtCap((HANDLE)(uintptr_t)0xDEADu, Z_MENU_ACCESS_ENABLE, kCapSid.bytes, FALSE));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_HANDLE);

    HANDLE ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK_CLEAN(ev != NULL);
    track_handle(&ctx, ev);
    CHECK_CLEAN(!pNtCap(ev, Z_MENU_ACCESS_ENABLE, kCapSid.bytes, FALSE));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_HANDLE);

    HWND desktop = pGetDesktopWindow();
    CHECK_CLEAN(desktop != NULL);
    CHECK_CLEAN(!pNtCap((HANDLE)desktop, Z_MENU_ACCESS_ENABLE, kCapSid.bytes, FALSE));
    CHECK_CLEAN(GetLastError() == Z_ERROR_ACCESS_DENIED);

    HMONITOR mon = pMonitorFromWindow(hwnd, 1u);
    CHECK_CLEAN(mon != NULL);
    CHECK_CLEAN(!pNtCap((HANDLE)mon, Z_MENU_ACCESS_ENABLE, kCapSid.bytes, FALSE));
    CHECK_CLEAN(GetLastError() == Z_ERROR_ACCESS_DENIED);

    CHECK_CLEAN(pNtCap((HANDLE)hwnd, Z_MENU_ACCESS_ENABLE, kCapSid.bytes, FALSE));

    // 14. Bounded per-menu ACE storage rejects unbounded growth with ERROR_NOT_ENOUGH_MEMORY.
    HMENU bounded = pCreateMenu();
    CHECK_CLEAN(bounded != NULL);
    track_menu(&ctx, bounded);
    int hit_limit = 0;
    for (int i = 0; i < 600; ++i) {
        if (!pNtCap((HANDLE)bounded, Z_MENU_ACCESS_ENABLE, kCapSid.bytes, FALSE)) {
            CHECK_CLEAN(GetLastError() == Z_ERROR_NOT_ENOUGH_MEMORY);
            hit_limit = 1;
            break;
        }
    }
    CHECK_CLEAN(hit_limit);
    CHECK_CLEAN(pNtCap((HANDLE)bounded, Z_MENU_ACCESS_ENABLE, kCapSid.bytes, TRUE));
    CHECK_CLEAN(pNtCap((HANDLE)bounded, Z_MENU_ACCESS_ENABLE, kCapSid.bytes, FALSE));

    // 15. Recursive teardown drops both parent and submenu capability state.
    CHECK_CLEAN(pNtCap((HANDLE)sub, Z_MENU_ACCESS_ENABLE, kCapSid.bytes, FALSE));
    CHECK_CLEAN(pSetMenu(hwnd, NULL));
    CHECK_CLEAN(pDestroyMenu(menu));
    ctx.menus[0] = NULL;
    CHECK_CLEAN(!pIsMenu(menu));
    CHECK_CLEAN(!pIsMenu(sub));
    CHECK_CLEAN(!pNtCap((HANDLE)menu, Z_MENU_ACCESS_ENABLE, kCapSid.bytes, FALSE));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_HANDLE);
    CHECK_CLEAN(!pNtCap((HANDLE)sub, Z_MENU_ACCESS_ENABLE, kCapSid.bytes, FALSE));
    CHECK_CLEAN(GetLastError() == Z_ERROR_INVALID_HANDLE);

    cleanup_guest(&ctx);
    puts("PASS zero_menu384");
    return 0;
}
