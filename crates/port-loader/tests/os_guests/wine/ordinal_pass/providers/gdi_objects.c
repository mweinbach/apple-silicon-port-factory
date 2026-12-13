// Win64 guest exercising additional verified NtGdi* syscalls in win32u.dll
// (EngTextOut, EngMarkBandingSurface, DoBanding, GetPerBandInfo,
// ColorCorrectPalette, GetColorSpaceforBitmap, MakeInfoDC, UFI/linked/remote
// font syscalls, and GetWidthTable).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdlib.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

typedef struct {
    ULONG_PTR dhsurf;
    ULONG_PTR hsurf;
    ULONG_PTR dhpdev;
    ULONG_PTR hdev;
    SIZE      sizlBitmap;
    ULONG     cjBits;
    PVOID     pvBits;
    PVOID     pvScan0;
    LONG      lDelta;
    ULONG     iUniq;
    ULONG     iBitmapFormat;
    USHORT    iType;
    USHORT    fjBitmap;
} SurfObj64;
_Static_assert(sizeof(SurfObj64) == 80, "Win64 SURFOBJ");
_Static_assert(offsetof(SurfObj64, pvBits) == 48, "SURFOBJ.pvBits");
_Static_assert(offsetof(SurfObj64, lDelta) == 64, "SURFOBJ.lDelta");

typedef struct {
    ULONG iUniq;
    RECT  rclBounds;
    BYTE  iDComplexity;
    BYTE  iFComplexity;
    BYTE  iMode;
    BYTE  fjOptions;
} ClipObj64;
_Static_assert(sizeof(ClipObj64) == 24, "Win64 CLIPOBJ");

typedef struct {
    ULONG iSolidColor;
    ULONG pad0;
    PVOID pvRbrush;
    ULONG flColorType;
    ULONG pad1;
} BrushObj64;
_Static_assert(sizeof(BrushObj64) == 24, "Win64 BRUSHOBJ");

typedef struct {
    ULONG  hg;
    ULONG  pad;
    PVOID  pgdf;
    POINTL ptl;
} GlyphPos64;
_Static_assert(sizeof(GlyphPos64) == 24, "Win64 GLYPHPOS");

typedef struct {
    ULONG cGlyphs;
    ULONG flAccel;
    ULONG ulCharInc;
    RECT  rclBkGround;
    ULONG pad;
    PVOID pgp;
    PWSTR pwszOrg;
} StrObj64;
_Static_assert(sizeof(StrObj64) == 48, "Win64 STROBJ");

typedef struct {
    ULONG     iUniq;
    ULONG     iFace;
    ULONG     cxMax;
    ULONG     flFontType;
    ULONG_PTR iTTUniq;
    ULONG_PTR iFile;
    SIZE      sizLogResPpi;
    ULONG     ulStyleSize;
    ULONG     pad;
    PVOID     pvConsumer;
    PVOID     pvProducer;
} FontObj64;
_Static_assert(sizeof(FontObj64) == 64, "Win64 FONTOBJ");

typedef struct {
    BOOL  bRepeatThisBand;
    SIZE  szlBand;
    ULONG ulHorzRes;
    ULONG ulVertRes;
} PerBandInfo64;
_Static_assert(sizeof(PerBandInfo64) == 20, "Win64 PERBANDINFO");

typedef struct {
    ULONG CheckSum;
    ULONG Index;
} UniversalFontId64;
_Static_assert(sizeof(UniversalFontId64) == 8, "Win64 UNIVERSAL_FONT_ID");

typedef struct {
    USHORT sOverhang;
    USHORT sHeight;
    USHORT sCharInc;
    USHORT sBreak;
    BYTE   jFirst;
    BYTE   jLast;
    BYTE   jBreak;
    BYTE   jDefault;
    USHORT sDBCSInc;
    USHORT sDefaultInc;
} WidthData64;
_Static_assert(sizeof(WidthData64) == 16, "Win64 WIDTHDATA");

typedef ULONG_PTR (WINAPI *pfnEngCreateBitmap)(SIZE, LONG, ULONG, ULONG, PVOID);
typedef ULONG_PTR (WINAPI *pfnEngCreateDeviceSurface)(ULONG_PTR, SIZE, ULONG);
typedef SurfObj64 *(WINAPI *pfnEngLockSurface)(ULONG_PTR);
typedef VOID      (WINAPI *pfnEngUnlockSurface)(SurfObj64 *);
typedef BOOL      (WINAPI *pfnEngDeleteSurface)(ULONG_PTR);
typedef ClipObj64 *(WINAPI *pfnEngCreateClip)(VOID);
typedef VOID      (WINAPI *pfnEngDeleteClip)(ClipObj64 *);

