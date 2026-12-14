// Win64 guest exercising zero-exception NtGdi* (win32u.dll) and gdi32.dll providers:
// - win32u.dll: NtGdiFONTOBJ_pifi, NtGdiFONTOBJ_pQueryGlyphAttrs, NtGdiFONTOBJ_cGetGlyphs,
//   NtGdiGetStringBitmapW, NtGdiSetFontEnumeration, NtGdiGetPublicFontTableChangeCookie,
//   NtGdiAddInitialFonts, NtGdiEnableEudc, NtGdiEudcLoadUnloadLink,
//   NtGdiGetEudcTimeStampEx, NtGdiQueryFontAssocInfo, NtGdiGetEmbUFI,
//   NtGdiAddEmbFontToDC, NtGdiGetEmbedFonts, NtGdiChangeGhostFont,
//   NtGdiGetMonitorID, NtGdiSetPUMPDOBJ
// - gdi32.dll: SetFontEnumeration (plus EnableEUDC state interop)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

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
    ULONG  cjThis;
    ULONG  cjIfiExtra;
    LONG   dpwszFamilyName;
    LONG   dpwszStyleName;
    LONG   dpwszFaceName;
    LONG   dpwszUniqueName;
    LONG   dpFontSim;
    LONG   lEmbedId;
    LONG   lItalicAngle;
    LONG   lCharBias;
    LONG   dpCharSets;
    BYTE   jWinCharSet;
    BYTE   jWinPitchAndFamily;
    USHORT usWinWeight;
    ULONG  flInfo;
    USHORT fsSelection;
    USHORT fsType;
    SHORT  fwdUnitsPerEm;
    SHORT  fwdLowestPPEm;
    SHORT  fwdWinAscender;
    SHORT  fwdWinDescender;
    SHORT  fwdMacAscender;
    SHORT  fwdMacDescender;
    SHORT  fwdMacLineGap;
    SHORT  fwdTypoAscender;
    SHORT  fwdTypoDescender;
    SHORT  fwdTypoLineGap;
    SHORT  fwdAveCharWidth;
    SHORT  fwdMaxCharInc;
    SHORT  fwdCapHeight;
    SHORT  fwdXHeight;
    SHORT  fwdSubscriptXSize;
    SHORT  fwdSubscriptYSize;
    SHORT  fwdSubscriptXOffset;
    SHORT  fwdSubscriptYOffset;
    SHORT  fwdSuperscriptXSize;
    SHORT  fwdSuperscriptYSize;
    SHORT  fwdSuperscriptXOffset;
    SHORT  fwdSuperscriptYOffset;
    SHORT  fwdUnderscoreSize;
    SHORT  fwdUnderscorePosition;
    SHORT  fwdStrikeoutSize;
    SHORT  fwdStrikeoutPosition;
    BYTE   chFirstChar;
    BYTE   chLastChar;
    BYTE   chDefaultChar;
    BYTE   chBreakChar;
    WCHAR  wcFirstChar;
    WCHAR  wcLastChar;
    WCHAR  wcDefaultChar;
    WCHAR  wcBreakChar;
    POINTL ptlBaseline;
    POINTL ptlAspect;
    POINTL ptlCaret;
    RECTL  rclFontBox;
    BYTE   achVendId[4];
    ULONG  cKerningPairs;
    ULONG  ulPanoseCulture;
    BYTE   panose[10];
    BYTE   padAlign[2];
    PVOID  Align;
} IfiMetrics64;
_Static_assert(sizeof(IfiMetrics64) == 192, "Win64 IFIMETRICS");
_Static_assert(offsetof(IfiMetrics64, flInfo) == 48, "IFIMETRICS.flInfo");
_Static_assert(offsetof(IfiMetrics64, fwdUnitsPerEm) == 56, "IFIMETRICS.fwdUnitsPerEm");
_Static_assert(offsetof(IfiMetrics64, rclFontBox) == 144, "IFIMETRICS.rclFontBox");
_Static_assert(offsetof(IfiMetrics64, Align) == 184, "IFIMETRICS.Align");

