// Dynamic Win64 guest test for WS03 SP2 x64 verified guest-local msctf.dll export:
//   TF_GetLangIcon (msctf.dll/45D6CC809f000, PDB 9D1D20A415244E3CB8544D17525F91EA2,
//   RVA 0x5a1c0..0x5a257: HICON WINAPI TF_GetLangIcon(LANGID, PWSTR, UINT)).
// Verifies psz == NULL skipping assembly lookup, non-NULL psz writing leading
// NUL (0x5a1e6) even for cch == 0 / unregistered / zero LANGID / cch > STRSAFE_MAX_CCH,
// EnsureAssemblyList (mlng.rs + profiles), localized GetLocaleInfoW(2) name &
// "Unknown Language" fallback, unconditional InatCreateIcon tail-call rendering
// genuine GDI highlight/text DrawTextA(0x25) 2-byte abbreviation ("EN"/"DE"/"FR"/"??")
// small icons with black 1-bpp mask + pixel readback + DrawIconEx + DestroyIcon,
// handle/profile/RCX-width/buffer alias checks, truncation boundaries, and
// odd-aligned & 16 KiB guard-page & read-only & heap OutputSpan boundaries.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name)                                        \
    type p##name = (type)(void *)GetProcAddress((lib), #name);      \
    CHECK(p##name != NULL)

#define LANG447_LOCALE_SLANGUAGE       0x00000002u
#define LANG447_SM_CXSMICON            49
#define LANG447_SM_CYSMICON            50
#define LANG447_COLOR_HIGHLIGHT        13
#define LANG447_COLOR_HIGHLIGHTTEXT    14
#define LANG447_DI_NORMAL              0x0003u
#define LANG447_PAGE_STRIDE            0x4000u

typedef HICON   (WINAPI *fn_TF_GetLangIcon)(WORD, PWSTR, UINT);
typedef HICON   (WINAPI *fn_TF_GetLangIconRaw)(ULONG_PTR, PWSTR, UINT);
typedef HRESULT (WINAPI *fn_TF_InitMlngInfo)(void);
typedef INT     (WINAPI *fn_TF_MlngInfoCount)(void);
typedef HRESULT (WINAPI *fn_TF_InvalidAssemblyListCache)(void);
typedef HRESULT (WINAPI *fn_TF_CreateInputProcessorProfiles)(void **);

typedef BOOL    (WINAPI *fn_GetIconInfo)(HICON, PICONINFO);
typedef BOOL    (WINAPI *fn_DestroyIcon)(HICON);
typedef int     (WINAPI *fn_GetSystemMetrics)(int);
typedef DWORD   (WINAPI *fn_GetSysColor)(int);
typedef int     (WINAPI *fn_FillRect)(HDC, const RECT *, HBRUSH);
typedef BOOL    (WINAPI *fn_DrawIconEx)(HDC, int, int, HICON, int, int, UINT, HBRUSH, UINT);
typedef HDC     (WINAPI *fn_GetDC)(HWND);
typedef int     (WINAPI *fn_ReleaseDC)(HWND, HDC);

typedef HDC     (WINAPI *fn_CreateCompatibleDC)(HDC);
typedef HBITMAP (WINAPI *fn_CreateCompatibleBitmap)(HDC, int, int);
typedef HBRUSH  (WINAPI *fn_CreateSolidBrush)(COLORREF);
typedef HGDIOBJ (WINAPI *fn_SelectObject)(HDC, HGDIOBJ);
typedef BOOL    (WINAPI *fn_DeleteDC)(HDC);
typedef BOOL    (WINAPI *fn_DeleteObject)(HGDIOBJ);
typedef int     (WINAPI *fn_GetObjectW)(HGDIOBJ, int, LPVOID);
typedef LONG    (WINAPI *fn_GetBitmapBits)(HBITMAP, LONG, LPVOID);
typedef int     (WINAPI *fn_GetDIBits)(HDC, HBITMAP, UINT, UINT, LPVOID, LPBITMAPINFO, UINT);

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *, const GUID *, void **);
    ULONG   (WINAPI *AddRef)(void *);
    ULONG   (WINAPI *Release)(void *);
    HRESULT (WINAPI *Register)(void *, const GUID *);
    HRESULT (WINAPI *Unregister)(void *, const GUID *);
    HRESULT (WINAPI *AddLanguageProfile)(
        void *, const GUID *, WORD, const GUID *, const WCHAR *, ULONG, const WCHAR *, ULONG, ULONG);
    HRESULT (WINAPI *RemoveLanguageProfile)(void *, const GUID *, WORD, const GUID *);
    HRESULT (WINAPI *EnumInputProcessorInfo)(void *, void **);
    HRESULT (WINAPI *GetDefaultLanguageProfile)(void *, WORD, const GUID *, GUID *, GUID *);
    HRESULT (WINAPI *SetDefaultLanguageProfile)(void *, WORD, const GUID *, const GUID *);
    HRESULT (WINAPI *ActivateLanguageProfile)(void *, const GUID *, WORD, const GUID *);
    HRESULT (WINAPI *GetActiveLanguageProfile)(void *, const GUID *, WORD *, GUID *);
    HRESULT (WINAPI *GetLanguageProfileDescription)(void *, const GUID *, WORD, const GUID *, WCHAR **);
    HRESULT (WINAPI *GetCurrentLanguage)(void *, WORD *);
    HRESULT (WINAPI *ChangeCurrentLanguage)(void *, WORD);
    HRESULT (WINAPI *GetLanguageList)(void *, WORD **, ULONG *);
    HRESULT (WINAPI *EnumLanguageProfiles)(void *, WORD, void **);
    HRESULT (WINAPI *EnableLanguageProfile)(void *, const GUID *, WORD, const GUID *, BOOL);
    HRESULT (WINAPI *IsEnabledLanguageProfile)(void *, const GUID *, WORD, const GUID *, BOOL *);
    HRESULT (WINAPI *EnableLanguageProfileByDefault)(void *, const GUID *, WORD, const GUID *, BOOL);
    HRESULT (WINAPI *SubstituteKeyboardLayout)(void *, const GUID *, WORD, const GUID *, HKL);
} TfIppVtbl;
_Static_assert(sizeof(TfIppVtbl) == 21 * sizeof(void *), "ITfInputProcessorProfiles vtable size");

