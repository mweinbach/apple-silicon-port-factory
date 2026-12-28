// Ordinal-only shared visuals and DComp commits, entirely on guest GDI surfaces.
#undef _WIN32_WINNT
#include "check.h"
#include <dwmapi.h>

typedef void *Object;
typedef HRESULT (WINAPI *CreateDevice)(Object, const GUID *, Object *);
typedef HRESULT (WINAPI *CreateTarget)(Object, HWND, BOOL, Object *);
typedef HRESULT (WINAPI *SetRoot)(Object, Object);
typedef HRESULT (WINAPI *SetOffset)(Object, float);
typedef HRESULT (WINAPI *Commit)(Object);
typedef ULONG (WINAPI *Release)(Object);
typedef HRESULT (WINAPI *Share)(HWND, HWND, DWORD, DWM_THUMBNAIL_PROPERTIES *, Object, Object *, HTHUMBNAIL *);
typedef HRESULT (WINAPI *Desktop)(HWND, Object, Object *, HTHUMBNAIL *);
typedef HRESULT (WINAPI *Update)(HTHUMBNAIL, HWND *, DWORD, HWND *, DWORD, RECT *, SIZE *);
static const GUID deviceId = {0xc37ea93a,0xe7aa,0x450d,{0xb1,0x6f,0x97,0x46,0xcb,0x04,0x07,0xf3}};
#define METHOD(o,i,T) ((T)(*(void ***)(o))[i])
#define LOAD(module, symbol) \
    __typeof__(&symbol) p##symbol = (void *)GetProcAddress(module, #symbol); \
    CHECK(p##symbol != NULL)
#define PRIVATE(slot,name) CHECK(!GetProcAddress(dwm,"#" #slot) && !GetProcAddress(dwm,#name))

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dwm = LoadLibraryW(L"dwmapi.dll"), dcomp = LoadLibraryW(L"dcomp.dll");
    HMODULE g = LoadLibraryW(L"gdi32.dll"), u = LoadLibraryW(L"user32.dll");
    CHECK(dwm && dcomp && g && u);
    LOAD(g, CreateCompatibleDC);
    LOAD(g, CreateDIBSection);
    LOAD(g, SelectObject);
    LOAD(g, DeleteObject);
    LOAD(g, DeleteDC);
    LOAD(g, CreateSolidBrush);
    LOAD(g, GetPixel);
    LOAD(u, PrintWindow);
    LOAD(u, FillRect);
    LOAD(dwm, DwmUnregisterThumbnail);
    LOAD(dwm, DwmQueryThumbnailSourceSize);
    CreateDevice make = (void *)GetProcAddress(dcomp,"DCompositionCreateDevice");
    Share share = (void *)GetProcAddress(dwm,MAKEINTRESOURCEA(147));
    Desktop desktop = (void *)GetProcAddress(dwm,MAKEINTRESOURCEA(163));
    Update update = (void *)GetProcAddress(dwm,MAKEINTRESOURCEA(164));
    CHECK(make && share && desktop && update);
    PRIVATE(147,DwmpCreateSharedThumbnailVisual);
    PRIVATE(163,DwmpCreateSharedVirtualDesktopVisual);
    PRIVATE(164,DwmpUpdateSharedVirtualDesktopVisual);
    HWND dest = CreateWindowExW(0,L"STATIC",NULL,WS_POPUP|WS_VISIBLE,0,0,80,60,NULL,NULL,NULL,NULL);
    HWND src = CreateWindowExW(0,L"STATIC",NULL,WS_POPUP|WS_VISIBLE,14,8,24,20,NULL,NULL,NULL,NULL);
    CHECK(dest && src);
    HDC input = GetWindowDC(src), dc = pCreateCompatibleDC(NULL);
    BITMAPINFO info = {0};
    info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biWidth = 80;
    info.bmiHeader.biHeight = -60;
    void *bits = NULL;
    HBITMAP bitmap = pCreateDIBSection(dc,&info,DIB_RGB_COLORS,&bits,NULL,0);
    CHECK(input && dc && bitmap && bits);
    HGDIOBJ old = pSelectObject(dc,bitmap);
    const COLORREF ink = RGB(12,51,198);
    HBRUSH brush = pCreateSolidBrush(ink);
    RECT all = {0,0,24,20};
    CHECK(brush && pFillRect(input,&all,brush) && pGetPixel(input,2,2) == ink);
    CHECK(pDeleteObject(brush) && ReleaseDC(src,input));
    Object dev, target, visual = (Object)1;
    CHECK(make(NULL,&deviceId,&dev) == S_OK && dev);
    CHECK(METHOD(dev,6,CreateTarget)(dev,dest,TRUE,&target) == S_OK && target);
    HTHUMBNAIL thumb = (HTHUMBNAIL)2;
    DWM_THUMBNAIL_PROPERTIES props = {0};
    props.dwFlags = DWM_TNP_VISIBLE | DWM_TNP_RECTSOURCE | DWM_TNP_RECTDESTINATION | 0x04000000;
    props.fVisible = TRUE;
    props.rcDestination = (RECT){1,1,5,5};
    props.rcSource = (RECT){0,0,4,4};
    CHECK(share(dest,src,2,&props,(Object)1,&visual,&thumb) == E_INVALIDARG);
    CHECK(visual == (Object)1 && thumb == (HTHUMBNAIL)2);
    CHECK(share(dest,src,2,&props,dev,&visual,&thumb) == S_OK && visual && thumb);
    CHECK(METHOD(visual,4,SetOffset)(visual,4.0f) == S_OK && METHOD(visual,6,SetOffset)(visual,5.0f) == S_OK);
    CHECK(METHOD(target,3,SetRoot)(target,visual) == S_OK);
    CHECK(pPrintWindow(dest,dc,PW_CLIENTONLY) && pGetPixel(dc,6,7) != ink);
    CHECK(METHOD(dev,3,Commit)(dev) == S_OK);
    CHECK(pPrintWindow(dest,dc,PW_CLIENTONLY) && pGetPixel(dc,6,7) == ink);
    CHECK(METHOD(visual,4,SetOffset)(visual,12.0f) == S_OK);
    CHECK(pPrintWindow(dest,dc,PW_CLIENTONLY) && pGetPixel(dc,6,7) == ink);
    CHECK(METHOD(dev,3,Commit)(dev) == S_OK);
    CHECK(pPrintWindow(dest,dc,PW_CLIENTONLY) && pGetPixel(dc,6,7) != ink && pGetPixel(dc,14,7) == ink);
    CHECK(pDwmUnregisterThumbnail(thumb) == S_OK);
    CHECK(pPrintWindow(dest,dc,PW_CLIENTONLY) && pGetPixel(dc,14,7) != ink);
    METHOD(visual,2,Release)(visual);

    RECT screen = {-1,-1,-1,-1}, bounds;
    SIZE size = {-1,-1}, measured;
    CHECK(desktop(dest,dev,&visual,&thumb) == S_OK && visual && thumb);
    CHECK(update(thumb,NULL,1,NULL,0,&screen,&size) == E_INVALIDARG && size.cx == -1 && screen.right == -1);
    CHECK(update(thumb,&src,1,NULL,0,&screen,&size) == S_OK);
    CHECK(pDwmQueryThumbnailSourceSize(thumb,&measured) == S_OK);
    CHECK(measured.cx == size.cx && measured.cy == size.cy && size.cx > 0 && size.cy > 0);
    CHECK(screen.right-screen.left == size.cx && screen.bottom-screen.top == size.cy);
    CHECK(GetWindowRect(src,&bounds));
    CHECK(METHOD(visual,4,SetOffset)(visual,(float)(20 - bounds.left + screen.left)) == S_OK);
    CHECK(METHOD(visual,6,SetOffset)(visual,(float)(20 - bounds.top + screen.top)) == S_OK);
    CHECK(METHOD(target,3,SetRoot)(target,visual) == S_OK && METHOD(dev,3,Commit)(dev) == S_OK);
    CHECK(pPrintWindow(dest,dc,PW_CLIENTONLY) && pGetPixel(dc,22,22) == ink);
    CHECK(update(thumb,&src,1,&src,1,&screen,&size) == S_OK);
    CHECK(pPrintWindow(dest,dc,PW_CLIENTONLY) && pGetPixel(dc,22,22) != ink);
    CHECK(METHOD(target,3,SetRoot)(target,NULL) == S_OK && METHOD(dev,3,Commit)(dev) == S_OK);
    CHECK(pDwmUnregisterThumbnail(thumb) == S_OK && pDwmUnregisterThumbnail(thumb) == E_INVALIDARG);
    METHOD(visual,2,Release)(visual);
    METHOD(target,2,Release)(target);
    CHECK(METHOD(dev,2,Release)(dev) == 0);
    pSelectObject(dc,old);
    CHECK(pDeleteObject(bitmap) && pDeleteDC(dc));
    CHECK(DestroyWindow(src) && DestroyWindow(dest));
    puts("PASS theme_shared");
    return 0;
}
