// Dynamic Win64 guest test for retail dnsapi.dll UTF-8 and label transforms:
// DnsValidateUtf8Byte, DnsUtf8ToUnicode, DnsUnicodeToUtf8, DnsDowncaseDnsNameLabel.
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>
#include <string.h>

typedef DWORD (WINAPI *DnsValidateUtf8ByteFn)(BYTE, DWORD *);
typedef DWORD (WINAPI *DnsUtf8ToUnicodeFn)(const char *, DWORD, WCHAR *, DWORD);
typedef DWORD (WINAPI *DnsUnicodeToUtf8Fn)(const WCHAR *, DWORD, char *, DWORD);
typedef DWORD (WINAPI *DnsDowncaseDnsNameLabelFn)(char *, const char *, DWORD, DWORD);

#define DNS_DOWNCASE_ERR 0xFFFFFFFFu

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE dns = LoadLibraryW(L"dnsapi.dll");
    CHECK(k32 != NULL && dns != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(dns));

    DnsValidateUtf8ByteFn pValidateUtf8Byte =
        (DnsValidateUtf8ByteFn)(void *)GetProcAddress(dns, "DnsValidateUtf8Byte");
    DnsUtf8ToUnicodeFn pUtf8ToUnicode =
        (DnsUtf8ToUnicodeFn)(void *)GetProcAddress(dns, "DnsUtf8ToUnicode");
    DnsUnicodeToUtf8Fn pUnicodeToUtf8 =
        (DnsUnicodeToUtf8Fn)(void *)GetProcAddress(dns, "DnsUnicodeToUtf8");
    DnsDowncaseDnsNameLabelFn pDowncaseLabel =
        (DnsDowncaseDnsNameLabelFn)(void *)GetProcAddress(dns, "DnsDowncaseDnsNameLabel");
    CHECK(pValidateUtf8Byte != NULL);
    CHECK(pUtf8ToUnicode != NULL);
    CHECK(pUnicodeToUtf8 != NULL);
    CHECK(pDowncaseLabel != NULL);

    const DWORD sentinel = 0x13572468UL;

    /* 1. DnsValidateUtf8Byte: ASCII, 2/3/4-byte sequences, odd-aligned counter, errors. */
    {
        BYTE raw[6];
        memset(raw, 0xAA, sizeof(raw));
        DWORD init = 0;
        memcpy(raw + 1, &init, sizeof(init));
        DWORD *unaligned_trail = (DWORD *)(void *)(raw + 1);
        DWORD cur = 0;

        SetLastError(sentinel);
        CHECK(pValidateUtf8Byte((BYTE)'A', unaligned_trail) == ERROR_SUCCESS);
        CHECK(pValidateUtf8Byte(0x00u, unaligned_trail) == ERROR_SUCCESS);
        CHECK(pValidateUtf8Byte(0x7Fu, unaligned_trail) == ERROR_SUCCESS);
        memcpy(&cur, raw + 1, sizeof(cur));
        CHECK(cur == 0u);
        CHECK(GetLastError() == sentinel);

        /* Stray continuation byte when trail == 0. */
        CHECK(pValidateUtf8Byte(0x80u, unaligned_trail) == ERROR_INVALID_DATA);
        CHECK(pValidateUtf8Byte(0xBFu, unaligned_trail) == ERROR_INVALID_DATA);

        /* 2-byte sequence (C3 A9) with mid-sequence error checks. */
        CHECK(pValidateUtf8Byte(0xC3u, unaligned_trail) == ERROR_SUCCESS);
        memcpy(&cur, raw + 1, sizeof(cur));
        CHECK(cur == 1u);
        CHECK(pValidateUtf8Byte((BYTE)'a', unaligned_trail) == ERROR_INVALID_DATA);
        CHECK(pValidateUtf8Byte(0xC3u, unaligned_trail) == ERROR_INVALID_DATA);
        memcpy(&cur, raw + 1, sizeof(cur));
        CHECK(cur == 1u);
        CHECK(pValidateUtf8Byte(0xA9u, unaligned_trail) == ERROR_SUCCESS);
        memcpy(&cur, raw + 1, sizeof(cur));
        CHECK(cur == 0u);

        /* 3-byte (E2 82 AC) and 4-byte (F0 9F 98 80) sequences. */
        CHECK(pValidateUtf8Byte(0xE2u, unaligned_trail) == ERROR_SUCCESS);
        CHECK(pValidateUtf8Byte(0x82u, unaligned_trail) == ERROR_SUCCESS);
        CHECK(pValidateUtf8Byte(0xACu, unaligned_trail) == ERROR_SUCCESS);
        memcpy(&cur, raw + 1, sizeof(cur));
        CHECK(cur == 0u);

        CHECK(pValidateUtf8Byte(0xF0u, unaligned_trail) == ERROR_SUCCESS);
        CHECK(pValidateUtf8Byte(0x9Fu, unaligned_trail) == ERROR_SUCCESS);
        CHECK(pValidateUtf8Byte(0x98u, unaligned_trail) == ERROR_SUCCESS);
        CHECK(pValidateUtf8Byte(0x80u, unaligned_trail) == ERROR_SUCCESS);
        memcpy(&cur, raw + 1, sizeof(cur));
        CHECK(cur == 0u);

        /* 0xF8..0xFF invalid leads; null/unmapped pointer guards. */
        CHECK(pValidateUtf8Byte(0xF8u, unaligned_trail) == ERROR_INVALID_DATA);
        CHECK(pValidateUtf8Byte(0xFFu, unaligned_trail) == ERROR_INVALID_DATA);
        CHECK(raw[0] == 0xAAu && raw[5] == 0xAAu);
        CHECK(GetLastError() == sentinel);

        CHECK(pValidateUtf8Byte((BYTE)'a', NULL) == ERROR_INVALID_PARAMETER);
        CHECK(pValidateUtf8Byte((BYTE)'a', (DWORD *)(uintptr_t)0x1000u) == ERROR_INVALID_PARAMETER);
    }

    /* 2. DnsUtf8ToUnicode and DnsUnicodeToUtf8: roundtrip, odd alignment, NUL-term, errors. */
    {
        /* "München-" + U+1F600 (F0 9F 98 80): 13 UTF-8 bytes <-> 10 UTF-16 code units. */
        static const char utf8_src[13] = {
            'M', (char)0xC3, (char)0xBC, 'n', 'c', 'h', 'e', 'n', '-',
            (char)0xF0, (char)0x9F, (char)0x98, (char)0x80
        };
        static const WCHAR expected_w[10] = {
            L'M', 0x00FCu, L'n', L'c', L'h', L'e', L'n', L'-', 0xD83Du, 0xDE00u
        };

        CHECK(pUtf8ToUnicode(utf8_src, 13u, NULL, 0u) == 10u);

        BYTE w_raw[40];
        memset(w_raw, 0xCC, sizeof(w_raw));
        WCHAR *unaligned_w = (WCHAR *)(void *)(w_raw + 1);

        SetLastError(0);
        CHECK(pUtf8ToUnicode(utf8_src, 13u, unaligned_w, 3u) == 0u);
        CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);

        CHECK(pUtf8ToUnicode(utf8_src, 13u, unaligned_w, 10u) == 10u);
        for (size_t i = 0; i < 10; i++) {
            WCHAR got = 0;
            memcpy(&got, w_raw + 1 + i * sizeof(WCHAR), sizeof(WCHAR));
            CHECK(got == expected_w[i]);
        }
        CHECK(w_raw[0] == 0xCCu);

        /* Convert back from odd-aligned UTF-16 buffer to UTF-8. */
        CHECK(pUnicodeToUtf8(unaligned_w, 10u, NULL, 0u) == 13u);

        char u8_out[32];
        memset(u8_out, 0xDD, sizeof(u8_out));
        SetLastError(0);
        CHECK(pUnicodeToUtf8(unaligned_w, 10u, u8_out, 4u) == 0u);
        CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);

        CHECK(pUnicodeToUtf8(unaligned_w, 10u, u8_out, (DWORD)sizeof(u8_out)) == 13u);
        CHECK(memcmp(u8_out, utf8_src, 13) == 0);

        /* NUL-terminated (-1) conversion includes trailing NUL in count and output. */
        static const char cafe_z[] = "Caf\xC3\xA9";
        WCHAR w_z[8];
        CHECK(pUtf8ToUnicode(cafe_z, (DWORD)-1, w_z, 8u) == 5u);
        CHECK(w_z[0] == L'C' && w_z[3] == 0x00E9u && w_z[4] == 0u);

        char back_z[16];
        CHECK(pUnicodeToUtf8(w_z, (DWORD)-1, back_z, 16u) == 6u);
        CHECK(memcmp(back_z, cafe_z, 6) == 0);

        /* Invalid UTF-8 rejected with ERROR_NO_UNICODE_TRANSLATION (MB_ERR_INVALID_CHARS). */
        static const char bad_overlong[2] = { (char)0xC0, (char)0xAF };
        static const char bad_surrogate[3] = { (char)0xED, (char)0xA0, (char)0x80 };
        SetLastError(0);
        CHECK(pUtf8ToUnicode(bad_overlong, 2u, w_z, 8u) == 0u);
        CHECK(GetLastError() == ERROR_NO_UNICODE_TRANSLATION);
        SetLastError(0);
        CHECK(pUtf8ToUnicode(bad_surrogate, 3u, w_z, 8u) == 0u);
        CHECK(GetLastError() == ERROR_NO_UNICODE_TRANSLATION);

        /* Unpaired UTF-16 surrogate maps to U+FFFD under dwFlags=0. */
        WCHAR unpaired[1] = { 0xD800u };
        char repl[8];
        CHECK(pUnicodeToUtf8(unpaired, 1u, repl, 8u) == 3u);
        CHECK((BYTE)repl[0] == 0xEFu && (BYTE)repl[1] == 0xBFu && (BYTE)repl[2] == 0xBDu);

        /* Negative parameter and inaccessible pointer guards. */
        SetLastError(0);
        CHECK(pUtf8ToUnicode(NULL, 1u, w_z, 8u) == 0u);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        SetLastError(0);
        CHECK(pUtf8ToUnicode(cafe_z, 0u, w_z, 8u) == 0u);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        SetLastError(0);
        CHECK(pUtf8ToUnicode((const char *)(uintptr_t)0x1000u, 4u, w_z, 8u) == 0u);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        SetLastError(0);
        CHECK(pUtf8ToUnicode(cafe_z, 4u, (WCHAR *)(uintptr_t)0x1000u, 4u) == 0u);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        SetLastError(0);
        CHECK(pUnicodeToUtf8(NULL, 1u, repl, 8u) == 0u);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        SetLastError(0);
        CHECK(pUnicodeToUtf8(w_z, 0u, repl, 8u) == 0u);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        SetLastError(0);
        CHECK(pUnicodeToUtf8((const WCHAR *)(uintptr_t)0x1000u, 2u, repl, 8u) == 0u);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
        SetLastError(0);
        CHECK(pUnicodeToUtf8(w_z, 2u, (char *)(uintptr_t)0x1000u, 8u) == 0u);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    }

    /* 3. DnsDowncaseDnsNameLabel: ASCII, in-place, flags 0..3, UTF-8, expansion, guards. */
    {
        char out[72];
        memset(out, 0xAA, sizeof(out));

        SetLastError(sentinel);
        CHECK(pDowncaseLabel(out, "HOST-01", 7u, 0u) == 0u);
        CHECK(memcmp(out, "host-01", 8) == 0);
        CHECK(GetLastError() == sentinel);

        /* In-place downcasing. */
        char inplace[16] = "MiXeD-9X";
        CHECK(pDowncaseLabel(inplace, inplace, 7u, 0u) == 0u);
        CHECK(memcmp(inplace, "mixed-9", 8) == 0);

        /* Length boundaries: 0 and 64 fail, 63 succeeds. */
        char sixty_four[64];
        memset(sixty_four, 'Z', sizeof(sixty_four));
        CHECK(pDowncaseLabel(out, sixty_four, 0u, 3u) == DNS_DOWNCASE_ERR);
        CHECK(pDowncaseLabel(out, sixty_four, 64u, 3u) == DNS_DOWNCASE_ERR);
        CHECK(pDowncaseLabel(out, sixty_four, 63u, 0u) == 0u);
        CHECK(out[0] == 'z' && out[62] == 'z' && out[63] == '\0');

        /* Leading '_', interior '/', single/trailing '*' allowed with dwFlags=0. */
        CHECK(pDowncaseLabel(out, "_TCP", 4u, 0u) == 0u);
        CHECK(memcmp(out, "_tcp", 5) == 0);
        CHECK(pDowncaseLabel(out, "0/25", 4u, 0u) == 0u);
        CHECK(memcmp(out, "0/25", 5) == 0);
        CHECK(pDowncaseLabel(out, "*", 1u, 0u) == 0u);
        CHECK(memcmp(out, "*", 2) == 0);
        CHECK(pDowncaseLabel(out, "FOO*", 4u, 0u) == 0u);
        CHECK(memcmp(out, "foo*", 5) == 0);

        /* Non-leading '_' requires dwFlags >= 1. */
        CHECK(pDowncaseLabel(out, "A_B", 3u, 0u) == DNS_DOWNCASE_ERR);
        CHECK(pDowncaseLabel(out, "A_B", 3u, 1u) == 0u);
        CHECK(memcmp(out, "a_b", 4) == 0);

        /* Non-standard ASCII ('/A', 'A/', '*A', 'A!B') requires dwFlags == 3. */
        CHECK(pDowncaseLabel(out, "/A", 2u, 2u) == DNS_DOWNCASE_ERR);
        CHECK(pDowncaseLabel(out, "A/", 2u, 2u) == DNS_DOWNCASE_ERR);
        CHECK(pDowncaseLabel(out, "*A", 2u, 2u) == DNS_DOWNCASE_ERR);
        CHECK(pDowncaseLabel(out, "A!B", 3u, 2u) == DNS_DOWNCASE_ERR);
        CHECK(pDowncaseLabel(out, "A!B", 3u, 3u) == 0u);
        CHECK(memcmp(out, "a!b", 4) == 0);

        /* UTF-8 label: "MÜNCHEN-I" -> "münchen-i" (10 bytes), requires dwFlags in {2, 3}. */
        static const char utf8_in[] = "M\xC3\x9C" "NCHEN-I";
        static const char utf8_exp[] = "m\xC3\xBC" "nchen-i";
        CHECK(pDowncaseLabel(out, utf8_in, 10u, 0u) == DNS_DOWNCASE_ERR);
        CHECK(pDowncaseLabel(out, utf8_in, 10u, 1u) == DNS_DOWNCASE_ERR);
        CHECK(pDowncaseLabel(out, utf8_in, 10u, 4u) == DNS_DOWNCASE_ERR);
        CHECK(pDowncaseLabel(out, utf8_in, 10u, 2u) == 10u);
        CHECK(memcmp(out, utf8_exp, 11) == 0);

        /* UTF-8 + non-standard ASCII requires dwFlags == 3. */
        static const char mixed_in[] = "CAF\xC3\x89!1";
        static const char mixed_exp[] = "caf\xC3\xA9!1";
        CHECK(pDowncaseLabel(out, mixed_in, 7u, 2u) == DNS_DOWNCASE_ERR);
        CHECK(pDowncaseLabel(out, mixed_in, 7u, 3u) == 7u);
        CHECK(memcmp(out, mixed_exp, 8) == 0);

        /* UTF-8 expansion: U+023A (C8 BA, 2B) -> U+2C65 (E2 B1 A5, 3B). */
        static const char cap_a_stroke[2] = { (char)0xC8, (char)0xBA };
        static const char low_a_stroke[3] = { (char)0xE2, (char)0xB1, (char)0xA5 };
        CHECK(pDowncaseLabel(out, cap_a_stroke, 2u, 2u) == 3u);
        CHECK(memcmp(out, low_a_stroke, 3) == 0 && out[3] == '\0');

        /* 21 x U+023A (42B -> 63B) fits; 21 x U+023A + 'a' (43B -> 64B) fails. */
        char exp_buf[44];
        for (size_t i = 0; i < 21; i++) {
            exp_buf[i * 2] = (char)0xC8;
            exp_buf[i * 2 + 1] = (char)0xBA;
        }
        exp_buf[42] = 'a';
        CHECK(pDowncaseLabel(out, exp_buf, 42u, 2u) == 63u);
        CHECK(out[63] == '\0');
        CHECK(pDowncaseLabel(out, exp_buf, 43u, 2u) == DNS_DOWNCASE_ERR);

        /* Invalid UTF-8 rejected even under dwFlags == 3. */
        static const char bad_lead[1] = { (char)0xFF };
        static const char bad_trunc[2] = { (char)0xC3, 'a' };
        CHECK(pDowncaseLabel(out, bad_lead, 1u, 3u) == DNS_DOWNCASE_ERR);
        CHECK(pDowncaseLabel(out, bad_trunc, 2u, 3u) == DNS_DOWNCASE_ERR);

        /* Null and inaccessible pointer guards preserve output. */
        memset(out, 0x55, sizeof(out));
        CHECK(pDowncaseLabel(NULL, "ok", 2u, 0u) == DNS_DOWNCASE_ERR);
        CHECK(pDowncaseLabel(out, NULL, 2u, 0u) == DNS_DOWNCASE_ERR);
        CHECK(pDowncaseLabel(out, (const char *)(uintptr_t)0x1000u, 2u, 0u) == DNS_DOWNCASE_ERR);
        CHECK(pDowncaseLabel((char *)(uintptr_t)0x1000u, "ok", 2u, 0u) == DNS_DOWNCASE_ERR);
        CHECK((BYTE)out[0] == 0x55u && (BYTE)out[71] == 0x55u);
    }

    CHECK(FreeLibrary(dns));
    puts("PASS zero_dnsapi_retail");
    return 0;
}