typedef struct {
    ULONG cjThis;
    ULONG cGlyphs;
    ULONG iMode;
    BYTE  aGlyphAttr[1];
} FdGlyphAttr64;
_Static_assert(offsetof(FdGlyphAttr64, aGlyphAttr) == 12, "FD_GLYPHATTR.aGlyphAttr");

typedef struct {
    POINTL ptlOrigin;
    SIZEL  sizlBitmap;
    BYTE   aj[1];
} GlyphBits64;
_Static_assert(offsetof(GlyphBits64, aj) == 16, "GLYPHBITS.aj");

typedef struct {
    PVOID    gdf;
    ULONG    hg;
    LONG     fxD;
    LONG     fxA;
    LONG     fxAB;
    LONG     fxInkTop;
    LONG     fxInkBottom;
    RECTL    rclInk;
    int64_t  ptqDx;
    int64_t  ptqDy;
} GlyphData64;
_Static_assert(sizeof(GlyphData64) == 64, "Win64 GLYPHDATA");
_Static_assert(offsetof(GlyphData64, hg) == 8, "GLYPHDATA.hg");
_Static_assert(offsetof(GlyphData64, rclInk) == 32, "GLYPHDATA.rclInk");
_Static_assert(offsetof(GlyphData64, ptqDx) == 48, "GLYPHDATA.ptqD");

typedef struct {
    WCHAR  wcLow;
    USHORT cGlyphs;
    ULONG  pad;
    ULONG *phg;
} WcRun64;

typedef struct {
    ULONG   cjThis;
    ULONG   flAccel;
    ULONG   cGlyphsSupported;
    ULONG   cRuns;
    WcRun64 awcrun[1];
} FdGlyphSet64;

typedef struct {
    ULONG  flags;
    ULONG  count;
    void  *points;
} PathData64;
_Static_assert(sizeof(PathData64) == 16, "Win64 PATHDATA");

typedef struct {
    UINT uiWidth;
    UINT uiHeight;
} StringBitmapHdr64;
_Static_assert(sizeof(StringBitmapHdr64) == 8, "STRINGBITMAP header");

typedef struct {
    ULONG CheckSum;
    ULONG Index;
} UniversalFontId64;
_Static_assert(sizeof(UniversalFontId64) == 8, "Win64 UNIVERSAL_FONT_ID");

typedef BOOL         (WINAPI *pfnGetFontRealizationInfo)(HDC, ULONG *);
typedef ULONG        (WINAPI *pfnSetFontEnumeration)(ULONG);
typedef BOOL         (WINAPI *pfnEnableEUDC)(BOOL);

typedef PVOID        (WINAPI *pfnFontObjTrueTypeFile)(const FontObj64 *, ULONG *);
typedef FdGlyphSet64 *(WINAPI *pfnFontObjPfdg)(const FontObj64 *);
typedef IfiMetrics64 *(WINAPI *pfnFontObjPifi)(const FontObj64 *);
typedef FdGlyphAttr64 *(WINAPI *pfnFontObjQueryGlyphAttrs)(const FontObj64 *, ULONG);
typedef ULONG        (WINAPI *pfnFontObjGetGlyphs)(const FontObj64 *, ULONG, ULONG, const ULONG *, PVOID *);
typedef VOID         (WINAPI *pfnPathObjGetBounds)(const void *, RECTL *);
typedef VOID         (WINAPI *pfnPathObjEnumStart)(void *);
typedef BOOL         (WINAPI *pfnPathObjEnum)(void *, PathData64 *);

typedef UINT         (WINAPI *pfnGetStringBitmapW)(HDC, const WCHAR *, UINT, BYTE *, UINT);
typedef uint64_t     (WINAPI *pfnGetPublicFontTableChangeCookie)(VOID);
typedef BOOL         (WINAPI *pfnAddInitialFonts)(VOID);

