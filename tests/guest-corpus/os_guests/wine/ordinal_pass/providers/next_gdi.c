// Win64 guest exercising next-batch verified NtGdi* syscalls in win32u.dll:
// NtGdiEngAssociateSurface, NtGdiEngCheckAbort, NtGdiAddRemoteMMInstanceToDC,
// NtGdiFONTOBJ_vGetInfo, NtGdiFONTOBJ_pxoGetXform, NtGdiXFORMOBJ_iGetXform,
// NtGdiXFORMOBJ_bApplyXform, NtGdiFONTOBJ_pvTrueTypeFontFile,
// NtGdiFONTOBJ_cGetAllGlyphHandles, and NtGdiFONTOBJ_pfdg.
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
_Static_assert(offsetof(SurfObj64, hdev) == 24, "SURFOBJ.hdev");

typedef struct {
    ULONG CheckSum;
    ULONG Index;
} UniversalFontId64;
_Static_assert(sizeof(UniversalFontId64) == 8, "Win64 UNIVERSAL_FONT_ID");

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
_Static_assert(offsetof(FontObj64, iFile) == 24, "FONTOBJ.iFile");
_Static_assert(offsetof(FontObj64, ulStyleSize) == 40, "FONTOBJ.ulStyleSize");

typedef struct {
    ULONG cjThis;
    ULONG flCaps;
    ULONG cGlyphsSupported;
    ULONG cjMaxGlyph1;
    ULONG cjMaxGlyph4;
    ULONG cjMaxGlyph8;
    ULONG cjMaxGlyph32;
} FontInfo64;
_Static_assert(sizeof(FontInfo64) == 28, "Win64 FONTINFO");

typedef struct {
    float eM11;
    float eM12;
    float eM21;
    float eM22;
    float eDx;
    float eDy;
} XFormL64;
_Static_assert(sizeof(XFormL64) == 24, "Win64 XFORML");

typedef struct {
    WCHAR   wcLow;
    USHORT  cGlyphs;
    ULONG   pad;
    ULONG  *phg;
} WcRun64;
_Static_assert(sizeof(WcRun64) == 16, "Win64 WCRUN");
_Static_assert(offsetof(WcRun64, phg) == 8, "WCRUN.phg");

typedef struct {
    ULONG   cjThis;
    ULONG   flAccel;
    ULONG   cGlyphsSupported;
    ULONG   cRuns;
    WcRun64 awcrun[1];
} FdGlyphSet64;
_Static_assert(offsetof(FdGlyphSet64, awcrun) == 16, "FD_GLYPHSET.awcrun");

typedef ULONG_PTR (WINAPI *pfnEngCreateBitmap)(SIZE, LONG, ULONG, ULONG, PVOID);
typedef ULONG_PTR (WINAPI *pfnEngCreateDeviceSurface)(ULONG_PTR, SIZE, ULONG);
typedef SurfObj64 *(WINAPI *pfnEngLockSurface)(ULONG_PTR);
typedef VOID      (WINAPI *pfnEngUnlockSurface)(SurfObj64 *);
typedef BOOL      (WINAPI *pfnEngDeleteSurface)(ULONG_PTR);
typedef BOOL      (WINAPI *pfnEngAssociateSurface)(ULONG_PTR, ULONG_PTR, ULONG);
typedef BOOL      (WINAPI *pfnEngCheckAbort)(SurfObj64 *);

typedef BOOL (WINAPI *pfnGetUFI)(HDC, UniversalFontId64 *, PVOID, ULONG *, ULONG *, ULONG *);
typedef INT  (WINAPI *pfnQueryFonts)(UniversalFontId64 *, ULONG, LARGE_INTEGER *);
typedef BOOL (WINAPI *pfnAddRemoteMMInstanceToDC)(HDC, const void *, ULONG);

typedef VOID         (WINAPI *pfnFontObjGetInfo)(const FontObj64 *, ULONG, void *);
typedef PVOID        (WINAPI *pfnFontObjGetXform)(const FontObj64 *);
typedef ULONG        (WINAPI *pfnXFormObjGetXform)(const void *, XFormL64 *);
typedef BOOL         (WINAPI *pfnXFormObjApplyXform)(const void *, ULONG, ULONG, const void *, void *);
typedef PVOID        (WINAPI *pfnFontObjTrueTypeFile)(const FontObj64 *, ULONG *);
typedef ULONG        (WINAPI *pfnFontObjAllGlyphs)(const FontObj64 *, ULONG *);
typedef FdGlyphSet64 *(WINAPI *pfnFontObjPfdg)(const FontObj64 *);

