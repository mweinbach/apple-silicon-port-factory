// Verified Win64 dynamic guest test for ordinal-only user32.dll #2555
// GetPrefixCount (retail Windows 11 26100.712 user32.dll RVA 0x3d70,
// .pdata 0x3d70..0x3e5d):
//   int WINAPI GetPrefixCount(LPCWSTR lpstr, int cb, LPWSTR lpstrCopy, int charcopy);
// Verifies strictly ordinal-only export visibility, exact retail prefix
// handling ('&', '&&', 0x001E, 0x001F), truncation / charcopy / cb <= 0 /
// NULL-copy semantics, 16-bit HIWORD/LOWORD wraparound, in-place / backward /
// forward buffer aliasing, unaligned odd-byte buffers, LastError preservation,
// and atomic ERROR_NOACCESS rejection on null, low, protected, and out-of-bounds
// heap guest memory.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND_ORD(mod, ord, var, type) \
    type var = (type)(void *)GetProcAddress(mod, MAKEINTRESOURCEA(ord)); \
    CHECK(var != NULL)

#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif

#define CH_PREFIX        ((WCHAR)0x0026u)
#define CH_ENGLISHPREFIX ((WCHAR)0x001Eu)
#define CH_KANJIPREFIX   ((WCHAR)0x001Fu)

typedef int (WINAPI *GetPrefixCountFn)(LPCWSTR, int, LPWSTR, int);

static uint16_t ret_count(int r) {
    return (uint16_t)(((uint32_t)r) >> 16);
}

static uint16_t ret_pos(int r) {
    return (uint16_t)(((uint32_t)r) & 0xFFFFu);
}

