// Verified Win64 dynamic guest test for win32u cursor/icon data syscall backed
// by win32u/menu73.rs:
// - win32u!NtUserSetCursorIconDataEx
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_INVALID_FLAGS
#define ERROR_INVALID_FLAGS 1004u
#endif
#ifndef ERROR_INVALID_CURSOR_HANDLE
#define ERROR_INVALID_CURSOR_HANDLE 1402u
#endif

#define CURSORDATA_SIZE      0x88u
#define RT_CURSOR_ID         1u
#define RT_ICON_ID           3u
#define CURSORF_FROMRESOURCE 0x0001u
#define CURSORF_LRSHARED     0x0004u
#define CURSORF_ACON         0x0008u
#define CURSORF_ACONFRAME    0x0040u

typedef struct {
    uint16_t Length;
    uint16_t MaximumLength;
    uint32_t Pad;
    WCHAR *Buffer;
} W64_UNICODE_STRING;
_Static_assert(sizeof(W64_UNICODE_STRING) == 16, "W64_UNICODE_STRING size");

typedef struct {
    BOOL fIcon;
    DWORD xHotspot;
    DWORD yHotspot;
    HBITMAP hbmMask;
    HBITMAP hbmColor;
} W64_ICONINFO;
_Static_assert(sizeof(W64_ICONINFO) == 32, "W64_ICONINFO size");

typedef HCURSOR (WINAPI *CreateEmptyCursorFn)(int);
typedef BOOL    (WINAPI *SetCursorIconDataExFn)(HCURSOR, const W64_UNICODE_STRING *, const W64_UNICODE_STRING *, const void *, DWORD);
typedef BOOL    (WINAPI *GetIconInfoFn)(HCURSOR, W64_ICONINFO *, W64_UNICODE_STRING *, W64_UNICODE_STRING *, DWORD *, int);
typedef BOOL    (WINAPI *GetIconSizeFn)(HCURSOR, UINT, INT *, INT *);
typedef HCURSOR (WINAPI *GetCursorFrameInfoFn)(HCURSOR, UINT, DWORD *, DWORD *);
typedef HCURSOR (WINAPI *FindExistingCursorIconFn)(const W64_UNICODE_STRING *, const W64_UNICODE_STRING *, ULONG_PTR);
typedef BOOL    (WINAPI *DestroyCursorFn)(HCURSOR, ULONG);
typedef HBITMAP (WINAPI *CreateBitmapFn)(int, int, UINT, UINT, const void *);
typedef BOOL    (WINAPI *DeleteObjectFn)(HGDIOBJ);