typedef struct {
    fn_GetIconInfo        GetIconInfo;
    fn_GetSystemMetrics   GetSystemMetrics;
    fn_CreateCompatibleDC CreateCompatibleDC;
    fn_DeleteDC           DeleteDC;
    fn_DeleteObject       DeleteObject;
    fn_GetObjectW         GetObjectW;
    fn_GetBitmapBits      GetBitmapBits;
    fn_GetDIBits          GetDIBits;
} GdiProbe;

static int colorref_matches_bgra(DWORD colorref, const BYTE *px) {
    BYTE r = (BYTE)(colorref & 0xFFu);
    BYTE g = (BYTE)((colorref >> 8) & 0xFFu);
    BYTE b = (BYTE)((colorref >> 16) & 0xFFu);
    return px[0] == b && px[1] == g && px[2] == r;
}

static int read_unaligned_wide(const BYTE *src, size_t cap_units, WCHAR *dst) {
    for (size_t i = 0; i < cap_units; i++) {
        WCHAR ch = 0;
        memcpy(&ch, src + i * 2u, sizeof(ch));
        dst[i] = ch;
        if (ch == 0) {
            return (int)i;
        }
    }
    dst[cap_units] = 0;
    return (int)cap_units;
}

static int verify_icon_readback(
    const GdiProbe *g,
    HICON hicon,
    int expect_w,
    int expect_h,
    BYTE *bgra_out,
    size_t bgra_cap
) {
    ICONINFO ii;
    memset(&ii, 0, sizeof(ii));
    CHECK(g->GetIconInfo(hicon, &ii) == TRUE);
    CHECK(ii.fIcon == TRUE);
    CHECK(ii.hbmMask != NULL && ii.hbmColor != NULL);

    BITMAP bm_color;
    BITMAP bm_mask;
    memset(&bm_color, 0, sizeof(bm_color));
    memset(&bm_mask, 0, sizeof(bm_mask));
    CHECK(g->GetObjectW(ii.hbmColor, (int)sizeof(bm_color), &bm_color) == (int)sizeof(bm_color));
    CHECK(g->GetObjectW(ii.hbmMask, (int)sizeof(bm_mask), &bm_mask) == (int)sizeof(bm_mask));
    CHECK(bm_color.bmWidth == expect_w && bm_color.bmHeight == expect_h);
    CHECK(bm_color.bmBitsPixel == 32);
    CHECK(bm_mask.bmWidth == expect_w && bm_mask.bmHeight == expect_h);
    CHECK(bm_mask.bmBitsPixel == 1);

    size_t mask_stride = (size_t)((expect_w + 15) / 16) * 2u;
    size_t mask_bytes = mask_stride * (size_t)expect_h;
    CHECK(mask_bytes <= 256u);
    BYTE mask_buf[256];
    memset(mask_buf, 0xFF, mask_bytes);
    CHECK(g->GetBitmapBits(ii.hbmMask, (LONG)mask_bytes, mask_buf) == (LONG)mask_bytes);
    for (size_t i = 0; i < mask_bytes; i++) {
        CHECK(mask_buf[i] == 0x00u);
    }

    size_t need_bgra = (size_t)expect_w * (size_t)expect_h * 4u;
    CHECK(need_bgra <= bgra_cap);

    HDC dc = g->CreateCompatibleDC(NULL);
    CHECK(dc != NULL);
    BITMAPINFO bmi;
    memset(&bmi, 0, sizeof(bmi));
    bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biWidth = expect_w;
    bmi.bmiHeader.biHeight = -expect_h;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;
    CHECK(g->GetDIBits(dc, ii.hbmColor, 0u, (UINT)expect_h, bgra_out, &bmi, DIB_RGB_COLORS) == expect_h);

    CHECK(g->DeleteDC(dc) == TRUE);
    CHECK(g->DeleteObject(ii.hbmMask) == TRUE);
    CHECK(g->DeleteObject(ii.hbmColor) == TRUE);
    return 0;
}

