/* Privately staged with the same System32 imefixture.dll as imm_keys. */
#undef _WIN32_WINNT
#include "check.h"
#include <imm.h>
#define USE(module, name)                                                         \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(module, #name); \
    CHECK(p##name)
static const WCHAR key[] = L"SYSTEM\\CurrentControlSet\\Control\\Keyboard Layouts\\e7a00411";
static const WCHAR file[] = L"imefixture.dll";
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
    USE(i, ImmGetOpenStatus);
    USE(i, ImmSimulateHotKey);
    USE(i, ImmEscapeW);
    USE(i, ImmSetOpenStatus);
    USE(i, ImmGetVirtualKey);
    USE(u, GetKeyboardLayout);
    USE(u, LoadKeyboardLayoutW);
    USE(u, ActivateKeyboardLayout);
    USE(u, UnloadKeyboardLayout);
    USE(u, CreateWindowExW);
    USE(u, DestroyWindow);
    BOOL(WINAPI * active)(HWND, HIMC, BOOL) = (void *)GetProcAddress(i, "ImmSetActiveContext");
    BOOL(WINAPI * process)(HWND, HKL, UINT, LPARAM, DWORD) = (void *)GetProcAddress(i, "ImmProcessKey");
    BOOL(WINAPI * status)(HWND) = (void *)GetProcAddress(u, "WINNLSGetEnableStatus");
    BOOL(WINAPI * enable)(HWND, BOOL) = (void *)GetProcAddress(u, "WINNLSEnableIME");
    BOOL(WINAPI * translate)(HWND, UINT, WPARAM, LPARAM) = (void *)GetProcAddress(i, "ImmTranslateMessage");
    CHECK(active && process && status && enable && translate);
    HKEY k = NULL;
    DWORD disposition = 0;
    CHECK(!pRegCreateKeyExW(HKEY_LOCAL_MACHINE, key, 0, NULL, 0, KEY_READ | KEY_SET_VALUE, NULL, &k,
                            &disposition));
    CHECK(disposition == REG_CREATED_NEW_KEY);
    CHECK(!pRegSetValueExW(k, L"Ime File", 0, REG_SZ, (const BYTE *)file, sizeof file));
    HWND h = pCreateWindowExW(0, L"STATIC", L"IME", WS_POPUP, 0, 0, 32, 32, NULL, NULL,
                              GetModuleHandleW(NULL), NULL);
    CHECK(h);
    HKL def = pGetKeyboardLayout(0);
    CHECK(!pImmSimulateHotKey(h, 0x30));
    HKL layout = pLoadKeyboardLayoutW(L"E7A00411", KLF_ACTIVATE);
    CHECK(layout && layout != def && pGetKeyboardLayout(0) == layout);
    HIMC c = pImmGetContext(h);
    CHECK(c && active(h, c, TRUE) && pImmEscapeW(layout, c, 0x801, NULL));
    CHECK(pImmSetOpenStatus(c, FALSE) && !pImmGetOpenStatus(c));
    CHECK(!pImmSimulateHotKey(h, 0x52) && !pImmGetOpenStatus(c));
    CHECK(pImmSimulateHotKey(h, 0x30) && pImmGetOpenStatus(c));
    CHECK(pImmSimulateHotKey(h, 0x30) && !pImmGetOpenStatus(c));
    CHECK(status(h) && enable(h, FALSE) && !status(h) && !enable(h, FALSE));
    CHECK(!pImmEscapeW(layout, c, 0x801, NULL) && !process(h, layout, 'X', 0x2d0001, 0));
    CHECK(pImmSetOpenStatus(c, TRUE) && pImmGetOpenStatus(c));
    CHECK(!enable(h, TRUE) && status(h) && pImmEscapeW(layout, c, 0x801, NULL));
    CHECK(process(h, layout, 'X', 0x2d0001, 0) && pImmGetVirtualKey(h) == 'X');
    CHECK(enable(h, FALSE) && !enable(h, TRUE));
    CHECK(pImmGetVirtualKey(h) == VK_PROCESSKEY && !translate(h, WM_KEYDOWN, VK_PROCESSKEY, 0x2d0001));
    CHECK(active(h, c, FALSE) && pImmReleaseContext(h, c));
    CHECK(pActivateKeyboardLayout(def, 0) == layout && pUnloadKeyboardLayout(layout));
    CHECK(pDestroyWindow(h) && !status(h));
    CHECK(!pRegCloseKey(k) && !pRegDeleteKeyW(HKEY_LOCAL_MACHINE, key));
    puts("IME_HOTKEYS_OK");
    return 0;
}
