/* Same disposable System32 provider as imm_keys, never registered on the host. */
#undef _WIN32_WINNT
#include "check.h"
#include <imm.h>
#include <ime.h>
#include <stddef.h>
#define USE(module, name)                                                         \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(module, #name); \
    CHECK(p##name)
static const WCHAR key[] = L"SYSTEM\\CurrentControlSet\\Control\\Keyboard Layouts\\e7a00411";
static const WCHAR file[] = L"imefixture.dll";
_Static_assert(sizeof(IMESTRUCT) == 56 && offsetof(IMESTRUCT, wParam) == 8 &&
                   offsetof(IMESTRUCT, lParam1) == 32,
               "Win64 IMESTRUCT");
static HGLOBAL block(const void *src, SIZE_T n) {
    HGLOBAL h = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, n);
    if (!h)
        return NULL;
    void *p = GlobalLock(h);
    if (!p) {
        GlobalFree(h);
        return NULL;
    }
    memcpy(p, src, n);
    GlobalUnlock(h);
    return h;
}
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
    USE(i, ImmGetCompositionFontW);
    USE(i, ImmGetCompositionWindow);
    USE(i, ImmEscapeW);
    USE(i, ImmGetConversionStatus);
    USE(i, ImmSetConversionStatus);
    USE(u, GetKeyboardLayout);
    USE(u, LoadKeyboardLayoutW);
    USE(u, ActivateKeyboardLayout);
    USE(u, UnloadKeyboardLayout);
    USE(u, CreateWindowExW);
    USE(u, DestroyWindow);
    USE(u, SendIMEMessageExA);
    USE(u, SendIMEMessageExW);
    BOOL(WINAPI * enable)(HWND, BOOL) = (void *)GetProcAddress(u, "WINNLSEnableIME");
    CHECK(enable);
    HKEY k = NULL;
    DWORD disposition = 0;
    CHECK(!pRegCreateKeyExW(HKEY_LOCAL_MACHINE, key, 0, NULL, 0, KEY_READ | KEY_SET_VALUE, NULL, &k,
                            &disposition));
    CHECK(disposition == REG_CREATED_NEW_KEY);
    CHECK(!pRegSetValueExW(k, L"Ime File", 0, REG_SZ, (const BYTE *)file, sizeof file));
    HWND h = pCreateWindowExW(0, L"STATIC", L"IME", WS_POPUP, 0, 0, 32, 32, NULL, NULL,
                              GetModuleHandleW(NULL), NULL);
    CHECK(h);
    HGLOBAL mem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, sizeof(IMESTRUCT));
    CHECK(mem);
    IMESTRUCT *request = (IMESTRUCT *)GlobalLock(mem);
    CHECK(request);
    request->fnc = IME_GETOPEN;
    CHECK(!pSendIMEMessageExW(h, (LPARAM)mem) && request->wParam == IME_RS_NOIME);
    HKL def = pGetKeyboardLayout(0);
    HKL layout = pLoadKeyboardLayoutW(L"E7A00411", KLF_ACTIVATE);
    CHECK(layout && layout != def && pGetKeyboardLayout(0) == layout);
    HIMC c = pImmGetContext(h);
    CHECK(c && enable(h, FALSE));
    request->fnc = IME_SETOPEN;
    request->wParam = 1;
    CHECK(!pSendIMEMessageExA(h, (LPARAM)mem) && pImmGetOpenStatus(c));
    CHECK(pImmEscapeW(layout, c, 0x0802, NULL) == 6);
    request->fnc = IME_GETOPEN;
    CHECK(pSendIMEMessageExW(h, (LPARAM)mem) == 1);
    CHECK(pImmSetConversionStatus(c, 0, 2));
    request->fnc = IME_SETCONVERSIONMODE;
    request->wParam = IME_MODE_HIRAGANA | IME_MODE_ROMAN | IME_MODE_DBCSCHAR;
    CHECK(pSendIMEMessageExW(h, (LPARAM)mem) == 0x149);
    DWORD conv = 0, sent = 0;
    CHECK(pImmGetConversionStatus(c, &conv, &sent) && conv == 0x19 && sent == 2);
    CHECK(pImmEscapeW(layout, c, 0x0802, NULL) == 2);
    request->fnc = IME_GETCONVERSIONMODE;
    CHECK(pSendIMEMessageExA(h, (LPARAM)mem) == 0x134);
    request->fnc = IME_SETCONVERSIONMODE;
    request->wParam = IME_MODE_ROMAN | IME_MODE_NOROMAN;
    CHECK(!pSendIMEMessageExW(h, (LPARAM)mem) && request->wParam == IME_RS_INVALID);
    request->fnc = IME_SETCONVERSIONWINDOW;
    request->wParam = MCW_WINDOW | MCW_RECT;
    request->lParam1 = MAKELPARAM(-2, 5);
    request->lParam2 = MAKELPARAM(-4, -1);
    request->lParam3 = MAKELPARAM(23, 30);
    CHECK(pSendIMEMessageExW(h, (LPARAM)mem));
    COMPOSITIONFORM form;
    CHECK(pImmGetCompositionWindow(c, &form) && form.dwStyle == CFS_RECT && form.ptCurrentPos.x == -2);
    CHECK(form.rcArea.left == -4 && form.rcArea.bottom == 30 && pImmEscapeW(layout, c, 0x0802, NULL) == 12);
    LOGFONTA font = {0};
    font.lfHeight = -19;
    strcpy(font.lfFaceName, "Courier");
    HGLOBAL hf = block(&font, sizeof font);
    CHECK(hf);
    request->fnc = IME_SETCONVERSIONFONTEX;
    request->wParam = 0;
    request->lParam1 = (LPARAM)hf;
    CHECK(!pSendIMEMessageExA(h, (LPARAM)mem) && !request->wParam);
    LOGFONTW wide;
    CHECK(pImmGetCompositionFontW(c, &wide) && wide.lfHeight == -19 && !wcscmp(wide.lfFaceName, L"Courier"));
    CHECK(!GlobalFree(hf));
    HGLOBAL word = block("\xe8\xaa\x9e", 4), read = block("read", 5);
    CHECK(word && read);
    request->fnc = IME_ENTERWORDREGISTERMODE;
    request->lParam1 = (LPARAM)word;
    request->lParam2 = (LPARAM)read;
    request->lParam3 = 0;
    CHECK(pSendIMEMessageExA(h, (LPARAM)mem));
    CHECK(!GlobalFree(word) && !GlobalFree(read));
    request->fnc = 0x7777;
    CHECK(!pSendIMEMessageExW(h, (LPARAM)mem) && request->wParam == IME_RS_INVALID);
    CHECK((GlobalFlags(mem) & GMEM_LOCKCOUNT) == 1);
    GlobalUnlock(mem);
    CHECK(!GlobalFree(mem));
    CHECK(pImmReleaseContext(h, c));
    CHECK(pActivateKeyboardLayout(def, 0) == layout && pUnloadKeyboardLayout(layout));
    CHECK(pDestroyWindow(h));
    CHECK(!pRegCloseKey(k) && !pRegDeleteKeyW(HKEY_LOCAL_MACHINE, key));
    puts("IME_LEGACY_OK");
    return 0;
}