static uint16_t rd_u16(const unsigned char *p, size_t off) {
    uint16_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static uint32_t rd_u32(const unsigned char *p, size_t off) {
    uint32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void wr_u16(unsigned char *p, size_t off, uint16_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void fill_u16(WCHAR *buf, size_t count, WCHAR val) {
    for (size_t i = 0; i < count; i++) {
        buf[i] = val;
    }
}

static int eq_wstr_n(const WCHAR *a, const WCHAR *b, size_t n) {
    for (size_t i = 0; i < n; i++) {
        if (a[i] != b[i]) return 0;
    }
    return 1;
}

int main(void) {
    HMODULE u32 = LoadLibraryA("user32.dll");
    CHECK(u32 != NULL);
    CHECK(is_port_builtin(u32));

    // Strictly ordinal-only export (#2555, unnamed in retail user32.dll).
    BIND_ORD(u32, 2555, pGetPrefixCount, GetPrefixCountFn);
    CHECK(!GetProcAddress(u32, "#2555"));
    CHECK(!GetProcAddress(u32, "GetPrefixCount"));

    const DWORD sentinel_err = 0x13572468u;
    SetLastError(sentinel_err);

    WCHAR dst[32];
    int r = 0;

    // ------------------------------------------------------------------
    // 1. Plain strings and '&' / '&&' prefix handling
    // ------------------------------------------------------------------
    fill_u16(dst, 32, 0xBEEFu);
    r = pGetPrefixCount(L"Hello", 5, dst, 16);
    CHECK(r == 0x0000FFFF);
    CHECK(ret_count(r) == 0u && ret_pos(r) == 0xFFFFu);
    CHECK(eq_wstr_n(dst, L"Hello", 6));
    CHECK(dst[6] == 0xBEEFu);
    CHECK(GetLastError() == sentinel_err);

    fill_u16(dst, 32, 0xBEEFu);
    r = pGetPrefixCount(L"&File", 5, dst, 16);
    CHECK(ret_count(r) == 1u && ret_pos(r) == 0u);
    CHECK(eq_wstr_n(dst, L"File", 5));
    CHECK(dst[5] == 0xBEEFu);

    fill_u16(dst, 32, 0xBEEFu);
    r = pGetPrefixCount(L"F&ile", 5, dst, 16);
    CHECK(ret_count(r) == 1u && ret_pos(r) == 1u);
    CHECK(eq_wstr_n(dst, L"File", 5));

    // Multiple single prefixes: last mnemonic position wins.
    fill_u16(dst, 32, 0xBEEFu);
    r = pGetPrefixCount(L"A&B&C", 5, dst, 16);
    CHECK(ret_count(r) == 2u && ret_pos(r) == 2u);
    CHECK(eq_wstr_n(dst, L"ABC", 4));

    // Escaped '&&' emits literal '&' and leaves mnemonic position unchanged.
    fill_u16(dst, 32, 0xBEEFu);
    r = pGetPrefixCount(L"A&&B", 4, dst, 16);
    CHECK(ret_count(r) == 1u && ret_pos(r) == 0xFFFFu);
    CHECK(eq_wstr_n(dst, L"A&B", 4));

    fill_u16(dst, 32, 0xBEEFu);
    r = pGetPrefixCount(L"&A&&B", 5, dst, 16);
    CHECK(ret_count(r) == 2u && ret_pos(r) == 0u);
    CHECK(eq_wstr_n(dst, L"A&B", 4));

    fill_u16(dst, 32, 0xBEEFu);
    r = pGetPrefixCount(L"&&&A", 4, dst, 16);
    CHECK(ret_count(r) == 2u && ret_pos(r) == 1u);
    CHECK(eq_wstr_n(dst, L"&A", 3));

    fill_u16(dst, 32, 0xBEEFu);
    r = pGetPrefixCount(L"&&&&", 4, dst, 16);
    CHECK(ret_count(r) == 2u && ret_pos(r) == 0xFFFFu);
    CHECK(eq_wstr_n(dst, L"&&", 3));

    // Trailing single '&' (followed by NUL) vs retail peek into second '&' at [cb].
    fill_u16(dst, 32, 0xBEEFu);
    r = pGetPrefixCount(L"A&", 2, dst, 16);
    CHECK(ret_count(r) == 1u && ret_pos(r) == 1u);
    CHECK(eq_wstr_n(dst, L"A", 2));

    fill_u16(dst, 32, 0xBEEFu);
    r = pGetPrefixCount(L"A&&", 2, dst, 16);
    CHECK(ret_count(r) == 1u && ret_pos(r) == 0xFFFFu);
    CHECK(eq_wstr_n(dst, L"A&", 3));

    // ------------------------------------------------------------------
    // 2. CH_ENGLISHPREFIX (0x001E) and CH_KANJIPREFIX (0x001F)
    // ------------------------------------------------------------------
    {
        const WCHAR s_eng[] = { L'A', CH_ENGLISHPREFIX, L'B', 0 };
        fill_u16(dst, 32, 0xBEEFu);
        r = pGetPrefixCount(s_eng, 3, dst, 16);
        CHECK(ret_count(r) == 1u && ret_pos(r) == 1u);
        CHECK(eq_wstr_n(dst, L"AB", 3));

        // Double 0x001E does not collapse to a literal character.
        const WCHAR s_eng2[] = { L'A', CH_ENGLISHPREFIX, CH_ENGLISHPREFIX, L'B', 0 };
        fill_u16(dst, 32, 0xBEEFu);
        r = pGetPrefixCount(s_eng2, 4, dst, 16);
        CHECK(ret_count(r) == 2u && ret_pos(r) == 1u);
        CHECK(eq_wstr_n(dst, L"AB", 3));

        // 0x001F skips next WCHAR unconditionally (+2 count, preserves pos).
        const WCHAR s_kanji[] = { L'A', CH_KANJIPREFIX, L'X', L'B', 0 };
        fill_u16(dst, 32, 0xBEEFu);
        r = pGetPrefixCount(s_kanji, 4, dst, 16);
        CHECK(ret_count(r) == 2u && ret_pos(r) == 0xFFFFu);
        CHECK(eq_wstr_n(dst, L"AB", 3));

        // 0x001F swallows '&' without treating it as a mnemonic prefix.
        const WCHAR s_kanji_amp[] = { CH_KANJIPREFIX, CH_PREFIX, L'A', 0 };
        fill_u16(dst, 32, 0xBEEFu);
        r = pGetPrefixCount(s_kanji_amp, 3, dst, 16);
        CHECK(ret_count(r) == 2u && ret_pos(r) == 0xFFFFu);
        CHECK(eq_wstr_n(dst, L"A", 2));

        // 0x001F swallows embedded NUL without terminating scan.
        const WCHAR s_kanji_nul[] = { L'A', CH_KANJIPREFIX, 0, CH_PREFIX, L'B', 0 };
        fill_u16(dst, 32, 0xBEEFu);
        r = pGetPrefixCount(s_kanji_nul, 5, dst, 16);
        CHECK(ret_count(r) == 3u && ret_pos(r) == 1u);
        CHECK(eq_wstr_n(dst, L"AB", 3));

        // 0x001F at exact cb boundary breaks immediately with +1 (not +2).
        const WCHAR s_kanji_end[] = { L'A', CH_KANJIPREFIX, L'X', 0 };
        fill_u16(dst, 32, 0xBEEFu);
        r = pGetPrefixCount(s_kanji_end, 2, dst, 16);
        CHECK(ret_count(r) == 1u && ret_pos(r) == 0xFFFFu);
        CHECK(eq_wstr_n(dst, L"A", 2));

        // Combined '&' followed by 0x001F preserves earlier mnemonic pos.
        const WCHAR s_combo[] = { CH_PREFIX, L'A', CH_KANJIPREFIX, L'X', L'B', 0 };
        fill_u16(dst, 32, 0xBEEFu);
        r = pGetPrefixCount(s_combo, 5, dst, 16);
        CHECK(ret_count(r) == 3u && ret_pos(r) == 0u);
        CHECK(eq_wstr_n(dst, L"AB", 3));

        // Normal embedded NUL stops scanning early.
        const WCHAR s_nul[] = { CH_PREFIX, L'A', 0, CH_PREFIX, L'B', 0 };
        fill_u16(dst, 32, 0xBEEFu);
        r = pGetPrefixCount(s_nul, 5, dst, 16);
        CHECK(ret_count(r) == 1u && ret_pos(r) == 0u);
        CHECK(eq_wstr_n(dst, L"A", 2));
    }

    // ------------------------------------------------------------------
    // 3. cb <= 0, lpstrCopy == NULL, and charcopy truncation semantics
    // ------------------------------------------------------------------
    CHECK(pGetPrefixCount(NULL, 0, NULL, 0) == 0x0000FFFF);
    CHECK(pGetPrefixCount(NULL, -1, NULL, 0) == 0x0000FFFF);
    CHECK(pGetPrefixCount(NULL, INT32_MIN, NULL, 0) == 0x0000FFFF);

    // cb <= 0 with non-null dst still writes NUL at dst[0] even if charcopy <= 0.
    fill_u16(dst, 32, 0xBEEFu);
    CHECK(pGetPrefixCount(NULL, 0, dst, 0) == 0x0000FFFF);
    CHECK(dst[0] == 0u && dst[1] == 0xBEEFu);

    fill_u16(dst, 32, 0xBEEFu);
    CHECK(pGetPrefixCount(NULL, -7, dst, -3) == 0x0000FFFF);
    CHECK(dst[0] == 0u && dst[1] == 0xBEEFu);

    // lpstrCopy == NULL ignores charcopy completely (even 0 or negative).
    r = pGetPrefixCount(L"&File&&1", 8, NULL, 0);
    CHECK(ret_count(r) == 2u && ret_pos(r) == 0u);
    r = pGetPrefixCount(L"&File&&1", 8, NULL, INT32_MIN);
    CHECK(ret_count(r) == 2u && ret_pos(r) == 0u);

    // cb > 0 with charcopy <= 0 stops before prefix handling and NUL-terminates dst.
    fill_u16(dst, 32, 0xBEEFu);
    CHECK(pGetPrefixCount(L"&ABC", 4, dst, 0) == 0x0000FFFF);
    CHECK(dst[0] == 0u && dst[1] == 0xBEEFu);

    fill_u16(dst, 32, 0xBEEFu);
    CHECK(pGetPrefixCount(L"&ABC", 4, dst, INT32_MIN) == 0x0000FFFF);
    CHECK(dst[0] == 0u && dst[1] == 0xBEEFu);

    // Truncation: writes charcopy non-NUL chars + trailing NUL (charcopy + 1 WCHARs).
    fill_u16(dst, 32, 0xBEEFu);
    CHECK(pGetPrefixCount(L"ABCDE", 5, dst, 3) == 0x0000FFFF);
    CHECK(eq_wstr_n(dst, L"ABC", 4));
    CHECK(dst[4] == 0xBEEFu);

    // Single '&' consumes 1 charcopy unit; '&&' and 0x001F+X each consume 1 unit.
    fill_u16(dst, 32, 0xBEEFu);
    r = pGetPrefixCount(L"&AB", 3, dst, 1);
    CHECK(ret_count(r) == 1u && ret_pos(r) == 0u);
    CHECK(dst[0] == 0u && dst[1] == 0xBEEFu);

    fill_u16(dst, 32, 0xBEEFu);
    r = pGetPrefixCount(L"&AB", 3, dst, 2);
    CHECK(ret_count(r) == 1u && ret_pos(r) == 0u);
    CHECK(eq_wstr_n(dst, L"A", 2));
    CHECK(dst[2] == 0xBEEFu);

    fill_u16(dst, 32, 0xBEEFu);
    r = pGetPrefixCount(L"&&AB", 4, dst, 1);
    CHECK(ret_count(r) == 1u && ret_pos(r) == 0xFFFFu);
    CHECK(eq_wstr_n(dst, L"&", 2));
    CHECK(dst[2] == 0xBEEFu);

    {
        const WCHAR s_ktrunc[] = { CH_KANJIPREFIX, L'X', L'A', 0 };
        fill_u16(dst, 32, 0xBEEFu);
        r = pGetPrefixCount(s_ktrunc, 3, dst, 2);
        CHECK(ret_count(r) == 2u && ret_pos(r) == 0xFFFFu);
        CHECK(eq_wstr_n(dst, L"A", 2));
        CHECK(dst[2] == 0xBEEFu);
    }

    // Large cb = INT32_MAX terminates cleanly at NUL.
    fill_u16(dst, 32, 0xBEEFu);
    r = pGetPrefixCount(L"&OK", INT32_MAX, dst, INT32_MAX);
    CHECK(ret_count(r) == 1u && ret_pos(r) == 0u);
    CHECK(eq_wstr_n(dst, L"OK", 3));
    CHECK(GetLastError() == sentinel_err);

    // ------------------------------------------------------------------
    // 4. Buffer aliasing (in-place, backward, forward) & unaligned access
    // ------------------------------------------------------------------
    {
        // Exact in-place alias: lpstrCopy == lpstr.
        WCHAR inplace[8] = { L'A', L'&', L'B', L'&', L'&', L'C', 0, 0xBEEFu };
        r = pGetPrefixCount(inplace, 6, inplace, 6);
        CHECK(ret_count(r) == 2u && ret_pos(r) == 1u);
        CHECK(eq_wstr_n(inplace, L"AB&C", 5));
        CHECK(inplace[5] == L'C' && inplace[7] == 0xBEEFu);

        // Backward overlap: lpstrCopy == lpstr - 1.
        WCHAR back[8] = { 0xBEEFu, L'&', L'X', L'&', L'Y', 0, 0xBEEFu, 0xBEEFu };
        r = pGetPrefixCount(back + 1, 4, back, 4);
        CHECK(ret_count(r) == 2u && ret_pos(r) == 1u);
        CHECK(eq_wstr_n(back, L"XY", 3));

        // Forward overlap: lpstrCopy == lpstr + 1 (live retail propagation).
        WCHAR fwd[6] = { L'A', L'&', L'B', 0xBEEFu, 0xBEEFu, 0xBEEFu };
        r = pGetPrefixCount(fwd, 3, fwd + 1, 3);
        CHECK(r == 0x0000FFFF);
        CHECK(eq_wstr_n(fwd, L"AAAA", 5));
        CHECK(fwd[5] == 0xBEEFu);

        // Unaligned odd-byte source and destination.
        unsigned char src_raw[32];
        unsigned char dst_raw[32];
        memset(src_raw, 0xAA, sizeof(src_raw));
        memset(dst_raw, 0x55, sizeof(dst_raw));
        const WCHAR un_src[] = { L'F', L'&', L'i', L'l', L'e', L'&', L'&', CH_ENGLISHPREFIX, L'!', 0 };
        for (size_t i = 0; i < 10; i++) {
            wr_u16(src_raw, 1u + i * 2u, un_src[i]);
        }
        r = pGetPrefixCount((LPCWSTR)(src_raw + 1), 9, (LPWSTR)(dst_raw + 1), 12);
        CHECK(ret_count(r) == 3u && ret_pos(r) == 5u);
        CHECK(dst_raw[0] == 0x55u);
        const WCHAR un_exp[] = { L'F', L'i', L'l', L'e', L'&', L'!', 0 };
        for (size_t i = 0; i < 7; i++) {
            CHECK(rd_u16(dst_raw, 1u + i * 2u) == un_exp[i]);
        }
        CHECK(dst_raw[1u + 7u * 2u] == 0x55u);

        // Odd-byte forward overlap: dst == src + 1 byte.
        unsigned char odd_fwd[8] = { 'A', 0, 'B', 0, 'C', 0x77u, 0xCCu, 0xCCu };
        r = pGetPrefixCount((LPCWSTR)odd_fwd, 3, (LPWSTR)(odd_fwd + 1), 3);
        CHECK(r == 0x0000FFFF);
        CHECK(odd_fwd[0] == 'A' && odd_fwd[1] == 'A' && odd_fwd[2] == 0u &&
              odd_fwd[3] == 0u && odd_fwd[4] == 0u && odd_fwd[5] == 0x77u &&
              odd_fwd[6] == 0xCCu);
    }

    // ------------------------------------------------------------------
    // 5. 16-bit HIWORD / LOWORD wraparound
    // ------------------------------------------------------------------
    {
        HANDLE heap = GetProcessHeap();
        CHECK(heap != NULL);

        WCHAR *many = (WCHAR *)HeapAlloc(heap, 0, (65538u) * sizeof(WCHAR));
        CHECK(many != NULL);
        for (size_t i = 0; i < 65536u; i++) {
            many[i] = CH_ENGLISHPREFIX;
        }
        many[65536u] = L'Z';
        many[65537u] = 0;
        r = pGetPrefixCount(many, 65537, NULL, 0);
        CHECK(r == 0x00000000);
        CHECK(HeapFree(heap, 0, many));

        WCHAR *long_pos = (WCHAR *)HeapAlloc(heap, 0, (65540u) * sizeof(WCHAR));
        CHECK(long_pos != NULL);
        for (size_t i = 0; i < 65537u; i++) {
            long_pos[i] = L'A';
        }
        long_pos[65537u] = CH_PREFIX;
        long_pos[65538u] = L'B';
        long_pos[65539u] = 0;
        r = pGetPrefixCount(long_pos, 65539, NULL, 0);
        CHECK(r == 0x00010001);
        CHECK(HeapFree(heap, 0, long_pos));
    }

    CHECK(GetLastError() == sentinel_err);

    // ------------------------------------------------------------------
    // 6. Error paths: null/low pointers, PAGE_READONLY, PAGE_NOACCESS,
    //    and exact HeapAlloc bounds (atomic without partial clobber)
    // ------------------------------------------------------------------
    SetLastError(0);
    CHECK(pGetPrefixCount(NULL, 1, NULL, 0) == 0);
    CHECK(GetLastError() == ERROR_NOACCESS);

    // cb > 0 with NULL source and charcopy == 0 still fails before touching dst.
    fill_u16(dst, 8, 0xCAFEu);
    SetLastError(0);
    CHECK(pGetPrefixCount(NULL, 1, dst, 0) == 0);
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(dst[0] == 0xCAFEu);

    SetLastError(0);
    CHECK(pGetPrefixCount((LPCWSTR)(uintptr_t)0x1234u, 1, NULL, 0) == 0);
    CHECK(GetLastError() == ERROR_NOACCESS);

    SetLastError(0);
    CHECK(pGetPrefixCount(NULL, 0, (LPWSTR)(uintptr_t)0x1234u, 0) == 0);
    CHECK(GetLastError() == ERROR_NOACCESS);

    unsigned char *pages = (unsigned char *)VirtualAlloc(
        NULL, 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages != NULL);
    unsigned char *ro_page = pages + 0x4000;

    // Seed readable text on second page before marking it PAGE_READONLY.
    const WCHAR ro_src[] = { L'&', L'R', L'e', L'a', L'd', 0 };
    for (size_t i = 0; i < 6; i++) {
        wr_u16(ro_page, i * 2u, ro_src[i]);
    }
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 0x4000, PAGE_READONLY, &old_prot));

    // Reading from PAGE_READONLY into RW destination succeeds.
    SetLastError(sentinel_err);
    fill_u16(dst, 16, 0xBEEFu);
    r = pGetPrefixCount((LPCWSTR)ro_page, 5, dst, 16);
    CHECK(ret_count(r) == 1u && ret_pos(r) == 0u);
    CHECK(eq_wstr_n(dst, L"Read", 5));
    CHECK(GetLastError() == sentinel_err);

    // Writing to PAGE_READONLY (cb == 0 and cb > 0) fails with ERROR_NOACCESS.
    SetLastError(0);
    CHECK(pGetPrefixCount(NULL, 0, (LPWSTR)ro_page, 0) == 0);
    CHECK(GetLastError() == ERROR_NOACCESS);

    SetLastError(0);
    CHECK(pGetPrefixCount(L"ABCD", 4, (LPWSTR)ro_page, 4) == 0);
    CHECK(GetLastError() == ERROR_NOACCESS);

    // Straddling RW -> RO fails atomically without clobbering writable prefix.
    wr_u32(ro_page - 4, 0, 0xCAFEBABEu);
    SetLastError(0);
    CHECK(pGetPrefixCount(L"ABCD", 4, (LPWSTR)(ro_page - 4), 4) == 0);
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(rd_u32(ro_page - 4, 0) == 0xCAFEBABEu);

    // Two chars fit before RO, trailing NUL hits RO -> fails atomically.
    SetLastError(0);
    CHECK(pGetPrefixCount(L"AB", 2, (LPWSTR)(ro_page - 4), 2) == 0);
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(rd_u32(ro_page - 4, 0) == 0xCAFEBABEu);

    // Odd unaligned write whose trailing NUL straddles RW -> RO fails atomically.
    SetLastError(0);
    CHECK(pGetPrefixCount(L"A", 1, (LPWSTR)(ro_page - 3), 1) == 0);
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(rd_u32(ro_page - 4, 0) == 0xCAFEBABEu);

    // PAGE_NOACCESS source checks (direct, odd straddle, trailing '&' peek).
    CHECK(VirtualProtect(ro_page, 0x4000, PAGE_NOACCESS, &old_prot));

    fill_u16(dst, 8, 0xBEEFu);
    SetLastError(0);
    CHECK(pGetPrefixCount((LPCWSTR)ro_page, 1, dst, 4) == 0);
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(dst[0] == 0xBEEFu);

    SetLastError(0);
    CHECK(pGetPrefixCount((LPCWSTR)(ro_page - 1), 1, dst, 4) == 0);
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(dst[0] == 0xBEEFu);

    wr_u16(ro_page - 4, 0, L'A');
    wr_u16(ro_page - 2, 0, CH_PREFIX);
    SetLastError(0);
    CHECK(pGetPrefixCount((LPCWSTR)(ro_page - 4), 2, dst, 4) == 0);
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(dst[0] == 0xBEEFu);

    CHECK(VirtualFree(pages, 0, MEM_RELEASE));

    // Exact HeapAlloc bounds: over-read and over-write fail atomically.
    {
        HANDLE heap = GetProcessHeap();
        WCHAR *h_src = (WCHAR *)HeapAlloc(heap, 0, 4u);
        WCHAR *h_dst = (WCHAR *)HeapAlloc(heap, 0, 4u);
        CHECK(h_src != NULL && h_dst != NULL);
        h_src[0] = L'A';
        h_src[1] = L'B';
        h_dst[0] = 0x1111u;
        h_dst[1] = 0x2222u;

        SetLastError(0);
        CHECK(pGetPrefixCount(h_src, 3, h_dst, 3) == 0);
        CHECK(GetLastError() == ERROR_NOACCESS);
        CHECK(h_dst[0] == 0x1111u && h_dst[1] == 0x2222u);

        SetLastError(0);
        CHECK(pGetPrefixCount(L"AB", 2, h_dst, 2) == 0);
        CHECK(GetLastError() == ERROR_NOACCESS);
        CHECK(h_dst[0] == 0x1111u && h_dst[1] == 0x2222u);

        CHECK(HeapFree(heap, 0, h_src));
        CHECK(HeapFree(heap, 0, h_dst));
    }

    puts("PASS zero_prefix406");
    return 0;
}
