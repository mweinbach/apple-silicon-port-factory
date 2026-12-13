#undef _WIN32_WINNT
#include "check.h"

typedef DWORD (WINAPI *format_a_fn)(LPCSTR, LPCSTR, LPSTR, LPDWORD, DWORD, DWORD);
typedef DWORD (WINAPI *format_w_fn)(LPCWSTR, LPCWSTR, LPWSTR, LPDWORD, DWORD, DWORD);

#define GET(type, var, symbol) \
    type var = (type)(void *)GetProcAddress(mpr, #symbol); \
    CHECK(var)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE mpr = LoadLibraryW(L"mpr.dll");
    CHECK(mpr);

    GET(format_a_fn, fmt_a, WNetFormatNetworkNameA);
    GET(format_w_fn, fmt_w, WNetFormatNetworkNameW);

    BYTE len_raw[8];
    DWORD *unaligned_len = (DWORD *)(len_raw + 1);
    DWORD zero = 0;
    memcpy(unaligned_len, &zero, 4);

    /* Invalid flags, unknown provider, and null pointer rejection */
    CHECK(fmt_w(L"Microsoft Windows Network", L"\\\\filesrv\\docs", NULL, unaligned_len, 0x8000u, 20) ==
          ERROR_INVALID_PARAMETER);
    CHECK(fmt_w(L"Unknown Provider", L"\\\\filesrv\\docs", NULL, unaligned_len, WNFMT_ABBREVIATED, 20) ==
          ERROR_BAD_PROVIDER);
    CHECK(fmt_a(NULL, "\\\\filesrv\\docs", NULL, unaligned_len, 0, 0) == ERROR_INVALID_ADDRESS);

    /* Size query into unaligned DWORD length slot */
    CHECK(fmt_w(L"Microsoft Windows Network", L"\\\\filesrv\\docs", NULL, unaligned_len,
                WNFMT_ABBREVIATED, 40) == ERROR_MORE_DATA);
    DWORD needed = 0;
    memcpy(&needed, unaligned_len, 4);
    CHECK(needed == 18);

    /* Unaligned UTF-16 output buffer */
    BYTE out_w_raw[80];
    memset(out_w_raw, 0x5a, sizeof(out_w_raw));
    WCHAR *out_w = (WCHAR *)(out_w_raw + 1);
    CHECK(fmt_w(L"Microsoft Windows Network", L"\\\\filesrv\\docs", out_w, unaligned_len,
                WNFMT_ABBREVIATED, 40) == NO_ERROR);
    CHECK(out_w_raw[0] == 0x5a);
    WCHAR aligned_w[32];
    memcpy(aligned_w, out_w, 18 * sizeof(WCHAR));
    CHECK(wcscmp(aligned_w, L"docs on 'filesrv'") == 0);

    /* Multiline formatting when width is narrow */
    DWORD cap = 32;
    memcpy(unaligned_len, &cap, 4);
    CHECK(fmt_w(L"Microsoft Windows Network", L"\\\\filesrv\\docs", out_w, unaligned_len,
                WNFMT_ABBREVIATED | WNFMT_MULTILINE, 10) == NO_ERROR);
    memcpy(aligned_w, out_w, 18 * sizeof(WCHAR));
    CHECK(wcscmp(aligned_w, L"docs\non 'filesrv'") == 0);

    /* ANSI abbreviation with ellipsis and plain passthrough */
    char out_a[32];
    memcpy(unaligned_len, &cap, 4);
    CHECK(fmt_a("Microsoft Windows Network", "\\\\filesrv\\docs", out_a, unaligned_len,
                WNFMT_ABBREVIATED, 12) == NO_ERROR);
    CHECK(strcmp(out_a, "docs on '...") == 0);

    memcpy(unaligned_len, &cap, 4);
    CHECK(fmt_a("Microsoft Windows Network", "\\\\filesrv\\docs", out_a, unaligned_len, 0, 0) ==
          NO_ERROR);
    CHECK(strcmp(out_a, "\\\\filesrv\\docs") == 0);

    puts("PASS interfaces");
    return 0;
}
