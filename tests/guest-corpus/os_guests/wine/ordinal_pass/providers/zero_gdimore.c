#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)


typedef BOOL (WINAPI *SetFontXformFn)(HDC, DWORD, DWORD);

typedef HDC     (WINAPI *CreateCompatDCFn)(HDC);
typedef BOOL    (WINAPI *DeleteDCFn)(HDC);
typedef HFONT   (WINAPI *CreateFontWFn)(int, int, int, int, int, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, LPCWSTR);
typedef HGDIOBJ (WINAPI *SelectObjectFn)(HDC, HGDIOBJ);
typedef BOOL    (WINAPI *DeleteObjectFn)(HGDIOBJ);
typedef BOOL    (WINAPI *GetTextExt32WFn)(HDC, LPCWSTR, int, SIZE *);
typedef BOOL    (WINAPI *GetCharWidth32WFn)(HDC, UINT, UINT, INT *);
typedef BOOL    (WINAPI *GetCharWidthFloatWFn)(HDC, UINT, UINT, FLOAT *);
typedef DWORD   (WINAPI *GetGlyphIndicesWFn)(HDC, LPCWSTR, int, WORD *, DWORD);
typedef BOOL    (WINAPI *GetTextExtIFn)(HDC, const WORD *, int, SIZE *);
typedef BOOL    (WINAPI *GetCharWidthIFn)(HDC, UINT, UINT, const WORD *, INT *);
static DWORD float_bits(float v) {
    DWORD bits = 0;
    memcpy(&bits, &v, sizeof(bits));
    return bits;
}

static int iabs_diff(LONG a, LONG b) {
    return a >= b ? (int)(a - b) : (int)(b - a);
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE gdi  = LoadLibraryA("gdi32.dll");
    CHECK(w32u && gdi && is_port_builtin(w32u) && is_port_builtin(gdi));

    BIND(w32u, NtGdiSetFontXform, SetFontXformFn);

    BIND(gdi, CreateCompatibleDC, CreateCompatDCFn);
    BIND(gdi, DeleteDC, DeleteDCFn);
    BIND(gdi, CreateFontW, CreateFontWFn);
    BIND(gdi, SelectObject, SelectObjectFn);
    BIND(gdi, DeleteObject, DeleteObjectFn);
    BIND(gdi, GetTextExtentPoint32W, GetTextExt32WFn);
    BIND(gdi, GetCharWidth32W, GetCharWidth32WFn);
    BIND(gdi, GetCharWidthFloatW, GetCharWidthFloatWFn);
    BIND(gdi, GetGlyphIndicesW, GetGlyphIndicesWFn);
    BIND(gdi, GetTextExtentPointI, GetTextExtIFn);
    BIND(gdi, GetCharWidthI, GetCharWidthIFn);

    // -----------------------------------------------------------------------
    // 1. NtGdiSetFontXform
    // -----------------------------------------------------------------------
    SetLastError(0);
    CHECK(!NtGdiSetFontXform(NULL, float_bits(2.0f), float_bits(2.0f)));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    HDC dc = CreateCompatibleDC(NULL);
    CHECK(dc != NULL);
    HFONT font = CreateFontW(-20, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 0, 0, L"Arial");
    CHECK(font != NULL);
    HGDIOBJ old_font = SelectObject(dc, font);
    CHECK(old_font != NULL);

    // Negative: NaN, +Inf, negative, and half-zero scales rejected.
    const DWORD bad_pairs[6][2] = {
        { 0x7FC00000u, float_bits(1.0f) },
        { float_bits(1.0f), 0x7F800000u },
        { float_bits(-1.0f), float_bits(1.0f) },
        { float_bits(1.0f), float_bits(-0.5f) },
        { float_bits(2.0f), 0u },
        { 0u, float_bits(2.0f) },
    };
    for (int i = 0; i < 6; ++i) {
        SetLastError(0);
        CHECK(!NtGdiSetFontXform(dc, bad_pairs[i][0], bad_pairs[i][1]));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    }

    const WCHAR sample[] = L"Hello";
    SIZE base_ext = { 0, 0 };
    CHECK(GetTextExtentPoint32W(dc, sample, 5, &base_ext));
    CHECK(base_ext.cx > 0 && base_ext.cy > 0);

    INT base_w[2] = { 0, 0 };
    CHECK(GetCharWidth32W(dc, 'A', 'B', base_w));
    FLOAT base_wf[2] = { 0.0f, 0.0f };
    CHECK(GetCharWidthFloatW(dc, 'A', 'B', base_wf));
    CHECK(base_w[0] > 0 && base_wf[0] > 0.0f);

    WORD glyphs[5] = { 0 };
    CHECK(GetGlyphIndicesW(dc, sample, 5, glyphs, 0) == 5);
    SIZE base_gext = { 0, 0 };
    CHECK(GetTextExtentPointI(dc, glyphs, 5, &base_gext));
    INT base_gw[5] = { 0 };
    CHECK(GetCharWidthI(dc, 0, 5, glyphs, base_gw));

    // Positive: scale X by 2.0, Y by 1.5.
    CHECK(NtGdiSetFontXform(dc, float_bits(2.0f), float_bits(1.5f)));

    SIZE scaled_ext = { 0, 0 };
    CHECK(GetTextExtentPoint32W(dc, sample, 5, &scaled_ext));
    CHECK(iabs_diff(scaled_ext.cx, base_ext.cx * 2) <= 5);
    CHECK(scaled_ext.cy == (LONG)((double)base_ext.cy * 1.5 + 0.5));

    INT scaled_w[2] = { 0, 0 };
    CHECK(GetCharWidth32W(dc, 'A', 'B', scaled_w));
    CHECK(iabs_diff(scaled_w[0], base_w[0] * 2) <= 1);
    FLOAT scaled_wf[2] = { 0.0f, 0.0f };
    CHECK(GetCharWidthFloatW(dc, 'A', 'B', scaled_wf));
    FLOAT diff_wf = scaled_wf[0] - base_wf[0] * 2.0f;
    CHECK(diff_wf > -0.02f && diff_wf < 0.02f);

    SIZE scaled_gext = { 0, 0 };
    CHECK(GetTextExtentPointI(dc, glyphs, 5, &scaled_gext));
    CHECK(iabs_diff(scaled_gext.cx, base_gext.cx * 2) <= 5);
    CHECK(scaled_gext.cy == scaled_ext.cy);

    INT scaled_gw[5] = { 0 };
    CHECK(GetCharWidthI(dc, 0, 5, glyphs, scaled_gw));
    CHECK(iabs_diff(scaled_gw[0], base_gw[0] * 2) <= 1);

    // Reset (0.0, 0.0) restores exact baseline metrics.
    CHECK(NtGdiSetFontXform(dc, 0u, 0u));
    SIZE reset_ext = { 0, 0 };
    CHECK(GetTextExtentPoint32W(dc, sample, 5, &reset_ext));
    CHECK(reset_ext.cx == base_ext.cx && reset_ext.cy == base_ext.cy);
    CHECK(SelectObject(dc, old_font) == font);
    CHECK(DeleteObject(font));
    CHECK(DeleteDC(dc));
    CHECK(!NtGdiSetFontXform(dc, 0, 0));
    puts("PASS zero_gdimore");
    return 0;
}
