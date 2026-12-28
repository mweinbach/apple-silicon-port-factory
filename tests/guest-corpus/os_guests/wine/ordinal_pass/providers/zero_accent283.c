#include "check.h"

typedef struct { DWORD selector; void *data; UINT size; } Attribute;
typedef BOOL (WINAPI *AttributeFn)(HWND, Attribute *);
typedef HRESULT (WINAPI *ClipFn)(HWND, const RECT *);

static LRESULT CALLBACK proc(HWND w, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_ERASEBKGND) return 1;
    return DefWindowProcW(w, msg, wp, lp);
}

int main(void) {
    HMODULE dwm = LoadLibraryW(L"dwmapi.dll"), wu = LoadLibraryW(L"win32u.dll");
    CHECK(is_port_builtin(dwm) && is_port_builtin(wu));
    ClipFn clip = (ClipFn)(void *)GetProcAddress(dwm, MAKEINTRESOURCEA(159));
    AttributeFn set = (AttributeFn)(void *)GetProcAddress(GetModuleHandleW(L"user32.dll"), "SetWindowCompositionAttribute");
    AttributeFn get = (AttributeFn)(void *)GetProcAddress(wu, "NtUserGetWindowCompositionAttribute");
    CHECK(clip && set && get && !GetProcAddress(dwm, "DwmpUpdateAccentBlurRect"));
    WNDCLASSW wc = {0};
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"Accent283";
    wc.lpfnWndProc = proc;
    CHECK(RegisterClassW(&wc));
    HWND w = CreateWindowExW(0, wc.lpszClassName, L"", WS_POPUP | WS_VISIBLE,
        0, 0, 24, 24, NULL, NULL, wc.hInstance, NULL);
    CHECK(w);
    CHECK(clip(w, NULL) == E_INVALIDARG);
    BYTE *pages = VirtualAlloc(NULL, 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    DWORD old;
    CHECK(pages && VirtualProtect(pages + 0x4000, 0x4000, PAGE_NOACCESS, &old));
    CHECK(clip(w, (RECT *)(void *)(pages + 0x3ff8)) == E_INVALIDARG);

    DWORD policy[] = {1, 0x200, 0xff336699, 0};
    Attribute a = {19, policy, sizeof(policy)};
    CHECK(set(w, &a));
    a.data = pages + 1;
    CHECK(get(w, &a) && !memcmp(a.data, policy, sizeof(policy)));
    RECT r = {4, 4, 12, 12};
    memcpy(pages + 1, &r, sizeof(r));
    CHECK(clip(w, (RECT *)(void *)(pages + 1)) == S_OK);

    BITMAPINFO info = {0};
    info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    info.bmiHeader.biWidth = 24;
    info.bmiHeader.biHeight = -24;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    HDC dc = CreateCompatibleDC(NULL);
    void *bits = NULL;
    HBITMAP dib = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &bits, NULL, 0);
    CHECK(dc && dib && bits);
    HGDIOBJ prev = SelectObject(dc, dib);
    const COLORREF tint = RGB(0x99, 0x66, 0x33);
    memset(bits, 0, 24 * 24 * 4);
    CHECK(PrintWindow(w, dc, PW_CLIENTONLY));
    CHECK(GetPixel(dc, 4, 4) == tint && GetPixel(dc, 12, 4) == 0);
    r.left = 17;
    CHECK(clip(w, &r) == S_OK);
    memset(bits, 0, 24 * 24 * 4);
    CHECK(PrintWindow(w, dc, PW_CLIENTONLY));
    CHECK(GetPixel(dc, 12, 4) == tint);
    memset(policy, 0, sizeof(policy));
    a.data = policy;
    CHECK(set(w, &a));
    memset(bits, 0, 24 * 24 * 4);
    CHECK(PrintWindow(w, dc, PW_CLIENTONLY));
    CHECK(GetPixel(dc, 4, 4) == 0);
    CHECK(SelectObject(dc, prev) && DeleteObject(dib) && DeleteDC(dc));
    CHECK(DestroyWindow(w) && UnregisterClassW(wc.lpszClassName, wc.hInstance));
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));
    puts("PASS zero_accent283");
    return 0;
}