static void wr_u16(unsigned char *p, size_t off, uint16_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u64(unsigned char *p, size_t off, uint64_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static W64_UNICODE_STRING make_us_str(WCHAR *s) {
    size_t n = wcslen(s);
    W64_UNICODE_STRING u;
    u.Length = (uint16_t)(n * sizeof(WCHAR));
    u.MaximumLength = (uint16_t)((n + 1) * sizeof(WCHAR));
    u.Pad = 0;
    u.Buffer = s;
    return u;
}

static W64_UNICODE_STRING make_us_empty(void) {
    W64_UNICODE_STRING u;
    u.Length = 0;
    u.MaximumLength = 0;
    u.Pad = 0;
    u.Buffer = NULL;
    return u;
}

static W64_UNICODE_STRING make_us_int(uint16_t id) {
    W64_UNICODE_STRING u;
    u.Length = 0;
    u.MaximumLength = 0;
    u.Pad = 0;
    u.Buffer = (WCHAR *)(uintptr_t)id;
    return u;
}

static int make_color_pair(
    CreateBitmapFn create_bitmap,
    int w,
    int h,
    int double_height_mask,
    HBITMAP *out_mask,
    HBITMAP *out_color
) {
    int mh = double_height_mask ? (h * 2) : h;
    unsigned char mask_bits[64 * 64];
    unsigned char color_bits[32 * 32 * 4];
    memset(mask_bits, 0x00, sizeof(mask_bits));
    memset(color_bits, 0xff, sizeof(color_bits));
    *out_mask = create_bitmap(w, mh, 1, 1, mask_bits);
    *out_color = create_bitmap(w, h, 1, 32, color_bits);
    CHECK(*out_mask != NULL && *out_color != NULL);
    return 0;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE gdi  = LoadLibraryA("gdi32.dll");
    CHECK(w32u && gdi && is_port_builtin(w32u) && is_port_builtin(gdi));

    BIND(w32u, NtUserCreateEmptyCursorObject, CreateEmptyCursorFn);
    BIND(w32u, NtUserSetCursorIconDataEx, SetCursorIconDataExFn);
    BIND(w32u, NtUserGetIconInfo, GetIconInfoFn);
    BIND(w32u, NtUserGetIconSize, GetIconSizeFn);
    BIND(w32u, NtUserGetCursorFrameInfo, GetCursorFrameInfoFn);
    BIND(w32u, NtUserFindExistingCursorIcon, FindExistingCursorIconFn);
    BIND(w32u, NtUserDestroyCursor, DestroyCursorFn);
    BIND(gdi, CreateBitmap, CreateBitmapFn);
    BIND(gdi, DeleteObject, DeleteObjectFn);

    void *noaccess_page = VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS);
    CHECK(noaccess_page != NULL);

    // ------------------------------------------------------------------
    // 1. Static color icon (RT_ICON, double-height mask, LRSHARED, unaligned CURSORDATA)
    // ------------------------------------------------------------------
    {
        HCURSOR hicon = NtUserCreateEmptyCursorObject(0);
        CHECK(hicon != NULL);

        HBITMAP hbm_mask = NULL, hbm_color = NULL;
        CHECK(make_color_pair(CreateBitmap, 16, 16, 1, &hbm_mask, &hbm_color) == 0);

        WCHAR mod_text[] = L"menu73_guest.dll";
        W64_UNICODE_STRING mod_us = make_us_str(mod_text);
        W64_UNICODE_STRING res_us = make_us_int(77u);

        unsigned char raw[CURSORDATA_SIZE + 2];
        memset(raw, 0x00, sizeof(raw));
        raw[0] = 0x5a;
        raw[CURSORDATA_SIZE + 1] = 0x5a;
        unsigned char *cd = raw + 1;
        wr_u16(cd, 0x10, RT_ICON_ID);
        wr_u32(cd, 0x18, CURSORF_FROMRESOURCE | CURSORF_LRSHARED);
        wr_u16(cd, 0x1c, 8u);
        wr_u16(cd, 0x1e, 7u);
        wr_u64(cd, 0x20, (uint64_t)(uintptr_t)hbm_mask);
        wr_u64(cd, 0x28, (uint64_t)(uintptr_t)hbm_color);
        wr_u32(cd, 0x54, 16u);
        wr_u32(cd, 0x58, 32u);

        SetLastError(0x1357u);
        CHECK(NtUserSetCursorIconDataEx(hicon, &mod_us, &res_us, cd, 96u));
        CHECK(GetLastError() == 0x1357u);
        CHECK(raw[0] == 0x5a && raw[CURSORDATA_SIZE + 1] == 0x5a);

        W64_ICONINFO ii;
        memset(&ii, 0, sizeof(ii));
        WCHAR mod_buf[32];
        memset(mod_buf, 0, sizeof(mod_buf));
        W64_UNICODE_STRING mod_out = { 0, sizeof(mod_buf), 0, mod_buf };
        W64_UNICODE_STRING res_out = make_us_empty();
        CHECK(NtUserGetIconInfo(hicon, &ii, &mod_out, &res_out, NULL, 0));
        CHECK(ii.fIcon == TRUE);
        CHECK(ii.xHotspot == 8u && ii.yHotspot == 7u);
        CHECK(ii.hbmMask != NULL && ii.hbmColor != NULL);
        CHECK(DeleteObject(ii.hbmMask));
        CHECK(DeleteObject(ii.hbmColor));
        CHECK(mod_out.Length == (uint16_t)wcslen(mod_text));
        CHECK(memcmp(mod_buf, mod_text, wcslen(mod_text) * sizeof(WCHAR)) == 0);
        CHECK(res_out.Length == 0u && (uintptr_t)res_out.Buffer == 77u);

        INT cx = 0, cy = 0;
        CHECK(NtUserGetIconSize(hicon, 0u, &cx, &cy));
        CHECK(cx == 16 && cy == 32);

        CHECK(NtUserFindExistingCursorIcon(&mod_us, &res_us, 77u) == hicon);

        // Re-initializing an already-committed cursor fails with LastError = 0.
        SetLastError(0x7777u);
        CHECK(!NtUserSetCursorIconDataEx(hicon, &mod_us, &res_us, cd, 96u));
        CHECK(GetLastError() == 0u);
    }

    // ------------------------------------------------------------------
    // 2. Static monochrome cursor (RT_CURSOR, NULL hbmColor, string resource, dpi = 0)
    // ------------------------------------------------------------------
    {
        HCURSOR hcur = NtUserCreateEmptyCursorObject(0);
        CHECK(hcur != NULL);

        unsigned char mono_bits[2 * 32];
        memset(mono_bits, 0x55, sizeof(mono_bits));
        HBITMAP hbm_mask = CreateBitmap(16, 32, 1, 1, mono_bits);
        CHECK(hbm_mask != NULL);

        WCHAR mod_text[] = L"menu73_cur.dll";
        WCHAR res_text[] = L"CUR_HAND";
        W64_UNICODE_STRING mod_us = make_us_str(mod_text);
        W64_UNICODE_STRING res_us = make_us_str(res_text);

        unsigned char cd[CURSORDATA_SIZE];
        memset(cd, 0, sizeof(cd));
        wr_u16(cd, 0x10, RT_CURSOR_ID);
        wr_u32(cd, 0x18, 0u);
        wr_u16(cd, 0x1c, 3u);
        wr_u16(cd, 0x1e, 5u);
        wr_u64(cd, 0x20, (uint64_t)(uintptr_t)hbm_mask);
        wr_u32(cd, 0x54, 16u);
        wr_u32(cd, 0x58, 32u);

        SetLastError(0x2468u);
        CHECK(NtUserSetCursorIconDataEx(hcur, &mod_us, &res_us, cd, 0u));
        CHECK(GetLastError() == 0x2468u);

        W64_ICONINFO ii;
        memset(&ii, 0, sizeof(ii));
        WCHAR res_buf[32];
        memset(res_buf, 0, sizeof(res_buf));
        W64_UNICODE_STRING res_out = { 0, sizeof(res_buf), 0, res_buf };
        CHECK(NtUserGetIconInfo(hcur, &ii, NULL, &res_out, NULL, 0));
        CHECK(ii.fIcon == FALSE);
        CHECK(ii.xHotspot == 3u && ii.yHotspot == 5u);
        CHECK(ii.hbmMask != NULL && ii.hbmColor == NULL);
        CHECK(DeleteObject(ii.hbmMask));
        CHECK(res_out.Length == (uint16_t)wcslen(res_text));
        CHECK(memcmp(res_buf, res_text, wcslen(res_text) * sizeof(WCHAR)) == 0);

        INT cx = 0, cy = 0;
        CHECK(NtUserGetIconSize(hcur, 0u, &cx, &cy));
        CHECK(cx == 16 && cy == 32);

        CHECK(NtUserDestroyCursor(hcur, 0u));
        CHECK(!NtUserDestroyCursor(hcur, 0u));
    }

    // ------------------------------------------------------------------
    // 3. Animated cursor (CURSORF_ACON, 2 CURSORF_ACONFRAME frames, 3 steps)
    // ------------------------------------------------------------------
    {
        W64_UNICODE_STRING empty_mod = make_us_empty();
        W64_UNICODE_STRING empty_res = make_us_int(0u);

        HCURSOR f0 = NtUserCreateEmptyCursorObject(0);
        HCURSOR f1 = NtUserCreateEmptyCursorObject(0);
        HCURSOR normal = NtUserCreateEmptyCursorObject(0);
        CHECK(f0 != NULL && f1 != NULL && normal != NULL);

        const struct { HCURSOR h; int dim; uint32_t flags; } specs[3] = {
            { f0,     8,  CURSORF_ACONFRAME },
            { f1,     12, CURSORF_ACONFRAME },
            { normal, 8,  0u },
        };
        for (size_t i = 0; i < 3; ++i) {
            HBITMAP m = NULL, c = NULL;
            CHECK(make_color_pair(CreateBitmap, specs[i].dim, specs[i].dim, 0, &m, &c) == 0);
            unsigned char cd[CURSORDATA_SIZE];
            memset(cd, 0, sizeof(cd));
            wr_u16(cd, 0x10, RT_CURSOR_ID);
            wr_u32(cd, 0x18, specs[i].flags);
            wr_u16(cd, 0x1c, 1u);
            wr_u16(cd, 0x1e, 2u);
            wr_u64(cd, 0x20, (uint64_t)(uintptr_t)m);
            wr_u64(cd, 0x28, (uint64_t)(uintptr_t)c);
            wr_u32(cd, 0x54, (uint32_t)specs[i].dim);
            wr_u32(cd, 0x58, (uint32_t)(specs[i].dim * 2));
            CHECK(NtUserSetCursorIconDataEx(specs[i].h, &empty_mod, &empty_res, cd, 96u));
        }

        HCURSOR hani = NtUserCreateEmptyCursorObject(1);
        CHECK(hani != NULL);

        uint64_t packed_words[6];
        memset(packed_words, 0, sizeof(packed_words));
        unsigned char *packed = (unsigned char *)packed_words;
        wr_u64(packed, 0, (uint64_t)(uintptr_t)f0);
        wr_u64(packed, 8, (uint64_t)(uintptr_t)f1);
        wr_u32(packed, 16, 12u);
        wr_u32(packed, 20, 24u);
        wr_u32(packed, 24, 12u);
        wr_u32(packed, 28, 0u);
        wr_u32(packed, 32, 1u);
        wr_u32(packed, 36, 0u);

        unsigned char cd[CURSORDATA_SIZE];
        memset(cd, 0, sizeof(cd));
        wr_u16(cd, 0x10, RT_CURSOR_ID);
        wr_u32(cd, 0x18, CURSORF_ACON);
        wr_u32(cd, 0x60, 2u);  // cpcur
        wr_u32(cd, 0x64, 3u);  // cicur
        wr_u64(cd, 0x68, (uint64_t)(uintptr_t)packed);
        wr_u64(cd, 0x70, 28u); // aicur_off
        wr_u64(cd, 0x78, 16u); // ajifRate_off

        // Negative animated: bad offsets preserve LastError.
        wr_u64(cd, 0x70, 24u);
        SetLastError(0x3131u);
        CHECK(!NtUserSetCursorIconDataEx(hani, &empty_mod, &empty_res, cd, 96u));
        CHECK(GetLastError() == 0x3131u);
        wr_u64(cd, 0x70, 28u);

        // Negative animated: misaligned aspcur (+1) preserves LastError.
        wr_u64(cd, 0x68, (uint64_t)(uintptr_t)(packed + 1));
        SetLastError(0x3232u);
        CHECK(!NtUserSetCursorIconDataEx(hani, &empty_mod, &empty_res, cd, 96u));
        CHECK(GetLastError() == 0x3232u);
        wr_u64(cd, 0x68, (uint64_t)(uintptr_t)packed);

        // Negative animated: out-of-range aicur index -> ERROR_INVALID_PARAMETER.
        wr_u32(packed, 36, 2u);
        SetLastError(0u);
        CHECK(!NtUserSetCursorIconDataEx(hani, &empty_mod, &empty_res, cd, 96u));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        wr_u32(packed, 36, 0u);

        // Negative animated: all-zero rates -> ERROR_INVALID_PARAMETER.
        wr_u32(packed, 16, 0u);
        wr_u32(packed, 20, 0u);
        wr_u32(packed, 24, 0u);
        SetLastError(0u);
        CHECK(!NtUserSetCursorIconDataEx(hani, &empty_mod, &empty_res, cd, 96u));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        wr_u32(packed, 16, 12u);
        wr_u32(packed, 20, 24u);
        wr_u32(packed, 24, 12u);

        // Negative animated: frame missing CURSORF_ACONFRAME -> ERROR_INVALID_CURSOR_HANDLE.
        wr_u64(packed, 8, (uint64_t)(uintptr_t)normal);
        SetLastError(0u);
        CHECK(!NtUserSetCursorIconDataEx(hani, &empty_mod, &empty_res, cd, 96u));
        CHECK(GetLastError() == ERROR_INVALID_CURSOR_HANDLE);
        wr_u64(packed, 8, (uint64_t)(uintptr_t)f1);

        // Positive animated commit.
        SetLastError(0x5555u);
        CHECK(NtUserSetCursorIconDataEx(hani, &empty_mod, &empty_res, cd, 96u));
        CHECK(GetLastError() == 0x5555u);

        DWORD rate = 0, steps = 0;
        HCURSOR s0 = NtUserGetCursorFrameInfo(hani, 0u, &rate, &steps);
        CHECK(s0 != NULL && rate == 12u && steps == 3u);
        HCURSOR s1 = NtUserGetCursorFrameInfo(hani, 1u, &rate, &steps);
        CHECK(s1 != NULL && s1 != s0 && rate == 24u && steps == 3u);
        HCURSOR s2 = NtUserGetCursorFrameInfo(hani, 2u, &rate, &steps);
        CHECK(s2 == s0);

        INT cx = 0, cy = 0;
        CHECK(NtUserGetIconSize(hani, 0u, &cx, &cy) && cx == 8 && cy == 16);
        CHECK(NtUserGetIconSize(hani, 1u, &cx, &cy) && cx == 12 && cy == 24);

        CHECK(NtUserDestroyCursor(hani, 0u));
        CHECK(NtUserDestroyCursor(f0, 0u));
        CHECK(NtUserDestroyCursor(f1, 0u));
        CHECK(NtUserDestroyCursor(normal, 0u));
    }

    // ------------------------------------------------------------------
    // 4. Negative handles, SEH pointers, forbidden flags, and bitmap dims
    // ------------------------------------------------------------------
    {
        W64_UNICODE_STRING empty_mod = make_us_empty();
        W64_UNICODE_STRING empty_res = make_us_int(0u);
        unsigned char cd[CURSORDATA_SIZE];
        memset(cd, 0, sizeof(cd));

        SetLastError(0u);
        CHECK(!NtUserSetCursorIconDataEx(NULL, &empty_mod, &empty_res, cd, 96u));
        CHECK(GetLastError() == ERROR_INVALID_CURSOR_HANDLE);

        SetLastError(0u);
        CHECK(!NtUserSetCursorIconDataEx((HCURSOR)(uintptr_t)0x123456u, &empty_mod, &empty_res, cd, 96u));
        CHECK(GetLastError() == ERROR_INVALID_CURSOR_HANDLE);

        HCURSOR hcur = NtUserCreateEmptyCursorObject(0);
        CHECK(hcur != NULL);

        // Null / inaccessible pointers preserve LastError (SEH filter 0x336170).
        SetLastError(0x4141u);
        CHECK(!NtUserSetCursorIconDataEx(hcur, NULL, &empty_res, cd, 96u));
        CHECK(GetLastError() == 0x4141u);
        CHECK(!NtUserSetCursorIconDataEx(hcur, &empty_mod, NULL, cd, 96u));
        CHECK(GetLastError() == 0x4141u);
        CHECK(!NtUserSetCursorIconDataEx(hcur, &empty_mod, &empty_res, NULL, 96u));
        CHECK(GetLastError() == 0x4141u);
        CHECK(!NtUserSetCursorIconDataEx(hcur, &empty_mod, &empty_res, noaccess_page, 96u));
        CHECK(GetLastError() == 0x4141u);

        WCHAR wide[2] = { L'A', 0 };
        W64_UNICODE_STRING bad_align = { 2u, 4u, 0u, (WCHAR *)((uintptr_t)wide + 1u) };
        CHECK(!NtUserSetCursorIconDataEx(hcur, &bad_align, &empty_res, cd, 96u));
        CHECK(GetLastError() == 0x4141u);

        W64_UNICODE_STRING bad_len = { 6u, 4u, 0u, wide };
        CHECK(!NtUserSetCursorIconDataEx(hcur, &bad_len, &empty_res, cd, 96u));
        CHECK(GetLastError() == 0x4141u);

        W64_UNICODE_STRING odd_len = { 3u, 4u, 0u, wide };
        CHECK(!NtUserSetCursorIconDataEx(hcur, &odd_len, &empty_res, cd, 96u));
        CHECK(GetLastError() == 0x4141u);

        // Forbidden CURSORF_flags -> ERROR_INVALID_FLAGS (1004).
        const uint32_t bad_flags[3] = { 0x0010u, 0x0800u, 0x80000000u };
        for (size_t i = 0; i < 3; ++i) {
            wr_u32(cd, 0x18, bad_flags[i]);
            SetLastError(0u);
            CHECK(!NtUserSetCursorIconDataEx(hcur, &empty_mod, &empty_res, cd, 96u));
            CHECK(GetLastError() == ERROR_INVALID_FLAGS);
        }
        wr_u32(cd, 0x18, 0u);

        // Missing hbmMask -> ERROR_INVALID_PARAMETER.
        wr_u32(cd, 0x54, 16u);
        wr_u32(cd, 0x58, 32u);
        SetLastError(0u);
        CHECK(!NtUserSetCursorIconDataEx(hcur, &empty_mod, &empty_res, cd, 96u));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        // Mismatched mask/color height -> ERROR_INVALID_PARAMETER.
        HBITMAP m16 = NULL, c16 = NULL, m12 = NULL, c12 = NULL;
        CHECK(make_color_pair(CreateBitmap, 16, 16, 0, &m16, &c16) == 0);
        CHECK(make_color_pair(CreateBitmap, 16, 12, 0, &m12, &c12) == 0);
        wr_u64(cd, 0x20, (uint64_t)(uintptr_t)m16);
        wr_u64(cd, 0x28, (uint64_t)(uintptr_t)c12);
        SetLastError(0u);
        CHECK(!NtUserSetCursorIconDataEx(hcur, &empty_mod, &empty_res, cd, 96u));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        CHECK(DeleteObject(m16));
        CHECK(DeleteObject(c16));
        CHECK(DeleteObject(m12));
        CHECK(DeleteObject(c12));
        CHECK(NtUserDestroyCursor(hcur, 0u));
    }

    CHECK(VirtualFree(noaccess_page, 0, MEM_RELEASE));
    puts("PASS zero_menu73");
    return 0;
}
