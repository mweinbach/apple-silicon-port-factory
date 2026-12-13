// x64 local GDI handle semantics, extended font metrics and WOW glyphs.
#undef _WIN32_WINNT
#include "check.h"
#define PROC(name) __typeof__(&name) p##name=(__typeof__(&name))(void *)GetProcAddress(gdi,#name); CHECK(p##name)
typedef UINT_PTR (WINAPI *Local)(UINT_PTR);
typedef UINT_PTR (WINAPI *Replace)(UINT_PTR,UINT_PTR);
typedef BOOL (WINAPI *Action)(HDC);
typedef BOOL (WINAPI *Metrics)(HDC,void *);
typedef BOOL (WINAPI *Correct)(HDC,HPALETTE,DWORD,DWORD);
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE gdi=LoadLibraryW(L"gdi32.dll");
    CHECK(gdi);
    PROC(CreateCompatibleDC);
    PROC(CreateFontIndirectW);
    PROC(DeleteDC);
    PROC(SelectObject);
    PROC(DeleteObject);
    PROC(GetGlyphOutlineA);
    PROC(CreatePalette);
    PROC(GetPaletteEntries);
    HDC dc=pCreateCompatibleDC(NULL);
    CHECK(dc);
    const char *aliases[]={
        "GdiConvertDC","GdiConvertBitmap","GdiConvertBrush","GdiConvertFont",
        "GdiConvertPalette","GdiConvertRegion","GdiGetLocalBrush","GdiGetLocalDC",
        "GdiGetLocalFont"
    };
    const UINT_PTR high=UINT64_C(0x1234abcd00005004);
    for (size_t i=0;i<sizeof(aliases)/sizeof(*aliases);++i) {
        Local proc=(void *)GetProcAddress(gdi,aliases[i]);
        CHECK(proc);
        SetLastError(7331);
        CHECK(proc(high)==high && proc(0)==0 && proc((UINT_PTR)dc)==(UINT_PTR)dc);
        CHECK(GetLastError()==7331);
    }
    Local checked=(void *)GetProcAddress(gdi,"GdiConvertAndCheckDC");
    Replace replace=(void *)GetProcAddress(gdi,"SelectBrushLocal");
    Action release=(void *)GetProcAddress(gdi,"GdiDeleteLocalDC");
    Metrics metrics=(void *)GetProcAddress(gdi,"GetETM");
    Correct correct=(void *)GetProcAddress(gdi,"ColorCorrectPalette");
    __typeof__(&GetGlyphOutlineA) wow=(void *)GetProcAddress(gdi,"GetGlyphOutlineWow");
    CHECK(checked && replace && release && metrics && correct && wow);
    CHECK(replace(12,high)==high);
    CHECK(release(dc) && checked((UINT_PTR)dc)==(UINT_PTR)dc);
    LOGFONTW lf={0};
    lf.lfHeight=-24; lf.lfOrientation=lf.lfEscapement=900;
    HFONT font=pCreateFontIndirectW(&lf);
    HGDIOBJ old=pSelectObject(dc,font);
    CHECK(font && old);
    MAT2 mat={0};
    mat.eM11.value=mat.eM22.value=1;
    GLYPHMETRICS a,b;
    CHECK(pGetGlyphOutlineA(dc,'B',GGO_METRICS,&a,0,NULL,&mat)!=GDI_ERROR);
    CHECK(wow(dc,'B',GGO_METRICS,&b,0,NULL,&mat)!=GDI_ERROR);
    CHECK(a.gmCellIncX==0 && a.gmCellIncY!=0 && b.gmCellIncX!=0 && b.gmCellIncY==0);
    BYTE raw[54];
    memset(raw,0xcc,sizeof(raw));
    CHECK(!metrics(NULL,raw+1) && raw[1]==0xcc);
    CHECK(metrics(dc,raw+1) && raw[0]==0xcc && raw[53]==0xcc);
    SHORT fields[26];
    memcpy(fields,raw+1,sizeof(fields));
    CHECK(fields[0]==52 && fields[1]>0 && fields[6]>0 && fields[7]>0);
    CHECK(pSelectObject(dc,old)==font && pDeleteObject(font));
    LOGPALETTE logpal={0x300,1,{{255,0,0,PC_RESERVED}}};
    HPALETTE pal=pCreatePalette(&logpal);
    CHECK(pal && !correct(dc,pal,0,2) && correct(dc,pal,0,1));
    PALETTEENTRY entry={0};
    CHECK(pGetPaletteEntries(pal,0,1,&entry)==1 && entry.peRed==255 && entry.peFlags==PC_RESERVED);
    CHECK(pDeleteObject(pal));
    CHECK(pDeleteDC(dc));
    CHECK(!checked((UINT_PTR)dc) && GetLastError()==ERROR_INVALID_HANDLE);
    puts("PASS gdiplus_local_gdi");
    return 0;
}