static int verify_highlight_and_glyph_pixels(
    const BYTE *bgra,
    int w,
    int h,
    DWORD bg_ref
) {
    size_t total = (size_t)w * (size_t)h;
    CHECK(colorref_matches_bgra(bg_ref, bgra));
    size_t bg_hits = 0u;
    size_t fg_hits = 0u;
    for (size_t i = 0; i < total; i++) {
        if (colorref_matches_bgra(bg_ref, bgra + i * 4u)) {
            bg_hits++;
        } else {
            fg_hits++;
        }
    }
    CHECK(bg_hits > 0u && fg_hits > 0u);
    return 0;
}

int main(void) {
    HMODULE k32   = GetModuleHandleW(L"kernel32.dll");
    HMODULE u32   = LoadLibraryW(L"user32.dll");
    HMODULE gdi32 = LoadLibraryW(L"gdi32.dll");
    HMODULE msctf = LoadLibraryW(L"msctf.dll");
    CHECK(k32 != NULL && u32 != NULL && gdi32 != NULL && msctf != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(u32) &&
          is_port_builtin(gdi32) && is_port_builtin(msctf));

    GET(msctf, fn_TF_GetLangIcon, TF_GetLangIcon);
    GET(msctf, fn_TF_InitMlngInfo, TF_InitMlngInfo);
    GET(msctf, fn_TF_MlngInfoCount, TF_MlngInfoCount);
    GET(msctf, fn_TF_InvalidAssemblyListCache, TF_InvalidAssemblyListCache);
    GET(msctf, fn_TF_CreateInputProcessorProfiles, TF_CreateInputProcessorProfiles);

    GET(u32, fn_GetIconInfo, GetIconInfo);
    GET(u32, fn_DestroyIcon, DestroyIcon);
    GET(u32, fn_GetSystemMetrics, GetSystemMetrics);
    GET(u32, fn_GetSysColor, GetSysColor);
    GET(u32, fn_FillRect, FillRect);
    GET(u32, fn_DrawIconEx, DrawIconEx);
    GET(u32, fn_GetDC, GetDC);
    GET(u32, fn_ReleaseDC, ReleaseDC);

    GET(gdi32, fn_CreateCompatibleDC, CreateCompatibleDC);
    GET(gdi32, fn_CreateCompatibleBitmap, CreateCompatibleBitmap);
    GET(gdi32, fn_CreateSolidBrush, CreateSolidBrush);
    GET(gdi32, fn_SelectObject, SelectObject);
    GET(gdi32, fn_DeleteDC, DeleteDC);
    GET(gdi32, fn_DeleteObject, DeleteObject);
    GET(gdi32, fn_GetObjectW, GetObjectW);
    GET(gdi32, fn_GetBitmapBits, GetBitmapBits);
    GET(gdi32, fn_GetDIBits, GetDIBits);

    CHECK((void *)pTF_GetLangIcon != (void *)pTF_InitMlngInfo);
    CHECK((void *)pTF_GetLangIcon != (void *)pTF_MlngInfoCount);

    GdiProbe gdi = {
        pGetIconInfo,
        pGetSystemMetrics,
        pCreateCompatibleDC,
        pDeleteDC,
        pDeleteObject,
        pGetObjectW,
        pGetBitmapBits,
        pGetDIBits,
    };

    const int sm_w = pGetSystemMetrics(LANG447_SM_CXSMICON);
    const int sm_h = pGetSystemMetrics(LANG447_SM_CYSMICON);
    CHECK(sm_w > 0 && sm_h > 0 && (size_t)sm_w * (size_t)sm_h * 4u <= 4096u);
    const size_t px_bytes = (size_t)sm_w * (size_t)sm_h * 4u;
    const DWORD bg_ref = pGetSysColor(LANG447_COLOR_HIGHLIGHT);
    const DWORD fg_ref = pGetSysColor(LANG447_COLOR_HIGHLIGHTTEXT);
    CHECK(bg_ref != fg_ref);

    /* 1. Positive: cache invalidation -> psz == NULL skips assembly lookup
     *    (mlng stays 0) while still tail-calling InatCreateIcon for all LANGIDs;
     *    non-NULL psz ensures mlng & returns localized en-US name + genuine GDI
     *    "EN" small icon with pixel readback. */
    CHECK(pTF_InvalidAssemblyListCache() == S_OK);
    CHECK(pTF_MlngInfoCount() == 0);

    SetLastError(0x2468u);
    HICON h_null_en = pTF_GetLangIcon(0x0409u, NULL, 0u);
    HICON h_null_zero = pTF_GetLangIcon(0x0000u, NULL, 64u);
    HICON h_null_unk = pTF_GetLangIcon(0xFFFFu, NULL, 0u);
    CHECK(h_null_en != NULL && h_null_zero != NULL && h_null_unk != NULL);
    CHECK(pTF_MlngInfoCount() == 0);
    CHECK(GetLastError() == 0x2468u);
    BYTE px_null_en[4096];
    BYTE px_null_unk[4096];
    CHECK(verify_icon_readback(&gdi, h_null_en, sm_w, sm_h, px_null_en, sizeof(px_null_en)) == 0);
    CHECK(verify_icon_readback(&gdi, h_null_unk, sm_w, sm_h, px_null_unk, sizeof(px_null_unk)) == 0);
    CHECK(memcmp(px_null_en, px_null_unk, px_bytes) != 0);
    CHECK(pDestroyIcon(h_null_en) == TRUE);
    CHECK(pDestroyIcon(h_null_zero) == TRUE);
    CHECK(pDestroyIcon(h_null_unk) == TRUE);

    WCHAR en_name[128];
    for (size_t i = 0; i < 128u; i++) en_name[i] = 0xBEEFu;
    SetLastError(0x2468u);
    HICON h_en = pTF_GetLangIcon(0x0409u, en_name, 128u);
    CHECK(h_en != NULL);
    CHECK(GetLastError() == 0x2468u);
    CHECK(pTF_MlngInfoCount() > 0);

    WCHAR exp_en[128];
    memset(exp_en, 0, sizeof(exp_en));
    CHECK(GetLocaleInfoW(0x0409u, LANG447_LOCALE_SLANGUAGE, exp_en, 128) > 1);
    CHECK(wcscmp(en_name, exp_en) == 0);
    CHECK(wcscmp(en_name, L"English (United States)") == 0);

    BYTE px_en[4096];
    CHECK(verify_icon_readback(&gdi, h_en, sm_w, sm_h, px_en, sizeof(px_en)) == 0);
    CHECK(verify_highlight_and_glyph_pixels(px_en, sm_w, sm_h, bg_ref) == 0);
    CHECK(memcmp(px_en, px_null_en, px_bytes) == 0);

    /* Functional DrawIconEx test onto magenta-filled scratch 32-bpp DC. */
    {
        HDC screen = pGetDC(NULL);
        CHECK(screen != NULL);
        HDC dc = pCreateCompatibleDC(screen);
        HBITMAP bmp = pCreateCompatibleBitmap(screen, sm_w, sm_h);
        CHECK(dc != NULL && bmp != NULL);
        HGDIOBJ old = pSelectObject(dc, bmp);
        CHECK(old != NULL);
        const DWORD magenta = 0x00FF00FFu;
        HBRUSH br = pCreateSolidBrush(magenta);
        CHECK(br != NULL);
        RECT rc = { 0, 0, sm_w, sm_h };
        CHECK(pFillRect(dc, &rc, br) != 0);
        CHECK(pDrawIconEx(dc, 0, 0, h_en, sm_w, sm_h, 0u, NULL, LANG447_DI_NORMAL) == TRUE);
        (void)pSelectObject(dc, old);

        BITMAPINFO bmi;
        memset(&bmi, 0, sizeof(bmi));
        bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
        bmi.bmiHeader.biWidth = sm_w;
        bmi.bmiHeader.biHeight = -sm_h;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;
        BYTE drawn[4096];
        CHECK(pGetDIBits(dc, bmp, 0u, (UINT)sm_h, drawn, &bmi, DIB_RGB_COLORS) == sm_h);
        for (size_t i = 0; i < (size_t)sm_w * (size_t)sm_h; i++) {
            CHECK(!colorref_matches_bgra(magenta, drawn + i * 4u));
        }
        CHECK(verify_highlight_and_glyph_pixels(drawn, sm_w, sm_h, bg_ref) == 0);
        CHECK(pDeleteObject(br) == TRUE);
        CHECK(pDeleteObject(bmp) == TRUE);
        CHECK(pDeleteDC(dc) == TRUE);
        CHECK(pReleaseDC(NULL, screen) != 0);
    }

    /* 2. Dynamic real guest TSF profiles: German (0x0407) localized name + "DE"
     *    pixels and unrecognized 0x7FFF "Unknown Language" + "??" fallback. */
    void *ipp = NULL;
    CHECK(pTF_CreateInputProcessorProfiles(&ipp) == S_OK && ipp != NULL);
    const TfIppVtbl *ipp_vt = *(const TfIppVtbl *const *)ipp;

    static const GUID kClsidDe  = { 0x81c3a447u, 0x1001u, 0x4447u, { 0x80u, 0x01u, 0, 0, 0, 0, 0x04u, 0x07u } };
    static const GUID kProfDe   = { 0x81c3a447u, 0x2001u, 0x4447u, { 0x80u, 0x01u, 0, 0, 0, 0, 0x04u, 0x07u } };
    static const GUID kClsidUnk = { 0x81c3a447u, 0x1002u, 0x4447u, { 0x80u, 0x02u, 0, 0, 0, 0, 0x7fu, 0xffu } };
    static const GUID kProfUnk  = { 0x81c3a447u, 0x2002u, 0x4447u, { 0x80u, 0x02u, 0, 0, 0, 0, 0x7fu, 0xffu } };
    static const GUID kClsidEn2 = { 0x81c3a447u, 0x3001u, 0x4447u, { 0x80u, 0x03u, 0, 0, 0, 0, 0x04u, 0x09u } };
    static const GUID kProfEn2  = { 0x81c3a447u, 0x4001u, 0x4447u, { 0x80u, 0x03u, 0, 0, 0, 0, 0x04u, 0x09u } };

    /* Unregistered 0x0407 still renders "DE" icon and writes leading NUL only. */
    WCHAR probe_buf[128];
    for (size_t i = 0; i < 128u; i++) probe_buf[i] = 0x5A5Au;
    HICON h_de_unreg = pTF_GetLangIcon(0x0407u, probe_buf, 128u);
    CHECK(h_de_unreg != NULL);
    CHECK(probe_buf[0] == 0x0000u && probe_buf[1] == 0x5A5Au);
    BYTE px_de_unreg[4096];
    CHECK(verify_icon_readback(&gdi, h_de_unreg, sm_w, sm_h, px_de_unreg, sizeof(px_de_unreg)) == 0);
    CHECK(verify_highlight_and_glyph_pixels(px_de_unreg, sm_w, sm_h, bg_ref) == 0);
    CHECK(memcmp(px_de_unreg, px_en, px_bytes) != 0);
    CHECK(pDestroyIcon(h_de_unreg) == TRUE);

    CHECK(ipp_vt->AddLanguageProfile(ipp, &kClsidDe, 0x0407u, &kProfDe, L"German Test", 11u, NULL, 0u, 0u) == S_OK);
    CHECK(ipp_vt->AddLanguageProfile(ipp, &kClsidUnk, 0x7FFFu, &kProfUnk, L"Unknown Test", 12u, NULL, 0u, 0u) == S_OK);

    WCHAR de_name[128];
    memset(de_name, 0, sizeof(de_name));
    HICON h_de = pTF_GetLangIcon(0x0407u, de_name, 128u);
    CHECK(h_de != NULL);
    WCHAR exp_de[128];
    memset(exp_de, 0, sizeof(exp_de));
    CHECK(GetLocaleInfoW(0x0407u, LANG447_LOCALE_SLANGUAGE, exp_de, 128) > 1);
    CHECK(wcscmp(de_name, exp_de) == 0);
    CHECK(wcscmp(de_name, en_name) != 0);

    BYTE px_de[4096];
    CHECK(verify_icon_readback(&gdi, h_de, sm_w, sm_h, px_de, sizeof(px_de)) == 0);
    CHECK(verify_highlight_and_glyph_pixels(px_de, sm_w, sm_h, bg_ref) == 0);
    CHECK(memcmp(px_de, px_de_unreg, px_bytes) == 0);
    CHECK(memcmp(px_de, px_en, px_bytes) != 0);

    WCHAR unk_name[128];
    memset(unk_name, 0, sizeof(unk_name));
    SetLastError(0x1357u);
    HICON h_unk = pTF_GetLangIcon(0x7FFFu, unk_name, 128u);
    CHECK(h_unk != NULL);
    CHECK(GetLastError() == 0x1357u);
    CHECK(wcscmp(unk_name, L"Unknown Language") == 0);

    BYTE px_unk[4096];
    CHECK(verify_icon_readback(&gdi, h_unk, sm_w, sm_h, px_unk, sizeof(px_unk)) == 0);
    CHECK(verify_highlight_and_glyph_pixels(px_unk, sm_w, sm_h, bg_ref) == 0);
    CHECK(memcmp(px_unk, px_null_unk, px_bytes) == 0);
    CHECK(memcmp(px_unk, px_en, px_bytes) != 0);
    CHECK(memcmp(px_unk, px_de, px_bytes) != 0);

    /* Same-buffer reuse: overwrite long name with shorter "Unknown Language",
     * then unregistered 0x040C writes leading NUL (0x5a1e6) and returns "FR" icon. */
    WCHAR reuse_buf[64];
    HICON h_r1 = pTF_GetLangIcon(0x0409u, reuse_buf, 64u);
    CHECK(h_r1 != NULL && wcscmp(reuse_buf, L"English (United States)") == 0);
    CHECK(pDestroyIcon(h_r1) == TRUE);
    HICON h_r2 = pTF_GetLangIcon(0x7FFFu, reuse_buf, 64u);
    CHECK(h_r2 != NULL && wcscmp(reuse_buf, L"Unknown Language") == 0);
    CHECK(pDestroyIcon(h_r2) == TRUE);
    HICON h_r3 = pTF_GetLangIcon(0x040Cu, reuse_buf, 64u);
    CHECK(h_r3 != NULL);
    CHECK(reuse_buf[0] == 0x0000u && reuse_buf[1] == L'n');
    BYTE px_fr[4096];
    CHECK(verify_icon_readback(&gdi, h_r3, sm_w, sm_h, px_fr, sizeof(px_fr)) == 0);
    CHECK(verify_highlight_and_glyph_pixels(px_fr, sm_w, sm_h, bg_ref) == 0);
    CHECK(memcmp(px_fr, px_en, px_bytes) != 0);
    CHECK(memcmp(px_fr, px_de, px_bytes) != 0);
    CHECK(memcmp(px_fr, px_unk, px_bytes) != 0);
    CHECK(pDestroyIcon(h_r3) == TRUE);

    CHECK(pDestroyIcon(h_de) == TRUE);
    CHECK(pDestroyIcon(h_unk) == TRUE);
    CHECK(ipp_vt->RemoveLanguageProfile(ipp, &kClsidDe, 0x0407u, &kProfDe) == S_OK);
    CHECK(ipp_vt->RemoveLanguageProfile(ipp, &kClsidUnk, 0x7FFFu, &kProfUnk) == S_OK);

    HICON h_de_after = pTF_GetLangIcon(0x0407u, de_name, 128u);
    HICON h_unk_after = pTF_GetLangIcon(0x7FFFu, unk_name, 128u);
    CHECK(h_de_after != NULL && h_unk_after != NULL);
    CHECK(de_name[0] == 0x0000u && unk_name[0] == 0x0000u);
    BYTE px_after[4096];
    CHECK(verify_icon_readback(&gdi, h_de_after, sm_w, sm_h, px_after, sizeof(px_after)) == 0);
    CHECK(memcmp(px_after, px_de, px_bytes) == 0);
    CHECK(verify_icon_readback(&gdi, h_unk_after, sm_w, sm_h, px_after, sizeof(px_after)) == 0);
    CHECK(memcmp(px_after, px_unk, px_bytes) == 0);
    CHECK(pDestroyIcon(h_de_after) == TRUE);
    CHECK(pDestroyIcon(h_unk_after) == TRUE);

    /* 3. Fallback / zero / unregistered LANGIDs, cch == 0, and bogus pointers. */
    const WORD fallback_langs[] = { 0x0000u, 0x0400u, 0x0800u, 0x040Cu, 0xFFFFu };
    BYTE px_zero_lang[4096];
    BYTE px_ffff_lang[4096];
    for (size_t i = 0; i < sizeof(fallback_langs) / sizeof(fallback_langs[0]); i++) {
        WCHAR neg_buf[32];
        for (size_t j = 0; j < 32u; j++) neg_buf[j] = 0xA5A5u;
        SetLastError(0x369Cu);
        HICON h_fb = pTF_GetLangIcon(fallback_langs[i], neg_buf, 32u);
        CHECK(h_fb != NULL);
        CHECK(GetLastError() == 0x369Cu);
        CHECK(neg_buf[0] == 0x0000u);
        for (size_t j = 1u; j < 32u; j++) {
            CHECK(neg_buf[j] == 0xA5A5u);
        }
        BYTE px_fb[4096];
        CHECK(verify_icon_readback(&gdi, h_fb, sm_w, sm_h, px_fb, sizeof(px_fb)) == 0);
        CHECK(verify_highlight_and_glyph_pixels(px_fb, sm_w, sm_h, bg_ref) == 0);
        if (i == 0u) memcpy(px_zero_lang, px_fb, px_bytes);
        if (i == 4u) memcpy(px_ffff_lang, px_fb, px_bytes);
        CHECK(pDestroyIcon(h_fb) == TRUE);
    }
    CHECK(memcmp(px_ffff_lang, px_zero_lang, px_bytes) != 0);
    CHECK(memcmp(px_ffff_lang, px_unk, px_bytes) == 0);

    WCHAR zero_cap_buf[32];
    for (size_t j = 0; j < 32u; j++) zero_cap_buf[j] = 0xA5A5u;
    HICON h_null0 = pTF_GetLangIcon(0x0409u, NULL, 0u);
    HICON h_null64 = pTF_GetLangIcon(0x0409u, NULL, 64u);
    HICON h_zero = pTF_GetLangIcon(0x0409u, zero_cap_buf, 0u);
    CHECK(h_null0 != NULL && h_null64 != NULL && h_zero != NULL);
    CHECK(zero_cap_buf[0] == 0x0000u);
    for (size_t j = 1u; j < 32u; j++) {
        CHECK(zero_cap_buf[j] == 0xA5A5u);
    }
    CHECK(pDestroyIcon(h_null0) == TRUE);
    CHECK(pDestroyIcon(h_null64) == TRUE);
    CHECK(pDestroyIcon(h_zero) == TRUE);

    CHECK(pTF_GetLangIcon(0x0409u, (PWSTR)(uintptr_t)0x1000u, 64u) == NULL);
    CHECK(pTF_GetLangIcon(0x0409u, (PWSTR)(uintptr_t)0x1000u, 0u) == NULL);
    CHECK(pTF_GetLangIcon(0xFFFFu, (PWSTR)(uintptr_t)0x1000u, 64u) == NULL);

    /* 4. Alias checks: handle non-aliasing, dirty upper RCX (HKL-to-LANGID),
     *    and duplicate TSF profile aliasing 0x0409. */
    HICON h_a1 = pTF_GetLangIcon(0x0409u, NULL, 0u);
    HICON h_a2 = pTF_GetLangIcon(0x0409u, NULL, 0u);
    CHECK(h_a1 != NULL && h_a2 != NULL && h_a1 != h_a2);
    BYTE px_a1[4096];
    BYTE px_a2[4096];
    CHECK(verify_icon_readback(&gdi, h_a1, sm_w, sm_h, px_a1, sizeof(px_a1)) == 0);
    CHECK(pDestroyIcon(h_a1) == TRUE);
    CHECK(verify_icon_readback(&gdi, h_a2, sm_w, sm_h, px_a2, sizeof(px_a2)) == 0);
    CHECK(memcmp(px_a1, px_a2, px_bytes) == 0);
    CHECK(memcmp(px_a2, px_en, px_bytes) == 0);
    CHECK(pDestroyIcon(h_a2) == TRUE);

    fn_TF_GetLangIconRaw pRaw = (fn_TF_GetLangIconRaw)(void *)pTF_GetLangIcon;
    WCHAR raw_name[64];
    memset(raw_name, 0, sizeof(raw_name));
    HICON h_dirty_rcx = pRaw((ULONG_PTR)0xDEAD0409ULL, raw_name, 64u);
    CHECK(h_dirty_rcx != NULL);
    CHECK(wcscmp(raw_name, L"English (United States)") == 0);
    CHECK(pDestroyIcon(h_dirty_rcx) == TRUE);

    CHECK(ipp_vt->AddLanguageProfile(ipp, &kClsidEn2, 0x0409u, &kProfEn2, L"Alias EN-US", 11u, NULL, 0u, 0u) == S_OK);
    HICON h_dup = pTF_GetLangIcon(0x0409u, raw_name, 64u);
    CHECK(h_dup != NULL && wcscmp(raw_name, L"English (United States)") == 0);
    CHECK(pDestroyIcon(h_dup) == TRUE);
    CHECK(ipp_vt->RemoveLanguageProfile(ipp, &kClsidEn2, 0x0409u, &kProfEn2) == S_OK);
    ipp_vt->Release(ipp);

    /* 5. Truncation (0, 1, 2, 8, 24, STRSAFE_MAX_CCH, > STRSAFE_MAX_CCH) +
     *    odd-aligned output + sentinel preservation. */
    struct {
        UINT cap;
        const WCHAR *expect;
    } trunc_cases[] = {
        { 0u,          L"" },
        { 1u,          L"" },
        { 2u,          L"E" },
        { 8u,          L"English" },
        { 24u,         L"English (United States)" },
        { 0x7FFFFFFFu, L"English (United States)" },
        { 0xFFFFFFFFu, L"" },
    };
    for (size_t i = 0; i < sizeof(trunc_cases) / sizeof(trunc_cases[0]); i++) {
        BYTE raw[96];
        memset(raw, 0xA5, sizeof(raw));
        PWSTR odd_dst = (PWSTR)(void *)(raw + 1u);
        HICON h_tr = pTF_GetLangIcon(0x0409u, odd_dst, trunc_cases[i].cap);
        CHECK(h_tr != NULL);
        WCHAR decoded[48];
        read_unaligned_wide(raw + 1u, 47u, decoded);
        CHECK(wcscmp(decoded, trunc_cases[i].expect) == 0);
        size_t written = (wcslen(trunc_cases[i].expect) + 1u) * 2u;
        CHECK(raw[0] == 0xA5u);
        for (size_t k = 1u + written; k < sizeof(raw); k++) {
            CHECK(raw[k] == 0xA5u);
        }
        CHECK(pDestroyIcon(h_tr) == TRUE);
    }

    /* 6. Guard-page boundary, read-only page, and heap output-watch bounds. */
    BYTE *region = (BYTE *)VirtualAlloc(
        NULL, 2u * LANG447_PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(region != NULL);
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(region + LANG447_PAGE_STRIDE, LANG447_PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != 0);

    const size_t full_bytes = (wcslen(L"English (United States)") + 1u) * 2u;
    BYTE *exact_full = region + LANG447_PAGE_STRIDE - full_bytes;
    HICON h_g1 = pTF_GetLangIcon(0x0409u, (PWSTR)(void *)exact_full, 128u);
    CHECK(h_g1 != NULL);
    WCHAR g_decoded[48];
    read_unaligned_wide(exact_full, full_bytes / 2u, g_decoded);
    CHECK(wcscmp(g_decoded, L"English (United States)") == 0);
    CHECK(pDestroyIcon(h_g1) == TRUE);

    BYTE *exact_trunc = region + LANG447_PAGE_STRIDE - 10u;
    HICON h_g2 = pTF_GetLangIcon(0x0409u, (PWSTR)(void *)exact_trunc, 5u);
    CHECK(h_g2 != NULL);
    read_unaligned_wide(exact_trunc, 5u, g_decoded);
    CHECK(wcscmp(g_decoded, L"Engl") == 0);
    CHECK(pDestroyIcon(h_g2) == TRUE);

    BYTE *exact_nul = region + LANG447_PAGE_STRIDE - 2u;
    HICON h_g3 = pTF_GetLangIcon(0x0409u, (PWSTR)(void *)exact_nul, 0u);
    CHECK(h_g3 != NULL && exact_nul[0] == 0u && exact_nul[1] == 0u);
    CHECK(pDestroyIcon(h_g3) == TRUE);
    HICON h_g4 = pTF_GetLangIcon(0xFFFFu, (PWSTR)(void *)exact_nul, 64u);
    CHECK(h_g4 != NULL && exact_nul[0] == 0u && exact_nul[1] == 0u);
    CHECK(pDestroyIcon(h_g4) == TRUE);

    BYTE *straddle_nul = region + LANG447_PAGE_STRIDE - 1u;
    *straddle_nul = 0xBBu;
    CHECK(pTF_GetLangIcon(0x0409u, (PWSTR)(void *)straddle_nul, 0u) == NULL);
    CHECK(pTF_GetLangIcon(0xFFFFu, (PWSTR)(void *)straddle_nul, 64u) == NULL);
    CHECK(*straddle_nul == 0xBBu);

    BYTE *straddle_1b = region + LANG447_PAGE_STRIDE - 9u;
    memset(straddle_1b, 0xCC, 9u);
    CHECK(pTF_GetLangIcon(0x0409u, (PWSTR)(void *)straddle_1b, 5u) == NULL);
    for (size_t k = 0; k < 9u; k++) CHECK(straddle_1b[k] == 0xCCu);

    BYTE *straddle_mid = region + LANG447_PAGE_STRIDE - 10u;
    memset(straddle_mid, 0xDD, 10u);
    CHECK(pTF_GetLangIcon(0x0409u, (PWSTR)(void *)straddle_mid, 128u) == NULL);
    for (size_t k = 0; k < 10u; k++) CHECK(straddle_mid[k] == 0xDDu);

    memset(region, 0x77, 64u);
    CHECK(VirtualProtect(region, LANG447_PAGE_STRIDE, PAGE_READONLY, &old_prot) != 0);
    CHECK(pTF_GetLangIcon(0x0409u, (PWSTR)(void *)region, 64u) == NULL);
    CHECK(pTF_GetLangIcon(0x0409u, (PWSTR)(void *)region, 0u) == NULL);
    CHECK(pTF_GetLangIcon(0xFFFFu, (PWSTR)(void *)region, 64u) == NULL);
    for (size_t k = 0; k < 64u; k++) CHECK(region[k] == 0x77u);
    CHECK(VirtualFree(region, 0u, MEM_RELEASE) != 0);
    CHECK(pTF_GetLangIcon(0x0409u, (PWSTR)(void *)region, 64u) == NULL);

    HANDLE heap = GetProcessHeap();
    CHECK(heap != NULL);
    BYTE *hbuf = (BYTE *)HeapAlloc(heap, 0u, 10u);
    CHECK(hbuf != NULL);
    memset(hbuf, 0xEE, 10u);
    CHECK(pTF_GetLangIcon(0x0409u, (PWSTR)(void *)hbuf, 64u) == NULL);
    for (size_t k = 0; k < 10u; k++) CHECK(hbuf[k] == 0xEEu);
    HICON h_heap = pTF_GetLangIcon(0x0409u, (PWSTR)(void *)hbuf, 5u);
    CHECK(h_heap != NULL);
    read_unaligned_wide(hbuf, 5u, g_decoded);
    CHECK(wcscmp(g_decoded, L"Engl") == 0);
    CHECK(pDestroyIcon(h_heap) == TRUE);
    CHECK(HeapFree(heap, 0u, hbuf) != 0);

    CHECK(pDestroyIcon(h_en) == TRUE);
    CHECK(FreeLibrary(msctf) != 0);
    CHECK(FreeLibrary(gdi32) != 0);
    CHECK(FreeLibrary(u32) != 0);

    puts("PASS zero_lang447");
    return 0;
}
