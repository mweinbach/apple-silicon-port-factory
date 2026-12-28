#include <stddef.h>
/* Uses the same private guest System32 imefixture.dll as imm_provider.c. */
#undef _WIN32_WINNT
#include "check.h"
#include <imm.h>
#define USE(module, name)                                                         \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(module, #name); \
    CHECK(p##name)
static const WCHAR key[] = L"SYSTEM\\CurrentControlSet\\Control\\Keyboard Layouts\\e7a00409";
static const WCHAR file[] = L"imefixture.dll";
_Static_assert(sizeof(IMEMENUITEMINFOA) == 128, "IME ANSI item");
_Static_assert(sizeof(IMEMENUITEMINFOW) == 208, "IME Unicode item");
_Static_assert(offsetof(IMEMENUITEMINFOW, hbmpItem) == 200, "IME bitmap");
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE r = LoadLibraryW(L"advapi32.dll"), i = LoadLibraryW(L"imm32.dll"),
            u = LoadLibraryW(L"user32.dll");
    CHECK(r && i && u);
    USE(r, RegCreateKeyExW);
    USE(r, RegSetValueExW);
    USE(r, RegCloseKey);
    USE(r, RegDeleteKeyW);
    USE(i, ImmGetContext);
    USE(i, ImmReleaseContext);
    USE(i, ImmGetVirtualKey);
    USE(i, ImmGetImeMenuItemsA);
    USE(i, ImmGetImeMenuItemsW);
    USE(i, ImmEscapeA);
    USE(i, ImmNotifyIME);
    USE(i, ImmSetCompositionStringA);
    USE(u, GetKeyboardLayout);
    USE(u, GetKeyboardLayoutList);
    USE(u, GetKeyboardLayoutNameW);
    USE(u, ActivateKeyboardLayout);
    USE(u, UnloadKeyboardLayout);
    USE(u, PeekMessageW);
    USE(u, CreateWindowExW);
    USE(u, DestroyWindow);
    USE(u, TranslateMessage);
    HKL(WINAPI * load_ex)(HKL, LPCWSTR, UINT) = (void *)GetProcAddress(u, "LoadKeyboardLayoutEx");
    BOOL(WINAPI * activate)(HKL) = (void *)GetProcAddress(i, "ImmActivateLayout");
    BOOL(WINAPI * active)(HWND, HIMC, BOOL) = (void *)GetProcAddress(i, "ImmSetActiveContext");
    BOOL(WINAPI * process)(HWND, HKL, UINT, LPARAM, DWORD) = (void *)GetProcAddress(i, "ImmProcessKey");
    BOOL(WINAPI * translate)(HWND, UINT, WPARAM, LPARAM) = (void *)GetProcAddress(i, "ImmTranslateMessage");
    BYTE *(WINAPI * lock)(HIMC) = (void *)GetProcAddress(i, "ImmLockIMC");
    BOOL(WINAPI * unlock)(HIMC) = (void *)GetProcAddress(i, "ImmUnlockIMC");
    DWORD(WINAPI * size)(HANDLE) = (void *)GetProcAddress(i, "ImmGetIMCCSize");
    CHECK(load_ex && activate && active && process && translate && lock && unlock && size);
    HKEY k = NULL;
    DWORD disposition = 0;
    CHECK(!pRegCreateKeyExW(HKEY_LOCAL_MACHINE, key, 0, NULL, 0, KEY_READ | KEY_SET_VALUE, NULL, &k,
                            &disposition));
    CHECK(disposition == REG_CREATED_NEW_KEY);
    CHECK(!pRegSetValueExW(k, L"Ime File", 0, REG_SZ, (const BYTE *)file, sizeof file));
    HWND hwnd = pCreateWindowExW(0, L"STATIC", L"IME", WS_POPUP, 1, 1, 120, 30, NULL, NULL,
                                 GetModuleHandleW(NULL), NULL);
    CHECK(hwnd);
    HKL def = pGetKeyboardLayout(0);
    HKL layout = load_ex(def, L"E7A00409", 0);
    CHECK(layout && layout != def && pGetKeyboardLayout(0) == def);
    CHECK(pGetKeyboardLayoutList(0, NULL) == 2);
    HIMC himc = pImmGetContext(hwnd);
    CHECK(himc);
    BYTE *context = lock(himc);
    CHECK(context && !activate(layout)); /* no layout change while locked */
    HANDLE first = NULL, private_data = NULL;
    memcpy(&first, context + 312, 8);
    CHECK(first && unlock(himc));
    CHECK(activate(layout) && pGetKeyboardLayout(0) == layout);
    CHECK(!pUnloadKeyboardLayout(layout));
    WCHAR name[9];
    CHECK(pGetKeyboardLayoutNameW(name) && !wcscmp(name, L"E7A00409"));
    context = lock(himc);
    CHECK(context);
    memcpy(&private_data, context + 312, 8);
    CHECK(private_data && private_data != first && size(private_data) >= 32 && unlock(himc));
    CHECK(active(hwnd, himc, TRUE) && pImmEscapeA(layout, himc, 0x801, NULL));
    CHECK(pImmNotifyIME(himc, 0x15, 4, 0));
    CHECK(pImmSetCompositionStringA(himc, 9, "\xe8\xaa\x9e", 3, NULL, 0));
    CHECK(!process(hwnd, layout, 'A', 0x1e0001, 0));
    CHECK(process(hwnd, layout, 'X', 0x2d0001, 0) && pImmGetVirtualKey(hwnd) == 'X');
    MSG m = {0};
    m.hwnd = hwnd;
    m.message = WM_KEYDOWN;
    m.wParam = VK_PROCESSKEY;
    m.lParam = 0x2d0001;
    CHECK(pTranslateMessage(&m));
    CHECK(!translate(hwnd, WM_KEYDOWN, VK_PROCESSKEY, 0x2d0001));
    CHECK(pImmGetVirtualKey(hwnd) == VK_PROCESSKEY);
    CHECK(pPeekMessageW(&m, hwnd, WM_IME_CHAR, WM_IME_CHAR, PM_REMOVE) && m.wParam == 0x8a9e &&
          m.lParam == 1);
    CHECK(pImmGetImeMenuItemsW(himc, 0, 1, NULL, NULL, 0) == 1);
    BYTE out[sizeof(IMEMENUITEMINFOA) + 2];
    memset(out, 0xcc, sizeof out);
    CHECK(!pImmGetImeMenuItemsA(himc, 0, 1, NULL, (IMEMENUITEMINFOA *)(out + 1), sizeof out - 3));
    CHECK(out[1] == 0xcc);
    CHECK(pImmGetImeMenuItemsA(himc, 0, 1, NULL, (IMEMENUITEMINFOA *)(out + 1), sizeof out - 2) == 1);
    IMEMENUITEMINFOA item;
    memcpy(&item, out + 1, sizeof item);
    CHECK(out[0] == 0xcc && out[sizeof out - 1] == 0xcc && item.cbSize == sizeof item);
    CHECK(item.wID == 99 && item.dwItemData == 0x12345678 && !strcmp(item.szString, "\xe8\xaa\x9e"));
    CHECK(active(hwnd, himc, FALSE));
    CHECK(pActivateKeyboardLayout(def, 0) == layout && pGetKeyboardLayout(0) == def);
    context = lock(himc);
    CHECK(context);
    HANDLE restored = NULL;
    memcpy(&restored, context + 312, 8);
    CHECK(restored == first && unlock(himc));
    CHECK(pUnloadKeyboardLayout(layout) && !size(private_data) && pGetKeyboardLayoutList(0, NULL) == 1);
    CHECK(pImmReleaseContext(hwnd, himc) && pDestroyWindow(hwnd));
    CHECK(!pRegCloseKey(k) && !pRegDeleteKeyW(HKEY_LOCAL_MACHINE, key));
    puts("IME_KEYS_OK");
    return 0;
}
