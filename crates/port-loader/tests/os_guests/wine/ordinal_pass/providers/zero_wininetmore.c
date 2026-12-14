// WinINet P3P compact-policy symbol lookup (#118 -noname) and legacy
// InternetGetCertByURL / InternetGetCertByURLA ABI & isolation checks.
// Strictly guest-local; no external network or host keychain access.
#undef _WIN32_WINNT
#include "check.h"
#include <wininet.h>

typedef int (WINAPI *find_p3p_symbol_fn)(const char *);
typedef BOOL (WINAPI *get_cert_by_url_fn)(LPCSTR, LPSTR, DWORD);

static int test_p3p_symbol_ordinal(HMODULE lib) {
    find_p3p_symbol_fn find_sym =
        (find_p3p_symbol_fn)(void *)GetProcAddress(lib, MAKEINTRESOURCEA(118));
    CHECK(find_sym != NULL);
    // Wine 12 wininet.spec marks #118 -noname; ordinal-only visibility must hold.
    CHECK(GetProcAddress(lib, "FindP3PPolicySymbol") == NULL);

    static const char *const basic[] = {
        "NOI", "ALL", "CAO", "IDC", "OTI", "NON", "DSP", "COR", "MON", "LAW", "NID", "CUR",
        "OUR", "NOR", "STP", "LEG", "BUS", "IND", "PHY", "ONL", "UNI", "PUR", "FIN", "COM",
        "NAV", "INT", "DEM", "CNT", "STA", "POL", "HEA", "PRE", "LOC", "GOV", "OTC", "TST",
    };
    static const char *const qualified[] = {
        "ADM", "DEV", "TAI", "PSA", "PSD", "IVA", "IVD", "CON",
        "HIS", "TEL", "OTP", "DEL", "SAM", "UNR", "PUB", "OTR",
    };
    static const char *const suffixes[] = { "", "a", "i", "o" };

    unsigned char seen[128];
    memset(seen, 0, sizeof(seen));
    int count = 0;

    SetLastError(413);
    for (size_t i = 0; i < sizeof(basic) / sizeof(basic[0]); i++) {
        int idx = find_sym(basic[i]);
        CHECK(idx >= 0 && idx < (int)sizeof(seen));
        CHECK(!seen[idx]);
        seen[idx] = 1;
        CHECK(find_sym(basic[i]) == idx);
        count++;
    }

    for (size_t i = 0; i < sizeof(qualified) / sizeof(qualified[0]); i++) {
        for (size_t s = 0; s < sizeof(suffixes) / sizeof(suffixes[0]); s++) {
            unsigned char raw[12];
            memset(raw, 0x5A, sizeof(raw));
            char *unaligned = (char *)(raw + 1);
            size_t blen = strlen(qualified[i]);
            size_t slen = strlen(suffixes[s]);
            memcpy(unaligned, qualified[i], blen);
            memcpy(unaligned + blen, suffixes[s], slen + 1);

            int idx = find_sym(unaligned);
            CHECK(raw[0] == 0x5A);
            CHECK(idx >= 0 && idx < (int)sizeof(seen));
            CHECK(!seen[idx]);
            seen[idx] = 1;
            CHECK(find_sym(unaligned) == idx);
            count++;
        }
    }
    CHECK(count == 100);
    CHECK(GetLastError() == 413);

    // Negative cases: NULL, empty, wrong case, trailing space, invalid qualifier, unknown, overlong.
    SetLastError(419);
    CHECK(find_sym(NULL) == -1);
    static const char *const invalid[] = {
        "", "noi", "NOI ", " NOI", "CURa", "OURi", "ADMx", "ADMaX", "XYZ", "LONGTOKEN",
    };
    for (size_t i = 0; i < sizeof(invalid) / sizeof(invalid[0]); i++) {
        CHECK(find_sym(invalid[i]) == -1);
    }
    CHECK(GetLastError() == 419);
    return 0;
}

static int test_cert_by_url(HMODULE lib) {
    get_cert_by_url_fn p_cert =
        (get_cert_by_url_fn)(void *)GetProcAddress(lib, "InternetGetCertByURL");
    get_cert_by_url_fn p_cert_a =
        (get_cert_by_url_fn)(void *)GetProcAddress(lib, "InternetGetCertByURLA");
    CHECK(p_cert != NULL && p_cert == p_cert_a);

    unsigned char out_raw[66];
    memset(out_raw, 0x77, sizeof(out_raw));
    LPSTR out = (LPSTR)(out_raw + 1);

    // Parameter validation leaves caller buffer intact.
    CHECK(!p_cert(NULL, out, 64) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!p_cert_a("https://offline.invalid/", NULL, 64) &&
          GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!p_cert_a("https://offline.invalid/", out, 0) &&
          GetLastError() == ERROR_INVALID_PARAMETER);

    // Unaligned unknown/offline URLs fail cleanly with ERROR_INTERNET_ITEM_NOT_FOUND.
    unsigned char url_raw[40];
    memset(url_raw, 0xCC, sizeof(url_raw));
    const char *offline = "https://offline.invalid/";
    memcpy(url_raw + 1, offline, strlen(offline) + 1);
    CHECK(!p_cert((LPSTR)(url_raw + 1), out, 64) && GetLastError() == 12028);
    CHECK(!p_cert_a("http://offline.invalid/", out, 64) && GetLastError() == 12028);
    CHECK(url_raw[0] == 0xCC);
    for (size_t i = 0; i < sizeof(out_raw); i++) {
        CHECK(out_raw[i] == 0x77);
    }
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib = LoadLibraryA("wininet.dll");
    CHECK(lib != NULL && is_port_builtin(lib));
    if (test_p3p_symbol_ordinal(lib) != 0) return 1;
    if (test_cert_by_url(lib) != 0) return 1;
    puts("PASS zero_wininetmore");
    return 0;
}
