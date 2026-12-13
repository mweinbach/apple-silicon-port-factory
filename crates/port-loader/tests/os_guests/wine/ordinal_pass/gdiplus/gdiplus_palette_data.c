// Verify live PE data cells and guest calls through the two GDI entry points.
#undef _WIN32_WINNT
#include "check.h"
#define PROC(name) __typeof__(&name) p##name = (__typeof__(&name))(void *)GetProcAddress(gdi,#name); CHECK(p##name)

typedef HPALETTE (WINAPI *SelectFn)(HDC,HPALETTE,WORD);
typedef UINT (WINAPI *RealizeFn)(HDC);
static SelectFn original;
static unsigned hook_calls;
static WORD last_background;
static HPALETTE WINAPI replacement(HDC dc,HPALETTE palette,WORD background) {
    ++hook_calls;
    last_background=background;
    return original(dc,palette,background);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(gdi);
    PROC(CreateCompatibleDC);
    PROC(DeleteDC);
    PROC(CreatePalette);
    PROC(SelectPalette);
    PROC(RealizePalette);
    PROC(GetCurrentObject);
    PROC(DeleteObject);
    SelectFn *select=(void *)GetProcAddress(gdi,"pfnSelectPalette");
    RealizeFn *realize=(void *)GetProcAddress(gdi,"pfnRealizePalette");
    CHECK(select && realize && (void *)select != (void *)realize);
    CHECK((void *)*select==(void *)pSelectPalette && *realize==pRealizePalette);
    CHECK((void *)select!=(void *)*select && (void *)realize!=(void *)*realize);
    LOGPALETTE logpal={0x300,1,{{0x11,0x22,0x33,0}}};
    HPALETTE pal=pCreatePalette(&logpal);
    HDC dc=pCreateCompatibleDC(NULL);
    CHECK(pal && dc);
    original=*select;
    HPALETTE old=original(dc,pal,0);
    CHECK(old && pGetCurrentObject(dc,OBJ_PAL)==pal);
    CHECK((*realize)(dc)==0);
    *select=replacement;
    HPALETTE replaced=pSelectPalette(dc,old,0x12345);
    *select=original;
    CHECK(replaced==pal && hook_calls==1 && last_background==0x2345);
    CHECK(pGetCurrentObject(dc,OBJ_PAL)==old);
    CHECK(!(*select)(dc,NULL,0));
    CHECK(pGetCurrentObject(dc,OBJ_PAL)==old);
    CHECK(pDeleteObject(pal) && pDeleteDC(dc));
    puts("PASS gdiplus_palette_data");
    return 0;
}
