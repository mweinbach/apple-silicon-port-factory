// Dynamic Win64 guest test for verified Windows 11 x64 icu.dll (68.2.0.6)
// grouping-letter and NLS-ICU sorting adapter exports:
//   CloseDefaultICUGroupingLetters (ord #1, RVA 0x409e0)
//   GetDefaultICUGroupingLetters   (ord #2, RVA 0x40a40)
//   GetICUGroupingLetter           (ord #3, RVA 0x40d90)
//   SortCloseHandle                (ord #4, RVA 0x40720)
//   SortGetHandle                  (ord #5, RVA 0x40740)
//   SortGetSearchKey               (ord #6, RVA 0x40760)
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type)                                   \
    type p##name = (type)(void *)GetProcAddress((mod), #name);  \
    CHECK(p##name != NULL)

#ifndef LINGUISTIC_IGNORECASE
#define LINGUISTIC_IGNORECASE 0x00000010u
#endif
#ifndef LINGUISTIC_IGNOREDIACRITIC
#define LINGUISTIC_IGNOREDIACRITIC 0x00000020u
#endif
#ifndef FIND_FROMSTART
#define FIND_FROMSTART 0x00400000u
#endif
#ifndef LCMAP_UPPERCASE
#define LCMAP_UPPERCASE 0x00000200u
#endif
#ifndef CSTR_EQUAL
#define CSTR_EQUAL 2
#endif
#ifndef ERROR_INVALID_FLAGS
#define ERROR_INVALID_FLAGS 1004u
#endif

typedef struct {
    DWORD reserved_flags;
    DWORD pad_04;
    LPWSTR letter;
    uintptr_t reserved_10;
    uintptr_t reserved_18;
} ICU_GROUPING_LETTER;

_Static_assert(sizeof(ICU_GROUPING_LETTER) == 0x20, "ICU_GROUPING_LETTER size");
_Static_assert(offsetof(ICU_GROUPING_LETTER, letter) == 0x08, "ICU_GROUPING_LETTER::letter offset");

typedef struct {
    DWORD dwNLSVersionInfoSize;
    DWORD dwNLSVersion;
    DWORD dwDefinedVersion;
    DWORD dwEffectiveId;
    BYTE guidCustomVersion[16];
} TEST_NLSVERSIONINFOEX;

_Static_assert(sizeof(TEST_NLSVERSIONINFOEX) == 0x20, "TEST_NLSVERSIONINFOEX size");
_Static_assert(offsetof(TEST_NLSVERSIONINFOEX, guidCustomVersion) == 0x10, "guidCustomVersion offset");

typedef int (WINAPI *SortGetSortKeyRedirectFn)(void *, DWORD, const WCHAR *, int, BYTE *, int, void *, intptr_t);
typedef int (WINAPI *SortChangeCaseRedirectFn)(void *, DWORD, const WCHAR *, int, WCHAR *, int, void *, intptr_t);
typedef int (WINAPI *SortCompareStringRedirectFn)(void *, DWORD, const WCHAR *, int, const WCHAR *, int, void *, intptr_t);
typedef int (WINAPI *SortFindStringRedirectFn)(void *, DWORD, const WCHAR *, int, const WCHAR *, int, int *, void *, intptr_t);
typedef int (WINAPI *SortIsDefinedStringRedirectFn)(void *, DWORD, DWORD, const WCHAR *, int);
typedef int (WINAPI *SortGetHashCodeRedirectFn)(void *, DWORD, const WCHAR *, int, int *);

typedef struct {
    DWORD dwVersion;
    DWORD pad_04;
    void *reserved_08;
    WCHAR szLocaleName[85];
    BYTE pad_ba[6];
    void *reserved_c0;
    BYTE guidCustomVersion[16];
    DWORD dwSortVersion;
    DWORD pad_dc;
    SortGetSortKeyRedirectFn pfnSortGetSortKey;
    SortChangeCaseRedirectFn pfnSortChangeCase;
    SortCompareStringRedirectFn pfnSortCompareString;
    SortFindStringRedirectFn pfnSortFindString;
    SortIsDefinedStringRedirectFn pfnSortIsDefinedString;
    SortGetHashCodeRedirectFn pfnSortGetHashCode;
} TEST_SORTING_HANDLE;

_Static_assert(offsetof(TEST_SORTING_HANDLE, guidCustomVersion) == 0xc8, "guidCustomVersion offset");
_Static_assert(offsetof(TEST_SORTING_HANDLE, dwSortVersion) == 0xd8, "dwSortVersion offset");
_Static_assert(offsetof(TEST_SORTING_HANDLE, pfnSortGetSortKey) == 0xe0, "pfnSortGetSortKey offset");
_Static_assert(offsetof(TEST_SORTING_HANDLE, pfnSortChangeCase) == 0xe8, "pfnSortChangeCase offset");
_Static_assert(offsetof(TEST_SORTING_HANDLE, pfnSortCompareString) == 0xf0, "pfnSortCompareString offset");
_Static_assert(offsetof(TEST_SORTING_HANDLE, pfnSortFindString) == 0xf8, "pfnSortFindString offset");
_Static_assert(offsetof(TEST_SORTING_HANDLE, pfnSortIsDefinedString) == 0x100, "pfnSortIsDefinedString offset");
_Static_assert(offsetof(TEST_SORTING_HANDLE, pfnSortGetHashCode) == 0x108, "pfnSortGetHashCode offset");

typedef void    (WINAPI *CloseDefaultICUGroupingLettersFn)(ICU_GROUPING_LETTER *, int);
typedef HRESULT (WINAPI *GetDefaultICUGroupingLettersFn)(LPCWSTR, ICU_GROUPING_LETTER **, int *);
typedef HRESULT (WINAPI *GetICUGroupingLetterFn)(LPCWSTR, LPCWSTR, LPWSTR *, LPWSTR *);
typedef void    (WINAPI *SortCloseHandleFn)(void *);
typedef void *  (WINAPI *SortGetHandleFn)(LPCWSTR, const void *, DWORD);
typedef int     (WINAPI *SortGetSearchKeyFn)(void *, DWORD, const WCHAR *, int, BYTE *, int);
typedef void    (WINAPI *CoTaskMemFreeFn)(void *);

static const BYTE kBaseIcuGuid[16] = {
    0x00, 0x00, 0x00, 0x00, 0x0e, 0x16, 0xb2, 0x4a,
    0x96, 0xdd, 0x3e, 0x34, 0x2b, 0xa4, 0x03, 0x63
};

int main(void) {
    HMODULE icu = LoadLibraryW(L"icu.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(icu != NULL && ole != NULL);
    CHECK(is_port_builtin(icu) && is_port_builtin(ole));

    BIND(icu, CloseDefaultICUGroupingLetters, CloseDefaultICUGroupingLettersFn);
    BIND(icu, GetDefaultICUGroupingLetters, GetDefaultICUGroupingLettersFn);
    BIND(icu, GetICUGroupingLetter, GetICUGroupingLetterFn);
    BIND(icu, SortCloseHandle, SortCloseHandleFn);
    BIND(icu, SortGetHandle, SortGetHandleFn);
    BIND(icu, SortGetSearchKey, SortGetSearchKeyFn);
    BIND(ole, CoTaskMemFree, CoTaskMemFreeFn);

    /* 1. Direct negative probes first. */
    {
        ICU_GROUPING_LETTER *arr = (ICU_GROUPING_LETTER *)(uintptr_t)0x1234u;
        int cnt = 77;
        CHECK(pGetDefaultICUGroupingLetters(L"en-\x00dcS", &arr, &cnt) == E_INVALIDARG);
        CHECK(arr == NULL && cnt == 0);

        WCHAR overlong[86];
        for (int i = 0; i < 85; ++i) overlong[i] = L'a';
        overlong[85] = 0;
        CHECK(pGetDefaultICUGroupingLetters(overlong, &arr, &cnt) == E_INVALIDARG);
        CHECK(pGetDefaultICUGroupingLetters(L"en-US", NULL, &cnt) == E_INVALIDARG);

        LPWSTR l1 = (LPWSTR)(uintptr_t)0x5555u;
        CHECK(pGetICUGroupingLetter(L"en-US", NULL, &l1, NULL) == E_INVALIDARG);
        CHECK(l1 == NULL);

        SetLastError(0);
        CHECK(pSortGetHandle(L"en-US", NULL, 1u) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_FLAGS);

        SetLastError(0);
        CHECK(pSortGetHandle(NULL, NULL, 0u) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    }

    /* 2. GetDefaultICUGroupingLetters + CloseDefaultICUGroupingLetters (en-US & sv-SE). */
    {
        ICU_GROUPING_LETTER *letters = NULL;
        int count = 0;
        CHECK(pGetDefaultICUGroupingLetters(L"en-US", &letters, &count) == S_OK);
        CHECK(letters != NULL && count == 28);
        for (int i = 0; i < count; ++i) {
            CHECK(letters[i].reserved_flags == 0);
            CHECK(letters[i].letter != NULL);
            CHECK(letters[i].reserved_10 == 0);
            CHECK(letters[i].reserved_18 == 0);
        }
        CHECK(wcscmp(letters[0].letter, L"!") == 0);
        CHECK(wcscmp(letters[1].letter, L"A") == 0);
        CHECK(wcscmp(letters[26].letter, L"Z") == 0);
        CHECK(letters[27].letter[0] == 0x2026u && letters[27].letter[1] == 0);
        pCloseDefaultICUGroupingLetters(letters, count);
        pCloseDefaultICUGroupingLetters(letters, count);
        pCloseDefaultICUGroupingLetters(NULL, 5);

        ICU_GROUPING_LETTER *sv_letters = NULL;
        int sv_count = 0;
        CHECK(pGetDefaultICUGroupingLetters(L"sv-SE", &sv_letters, &sv_count) == S_OK);
        CHECK(sv_letters != NULL && sv_count == 31);
        int found_aring = 0, found_auml = 0, found_ouml = 0;
        for (int i = 0; i < sv_count; ++i) {
            if (sv_letters[i].letter[0] == 0x00c5u && sv_letters[i].letter[1] == 0) found_aring = 1;
            if (sv_letters[i].letter[0] == 0x00c4u && sv_letters[i].letter[1] == 0) found_auml = 1;
            if (sv_letters[i].letter[0] == 0x00d6u && sv_letters[i].letter[1] == 0) found_ouml = 1;
        }
        CHECK(found_aring && found_auml && found_ouml);
        pCloseDefaultICUGroupingLetters(sv_letters, sv_count);
    }

    /* 3. GetICUGroupingLetter positive, locale tailoring, NULL locale, and unaligned outputs. */
    {
        struct {
            LPCWSTR locale;
            LPCWSTR input;
            WCHAR expected;
        } cases[] = {
            { L"en-US", L"apple",       L'A'    },
            { L"en-US", L"\x00e9lan",   L'E'    },
            { L"en-US", L"123",         L'!'    },
            { L"en-US", L"\x0391lpha",  0x2026u },
            { L"sv-SE", L"\x00e4pple",  0x00c4u },
            { L"es-ES", L"\u00f1andu",  0x00d1u },
            { L"ja-JP", L"\x3044",      0x3042u },
        };
        for (size_t i = 0; i < sizeof(cases) / sizeof(cases[0]); ++i) {
            LPWSTR l1 = NULL, l2 = NULL;
            CHECK(pGetICUGroupingLetter(cases[i].locale, cases[i].input, &l1, &l2) == S_OK);
            CHECK(l1 != NULL && l2 != NULL && l1 != l2);
            CHECK(l1[0] == cases[i].expected && l1[1] == 0);
            CHECK(l2[0] == cases[i].expected && l2[1] == 0);
            pCoTaskMemFree(l1);
            pCoTaskMemFree(l2);
        }

        /* NULL locale -> root; NULL second out-pointer accepted. */
        LPWSTR root_l = NULL;
        CHECK(pGetICUGroupingLetter(NULL, L"A", &root_l, NULL) == S_OK);
        CHECK(root_l != NULL && root_l[0] == 0x2026u && root_l[1] == 0);
        pCoTaskMemFree(root_l);

        /* Unaligned +1 byte output pointer slots. */
        BYTE raw[32];
        memset(raw, 0, sizeof(raw));
        LPWSTR *unaligned1 = (LPWSTR *)(raw + 1);
        LPWSTR *unaligned2 = (LPWSTR *)(raw + 11);
        CHECK(pGetICUGroupingLetter(L"en-US", L"zebra", unaligned1, unaligned2) == S_OK);
        LPWSTR p1 = NULL, p2 = NULL;
        memcpy(&p1, unaligned1, sizeof(p1));
        memcpy(&p2, unaligned2, sizeof(p2));
        CHECK(p1 != NULL && p2 != NULL && p1[0] == L'Z' && p2[0] == L'Z');
        pCoTaskMemFree(p1);
        pCoTaskMemFree(p2);
    }

    /* 4. SortGetHandle, GUID round-trip, NLS mapping, SortGetSearchKey, and redirect callbacks. */
    {
        TEST_SORTING_HANDLE *h_en = (TEST_SORTING_HANDLE *)pSortGetHandle(L"en-US", NULL, 0u);
        CHECK(h_en != NULL);
        CHECK(h_en->dwVersion == 2u);
        CHECK(h_en->dwSortVersion == 0x01020000u);
        CHECK(memcmp(h_en->guidCustomVersion, kBaseIcuGuid, 16) == 0);
        CHECK(h_en->pfnSortGetSortKey != NULL);
        CHECK(h_en->pfnSortChangeCase != NULL);
        CHECK(h_en->pfnSortCompareString != NULL);
        CHECK(h_en->pfnSortFindString != NULL);
        CHECK(h_en->pfnSortIsDefinedString != NULL);
        CHECK(h_en->pfnSortGetHashCode != NULL);

        /* Swedish handle -> GUID Data1 == 0x55 ("sv"), re-open by GUID alone. */
        TEST_SORTING_HANDLE *h_sv = (TEST_SORTING_HANDLE *)pSortGetHandle(L"sv-SE", NULL, 0u);
        CHECK(h_sv != NULL);
        DWORD sv_id = 0;
        memcpy(&sv_id, h_sv->guidCustomVersion, 4);
        CHECK(sv_id == 0x55u);
        CHECK(memcmp(h_sv->guidCustomVersion + 4, kBaseIcuGuid + 4, 12) == 0);

        TEST_NLSVERSIONINFOEX ver;
        memset(&ver, 0, sizeof(ver));
        ver.dwNLSVersionInfoSize = sizeof(ver);
        memcpy(ver.guidCustomVersion, h_sv->guidCustomVersion, 16);
        TEST_SORTING_HANDLE *h_sv_guid = (TEST_SORTING_HANDLE *)pSortGetHandle(NULL, &ver, 0u);
        CHECK(h_sv_guid != NULL);
        CHECK(memcmp(h_sv_guid->guidCustomVersion, h_sv->guidCustomVersion, 16) == 0);
        pSortCloseHandle(h_sv_guid);
        pSortCloseHandle(h_sv);

        /* Invalid GUID Data1 >= 109 rejected. */
        DWORD bad_id = 200u;
        memcpy(ver.guidCustomVersion, &bad_id, 4);
        SetLastError(0);
        CHECK(pSortGetHandle(L"en-US", &ver, 0u) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        /* NLS sort-name mapping: de-DE_phoneb -> de-u-co-phonebk (index 0x68). */
        TEST_SORTING_HANDLE *h_de = (TEST_SORTING_HANDLE *)pSortGetHandle(L"de-DE_phoneb", NULL, 0u);
        CHECK(h_de != NULL);
        DWORD de_id = 0;
        memcpy(&de_id, h_de->guidCustomVersion, 4);
        CHECK(de_id == 0x68u);
        pSortCloseHandle(h_de);

        /* SortGetSearchKey negative flags & parameters. */
        BYTE buf[64];
        static const DWORD bad_flags[] = { 0u, NORM_IGNORECASE, LINGUISTIC_IGNOREDIACRITIC, 0x100u };
        for (size_t i = 0; i < sizeof(bad_flags) / sizeof(bad_flags[0]); ++i) {
            SetLastError(0);
            CHECK(pSortGetSearchKey(h_en, bad_flags[i], L"hello", -1, buf, (int)sizeof(buf)) == -1);
            CHECK(GetLastError() == ERROR_INVALID_FLAGS);
        }
        SetLastError(0);
        CHECK(pSortGetSearchKey(h_en, LINGUISTIC_IGNORECASE, NULL, -1, buf, (int)sizeof(buf)) == -1);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        SetLastError(0);
        CHECK(pSortGetSearchKey(h_en, LINGUISTIC_IGNORECASE, L"hello", 0, buf, (int)sizeof(buf)) == -1);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        SetLastError(0);
        CHECK(pSortGetSearchKey(h_en, LINGUISTIC_IGNORECASE, L"hello", -1, NULL, 8) == -1);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        /* Preflight + insufficient buffer + prefix/diacritic semantics. */
        int need = pSortGetSearchKey(h_en, LINGUISTIC_IGNORECASE, L"hello", -1, NULL, 0);
        CHECK(need > 0 && need < (int)sizeof(buf));

        BYTE tiny[4] = { 0xAAu, 0xBBu, 0xCCu, 0xDDu };
        SetLastError(0);
        CHECK(pSortGetSearchKey(h_en, LINGUISTIC_IGNORECASE, L"hello", -1, tiny, 1) == -1);
        CHECK(tiny[0] == 0u);
        CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);

        BYTE k_lo[65], k_up[64], k_pre[64], k_acc_sec[64], k_lo_pri[64], k_acc_pri[64];
        /* Write into unaligned +1 buffer for k_lo. */
        int n_lo = pSortGetSearchKey(h_en, LINGUISTIC_IGNORECASE, L"hello", -1, k_lo + 1, 64);
        int n_up = pSortGetSearchKey(h_en, LINGUISTIC_IGNORECASE, L"HELLO", -1, k_up, 64);
        int n_pre = pSortGetSearchKey(h_en, LINGUISTIC_IGNORECASE, L"hel", -1, k_pre, 64);
        int n_acc_sec = pSortGetSearchKey(h_en, LINGUISTIC_IGNORECASE, L"h\x00e9llo", -1, k_acc_sec, 64);
        CHECK(n_lo == need && n_up == n_lo);
        CHECK(memcmp(k_lo + 1, k_up, (size_t)n_lo) == 0);
        CHECK(n_pre > 0 && n_pre < n_lo);
        CHECK(memcmp(k_lo + 1, k_pre, (size_t)n_pre) == 0);
        CHECK(n_acc_sec > 0 && (n_acc_sec != n_lo || memcmp(k_lo + 1, k_acc_sec, (size_t)n_lo) != 0));

        int n_lo_pri = pSortGetSearchKey(
            h_en, LINGUISTIC_IGNORECASE | LINGUISTIC_IGNOREDIACRITIC,
            L"hello", -1, k_lo_pri, 64
        );
        int n_acc_pri = pSortGetSearchKey(
            h_en, LINGUISTIC_IGNORECASE | LINGUISTIC_IGNOREDIACRITIC,
            L"h\x00e9llo", -1, k_acc_pri, 64
        );
        CHECK(n_lo_pri > 0 && n_lo_pri == n_acc_pri);
        CHECK(memcmp(k_lo_pri, k_acc_pri, (size_t)n_lo_pri) == 0);

        /* Direct guest calls into VA_DISPATCH-registered sorting_handle callbacks. */
        CHECK(h_en->pfnSortCompareString(
            h_en, NORM_IGNORECASE, L"hello", -1, L"HELLO", -1, NULL, 0
        ) == CSTR_EQUAL);
        CHECK(h_en->pfnSortIsDefinedString(h_en, 1u, 0u, L"hello", -1) == 1);
        WCHAR lone_surr[1] = { 0xD800u };
        CHECK(h_en->pfnSortIsDefinedString(h_en, 1u, 0u, lone_surr, 1) == 0);

        int sk_need = h_en->pfnSortGetSortKey(h_en, NORM_IGNORECASE, L"hello", -1, NULL, 0, NULL, 0);
        CHECK(sk_need > 0 && sk_need <= (int)sizeof(buf));
        CHECK(h_en->pfnSortGetSortKey(h_en, NORM_IGNORECASE, L"hello", -1, buf, (int)sizeof(buf), NULL, 0) == sk_need);

        WCHAR up_out[16];
        memset(up_out, 0, sizeof(up_out));
        int up_len = h_en->pfnSortChangeCase(h_en, LCMAP_UPPERCASE, L"hello", -1, up_out, 16, NULL, 0);
        CHECK(up_len == 6 && wcscmp(up_out, L"HELLO") == 0);

        int found_len = 0;
        int found_pos = h_en->pfnSortFindString(
            h_en, FIND_FROMSTART | NORM_IGNORECASE,
            L"hello", 5, L"ELL", 3, &found_len, NULL, 0
        );
        CHECK(found_pos == 1 && found_len == 3);

        int hash1 = 0, hash2 = 0;
        int h1 = h_en->pfnSortGetHashCode(h_en, NORM_IGNORECASE, L"hello", -1, &hash1);
        int h2 = h_en->pfnSortGetHashCode(h_en, NORM_IGNORECASE, L"HELLO", -1, &hash2);
        CHECK(h1 != 0 && h1 == h2 && hash1 == h1 && hash2 == h2);

        /* Close handle, verify double-close/NULL safety and post-close rejection. */
        pSortCloseHandle(h_en);
        pSortCloseHandle(h_en);
        pSortCloseHandle(NULL);
        SetLastError(0);
        CHECK(pSortGetSearchKey(h_en, LINGUISTIC_IGNORECASE, L"hello", -1, buf, (int)sizeof(buf)) == -1);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    }

    puts("PASS zero_icu152");
    return 0;
}