typedef BOOL  (WINAPI *pfnEngTextOut)(SurfObj64 *, StrObj64 *, FontObj64 *, ClipObj64 *,
                                      const RECT *, const RECT *, BrushObj64 *, BrushObj64 *,
                                      const POINTL *, ULONG);
typedef BOOL  (WINAPI *pfnEngMarkBandingSurface)(ULONG_PTR);
typedef BOOL  (WINAPI *pfnDoBanding)(HDC, BOOL, POINTL *, SIZE *);
typedef ULONG (WINAPI *pfnGetPerBandInfo)(HDC, PerBandInfo64 *);

typedef ULONG     (WINAPI *pfnColorCorrectPalette)(HDC, HPALETTE, ULONG, ULONG, PALETTEENTRY *, ULONG);
typedef ULONG_PTR (WINAPI *pfnGetColorSpaceforBitmap)(HBITMAP);
typedef HBITMAP   (WINAPI *pfnCreateDIBSection)(HDC, HANDLE, DWORD, const BITMAPINFO *, DWORD,
                                                DWORD, ULONG, ULONG_PTR, PVOID *);
typedef BOOL      (WINAPI *pfnMakeInfoDC)(HDC, BOOL);

typedef BOOL (WINAPI *pfnGetUFI)(HDC, UniversalFontId64 *, PVOID, ULONG *, ULONG *, ULONG *);
typedef INT  (WINAPI *pfnQueryFonts)(UniversalFontId64 *, ULONG, LARGE_INTEGER *);
typedef BOOL (WINAPI *pfnGetUFIPathname)(const UniversalFontId64 *, ULONG *, LPWSTR, ULONG *,
                                         ULONG, BOOL *, ULONG *, PVOID, BOOL *, ULONG *);
typedef BOOL (WINAPI *pfnUnmapMemFont)(PVOID);
typedef BOOL (WINAPI *pfnSetLinkedUFIs)(HDC, const UniversalFontId64 *, ULONG);
typedef INT  (WINAPI *pfnGetLinkedUFIs)(HDC, UniversalFontId64 *, INT);
typedef BOOL (WINAPI *pfnForceUFIMapping)(HDC, const UniversalFontId64 *);
typedef BOOL (WINAPI *pfnAnyLinkedFonts)(VOID);
typedef BOOL (WINAPI *pfnAddRemoteFontToDC)(HDC, const VOID *, ULONG, const UniversalFontId64 *);
typedef BOOL (WINAPI *pfnRemoveMergeFont)(HDC, const UniversalFontId64 *);
typedef BOOL (WINAPI *pfnGetWidthTable)(HDC, ULONG, const WCHAR *, ULONG, USHORT *, WidthData64 *, ULONG *);