typedef BOOL         (WINAPI *pfnEnableEudc)(BOOL);
typedef BOOL         (WINAPI *pfnEudcLoadUnloadLink)(LPCWSTR, UINT, LPCWSTR, UINT, INT, INT, BOOL);
typedef ULONG        (WINAPI *pfnGetEudcTimeStampEx)(LPCWSTR, ULONG, BOOL);
typedef ULONG        (WINAPI *pfnQueryFontAssocInfo)(HDC);

typedef BOOL         (WINAPI *pfnGetEmbUFI)(HDC, UniversalFontId64 *, PVOID, ULONG *, ULONG *, ULONG *, ULONG_PTR *);
typedef BOOL         (WINAPI *pfnAddEmbFontToDC)(HDC, const ULONG_PTR *);
typedef ULONG        (WINAPI *pfnGetEmbedFonts)(VOID);
typedef BOOL         (WINAPI *pfnChangeGhostFont)(const ULONG_PTR *, BOOL);

typedef BOOL         (WINAPI *pfnGetMonitorID)(HDC, DWORD, LPWSTR);
typedef BOOL         (WINAPI *pfnSetPUMPDOBJ)(ULONG_PTR, BOOL, ULONG_PTR *, BOOL *);

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    CHECK(w32u != NULL);
    HMODULE gdi = LoadLibraryA("gdi32.dll");
    CHECK(gdi != NULL);

    BIND(gdi, GetFontRealizationInfo, pfnGetFontRealizationInfo);
    BIND(gdi, SetFontEnumeration, pfnSetFontEnumeration);
    BIND(gdi, EnableEUDC, pfnEnableEUDC);

    BIND(w32u, NtGdiFONTOBJ_pvTrueTypeFontFile, pfnFontObjTrueTypeFile);
    BIND(w32u, NtGdiFONTOBJ_pfdg, pfnFontObjPfdg);
    BIND(w32u, NtGdiFONTOBJ_pifi, pfnFontObjPifi);
    BIND(w32u, NtGdiFONTOBJ_pQueryGlyphAttrs, pfnFontObjQueryGlyphAttrs);
    BIND(w32u, NtGdiFONTOBJ_cGetGlyphs, pfnFontObjGetGlyphs);
    BIND(w32u, NtGdiPATHOBJ_vGetBounds, pfnPathObjGetBounds);
    BIND(w32u, NtGdiPATHOBJ_vEnumStart, pfnPathObjEnumStart);
    BIND(w32u, NtGdiPATHOBJ_bEnum, pfnPathObjEnum);

    BIND(w32u, NtGdiGetStringBitmapW, pfnGetStringBitmapW);
    BIND(w32u, NtGdiSetFontEnumeration, pfnSetFontEnumeration);
    BIND(w32u, NtGdiGetPublicFontTableChangeCookie, pfnGetPublicFontTableChangeCookie);
    BIND(w32u, NtGdiAddInitialFonts, pfnAddInitialFonts);

    BIND(w32u, NtGdiEnableEudc, pfnEnableEudc);
    BIND(w32u, NtGdiEudcLoadUnloadLink, pfnEudcLoadUnloadLink);
    BIND(w32u, NtGdiGetEudcTimeStampEx, pfnGetEudcTimeStampEx);
    BIND(w32u, NtGdiQueryFontAssocInfo, pfnQueryFontAssocInfo);

    BIND(w32u, NtGdiGetEmbUFI, pfnGetEmbUFI);
    BIND(w32u, NtGdiAddEmbFontToDC, pfnAddEmbFontToDC);
    BIND(w32u, NtGdiGetEmbedFonts, pfnGetEmbedFonts);
    BIND(w32u, NtGdiChangeGhostFont, pfnChangeGhostFont);

    BIND(w32u, NtGdiGetMonitorID, pfnGetMonitorID);
    BIND(w32u, NtGdiSetPUMPDOBJ, pfnSetPUMPDOBJ);

    HDC dc = CreateCompatibleDC(NULL);
    CHECK(dc != NULL);
    HFONT font = CreateFontW(-24, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, L"Arial");
    CHECK(font != NULL);
    HGDIOBJ prev_font = SelectObject(dc, font);
    CHECK(prev_font != NULL);

    ULONG ri[6] = { 24, 0, 0, 0, 0, 0 };
    CHECK(GetFontRealizationInfo(dc, ri));
    CHECK(ri[3] != 0);

    FontObj64 fo;
    memset(&fo, 0, sizeof(fo));
    fo.iFile = (ULONG_PTR)ri[3];
    fo.sizLogResPpi.cx = 96;
    fo.sizLogResPpi.cy = 96;
    fo.ulStyleSize = 18;

    ULONG cj_sfnt = 0;
    const BYTE *sfnt = (const BYTE *)NtGdiFONTOBJ_pvTrueTypeFontFile(&fo, &cj_sfnt);
    CHECK(sfnt != NULL && cj_sfnt >= 128);

    /* 1. NtGdiFONTOBJ_pifi + NtGdiFONTOBJ_pQueryGlyphAttrs + NtGdiFONTOBJ_cGetGlyphs */
    {
        IfiMetrics64 *pifi = NtGdiFONTOBJ_pifi(&fo);
        CHECK(pifi != NULL);
        CHECK(NtGdiFONTOBJ_pifi(&fo) == pifi);
        CHECK(pifi->cjThis > sizeof(IfiMetrics64));
        CHECK(pifi->fwdUnitsPerEm > 0);
        CHECK(pifi->fwdWinAscender > 0);
        CHECK(pifi->dpwszFamilyName >= (LONG)sizeof(IfiMetrics64));
        const WCHAR *fam = (const WCHAR *)((const BYTE *)pifi + pifi->dpwszFamilyName);
        CHECK(fam[0] != 0);
        CHECK(NtGdiFONTOBJ_pifi(NULL) == NULL);

        /* Horizontal font returns NULL for FO_ATTR_MODE_ROTATE; vertical font returns real FD_GLYPHATTR. */
        CHECK(NtGdiFONTOBJ_pQueryGlyphAttrs(&fo, 1) == NULL);
        CHECK(NtGdiFONTOBJ_pQueryGlyphAttrs(&fo, 99) == NULL);
        FontObj64 fo_vert = fo;
        fo_vert.flFontType = 0x00800000u; /* FO_VERT_FACE */
        FdGlyphAttr64 *pattr = NtGdiFONTOBJ_pQueryGlyphAttrs(&fo_vert, 1);
        CHECK(pattr != NULL);
        CHECK(NtGdiFONTOBJ_pQueryGlyphAttrs(&fo_vert, 1) == pattr);
        CHECK(pattr->iMode == 1);
        CHECK(pattr->cGlyphs >= 64);
        CHECK(pattr->cjThis == 12u + (pattr->cGlyphs + 7u) / 8u);

        /* Resolve glyph ID for 'A' (U+0041) from pfdg. */
        FdGlyphSet64 *pfdg = NtGdiFONTOBJ_pfdg(&fo);
        CHECK(pfdg != NULL);
        ULONG gid_a = 0;
        for (ULONG r = 0; r < pfdg->cRuns; r++) {
            WcRun64 *run = &pfdg->awcrun[r];
            if (0x0041u >= run->wcLow && 0x0041u < (ULONG)run->wcLow + (ULONG)run->cGlyphs) {
                gid_a = run->phg[0x0041u - run->wcLow];
                break;
            }
        }
        CHECK(gid_a > 0 && gid_a < pattr->cGlyphs);
        CHECK(((pattr->aGlyphAttr[gid_a / 8] >> (7 - (gid_a % 8))) & 1u) == 1u);

        /* FO_GLYPHBITS (1) with unaligned ppvGlyph */
        BYTE raw_out[16];
        memset(raw_out, 0, sizeof(raw_out));
        CHECK(NtGdiFONTOBJ_cGetGlyphs(&fo, 1, 1, &gid_a, (PVOID *)(raw_out + 1)) == 1);
        GlyphData64 *pgd = NULL;
        memcpy(&pgd, raw_out + 1, sizeof(pgd));
        CHECK(pgd != NULL);
        CHECK(pgd->hg == gid_a);
        CHECK(pgd->fxD > 0);
        CHECK(pgd->ptqDx == ((int64_t)pgd->fxD << 32));
        GlyphBits64 *pgb = (GlyphBits64 *)pgd->gdf;
        CHECK(pgb != NULL && pgb->sizlBitmap.cx > 0 && pgb->sizlBitmap.cy > 0);
        ULONG gb_len = (ULONG)((pgb->sizlBitmap.cx + 7) / 8) * (ULONG)pgb->sizlBitmap.cy;
        int any_lit = 0;
        for (ULONG i = 0; i < gb_len; i++) {
            if (pgb->aj[i] != 0) {
                any_lit = 1;
                break;
            }
        }
        CHECK(any_lit);

        /* FO_PATHOBJ (2) returns live PATHOBJ compatible with NtGdiPATHOBJ_*. */
        PVOID pv_path = NULL;
        CHECK(NtGdiFONTOBJ_cGetGlyphs(&fo, 2, 1, &gid_a, &pv_path) == 1);
        GlyphData64 *pgd_path = (GlyphData64 *)pv_path;
        CHECK(pgd_path != NULL && pgd_path->hg == gid_a && pgd_path->gdf != NULL);
        RECTL bnd;
        memset(&bnd, 0, sizeof(bnd));
        NtGdiPATHOBJ_vGetBounds(pgd_path->gdf, &bnd);
        CHECK(bnd.right > bnd.left && bnd.bottom > bnd.top);
        NtGdiPATHOBJ_vEnumStart(pgd_path->gdf);
        ULONG total_pts = 0;
        for (;;) {
            PathData64 pd;
            memset(&pd, 0, sizeof(pd));
            BOOL more = NtGdiPATHOBJ_bEnum(pgd_path->gdf, &pd);
            if (pd.count > 0) {
                CHECK(pd.points != NULL);
                total_pts += pd.count;
            }
            if (!more) {
                break;
            }
        }
        CHECK(total_pts >= 4);

        /* Negative checks */
        ULONG bad_hg = pattr->cGlyphs + 100u;
        CHECK(NtGdiFONTOBJ_cGetGlyphs(&fo, 99, 1, &gid_a, &pv_path) == 0);
        CHECK(NtGdiFONTOBJ_cGetGlyphs(&fo, 1, 0, &gid_a, &pv_path) == 0);
        CHECK(NtGdiFONTOBJ_cGetGlyphs(&fo, 1, 1, &bad_hg, &pv_path) == 0);
        CHECK(NtGdiFONTOBJ_cGetGlyphs(&fo, 1, 1, &gid_a, NULL) == 0);
    }

    /* 2. NtGdiAddInitialFonts + NtGdiSetFontEnumeration / gdi32!SetFontEnumeration + Cookie */
    {
        CHECK(NtGdiAddInitialFonts());

        ULONG orig = NtGdiSetFontEnumeration(1);
        CHECK(orig != 0xFFFFFFFFu);
        CHECK(SetFontEnumeration(0) == 1);
        CHECK(NtGdiSetFontEnumeration(0x80000000u) == 0xFFFFFFFFu);
        CHECK(SetFontEnumeration(0x80000000u) == 0xFFFFFFFFu);
        CHECK(NtGdiSetFontEnumeration(orig) == 0);

        uint64_t c0 = NtGdiGetPublicFontTableChangeCookie();
        CHECK(c0 >= 1);
        DWORD num_fonts = 0;
        HANDLE hmem = AddFontMemResourceEx((PVOID)sfnt, cj_sfnt, NULL, &num_fonts);
        CHECK(hmem != NULL && num_fonts >= 1);
        uint64_t c1 = NtGdiGetPublicFontTableChangeCookie();
        CHECK(c1 > c0);
        CHECK(RemoveFontMemResourceEx(hmem));
        uint64_t c2 = NtGdiGetPublicFontTableChangeCookie();
        CHECK(c2 > c1);
    }

    /* 3. NtGdiGetStringBitmapW */
    {
        static const WCHAR sample[] = L"Hi";
        UINT needed = NtGdiGetStringBitmapW(dc, sample, 2, NULL, 0);
        CHECK(needed > 8);
        BYTE *raw = (BYTE *)malloc(needed + 2);
        CHECK(raw != NULL);
        memset(raw, 0xAA, needed + 2);
        CHECK(NtGdiGetStringBitmapW(dc, sample, 2, raw + 1, needed - 1) == 0);
        CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);
        CHECK(NtGdiGetStringBitmapW(dc, sample, 2, raw + 1, needed) == needed);
        StringBitmapHdr64 hdr;
        memcpy(&hdr, raw + 1, sizeof(hdr));
        CHECK(hdr.uiWidth > 0 && hdr.uiHeight > 0);
        int any_bit = 0;
        for (UINT i = 8; i < needed; i++) {
            if (raw[1 + i] != 0) {
                any_bit = 1;
                break;
            }
        }
        CHECK(any_bit);
        CHECK(raw[0] == 0xAA && raw[1 + needed] == 0xAA);
        free(raw);

        CHECK(NtGdiGetStringBitmapW(NULL, sample, 2, NULL, 0) == 0);
        CHECK(NtGdiGetStringBitmapW(dc, sample, 0, NULL, 0) == 0);
    }

    /* 4. NtGdiEnableEudc + EnableEUDC + NtGdiEudcLoadUnloadLink + Timestamp + QueryFontAssocInfo */
    {
        CHECK(NtGdiEnableEudc(FALSE));
        CHECK(NtGdiQueryFontAssocInfo(dc) == 0);
        CHECK(EnableEUDC(TRUE));
        CHECK(NtGdiQueryFontAssocInfo(dc) != 0);
        CHECK(NtGdiQueryFontAssocInfo(NULL) == 0);

        WCHAR tmp_dir[MAX_PATH];
        DWORD dir_len = GetTempPathW(MAX_PATH, tmp_dir);
        CHECK(dir_len > 0 && dir_len < MAX_PATH - 32);
        WCHAR ttf_path[MAX_PATH];
        wcscpy(ttf_path, tmp_dir);
        wcscat(ttf_path, L"zero_winddi_eudc.ttf");

        HANDLE fh = CreateFileW(ttf_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(fh != INVALID_HANDLE_VALUE);
        DWORD written = 0;
        CHECK(WriteFile(fh, sfnt, cj_sfnt, &written, NULL) && written == cj_sfnt);
        CHECK(CloseHandle(fh));

        static const WCHAR base_face[] = L"Arial";
        UINT base_cwc = 5;
        UINT path_cwc = (UINT)wcslen(ttf_path);

        ULONG ts0 = NtGdiGetEudcTimeStampEx(NULL, 0, TRUE);
        CHECK(ts0 >= 1);
        CHECK(NtGdiEudcLoadUnloadLink(base_face, base_cwc, ttf_path, path_cwc, 0, 2, TRUE));
        ULONG ts1 = NtGdiGetEudcTimeStampEx(NULL, 0, TRUE);
        CHECK(ts1 > ts0);
        CHECK(NtGdiGetEudcTimeStampEx(base_face, base_cwc, FALSE) == ts1);
        CHECK((NtGdiQueryFontAssocInfo(dc) & 0x0010u) != 0);

        /* Negative checks */
        CHECK(!NtGdiEudcLoadUnloadLink(NULL, 0, ttf_path, path_cwc, 0, 2, TRUE));
        CHECK(!NtGdiEudcLoadUnloadLink(base_face, base_cwc, ttf_path, path_cwc, -1, 2, TRUE));
        CHECK(!NtGdiEudcLoadUnloadLink(base_face, base_cwc, ttf_path, path_cwc, 0, 99, TRUE));

        CHECK(NtGdiEudcLoadUnloadLink(base_face, base_cwc, ttf_path, path_cwc, 0, 2, FALSE));
        ULONG ts2 = NtGdiGetEudcTimeStampEx(NULL, 0, TRUE);
        CHECK(ts2 > ts1);
        CHECK(!NtGdiEudcLoadUnloadLink(base_face, base_cwc, ttf_path, path_cwc, 0, 2, FALSE));

        DeleteFileW(ttf_path);
    }

    /* 5. NtGdiGetEmbUFI + NtGdiAddEmbFontToDC + NtGdiGetEmbedFonts + NtGdiChangeGhostFont */
    {
        ULONG before = NtGdiGetEmbedFonts();
        UniversalFontId64 ufi = { 0, 0 };
        ULONG_PTR emb_id = 0;
        CHECK(NtGdiGetEmbUFI(dc, &ufi, NULL, NULL, NULL, NULL, &emb_id));
        CHECK(ufi.CheckSum != 0 && emb_id != 0);

        HDC dc2 = CreateCompatibleDC(NULL);
        CHECK(dc2 != NULL);
        CHECK(NtGdiAddEmbFontToDC(dc2, &emb_id));
        CHECK(NtGdiGetEmbedFonts() >= before + 1);

        CHECK(NtGdiChangeGhostFont(&emb_id, TRUE));
        ULONG with_ghost = NtGdiGetEmbedFonts();
        CHECK(with_ghost >= before + 2);
        CHECK(NtGdiChangeGhostFont(&emb_id, FALSE));
        CHECK(NtGdiGetEmbedFonts() == with_ghost - 1);
        CHECK(!NtGdiChangeGhostFont(&emb_id, FALSE));

        ULONG_PTR bogus = 0xDEADBEEFu;
        CHECK(!NtGdiAddEmbFontToDC(dc2, &bogus));
        CHECK(!NtGdiAddEmbFontToDC(NULL, &emb_id));
        CHECK(!NtGdiChangeGhostFont(&bogus, TRUE));
        CHECK(DeleteDC(dc2));
    }

    /* 6. NtGdiGetMonitorID (byte-sized buffer + unaligned output) */
    {
        BYTE raw_mon[130];
        memset(raw_mon, 0, sizeof(raw_mon));
        CHECK(!NtGdiGetMonitorID(NULL, 128, (LPWSTR)(raw_mon + 1)));
        CHECK(!NtGdiGetMonitorID(dc, 4, (LPWSTR)(raw_mon + 1)));
        CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);
        CHECK(NtGdiGetMonitorID(dc, 128, (LPWSTR)(raw_mon + 1)));
        WCHAR mon_id[64];
        memcpy(mon_id, raw_mon + 1, sizeof(mon_id));
        CHECK(wcsncmp(mon_id, L"MONITOR\\", 8) == 0);
    }

    /* 7. NtGdiSetPUMPDOBJ (per-thread HUMPD store/swap/query + pbWOW64 == FALSE) */
    {
        ULONG_PTR prev_h = 0;
        BOOL wow64 = TRUE;
        CHECK(NtGdiSetPUMPDOBJ(0x11223344u, TRUE, &prev_h, &wow64));
        CHECK(wow64 == FALSE);

        ULONG_PTR cur = 0;
        wow64 = TRUE;
        CHECK(NtGdiSetPUMPDOBJ(0, FALSE, &cur, &wow64));
        CHECK(cur == 0x11223344u && wow64 == FALSE);

        CHECK(NtGdiSetPUMPDOBJ(0, TRUE, &cur, NULL));
        CHECK(cur == 0x11223344u);
        CHECK(NtGdiSetPUMPDOBJ(0, FALSE, &cur, NULL));
        CHECK(cur == 0);
    }

    CHECK(SelectObject(dc, prev_font) == font);
    CHECK(DeleteObject(font));
    CHECK(DeleteDC(dc));

    puts("PASS zero_winddi");
    return 0;
}