typedef BOOL (WINAPI *pfnGetFontRealizationInfo)(HDC, ULONG *);

static volatile int g_abort_calls = 0;
static volatile BOOL g_abort_allow = TRUE;

static BOOL CALLBACK test_abort_proc(HDC hdc, int code) {
    (void)hdc;
    (void)code;
    g_abort_calls++;
    return g_abort_allow;
}

static int abs_i32(int v) {
    return v < 0 ? -v : v;
}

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
    BIND(w32u, NtGdiEngAssociateSurface, pfnEngAssociateSurface);
    BIND(w32u, NtGdiEngCheckAbort, pfnEngCheckAbort);

    BIND(w32u, NtGdiGetUFI, pfnGetUFI);
    BIND(w32u, NtGdiQueryFonts, pfnQueryFonts);
    BIND(w32u, NtGdiAddRemoteMMInstanceToDC, pfnAddRemoteMMInstanceToDC);

    BIND(w32u, NtGdiFONTOBJ_vGetInfo, pfnFontObjGetInfo);
    BIND(w32u, NtGdiFONTOBJ_pxoGetXform, pfnFontObjGetXform);
    BIND(w32u, NtGdiXFORMOBJ_iGetXform, pfnXFormObjGetXform);
    BIND(w32u, NtGdiXFORMOBJ_bApplyXform, pfnXFormObjApplyXform);
    BIND(w32u, NtGdiFONTOBJ_pvTrueTypeFontFile, pfnFontObjTrueTypeFile);
    BIND(w32u, NtGdiFONTOBJ_cGetAllGlyphHandles, pfnFontObjAllGlyphs);
    BIND(w32u, NtGdiFONTOBJ_pfdg, pfnFontObjPfdg);

    BIND(gdi, GetFontRealizationInfo, pfnGetFontRealizationInfo);

    /* 1. NtGdiEngAssociateSurface + NtGdiEngCheckAbort */
    {
        CHECK(!NtGdiEngAssociateSurface(0, 0x1000, 0));
        CHECK(!NtGdiEngAssociateSurface(0xdeadbeefu, 0x1000, 1));
        CHECK(!NtGdiEngCheckAbort(NULL));

        SIZE sz = { 8, 8 };
        ULONG_PTR hsurf = NtGdiEngCreateBitmap(sz, 32, 6, 1, NULL);
        CHECK(hsurf != 0);
        SurfObj64 *pso = NtGdiEngLockSurface(hsurf);
        CHECK(pso != NULL);
        CHECK(pso->hdev == 0);
        CHECK(!NtGdiEngCheckAbort(pso));

        /* Reject unsupported hook flags outside HOOK_FLAGS (0x0003b5ff). */
        CHECK(!NtGdiEngAssociateSurface(hsurf, 0x1234, 0x00000200u));
        CHECK(!NtGdiEngAssociateSurface(hsurf, 0x1234, 0x80000000u));
        CHECK(pso->hdev == 0);

        /* Valid associate updates locked SURFOBJ.hdev immediately. */
        CHECK(NtGdiEngAssociateSurface(hsurf, 0x2468, 0x00000009u));
        CHECK(pso->hdev == 0x2468);
        CHECK(NtGdiEngAssociateSurface(hsurf, 0, 0));
        CHECK(pso->hdev == 0);

        /* Device surface association. */
        ULONG_PTR hdev_surf = NtGdiEngCreateDeviceSurface(0x5555, sz, 6);
        CHECK(hdev_surf != 0);
        CHECK(NtGdiEngAssociateSurface(hdev_surf, 0x7777, 0x0003b5ffu));
        SurfObj64 *dev_pso = NtGdiEngLockSurface(hdev_surf);
        CHECK(dev_pso != NULL && dev_pso->hdev == 0x7777);
        NtGdiEngUnlockSurface(dev_pso);
        CHECK(NtGdiEngDeleteSurface(hdev_surf));

        /* Real virtual printer DC job abort tracking via AbortDoc and SetAbortProc. */
        HDC prn = CreateDCW(NULL, L"Microsoft Print to PDF", NULL, NULL);
        CHECK(prn != NULL);
        CHECK(NtGdiEngAssociateSurface(hsurf, (ULONG_PTR)prn, 0));
        CHECK(pso->hdev == (ULONG_PTR)prn);
        CHECK(!NtGdiEngCheckAbort(pso));

        DOCINFOW di;
        memset(&di, 0, sizeof(di));
        di.cbSize = sizeof(di);
        CHECK(StartDocW(prn, &di) > 0);
        CHECK(!NtGdiEngCheckAbort(pso));
        CHECK(AbortDoc(prn) > 0);
        CHECK(NtGdiEngCheckAbort(pso));

        /* Fresh StartDoc resets abort flag; SetAbortProc drives EngCheckAbort. */
        g_abort_calls = 0;
        g_abort_allow = TRUE;
        CHECK(SetAbortProc(prn, test_abort_proc) > 0);
        CHECK(StartDocW(prn, &di) > 0);
        int calls_after_start = g_abort_calls;
        CHECK(calls_after_start >= 1);
        CHECK(!NtGdiEngCheckAbort(pso));
        CHECK(g_abort_calls == calls_after_start + 1);
        g_abort_allow = FALSE;
        CHECK(NtGdiEngCheckAbort(pso));
        CHECK(g_abort_calls == calls_after_start + 2);
        CHECK(EndDoc(prn) > 0);

        CHECK(DeleteDC(prn));
        NtGdiEngUnlockSurface(pso);
        CHECK(NtGdiEngDeleteSurface(hsurf));
    }

    /* 2. NtGdiAddRemoteMMInstanceToDC */
    {
        HDC dc = CreateCompatibleDC(NULL);
        CHECK(dc != NULL);
        UniversalFontId64 base_ufi = { 0, 0 };
        CHECK(NtGdiGetUFI(dc, &base_ufi, NULL, NULL, NULL, NULL));
        CHECK(base_ufi.CheckSum != 0);

        INT before = NtGdiQueryFonts(NULL, 0, NULL);
        CHECK(before >= 1);

        BYTE raw_ddv[29];
        memset(raw_ddv, 0, sizeof(raw_ddv));
        BYTE *ddv = raw_ddv + 1; /* unaligned */
        ULONG stamp = 0x08007664u; /* STAMP_DESIGNVECTOR */
        ULONG num_axes = 2;
        LONG axis0 = 400;
        LONG axis1 = 100;
        memcpy(ddv + 0, &base_ufi, 8);
        memcpy(ddv + 8, &stamp, 4);
        memcpy(ddv + 12, &num_axes, 4);
        memcpy(ddv + 16, &axis0, 4);
        memcpy(ddv + 20, &axis1, 4);

        CHECK(NtGdiAddRemoteMMInstanceToDC(dc, ddv, 24));
        INT after = NtGdiQueryFonts(NULL, 0, NULL);
        CHECK(after >= before + 1);

        /* Negative validation: null DC, truncated cjDDV, bad stamp, >16 axes, unknown UFI. */
        CHECK(!NtGdiAddRemoteMMInstanceToDC(NULL, ddv, 24));
        CHECK(!NtGdiAddRemoteMMInstanceToDC(dc, ddv, 20));
        CHECK(!NtGdiAddRemoteMMInstanceToDC(dc, ddv, 12));
        ULONG bad_stamp = 0x12345678u;
        memcpy(ddv + 8, &bad_stamp, 4);
        CHECK(!NtGdiAddRemoteMMInstanceToDC(dc, ddv, 24));
        memcpy(ddv + 8, &stamp, 4);
        ULONG too_many = 17;
        memcpy(ddv + 12, &too_many, 4);
        CHECK(!NtGdiAddRemoteMMInstanceToDC(dc, ddv, 24));
        memcpy(ddv + 12, &num_axes, 4);
        UniversalFontId64 unknown_ufi = { 0xDEADC0DEu, 77 };
        memcpy(ddv + 0, &unknown_ufi, 8);
        CHECK(!NtGdiAddRemoteMMInstanceToDC(dc, ddv, 24));

        CHECK(DeleteDC(dc));
    }

    /* 3. NtGdiFONTOBJ_* + NtGdiXFORMOBJ_* */
    {
        HDC dc = CreateCompatibleDC(NULL);
        CHECK(dc != NULL);
        HFONT font = CreateFontW(-24, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, L"Arial");
        CHECK(font != NULL);
        HGDIOBJ prev = SelectObject(dc, font);
        CHECK(prev != NULL);

        ULONG ri[6] = { 24, 0, 0, 0, 0, 0 };
        CHECK(GetFontRealizationInfo(dc, ri));
        CHECK(ri[3] != 0);

        FontObj64 fo;
        memset(&fo, 0, sizeof(fo));
        fo.iFile = (ULONG_PTR)ri[3];
        fo.sizLogResPpi.cx = 96;
        fo.sizLogResPpi.cy = 96;
        fo.ulStyleSize = 18;

        /* pvTrueTypeFontFile */
        ULONG cj_file = 0;
        const BYTE *sfnt = (const BYTE *)NtGdiFONTOBJ_pvTrueTypeFontFile(&fo, &cj_file);
        CHECK(sfnt != NULL && cj_file >= 128);
        BOOL valid_magic =
            (sfnt[0] == 0x00 && sfnt[1] == 0x01 && sfnt[2] == 0x00 && sfnt[3] == 0x00) ||
            (sfnt[0] == 'O' && sfnt[1] == 'T' && sfnt[2] == 'T' && sfnt[3] == 'O') ||
            (sfnt[0] == 't' && sfnt[1] == 't' && sfnt[2] == 'c' && sfnt[3] == 'f') ||
            (sfnt[0] == 't' && sfnt[1] == 'r' && sfnt[2] == 'u' && sfnt[3] == 'e');
        CHECK(valid_magic);
        CHECK(NtGdiFONTOBJ_pvTrueTypeFontFile(&fo, NULL) == NULL);

        /* cGetAllGlyphHandles */
        ULONG total_glyphs = NtGdiFONTOBJ_cGetAllGlyphHandles(&fo, NULL);
        CHECK(total_glyphs >= 64);
        ULONG *gids = (ULONG *)malloc(total_glyphs * sizeof(ULONG));
        CHECK(gids != NULL);
        CHECK(NtGdiFONTOBJ_cGetAllGlyphHandles(&fo, gids) == total_glyphs);
        CHECK(gids[0] == 0 && gids[1] == 1 && gids[total_glyphs - 1] == total_glyphs - 1);
        free(gids);

        /* vGetInfo (unaligned + guard bytes) */
        BYTE raw_fi[32];
        memset(raw_fi, 0xAB, sizeof(raw_fi));
        NtGdiFONTOBJ_vGetInfo(&fo, sizeof(FontInfo64), raw_fi + 1);
        FontInfo64 fi;
        memcpy(&fi, raw_fi + 1, sizeof(fi));
        CHECK(fi.cjThis == sizeof(FontInfo64));
        CHECK(fi.flCaps == 2); /* FO_OUTLINE_CAPABLE */
        CHECK(fi.cGlyphsSupported == total_glyphs);
        CHECK(fi.cjMaxGlyph1 >= 16);
        CHECK(fi.cjMaxGlyph4 >= fi.cjMaxGlyph1);
        CHECK(fi.cjMaxGlyph8 >= fi.cjMaxGlyph4);
        CHECK(fi.cjMaxGlyph32 >= fi.cjMaxGlyph8);
        CHECK(raw_fi[0] == 0xAB && raw_fi[1 + sizeof(FontInfo64)] == 0xAB);

        /* pfdg (real SFNT cmap WCRUNs) */
        FdGlyphSet64 *pfdg = NtGdiFONTOBJ_pfdg(&fo);
        CHECK(pfdg != NULL);
        CHECK(pfdg->cRuns >= 1 && pfdg->cGlyphsSupported >= 26);
        CHECK(pfdg->cjThis >= 16u + pfdg->cRuns * 16u + pfdg->cGlyphsSupported * 4u);
        ULONG gid_a = 0;
        for (ULONG r = 0; r < pfdg->cRuns; r++) {
            WcRun64 *run = &pfdg->awcrun[r];
            CHECK(run->phg != NULL);
            if (0x0041u >= run->wcLow && 0x0041u < (ULONG)run->wcLow + (ULONG)run->cGlyphs) {
                gid_a = run->phg[0x0041u - run->wcLow];
                break;
            }
        }
        CHECK(gid_a > 0 && gid_a < total_glyphs);

        /* pxoGetXform + XFORMOBJ_iGetXform + XFORMOBJ_bApplyXform */
        PVOID pxo = NtGdiFONTOBJ_pxoGetXform(&fo);
        CHECK(pxo != NULL);
        CHECK(NtGdiFONTOBJ_pxoGetXform(&fo) == pxo);

        BYTE raw_xf[26];
        memset(raw_xf, 0, sizeof(raw_xf));
        ULONG hint = NtGdiXFORMOBJ_iGetXform(pxo, (XFormL64 *)(raw_xf + 1));
        CHECK(hint == NtGdiXFORMOBJ_iGetXform(pxo, NULL));
        CHECK(hint <= 3);
        XFormL64 xf;
        memcpy(&xf, raw_xf + 1, sizeof(xf));
        CHECK(xf.eM11 > 0.0f && xf.eM22 > 0.0f && xf.eM12 == 0.0f && xf.eM21 == 0.0f);

        POINTL pts_in[2] = { { 1000, 500 }, { -2000, 1500 } };
        POINTL pts_fx[2] = { { 0, 0 }, { 0, 0 } };
        POINTL pts_back[2] = { { 0, 0 }, { 0, 0 } };
        CHECK(NtGdiXFORMOBJ_bApplyXform(pxo, 2 /* XF_LTOFX */, 2, pts_in, pts_fx));
        CHECK(NtGdiXFORMOBJ_bApplyXform(pxo, 3 /* XF_INV_FXTOL */, 2, pts_fx, pts_back));
        CHECK(abs_i32(pts_back[0].x - pts_in[0].x) <= 8);
        CHECK(abs_i32(pts_back[0].y - pts_in[0].y) <= 8);
        CHECK(abs_i32(pts_back[1].x - pts_in[1].x) <= 8);
        CHECK(abs_i32(pts_back[1].y - pts_in[1].y) <= 8);

        /* In-place XF_LTOL + XF_INV_LTOL */
        POINTL inplace[1] = { { 2048, -1024 } };
        CHECK(NtGdiXFORMOBJ_bApplyXform(pxo, 0 /* XF_LTOL */, 1, inplace, inplace));
        CHECK(NtGdiXFORMOBJ_bApplyXform(pxo, 1 /* XF_INV_LTOL */, 1, inplace, inplace));
        CHECK(abs_i32(inplace[0].x - 2048) <= 128);
        CHECK(abs_i32(inplace[0].y + 1024) <= 128);

        /* Rotated font yields GX_GENERAL (3) */
        HFONT rot = CreateFontW(-24, 0, 900, 900, 400, 0, 0, 0, 0, 0, 0, 0, 0, L"Arial");
        CHECK(rot != NULL);
        FontObj64 fo_rot;
        memset(&fo_rot, 0, sizeof(fo_rot));
        fo_rot.iFile = (ULONG_PTR)rot;
        PVOID pxo_rot = NtGdiFONTOBJ_pxoGetXform(&fo_rot);
        CHECK(pxo_rot != NULL);
        XFormL64 xf_rot;
        CHECK(NtGdiXFORMOBJ_iGetXform(pxo_rot, &xf_rot) == 3); /* GX_GENERAL */
        CHECK(xf_rot.eM11 == 0.0f && xf_rot.eM12 != 0.0f);

        /* Negative validation */
        FontObj64 bogus_fo;
        memset(&bogus_fo, 0, sizeof(bogus_fo));
        CHECK(NtGdiFONTOBJ_pxoGetXform(&bogus_fo) == NULL);
        CHECK(NtGdiFONTOBJ_pfdg(&bogus_fo) == NULL);
        CHECK(NtGdiFONTOBJ_cGetAllGlyphHandles(&bogus_fo, NULL) == 0);
        CHECK(NtGdiFONTOBJ_pvTrueTypeFontFile(&bogus_fo, &cj_file) == NULL);

        ULONG dummy_xo = 0;
        CHECK(NtGdiXFORMOBJ_iGetXform(NULL, &xf_rot) == 0xFFFFFFFFu);
        CHECK(NtGdiXFORMOBJ_iGetXform(&dummy_xo, &xf_rot) == 0xFFFFFFFFu);
        CHECK(!NtGdiXFORMOBJ_bApplyXform(pxo, 99, 1, pts_in, pts_back));
        CHECK(!NtGdiXFORMOBJ_bApplyXform(&dummy_xo, 0, 1, pts_in, pts_back));

        CHECK(SelectObject(dc, prev) == font);
        CHECK(DeleteObject(rot));
        CHECK(DeleteObject(font));
        CHECK(DeleteDC(dc));
    }

    puts("PASS next_gdi");
    return 0;
}