typedef BOOL (WINAPI *pfnGetFontRealizationInfo)(HDC, DWORD *);
typedef BOOL (WINAPI *pfnGetFontFileInfo)(DWORD, DWORD, PVOID, SIZE_T, SIZE_T *);
typedef BOOL (WINAPI *pfnGetFontFileData)(DWORD, DWORD, ULONGLONG, PVOID, SIZE_T);

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    CHECK(w32u != NULL);
    HMODULE gdi = LoadLibraryA("gdi32.dll");
    CHECK(gdi != NULL);

    BIND(w32u, NtGdiEngCreateBitmap, pfnEngCreateBitmap);
    BIND(w32u, NtGdiEngCreateDeviceSurface, pfnEngCreateDeviceSurface);
    BIND(w32u, NtGdiEngLockSurface, pfnEngLockSurface);
    BIND(w32u, NtGdiEngUnlockSurface, pfnEngUnlockSurface);
    BIND(w32u, NtGdiEngDeleteSurface, pfnEngDeleteSurface);
    BIND(w32u, NtGdiEngCreateClip, pfnEngCreateClip);
    BIND(w32u, NtGdiEngDeleteClip, pfnEngDeleteClip);
    BIND(w32u, NtGdiCreateDIBSection, pfnCreateDIBSection);

    BIND(w32u, NtGdiEngTextOut, pfnEngTextOut);
    BIND(w32u, NtGdiEngMarkBandingSurface, pfnEngMarkBandingSurface);
    BIND(w32u, NtGdiDoBanding, pfnDoBanding);
    BIND(w32u, NtGdiGetPerBandInfo, pfnGetPerBandInfo);
    BIND(w32u, NtGdiColorCorrectPalette, pfnColorCorrectPalette);
    BIND(w32u, NtGdiGetColorSpaceforBitmap, pfnGetColorSpaceforBitmap);
    BIND(w32u, NtGdiMakeInfoDC, pfnMakeInfoDC);
    BIND(w32u, NtGdiGetUFI, pfnGetUFI);
    BIND(w32u, NtGdiQueryFonts, pfnQueryFonts);
    BIND(w32u, NtGdiGetUFIPathname, pfnGetUFIPathname);
    BIND(w32u, NtGdiUnmapMemFont, pfnUnmapMemFont);
    BIND(w32u, NtGdiSetLinkedUFIs, pfnSetLinkedUFIs);
    BIND(w32u, NtGdiGetLinkedUFIs, pfnGetLinkedUFIs);
    BIND(w32u, NtGdiForceUFIMapping, pfnForceUFIMapping);
    BIND(w32u, NtGdiAnyLinkedFonts, pfnAnyLinkedFonts);
    BIND(w32u, NtGdiAddRemoteFontToDC, pfnAddRemoteFontToDC);
    BIND(w32u, NtGdiRemoveMergeFont, pfnRemoveMergeFont);
    BIND(w32u, NtGdiGetWidthTable, pfnGetWidthTable);

    BIND(gdi, GetFontRealizationInfo, pfnGetFontRealizationInfo);
    BIND(gdi, GetFontFileInfo, pfnGetFontFileInfo);
    BIND(gdi, GetFontFileData, pfnGetFontFileData);

    /* 1. NtGdiEngTextOut + NtGdiEngMarkBandingSurface */
    {
        SIZE dim = { 12, 8 };
        ULONG_PTR hsurf = NtGdiEngCreateBitmap(dim, 48, 6, 1, NULL);
        CHECK(hsurf != 0);
        CHECK(NtGdiEngMarkBandingSurface(hsurf));
        CHECK(!NtGdiEngMarkBandingSurface(0));

        ULONG_PTR dev = NtGdiEngCreateDeviceSurface(0x55, dim, 6);
        CHECK(dev != 0);
        CHECK(!NtGdiEngMarkBandingSurface(dev));
        CHECK(NtGdiEngDeleteSurface(dev));

        SurfObj64 *pso = NtGdiEngLockSurface(hsurf);
        CHECK(pso != NULL);
        ULONG uniq0 = pso->iUniq;

        BYTE gbits[18];
        memset(gbits, 0, sizeof(gbits));
        LONG cx = 2, cy = 2;
        memcpy(gbits + 8, &cx, 4);
        memcpy(gbits + 12, &cy, 4);
        gbits[16] = 0x80;
        gbits[17] = 0x40;
        PVOID gdf = gbits;
        GlyphPos64 gp = { 1, 0, &gdf, { 3, 2 } };
        StrObj64 stro = { 1, 0, 0, { 0, 0, 12, 8 }, 0, &gp, NULL };
        BrushObj64 fore = { 0x00112233, 0, NULL, 0, 0 };
        BrushObj64 bg   = { 0x00445566, 0, NULL, 0, 0 };
        BrushObj64 bad  = { 0xFFFFFFFF, 0, NULL, 0, 0 };
        RECT opaque = { 1, 1, 9, 6 };
        RECT extra[2] = { { 2, 5, 7, 6 }, { 0, 0, 0, 0 } };

        ClipObj64 *clip = NtGdiEngCreateClip();
        CHECK(clip != NULL);
        clip->rclBounds.left = 0;
        clip->rclBounds.top = 0;
        clip->rclBounds.right = 6;
        clip->rclBounds.bottom = 8;
        clip->iDComplexity = 1; /* DC_RECT */

        CHECK(!NtGdiEngTextOut(pso, &stro, NULL, clip, NULL, NULL, &fore, NULL, NULL, 0));
        CHECK(!NtGdiEngTextOut(pso, &stro, NULL, clip, NULL, NULL, &bad, NULL, NULL, 0x0d0d));
        CHECK(NtGdiEngTextOut(pso, &stro, NULL, clip, extra, &opaque, &fore, &bg, NULL, 0x0d0d));
        CHECK(pso->iUniq != uniq0);

        const ULONG *px = (const ULONG *)pso->pvScan0;
        CHECK(px[1 * 12 + 1] == 0x00445566);
        CHECK(px[1 * 12 + 6] == 0);
        CHECK(px[2 * 12 + 3] == 0x00112233);
        CHECK(px[3 * 12 + 4] == 0x00112233);
        CHECK(px[2 * 12 + 4] == 0x00445566);
        CHECK(px[5 * 12 + 5] == 0x00112233);
        CHECK(px[5 * 12 + 6] == 0);

        NtGdiEngDeleteClip(clip);
        NtGdiEngUnlockSurface(pso);
        CHECK(NtGdiEngDeleteSurface(hsurf));
        CHECK(!NtGdiEngMarkBandingSurface(hsurf));
    }

    /* 2. NtGdiGetPerBandInfo + NtGdiDoBanding + NtGdiMakeInfoDC */
    {
        HDC memdc = CreateCompatibleDC(NULL);
        CHECK(memdc != NULL);
        PerBandInfo64 pbi;
        POINTL pt;
        SIZE sz;
        CHECK(NtGdiGetPerBandInfo(memdc, &pbi) == 0xFFFFFFFFu);
        CHECK(!NtGdiDoBanding(memdc, TRUE, &pt, &sz));
        CHECK(!NtGdiMakeInfoDC(memdc, TRUE));
        CHECK(DeleteDC(memdc));

        HDC ic = CreateICW(NULL, L"Microsoft Print to PDF", NULL, NULL);
        CHECK(ic != NULL);
        CHECK(!NtGdiMakeInfoDC(ic, TRUE));
        CHECK(!NtGdiMakeInfoDC(ic, FALSE));
        CHECK(DeleteDC(ic));

        HDC prn = CreateDCW(NULL, L"Microsoft Print to PDF", NULL, NULL);
        CHECK(prn != NULL);

        BYTE raw_pbi[25];
        memset(raw_pbi, 0, sizeof(raw_pbi));
        CHECK(NtGdiGetPerBandInfo(prn, (PerBandInfo64 *)(raw_pbi + 1)) == 1);
        memcpy(&pbi, raw_pbi + 1, sizeof(pbi));
        CHECK(pbi.bRepeatThisBand == FALSE);
        CHECK(pbi.szlBand.cx > 0 && pbi.szlBand.cy > 0);
        CHECK(pbi.ulHorzRes == (ULONG)pbi.szlBand.cx);
        CHECK(pbi.ulVertRes == (ULONG)pbi.szlBand.cy);

        CHECK(!NtGdiMakeInfoDC(prn, FALSE));
        CHECK(NtGdiMakeInfoDC(prn, TRUE));
        CHECK(!NtGdiMakeInfoDC(prn, TRUE));
        CHECK(GetDeviceCaps(prn, HORZRES) > 0);
        DOCINFOW di;
        memset(&di, 0, sizeof(di));
        di.cbSize = sizeof(di);
        CHECK(StartDocW(prn, &di) <= 0);
        CHECK(NtGdiMakeInfoDC(prn, FALSE));
        CHECK(!NtGdiMakeInfoDC(prn, FALSE));

        CHECK(!NtGdiDoBanding(prn, TRUE, &pt, &sz));
        CHECK(StartDocW(prn, &di) > 0);
        CHECK(NtGdiDoBanding(prn, TRUE, &pt, &sz));
        CHECK(pt.x == 0 && pt.y == 0);
        CHECK(sz.cx == pbi.szlBand.cx && sz.cy == pbi.szlBand.cy);
        CHECK(NtGdiDoBanding(prn, FALSE, &pt, &sz));
        CHECK(pt.x == -1 && pt.y == -1);
        CHECK(sz.cx == 0 && sz.cy == 0);
        CHECK(EndDoc(prn) > 0);
        CHECK(DeleteDC(prn));
    }

    /* 3. NtGdiColorCorrectPalette + NtGdiGetColorSpaceforBitmap */
    {
        HDC dc = CreateCompatibleDC(NULL);
        CHECK(dc != NULL);

        struct {
            WORD ver;
            WORD count;
            PALETTEENTRY entries[3];
        } lp;
        lp.ver = 0x300;
        lp.count = 3;
        lp.entries[0] = (PALETTEENTRY){ 0x11, 0x22, 0x33, 0 };
        lp.entries[1] = (PALETTEENTRY){ 0x44, 0x55, 0x66, 0 };
        lp.entries[2] = (PALETTEENTRY){ 0x77, 0x88, 0x99, 0 };
        HPALETTE pal = CreatePalette((const LOGPALETTE *)&lp);
        CHECK(pal != NULL);

        BYTE raw_pe[13];
        PALETTEENTRY *unaligned_pe = (PALETTEENTRY *)(raw_pe + 1);
        CHECK(NtGdiColorCorrectPalette(dc, pal, 0, 2, unaligned_pe, 0) == 2);
        PALETTEENTRY got[2];
        memcpy(got, unaligned_pe, sizeof(got));
        CHECK(got[0].peRed == 0x11 && got[1].peBlue == 0x66);

        got[0] = (PALETTEENTRY){ 0xaa, 0xbb, 0xcc, 0 };
        got[1] = (PALETTEENTRY){ 0xdd, 0xee, 0xff, 0 };
        memcpy(unaligned_pe, got, sizeof(got));
        CHECK(NtGdiColorCorrectPalette(dc, pal, 1, 2, unaligned_pe, 1) == 2);
        PALETTEENTRY verify[3];
        CHECK(GetPaletteEntries(pal, 0, 3, verify) == 3);
        CHECK(verify[0].peRed == 0x11 && verify[1].peRed == 0xaa && verify[2].peBlue == 0xff);

        CHECK(NtGdiColorCorrectPalette(dc, pal, 0, 1, unaligned_pe, 2) == 0);
        CHECK(NtGdiColorCorrectPalette(dc, pal, 2, 2, unaligned_pe, 0) == 0);
        CHECK(NtGdiColorCorrectPalette(dc, (HPALETTE)GetStockObject(DEFAULT_PALETTE), 0, 1, unaligned_pe, 1) == 0);
        CHECK(DeleteObject(pal));

        BITMAPINFO bmi;
        memset(&bmi, 0, sizeof(bmi));
        bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
        bmi.bmiHeader.biWidth = 4;
        bmi.bmiHeader.biHeight = -4;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        PVOID bits = NULL;
        ULONG_PTR token = 0x73524742u; /* LCS_sRGB */
        HBITMAP dib = NtGdiCreateDIBSection(dc, NULL, 0, &bmi, DIB_RGB_COLORS, 40, 0, token, &bits);
        CHECK(dib != NULL);
        CHECK(NtGdiGetColorSpaceforBitmap(dib) == token);
        CHECK(DeleteObject(dib));
        CHECK(NtGdiGetColorSpaceforBitmap(dib) == 0);
        CHECK(NtGdiGetColorSpaceforBitmap(NULL) == 0);

        CHECK(DeleteDC(dc));
    }

    /* 4. UFI, linked/remote fonts, UnmapMemFont, and GetWidthTable */
    {
        HDC dc = CreateCompatibleDC(NULL);
        CHECK(dc != NULL);

        UniversalFontId64 ufi = { 0, 0 };
        ULONG cj_dv = 99, base_cs = 0, fl = 0;
        CHECK(NtGdiGetUFI(dc, &ufi, NULL, &cj_dv, &base_cs, &fl));
        CHECK(ufi.CheckSum != 0);
        CHECK(base_cs == ufi.CheckSum);
        CHECK(cj_dv == 0);
        CHECK(!NtGdiGetUFI(NULL, &ufi, NULL, NULL, NULL, NULL));

        LARGE_INTEGER ts = { { 0, 0 } };
        INT total = NtGdiQueryFonts(NULL, 0, &ts);
        CHECK(total >= 1);
        CHECK(ts.QuadPart > 0);
        UniversalFontId64 *list = (UniversalFontId64 *)calloc((size_t)total, sizeof(UniversalFontId64));
        CHECK(list != NULL);
        CHECK(NtGdiQueryFonts(list, (ULONG)total, NULL) == total);
        BOOL found = FALSE;
        for (INT i = 0; i < total; ++i) {
            if (list[i].CheckSum == ufi.CheckSum && list[i].Index == ufi.Index) {
                found = TRUE;
                break;
            }
        }
        CHECK(found);
        free(list);

        ULONG cwc = 0, nfiles = 0, i_ttc = 99;
        BOOL is_mem = -1, is_ttc = -1;
        CHECK(NtGdiGetUFIPathname(&ufi, &cwc, NULL, &nfiles, 0, &is_mem, NULL, NULL, &is_ttc, &i_ttc));
        CHECK(cwc >= 1 && nfiles == 1);

        UniversalFontId64 links[2] = { ufi, { 0x12345678u, 1u } };
        CHECK(NtGdiSetLinkedUFIs(dc, links, 2));
        CHECK(NtGdiAnyLinkedFonts());
        CHECK(NtGdiGetLinkedUFIs(dc, NULL, 0) == 2);
        UniversalFontId64 got_links[2] = { { 0, 0 }, { 0, 0 } };
        CHECK(NtGdiGetLinkedUFIs(dc, got_links, 2) == 2);
        CHECK(got_links[0].CheckSum == ufi.CheckSum && got_links[1].CheckSum == 0x12345678u);
        CHECK(NtGdiForceUFIMapping(dc, &ufi));
        UniversalFontId64 unknown = { 0xDEADBEEFu, 99u };
        CHECK(!NtGdiForceUFIMapping(dc, &unknown));
        CHECK(NtGdiForceUFIMapping(dc, NULL));
        CHECK(NtGdiSetLinkedUFIs(dc, NULL, 0));
        CHECK(NtGdiGetLinkedUFIs(dc, NULL, 0) == 0);
        CHECK(NtGdiGetLinkedUFIs(NULL, NULL, 0) == -1);
        CHECK(NtGdiGetLinkedUFIs(dc, got_links, -1) == -1);

        BYTE bogus[32] = { 0 };
        CHECK(!NtGdiAddRemoteFontToDC(dc, bogus, sizeof(bogus), NULL));

        DWORD rinfo[6] = { 24, 0, 0, 0, 0, 0 };
        CHECK(GetFontRealizationInfo(dc, rinfo));
        ULONGLONG fhdr[128];
        memset(fhdr, 0, sizeof(fhdr));
        CHECK(GetFontFileInfo(rinfo[3], 0, fhdr, sizeof(fhdr), NULL));
        SIZE_T flen = (SIZE_T)fhdr[1];
        CHECK(flen > 0);
        BYTE *sfnt = (BYTE *)malloc(flen);
        CHECK(sfnt != NULL);
        CHECK(GetFontFileData(rinfo[3], 0, 0, sfnt, flen));

        UniversalFontId64 r_ufi = { 0x42421337u, 0u };
        CHECK(NtGdiAddRemoteFontToDC(dc, sfnt, (ULONG)flen, &r_ufi));
        PVOID view = NULL;
        ULONG cj_view = 0;
        BOOL mem_flag = FALSE;
        CHECK(NtGdiGetUFIPathname(&r_ufi, NULL, NULL, NULL, 0, &mem_flag, &cj_view, &view, NULL, NULL));
        CHECK(mem_flag == TRUE && cj_view == (ULONG)flen && view != NULL);
        CHECK(NtGdiUnmapMemFont(view));
        CHECK(!NtGdiUnmapMemFont(view));
        CHECK(!NtGdiUnmapMemFont(NULL));
        CHECK(NtGdiRemoveMergeFont(dc, &r_ufi));
        CHECK(!NtGdiRemoveMergeFont(dc, &r_ufi));
        free(sfnt);

        WCHAR sample[3] = { L'A', L'W', L' ' };
        USHORT widths[3] = { 0, 0, 0 };
        WidthData64 wd;
        memset(&wd, 0, sizeof(wd));
        ULONG fl_info = 0;
        CHECK(NtGdiGetWidthTable(dc, 0, sample, 3, widths, &wd, &fl_info));
        INT exp_a = 0;
        CHECK(GetCharWidth32W(dc, L'A', L'A', &exp_a));
        CHECK(widths[0] == (USHORT)exp_a);
        TEXTMETRICW tm;
        CHECK(GetTextMetricsW(dc, &tm));
        CHECK(wd.sHeight == (USHORT)tm.tmHeight);
        CHECK((fl_info & 1u) != 0);
        CHECK(!NtGdiGetWidthTable(NULL, 0, sample, 3, widths, &wd, &fl_info));

        CHECK(DeleteDC(dc));
    }

    puts("PASS gdi_objects");
    return 0;
}
